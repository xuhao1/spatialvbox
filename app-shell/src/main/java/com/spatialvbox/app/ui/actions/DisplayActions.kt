package com.spatialvbox.app.ui.actions

import android.content.Context
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.control.GameActions
import com.spatialvbox.app.desktop.DesktopSession
import com.spatialvbox.app.desktop.GameInput
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.ui.viewport.ViewportPrefs
import org.json.JSONObject

/** Desktop, display and GPU operations, and the UI-process side of windows and the Stage. */
object DisplayActions {
    fun desktop(key: String, value: Any) = Core.set("desktop_set", key, value)

    fun gpu(key: String, value: Any) = Core.set("gpu_set", key, value)

    fun probeGpu() = Core.send("gpu_probe")

    fun restartSession() = Core.send("desktop_restart", JSONObject().put("unit", "session"))

    fun game(key: String, value: Any) = Core.set("game_set", key, value)

    fun offlineMode(on: Boolean) = Core.local { GameActions.offlineProof(on) }

    /** Turns the desktop on if needed and opens its window. */
    fun startDesktop(context: Context, snapshot: CoreSnapshot) {
        val width = snapshot.desktop.width
        val height = snapshot.desktop.height
        if (snapshot.desktop.enabled) {
            openWindow(context, width, height)
        } else {
            Core.send("desktop_set", JSONObject().put("enabled", true)) { if (it.optBoolean("ok")) DesktopSession.openWindow(context, width, height) }
        }
    }

    fun openWindow(context: Context, width: Int, height: Int) = Core.local { DesktopSession.openWindow(context, width, height) }

    fun hideWindow(context: Context) = Core.local { DesktopSession.closeWindow(context) }

    /** Stops the desktop session (programs on it close) and closes its window. */
    fun stopDesktop(context: Context) {
        Core.local { DesktopSession.closeWindow(context) }
        desktop("enabled", false)
    }

    fun enterStage(context: Context) = Core.local { StageDesktop.enter(context, ViewportPrefs.stageImmersive.value) }

    fun leaveStage(context: Context) = Core.local { StageDesktop.leave(context) }

    fun capturePointer(window: Int, on: Boolean) = Core.local { GameInput.userCapture(window, on) }

    fun openCodeServer(context: Context, snapshot: CoreSnapshot) {
        if (snapshot.desktop.codeServerEnabled) {
            Core.local { DesktopSession.openInBrowser(context, snapshot.desktop.codeServerUrl) }
        } else {
            Core.send("desktop_set", JSONObject().put("code_server", JSONObject().put("enabled", true))) { DesktopSession.openInBrowser(context, snapshot.desktop.codeServerUrl) }
        }
    }

    fun codeServer(enabled: Boolean) = Core.send("desktop_set", JSONObject().put("code_server", JSONObject().put("enabled", enabled)))
}
