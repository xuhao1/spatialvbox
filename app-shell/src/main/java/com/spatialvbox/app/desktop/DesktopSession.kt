package com.spatialvbox.app.desktop

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Binder
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.Surface
import com.pico.spatial.ui.platform.containers.closeWindowContainer
import com.pico.spatial.ui.platform.containers.openWindowContainer
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.display.DisplayNative
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject

/**
 * UI-process side of the desktop output.
 *
 * The desktop is produced in `:core`. This process contributes only two things: a `Surface` to
 * present into (hot-plugged over Binder) and the input events of the window, written into the
 * shared lock-free channel. Closing the window therefore only unplugs a monitor: Linux, the X
 * server and every program on the desktop keep running.
 */
object DesktopSession {
    const val WINDOW_ID = "Desktop"
    private const val WINDOW_TAG = "desktop"
    private const val TAG = "SVBoxUi"

    /** Token whose death tells `:core` that this process (and its `Surface`) is gone. */
    private val owner = Binder()
    // Binder calls to `:core` are kept in order and off the main thread.
    private val worker = Executors.newSingleThreadExecutor { Thread(it, "desktop-output") }
    private val main = Handler(Looper.getMainLooper())
    @Volatile private var channel = 0L
    private val status = MutableStateFlow("")

    /** Result of the last attach, for the window's status line. */
    val outputStatus: StateFlow<String> = status

    /** Size the desktop window opens with, in dp (set right before it is opened). */
    @Volatile var requestedSizeDp: Pair<Int, Int> = DesktopLayout.windowSizeDp(1920, 1080)

    private val windowOpenState = MutableStateFlow(false)

    /** Observable open state of the Planar desktop window. */
    val windowOpenFlow: StateFlow<Boolean> = windowOpenState

    @Volatile var windowOpen = false
        private set

    init {
        // A restarted `:core` has a new channel; the old mapping would write into nothing. The
        // channel is only mapped while a desktop window or the curved Stage exists.
        CoreClient.onConnected = { if (windowOpen || extraOutputs > 0 || StageDesktop.active.value) reopenChannel() }
    }

    // ---- window ----

    fun openWindow(context: Context, desktopWidth: Int, desktopHeight: Int) {
        requestedSizeDp = DesktopLayout.windowSizeDp(desktopWidth, desktopHeight)
        main.post { context.applicationContext.openWindowContainer(WINDOW_ID, WINDOW_TAG) }
    }

    /**
     * "Close Desktop (Keep Headless)": unplugs the output first, so the display core has dropped
     * its GPU context before the window and its entity are destroyed, then closes the window
     * from inside the app. Unlike the system close button this never stops `:core`.
     */
    fun closeWindow(context: Context) {
        val app = context.applicationContext
        worker.execute {
            // Whatever output is attached now belongs to the window being closed.
            attachSerial.incrementAndGet()
            runCatching { CoreClient.service?.detachDesktopSurface() }
            status.value = "detached"
            main.post { app.closeWindowContainer(WINDOW_ID, WINDOW_TAG) }
        }
    }

    fun onWindowComposed(open: Boolean) {
        windowOpen = open
        windowOpenState.value = open
    }

    // ---- shared with the other outputs (Linux windows, the Stage) ----

    /** Token whose death detaches every output of this process. */
    val ownerToken: Binder get() = owner

    /** Runs `block` after every attach / detach queued before it, off the main thread. */
    fun runOrdered(block: () -> Unit) {
        worker.execute { runCatching(block).onFailure { Log.w(TAG, "display call failed", it) } }
    }

    fun runOnMain(block: () -> Unit) {
        main.post(block)
    }

    /** Whether the shared lock-free input channel to `:core` is currently mapped. */
    val channelReady: Boolean get() = channel != 0L

    /** Maps the input channel if it is not mapped yet (call from the worker). */
    fun ensureChannel() {
        if (channel == 0L) reopenChannel()
    }

    /** Queues mapping the input channel off the main thread if it is not mapped yet. */
    fun ensureChannelAsync() {
        if (channel == 0L) runOrdered { ensureChannel() }
    }

    /** Whether any window of this process shows a display-core output (keeps the channel fresh). */
    @Volatile var extraOutputs = 0

    // ---- output ----

    /** Identifies the output that was attached last; only its owner may detach it. */
    private val attachSerial = java.util.concurrent.atomic.AtomicLong(0)

    /**
     * Hot-plugs [surface] as the desktop output. Returns immediately with a token for [detach];
     * the result is published in [outputStatus]. A new output replaces the previous one inside
     * the display core, so when the resolution tier changes the new screen may attach before the
     * old one is disposed without the old one's detach unplugging the new output.
     */
    fun attach(surface: Surface, width: Int, height: Int): Long {
        val token = attachSerial.incrementAndGet()
        worker.execute {
            val service = CoreClient.service
            val result =
                if (service == null) {
                    "core service is not connected"
                } else {
                    runCatching { JSONObject(service.attachDesktopSurface(surface, width, height, owner)) }
                        .map { if (it.optBoolean("ok")) "presenting ${width}x$height" else "attach failed: ${it.optString("error")}" }
                        .getOrElse { "attach failed: ${it.message}" }
                }
            Log.i(TAG, "desktop output: $result")
            status.value = result
            if (channel == 0L) reopenChannel()
        }
        return token
    }

    private fun detachIfCurrent(token: Long) {
        // An older output was already replaced by the display core when the newer one attached.
        if (token != attachSerial.get()) return
        runCatching { CoreClient.service?.detachDesktopSurface() }
        status.value = "detached"
    }

    /**
     * Hot-unplugs the output attached with [token], then runs [after] on the main thread (release
     * of UI resources). Runs after any attach queued before it, so the display core never holds a
     * `Surface` whose buffer queue is being destroyed.
     */
    fun detach(token: Long, after: () -> Unit = {}) {
        worker.execute {
            detachIfCurrent(token)
            main.post(after)
        }
    }

    /** For callers that must not return before the output is unplugged (`surfaceDestroyed`). */
    fun detachBlocking(token: Long) {
        runCatching { worker.submit { detachIfCurrent(token) }.get(3, TimeUnit.SECONDS) }
    }

    // ---- input channel ----

    private fun reopenChannel() {
        val service = CoreClient.service ?: return
        runCatching {
            val descriptors = service.openDisplayChannel() ?: return
            val handle = DisplayNative.nativeChannelOpen(descriptors[0].fd, descriptors[1].fd)
            descriptors.forEach { it.close() }
            val previous = channel
            channel = handle
            if (previous != 0L) main.postDelayed({ DisplayNative.nativeChannelClose(previous) }, 1_000)
            Log.i(TAG, "display channel ${if (handle != 0L) "mapped" else "unavailable"}")
        }.onFailure { Log.w(TAG, "cannot open the display channel", it) }
    }

    /** Queues one input event; main thread only (single producer). No lock, no Binder call. */
    fun push(kind: Int, a: Int, b: Int, c: Int) {
        val handle = channel
        if (handle != 0L) DisplayNative.nativePush(handle, kind, a, b, c)
    }

    /** Same, for an event captured in the PICO window of Linux window [window] (0 = primary). */
    fun pushTo(window: Int, kind: Int, a: Int, b: Int, c: Int) {
        val handle = channel
        if (handle == 0L) return
        if (window == 0) DisplayNative.nativePush(handle, kind, a, b, c) else DisplayNative.nativePushTo(handle, window, kind, a, b, c)
    }

    // ---- game controllers and pointer lock (see GameInput) ----

    fun gamepadKey(device: Int, vendorProduct: Int, keyCode: Int, down: Boolean): Boolean {
        val handle = channel
        return handle != 0L && DisplayNative.nativeGamepadKey(handle, device, vendorProduct, keyCode, down)
    }

    fun gamepadAxes(device: Int, vendorProduct: Int, axes: FloatArray) {
        val handle = channel
        if (handle != 0L) DisplayNative.nativeGamepadAxes(handle, device, vendorProduct, axes)
    }

    fun gamepadRemoved(device: Int) {
        val handle = channel
        if (handle != 0L) DisplayNative.nativeGamepadRemoved(handle, device)
    }

    /** `serial shl 32 or (window + 1)` of the guest's pointer lock; low half 0 = none. */
    fun pointerLock(): Long {
        val handle = channel
        return if (handle != 0L) DisplayNative.nativePointerLock(handle) else 0L
    }

    /** Pointer image if it changed since [lastGeneration]; see [DisplayNative.nativeCursorRead]. */
    fun readCursor(lastGeneration: Int, pixels: IntArray, meta: IntArray): Int {
        val handle = channel
        return if (handle != 0L) DisplayNative.nativeCursorRead(handle, lastGeneration, pixels, meta) else lastGeneration
    }

    // ---- code-server ----

    /** Opens `url` in the system browser, which gives code-server native text rendering. */
    fun openInBrowser(context: Context, url: String): Boolean =
        runCatching {
            context.applicationContext.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        }.onFailure { Log.w(TAG, "cannot open $url", it) }.isSuccess
}
