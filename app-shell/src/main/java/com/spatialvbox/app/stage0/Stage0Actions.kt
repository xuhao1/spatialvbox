package com.spatialvbox.app.stage0

import android.content.Context
import android.os.Handler
import android.os.Looper
import com.pico.spatial.ui.platform.containers.closeWindowContainer
import com.pico.spatial.ui.platform.containers.openWindowContainer

/** Side-effecting Stage 0 operations shared by the diagnostics panel and the adb command receiver. */
object Stage0Actions {
    private val main = Handler(Looper.getMainLooper())

    fun startHeartbeat(context: Context, holdWakeLock: Boolean) {
        HeartbeatService.start(context, holdWakeLock)
        refreshLater("k0_heartbeat")
    }

    fun stopHeartbeat(context: Context) {
        HeartbeatService.stop(context)
        refreshLater("k0_heartbeat")
    }

    fun startNetServers(context: Context) {
        NetTestServers.start(context.applicationContext)
        refreshLater("net_servers")
    }

    fun stopNetServers() {
        NetTestServers.stop()
        refreshLater("net_servers")
    }

    fun runPhantomSoak() = Stage0Store.run("phantom_soak", soak = true)

    /** Opens one A/B window. The tag makes each path a single reusable window. */
    fun openDisplayWindow(context: Context, windowId: String, size: DisplayAb.Size) {
        DisplayAb.requestedSize = size
        main.post { context.openWindowContainer(windowId, "stage0") }
        refreshLater("display_ab", delayMs = 4_000)
    }

    fun closeDisplayWindows(context: Context) {
        main.post {
            context.closeWindowContainer(DisplayAb.SRT_WINDOW, "stage0")
            context.closeWindowContainer(DisplayAb.SV_WINDOW, "stage0")
        }
        refreshLater("display_ab", delayMs = 2_000)
    }

    // Service and window state settle asynchronously; re-run the status probe once they have.
    private fun refreshLater(probeId: String, delayMs: Long = 1_500) {
        main.postDelayed({ Stage0Store.run(probeId) }, delayMs)
    }
}
