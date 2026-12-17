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
import com.spatialvbox.app.desktop.ClipboardBridge
import com.spatialvbox.app.desktop.DesktopSession
import com.spatialvbox.app.desktop.ImeBridge
import com.spatialvbox.app.desktop.LinuxWindowText
import com.spatialvbox.app.desktop.LinuxWindows
import com.spatialvbox.app.desktop.OutputLinks
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.desktop.StageLayout
import kotlinx.coroutines.flow.MutableStateFlow
import org.json.JSONObject

/** Pure presentation helpers of the Stage 3 cards (unit-tested on the JVM). */
object Stage3Model {
    fun agentSummary(agent: AgentInfo): String =
        when {
            agent.kind == "none" -> "not installed in the guest (the Stage 1 shell agent is in use)"
            !agent.connected -> "${agent.kind} agent · not connected"
            else -> "${agent.kind} agent ${agent.version} · ${agent.os} · ${agent.hosting.ifEmpty { "unknown hosting" }} · ${agent.heartbeats} heartbeats · last round trip ${agent.rttUs} µs"
        }

    /** What the AVF level means for the user, in one sentence. */
    fun avfVerdict(avf: AvfInfo): String =
        when (avf.level) {
            "" -> "not observed yet"
            "NoHypervisor" -> "This system has no hypervisor for apps. SpatialVBox stays on the proot backend."
            "HypervisorOnly" -> "A hypervisor is present but Android's Virtualization Framework is not. SpatialVBox stays on the proot backend."
            "FrameworkLocked" -> "The Virtualization Framework is on this headset but apps are not allowed to create virtual machines yet. SpatialVBox stays on the proot backend and checks again after every system update."
            "ProtectedOnly" -> "Only protected virtual machines are offered; a general-purpose Linux VM needs the non-protected kind."
            "NonProtectedAvailable" -> "Non-protected virtual machines are offered. The AVF backend can be enabled once the permission is granted."
            "CustomVmReady" -> "This app may create custom virtual machines: the AVF backend is unlocked."
            else -> avf.label
        }

    fun vmSummary(vm: VmInfo): String {
        if (!vm.enabled) return "off"
        val parts = mutableListOf(vm.state)
        if (vm.detail.isNotEmpty()) parts += vm.detail
        if (vm.guestOs.isNotEmpty()) parts += vm.guestOs
        vm.bootMs?.let { parts += "booted in %.1f s".format(it / 1000.0) }
        return parts.joinToString(" · ")
    }

    /** One line per migration step result, for the Migration card. */
    fun migrationLines(export: JSONObject?, inspect: JSONObject?, plan: JSONObject?, error: String): List<String> {
        val lines = ArrayList<String>()
        if (error.isNotEmpty()) lines += "failed: $error"
        export?.let {
            val userdata = it.optJSONObject("userdata") ?: JSONObject()
            lines += "bundle  ${it.optString("bundle")}"
            lines += "export  ${userdata.optLong("files")} files, ${ControlPanelModel.megabytes(userdata.optLong("content_bytes") / 1048576)} of /home and /workspace · " +
                "${it.optInt("manual_packages")} packages to reinstall · ${it.optInt("extras")} extra tools · ${it.optInt("dotfiles")} dotfiles · ${it.optLong("ms")} ms"
        }
        inspect?.let {
            val problems = it.optJSONArray("problems")
            lines += "inspect ${if (it.optBoolean("ok")) "OK" else "PROBLEMS"} · ${it.optLong("files_verified")} of ${it.optLong("files")} files verified by SHA-256" +
                if (problems != null && problems.length() > 0) " · ${problems.optString(0)}" else ""
        }
        plan?.let { lines += "plan    ${it.optString("target")}: ${it.optJSONArray("steps")?.length() ?: 0} steps · ${it.optString("script")}" }
        return lines
    }

    /** `120` is 1x: "1x", "1.25x", "1.5x", "2x". */
    fun scaleLabel(scale120: Int): String {
        val scale = scale120 / 120.0
        return if (scale == Math.floor(scale)) "${scale.toInt()}x" else "%.2f".format(scale).trimEnd('0') + "x"
    }
}

/** Last result of the Migration card's action (survives tab switches, not process death). */
private object MigrationUi {
    val export = MutableStateFlow<JSONObject?>(null)
    val inspect = MutableStateFlow<JSONObject?>(null)
    val plan = MutableStateFlow<JSONObject?>(null)
    val error = MutableStateFlow("")
    val busy = MutableStateFlow(false)

    /** Export, then verify what was written, then write the rebuild plan next to it. */
    fun run(target: String) {
        if (busy.value) return
        busy.value = true
        error.value = ""
        inspect.value = null
        plan.value = null
        CoreClient.request("migrate_export") { exported ->
            if (!exported.optBoolean("ok")) {
                error.value = exported.optString("error")
                busy.value = false
                return@request
            }
            val result = exported.optJSONObject("result") ?: JSONObject()
            export.value = result
            val bundle = JSONObject().put("bundle", result.optString("bundle"))
            CoreClient.request("migrate_inspect", bundle) { inspected ->
                if (inspected.optBoolean("ok")) inspect.value = inspected.optJSONObject("result") else error.value = inspected.optString("error")
                CoreClient.request("migrate_plan", JSONObject(bundle.toString()).put("target", target)) { planned ->
                    if (planned.optBoolean("ok")) plan.value = planned.optJSONObject("result") else error.value = planned.optString("error")
                    busy.value = false
                }
            }
        }
    }
}

/**
 * "System" tab (Stage 3): the GuestAgent, the AVF observer, the virtual-machine rehearsal with
 * its seven seams, and the migration tool. Renders the snapshot and sends operations.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SystemSection(stage3: Stage3Info) {
    val agent = stage3.agent
    val avf = stage3.avf
    val vm = stage3.vm

    Card("GuestAgent") {
        Fact("Agent", Stage3Model.agentSummary(agent), if (agent.connected) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.labelPrimary)
        if (agent.connected) {
            Fact("Guest", listOf(agent.os, agent.kernel).filter { it.isNotEmpty() }.joinToString(" · "))
            Fact("Link", agent.endpoint)
        }
        Body("One Rust program for Linux and Windows guests: heartbeat, telemetry, resolution, clipboard, and flushing disks before sleep. It speaks the same framed protocol over a Unix socket, TCP, a serial port or vsock.")
    }

    Card("Android Virtualization Framework") {
        Fact("Verdict", avf.label.ifEmpty { "not observed yet" }, if (avf.backendUnlocked) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.labelPrimary)
        Body(Stage3Model.avfVerdict(avf))
        if (avf.hypervisor.isNotEmpty()) Fact("Hypervisor", avf.hypervisor)
        Fact("Protected / non-protected VM", "${avf.protectedVm} / ${avf.nonProtectedVm}")
        if (avf.linuxTerminal.isNotEmpty()) Fact("Linux Terminal app", avf.linuxTerminal)
        if (avf.findings.isNotEmpty()) Mono(avf.findings)
        avf.blockers.forEach { Body("Blocked by: $it", PicoTheme.colorScheme.alert) }
        if (avf.change.isNotEmpty()) Fact("Changed since last check", avf.change, PicoTheme.colorScheme.alert)
        Fact("Observations", "${avf.observations} recorded (one per start and per system update)")
        FlowRow { Action("Check again", "Check Android Virtualization Framework again") { CoreClient.request("avf_probe") } }
    }

    Card("Virtual machine (QEMU rehearsal)") {
        SwitchRow("Run a small ARM64 Linux virtual machine inside the guest (software emulation)", vm.enabled) {
            CoreClient.request("vm_set", JSONObject().put("enabled", it))
        }
        Fact("State", Stage3Model.vmSummary(vm), if (vm.state == "Running") PicoTheme.colorScheme.passable else PicoTheme.colorScheme.labelPrimary)
        if (vm.missing.isNotEmpty()) Body("Not provisioned: ${vm.missing}. From your computer run tools/stage3/provision-vm.sh.", PicoTheme.colorScheme.alert)
        if (vm.qemuVersion.isNotEmpty()) Fact("QEMU", "${vm.qemuVersion} · ${vm.runState} · ${vm.memoryMb} MB, ${vm.cpus} CPU(s)")
        if (vm.displaySummary.isNotEmpty()) Fact("Display", vm.displaySummary)
        Body("Where SSH on port 8022 lands:")
        SegmentControl {
            SegmentItem(selected = vm.wantedSshEntry == "HostExec", onClick = { CoreClient.request("vm_set", JSONObject().put("ssh_entry", "HostExec")) }, title = { Text("Ubuntu guest") })
            SegmentItem(selected = vm.wantedSshEntry == "PortForward", onClick = { CoreClient.request("vm_set", JSONObject().put("ssh_entry", "PortForward")) }, title = { Text("Virtual machine") })
        }
        Fact("SSH entry in effect", vm.sshEntry)
        if (vm.seams.isNotEmpty()) {
            Fact("Backend seams", "${vm.seamsOk} of ${vm.seams.size} verified", if (vm.seamsOk == vm.seams.size) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.alert)
            vm.seams.forEach { seam ->
                Fact("${if (seam.ok) "✓" else "·"} ${seam.name}", "${seam.implementation} — ${seam.evidence}", if (seam.ok) PicoTheme.colorScheme.labelPrimary else PicoTheme.colorScheme.labelSecondary)
            }
        }
        Body("This is the rehearsal for a Windows on ARM guest: the same seven interfaces carry a full virtual machine instead of the proot guest. Software emulation is slow by design; it proves the plumbing, not the speed.")
        FlowRow { Action("Restart VM", "Restart virtual machine") { CoreClient.request("vm_restart") } }
    }

    val export by MigrationUi.export.collectAsState()
    val inspect by MigrationUi.inspect.collectAsState()
    val plan by MigrationUi.plan.collectAsState()
    val error by MigrationUi.error.collectAsState()
    val busy by MigrationUi.busy.collectAsState()
    Card("Migration") {
        Body("Exports a description of this Linux environment (installed packages, tools, dotfiles, settings) and the contents of /home and /workspace only. The system itself is never copied: it is rebuilt from the description on the new backend.")
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Action(if (busy) "Exporting…" else "Export for a Linux VM (AVF, QEMU)", "Export migration bundle for a Linux virtual machine") { MigrationUi.run("linux-vm") }
            Action("Export for another proot guest", "Export migration bundle for a fresh proot guest") { MigrationUi.run("proot") }
        }
        val lines = Stage3Model.migrationLines(export, inspect, plan, error)
        if (lines.isNotEmpty()) Mono(lines)
        Body("The same tool runs from a shell: svbox migrate export | inspect | plan.")
    }
}

/** Stage 3 cards of the Desktop tab: display server, Linux windows, Full Space, audio, bridges. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun DesktopStage3Cards(desktop: DesktopInfo, stage3: Stage3Info) {
    val context = LocalContext.current
    val stageActive by StageDesktop.active.collectAsState()
    val stageStatus by StageDesktop.status.collectAsState()
    val stageScene by StageDesktop.scene.collectAsState()
    val sideScreens by StageDesktop.sideScreens.collectAsState()
    val clipboard by ClipboardBridge.status.collectAsState()

    Card("Full Space: curved screens") {
        Fact("Stage", if (stageActive) "open · ${stageStatus.ifEmpty { "…" }}" else stageStatus.ifEmpty { "closed" }, if (stageActive) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.labelPrimary)
        if (stageScene.isNotEmpty()) Fact("Scene", stageScene)
        val arc = StageLayout.mainArc(desktop.width, desktop.height)
        Fact("Primary screen", "%.0f° wide at %.1f m, %.2f m tall · %.0f pixels per degree".format(arc.degrees, arc.radius, arc.height, StageLayout.pixelsPerDegree(desktop.width, arc)))
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Action("Launch Stage", "Launch Stage") { StageDesktop.enter(context, immersive = false) }
            Action("Launch Stage (immersive)", "Launch Stage, immersive") { StageDesktop.enter(context, immersive = true) }
            Action("Leave Stage", "Leave Stage") { StageDesktop.leave(context) }
        }
        SwitchRow("Show other Linux windows as side screens (Wayland)", sideScreens) { StageDesktop.sideScreens.value = it }
        Body("Switching between the window and the Stage only moves the picture. Linux programs keep running and do not notice.")
    }

    Card("Display server") {
        SegmentControl {
            SegmentItem(selected = stage3.server == "X11", onClick = { setDesktop("server", "X11") }, title = { Text("X11 (Xorg)") })
            SegmentItem(selected = stage3.server == "Wayland", onClick = { setDesktop("server", "Wayland") }, title = { Text("Wayland (built-in compositor)") })
        }
        Body(
            if (stage3.server == "Wayland") {
                "The display core is a Wayland compositor. Every Linux window gets its own PICO window; X11 programs run through Xwayland. Programs that render into buffers allocated by SpatialVBox are shown without copying."
            } else {
                "One X server and one screen, as in Stage 2."
            }
        )
        if (stage3.server == "Wayland") {
            if (!stage3.xwaylandInstalled) Body("Xwayland is not installed in the Linux guest. From your computer run tools/stage3/provision-guest.sh.", PicoTheme.colorScheme.alert)
            if (stage3.waylandSummary.isNotEmpty()) Fact("Compositor", stage3.waylandSummary)
            Body("Scale of Wayland programs:")
            SegmentControl {
                listOf(120, 150, 180, 240).forEach { scale ->
                    SegmentItem(selected = stage3.waylandScale120 == scale, onClick = { setDesktop("wayland_scale_120", scale) }, title = { Text(Stage3Model.scaleLabel(scale)) })
                }
            }
        }
        Body("Changing the display server restarts the desktop session.")
    }

    if (stage3.server == "Wayland") {
        Card("Linux windows (${stage3.windows.count { it.mapped }})") {
            if (stage3.windows.none { it.mapped }) Body("No window is open.")
            stage3.windows.filter { it.mapped }.forEach { window ->
                Fact(
                    if (window.primary) "Primary" else "Window ${window.id}",
                    LinuxWindowText.title(window) + if (window.presenting) " · shown" else " · not shown",
                )
            }
            Fact("PICO windows open", LinuxWindows.openedIds().joinToString().ifEmpty { "none" })
            Body("The primary window is the desktop window. Each other window opens beside it while the desktop window is open.")
        }
    }

    Card("Sound") {
        SwitchRow("Play Linux sound on the headset (PulseAudio to AAudio)", stage3.audioEnabled) { setDesktop("audio", it) }
        Fact("Sound server", listOf(stage3.audioUnitState, stage3.audioUnitDetail).filter { it.isNotEmpty() }.joinToString(" · ").ifEmpty { "off" })
        if (stage3.audioSummary.isNotEmpty()) Fact("Output", stage3.audioSummary)
        if (stage3.audioEnabled && !stage3.pulseInstalled) Body("PulseAudio is not installed in the Linux guest. From your computer run tools/stage3/provision-guest.sh.", PicoTheme.colorScheme.alert)
    }

    Card("Clipboard and input method") {
        Fact("Clipboard", clipboard.ifEmpty { "nothing copied yet" })
        Fact("Text input", (if (stage3.textInputActive) "a Linux program is asking for text (text-input-v3)" else "sent as key events") + if (ImeBridge.commits > 0) " · last: ${ImeBridge.lastResult}" else "")
        Body("Copy on either side and paste on the other. To type Chinese, use the \"Input method\" strip of a desktop window: the Android input method composes, Linux receives the text.")
        FlowRow { Action("Send Android clipboard to Linux", "Send Android clipboard to Linux") { ClipboardBridge.pushHost(context) } }
    }
}

private fun setDesktop(key: String, value: Any) = CoreClient.request("desktop_set", JSONObject().put(key, value))

/** The actions an assistant or a voice command most often needs, on the first tab. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun QuickActions(snapshot: CoreSnapshot) {
    val context = LocalContext.current
    val stageActive by StageDesktop.active.collectAsState()
    Card("Quick actions") {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Action("Start Runtime", "Start Runtime", state = snapshot.runtime.guestState) { CoreClient.request("guest_start") }
            Action("Stop Runtime", "Stop Runtime", state = snapshot.runtime.guestState) { CoreClient.request("guest_stop") }
            Action("Open Desktop", "Open Desktop", state = if (DesktopSession.windowOpen) "open" else "closed") {
                CoreClient.request("desktop_set", JSONObject().put("enabled", true)) { DesktopSession.openWindow(context, snapshot.desktop.width, snapshot.desktop.height) }
            }
            Action("Close Desktop", "Close Desktop", state = if (DesktopSession.windowOpen) "open" else "closed") { DesktopSession.closeWindow(context) }
            Action("Open code-server", "Open code-server", state = snapshot.desktop.codeServerState) {
                CoreClient.request("desktop_set", JSONObject().put("code_server", JSONObject().put("enabled", true))) { DesktopSession.openInBrowser(context, snapshot.desktop.codeServerUrl) }
            }
            if (stageActive) {
                Action("Leave Stage", "Leave Stage", state = "open") { StageDesktop.leave(context) }
            } else {
                Action("Launch Stage", "Launch Stage", state = "closed") { StageDesktop.enter(context) }
            }
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val otherPower = if (snapshot.power.mode == "StayAwake") "LaptopSleep" else "StayAwake"
            Action("Switch Power Mode", "Switch Power Mode", state = snapshot.power.mode) { CoreClient.request("power_set", JSONObject().put("mode", otherPower)) }
            val modes = listOf("Mirrored", "Nat", "Mesh", "None")
            val nextNet = modes[(modes.indexOf(snapshot.net.mode).coerceAtLeast(0) + 1) % modes.size]
            Action("Switch Network Mode", "Switch Network Mode", state = snapshot.net.mode) { CoreClient.request("net_set", JSONObject().put("mode", nextNet)) }
        }
        Body("Power: ${snapshot.power.mode} · Network: ${snapshot.net.mode}. The Power and Network tabs choose a specific mode.")
    }
}
