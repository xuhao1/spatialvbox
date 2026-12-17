package com.spatialvbox.app.control

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.IBinder
import android.util.Log
import com.spatialvbox.runtime.IRuntimeCore
import com.spatialvbox.runtime.IRuntimeCoreCallback
import com.spatialvbox.runtime.RuntimeCoreService
import java.util.concurrent.Executors
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject

/**
 * UI-process client of the resident `:core` service.
 *
 * The service is started as a foreground service and bound separately, so unbinding (closing
 * every window, or the UI process being reclaimed) never stops it. Snapshots arrive at about
 * 1 Hz and are parsed on a background thread.
 */
object CoreClient {
    private const val TAG = "SVBoxUi"
    private val worker = Executors.newSingleThreadExecutor { Thread(it, "core-client") }
    private val state = MutableStateFlow<CoreSnapshot?>(null)
    private val message = MutableStateFlow("")

    /** Latest state of the core; null until the first snapshot arrives. */
    val snapshot: StateFlow<CoreSnapshot?> = state

    /** Result of the most recent command, for the panel's status line. */
    val lastMessage: StateFlow<String> = message

    @Volatile private var core: IRuntimeCore? = null
    /** Number of composed windows that want snapshots (control panel, desktop window). */
    private var attachCount = 0
    private val attached get() = synchronized(this) { attachCount > 0 }
    private var bound = false

    /** Called (on the worker thread) each time a connection to `:core` is established. */
    @Volatile var onConnected: (() -> Unit)? = null

    /** The Binder interface, for the desktop output and channel calls. Null while disconnected. */
    val service: IRuntimeCore? get() = core

    private val callback = object : IRuntimeCoreCallback.Stub() {
        override fun onSnapshot(json: String?) {
            json ?: return
            worker.execute {
                runCatching { state.value = CoreSnapshot.parse(json) }.onFailure { Log.w(TAG, "bad snapshot", it) }
            }
        }
    }

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            val service = IRuntimeCore.Stub.asInterface(binder)
            core = service
            worker.execute {
                runCatching {
                    service.snapshot.takeIf { it.isNotEmpty() }?.let { state.value = CoreSnapshot.parse(it) }
                    if (attached) service.registerCallback(callback)
                    onConnected?.invoke()
                }.onFailure { Log.w(TAG, "core handshake failed", it) }
            }
        }

        override fun onServiceDisconnected(name: ComponentName) {
            // The `:core` process went away; BIND_AUTO_CREATE reconnects when it is back.
            core = null
        }
    }

    /** Starts the resident service (if needed) and binds to it. Call from a foreground component. */
    @Synchronized
    fun connect(context: Context) {
        val app = context.applicationContext
        runCatching { RuntimeCoreService.start(app) }.onFailure { Log.w(TAG, "cannot start core service", it) }
        if (!bound) {
            bound = app.bindService(
                Intent(app, RuntimeCoreService::class.java),
                connection,
                Context.BIND_AUTO_CREATE or Context.BIND_IMPORTANT,
            )
        }
    }

    /** A control window became visible: subscribe, which also marks the desktop as attached. */
    fun attach() {
        val first = synchronized(this) { attachCount++ == 0 }
        val service = core ?: return
        if (first) worker.execute { runCatching { service.registerCallback(callback) } }
    }

    fun detach() {
        val last = synchronized(this) {
            attachCount = (attachCount - 1).coerceAtLeast(0)
            attachCount == 0
        }
        val service = core ?: return
        if (last) worker.execute { runCatching { service.unregisterCallback(callback) } }
    }

    /** Waits (off the main thread) until the service is bound, for callers without a window. */
    fun awaitService(timeoutMs: Long): IRuntimeCore? {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (core == null && System.currentTimeMillis() < deadline) Thread.sleep(50)
        return core
    }

    /** One fresh snapshot straight from the core; works with no window attached. Blocking. */
    fun fetchSnapshot(): CoreSnapshot? =
        runCatching { core?.snapshot?.takeIf { it.isNotEmpty() }?.let(CoreSnapshot::parse) }.getOrNull()?.also { state.value = it }

    /** One control operation on the calling thread (never the main thread). */
    fun requestBlocking(op: String, args: JSONObject = JSONObject()): JSONObject {
        val service = core ?: return JSONObject().put("ok", false).put("error", "core service is not connected")
        return runCatching { JSONObject(service.request(op, args.toString())) }
            .getOrElse { JSONObject().put("ok", false).put("error", it.message ?: it.javaClass.simpleName) }
    }

    /** Runs one control operation off the main thread and publishes its outcome. */
    fun request(op: String, args: JSONObject = JSONObject(), onResult: (JSONObject) -> Unit = {}) {
        worker.execute {
            val service = core
            val response =
                if (service == null) {
                    JSONObject().put("ok", false).put("error", "core service is not connected")
                } else {
                    runCatching { JSONObject(service.request(op, args.toString())) }
                        .getOrElse { JSONObject().put("ok", false).put("error", it.message ?: it.javaClass.simpleName) }
                }
            message.value = if (response.optBoolean("ok")) "$op: done" else "$op failed: ${response.optString("error")}"
            onResult(response)
        }
    }
}
