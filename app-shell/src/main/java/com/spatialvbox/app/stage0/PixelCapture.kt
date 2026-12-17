package com.spatialvbox.app.stage0

import android.content.Context
import android.graphics.Bitmap
import android.os.Handler
import android.os.HandlerThread
import android.util.Log
import android.view.PixelCopy
import android.view.Surface
import java.io.File
import java.lang.ref.WeakReference
import java.util.concurrent.ConcurrentHashMap

/**
 * Pixel-exact captures of the last buffer queued to each A/B surface, saved as PNG under
 * `files/stage0/captures/`.
 *
 * Headset screenshots show a window through the spatial compositor (perspective, resampling,
 * occlusion by other apps). These captures are the other half of the evidence: exactly which
 * pixels the app handed to each presentation path.
 */
object PixelCapture {
    private class Target(val surface: WeakReference<Surface>, val width: Int, val height: Int)

    private val surfaces = ConcurrentHashMap<String, Target>()
    private val thread = HandlerThread("stage0-pixelcopy").apply { start() }
    private val handler = Handler(thread.looper)

    fun registerSurface(name: String, surface: Surface, width: Int, height: Int) {
        surfaces[name] = Target(WeakReference(surface), width, height)
    }

    fun unregisterSurface(name: String) {
        surfaces.remove(name)
    }

    /** Captures every registered surface. Results are logged with tag [Stage0Store.TAG]. */
    fun captureAll(context: Context) {
        val dir = File(Stage0Store.stage0Dir(context), "captures").apply { mkdirs() }
        surfaces.forEach { (name, target) ->
            val surface = target.surface.get()?.takeIf { it.isValid } ?: return@forEach
            val bitmap = Bitmap.createBitmap(target.width, target.height, Bitmap.Config.ARGB_8888)
            runCatching {
                PixelCopy.request(surface, bitmap, { result -> save(dir, "surface-$name", bitmap, result) }, handler)
            }.onFailure { Log.w(Stage0Store.TAG, "capture surface-$name failed: $it") }
        }
    }

    private fun save(dir: File, name: String, bitmap: Bitmap, result: Int) {
        if (result != PixelCopy.SUCCESS) {
            Log.w(Stage0Store.TAG, "capture $name: PixelCopy result=$result")
            return
        }
        val file = File(dir, "$name.png")
        file.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
        Log.i(Stage0Store.TAG, "capture $name: ${bitmap.width}x${bitmap.height} -> ${file.path}")
    }
}
