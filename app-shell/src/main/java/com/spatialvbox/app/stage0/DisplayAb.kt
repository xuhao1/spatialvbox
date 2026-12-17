package com.spatialvbox.app.stage0

import android.util.Log
import android.view.Surface
import com.spatialvbox.app.stage0.ui.TestChart
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit

/** Identifiers and shared state of the two display A/B windows (PSW-04). */
object DisplayAb {
    const val SRT_WINDOW = "DesktopSurfaceRenderTexture"
    const val SV_WINDOW = "DesktopSurfaceView"

    /** Window sizes in dp. At density 2.0 the small preset maps the 1080p buffer 1:1 onto panel pixels. */
    enum class Size(val widthDp: Int, val heightDp: Int) {
        S(960, 540),
        M(1280, 720),
        L(1920, 1080),
    }

    @Volatile var requestedSize: Size = Size.M

    /** Latest renderer status per presentation path, shown in the panel and persisted with the report. */
    val status = ConcurrentHashMap<String, String>()
}

/**
 * Draws [TestChart] into an `android.view.Surface` twice a second from a worker thread, the same
 * way for both presentation paths, so the only variable in the A/B test is the path itself.
 */
class ChartRenderer(private val path: String) {
    private var executor: ScheduledExecutorService? = null
    private val clock = SimpleDateFormat("HH:mm:ss", Locale.US)

    fun attach(surface: Surface, extraInfo: String = "") {
        detach()
        // sRGB full range must be tagged before the first buffer is queued.
        val surfaceInfo = runCatching { NativeProbes.configureSurface(surface) }.getOrElse { "configure failed: ${it.message}" }
        Log.i(Stage0Store.TAG, "display[$path] surface $surfaceInfo $extraInfo")
        PixelCapture.registerSurface(path, surface, TestChart.WIDTH, TestChart.HEIGHT)
        var frame = 0L
        var failures = 0
        executor =
            Executors.newSingleThreadScheduledExecutor { Thread(it, "stage0-chart-$path") }.also { worker ->
                worker.scheduleWithFixedDelay({
                    try {
                        val start = System.nanoTime()
                        val canvas = surface.lockCanvas(null)
                        val header =
                            "SpatialVBox 1080p sharpness chart · $path · canvas ${canvas.width}x${canvas.height} · " +
                                "frame ${frame + 1} · ${clock.format(Date())}"
                        TestChart.drawFrame(canvas, header, frame, InputLog.events.value)
                        // The Canvas is recycled by unlockCanvasAndPost; read its size first.
                        val canvasSize = "${canvas.width}x${canvas.height}"
                        surface.unlockCanvasAndPost(canvas)
                        frame++
                        if (frame == 1L || frame % 20 == 0L) {
                            DisplayAb.status[path] =
                                "frames=$frame canvas=$canvasSize " +
                                    "draw+post=${(System.nanoTime() - start) / 1_000_000}ms surface=$surfaceInfo $extraInfo"
                            if (frame == 1L) Log.i(Stage0Store.TAG, "display[$path] first frame posted: ${DisplayAb.status[path]}")
                        }
                    } catch (t: Throwable) {
                        failures++
                        DisplayAb.status[path] = "draw failed x$failures after $frame frames: ${t.javaClass.simpleName} ${t.message}"
                        if (failures == 1) Log.w(Stage0Store.TAG, "display[$path] draw failed", t)
                    }
                }, 0, FRAME_INTERVAL_MS, TimeUnit.MILLISECONDS)
            }
    }

    fun detach() {
        executor?.let {
            it.shutdownNow()
            it.awaitTermination(2, TimeUnit.SECONDS)
        }
        executor = null
        PixelCapture.unregisterSurface(path)
        // Both the surface callback and the composable's disposal call detach(); mark closure once.
        DisplayAb.status[path]?.takeUnless { it.startsWith(CLOSED_PREFIX) }?.let { DisplayAb.status[path] = CLOSED_PREFIX + it }
    }

    private companion object {
        const val FRAME_INTERVAL_MS = 500L
        const val CLOSED_PREFIX = "closed; last: "
    }
}
