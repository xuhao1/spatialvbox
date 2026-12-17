package com.spatialvbox.runtime

import android.content.Context
import android.os.IBinder
import android.os.ParcelFileDescriptor
import android.util.Log
import android.view.Surface
import com.spatialvbox.display.DisplayNative
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import org.json.JSONObject

/**
 * Android-side host of the display core inside `:core`.
 *
 * The display core itself is native (display-core/rust + display-core/cpp). This class only does
 * what needs the framework: it receives the UI process's `Surface` and death notification over
 * Binder, hands the daemon's wanted configuration to the engine, and returns the engine's
 * telemetry to the daemon so there is one snapshot for the panel and for tooling.
 *
 * Nothing here runs while the desktop is off and no output is attached: the engine is not even
 * started until the daemon reports a running X server or a UI process attaches a `Surface`.
 */
class DisplayHost(private val context: Context, private val post: (String, JSONObject) -> Unit) {
    // Engine calls can wait for an X round trip or for the render thread; keep them off Binder
    // and snapshot threads, and in order.
    private val control = Executors.newSingleThreadExecutor { Thread(it, "display-control") }
    private val ticker = Executors.newSingleThreadScheduledExecutor { Thread(it, "display-stats") }
    @Volatile private var engineStarted = false
    @Volatile private var polling = false
    @Volatile private var attached = false
    private var appliedConfig = ""
    private var owner: IBinder? = null
    /** Guest windows with an output of their own (Wayland mode). */
    private val windowOutputs = java.util.concurrent.ConcurrentHashMap.newKeySet<Int>()
    private val ownerDied = IBinder.DeathRecipient {
        Log.w(TAG, "the process that owned the desktop Surface died; detaching every output")
        windowOutputs.toList().forEach { runCatching { detachOutput(it) } }
        detach()
    }

    fun start() {
        ticker.scheduleWithFixedDelay(::reportStatus, STATUS_INTERVAL_MS, STATUS_INTERVAL_MS, TimeUnit.MILLISECONDS)
    }

    fun stop() {
        ticker.shutdownNow()
        control.execute { if (engineStarted) DisplayNative.nativeDetach() }
        control.shutdown()
    }

    /** Applies `desktop.display_core` of a snapshot when it changed. */
    fun onSnapshot(desktop: JSONObject?) {
        val wanted = desktop?.optJSONObject("display_core") ?: return
        // An X server to follow, a Wayland compositor to run, or an audio socket to listen on.
        val hasServer = !wanted.isNull("x11") || !wanted.isNull("wayland") || !wanted.isNull("audio")
        // Without any of them and without an output there is nothing for the engine to do.
        if (!engineStarted && !hasServer) return
        val config = wanted.toString()
        synchronized(this) {
            if (config == appliedConfig) return
            appliedConfig = config
        }
        polling = hasServer || attached
        control.execute {
            engineStarted = true
            val result = DisplayNative.nativeConfigure(config)
            if (!JSONObject(result).optBoolean("ok")) Log.w(TAG, "display configure failed: $result")
        }
    }

    /** Hot-plugs the UI process's `Surface`. Blocks the calling Binder thread until it is live. */
    fun attach(surface: Surface, width: Int, height: Int, newOwner: IBinder?): String {
        val result =
            control.submit<String> {
                engineStarted = true
                DisplayNative.nativeAttach(surface, width, height)
            }.get(ATTACH_TIMEOUT_S, TimeUnit.SECONDS)
        // The engine holds its own reference to the buffer queue; this proxy is no longer needed.
        surface.release()
        if (JSONObject(result).optBoolean("ok")) {
            synchronized(this) {
                runCatching { owner?.unlinkToDeath(ownerDied, 0) }
                owner = newOwner
                runCatching { newOwner?.linkToDeath(ownerDied, 0) }
            }
            attached = true
            polling = true
        }
        Log.i(TAG, "attach ${width}x$height -> $result")
        return result
    }

    /** Hot-unplugs the output. Returns when the engine has released its GPU context. */
    fun detach() {
        synchronized(this) {
            runCatching { owner?.unlinkToDeath(ownerDied, 0) }
            owner = null
        }
        if (!engineStarted) return
        control.submit { DisplayNative.nativeDetach() }.get(ATTACH_TIMEOUT_S, TimeUnit.SECONDS)
        attached = false
        reportStatus()
    }

    /** Hot-plugs the output of one guest window. Window 0 is the main output. */
    fun attachOutput(window: Int, surface: Surface, width: Int, height: Int, newOwner: IBinder?): String {
        if (window == 0) return attach(surface, width, height, newOwner)
        val result =
            control.submit<String> {
                engineStarted = true
                DisplayNative.nativeAttachOutput(window, surface, width, height)
            }.get(ATTACH_TIMEOUT_S, TimeUnit.SECONDS)
        surface.release()
        if (JSONObject(result).optBoolean("ok")) {
            windowOutputs.add(window)
            synchronized(this) {
                // The UI process owns every output; one death link covers them all.
                if (owner == null && newOwner != null) {
                    owner = newOwner
                    runCatching { newOwner.linkToDeath(ownerDied, 0) }
                }
            }
            polling = true
        }
        Log.i(TAG, "attach output $window ${width}x$height -> $result")
        return result
    }

    fun detachOutput(window: Int) {
        if (window == 0) return detach()
        windowOutputs.remove(window)
        if (!engineStarted) return
        control.submit { DisplayNative.nativeDetachOutput(window) }.get(ATTACH_TIMEOUT_S, TimeUnit.SECONDS)
    }

    /**
     * Window management, clipboard and input-method operations. They run in order with the other
     * engine calls and off the caller's Binder thread.
     */
    fun request(op: String, args: JSONObject?): JSONObject {
        if (!engineStarted) return JSONObject().put("ok", false).put("error", "the display engine is not started")
        return runCatching {
            JSONObject(control.submit<String> { DisplayNative.nativeRequest(op, (args ?: JSONObject()).toString()) }.get(ATTACH_TIMEOUT_S, TimeUnit.SECONDS))
        }.getOrElse { JSONObject().put("ok", false).put("error", "${it.javaClass.simpleName}: ${it.message}") }
    }

    fun channel(): Array<ParcelFileDescriptor>? {
        engineStarted = true
        val fds = DisplayNative.nativeChannelFds() ?: return null
        return Array(fds.size) { ParcelFileDescriptor.adoptFd(fds[it]) }
    }

    /** Calls from the daemon that only this process can serve. */
    fun call(op: String, args: JSONObject): JSONObject =
        when (op) {
            "display_stats" -> if (engineStarted) JSONObject(DisplayNative.nativeStats()) else JSONObject().put("engine", "not started")
            "display_capture" -> {
                // optString() turns a JSON null into the text "null".
                val dir = (if (args.isNull("dir")) "" else args.optString("dir")).ifBlank { File(context.getExternalFilesDir(null), "stage2/captures").path }
                if (engineStarted) JSONObject(DisplayNative.nativeCapture(dir)) else JSONObject().put("error", "display engine is not started")
            }
            // The same operations the UI process uses, for tooling that talks to the daemon.
            "display_request" -> request(args.optString("request"), args.optJSONObject("args"))
            else -> JSONObject().put("error", "unknown call '$op'")
        }

    private fun reportStatus() {
        if (!engineStarted) return
        // One last report after the desktop stopped, then silence until it is wanted again.
        val stillWanted = synchronized(this) { appliedConfig.contains("\"socket\"") } || attached
        if (!polling && !stillWanted) return
        polling = stillWanted
        runCatching { post("display_status", JSONObject().put("status", JSONObject(DisplayNative.nativeStats()))) }
            .onFailure { Log.w(TAG, "display status failed: ${it.message}") }
    }

    private companion object {
        const val TAG = "SVBoxCore"
        const val STATUS_INTERVAL_MS = 1_000L
        const val ATTACH_TIMEOUT_S = 8L
    }
}
