package com.spatialvbox.app.stage0

import android.view.Surface

/** JNI entry points of `libstage0probe.so`. Every probe returns one JSON document. */
object NativeProbes {
    init {
        System.loadLibrary("stage0probe")
    }

    /** `/dev/kgsl-3d0`, `/dev/dri/` and dma-buf heap access from the app sandbox. */
    @JvmStatic external fun kgslProbe(): String

    /** Executable-memory rules of the app SELinux domain. */
    @JvmStatic external fun execMemProbe(privateDir: String): String

    /** Linear AHardwareBuffer allocation and handle transfer over a private Unix socket. */
    @JvmStatic external fun ahbUdsProbe(privateDir: String): String

    /**
     * Vulkan capability dump, AHardwareBuffer import, sync_file export and a 1080p micro-benchmark.
     * [icdPath] empty = system loader (vendor driver); otherwise the path of an ICD such as Mesa Turnip.
     */
    @JvmStatic external fun gpuProbe(icdPath: String, runBenchmark: Boolean): String

    /** `{CLOCK_MONOTONIC, CLOCK_BOOTTIME, CLOCK_REALTIME}` in nanoseconds. */
    @JvmStatic external fun clocks(): LongArray

    /** Tags the Surface buffers as sRGB full range and reports the resulting BufferQueue state. */
    @JvmStatic external fun configureSurface(surface: Surface): String
}
