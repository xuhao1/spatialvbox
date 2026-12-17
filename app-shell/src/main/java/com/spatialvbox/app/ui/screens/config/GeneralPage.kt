package com.spatialvbox.app.ui.screens.config

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextField
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.actions.DisplayActions
import com.spatialvbox.app.ui.actions.RuntimeActions
import com.spatialvbox.app.ui.actions.VmActions
import com.spatialvbox.app.ui.components.ActionSetting
import com.spatialvbox.app.ui.components.ConfirmDialog
import com.spatialvbox.app.ui.components.QuietButton
import com.spatialvbox.app.ui.components.RowDivider
import com.spatialvbox.app.ui.components.SegmentSetting
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SettingRow
import com.spatialvbox.app.ui.components.ValueSetting
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.MachineModel
import com.spatialvbox.app.ui.model.WizardModel
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text

@Composable
internal fun GeneralPage(id: MachineId, s: CoreSnapshot) {
    val agent = s.stage3.agent
    val vm = s.stage3.vm
    SettingGroup {
        ValueSetting(R.drawable.ic_svb_edit, str(R.string.general_name), MachineModel.name(id).text(), str(R.string.general_name_hint))
        RowDivider()
        ValueSetting(
            R.drawable.ic_svb_cube, str(R.string.general_backend),
            if (id == MachineId.AlpineVm) listOf("QEMU", vm.qemuVersion).filter { it.isNotEmpty() }.joinToString(" ") else s.runtime.backend.ifEmpty { "—" },
            str(if (id == MachineId.AlpineVm) R.string.general_backend_qemu_hint else R.string.general_backend_hint),
        )
        RowDivider()
        ValueSetting(
            R.drawable.ic_svb_computer, str(R.string.general_system),
            if (id == MachineId.AlpineVm) vm.guestOs.ifEmpty { "—" } else s.runtime.guestOs.ifEmpty { "—" },
            if (id == MachineId.AlpineVm) "" else str(if (s.runtime.systemd) R.string.general_systemd_yes else R.string.general_systemd_no),
        )
        if (id != MachineId.AlpineVm) {
            RowDivider()
            ValueSetting(
                R.drawable.ic_svb_shield, str(R.string.general_agent),
                if (agent.connected) str(R.string.general_agent_connected, agent.version.ifEmpty { agent.kind }) else str(R.string.general_agent_disconnected),
                valueColor = if (agent.connected) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.labelSecondary,
            )
        }
    }

    when (id) {
        MachineId.Ubuntu -> {
            SettingGroup(str(R.string.res_memory)) {
                SliderSetting(
                    R.drawable.ic_svb_memory, str(R.string.memory_soft), str(R.string.memory_hint, Labels.megabytes(s.ram.hardMb)),
                    value = s.ram.softMb.toFloat(), range = WizardModel.MIN_SOFT_MB.toFloat()..WizardModel.MAX_SOFT_MB.toFloat(), name = "Memory soft limit",
                    format = { Labels.megabytes(WizardModel.snapSoft(it.toInt()).toLong()) }, snap = { WizardModel.snapSoft(it.toInt()).toFloat() },
                ) { RuntimeActions.setMemory(it.toInt()) }
                RowDivider()
                ValueSetting(null, str(R.string.memory_hard), Labels.megabytes(s.ram.hardMb), str(R.string.memory_hard_hint))
            }
            var confirm by remember { mutableStateOf(false) }
            SettingGroup(str(R.string.general_maintenance)) {
                ActionSetting(R.drawable.ic_svb_export, str(R.string.backup_title), str(R.string.backup_hint_short), str(R.string.action_open), "Open Environment Backup") { UiNav.go(Route.AppSettings) }
                RowDivider()
                ActionSetting(R.drawable.ic_svb_refresh, str(R.string.action_reinstall), str(R.string.general_reinstall_hint), str(R.string.action_reinstall), "Reinstall Linux") { confirm = true }
            }
            if (confirm) ConfirmDialog(str(R.string.confirm_reinstall_title), str(R.string.confirm_reinstall), str(R.string.action_reinstall), danger = true, onConfirm = { RuntimeActions.reinstall() }, onDismiss = { confirm = false })
        }
        MachineId.GameMode -> GameLauncherGroup(s)
        MachineId.AlpineVm ->
            SettingGroup(str(R.string.general_hardware)) {
                SliderSetting(R.drawable.ic_svb_memory, str(R.string.res_memory), str(R.string.vm_restart_hint), vm.memoryMb.toFloat(), 512f..4096f, "Virtual machine memory", { "${(it / 256f).toInt() * 256} MB" }, { (it / 256f).toInt() * 256f }) {
                    VmActions.set("memory_mb", it.toInt())
                }
                RowDivider()
                SliderSetting(R.drawable.ic_svb_cpu, str(R.string.res_cpu), str(R.string.vm_restart_hint), vm.cpus.toFloat(), 1f..4f, "Virtual machine CPUs", { "${Math.round(it)}" }, { Math.round(it).toFloat() }) {
                    VmActions.set("cpus", Math.round(it))
                }
            }
    }
}

/** What the game session starts: Steam Big Picture or a custom command. */
@Composable
internal fun GameLauncherGroup(s: CoreSnapshot) {
    val game = s.game
    SettingGroup(str(R.string.game_launcher)) {
        SegmentSetting(
            R.drawable.ic_svb_gamepad, str(R.string.game_launcher), str(R.string.game_launcher_hint),
            listOf("SteamBigPicture" to "Steam Big Picture", "Command" to str(R.string.game_launcher_command)),
            if (game.launcher == "Command") "Command" else "SteamBigPicture", "Game launcher",
        ) { DisplayActions.game("launcher", it) }
        if (game.launcher == "Command") {
            RowDivider()
            var command by remember(game.command) { mutableStateOf(game.command) }
            SettingRow(R.drawable.ic_svb_terminal, str(R.string.game_command), str(R.string.game_command_hint), below = {
                TextField(
                    value = command, onValueChange = { command = it }, singleLine = true,
                    modifier = Modifier.fillMaxWidth().semantics { contentDescription = "Game command" },
                    placeholder = { Text(str(R.string.game_command_placeholder)) },
                )
            }) {
                QuietButton(str(R.string.action_apply), "Apply game command", enabled = command.trim() != game.command) { DisplayActions.game("command", command.trim()) }
            }
        }
    }
}
