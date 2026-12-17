package com.spatialvbox.app.control

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.runtime.Composable
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.SegmentControl
import com.pico.spatial.ui.design.SegmentItem
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.desktop.DesktopSession
import org.json.JSONObject

/**
 * "Desktop" tab: the X server and XFCE4 session supervised by `:core`, the desktop window, the
 * resolution tier, the GPU ladder, code-server, and the display core's telemetry. Like the other
 * tabs it renders the snapshot (about 1 Hz, PERF-K011) and sends operations; it holds no state.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun DesktopSection(desktop: DesktopInfo) {
    val context = LocalContext.current
    val display = desktop.display

    Card("Desktop") {
        Fact("X server", listOf(desktop.xState, desktop.xDetail).filter { it.isNotEmpty() }.joinToString(" · "), stateColor(desktop.xState))
        Fact("XFCE4 session", listOf(desktop.sessionState, desktop.sessionDetail).filter { it.isNotEmpty() }.joinToString(" · "), stateColor(desktop.sessionState))
        if (!desktop.xInstalled || !desktop.sessionInstalled) {
            Body("The desktop packages are not installed in the Linux guest yet. From your computer run tools/stage2/provision-guest.sh.", PicoTheme.colorScheme.alert)
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Action("Start desktop") { setDesktop("enabled", true) }
            Action("Stop desktop") { setDesktop("enabled", false) }
            Action("Restart session") { CoreClient.request("desktop_restart", JSONObject().put("unit", "session")) }
        }
        Body("The desktop runs in the background service. Starting it does not need a window, and closing its window does not stop it.")
    }

    Card("Desktop window") {
        Fact("Output", ControlPanelModel.presentationSummary(display))
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Action("Open desktop window") { DesktopSession.openWindow(context, desktop.width, desktop.height) }
            Action("Close desktop (keep headless)") { DesktopSession.closeWindow(context) }
        }
        Body("Resolution of the virtual screen (switches live, programs keep running):")
        SegmentControl {
            listOf("720p", "1080p", "2K", "4K").forEach { tier ->
                SegmentItem(selected = desktop.resolution == tier, onClick = { setDesktop("resolution", tier) }, title = { Text(tier) })
            }
        }
        Fact("GPU memory for this tier", "about ${desktop.gpuEstimateMb} MB of the ${desktop.gpuBudgetMb} MB budget (three output buffers + staging texture)")
        Body("How the window shows the output:")
        SegmentControl {
            SegmentItem(selected = desktop.backend == "SurfaceRenderTexture", onClick = { setDesktop("backend", "SurfaceRenderTexture") }, title = { Text("RenderTexture (default)") })
            SegmentItem(selected = desktop.backend == "SurfaceView", onClick = { setDesktop("backend", "SurfaceView") }, title = { Text("SurfaceView (RGBA 8888)") })
        }
    }

    Card("GPU acceleration") {
        SegmentControl {
            listOf("L1", "L2", "L3", "L4").forEach { tier ->
                SegmentItem(selected = desktop.gpuRequested == tier, onClick = { setGpu("tier", tier) }, title = { Text(ControlPanelModel.gpuTierLabel(tier)) })
            }
        }
        Fact(
            "In effect",
            ControlPanelModel.gpuTierLabel(desktop.gpuEffective) + if (desktop.gpuFellBack) " (fallback from ${desktop.gpuRequested})" else "" + if (desktop.gpuProbing) " · probing…" else "",
            if (desktop.gpuFellBack) PicoTheme.colorScheme.alert else PicoTheme.colorScheme.passable,
        )
        desktop.gpuNotes.forEach { Body(it, PicoTheme.colorScheme.alert) }
        desktop.gpuLadder.forEach { rung ->
            Fact(
                "${rung.tier} ${rung.title}",
                if (rung.available) rung.probe.ifEmpty { "installed" } else rung.reason,
                if (rung.available) PicoTheme.colorScheme.labelPrimary else PicoTheme.colorScheme.labelSecondary,
            )
        }
        SwitchRow("Fall back automatically when the selected tier is unavailable or fails its probe", desktop.gpuAutoFallback) { setGpu("auto_fallback", it) }
        SwitchRow("TU_DEBUG=sysmem (Turnip without tiling; slower, for troubleshooting)", desktop.gpuSysmem) { setGpu("tu_sysmem", it) }
        Body("A tier change applies to programs started afterwards. Restart the session to apply it to the desktop itself.")
        FlowRow { Action("Probe all tiers") { CoreClient.request("gpu_probe") } }
    }

    Card("code-server") {
        SwitchRow("Run code-server (VS Code in the browser) on 127.0.0.1:${desktop.codeServerPort}", desktop.codeServerEnabled) {
            CoreClient.request("desktop_set", JSONObject().put("code_server", JSONObject().put("enabled", it)))
        }
        Fact(
            "State",
            listOf(desktop.codeServerState, desktop.codeServerDetail).filter { it.isNotEmpty() }.joinToString(" · "),
            if (desktop.codeServerHealthy) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.labelPrimary,
        )
        if (!desktop.codeServerInstalled) {
            Body("code-server is not installed in the Linux guest. From your computer run tools/stage2/install-code-server.sh.", PicoTheme.colorScheme.alert)
        }
        if (desktop.codeServerRequiresPassword && desktop.codeServerPassword.isNotEmpty()) {
            Fact("Password", desktop.codeServerPassword)
            Body("Loopback is shared by every app on the headset, so code-server asks for this password once per browser.")
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Action("Open code-server WebApp") { DesktopSession.openInBrowser(context, desktop.codeServerUrl) }
            if (desktop.codeServerPassword.isNotEmpty()) {
                Action("Copy password") {
                    context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText("code-server password", desktop.codeServerPassword))
                }
            }
        }
        Body("Other machines reach it through a forwarded port: add port ${desktop.codeServerPort} under Network → PortGate.")
    }

    Card("Display telemetry") {
        Fact("Frames", "${display.fps} fps now · ${display.frames} submitted (${display.fullFrames} full)")
        Fact("Damage", "%.1f%% of the screen per frame · ${display.damageRectsPerSecond} rectangles/s".format(display.damagePercent))
        Fact("Blit", "${display.presentUsAvg} µs average, ${display.presentUsMax} µs worst (upload + draw + queue)")
        Fact("GPU memory", ControlPanelModel.gpuMemory(display.gpuBytes, display.gpuBudgetBytes), if (display.gpuBytes <= display.gpuBudgetBytes) PicoTheme.colorScheme.labelPrimary else PicoTheme.colorScheme.error)
        Fact("Source", listOf(display.source, display.transport).filter { it.isNotEmpty() && it != "none" }.joinToString(" · ").ifEmpty { "none" })
        Fact("Output", if (display.attached) "${display.outputWidth}x${display.outputHeight} RGBA 8888, sRGB full range ${if (display.srgbFullRange) "confirmed" else "not confirmed"}" else "detached")
        if (display.renderer.isNotEmpty()) Fact("Blit GPU", display.renderer)
        Fact("X11 link", listOf(display.x11State, display.x11Detail).filter { it.isNotEmpty() }.joinToString(" · "))
        Fact("Input", "${display.inputEvents} events forwarded, ${display.inputDropped} dropped")
        Fact("Scanout sink", "${display.scanoutState.ifEmpty { "Off" }} · ${display.scanoutFlips} flips" + if (display.pixelCheck.isEmpty()) "" else " · pixel check ${display.pixelCheck}")
        if (display.errors > 0) Fact("Errors", "${display.errors} · ${display.lastError}", PicoTheme.colorScheme.alert)
    }
}

@Composable
private fun stateColor(state: String) =
    when (state) {
        "Running" -> PicoTheme.colorScheme.passable
        "Failed", "NotInstalled" -> PicoTheme.colorScheme.alert
        else -> PicoTheme.colorScheme.labelPrimary
    }

private fun setDesktop(key: String, value: Any) = CoreClient.request("desktop_set", JSONObject().put(key, value))

private fun setGpu(key: String, value: Any) = CoreClient.request("gpu_set", JSONObject().put(key, value))
