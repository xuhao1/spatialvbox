package com.spatialvbox.app.stage0

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.BatteryManager
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import java.io.File
import java.io.FileWriter

/**
 * PSW-01 measurement harness for the K0 sleep / stay-awake gate.
 *
 * While running it samples CLOCK_MONOTONIC (stops during suspend) and CLOCK_BOOTTIME (keeps
 * counting) once per second into `files/stage0/heartbeat.csv`. A growing difference between the
 * two clocks, or a gap between samples, means the process was suspended or frozen.
 *
 * This is deliberately not the Stage 1 `:core` service; it carries no runtime responsibilities.
 */
class HeartbeatService : Service() {
    private var wakeLock: PowerManager.WakeLock? = null
    private var sampler: Thread? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopSelf()
            return START_NOT_STICKY
        }
        val holdWakeLock = intent?.getBooleanExtra(EXTRA_WAKELOCK, true) ?: true
        startForeground(NOTIFICATION_ID, buildNotification(holdWakeLock), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        stopSampling()
        if (holdWakeLock) {
            wakeLock =
                getSystemService(PowerManager::class.java)
                    .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "spatialvbox:stage0-heartbeat")
                    .apply { acquire() }
        }
        startSampling(holdWakeLock)
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        stopSampling()
        super.onDestroy()
    }

    private fun startSampling(holdWakeLock: Boolean) {
        val file = csvFile(this)
        val power = getSystemService(PowerManager::class.java)
        val battery = getSystemService(BatteryManager::class.java)
        running = true
        wakeLockHeld = holdWakeLock
        sampler =
            Thread({
                FileWriter(file, false).use { out ->
                    out.write("seq,realtime_ms,monotonic_ns,boottime_ns,interactive,wakelock,charging\n")
                    var seq = 0L
                    try {
                        while (!Thread.currentThread().isInterrupted) {
                            val clocks = NativeProbes.clocks()
                            out.write(
                                "${seq++},${clocks[2] / 1_000_000},${clocks[0]},${clocks[1]}," +
                                    "${if (power.isInteractive) 1 else 0},${if (holdWakeLock) 1 else 0}," +
                                    "${if (battery.isCharging) 1 else 0}\n"
                            )
                            out.flush()
                            Thread.sleep(SAMPLE_INTERVAL_MS)
                        }
                    } catch (_: InterruptedException) {
                        // Service stopped.
                    }
                }
            }, "stage0-heartbeat").also { it.start() }
        Log.i(Stage0Store.TAG, "heartbeat started wakelock=$holdWakeLock file=$file")
    }

    private fun stopSampling() {
        sampler?.interrupt()
        sampler?.join(2_000)
        sampler = null
        wakeLock?.takeIf { it.isHeld }?.release()
        wakeLock = null
        running = false
        wakeLockHeld = false
    }

    private fun buildNotification(holdWakeLock: Boolean): Notification {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL_ID, "Stage 0 heartbeat", NotificationManager.IMPORTANCE_LOW)
        )
        return Notification.Builder(this, CHANNEL_ID)
            .setContentTitle("SpatialVBox Stage 0 heartbeat")
            .setContentText(if (holdWakeLock) "Sampling clocks with PARTIAL_WAKE_LOCK" else "Sampling clocks, no wake lock")
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .build()
    }

    companion object {
        const val ACTION_STOP = "com.spatialvbox.app.stage0.HEARTBEAT_STOP"
        const val EXTRA_WAKELOCK = "wakelock"
        const val SAMPLE_INTERVAL_MS = 1_000L
        private const val CHANNEL_ID = "stage0-heartbeat"
        private const val NOTIFICATION_ID = 4001

        @Volatile var running: Boolean = false
            private set
        @Volatile var wakeLockHeld: Boolean = false
            private set

        fun csvFile(context: Context) = File(Stage0Store.stage0Dir(context), "heartbeat.csv")

        fun start(context: Context, holdWakeLock: Boolean) {
            context.startForegroundService(
                Intent(context, HeartbeatService::class.java).putExtra(EXTRA_WAKELOCK, holdWakeLock)
            )
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, HeartbeatService::class.java))
        }
    }
}
