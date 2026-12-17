package com.spatialvbox.app.control

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Button
import com.pico.spatial.ui.design.ButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.SegmentControl
import com.pico.spatial.ui.design.SegmentItem
import com.pico.spatial.ui.design.Switch
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextArea
import com.pico.spatial.ui.design.TextField
import com.spatialvbox.app.platform.LaunchActivity
import com.spatialvbox.app.stage0.ui.Stage0Panel
import org.json.JSONArray
import org.json.JSONObject

/**
 * Lets tooling choose the visible tab and scroll position (debug control socket only), so every
 * tab can be captured on an unworn headset where nobody can point at the panel.
 */
object ControlPanelNav {
    val tab = kotlinx.coroutines.flow.MutableStateFlow("")
    val scroll = kotlinx.coroutines.flow.MutableStateFlow(-1)

    fun show(name: String, scrollPx: Int): Boolean {
        val known = Section.entries.any { it.name.equals(name, ignoreCase = true) }
        if (known) tab.value = name
        scroll.value = scrollPx
        return known
    }
}

private enum class Section(val label: String) {
    Overview("Overview"),
    Power("Power"),
    Network("Network"),
    Ssh("SSH"),
    Desktop("Desktop"),
    Game("Game"),
    System("System"),
    Diagnostics("Stage 0 Diagnostics"),
}

/**
 * Control panel of the default Planar window. Everything shown comes from the `:core` snapshot
 * stream (about 1 Hz); every control sends one operation to the core and waits for the next
 * snapshot instead of keeping its own copy of the setting.
 */
@Composable
fun ControlPanel() {
    val snapshot by CoreClient.snapshot.collectAsState()
    val message by CoreClient.lastMessage.collectAsState()
    var section by remember { mutableStateOf(Section.Overview) }
    val requestedTab by ControlPanelNav.tab.collectAsState()
    val requestedScroll by ControlPanelNav.scroll.collectAsState()
    val scrollState = rememberScrollState()
    LaunchedEffect(requestedTab) {
        Section.entries.firstOrNull { it.name.equals(requestedTab, ignoreCase = true) }?.let { section = it }
    }
    LaunchedEffect(requestedScroll, section) {
        if (requestedScroll >= 0) scrollState.scrollTo(requestedScroll)
    }

    // While this window is composed the core treats the desktop as attached.
    DisposableEffect(Unit) {
        CoreClient.attach()
        onDispose { CoreClient.detach() }
    }

    Column(
        modifier = Modifier.fillMaxSize().padding(horizontal = 32.dp, vertical = 24.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text("SpatialVBox", style = PicoTheme.typography.titleLarge, color = PicoTheme.colorScheme.labelPrimary)
                Text(headline(snapshot, message), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
            }
            // Closes this window from inside the app, which leaves the `:core` service, Linux and
            // SSH running. The title bar's close button is different: PICO OS stops the whole
            // app when its last window is closed that way (measured on PUI 6.3.1).
            Action("Hide window, keep running") { LaunchActivity.closeWindow() }
        }
        SegmentControl {
            Section.entries.forEach { item ->
                SegmentItem(selected = section == item, onClick = { section = item }, title = { Text(item.label) })
            }
        }
        if (section == Section.Diagnostics) {
            // Stage 0 gate harness, unchanged: display A/B windows and the probe tabs.
            Box(Modifier.weight(1f).fillMaxWidth()) { Stage0Panel() }
        } else {
            Column(
                modifier = Modifier.weight(1f).fillMaxWidth().verticalScroll(scrollState),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                val current = snapshot
                if (current == null) {
                    Card("Starting") { Body("Waiting for the :core service…") }
                } else {
                    when (section) {
                        Section.Overview -> OverviewSection(current)
                        Section.Power -> PowerSection(current.power, current.runtime)
                        Section.Network -> NetworkSection(current.net)
                        Section.Ssh -> SshSection(current.ssh, current.net)
                        Section.Desktop -> {
                            DesktopSection(current.desktop)
                            DesktopStage3Cards(current.desktop, current.stage3)
                        }
                        Section.Game -> GameSection(current.game, current.ram)
                        Section.System -> SystemSection(current.stage3)
                        Section.Diagnostics -> Unit
                    }
                }
            }
        }
    }
}

private fun headline(snapshot: CoreSnapshot?, message: String): String {
    snapshot ?: return "Connecting to the resident core…"
    val status = "Linux ${snapshot.runtime.guestState.lowercase()} · ${snapshot.power.state} · network ${snapshot.net.mode} · " +
        "${snapshot.ssh.connections.size} SSH · up ${ControlPanelModel.duration(snapshot.uptimeMs)}"
    return if (message.isEmpty()) status else "$status · $message"
}

// ---- Overview ---------------------------------------------------------------------------------

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun OverviewSection(snapshot: CoreSnapshot) {
    val runtime = snapshot.runtime
    val ram = snapshot.ram
    QuickActions(snapshot)
    Card("Runtime") {
        Fact("Linux guest", listOf(runtime.guestState + if (runtime.frozen) " (frozen)" else "", runtime.guestOs).filter { it.isNotEmpty() }.joinToString(" · "))
        if (runtime.guestDetail.isNotEmpty()) Fact("Detail", runtime.guestDetail)
        Fact("Backend", "${runtime.backend} · systemd ${if (runtime.systemd) "available" else "not available"}")
        Fact("Processes", "${runtime.guestProcs} guest · ${runtime.l0Procs} host (L0)")
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Action("Start Linux") { CoreClient.request("guest_start") }
            Action("Stop Linux") { CoreClient.request("guest_stop") }
        }
    }
    Card("Memory") {
        Fact("Linux guest", "${ControlPanelModel.megabytes(ram.guestMb)} ${if (ram.guestPssMb != null) "PSS" else "RSS"} · level ${ram.level}", levelColor(ram.level))
        Fact("Budget", "warn at ${ControlPanelModel.megabytes(ram.softMb)}, throttle at ${ControlPanelModel.megabytes(ram.hardMb)}")
        Fact("Core + L0 tools", "${ram.coreRssMb} MB core · ${ram.l0RssMb} MB sshd and helpers")
        ram.availableMb?.let { Fact("System available", ControlPanelModel.megabytes(it)) }
        if (ram.throttleCycles > 0) Fact("Throttle cycles", ram.throttleCycles.toString())
        ram.top.firstOrNull()?.let { Fact("Largest process", it) }
    }
    Card("CPU set") {
        Fact("Core", "${runtime.coreCgroup.ifEmpty { "?" }} · CPUs ${runtime.coreCpus.ifEmpty { "?" }}", if (runtime.cpusetOk) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.alert)
        if (runtime.guestCpus.isNotEmpty()) Fact("Linux guest", "CPUs ${runtime.guestCpus}")
        Body("Expected: top-app 0-5 (six 3.63 GHz cores) while open, or foreground 0-3 headless — apart from XR tracking cores 6-7.")
    }
    Card("Running without a window") {
        Body(
            "Linux and SSH live in a separate background service. To keep them running without this panel, use " +
                "\"Hide window, keep running\" above or the title bar's minimise button. Closing the last window with the " +
                "title bar's close button makes PICO OS stop the whole app, including the service."
        )
    }
    Card("At a glance") {
        Fact("Power", ControlPanelModel.powerStateSummary(snapshot.power))
        Fact("Network", "${snapshot.net.mode} · ${snapshot.net.listeners.count { it.listening }} PortGate listener(s)")
        Fact("SSH", if (snapshot.ssh.running) "listening on ${snapshot.ssh.listen} · ${snapshot.ssh.keys.size} key(s)" else "stopped ${snapshot.ssh.error}")
        Fact("Desktop", ControlPanelModel.desktopSummary(snapshot.desktop))
    }
}

// ---- Power ------------------------------------------------------------------------------------

@Composable
private fun PowerSection(power: PowerInfo, runtime: RuntimeInfo) {
    Card("Power mode") {
        SegmentControl {
            SegmentItem(selected = power.mode == "LaptopSleep", onClick = { setPower("mode", "LaptopSleep") }, title = { Text("Laptop Sleep") })
            SegmentItem(selected = power.mode == "StayAwake", onClick = { setPower("mode", "StayAwake") }, title = { Text("Remote Dev Stay-Awake") })
        }
        Body(
            if (power.mode == "LaptopSleep") {
                "Linux is frozen ${ControlPanelModel.duration(power.graceMs)} after the display turns off and resumes when it turns on."
            } else {
                "Linux and SSH keep running with the display off. Below ${power.lowBatteryPct}% on battery this falls back to Laptop Sleep."
            }
        )
        SwitchRow("Stay awake automatically on external power", power.autoStayAwakeOnPower) { setPower("auto_stay_awake_on_power", it) }
        SwitchRow("Defer sleep while SSH is connected (${ControlPanelModel.duration(power.sshLingerMs)} after the last disconnect)", power.sshDeferral) {
            setPower("ssh_deferral", it)
        }
    }
    Card("State") {
        Fact("Now", "${power.state}${if (power.reason.isEmpty()) "" else " · ${power.reason}"}")
        Body(ControlPanelModel.powerStateSummary(power))
        Fact("Display", if (power.screenOn) "on" else "off")
        Fact("Power source", "${if (power.plugged) "external power" else "battery"} · ${power.batteryPct}%")
        Fact("Stay-awake in effect", if (power.effectiveStayAwake) "yes" else "no")
        Fact("Wake lock / Wi-Fi lock", "${if (power.wakeLockHeld) "held" else "released"} / ${if (power.wifiLockHeld) "held" else "released"}")
        Fact("Linux", if (runtime.frozen) "frozen" else "running")
        power.lastResumeMs?.let { Fact("Last resume", "%.1f ms until Linux answered".format(it)) }
    }
    if (power.signals.isNotEmpty()) Card("Display signals (first source wins)") { Mono(power.signals) }
    if (power.history.isNotEmpty()) Card("Recent transitions") { Mono(power.history) }
}

private fun setPower(key: String, value: Any) = CoreClient.request("power_set", JSONObject().put(key, value))

// ---- Network ----------------------------------------------------------------------------------

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun NetworkSection(net: NetInfo) {
    Card("Network mode") {
        SegmentControl {
            listOf("Mirrored" to "Mirrored", "Nat" to "NAT", "Mesh" to "Mesh", "None" to "None").forEach { (mode, label) ->
                SegmentItem(selected = net.mode == mode, onClick = { setNet("mode", mode) }, title = { Text(label) })
            }
        }
        Body(ControlPanelModel.netModeSummary(net.mode))
        net.notes.forEach { Body(it, PicoTheme.colorScheme.alert) }
    }
    Card("Switches") {
        SwitchRow("dnsSync: follow the active network's DNS servers", net.dnsSync) { setNet("dns_sync", it) }
        if (net.resolvConf.isNotEmpty()) Mono(net.resolvConf.trim().lines())
        SwitchRow("usbBridge: keep loopback services for adb forward", net.usbBridge) { setNet("usb_bridge", it) }
        Fact("USB", if (net.usbConnected) "connected" else "not connected")
        Mono(ControlPanelModel.usbForwardCommands(net.usbPorts))
        ProxyEditor(net)
    }
    Card("PortGate") {
        if (net.listeners.isEmpty()) {
            Body("No port is reachable from other machines.")
        } else {
            net.listeners.forEach {
                Fact(
                    "${it.bind} → ${it.target}",
                    "${if (it.listening) "listening" else "not listening ${it.error}"} · from ${it.allow} · ${it.accepted} accepted, ${it.denied} denied, ${it.active} active",
                )
            }
        }
        Body("Forwarded ports (the whitelist in NAT and Mesh mode, extra ports in Mirrored mode):")
        net.rules.forEach { rule ->
            SwitchRow("${rule.label} · port ${rule.port}${if (rule.targetPort != 0 && rule.targetPort != rule.port) " → ${rule.targetPort}" else ""}", rule.enabled) { enabled ->
                val body = JSONObject()
                    .put("id", rule.id).put("label", rule.label).put("port", rule.port)
                    .put("target_port", rule.targetPort).put("allow", JSONArray(rule.allow)).put("enabled", enabled)
                CoreClient.request("rule_put", JSONObject().put("rule", body))
            }
        }
    }
    Card("Discovery and mesh") {
        Fact(
            "mDNS",
            when {
                net.mdnsWanted.isEmpty() -> "not advertised in this mode"
                net.mdnsRegistered.isNotEmpty() -> "advertising ${net.mdnsRegistered} (${net.mdnsWanted})"
                net.mdnsError.isNotEmpty() -> "registration failed: ${net.mdnsError}"
                else -> "registering ${net.mdnsWanted}"
            },
        )
        Fact("Local addresses", net.lanAddresses.joinToString().ifEmpty { "none" } + if (net.vpnActive) " · VPN active" else "")
        Fact("Mesh (Tailscale)", listOf(net.meshState, net.meshIps.joinToString(), net.meshDetail).filter { it.isNotEmpty() }.joinToString(" · "))
        if (net.meshAuthUrl.isNotEmpty()) Mono(listOf(net.meshAuthUrl))
        if (net.mode == "Mesh") FlowRow { Action("Connect mesh (tailscale up)") { CoreClient.request("mesh_up") } }
    }
}

@Composable
private fun ProxyEditor(net: NetInfo) {
    var http by remember(net.proxyHttp) { mutableStateOf(net.proxyHttp) }
    var socks by remember(net.proxySocks) { mutableStateOf(net.proxySocks) }
    fun apply(enabled: Boolean) {
        val proxy = JSONObject().put("enabled", enabled).put("http", http.trim()).put("socks", socks.trim())
        CoreClient.request("net_set", JSONObject().put("proxy", proxy))
    }
    SwitchRow("autoProxy: give Linux a custom HTTP / SOCKS proxy", net.proxyEnabled) { apply(it) }
    TextField(
        value = http,
        onValueChange = { http = it },
        modifier = Modifier.fillMaxWidth().semantics { contentDescription = "HTTP proxy URL" },
        placeholder = { Text("HTTP proxy, e.g. http://127.0.0.1:7890") },
    )
    TextField(
        value = socks,
        onValueChange = { socks = it },
        modifier = Modifier.fillMaxWidth().semantics { contentDescription = "SOCKS proxy URL" },
        placeholder = { Text("SOCKS proxy (optional), e.g. socks5h://127.0.0.1:7891") },
    )
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) { Action("Apply proxy") { apply(true) } }
    if (net.proxyEnabled && net.noProxy.isNotEmpty()) Fact("NO_PROXY", net.noProxy)
}

private fun setNet(key: String, value: Any) = CoreClient.request("net_set", JSONObject().put(key, value))

// ---- SSH --------------------------------------------------------------------------------------

@Composable
private fun SshSection(ssh: SshInfo, net: NetInfo) {
    val lan = net.lanAddresses.firstOrNull()
    val lanReachable = net.listeners.any { it.listening && it.target.endsWith(":${ssh.port}") }
    Card("Server") {
        Fact("sshd", if (ssh.running) "listening on ${ssh.listen} (public key only)" else "stopped ${ssh.error}", if (ssh.running) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.alert)
        Fact("Host key", ssh.hostKeyFingerprint.ifEmpty { "not generated yet" })
        Fact("Log in as", "any user name for Linux · `rescue` for the L0 rescue shell")
    }
    Card("Connections (${ssh.connections.size})") {
        if (ssh.connections.isEmpty()) Body("No active SSH connection.")
        ssh.connections.forEach { connection ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Column(Modifier.weight(1f)) {
                    Label(connection.client.ifEmpty { "forwarding only" } + " · pid ${connection.pid}")
                    connection.sessions.forEach {
                        Body("${it.target} ${it.kind.lowercase()}${if (it.tty.isEmpty()) "" else " on ${it.tty}"}${if (it.command.isEmpty()) "" else " · ${it.command.take(60)}"}")
                    }
                }
                Action("Disconnect") { CoreClient.request("ssh_kick", JSONObject().put("pid", connection.pid)) }
            }
        }
    }
    Card("Authorized keys (${ssh.keys.size})") {
        ssh.keys.forEach { key ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Column(Modifier.weight(1f)) {
                    Label("${key.type} ${key.comment}".trim())
                    Body(key.fingerprint)
                }
                Action("Remove") { CoreClient.request("ssh_key_del", JSONObject().put("fingerprint", key.fingerprint)) }
            }
        }
        var pasted by remember { mutableStateOf("") }
        TextArea(
            value = pasted,
            onValueChange = { pasted = it },
            modifier = Modifier.fillMaxWidth().semantics { contentDescription = "Public key to add" },
            minLines = 2,
            maxLines = 4,
            placeholder = { Text("Paste a public key (ssh-ed25519 AAAA… name)") },
        )
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Action("Add key") {
                CoreClient.request("ssh_key_add", JSONObject().put("key", pasted)) { if (it.optBoolean("ok")) pasted = "" }
            }
        }
    }
    Card("~/.ssh/config") {
        Body("On your computer, forward the port over USB, then add these hosts:")
        Mono(ControlPanelModel.usbForwardCommands(listOf(ssh.port)))
        Mono(ControlPanelModel.sshConfig(ssh.port, lan, lanReachable).lines())
    }
    if (ssh.log.isNotEmpty()) Card("sshd log") { Mono(ssh.log) }
}

// ---- Shared pieces ----------------------------------------------------------------------------

@Composable
internal fun Card(title: String, content: @Composable ColumnScope.() -> Unit) {
    Column(
        modifier =
            Modifier.fillMaxWidth()
                .background(PicoTheme.colorScheme.fillSecondary, RoundedCornerShape(16.dp))
                .padding(horizontal = 20.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(title, style = PicoTheme.typography.titleSmall, color = PicoTheme.colorScheme.labelPrimary)
        content()
    }
}

@Composable
internal fun Fact(label: String, value: String, valueColor: Color = PicoTheme.colorScheme.labelPrimary) {
    Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        Text(label, modifier = Modifier.width(240.dp), style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelSecondary)
        Text(value, modifier = Modifier.weight(1f), style = PicoTheme.typography.bodyMedium, color = valueColor)
    }
}

@Composable
internal fun Label(text: String) {
    Text(text, style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelPrimary)
}

@Composable
internal fun Body(text: String, color: Color = PicoTheme.colorScheme.labelSecondary) {
    Text(text, style = PicoTheme.typography.bodySmall, color = color)
}

@Composable
internal fun Mono(lines: List<String>) {
    val style = PicoTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace)
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        lines.forEach { Text(it, style = style, color = PicoTheme.colorScheme.labelSecondary) }
    }
}

@Composable
internal fun SwitchRow(label: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Switch(checked = checked, onCheckedChange = onChange, modifier = Modifier.semantics { contentDescription = label })
        Text(label, modifier = Modifier.weight(1f), style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelPrimary)
    }
}

@Composable
internal fun Action(label: String, onClick: () -> Unit) {
    Button(onClick = onClick, size = ButtonDefaults.Small) { Text(label) }
}

/**
 * A button with published accessibility semantics: `description` is the stable name assistive
 * technology and automation find it by, `state` what the action would change (read back after
 * acting). The visible label can be shorter.
 */
@Composable
internal fun Action(label: String, description: String, state: String = "", onClick: () -> Unit) {
    Button(
        onClick = onClick,
        size = ButtonDefaults.Small,
        modifier =
            Modifier.semantics {
                contentDescription = description
                role = Role.Button
                if (state.isNotEmpty()) stateDescription = state
            },
    ) {
        Text(label)
    }
}

@Composable
private fun levelColor(level: String): Color =
    when (level) {
        "Normal" -> PicoTheme.colorScheme.passable
        "Warn" -> PicoTheme.colorScheme.alert
        else -> PicoTheme.colorScheme.error
    }
