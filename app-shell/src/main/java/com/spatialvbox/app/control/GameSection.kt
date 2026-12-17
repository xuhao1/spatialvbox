package com.spatialvbox.app.control

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.SegmentControl
import com.pico.spatial.ui.design.SegmentItem
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.desktop.DesktopSession
import com.spatialvbox.app.desktop.GameInput
import com.spatialvbox.app.desktop.StageDesktop
import org.json.JSONObject

/** Operations of the Game Profile, shared by the Game tab, the window strip and the Stage. */
object GameActions {
    /** Guest runner installed by `tools/stage4/install-steam.sh` for 1-click Cyberpunk 2077 launch. */
    const val CYBERPUNK_COMMAND = "/opt/svbox/stage4/cyberpunk2077/run.sh"

    /**
     * Opens the default draggable Planar desktop window for Game Mode (unless the user is already
     * on the curved screen, in which case stay there). Switching to the curved screen is explicit.
     */
    fun openWindow(context: android.content.Context) {
        if (StageDesktop.active.value) return
        val desktop = CoreClient.snapshot.value?.desktop
        DesktopSession.openWindow(context, desktop?.width ?: 1920, desktop?.height ?: 1080)
    }

    /**
     * One tap: the core switches to the lean Wayland game session (XFCE4 and code-server stop,
     * low-latency audio, gamepad bridge, Vulkan presenter) and opens the draggable desktop window.
     */
    fun launch(context: android.content.Context) {
        CoreClient.request("game_set", JSONObject().put("active", true)) { response ->
            if (response.optBoolean("ok")) openWindow(context)
        }
    }

    /** One tap: launch Steam Big Picture (Pegasus Frontend + gameOS) in the draggable window. */
    fun launchBigPicture(context: android.content.Context) {
        CoreClient.request("game_set", JSONObject().put("active", true).put("launcher", "SteamBigPicture")) { response ->
            if (response.optBoolean("ok")) openWindow(context)
        }
    }

    /** One tap: launch the Cyberpunk 2077 test kit directly in the draggable window. */
    fun launchCyberpunk2077(context: android.content.Context) {
        CoreClient.request(
            "game_set",
            JSONObject().put("active", true).put("launcher", "Command").put("command", CYBERPUNK_COMMAND),
        ) { response ->
            if (response.optBoolean("ok")) openWindow(context)
        }
    }

    fun leave(context: android.content.Context) {
        StageDesktop.leave(context)
        CoreClient.request("game_set", JSONObject().put("active", false))
    }

    /** The offline proof: network mode None while the game keeps running, and back. */
    fun offlineProof(on: Boolean) = CoreClient.request("game_offline", JSONObject().put("enabled", on))
}

/**
 * "Game" tab: Game Mode in one tap, the offline proof, and the facts a sceptic asks for (which
 * GPU path presents, is a copy involved, what the controller and the audio path are doing).
 * Like every tab it renders the snapshot and sends operations; it keeps no state of its own.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun GameSection(game: GameInfo, ram: RamInfo) {
    val context = LocalContext.current
    val captured by GameInput.capturedWindow.collectAsState()

    Card("Game Mode") {
        Fact("State", GameModel.headline(game), if (game.active) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.labelPrimary)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (game.active) {
                Action("Leave Game Mode", "Leave Game Mode", "on") { GameActions.leave(context) }
                Action("Open window", "Open Desktop") { GameActions.openWindow(context) }
                Action("Open curved screen", "Launch Stage") { StageDesktop.enter(context) }
                if (game.launcher == "Command") {
                    Action("Launch Steam Big Picture", "Launch Steam Big Picture") { GameActions.launchBigPicture(context) }
                } else {
                    Action("Test Cyberpunk 2077", "Launch Cyberpunk 2077") { GameActions.launchCyberpunk2077(context) }
                }
                Action("Restart launcher") { CoreClient.request("desktop_restart", JSONObject().put("unit", "session")) }
            } else {
                Action("Launch Steam Big Picture", "Launch Steam Big Picture", "off") { GameActions.launchBigPicture(context) }
                Action("Test Cyberpunk 2077", "Launch Cyberpunk 2077", "off") { GameActions.launchCyberpunk2077(context) }
                if (game.launcher == "Command" && game.command.isNotBlank() && game.command.trim() != GameActions.CYBERPUNK_COMMAND) {
                    Action(GameModel.launchLabel(game.launcher), "Launch Game Mode", "off") { GameActions.launch(context) }
                }
            }
        }
        Body("Stops the XFCE4 desktop and code-server, switches to the Wayland game session, turns on low-latency audio and the controller bridge, and opens a draggable desktop window. Switch to the curved screen anytime from the control bar; leaving puts every setting back.")
        GameModel.missing(game.installed, game.launcher).forEach { Body("Not installed in Linux: $it", PicoTheme.colorScheme.alert) }
        GameModel.blockers(game.installed, game.launcher).forEach { Body(it, PicoTheme.colorScheme.alert) }
        Fact("Memory given back", GameModel.reclaim(game.reclaim))
        Fact("Linux memory now", "${ram.guestMb} MB used · limits ${game.ramSoftMb} / ${game.ramHardMb} MB · ${ram.availableMb ?: 0} MB available to the system")
        Body("What the session starts:")
        SegmentControl {
            SegmentItem(selected = game.launcher != "Command", onClick = { CoreClient.request("game_set", JSONObject().put("launcher", "SteamBigPicture")) }, title = { Text("Steam Big Picture") })
            SegmentItem(selected = game.launcher == "Command", onClick = { CoreClient.request("game_set", JSONObject().put("launcher", "Command")) }, title = { Text("Custom command") })
        }
        if (game.launcher == "Command") Fact("Command", GameModel.commandText(game.command))
        SwitchRow("MangoHud overlay (FPS, frame time, GPU, driver, RAM)", game.mangohud) { CoreClient.request("game_set", JSONObject().put("mangohud", it)) }
    }

    Card("Offline proof") {
        Fact("Network", GameModel.offline(game, System.currentTimeMillis()), if (game.offlineProof) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.labelPrimary)
        SwitchRow("Offline Proof: switch the network mode to None while the game runs", game.offlineProof) { GameActions.offlineProof(it) }
        Body("With the mode None nothing in Linux can reach a network and nothing can reach it: a game that keeps rendering is running on this headset, not streamed from a PC. Switching it off returns to the mode you had.")
    }

    Card("Presentation and input") {
        Fact("Presenter", GameModel.presenter(game))
        Fact("Zero-copy frames", GameModel.zeroCopy(game), if (game.clientPixelFailures > 0) PicoTheme.colorScheme.error else PicoTheme.colorScheme.labelPrimary)
        Body("Which GPU interface draws the screens:")
        SegmentControl {
            listOf("Auto" to "Auto", "Vulkan" to "Vulkan", "Egl" to "EGL (fallback)").forEach { (value, label) ->
                SegmentItem(
                    selected = game.presenterPreference.equals(value, ignoreCase = true),
                    onClick = { CoreClient.request("desktop_set", JSONObject().put("presenter", value)) },
                    title = { Text(label) },
                )
            }
        }
        Fact("Controllers", GameModel.gamepad(game))
        Fact("Pointer", GameModel.pointer(game, captured))
        Fact("Audio", GameModel.audio(game.audio))
    }
}
