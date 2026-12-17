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
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Switch
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextField
import com.spatialvbox.app.R
import com.spatialvbox.app.control.ControlPanelModel
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.control.NetInfo
import com.spatialvbox.app.control.PortRule
import com.spatialvbox.app.ui.actions.NetActions
import com.spatialvbox.app.ui.components.ConfirmDialog
import com.spatialvbox.app.ui.components.CopyBlock
import com.spatialvbox.app.ui.components.NoticeBar
import com.spatialvbox.app.ui.components.OptionCard
import com.spatialvbox.app.ui.components.QuietButton
import com.spatialvbox.app.ui.components.RowDivider
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SettingRow
import com.spatialvbox.app.ui.components.StatusDot
import com.spatialvbox.app.ui.components.SwitchSetting
import com.spatialvbox.app.ui.components.ValueSetting
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.screens.BarIconButton
import com.spatialvbox.app.ui.screens.Grid
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text

private val MODE_ICONS = mapOf("Mirrored" to R.drawable.ic_svb_wifi, "Nat" to R.drawable.ic_svb_shield, "Mesh" to R.drawable.ic_svb_network, "None" to R.drawable.ic_svb_offline)

@Composable
internal fun NetworkPage(s: CoreSnapshot) {
    val net = s.net
    val offline = s.game.offlineProof
    if (offline) NoticeBar(str(R.string.net_offline_active, Labels.netMode(s.game.offlineReturnsTo.ifEmpty { net.mode }).text()), Tone.Attention)

    NetworkModeCards(net.mode, enabled = !offline) { NetActions.set("mode", it) }
    net.notes.forEach { NoticeBar(it, Tone.Attention) }

    if (net.mode == "Mesh") {
        SettingGroup("Mesh (Tailscale)") {
            ValueSetting(R.drawable.ic_svb_network, str(R.string.net_mesh_status), listOf(net.meshState, net.meshIps.joinToString(), net.meshDetail).filter { it.isNotEmpty() }.joinToString(" · ").ifEmpty { "—" })
            if (net.meshAuthUrl.isNotEmpty()) CopyBlock(listOf(net.meshAuthUrl), "Copy mesh sign-in link", Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
            SettingRow(null, str(R.string.net_mesh_connect), str(R.string.net_mesh_connect_hint)) { QuietButton(str(R.string.net_mesh_connect), "Connect mesh") { NetActions.meshUp() } }
        }
    }

    SettingGroup {
        SwitchSetting(R.drawable.ic_svb_globe, str(R.string.net_dns_sync), str(R.string.net_dns_sync_hint), net.dnsSync, "DNS Sync") { NetActions.set("dns_sync", it) }
        RowDivider()
        ProxyRows(net)
        RowDivider()
        SwitchSetting(
            R.drawable.ic_svb_usb, str(R.string.net_usb_bridge), str(if (net.usbConnected) R.string.net_usb_connected else R.string.net_usb_disconnected), net.usbBridge, "USB Bridge",
            below = if (net.usbBridge && net.usbPorts.isNotEmpty()) { { CopyBlock(ControlPanelModel.usbForwardCommands(net.usbPorts), "Copy adb forward commands") } } else null,
        ) { NetActions.set("usb_bridge", it) }
    }

    PortForwarding(net)

    SettingGroup(str(R.string.net_reachability)) {
        ValueSetting(R.drawable.ic_svb_wifi, str(R.string.net_addresses), net.lanAddresses.joinToString().ifEmpty { str(R.string.value_none) } + if (net.vpnActive) " · VPN" else "")
        RowDivider()
        ValueSetting(
            null, "mDNS",
            when {
                net.mdnsWanted.isEmpty() -> str(R.string.net_mdns_off)
                net.mdnsRegistered.isNotEmpty() -> net.mdnsRegistered
                net.mdnsError.isNotEmpty() -> net.mdnsError
                else -> str(R.string.net_mdns_registering)
            },
        )
    }
}

/** The four network modes as cards; shared by the settings page and the wizard. */
@Composable
internal fun NetworkModeCards(mode: String, enabled: Boolean = true, onSelect: (String) -> Unit) {
    Grid(Labels.NET_MODES, columns = 2) { value, modifier ->
        OptionCard(Labels.netMode(value).text(), Labels.netModeHint(value).text(), mode == value, modifier, enabled = enabled, icon = MODE_ICONS[value], name = "Network mode $value") { if (mode != value) onSelect(value) }
    }
}

@Composable
private fun ProxyRows(net: NetInfo) {
    var http by remember(net.proxyHttp) { mutableStateOf(net.proxyHttp) }
    var socks by remember(net.proxySocks) { mutableStateOf(net.proxySocks) }
    SwitchSetting(
        R.drawable.ic_svb_shield, str(R.string.net_proxy), str(R.string.net_proxy_hint), net.proxyEnabled, "Proxy",
        below =
            if (net.proxyEnabled) {
                {
                    TextField(http, { http = it }, Modifier.fillMaxWidth().semantics { contentDescription = "HTTP proxy URL" }, placeholder = { Text("http://127.0.0.1:7890") }, singleLine = true)
                    TextField(socks, { socks = it }, Modifier.fillMaxWidth().semantics { contentDescription = "SOCKS proxy URL" }, placeholder = { Text("socks5h://127.0.0.1:7891") }, singleLine = true)
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        QuietButton(str(R.string.action_apply), "Apply proxy", enabled = http.trim() != net.proxyHttp || socks.trim() != net.proxySocks) { NetActions.proxy(true, http, socks) }
                        if (net.noProxy.isNotEmpty()) Text("NO_PROXY ${net.noProxy}", Modifier.weight(1f), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            } else null,
    ) { NetActions.proxy(it, http, socks) }
}

/** Port forwarding rules: name, port, allowed subnets, whether it is listening, on / off, delete. */
@Composable
private fun PortForwarding(net: NetInfo) {
    var adding by remember { mutableStateOf(false) }
    var deleting by remember { mutableStateOf<PortRule?>(null) }
    SettingGroup(str(R.string.net_forwarding)) {
        if (net.rules.isEmpty()) Text(str(R.string.net_forwarding_empty), Modifier.padding(horizontal = 16.dp, vertical = 10.dp), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
        net.rules.forEachIndexed { index, rule ->
            if (index > 0) RowDivider()
            val listener = net.listeners.firstOrNull { it.rule == rule.id }
            Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 8.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                StatusDot(if (listener?.listening == true) Tone.Running else if (rule.enabled && listener?.error?.isNotEmpty() == true) Tone.Error else Tone.Idle)
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(rule.label.ifEmpty { rule.id }, style = PicoTheme.typography.bodyLarge, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(
                        str(R.string.net_rule_line, if (rule.targetPort != 0 && rule.targetPort != rule.port) "${rule.port} → ${rule.targetPort}" else rule.port.toString(), rule.allow.joinToString().ifEmpty { str(R.string.net_rule_anywhere) }),
                        style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                    if (listener != null && listener.error.isNotEmpty()) Text(listener.error, style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.error, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                Switch(rule.enabled, { NetActions.putRule(rule.copy(enabled = it)) }, Modifier.semantics { contentDescription = "Port rule ${rule.port}"; stateDescription = if (rule.enabled) "on" else "off" })
                BarIconButton(R.drawable.ic_svb_delete, "Delete port rule ${rule.port}") { deleting = rule }
            }
        }
        RowDivider()
        if (adding) AddRuleForm { adding = false } else SettingRow(R.drawable.ic_svb_plus, str(R.string.net_add_rule), str(R.string.net_add_rule_hint)) { QuietButton(str(R.string.net_add_rule), "Add port rule") { adding = true } }
    }
    deleting?.let { rule ->
        ConfirmDialog(str(R.string.confirm_delete_rule_title), str(R.string.confirm_delete_rule, rule.label.ifEmpty { rule.port.toString() }), danger = true, onConfirm = { NetActions.deleteRule(rule.id) }, onDismiss = { deleting = null })
    }
}

@Composable
private fun AddRuleForm(onDone: () -> Unit) {
    var label by remember { mutableStateOf("") }
    var port by remember { mutableStateOf("") }
    var target by remember { mutableStateOf("") }
    var allow by remember { mutableStateOf("") }
    val rule = NetActions.ruleFrom(label, port, target, allow)
    Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(str(R.string.net_add_rule), style = PicoTheme.typography.titleSmall, color = PicoTheme.colorScheme.labelPrimary)
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            TextField(label, { label = it }, Modifier.weight(2f).semantics { contentDescription = "Rule name" }, placeholder = { Text(str(R.string.net_rule_name)) }, singleLine = true)
            TextField(port, { port = it.filter(Char::isDigit).take(5) }, Modifier.weight(1f).semantics { contentDescription = "Rule port" }, placeholder = { Text(str(R.string.net_rule_port)) }, singleLine = true)
            TextField(target, { target = it.filter(Char::isDigit).take(5) }, Modifier.weight(1f).semantics { contentDescription = "Rule target port" }, placeholder = { Text(str(R.string.net_rule_target)) }, singleLine = true)
        }
        TextField(allow, { allow = it }, Modifier.fillMaxWidth().semantics { contentDescription = "Rule allowed subnets" }, placeholder = { Text(str(R.string.net_rule_allow)) }, singleLine = true)
        Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            QuietButton(str(R.string.action_cancel), "Cancel port rule", onClick = onDone)
            QuietButton(str(R.string.net_add_rule), "Save port rule", enabled = rule != null) {
                rule?.let { NetActions.putRule(it) }
                onDone()
            }
        }
    }
}
