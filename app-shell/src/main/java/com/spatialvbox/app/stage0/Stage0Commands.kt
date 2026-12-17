package com.spatialvbox.app.stage0

import android.content.Context
import android.net.LocalServerSocket
import android.os.Process
import android.util.Log
import com.spatialvbox.app.stage0.probes.ExecProbes
import com.spatialvbox.app.stage0.probes.PhantomProbes

/**
 * Stage 0 automation commands, so evidence can be collected without wearing the headset.
 *
 * Commands: run_all | run (id) | heartbeat_start (wakelock=true|false) | heartbeat_stop |
 * phantom (count, seconds) | net_start | net_stop | guest (sh) | open_srt / open_sv (size=S|M|L) |
 * close_windows | capture | close_ui | desktop_open | desktop_close | open_url (url) |
 * panel_tab (tab, scroll) | stage_enter (immersive, level) | stage_leave | stage_sides (on) |
 * stage_status | linux_windows | window_hide (id) | ime_commit (text, window) |
 * ime_preedit (text, window) | ime_status | clip_host (text) | clip_read
 *
 * Two transports reach [execute]:
 *  - [Stage0ControlSocket]: `adb forward tcp:<port> localabstract:spatialvbox-stage0`, then one
 *    tab-separated line `command<TAB>key=value...`. This is the reliable path.
 *  - [Stage0CommandReceiver]: `adb shell am broadcast`. PUI 6.3.1 was observed to defer broadcasts
 *    to third-party apps indefinitely (even the foreground one), so it is only a convenience.
 */
object Stage0Commands {
    fun execute(context: Context, command: String, args: Map<String, String>): String {
        val app = context.applicationContext
        Stage0Store.init(app)
        Log.i(Stage0Store.TAG, "command: $command $args")
        when (command) {
            "run_all" -> Stage0Store.runAuto()
            "run" -> Stage0Store.run(args["id"] ?: return "missing id")
            "heartbeat_start" -> Stage0Actions.startHeartbeat(app, args["wakelock"]?.toBoolean() ?: true)
            "heartbeat_stop" -> Stage0Actions.stopHeartbeat(app)
            "phantom" -> {
                args["count"]?.toIntOrNull()?.let { PhantomProbes.childCount = it }
                args["seconds"]?.toIntOrNull()?.let { PhantomProbes.soakSeconds = it }
                Stage0Actions.runPhantomSoak()
            }
            "net_start" -> Stage0Actions.startNetServers(app)
            "net_stop" -> Stage0Actions.stopNetServers()
            "guest" -> {
                args["sh"]?.let { ExecProbes.guestScript = it }
                Stage0Store.run("proot_guest", soak = true)
            }
            "open_srt" -> Stage0Actions.openDisplayWindow(app, DisplayAb.SRT_WINDOW, size(args))
            "open_sv" -> Stage0Actions.openDisplayWindow(app, DisplayAb.SV_WINDOW, size(args))
            "close_windows" -> Stage0Actions.closeDisplayWindows(app)
            "capture" -> PixelCapture.captureAll(app)
            // Stage 1: close the control window like the user would; `:core` must keep running.
            "close_ui" -> if (!com.spatialvbox.app.platform.LaunchActivity.closeWindow()) return "no window"
            // Stage 2 desktop window and browser launch, the same code paths as the panel buttons.
            "desktop_open" -> {
                val desktop = com.spatialvbox.app.control.CoreClient.snapshot.value?.desktop
                com.spatialvbox.app.desktop.DesktopSession.openWindow(app, desktop?.width ?: 1920, desktop?.height ?: 1080)
            }
            "desktop_close" -> com.spatialvbox.app.desktop.DesktopSession.closeWindow(app)
            // Evidence capture: show one control-panel tab at a scroll offset (pixels).
            "panel_tab" ->
                if (!com.spatialvbox.app.control.ControlPanelNav.show(args["tab"] ?: return "missing tab", args["scroll"]?.toIntOrNull() ?: 0)) return "unknown tab"
            // Stage 3: the same code paths as the panel's buttons and the windows' strips.
            "stage_enter" -> {
                com.spatialvbox.app.desktop.StageDesktop.levelToHorizon.value = args["level"]?.toBoolean() ?: true
                com.spatialvbox.app.desktop.StageDesktop.flatScreens.value = args["flat"]?.toBoolean() ?: false
                com.spatialvbox.app.desktop.StageDesktop.probe.value = args["probe"]?.toBoolean() ?: false
                com.spatialvbox.app.desktop.StageDesktop.enter(app, args["immersive"]?.toBoolean() ?: false)
            }
            "stage_leave" -> com.spatialvbox.app.desktop.StageDesktop.leave(app)
            "stage_sides" -> com.spatialvbox.app.desktop.StageDesktop.sideScreens.value = args["on"]?.toBoolean() ?: true
            "stage_status" ->
                return "active=${com.spatialvbox.app.desktop.StageDesktop.active.value} status=${com.spatialvbox.app.desktop.StageDesktop.status.value} scene=${com.spatialvbox.app.desktop.StageDesktop.scene.value}"
            "linux_windows" -> return "opened=${com.spatialvbox.app.desktop.LinuxWindows.openedIds()} composed=${com.spatialvbox.app.desktop.LinuxWindows.composedIds()}"
            "window_hide" -> com.spatialvbox.app.desktop.LinuxWindows.dismiss(app, args["id"]?.toIntOrNull() ?: return "missing id")
            // What the input-method strip sends when the Android IME commits `text` (UTF-8).
            "ime_commit" -> {
                val text = args["text"] ?: return "missing text"
                val steps = com.spatialvbox.app.desktop.ImeModel.step(com.spatialvbox.app.desktop.ImeModel.SENTINEL + text, -1, -1)
                com.spatialvbox.app.desktop.ImeBridge.commit(args["window"]?.toIntOrNull() ?: 0, steps.commit)
            }
            "ime_preedit" -> com.spatialvbox.app.desktop.ImeBridge.preedit(args["window"]?.toIntOrNull() ?: 0, args["text"].orEmpty())
            "ime_status" -> return "commits=${com.spatialvbox.app.desktop.ImeBridge.commits} last=${com.spatialvbox.app.desktop.ImeBridge.lastResult}"
            // Puts `text` on the Android clipboard like another app would; the bridge carries it on.
            "clip_host" -> {
                val text = args["text"] ?: return "missing text"
                val done = java.util.concurrent.CountDownLatch(1)
                var how = "timeout"
                android.os.Handler(android.os.Looper.getMainLooper()).post {
                    app.getSystemService(android.content.ClipboardManager::class.java)?.setPrimaryClip(android.content.ClipData.newPlainText("test", text))
                    how =
                        if (com.spatialvbox.app.desktop.ClipboardBridge.pushHost(app)) {
                            "read back from the Android clipboard and sent"
                        } else {
                            // Android only lets a focused window read the clipboard, and nobody
                            // is wearing the headset: hand the same text to the bridge directly.
                            com.spatialvbox.app.desktop.ClipboardBridge.sendToGuest(text)
                            "Android clipboard set; not readable without window focus, text handed to the bridge directly"
                        }
                    done.countDown()
                }
                done.await(5, java.util.concurrent.TimeUnit.SECONDS)
                return how
            }
            "clip_read" -> {
                val clip = runCatching { app.getSystemService(android.content.ClipboardManager::class.java)?.primaryClip?.getItemAt(0)?.coerceToText(app)?.toString() }.getOrNull()
                return "status=${com.spatialvbox.app.desktop.ClipboardBridge.status.value} android=${clip ?: "<unreadable: app not focused>"}"
            }
            // Stage 4: game input. `pointer_capture` is what the window's capture button does.
            "game_input_status" -> return com.spatialvbox.app.desktop.GameInput.status()
            "pointer_capture" -> {
                val window = args["window"]?.toIntOrNull() ?: 0
                val on = args["on"]?.toBoolean() ?: true
                android.os.Handler(android.os.Looper.getMainLooper()).post { com.spatialvbox.app.desktop.GameInput.userCapture(window, on) }
            }
            "open_url" -> if (!com.spatialvbox.app.desktop.DesktopSession.openInBrowser(app, args["url"] ?: return "missing url")) return "cannot open"
            else -> return "unknown command '$command'"
        }
        return "ok"
    }

    private fun size(args: Map<String, String>): DisplayAb.Size =
        runCatching { DisplayAb.Size.valueOf(args["size"] ?: "M") }.getOrDefault(DisplayAb.Size.M)
}

/**
 * Abstract-namespace Unix socket that accepts Stage 0 commands from the adb shell only: the peer
 * uid is checked with SO_PEERCRED, so other apps on the device cannot use it.
 */
object Stage0ControlSocket {
    const val NAME = "spatialvbox-stage0"
    @Volatile private var started = false

    fun start(context: Context) {
        if (started) return
        started = true
        val app = context.applicationContext
        Thread({
            val server =
                try {
                    LocalServerSocket(NAME)
                } catch (e: Exception) {
                    Log.w(Stage0Store.TAG, "control socket unavailable", e)
                    return@Thread
                }
            while (true) {
                val client = try { server.accept() } catch (_: Exception) { break }
                try {
                    val uid = client.peerCredentials.uid
                    if (uid != Process.SHELL_UID && uid != Process.ROOT_UID) {
                        Log.w(Stage0Store.TAG, "control socket: rejected uid $uid")
                        continue
                    }
                    val fields = client.inputStream.bufferedReader().readLine()?.split('\t').orEmpty()
                    val args =
                        fields.drop(1).mapNotNull { field ->
                            field.indexOf('=').takeIf { it > 0 }?.let { field.substring(0, it) to field.substring(it + 1) }
                        }.toMap()
                    val reply = if (fields.isEmpty()) "empty command" else Stage0Commands.execute(app, fields[0], args)
                    client.outputStream.write("$reply\n".toByteArray())
                } catch (e: Exception) {
                    Log.w(Stage0Store.TAG, "control socket: command failed", e)
                } finally {
                    runCatching { client.close() }
                }
            }
        }, "stage0-control").start()
    }
}
