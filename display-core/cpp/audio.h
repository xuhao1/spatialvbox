// C ABI of the audio output (AAudio). See audio.cpp and display-core/rust/src/audio.rs.
#pragma once

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct sva sva;

// Opens and starts a shared low-latency output stream of signed 16-bit samples. Returns NULL on
// failure; `error` (optional, `error_len` bytes) receives the reason.
sva* sva_open(int rate, int channels, char* error, int error_len);
// Same, with the game attributes (usage GAME) when `game` != 0. In both cases the stream asks
// for the low-latency path, holds two bursts and starts with its first write.
sva* sva_open_tuned(int rate, int channels, int game, char* error, int error_len);
// Resizes the device buffer (grown by one burst after an underrun). Returns the size set.
int sva_set_buffer_frames(sva* a, int frames);
int sva_capacity_frames(sva* a);
int sva_rate(sva* a);
// 1 when the platform granted the low-latency path.
int sva_low_latency(sva* a);
// Sound written but not yet played, in microseconds, from the device's timestamps (-1: unknown).
int sva_latency_micros(sva* a);
// Plays `frames` interleaved frames, blocking while the device buffer is full. Returns the
// frames written, or a negative AAudio error.
int sva_write(sva* a, const int16_t* samples, int frames);
int sva_xruns(sva* a);
int sva_burst_frames(sva* a);
int sva_buffer_frames(sva* a);
// Stops and closes the stream.
void sva_close(sva* a);

#ifdef __cplusplus
}
#endif
