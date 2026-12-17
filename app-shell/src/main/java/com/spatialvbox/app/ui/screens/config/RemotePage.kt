package com.spatialvbox.app.ui.screens.config

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextArea
import com.spatialvbox.app.R
import com.spatialvbox.app.control.ControlPanelModel
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.control.SshKey
import com.spatialvbox.app.ui.actions.DisplayActions
import com.spatialvbox.app.ui.actions.RemoteActions
import com.spatialvbox.app.ui.actions.VmActions
import com.spatialvbox.app.ui.components.ConfirmDialog
import com.spatialvbox.app.ui.components.CopyBlock
import com.spatialvbox.app.ui.components.CopyIconButton
import com.spatialvbox.app.ui.components.QuietButton
import com.spatialvbox.app.ui.components.RowDivider
import com.spatialvbox.app.ui.components.SegmentSetting
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SettingRow
import com.spatialvbox.app.ui.components.SwitchSetting
import com.spatialvbox.app.ui.components.ValueSetting
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.theme.str

@Composable
internal fun RemotePage(id: MachineId, s: CoreSnapshot) {
    val ssh = s.ssh
    val vm = s.stage3.vm
    if (id == MachineId.AlpineVm) {
        SettingGroup {
            SegmentSetting(
                R.drawable.ic_svb_terminal, str(R.string.res_ssh_entry), str(R.string.ssh_entry_hint, ssh.port),
                listOf("HostExec" to str(R.string.ssh_entry_ubuntu), "PortForward" to str(R.string.ssh_entry_vm)), vm.wantedSshEntry, "SSH entry",
            ) { VmActions.set("ssh_entry", it) }
        }
        return
    }

    val lan = s.net.lanAddresses.firstOrNull()
    val lanReachable = s.net.listeners.any { it.listening && it.target.endsWith(":${ssh.port}") }
    SettingGroup(str(R.string.ssh_server)) {
        ValueSetting(
            R.drawable.ic_svb_terminal, str(R.string.ssh_server),
            if (ssh.running) str(R.string.ssh_listening, ssh.listen) else str(R.string.ssh_stopped, ssh.error).trim(),
            str(R.string.ssh_key_only), if (ssh.running) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.alert,
        )
        RowDivider()
        SettingRow(R.drawable.ic_svb_key, str(R.string.ssh_host_key), ssh.hostKeyFingerprint.ifEmpty { str(R.string.ssh_host_key_none) }) {
            if (ssh.hostKeyFingerprint.isNotEmpty()) CopyIconButton("Copy host key fingerprint", ssh.hostKeyFingerprint)
        }
        RowDivider()
        SettingRow(R.drawable.ic_svb_shield, str(R.string.ssh_rescue), str(R.string.ssh_rescue_hint))
    }

    SettingGroup(str(R.string.ssh_connect)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(str(R.string.ssh_connect_usb), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
            CopyBlock(ControlPanelModel.usbForwardCommands(listOf(ssh.port)), "Copy adb forward command")
            Text(str(R.string.ssh_connect_config), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
            CopyBlock(ControlPanelModel.sshConfig(ssh.port, lan, lanReachable).lines(), "Copy SSH Config")
        }
    }

    SettingGroup(str(R.string.ssh_sessions, ssh.connections.size)) {
        if (ssh.connections.isEmpty()) Text(str(R.string.ssh_sessions_none), Modifier.padding(horizontal = 16.dp, vertical = 10.dp), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
        ssh.connections.forEachIndexed { index, connection ->
            if (index > 0) RowDivider()
            Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(connection.client.ifEmpty { str(R.string.ssh_forward_only) }, style = PicoTheme.typography.bodyLarge, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1)
                    connection.sessions.forEach {
                        Text(
                            listOf(it.target, it.kind.lowercase(), it.tty, it.command.take(60)).filter(String::isNotEmpty).joinToString(" · "),
                            style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                QuietButton(str(R.string.ssh_disconnect), "Disconnect SSH ${connection.pid}") { RemoteActions.disconnect(connection.pid) }
            }
        }
    }

    AuthorizedKeys(ssh.keys)
    CodeServerGroup(s)
}

@Composable
private fun AuthorizedKeys(keys: List<SshKey>) {
    var removing by remember { mutableStateOf<SshKey?>(null) }
    var pasted by remember { mutableStateOf("") }
    SettingGroup(str(R.string.ssh_keys, keys.size)) {
        keys.forEach { key ->
            Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text("${key.type} ${key.comment}".trim(), style = PicoTheme.typography.bodyLarge, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(key.fingerprint, style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                QuietButton(str(R.string.action_remove), "Remove key ${key.comment.ifEmpty { key.fingerprint.takeLast(8) }}") { removing = key }
            }
            RowDivider()
        }
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            TextArea(
                value = pasted, onValueChange = { pasted = it }, minLines = 2, maxLines = 4,
                modifier = Modifier.fillMaxWidth().semantics { contentDescription = "Public key to add" },
                placeholder = { Text(str(R.string.ssh_key_placeholder)) },
            )
            QuietButton(str(R.string.ssh_add_key), "Add key", enabled = pasted.isNotBlank(), icon = R.drawable.ic_svb_plus) { RemoteActions.addKey(pasted) { ok -> if (ok) pasted = "" } }
        }
    }
    removing?.let { key ->
        ConfirmDialog(str(R.string.confirm_remove_key_title), str(R.string.confirm_remove_key, key.comment.ifEmpty { key.fingerprint }), danger = true, onConfirm = { RemoteActions.removeKey(key.fingerprint) }, onDismiss = { removing = null })
    }
}

/** code-server ("VS Code Web"): switch, health, the password it asks for once per browser. */
@Composable
private fun CodeServerGroup(s: CoreSnapshot) {
    val context = LocalContext.current
    val desktop = s.desktop
    var reveal by remember { mutableStateOf(false) }
    SettingGroup(str(R.string.code_title)) {
        SwitchSetting(
            R.drawable.ic_svb_computer, str(R.string.code_title),
            if (!desktop.codeServerInstalled) str(R.string.code_not_installed) else listOf("127.0.0.1:${desktop.codeServerPort}", desktop.codeServerState, desktop.codeServerDetail).filter(String::isNotEmpty).joinToString(" · "),
            desktop.codeServerEnabled, "code-server", enabled = desktop.codeServerInstalled,
        ) { DisplayActions.codeServer(it) }
        if (desktop.codeServerRequiresPassword && desktop.codeServerPassword.isNotEmpty()) {
            RowDivider()
            SettingRow(R.drawable.ic_svb_lock, str(R.string.code_password), if (reveal) desktop.codeServerPassword else "••••••••••••") {
                QuietButton(str(if (reveal) R.string.action_hide else R.string.action_show), "Show code-server password", state = if (reveal) "shown" else "hidden") { reveal = !reveal }
                CopyIconButton("Copy code-server password", desktop.codeServerPassword, "code-server password")
            }
        }
        RowDivider()
        SettingRow(null, str(R.string.code_open), str(R.string.code_open_hint, desktop.codeServerPort)) {
            QuietButton(str(R.string.action_open), "Open code-server", enabled = desktop.codeServerEnabled, icon = R.drawable.ic_svb_open) { DisplayActions.openCodeServer(context, s) }
        }
    }
}
