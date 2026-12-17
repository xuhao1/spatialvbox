package com.spatialvbox.runtime

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.ParcelFileDescriptor
import android.os.RemoteCallbackList
import android.os.SystemClock
import android.util.Log
import android.view.Surface
import org.json.JSONObject

/**
 * The resident `:core` process: a `specialUse` foreground service that hosts the Rust core.
 *
 * This class is deliberately thin. It owns the Android pieces that need a JVM (foreground
 * service lifecycle, notification, Binder) and wires [AndroidFacts] and [AndroidEffects] to the
 * daemon through [CoreLink]. Closing every UI window only drops the Binder callbacks; the
 * service, the Linux guest and SSH keep running.
 */
class RuntimeCoreService : Service() {
    private lateinit var link: CoreLink
    private lateinit var facts: AndroidFacts
    private lateinit var effects: AndroidEffects
    private lateinit var gamePerfHint: GamePerfHint
    private lateinit var display: DisplayHost
    private val callbacks = object : RemoteCallbackList<IRuntimeCoreCallback>() {
        // A UI process that died counts as "desktop detached".
        override fun onCallbackDied(callback: IRuntimeCoreCallback) = reportUiAttached()
    }
    private val deliveryThread = HandlerThread("core-ui-delivery").apply { start() }
    private val delivery = Handler(deliveryThread.looper)

    @Volatile private var latestSnapshot = ""
    private var lastDeliveredAt = 0L
    private var deliveryScheduled = false
    private var notificationText = ""

    private val binder = object : IRuntimeCore.Stub() {
        override fun getSnapshot(): String = latestSnapshot

        override fun registerCallback(callback: IRuntimeCoreCallback?) {
            callback ?: return
            callbacks.register(callback)
            reportUiAttached()
            if (latestSnapshot.isNotEmpty()) runCatching { callback.onSnapshot(latestSnapshot) }
        }

        override fun unregisterCallback(callback: IRuntimeCoreCallback?) {
            callback ?: return
            callbacks.unregister(callback)
            reportUiAttached()
        }

        override fun request(op: String?, argsJson: String?): String {
            val args = runCatching { JSONObject(argsJson.orEmpty().ifBlank { "{}" }) }.getOrElse {
                return JSONObject().put("ok", false).put("error", "arguments are not a JSON object").toString()
            }
            // Display operations (windows, clipboard, input method) are served by the display
            // core in this process; everything else is the daemon's.
            if (op == "display_request") return display.request(args.optString("request"), args.optJSONObject("args")).toString()
            return link.request(op.orEmpty(), args).toString()
        }

        override fun attachDesktopSurface(surface: Surface?, width: Int, height: Int, owner: IBinder?): String {
            surface ?: return JSONObject().put("ok", false).put("error", "surface is null").toString()
            return runCatching { display.attach(surface, width, height, owner) }
                .getOrElse { JSONObject().put("ok", false).put("error", "${it.javaClass.simpleName}: ${it.message}").toString() }
        }

        override fun detachDesktopSurface() {
            runCatching { display.detach() }.onFailure { Log.w(CoreLink.TAG, "detach failed", it) }
        }

        override fun attachOutputSurface(window: Int, surface: Surface?, width: Int, height: Int, owner: IBinder?): String {
            surface ?: return JSONObject().put("ok", false).put("error", "surface is null").toString()
            return runCatching { display.attachOutput(window, surface, width, height, owner) }
                .getOrElse { JSONObject().put("ok", false).put("error", "${it.javaClass.simpleName}: ${it.message}").toString() }
        }

        override fun detachOutputSurface(window: Int) {
            runCatching { display.detachOutput(window) }.onFailure { Log.w(CoreLink.TAG, "detach of output $window failed", it) }
        }

        override fun openDisplayChannel(): Array<ParcelFileDescriptor>? = runCatching { display.channel() }.getOrNull()
    }

    override fun onCreate() {
        super.onCreate()
        startForeground(NOTIFICATION_ID, buildNotification("Starting…"), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        // A service that was only created through bindService() is destroyed with its last
        // binding, which would stop Linux and SSH when the UI process goes away (observed on
        // PUI 6.3.1 when the launcher's startForegroundService() call did not take effect).
        // Starting itself makes the service "started" no matter how it was created.
        runCatching { startService(Intent(this, RuntimeCoreService::class.java)) }
            .onFailure { Log.w(CoreLink.TAG, "could not mark the service as started", it) }
        effects = AndroidEffects(this) { status -> link.post("android_status", JSONObject().put("status", status)) }
        gamePerfHint = GamePerfHint(this)
        link = CoreLink(
            this,
            ::onSnapshot,
            onConnected = {
                facts.resend()
                reportUiAttached()
                // AVF observer: the framework's side of what this device offers, on every start.
                runCatching { link.post("android_avf", AvfFacts.collect(this)) }.onFailure { Log.w(CoreLink.TAG, "AVF facts failed", it) }
            },
            onCall = { op, args -> display.call(op, args) },
        )
        display = DisplayHost(this) { op, args -> link.post(op, args) }
        display.start()
        facts = AndroidFacts(this) { op, args -> link.post(op, args) }
        link.start()
        facts.start()
        Log.i(CoreLink.TAG, "RuntimeCoreService created in process ${android.os.Process.myPid()}")
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_STICKY

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onDestroy() {
        facts.stop()
        display.stop()
        link.stop()
        gamePerfHint.release()
        effects.release()
        callbacks.kill()
        deliveryThread.quitSafely()
        super.onDestroy()
    }

    private fun onSnapshot(json: String) {
        latestSnapshot = json
        // Platform effects are applied immediately: a wake lock must not wait for UI pacing.
        runCatching {
            val snapshot = JSONObject(json)
            val desktop = snapshot.optJSONObject("desktop")
            display.onSnapshot(desktop)
            val gameActive = snapshot.optJSONObject("game")?.optBoolean("active") == true
            val displayFps = desktop?.optJSONObject("display")?.optDouble("fps", 0.0) ?: 0.0
            gamePerfHint.setGameActive(gameActive, displayFps)
            val android = snapshot.optJSONObject("android") ?: return@runCatching
            effects.apply(android)
            updateNotification(android.optString("notification"))
        }.onFailure { Log.w(CoreLink.TAG, "cannot apply snapshot", it) }
        scheduleDelivery()
    }

    /** UI telemetry is paced to about 1 Hz (PERF-K011); the newest snapshot always wins. */
    @Synchronized
    private fun scheduleDelivery() {
        if (deliveryScheduled || callbacks.registeredCallbackCount == 0) return
        deliveryScheduled = true
        val wait = (lastDeliveredAt + UI_INTERVAL_MS - SystemClock.uptimeMillis()).coerceAtLeast(0)
        delivery.postDelayed({
            synchronized(this) {
                deliveryScheduled = false
                lastDeliveredAt = SystemClock.uptimeMillis()
            }
            val snapshot = latestSnapshot
            val count = callbacks.beginBroadcast()
            for (index in 0 until count) runCatching { callbacks.getBroadcastItem(index).onSnapshot(snapshot) }
            callbacks.finishBroadcast()
        }, wait)
    }

    /** The core ignores repeats, so this is sent whenever the callback set may have changed. */
    private fun reportUiAttached() {
        link.post("ui_attached", JSONObject().put("attached", callbacks.registeredCallbackCount > 0))
    }

    @Synchronized
    private fun updateNotification(text: String) {
        if (text.isEmpty() || text == notificationText) return
        notificationText = text
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, buildNotification(text))
    }

    private fun buildNotification(text: String): Notification {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL_ID, "SpatialVBox runtime", NotificationManager.IMPORTANCE_LOW)
        )
        return Notification.Builder(this, CHANNEL_ID)
            .setContentTitle("SpatialVBox")
            .setContentText(text)
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .build()
    }

    companion object {
        private const val CHANNEL_ID = "spatialvbox-core"
        private const val NOTIFICATION_ID = 5001
        private const val UI_INTERVAL_MS = 1_000L

        /** Starts the resident service. Call from a foreground component (the launcher activity). */
        fun start(context: Context) {
            context.startForegroundService(Intent(context, RuntimeCoreService::class.java))
        }
    }
}
