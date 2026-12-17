package com.spatialvbox.app.stage0.ui

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Button
import com.pico.spatial.ui.design.ButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.SegmentControl
import com.pico.spatial.ui.design.SegmentItem
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.stage0.DisplayAb
import com.spatialvbox.app.stage0.Gate
import com.spatialvbox.app.stage0.InputLog
import com.spatialvbox.app.stage0.ProbeResult
import com.spatialvbox.app.stage0.ProbeStatus
import com.spatialvbox.app.stage0.Stage0Actions
import com.spatialvbox.app.stage0.Stage0Store

/**
 * Stage 0 diagnostics panel: one tab per gate, every row backed by a probe that ran inside this
 * app's sandbox. The panel only recomposes when a probe publishes a result.
 */
@Composable
fun Stage0Panel() {
    val context = LocalContext.current.applicationContext
    val results by Stage0Store.results.collectAsState()
    var gate by remember { mutableStateOf(Gate.PSW01) }

    LaunchedEffect(Unit) {
        // First launch: run the side-effect-free probes so the panel opens with real data.
        if (results.values.all { it.outcome.status == ProbeStatus.PENDING }) Stage0Store.runAuto()
    }

    Column(
        modifier = Modifier.fillMaxSize().padding(horizontal = 32.dp, vertical = 24.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text("SpatialVBox · Stage 0 gates", style = PicoTheme.typography.titleLarge, color = PicoTheme.colorScheme.labelPrimary)
                Text(
                    "Live probes from the targetSdk ${context.applicationInfo.targetSdkVersion} app sandbox · ${summary(results.values)}",
                    style = PicoTheme.typography.bodySmall,
                    color = PicoTheme.colorScheme.labelSecondary,
                )
            }
            Button(onClick = { Stage0Store.runAuto() }) { Text("Run all probes") }
        }

        SegmentControl {
            Gate.entries.forEach { item ->
                SegmentItem(
                    selected = gate == item,
                    onClick = { gate = item },
                    title = { Text(item.label) },
                )
            }
        }

        Column(
            modifier = Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(gate.title, style = PicoTheme.typography.titleMedium, color = PicoTheme.colorScheme.labelPrimary)
            GateActions(gate, context)
            results.values.filter { it.gate == gate }.sortedBy { order(it.id) }.forEach { ProbeCard(it) }
            if (gate == Gate.PSW04) InputEventsCard()
        }
    }
}

private fun order(id: String): Int = Stage0Store.probes.indexOfFirst { it.id == id }

private fun summary(results: Collection<ProbeResult>): String {
    val counts = results.groupingBy { it.outcome.status }.eachCount()
    return "pass ${counts[ProbeStatus.PASS] ?: 0} · warn ${counts[ProbeStatus.WARN] ?: 0} · fail ${counts[ProbeStatus.FAIL] ?: 0} · " +
        "info ${counts[ProbeStatus.INFO] ?: 0} · pending ${(counts[ProbeStatus.PENDING] ?: 0) + (counts[ProbeStatus.RUNNING] ?: 0)}"
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun GateActions(gate: Gate, context: Context) {
    FlowRow(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        when (gate) {
            Gate.PSW01 -> {
                Action("Heartbeat + wake lock") { Stage0Actions.startHeartbeat(context, holdWakeLock = true) }
                Action("Heartbeat, no wake lock") { Stage0Actions.startHeartbeat(context, holdWakeLock = false) }
                Action("Stop heartbeat") { Stage0Actions.stopHeartbeat(context) }
                Action("Analyse heartbeat") { Stage0Store.run("k0_heartbeat") }
                Action("Phantom soak") { Stage0Actions.runPhantomSoak() }
            }
            Gate.PSW02 -> {
                Action("Re-run GPU probes") {
                    listOf("kgsl_access", "ahb_linear_uds", "vulkan_vendor", "vulkan_turnip").forEach { Stage0Store.run(it) }
                }
            }
            Gate.PSW03 -> {
                Action("Start listeners (Mirrored / NAT)") { Stage0Actions.startNetServers(context) }
                Action("Stop listeners (None)") { Stage0Actions.stopNetServers() }
                Action("Re-run network probes") {
                    listOf("net_interfaces", "net_sockets", "net_servers").forEach { Stage0Store.run(it) }
                }
            }
            Gate.PSW04 -> {
                DisplayAb.Size.entries.forEach { size ->
                    Action("RenderTexture ${size.name}") { Stage0Actions.openDisplayWindow(context, DisplayAb.SRT_WINDOW, size) }
                }
                DisplayAb.Size.entries.forEach { size ->
                    Action("SurfaceView ${size.name}") { Stage0Actions.openDisplayWindow(context, DisplayAb.SV_WINDOW, size) }
                }
                Action("Close A/B windows") { Stage0Actions.closeDisplayWindows(context) }
                Action("Re-run exec probes") {
                    listOf("jnilibs_execve", "exec_memory", "proot_host", "proot_guest", "display_ab", "input_devices")
                        .forEach { Stage0Store.run(it) }
                }
            }
        }
    }
}

@Composable
private fun Action(label: String, onClick: () -> Unit) {
    Button(onClick = onClick, size = ButtonDefaults.Small) { Text(label) }
}

@Composable
private fun statusColor(status: ProbeStatus): Color =
    when (status) {
        ProbeStatus.PASS -> PicoTheme.colorScheme.passable
        ProbeStatus.WARN -> PicoTheme.colorScheme.alert
        ProbeStatus.FAIL -> PicoTheme.colorScheme.error
        ProbeStatus.RUNNING -> PicoTheme.colorScheme.interaction
        ProbeStatus.INFO, ProbeStatus.PENDING -> PicoTheme.colorScheme.labelTertiary
    }

@Composable
private fun ProbeCard(result: ProbeResult) {
    var expanded by remember(result.id) { mutableStateOf(false) }
    Column(
        modifier =
            Modifier.fillMaxWidth()
                .background(PicoTheme.colorScheme.fillSecondary, RoundedCornerShape(16.dp))
                .padding(horizontal = 20.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(
                result.outcome.status.name,
                style = PicoTheme.typography.labelMedium,
                color = statusColor(result.outcome.status),
            )
            Text(
                result.title,
                modifier = Modifier.weight(1f),
                style = PicoTheme.typography.titleSmall,
                color = PicoTheme.colorScheme.labelPrimary,
            )
            if (result.outcome.details.isNotEmpty()) {
                Action(if (expanded) "Hide details" else "Details (${result.outcome.details.size})") { expanded = !expanded }
            }
            Action("Run") { Stage0Store.run(result.id, soak = result.id == "phantom_soak") }
        }
        Text(result.outcome.summary, style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelSecondary)
        if (expanded) {
            Spacer(Modifier.padding(top = 2.dp))
            MonoLines(result.outcome.details)
        }
    }
}

@Composable
private fun InputEventsCard() {
    val events by InputLog.events.collectAsState()
    Column(
        modifier =
            Modifier.fillMaxWidth()
                .background(PicoTheme.colorScheme.fillSecondary, RoundedCornerShape(16.dp))
                .padding(horizontal = 20.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text("Keyboard / pointer events seen by Stage 0 windows", style = PicoTheme.typography.titleSmall, color = PicoTheme.colorScheme.labelPrimary)
        if (events.isEmpty()) {
            Text(
                "No events yet. Open an A/B window, focus it, then type or move a Bluetooth mouse.",
                style = PicoTheme.typography.bodyMedium,
                color = PicoTheme.colorScheme.labelSecondary,
            )
        } else {
            MonoLines(events.take(12))
        }
    }
}

@Composable
private fun MonoLines(lines: List<String>) {
    val style = PicoTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace)
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        lines.forEach { Text(it, style = style, color = PicoTheme.colorScheme.labelSecondary) }
    }
}
