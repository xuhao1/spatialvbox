package com.spatialvbox.app.ui.screens.config

import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.platform.LocalContext
import com.pico.spatial.ui.design.PicoTheme
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.desktop.ClipboardBridge
import com.spatialvbox.app.desktop.ImeBridge
import com.spatialvbox.app.ui.actions.Core
import com.spatialvbox.app.ui.actions.DisplayActions
import com.spatialvbox.app.ui.components.ActionSetting
import com.spatialvbox.app.ui.components.RowDivider
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SettingRow
import com.spatialvbox.app.ui.components.SwitchSetting
import com.spatialvbox.app.ui.components.ValueSetting
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.UiEnv
import com.spatialvbox.app.ui.theme.str

@Composable
internal fun InputGamePage(s: CoreSnapshot, env: UiEnv) {
    val game = s.game
    SettingGroup(str(R.string.input_title)) {
        SettingRow(R.drawable.ic_svb_keyboard, str(R.string.input_keyboard), str(R.string.input_keyboard_hint))
        RowDivider()
        ValueSetting(
            R.drawable.ic_svb_lock, str(R.string.input_lock_mouse),
            str(
                when {
                    env.capturedWindow >= 0 -> R.string.sum_mouse_locked
                    game.pointerLockWindow != null -> R.string.input_lock_requested
                    else -> R.string.sum_mouse_free
                }
            ),
            str(R.string.input_lock_mouse_hint),
        )
        RowDivider()
        SwitchSetting(
            R.drawable.ic_svb_gamepad, str(R.string.input_gamepad),
            if (game.gamepadPads > 0) str(R.string.res_gamepad_value, game.gamepadPads) else str(R.string.res_gamepad_none),
            game.gamepadState.isNotEmpty() && game.gamepadState != "Off", "Gamepad Passthrough",
        ) { DisplayActions.desktop("gamepad", it) }
    }

    GameLauncherGroup(s)

    SettingGroup(str(R.string.game_title)) {
        SwitchSetting(R.drawable.ic_svb_sliders, str(R.string.game_mangohud), str(R.string.game_mangohud_hint), game.mangohud, "MangoHud") { DisplayActions.game("mangohud", it) }
        RowDivider()
        SwitchSetting(
            R.drawable.ic_svb_offline, str(R.string.game_offline),
            if (game.offlineProof) {
                val seconds = if (game.offlineSinceMs > 0) (env.nowMs - game.offlineSinceMs).coerceAtLeast(0) / 1000 else 0
                str(R.string.hint_offline_for, seconds / 60, seconds % 60)
            } else str(R.string.game_offline_hint),
            game.offlineProof, "Offline Proof",
        ) { DisplayActions.offlineMode(it) }
        RowDivider()
        SwitchSetting(R.drawable.ic_svb_sound_wave, str(R.string.game_low_latency), str(R.string.game_low_latency_hint), game.audio.lowLatency, "Low-Latency Audio") { DisplayActions.desktop("audio_low_latency", it) }
    }
}

@Composable
internal fun SharingPage(id: MachineId, s: CoreSnapshot) {
    val context = LocalContext.current
    if (id == MachineId.AlpineVm) {
        SettingGroup { SettingRow(R.drawable.ic_svb_folder, str(R.string.share_folders), str(R.string.share_vm_hint)) }
        return
    }
    val clipboard by ClipboardBridge.status.collectAsState()
    SettingGroup {
        ActionSetting(
            R.drawable.ic_svb_clipboard, str(R.string.share_clipboard),
            str(R.string.share_clipboard_hint) + if (clipboard.isNotEmpty()) "\n$clipboard" else "",
            str(R.string.share_clipboard_send), "Send Android clipboard to Linux",
        ) { Core.local { ClipboardBridge.pushHost(context) } }
        RowDivider()
        ValueSetting(
            R.drawable.ic_svb_keyboard, str(R.string.share_ime),
            str(if (s.stage3.textInputActive) R.string.sum_ime_text else R.string.sum_ime_keys) + if (ImeBridge.commits > 0) " · ${ImeBridge.lastResult}" else "",
            str(R.string.share_ime_hint), PicoTheme.colorScheme.labelSecondary,
        )
        RowDivider()
        SettingRow(R.drawable.ic_svb_folder, str(R.string.share_folders), str(R.string.share_folders_hint))
    }
}

