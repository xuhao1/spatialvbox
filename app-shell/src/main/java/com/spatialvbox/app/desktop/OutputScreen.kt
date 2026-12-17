package com.spatialvbox.app.desktop

import android.util.Log
import android.view.Surface
import com.pico.spatial.core.ecs.Entity
import com.pico.spatial.core.ecs.VideoComponent
import com.pico.spatial.core.ecs.resource.BlendingMode
import com.pico.spatial.core.ecs.resource.MaterialCullingMode
import com.pico.spatial.core.ecs.resource.MeshResource
import com.pico.spatial.core.ecs.resource.SurfaceRenderTexture
import com.pico.spatial.core.ecs.resource.VideoMaterial
import com.pico.spatial.core.ecs.video.VideoDimensionMode
import com.spatialvbox.app.control.CoreClient
import java.util.concurrent.atomic.AtomicLong
import org.json.JSONObject

/**
 * One output of the display core shown on one entity: a `SurfaceRenderTexture` behind an opaque
 * `VideoMaterial`, on whatever mesh the caller gives it (a plane in a window, a curved screen in
 * the Stage). Window 0 is the main desktop output; every other id is the output of one Linux
 * top-level window (Wayland display server).
 *
 * The entity, material and texture exist for the life of this object and are released
 * explicitly in [dispose] (PERF-K062). Changing the mesh replaces a component, never an entity.
 */
class OutputScreen(val window: Int, val width: Int, val height: Int, cullBackFaces: Boolean = true) {
    val entity = Entity()
    private val material = VideoMaterial(BlendingMode.OPAQUE, VideoDimensionMode.MONO, if (cullBackFaces) MaterialCullingMode.BACK else MaterialCullingMode.NONE)
    private val texture = SurfaceRenderTexture(width, height, 3)
    private val surface: Surface? =
        run {
            // toGlobal keeps the texture alive across component swaps; closed in dispose().
            texture.toGlobal()
            material.bindSurfaceRenderTexture(texture)
            texture.acquireSurface()
        }
    private val token: Long = surface?.let { OutputLinks.attach(window, it, width, height) } ?: 0L
    private var meshKey: Any? = null

    /**
     * Shows the output on the mesh `build` makes. `key` identifies the geometry so the same one
     * is not rebuilt; returns the new mesh, or null when the geometry was already in place.
     */
    fun setMesh(key: Any, build: () -> MeshResource): MeshResource? {
        if (meshKey == key) return null
        meshKey = key
        val mesh = build()
        entity.components.set(VideoComponent(mesh, material))
        return mesh
    }

    fun dispose() {
        // Unplug first: the display core must have dropped its EGL surface before the buffer
        // queue behind it is destroyed.
        OutputLinks.detach(window, token) {
            surface?.release()
            entity.destroy()
            texture.close()
        }
    }
}

/**
 * Attaches and detaches outputs over Binder, in order and off the main thread. The main output
 * goes through [DesktopSession] (which also owns the input channel); window outputs are tracked
 * here with the same "only the latest owner may detach" rule.
 */
object OutputLinks {
    private const val TAG = "SVBoxUi"
    private val serials = HashMap<Int, AtomicLong>()

    private fun serial(window: Int) = synchronized(serials) { serials.getOrPut(window) { AtomicLong(0) } }

    fun attach(window: Int, surface: Surface, width: Int, height: Int): Long {
        if (window == 0) return DesktopSession.attach(surface, width, height)
        val token = serial(window).incrementAndGet()
        DesktopSession.runOrdered {
            val service = CoreClient.service
            val result =
                if (service == null) {
                    "core service is not connected"
                } else {
                    runCatching { JSONObject(service.attachOutputSurface(window, surface, width, height, DesktopSession.ownerToken)) }
                        .map { if (it.optBoolean("ok")) "presenting ${width}x$height" else "attach failed: ${it.optString("error")}" }
                        .getOrElse { "attach failed: ${it.message}" }
                }
            Log.i(TAG, "output $window: $result")
            DesktopSession.ensureChannel()
        }
        return token
    }

    fun detach(window: Int, token: Long, after: () -> Unit) {
        if (window == 0) return DesktopSession.detach(token, after)
        DesktopSession.runOrdered {
            // A newer screen of the same window already replaced this output inside the core.
            if (token == serial(window).get()) runCatching { CoreClient.service?.detachOutputSurface(window) }
            DesktopSession.runOnMain(after)
        }
    }

    /** One display-core operation (window management, clipboard, input method), off the main thread. */
    fun request(name: String, args: JSONObject = JSONObject(), onResult: (JSONObject) -> Unit = {}) {
        DesktopSession.runOrdered {
            val service = CoreClient.service
            val response =
                if (service == null) {
                    JSONObject().put("ok", false).put("error", "core service is not connected")
                } else {
                    runCatching { JSONObject(service.request("display_request", JSONObject().put("request", name).put("args", args).toString())) }
                        .getOrElse { JSONObject().put("ok", false).put("error", it.message ?: it.javaClass.simpleName) }
                }
            if (!response.optBoolean("ok")) Log.w(TAG, "display request $name failed: ${response.optString("error")}")
            onResult(response)
        }
    }
}
