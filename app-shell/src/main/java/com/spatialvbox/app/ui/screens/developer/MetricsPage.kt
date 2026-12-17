package com.spatialvbox.app.ui.screens.developer

import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import com.pico.spatial.ui.design.PicoTheme
import com.spatialvbox.app.control.Body
import com.spatialvbox.app.control.Card
import com.spatialvbox.app.control.ControlPanelModel
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.control.Fact
import com.spatialvbox.app.control.GameModel
import com.spatialvbox.app.control.Mono
import com.spatialvbox.app.control.Stage3Model
import com.spatialvbox.app.desktop.DesktopSession
import com.spatialvbox.app.desktop.DesktopText
import com.spatialvbox.app.desktop.GameInput
import com.spatialvbox.app.desktop.LinuxWindowText
import com.spatialvbox.app.desktop.LinuxWindows
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.desktop.StageLayout
import com.spatialvbox.app.ui.model.StageComfortModel
import com.spatialvbox.app.ui.nav.DevPage
import com.spatialvbox.app.ui.viewport.ViewportPrefs
import com.spatialvbox.app.ui.viewport.ViewportUiState

/**
 * Raw evidence by topic, for developers: counters, process ids, driver names and logs exactly
 * as the core reports them. These are technical readings in the core's own (English) terms;
 * the cards are the classic panel's `Card` / `Fact` / `Mono` building blocks.
 */
@Composable
internal fun MetricsPage(page: DevPage, s: CoreSnapshot) {
    when (page) {
        DevPage.Runtime -> Runtime(s)
        DevPage.Display -> Display(s)
        DevPage.Power -> Power(s)
        DevPage.Network -> Network(s)
        DevPage.Ssh -> Ssh(s)
        DevPage.Avf -> Avf(s)
        else -> Vm(s)
    }
}

@Composable
private fun Runtime(s: CoreSnapshot) {
    val runtime = s.runtime
    val ram = s.ram
    Card("Runtime") {
        Fact("Linux guest", listOf(runtime.guestState + if (runtime.frozen) " (frozen)" else "", runtime.guestOs).filter { it.isNotEmpty() }.joinToString(" · "))
        if (runtime.guestDetail.isNotEmpty()) Fact("Detail", runtime.guestDetail)
        Fact("Backend", "${runtime.backend} · systemd ${if (runtime.systemd) "available" else "not available"}")
        Fact("Processes", "${runtime.guestProcs} guest · ${runtime.l0Procs} host (L0)")
        Fact("Core", "version ${s.version} · up ${ControlPanelModel.duration(s.uptimeMs)}")
    }
    Card("CPU set") {
        Fact("Core", "${runtime.coreCgroup.ifEmpty { "?" }} · CPUs ${runtime.coreCpus.ifEmpty { "?" }}", if (runtime.cpusetOk) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.alert)
        if (runtime.guestCpus.isNotEmpty()) Fact("Linux guest", "CPUs ${runtime.guestCpus}")
        Body("Expected: top-app 0-5 (six 3.63 GHz cores) while open, or foreground 0-3 headless — apart from XR tracking cores 6-7.")
    }
    Card("Memory") {
        Fact("Linux guest", "${ControlPanelModel.megabytes(ram.guestMb)} ${if (ram.guestPssMb != null) "PSS" else "RSS"} · level ${ram.level}")
        Fact("Budget", "warn at ${ControlPanelModel.megabytes(ram.softMb)}, throttle at ${ControlPanelModel.megabytes(ram.hardMb)}")
        Fact("Core + L0 tools", "${ram.coreRssMb} MB core · ${ram.l0RssMb} MB sshd and helpers")
        ram.availableMb?.let { Fact("System available", ControlPanelModel.megabytes(it)) }
        Fact("Throttle cycles", ram.throttleCycles.toString())
        if (ram.top.isNotEmpty()) Mono(ram.top)
    }
    Card("GuestAgent") {
        Fact("Agent", Stage3Model.agentSummary(s.stage3.agent))
        if (s.stage3.agent.connected) Fact("Link", "${s.stage3.agent.endpoint} · ${s.stage3.agent.kernel}")
    }
    Card("Game Mode memory") {
        Fact("Memory given back", GameModel.reclaim(s.game.reclaim))
        Fact("Limits in Game Mode", "${s.game.ramSoftMb} / ${s.game.ramHardMb} MB")
    }
}

@Composable
private fun Display(s: CoreSnapshot) {
    val desktop = s.desktop
    val display = desktop.display
    val output by DesktopSession.outputStatus.collectAsState()
    val widthMeters by ViewportUiState.physicalWidthMeters.collectAsState()
    val stageScene by StageDesktop.scene.collectAsState()
    val stageStatus by StageDesktop.status.collectAsState()
    val captured by GameInput.capturedWindow.collectAsState()
    val comfort by ViewportPrefs.comfort.collectAsState()
    Card("Desktop window") {
        Fact("Window status line", DesktopText.title(desktop.width, desktop.height, desktop.backend, desktop.gpuEffective, widthMeters, desktop.sessionState, output))
        Fact("X server", listOf(desktop.xState, desktop.xDetail).filter { it.isNotEmpty() }.joinToString(" · "))
        Fact("Session", listOf(desktop.sessionState, desktop.sessionDetail).filter { it.isNotEmpty() }.joinToString(" · "))
        Fact("Summary", ControlPanelModel.desktopSummary(desktop))
        Fact("Output", ControlPanelModel.presentationSummary(display))
    }
    Card("Display telemetry") {
        Fact("Frames", "${display.fps} fps now · ${display.frames} submitted (${display.fullFrames} full)")
        Fact("Damage", "%.1f%% of the screen per frame · ${display.damageRectsPerSecond} rectangles/s".format(display.damagePercent))
        Fact("Blit", "${display.presentUsAvg} µs average, ${display.presentUsMax} µs worst (upload + draw + queue)")
        Fact("GPU memory", ControlPanelModel.gpuMemory(display.gpuBytes, display.gpuBudgetBytes))
        Fact("Source", listOf(display.source, display.transport).filter { it.isNotEmpty() && it != "none" }.joinToString(" · ").ifEmpty { "none" })
        Fact("Output", if (display.attached) "${display.outputWidth}x${display.outputHeight} RGBA 8888, sRGB full range ${if (display.srgbFullRange) "confirmed" else "not confirmed"}" else "detached")
        if (display.renderer.isNotEmpty()) Fact("Blit GPU", display.renderer)
        Fact("X11 link", listOf(display.x11State, display.x11Detail).filter { it.isNotEmpty() }.joinToString(" · "))
        Fact("Input", "${display.inputEvents} events forwarded, ${display.inputDropped} dropped")
        Fact("Scanout sink", "${display.scanoutState.ifEmpty { "Off" }} · ${display.scanoutFlips} flips" + if (display.pixelCheck.isEmpty()) "" else " · pixel check ${display.pixelCheck}")
        if (display.errors > 0) Fact("Errors", "${display.errors} · ${display.lastError}", PicoTheme.colorScheme.alert)
    }
    Card("Presentation and input") {
        Fact("Presenter", GameModel.presenter(s.game))
        Fact("Zero-copy frames", GameModel.zeroCopy(s.game))
        Fact("Controllers", GameModel.gamepad(s.game))
        Fact("Pointer", GameModel.pointer(s.game, captured))
        Fact("Audio", GameModel.audio(s.game.audio))
        if (s.stage3.audioSummary.isNotEmpty()) Fact("Sound output", s.stage3.audioSummary)
        Fact("Sound server", listOf(s.stage3.audioUnitState, s.stage3.audioUnitDetail).filter { it.isNotEmpty() }.joinToString(" · ").ifEmpty { "off" })
    }
    Card("GPU ladder") {
        Fact("In effect", ControlPanelModel.gpuTierLabel(desktop.gpuEffective) + if (desktop.gpuFellBack) " (fallback from ${desktop.gpuRequested})" else "")
        desktop.gpuLadder.forEach { rung -> Fact("${rung.tier} ${rung.title}", if (rung.available) rung.probe.ifEmpty { "installed" } else rung.reason) }
    }
    Card("Wayland and Linux windows") {
        Fact("Display server", s.stage3.server)
        if (s.stage3.waylandSummary.isNotEmpty()) Fact("Compositor", s.stage3.waylandSummary)
        s.stage3.windows.filter { it.mapped }.forEach { window ->
            Fact(if (window.primary) "Primary" else "Window ${window.id}", LinuxWindowText.title(window) + if (window.presenting) " · shown" else " · not shown")
        }
        Fact("PICO windows open", LinuxWindows.openedIds().joinToString().ifEmpty { "none" })
    }
    Card("Curved screen") {
        val arc = StageComfortModel.mainArc(desktop.width, desktop.height, comfort)
        Fact("Stage", stageStatus.ifEmpty { "closed" })
        if (stageScene.isNotEmpty()) Fact("Scene", stageScene)
        Fact("Primary screen", "%.0f° wide at %.1f m, %.2f m tall · %.0f pixels per degree".format(arc.degrees, arc.radius, arc.height, StageLayout.pixelsPerDegree(desktop.width, arc)))
    }
}

@Composable
private fun Power(s: CoreSnapshot) {
    val power = s.power
    Card("State") {
        Fact("Now", "${power.state}${if (power.reason.isEmpty()) "" else " · ${power.reason}"}")
        Body(ControlPanelModel.powerStateSummary(power))
        Fact("Stay-awake in effect", if (power.effectiveStayAwake) "yes" else "no")
        Fact("Wake lock / Wi-Fi lock", "${if (power.wakeLockHeld) "held" else "released"} / ${if (power.wifiLockHeld) "held" else "released"}")
        Fact("Linux", if (s.runtime.frozen) "frozen" else "running")
        power.lastResumeMs?.let { Fact("Last resume", "%.1f ms until Linux answered".format(it)) }
    }
    if (power.signals.isNotEmpty()) Card("Display signals (first source wins)") { Mono(power.signals) }
    if (power.history.isNotEmpty()) Card("Recent transitions") { Mono(power.history) }
}

@Composable
private fun Network(s: CoreSnapshot) {
    val net = s.net
    Card("PortGate listeners") {
        if (net.listeners.isEmpty()) Body("No port is reachable from other machines.")
        net.listeners.forEach {
            Fact("${it.bind} → ${it.target}", "${if (it.listening) "listening" else "not listening ${it.error}"} · from ${it.allow} · ${it.accepted} accepted, ${it.denied} denied, ${it.active} active")
        }
    }
    if (net.resolvConf.isNotEmpty()) Card("resolv.conf") { Mono(net.resolvConf.trim().lines()) }
    Card("Discovery and mesh") {
        Fact("mDNS", listOf(net.mdnsWanted, net.mdnsRegistered, net.mdnsError).filter { it.isNotEmpty() }.joinToString(" · ").ifEmpty { "not advertised" })
        Fact("Mesh", listOf(net.meshState, net.meshIps.joinToString(), net.meshDetail).filter { it.isNotEmpty() }.joinToString(" · ").ifEmpty { "off" })
        Fact("USB", "${if (net.usbConnected) "connected" else "not connected"} · ports ${net.usbPorts.joinToString()}")
    }
}

@Composable
private fun Ssh(s: CoreSnapshot) {
    val ssh = s.ssh
    Card("sshd") {
        Fact("Server", if (ssh.running) "listening on ${ssh.listen}" else "stopped ${ssh.error}")
        Fact("Connections", ssh.connections.joinToString { "pid ${it.pid} ${it.client}" }.ifEmpty { "none" })
    }
    if (ssh.log.isNotEmpty()) Card("sshd log") { Mono(ssh.log) }
}

@Composable
private fun Avf(s: CoreSnapshot) {
    val avf = s.stage3.avf
    Card("Android Virtualization Framework") {
        Fact("Verdict", avf.label.ifEmpty { "not observed yet" })
        Body(Stage3Model.avfVerdict(avf))
        if (avf.hypervisor.isNotEmpty()) Fact("Hypervisor", avf.hypervisor)
        Fact("Protected / non-protected VM", "${avf.protectedVm} / ${avf.nonProtectedVm}")
        if (avf.linuxTerminal.isNotEmpty()) Fact("Linux Terminal app", avf.linuxTerminal)
        if (avf.findings.isNotEmpty()) Mono(avf.findings)
        avf.blockers.forEach { Body("Blocked by: $it", PicoTheme.colorScheme.alert) }
        if (avf.change.isNotEmpty()) Fact("Changed since last check", avf.change, PicoTheme.colorScheme.alert)
        Fact("Observations", "${avf.observations} recorded (one per start and per system update)")
    }
}

@Composable
private fun Vm(s: CoreSnapshot) {
    val vm = s.stage3.vm
    Card("Virtual machine (QEMU)") {
        Fact("State", Stage3Model.vmSummary(vm))
        if (vm.qemuVersion.isNotEmpty()) Fact("QEMU", "${vm.qemuVersion} · ${vm.runState} · ${vm.memoryMb} MB, ${vm.cpus} CPU(s)")
        if (vm.displaySummary.isNotEmpty()) Fact("Display", vm.displaySummary)
        Fact("SSH entry", "${vm.sshEntry} (wanted ${vm.wantedSshEntry}) · agent over ${vm.agentTransport}")
    }
    if (vm.seams.isNotEmpty()) {
        Card("Backend seams: ${vm.seamsOk} of ${vm.seams.size} verified") {
            vm.seams.forEach { seam -> Fact("${if (seam.ok) "✓" else "·"} ${seam.name}", "${seam.implementation} — ${seam.evidence}") }
        }
    }
}
