package com.spatialvbox.app.ui.screens.config

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.control.Stage3Model
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.ui.actions.DisplayActions
import com.spatialvbox.app.ui.components.ActionSetting
import com.spatialvbox.app.ui.components.ConfirmDialog
import com.spatialvbox.app.ui.components.LimitBar
import com.spatialvbox.app.ui.components.NoticeBar
import com.spatialvbox.app.ui.components.OptionCard
import com.spatialvbox.app.ui.components.RowDivider
import com.spatialvbox.app.ui.components.SegmentSetting
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SettingRow
import com.spatialvbox.app.ui.components.SwitchSetting
import com.spatialvbox.app.ui.components.ValueSetting
import com.spatialvbox.app.ui.model.ControlDockEdge
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.model.UiEnv
import com.spatialvbox.app.ui.model.ViewportModel
import com.spatialvbox.app.ui.screens.Grid
import com.spatialvbox.app.ui.theme.dockEdgeLabel
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text
import com.spatialvbox.app.ui.viewport.ViewportPrefs
import com.spatialvbox.app.ui.viewport.ViewportUiState

@Composable
internal fun DisplayPage(id: MachineId, s: CoreSnapshot, env: UiEnv) {
    val context = LocalContext.current
    val desktop = s.desktop
    val stage3 = s.stage3
    val autoUpgrade by ViewportPrefs.autoUpgrade.collectAsState()
    val dockEdge by ViewportPrefs.dockEdge.collectAsState()
    val contentWidth by ViewportUiState.contentWidthDp.collectAsState()
    var pendingServer by remember { mutableStateOf<String?>(null) }
    var confirmRestart by remember { mutableStateOf(false) }

    if (id == MachineId.GameMode) NoticeBar(str(R.string.shared_display_hint), Tone.Idle)

    SettingGroup {
        SegmentSetting(
            R.drawable.ic_svb_tv, str(R.string.display_resolution), str(R.string.display_resolution_hint, desktop.width, desktop.height),
            Labels.RESOLUTIONS.map { it to it }, desktop.resolution, "Resolution",
        ) { DisplayActions.desktop("resolution", it) }
        if (env.windowOpen && ViewportModel.sharperTier(desktop.resolution, contentWidth) != null) {
            Text(str(R.string.display_sharper), Modifier.padding(start = 52.dp, end = 16.dp, bottom = 6.dp), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.alert)
        }
        SettingRow(null, str(R.string.display_gpu_memory), str(R.string.display_gpu_memory_value, desktop.gpuEstimateMb, desktop.gpuBudgetMb), below = {
            LimitBar((desktop.gpuEstimateMb.toFloat() / desktop.gpuBudgetMb.coerceAtLeast(1)).coerceIn(0f, 1f), null, null, if (desktop.gpuEstimateMb <= desktop.gpuBudgetMb) PicoTheme.colorScheme.passable else PicoTheme.colorScheme.error)
        })
        RowDivider()
        SwitchSetting(R.drawable.ic_svb_expand_window, str(R.string.display_auto_upgrade), str(R.string.display_auto_upgrade_hint), autoUpgrade, "Auto-upgrade resolution") { ViewportPrefs.setAutoUpgrade(it) }
        RowDivider()
        SegmentSetting(
            com.spatialvbox.app.ui.theme.UiIcons.dock(dockEdge), str(R.string.dock_position), str(R.string.dock_position_hint),
            ControlDockEdge.values().map { it.name to str(dockEdgeLabel(it)) }, dockEdge.name, "Control dock position",
        ) { ViewportPrefs.setDockEdge(ControlDockEdge.parse(it)) }
    }

    SettingGroup(str(R.string.display_presentation)) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Grid(listOf("X11", "Wayland", "Curved"), columns = 3, gap = 10) { mode, modifier ->
                when (mode) {
                    "X11" -> OptionCard(str(R.string.present_window), str(R.string.present_window_hint), stage3.server == "X11" && !env.stageActive, modifier, icon = R.drawable.ic_svb_rectangle, name = "Presentation single window") { if (stage3.server != "X11") pendingServer = "X11" }
                    "Wayland" -> OptionCard(str(R.string.present_multi), str(R.string.present_multi_hint), stage3.server == "Wayland" && !env.stageActive, modifier, icon = R.drawable.ic_svb_windows, name = "Presentation multiple windows") { if (stage3.server != "Wayland") pendingServer = "Wayland" }
                    else -> OptionCard(str(R.string.curved_screen), str(R.string.present_curved_hint), env.stageActive, modifier, icon = R.drawable.ic_svb_fullscreen, name = "Launch Stage") { if (!env.stageActive) DisplayActions.enterStage(context) }
                }
            }
        }
        val immersive by ViewportPrefs.stageImmersive.collectAsState()
        val sideScreens by StageDesktop.sideScreens.collectAsState()
        SwitchSetting(null, str(R.string.curved_immersive), str(R.string.curved_immersive_hint), immersive, "Curved screen immersive") { ViewportPrefs.setStageImmersive(it) }
        RowDivider()
        SwitchSetting(null, str(R.string.curved_side_windows), str(R.string.curved_side_windows_hint), sideScreens, "Curved screen side windows") { StageDesktop.sideScreens.value = it }
        if (stage3.server == "Wayland") {
            RowDivider()
            SegmentSetting(
                R.drawable.ic_svb_layers, str(R.string.display_scaling), str(R.string.display_scaling_hint),
                listOf(120, 150, 180, 240).map { it.toString() to Stage3Model.scaleLabel(it) }, stage3.waylandScale120.toString(), "Wayland scaling",
            ) { DisplayActions.desktop("wayland_scale_120", it.toInt()) }
        }
    }

    SettingGroup(str(R.string.display_gpu)) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Grid(Labels.GPU_TIERS, columns = 2, gap = 10) { tier, modifier ->
                val rung = desktop.gpuLadder.firstOrNull { it.tier == tier }
                val available = rung?.available ?: true
                val effective = desktop.gpuEffective == tier
                OptionCard(
                    Labels.gpuTier(tier).text(),
                    if (!available) rung?.reason.orEmpty() else str(gpuHint(tier)),
                    desktop.gpuRequested == tier, modifier, enabled = available,
                    badge = when {
                        effective && desktop.gpuFellBack -> str(R.string.gpu_in_use_fallback)
                        effective -> str(R.string.gpu_in_use)
                        else -> ""
                    },
                    badgeTone = if (desktop.gpuFellBack) Tone.Attention else Tone.Running,
                    name = "Graphics acceleration $tier",
                ) { DisplayActions.gpu("tier", tier) }
            }
            Text(str(R.string.gpu_apply_hint), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
            desktop.gpuNotes.forEach { Text(it, style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.alert) }
        }
        SwitchSetting(null, str(R.string.gpu_auto_fallback), str(R.string.gpu_auto_fallback_hint), desktop.gpuAutoFallback, "Graphics automatic fallback") { DisplayActions.gpu("auto_fallback", it) }
    }

    SettingGroup(str(R.string.display_audio)) {
        SwitchSetting(R.drawable.ic_svb_volume, str(R.string.display_audio), str(R.string.display_audio_hint), stage3.audioEnabled, "Sound") { DisplayActions.desktop("audio", it) }
    }

    CollapsedGroup(str(R.string.display_advanced), "Advanced display settings") {
        SettingGroup {
            SegmentSetting(
                null, str(R.string.adv_output), str(R.string.adv_output_hint),
                listOf("SurfaceRenderTexture" to "RenderTexture", "SurfaceView" to "SurfaceView"), desktop.backend, "Output backend",
            ) { DisplayActions.desktop("backend", it) }
            RowDivider()
            SegmentSetting(
                null, str(R.string.adv_presenter), str(R.string.adv_presenter_hint),
                listOf("Auto" to str(R.string.option_auto), "Vulkan" to "Vulkan", "Egl" to "EGL"), s.game.presenterPreference, "Presenter",
            ) { DisplayActions.desktop("presenter", it) }
            RowDivider()
            SwitchSetting(null, "TU_DEBUG=sysmem", str(R.string.adv_sysmem_hint), desktop.gpuSysmem, "Turnip sysmem") { DisplayActions.gpu("tu_sysmem", it) }
            RowDivider()
            ActionSetting(null, str(R.string.adv_probe), str(R.string.adv_probe_hint), str(if (desktop.gpuProbing) R.string.adv_probing else R.string.adv_probe_action), "Probe all graphics tiers", enabled = !desktop.gpuProbing) { DisplayActions.probeGpu() }
        }
    }

    SettingGroup {
        ActionSetting(R.drawable.ic_svb_refresh, str(R.string.action_restart_session), str(R.string.restart_session_hint), str(R.string.action_restart), "Restart session") { confirmRestart = true }
    }

    pendingServer?.let { server ->
        ConfirmDialog(str(R.string.confirm_server_title), str(R.string.confirm_server), onConfirm = { DisplayActions.desktop("server", server) }, onDismiss = { pendingServer = null })
    }
    if (confirmRestart) ConfirmDialog(str(R.string.confirm_restart_session_title), str(R.string.confirm_restart_session), onConfirm = { DisplayActions.restartSession() }, onDismiss = { confirmRestart = false })
}

private fun gpuHint(tier: String): Int =
    when (tier) {
        "L1" -> R.string.gpu_turnip_hint
        "L2" -> R.string.gpu_wrapper_hint
        "L3" -> R.string.gpu_venus_hint
        else -> R.string.gpu_software_hint
    }

/** The virtual machine's display is read-only: it follows the main desktop. */
@Composable
internal fun VmDisplayPage(s: CoreSnapshot) {
    SettingGroup {
        ValueSetting(R.drawable.ic_svb_tv, str(R.string.vm_display), s.stage3.vm.displaySummary.ifEmpty { "—" }, str(R.string.vm_display_hint))
    }
}
