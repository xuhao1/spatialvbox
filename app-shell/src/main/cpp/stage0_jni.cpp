// JNI bindings for com.spatialvbox.app.stage0.NativeProbes.
#include <android/data_space.h>
#include <android/native_window.h>
#include <android/native_window_jni.h>
#include <ctime>
#include <jni.h>

#include "probes.h"

namespace {

std::string ToString(JNIEnv* env, jstring value) {
    if (value == nullptr) return {};
    const char* chars = env->GetStringUTFChars(value, nullptr);
    std::string result(chars ? chars : "");
    if (chars) env->ReleaseStringUTFChars(value, chars);
    return result;
}

jstring KgslProbe(JNIEnv* env, jclass) {
    return env->NewStringUTF(RunKgslProbe().c_str());
}

jstring ExecMemProbe(JNIEnv* env, jclass, jstring private_dir) {
    return env->NewStringUTF(RunExecMemProbe(ToString(env, private_dir).c_str()).c_str());
}

jstring AhbUdsProbe(JNIEnv* env, jclass, jstring private_dir) {
    return env->NewStringUTF(RunAhbUdsProbe(ToString(env, private_dir).c_str()).c_str());
}

jstring GpuProbe(JNIEnv* env, jclass, jstring icd_path, jboolean run_benchmark) {
    const std::string path = ToString(env, icd_path);
    return env->NewStringUTF(RunGpuProbe(path.empty() ? nullptr : path.c_str(), run_benchmark == JNI_TRUE).c_str());
}

// Returns {CLOCK_MONOTONIC, CLOCK_BOOTTIME, CLOCK_REALTIME} in nanoseconds, sampled back to back.
jlongArray Clocks(JNIEnv* env, jclass) {
    const clockid_t ids[] = {CLOCK_MONOTONIC, CLOCK_BOOTTIME, CLOCK_REALTIME};
    jlong values[3] = {};
    for (int i = 0; i < 3; ++i) {
        timespec ts = {};
        clock_gettime(ids[i], &ts);
        values[i] = static_cast<jlong>(ts.tv_sec) * 1000000000LL + ts.tv_nsec;
    }
    jlongArray result = env->NewLongArray(3);
    env->SetLongArrayRegion(result, 0, 3, values);
    return result;
}

// Tags the Surface's buffers as sRGB full range and reports what the BufferQueue now holds.
jstring ConfigureSurface(JNIEnv* env, jclass, jobject surface) {
    JsonWriter json;
    json.BeginObject();
    ANativeWindow* window = surface ? ANativeWindow_fromSurface(env, surface) : nullptr;
    if (window == nullptr) {
        json.Field("error", "ANativeWindow_fromSurface returned null");
    } else {
        json.Field("set_dataspace_rc", ANativeWindow_setBuffersDataSpace(window, ADATASPACE_SRGB));
        json.Field("dataspace_is_srgb_full_range", ANativeWindow_getBuffersDataSpace(window) == ADATASPACE_SRGB);
        json.Field("dataspace", ANativeWindow_getBuffersDataSpace(window));
        json.Field("width", ANativeWindow_getWidth(window));
        json.Field("height", ANativeWindow_getHeight(window));
        json.Field("format", ANativeWindow_getFormat(window));
        ANativeWindow_release(window);
    }
    json.EndObject();
    return env->NewStringUTF(json.str().c_str());
}

const JNINativeMethod kMethods[] = {
    {"kgslProbe", "()Ljava/lang/String;", reinterpret_cast<void*>(KgslProbe)},
    {"execMemProbe", "(Ljava/lang/String;)Ljava/lang/String;", reinterpret_cast<void*>(ExecMemProbe)},
    {"ahbUdsProbe", "(Ljava/lang/String;)Ljava/lang/String;", reinterpret_cast<void*>(AhbUdsProbe)},
    {"gpuProbe", "(Ljava/lang/String;Z)Ljava/lang/String;", reinterpret_cast<void*>(GpuProbe)},
    {"clocks", "()[J", reinterpret_cast<void*>(Clocks)},
    {"configureSurface", "(Landroid/view/Surface;)Ljava/lang/String;", reinterpret_cast<void*>(ConfigureSurface)},
};

}  // namespace

extern "C" JNIEXPORT jint JNI_OnLoad(JavaVM* vm, void*) {
    JNIEnv* env = nullptr;
    if (vm->GetEnv(reinterpret_cast<void**>(&env), JNI_VERSION_1_6) != JNI_OK) return JNI_ERR;
    jclass clazz = env->FindClass("com/spatialvbox/app/stage0/NativeProbes");
    if (clazz == nullptr) return JNI_ERR;
    if (env->RegisterNatives(clazz, kMethods, sizeof(kMethods) / sizeof(kMethods[0])) != JNI_OK) return JNI_ERR;
    return JNI_VERSION_1_6;
}
