// Audio output: one AAudio low-latency stream per playing source. Desktop streams are written
// to (blocking); game streams are pulled by a data callback from a ring, which is what the
// platform requires before it grants the fast mixer.
//
// The decisions (which source plays, when the stream is opened or closed, pacing, statistics)
// are in display-core/rust/src/audio.rs. This file only wraps the NDK calls. No C++ runtime.

#include "audio.h"

#include <aaudio/AAudio.h>
#include <android/log.h>
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/system_properties.h>
#include <time.h>

#define LOG_TAG "SVBoxDisplay"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)

struct sva {
    AAudioStream* stream;
    int channels;
    bool started;
    int64_t written;
    // Game streams are pulled by AAudio's data callback from this ring (see sva_open_tuned).
    // One writer (sva_write), one reader (the callback): `head` and `tail` count frames ever
    // written / read and are only ever advanced by their own side.
    int16_t* ring;
    int ring_capacity;  // frames of storage
    int ring_limit;     // frames the writer may have queued: the latency this side adds
    int64_t head;
    int64_t tail;
    int64_t starved_at_nanos;  // when the callback last ran dry, 0 = it has not since the last write
    int glitches;              // dry spells in the middle of a stream (the writer came back within 50 ms)
};

static int64_t NowNanos() {
    timespec now{};
    clock_gettime(CLOCK_MONOTONIC, &now);
    return static_cast<int64_t>(now.tv_sec) * 1000000000LL + now.tv_nsec;
}

// Runs on AAudio's real-time thread: copies what the ring has, pads with silence, never blocks.
static aaudio_data_callback_result_t OnAudioData(AAudioStream*, void* user, void* audio, int32_t frames) {
    sva* a = static_cast<sva*>(user);
    int16_t* out = static_cast<int16_t*>(audio);
    const int64_t head = __atomic_load_n(&a->head, __ATOMIC_ACQUIRE);
    const int64_t tail = a->tail;
    const int take = static_cast<int>(head - tail < frames ? head - tail : frames);
    for (int i = 0; i < take; i++) {
        const int16_t* from = a->ring + static_cast<size_t>((tail + i) % a->ring_capacity) * a->channels;
        for (int c = 0; c < a->channels; c++) out[i * a->channels + c] = from[c];
    }
    __atomic_store_n(&a->tail, tail + take, __ATOMIC_RELEASE);
    if (take < frames) {
        memset(out + static_cast<size_t>(take) * a->channels, 0, static_cast<size_t>(frames - take) * a->channels * sizeof(int16_t));
        if (__atomic_load_n(&a->starved_at_nanos, __ATOMIC_RELAXED) == 0) __atomic_store_n(&a->starved_at_nanos, NowNanos(), __ATOMIC_RELAXED);
    }
    return AAUDIO_CALLBACK_RESULT_CONTINUE;
}

static void SetError(char* error, int error_len, const char* what, aaudio_result_t code) {
    if (error == nullptr || error_len <= 0) return;
    snprintf(error, static_cast<size_t>(error_len), "%s: %s", what, AAudio_convertResultToText(code));
}

// The write path reports the same error and the Rust side reopens the stream: only logged here.
static void OnStreamError(AAudioStream*, void*, aaudio_result_t error) {
    LOGI("audio: stream error %s", AAudio_convertResultToText(error));
}

sva* sva_open(int rate, int channels, char* error, int error_len) { return sva_open_tuned(rate, channels, 0, error, error_len); }

sva* sva_open_tuned(int rate, int channels, int game, char* error, int error_len) {
    AAudioStreamBuilder* builder = nullptr;
    aaudio_result_t rc = AAudio_createStreamBuilder(&builder);
    if (rc != AAUDIO_OK) {
        SetError(error, error_len, "AAudio_createStreamBuilder", rc);
        return nullptr;
    }
    AAudioStreamBuilder_setDirection(builder, AAUDIO_DIRECTION_OUTPUT);
    AAudioStreamBuilder_setSharingMode(builder, AAUDIO_SHARING_MODE_SHARED);
    AAudioStreamBuilder_setFormat(builder, AAUDIO_FORMAT_PCM_I16);
    AAudioStreamBuilder_setSampleRate(builder, rate);
    AAudioStreamBuilder_setChannelCount(builder, channels);
    AAudioStreamBuilder_setPerformanceMode(builder, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
    // A game's sound is tied to what the player does: the platform keeps such streams on the
    // fast mixer path and off effects that add delay.
    int usage = game != 0 ? AAUDIO_USAGE_GAME : AAUDIO_USAGE_MEDIA;
    int content = game != 0 ? AAUDIO_CONTENT_TYPE_SONIFICATION : AAUDIO_CONTENT_TYPE_MUSIC;
    int spatial_never = game != 0 ? 1 : 0;
    // For measuring what the platform does with other attributes (tools/stage4/audio-test.sh
    // --probe): `setprop debug.svbox.audio "<usage> <content> <never 0|1>"`, game streams only.
    char probe[PROP_VALUE_MAX] = {0};
    if (game != 0 && __system_property_get("debug.svbox.audio", probe) > 0) {
        sscanf(probe, "%d %d %d", &usage, &content, &spatial_never);
    }
    AAudioStreamBuilder_setUsage(builder, usage);
    AAudioStreamBuilder_setContentType(builder, content);
    if (spatial_never != 0) {
        // On this headset every stream goes through the platform's spatializer mixer by default
        // (it places the sound at the window): measured burst 1028 frames (21 ms), no fast
        // track, about 95 ms from write to ear. A game's mix is already the final stereo image
        // and its latency matters more than its place in the room, so the game stream opts out
        // (API 32) and lands on the fast mixer. Looked up at run time: the library is built
        // against an older API level, and without the call the stream simply stays as it was.
        typedef void (*set_behavior_fn)(AAudioStreamBuilder*, int32_t);
        const int kSpatializationNever = 2;  // AAUDIO_SPATIALIZATION_BEHAVIOR_NEVER
        if (auto set_behavior = reinterpret_cast<set_behavior_fn>(dlsym(RTLD_DEFAULT, "AAudioStreamBuilder_setSpatializationBehavior"))) {
            set_behavior(builder, kSpatializationNever);
        }
    }

    sva* a = static_cast<sva*>(calloc(1, sizeof(sva)));
    if (a == nullptr) {
        AAudioStreamBuilder_delete(builder);
        return nullptr;
    }
    a->channels = channels;
    AAudioStreamBuilder_setErrorCallback(builder, OnStreamError, nullptr);
    if (game != 0) {
        // The platform gives its fast mixer only to a stream that is PULLED: fed by blocking
        // writes, the same stream is refused it (logcat: "AUDIO_OUTPUT_FLAG_FAST denied by
        // client, not shared buffer and transfer = TRANSFER_SYNC") and gets the normal mixer
        // with a 20 ms burst instead of 4 ms. So the game stream has a data callback, which
        // takes its frames from a ring that sva_write fills.
        a->ring_capacity = 8192;
        a->ring = static_cast<int16_t*>(calloc(static_cast<size_t>(a->ring_capacity) * channels, sizeof(int16_t)));
        if (a->ring == nullptr) {
            AAudioStreamBuilder_delete(builder);
            free(a);
            return nullptr;
        }
        AAudioStreamBuilder_setDataCallback(builder, OnAudioData, a);
    }

    AAudioStream* stream = nullptr;
    rc = AAudioStreamBuilder_openStream(builder, &stream);
    AAudioStreamBuilder_delete(builder);
    if (rc != AAUDIO_OK) {
        SetError(error, error_len, "AAudioStreamBuilder_openStream", rc);
        free(a->ring);
        free(a);
        return nullptr;
    }
    // Two bursts of buffering: low latency with room for one late write. The stream is started
    // by the first write, once there is sound to play: starting it empty is an underrun.
    const int32_t burst = AAudioStream_getFramesPerBurst(stream);
    if (burst > 0) AAudioStream_setBufferSizeInFrames(stream, burst * 2);
    a->stream = stream;
    // The writer may run two bursts ahead of the callback; a larger write raises that itself.
    a->ring_limit = burst > 0 ? burst * 2 : 480;
    LOGI("audio: stream open %d Hz x%d, burst %d, buffer %d of %d frames, device %d, %s, usage %s", AAudioStream_getSampleRate(stream), AAudioStream_getChannelCount(stream),
         burst, AAudioStream_getBufferSizeInFrames(stream), AAudioStream_getBufferCapacityInFrames(stream), AAudioStream_getDeviceId(stream),
         AAudioStream_getPerformanceMode(stream) == AAUDIO_PERFORMANCE_MODE_LOW_LATENCY ? "low-latency path" : "normal path", game != 0 ? "game" : "media");
    LOGI("audio: attributes usage %d, content %d, spatialization %s", usage, content, spatial_never != 0 ? "never" : "platform default");
    return a;
}

// Callback mode: queues the frames, waiting while the ring holds its limit (that wait is what
// paces the caller to the device, as a blocking write does).
static int WriteRing(sva* a, const int16_t* samples, int frames) {
    // A write larger than the limit would never fit: the limit follows the caller's chunk size.
    const int burst = AAudioStream_getFramesPerBurst(a->stream);
    if (frames + burst > a->ring_limit) a->ring_limit = frames + burst < a->ring_capacity ? frames + burst : a->ring_capacity;
    // A dry spell the writer ends within 50 ms was a gap in a running stream: an underrun.
    // A longer one was the end of the sound.
    const int64_t starved = __atomic_exchange_n(&a->starved_at_nanos, 0, __ATOMIC_RELAXED);
    if (starved != 0 && a->started && NowNanos() - starved < 50000000LL) a->glitches++;
    int written = 0;
    int waited_micros = 0;
    while (written < frames) {
        const int64_t head = a->head;
        const int queued = static_cast<int>(head - __atomic_load_n(&a->tail, __ATOMIC_ACQUIRE));
        int space = a->ring_limit - queued;
        if (space <= 0) {
            if (!a->started) break;                      // nothing drains it yet: start first
            if (waited_micros >= 2000000) return written > 0 ? written : AAUDIO_ERROR_TIMEOUT;
            const timespec nap = {0, 500000};
            nanosleep(&nap, nullptr);
            waited_micros += 500;
            continue;
        }
        if (space > frames - written) space = frames - written;
        for (int i = 0; i < space; i++) {
            int16_t* to = a->ring + static_cast<size_t>((head + i) % a->ring_capacity) * a->channels;
            for (int c = 0; c < a->channels; c++) to[c] = samples[(written + i) * a->channels + c];
        }
        __atomic_store_n(&a->head, head + space, __ATOMIC_RELEASE);
        written += space;
        if (!a->started) {
            const aaudio_result_t rc = AAudioStream_requestStart(a->stream);
            if (rc != AAUDIO_OK) return rc;
            a->started = true;
        }
    }
    a->written += written;
    return written;
}

int sva_write(sva* a, const int16_t* samples, int frames) {
    if (a->ring != nullptr) return WriteRing(a, samples, frames);
    int written = 0;
    if (!a->started) {
        // Fill what fits without waiting, then start: playback begins with a full buffer.
        const aaudio_result_t primed = AAudioStream_write(a->stream, samples, frames, 0);
        if (primed < 0) return primed;
        written = primed;
        const aaudio_result_t rc = AAudioStream_requestStart(a->stream);
        if (rc != AAUDIO_OK) return rc;
        a->started = true;
    }
    while (written < frames) {
        // Blocks while the device buffer is full; a stalled device ends the stream after 2 s.
        const aaudio_result_t rc = AAudioStream_write(a->stream, samples + written * a->channels, frames - written, 2000000000LL);
        if (rc < 0) return rc;
        if (rc == 0) return written > 0 ? written : AAUDIO_ERROR_TIMEOUT;
        written += rc;
    }
    a->written += written;
    return written;
}

int sva_set_buffer_frames(sva* a, int frames) { return AAudioStream_setBufferSizeInFrames(a->stream, frames); }
int sva_capacity_frames(sva* a) { return AAudioStream_getBufferCapacityInFrames(a->stream); }
int sva_rate(sva* a) { return AAudioStream_getSampleRate(a->stream); }
int sva_low_latency(sva* a) { return AAudioStream_getPerformanceMode(a->stream) == AAUDIO_PERFORMANCE_MODE_LOW_LATENCY ? 1 : 0; }

int sva_latency_micros(sva* a) {
    // Frames written but not yet played, from the device's own timestamp of a played frame.
    int64_t position = 0;
    int64_t time_nanos = 0;
    if (AAudioStream_getTimestamp(a->stream, CLOCK_MONOTONIC, &position, &time_nanos) != AAUDIO_OK) return -1;
    const int64_t now_nanos = NowNanos();
    const int rate = AAudioStream_getSampleRate(a->stream);
    if (rate <= 0) return -1;
    const int64_t played_now = position + (now_nanos - time_nanos) * rate / 1000000000LL;
    // In callback mode what waits in the ring has not been written to the stream yet.
    const int64_t queued = a->ring != nullptr ? a->head - __atomic_load_n(&a->tail, __ATOMIC_ACQUIRE) : 0;
    const int64_t pending = AAudioStream_getFramesWritten(a->stream) - played_now + queued;
    if (pending < 0) return 0;
    return static_cast<int>(pending * 1000000LL / rate);
}

int sva_xruns(sva* a) { return AAudioStream_getXRunCount(a->stream) + a->glitches; }
int sva_burst_frames(sva* a) { return AAudioStream_getFramesPerBurst(a->stream); }
int sva_buffer_frames(sva* a) { return AAudioStream_getBufferSizeInFrames(a->stream); }

void sva_close(sva* a) {
    if (a == nullptr) return;
    AAudioStream_requestStop(a->stream);
    // close() returns after the last callback: only then may the ring go.
    AAudioStream_close(a->stream);
    free(a->ring);
    free(a);
}
