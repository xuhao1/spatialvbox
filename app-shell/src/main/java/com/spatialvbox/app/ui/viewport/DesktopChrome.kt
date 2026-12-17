package com.spatialvbox.app.ui.viewport

import android.os.SystemClock
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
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
import androidx.compose.ui.composed
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.SegmentControl
import com.pico.spatial.ui.design.SegmentItem
import com.pico.spatial.ui.design.Switch
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.ToggleIconButton
import com.pico.spatial.ui.design.ToggleIconButtonDefaults
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.desktop.GameInput
import com.spatialvbox.app.desktop.ImeStrip
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.ui.UiData
import com.spatialvbox.app.ui.actions.DisplayActions
import com.spatialvbox.app.ui.actions.ManagerLauncher
import com.spatialvbox.app.ui.actions.NetActions
import com.spatialvbox.app.ui.components.ConfirmDialog
import com.spatialvbox.app.ui.components.PrimaryButton
import com.spatialvbox.app.ui.model.ControlDockEdge
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.ViewportModel
import com.spatialvbox.app.ui.nav.ConfigCategory
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.screens.BarIconButton
import com.spatialvbox.app.ui.theme.Dimens
import com.spatialvbox.app.ui.theme.SvbTheme
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.dockEdgeLabel
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text
import kotlinx.coroutines.delay

/**
 * Put on the box around the Linux screen: reports the content width (for the sharpness hint)
 * and notes pointer movement (to bring the bar back) without consuming any event and without
 * recomposing anything per event.
 */
fun Modifier.viewportWatch(): Modifier =
    composed {
        val density = LocalDensity.current
        onSizeChanged { ViewportUiState.contentWidthDp.value = with(density) { it.width.toDp().value } }
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        awaitPointerEvent(PointerEventPass.Initial)
                        ViewportUiState.notePointerActivity(SystemClock.uptimeMillis())
                    }
                }
            }
    }

/**
 * Everything around the frameless desktop window: the control bar docked to one of its four
 * edges (right by default, clear of the system Dock below the window), the Quick Settings
 * panel that opens on that same edge, and the input-method strip. The window itself shows
 * only the Linux screen.
 */
@Composable
fun DesktopChrome() {
    val context = LocalContext.current
    val hostView = LocalView.current
    LaunchedEffect(Unit) {
        ViewportPrefs.ensure(context)
        UiData.installDebugHooks(context)
    }
    // Preview data (debug tooling) shows here too; real windows always act on the live core.
    val snapshot = UiData.snapshot()
    val edge by ViewportPrefs.dockEdge.collectAsState()
    val quickOpen by ViewportUiState.quickSettingsOpen.collectAsState()
    val inputShown by ViewportUiState.inputShown.collectAsState()
    val captured by GameInput.capturedWindow.collectAsState()
    val stageActive by StageDesktop.active.collectAsState()
    val contentWidth by ViewportUiState.contentWidthDp.collectAsState()
    val autoUpgrade by ViewportPrefs.autoUpgrade.collectAsState()
    val current = snapshot
    val resolution = current?.desktop?.resolution ?: "1080p"
    val gameActive = current?.game?.active == true
    var confirmStop by remember { mutableStateOf(false) }

    LaunchedEffect(confirmStop) { ViewportUiState.dialogOpen.value = confirmStop }
    DisposableEffect(Unit) { onDispose { ViewportUiState.dialogOpen.value = false } }

    // Controller use and pointer movement are sampled once a second: the bar's visibility only
    // changes at these turning points, never per frame (PERF-K011).
    var controllerActive by remember { mutableStateOf(false) }
    var pointerMoved by remember { mutableStateOf(true) }
    LaunchedEffect(gameActive) {
        var events = GameInput.controllerEvents
        var lastEventAt = 0L
        while (true) {
            val now = SystemClock.uptimeMillis()
            val seen = GameInput.controllerEvents
            if (seen != events) {
                events = seen
                lastEventAt = now
            }
            controllerActive = lastEventAt != 0L && now - lastEventAt < ViewportModel.CONTROLLER_IDLE_MS
            val seenPointerAt = ViewportUiState.lastPointerActivityAt
            pointerMoved = seenPointerAt != 0L && seenPointerAt >= lastEventAt
            delay(1_000)
        }
    }

    // The sharper tier is suggested (and, if the user opted in, selected) only once the size
    // has been stable for a moment: one operation per resize at most.
    var sharper by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(contentWidth, resolution, autoUpgrade) {
        sharper = null
        delay(ViewportModel.SETTLE_MS)
        sharper = ViewportModel.sharperTier(resolution, contentWidth)
        ViewportModel.autoUpgrade(resolution, contentWidth, autoUpgrade)?.let { DisplayActions.desktop("resolution", it) }
    }

    val returnFocusToVm = { hostView.post { hostView.requestFocus() }; Unit }

    if (ViewportModel.barVisible(captured == 0, gameActive, controllerActive, pointerMoved, inputShown, quickOpen)) {
        DockedAugment(ViewportModel.dock(edge), cornerRadius = 36.dp, forwardKeysToWindow = 0) {
            DockCapsule(edge.vertical) {
                DockButton(R.drawable.ic_svb_eye_slash, str(R.string.dock_background), "Close Desktop (Keep Headless)") { DisplayActions.hideWindow(context) }
                DockButton(R.drawable.ic_svb_fullscreen, str(R.string.curved_screen), "Launch Stage", state = if (stageActive) "open" else "closed") { DisplayActions.enterStage(context) }
                DockTextButton(resolution, str(R.string.display_resolution), "Resolution", state = resolution, badge = sharper != null) { ViewportUiState.quickSettingsOpen.value = true }
                DockToggle(if (captured == 0) R.drawable.ic_svb_lock else R.drawable.ic_svb_unlock, str(R.string.input_lock_mouse), "Capture pointer", captured == 0, if (captured == 0) "captured, Ctrl+Alt releases" else "free") {
                    DisplayActions.capturePointer(0, it)
                    returnFocusToVm()
                }
                DockToggle(R.drawable.ic_svb_keyboard, str(R.string.dock_keyboard), "Input method", inputShown, if (inputShown) "shown" else "hidden") { ViewportUiState.inputShown.value = it }
                if (current != null && gameActive) {
                    DockToggle(R.drawable.ic_svb_offline, str(R.string.game_offline), "Offline Proof", current.game.offlineProof, if (current.game.offlineProof) "on, network mode None" else "off") {
                        DisplayActions.offlineMode(it)
                        returnFocusToVm()
                    }
                }
                DockDivider(edge.vertical)
                DockToggle(R.drawable.ic_svb_sliders, str(R.string.quick_settings), "Quick Settings", quickOpen, if (quickOpen) "open" else "closed") { ViewportUiState.quickSettingsOpen.value = it }
                DockButton(UiIcons.dock(edge), str(R.string.dock_position), "Control dock position", state = edge.name) {
                    ViewportPrefs.setDockEdge(edge.next())
                    returnFocusToVm()
                }
                DockButton(R.drawable.ic_svb_settings, str(R.string.dock_full_settings), "Settings") { ManagerLauncher.open(context, Route.Config(MachineId.Ubuntu, ConfigCategory.Display)) }
                DockDivider(edge.vertical)
                DockButton(R.drawable.ic_svb_power, str(R.string.dock_stop_desktop), "Stop desktop", danger = true) { confirmStop = true }
            }
        }
        if (quickOpen) {
            DockedAugment(ViewportModel.quickSettings(edge), cornerRadius = 24.dp, forwardKeysToWindow = 0) {
                QuickSettingsPanel(current, edge, resolution, sharper, captured == 0)
            }
        }
    }
    if (confirmStop) {
        SvbTheme {
            ConfirmDialog(str(R.string.confirm_stop_desktop_title), str(R.string.confirm_stop_desktop), str(R.string.dock_stop_desktop), danger = true, onConfirm = { DisplayActions.stopDesktop(context) }, onDismiss = { confirmStop = false })
        }
    }
    if (inputShown) InputStripAugment(edge, window = 0) { ViewportUiState.inputShown.value = false }
}

/**
 * The input-method strip: an Android text field outside the window, so the system keyboard
 * and Chinese input work as in any app. It sits above the window, or below it while the
 * control bar is docked at the top, so the two never overlap.
 */
@Composable
fun InputStripAugment(controlEdge: ControlDockEdge, window: Int, onClose: () -> Unit) {
    DockedAugment(ViewportModel.inputStrip(controlEdge), cornerRadius = 36.dp, focusable = true, forwardKeysToWindow = null) {
        Row(
            Modifier.width(600.dp).dockTint(Dimens.capsuleShape).padding(start = 16.dp, end = 8.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(UiIcons.painter(R.drawable.ic_svb_keyboard), null, Modifier.size(20.dp), tint = PicoTheme.colorScheme.labelSecondary)
            ImeStrip(window = window, modifier = Modifier.weight(1f))
            BarIconButton(R.drawable.ic_svb_cross, "Hide input method", onClick = onClose)
        }
    }
}

/**
 * Quick Settings: the handful of things worth changing without leaving the Linux screen.
 * Each control shows the snapshot and sends one operation, exactly like the full settings.
 */
@Composable
private fun QuickSettingsPanel(snapshot: CoreSnapshot?, edge: ControlDockEdge, resolution: String, sharper: String?, pointerCaptured: Boolean) {
    val context = LocalContext.current
    val autoUpgrade by ViewportPrefs.autoUpgrade.collectAsState()
    Column(Modifier.width(372.dp).dockTint(Dimens.heroShape).padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(str(R.string.quick_settings), Modifier.weight(1f), style = PicoTheme.typography.titleSmall, fontWeight = FontWeight.Bold, color = PicoTheme.colorScheme.labelPrimary)
            BarIconButton(R.drawable.ic_svb_cross, "Close Quick Settings") { ViewportUiState.quickSettingsOpen.value = false }
        }
        QuickLabel(str(R.string.display_resolution))
        Box(Modifier.semantics { contentDescription = "Quick resolution"; stateDescription = resolution }) {
            SegmentControl { Labels.RESOLUTIONS.forEach { tier -> SegmentItem(selected = resolution == tier, onClick = { DisplayActions.desktop("resolution", tier) }, title = { Text(tier) }) } }
        }
        if (sharper != null) Text(str(R.string.display_sharper), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.alert)
        QuickSwitch(str(R.string.display_auto_upgrade), autoUpgrade, "Quick auto-upgrade resolution") { ViewportPrefs.setAutoUpgrade(it) }
        if (snapshot != null) {
            QuickLabel(str(R.string.net_mode))
            if (snapshot.game.offlineProof) {
                Text(str(R.string.net_offline_active, Labels.netMode(snapshot.game.offlineReturnsTo.ifEmpty { snapshot.net.mode }).text()), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.alert)
            } else {
                Box(Modifier.semantics { contentDescription = "Quick network mode"; stateDescription = snapshot.net.mode }) {
                    SegmentControl {
                        listOf("Mirrored" to "Mirrored", "Nat" to "NAT", "Mesh" to "Mesh", "None" to "None").forEach { (mode, label) ->
                            SegmentItem(selected = snapshot.net.mode == mode, onClick = { NetActions.set("mode", mode) }, title = { Text(label, maxLines = 1) })
                        }
                    }
                }
            }
            if (snapshot.game.active) QuickSwitch(str(R.string.game_offline), snapshot.game.offlineProof, "Quick offline mode") { DisplayActions.offlineMode(it) }
            QuickSwitch(str(R.string.display_audio), snapshot.stage3.audioEnabled, "Quick sound") { DisplayActions.desktop("audio", it) }
        }
        QuickSwitch(str(R.string.input_lock_mouse), pointerCaptured, "Quick lock mouse") { DisplayActions.capturePointer(0, it) }
        QuickLabel(str(R.string.dock_position))
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ControlDockEdge.values().forEach { item ->
                Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    ToggleIconButton(
                        checked = edge == item,
                        onCheckedChange = { ViewportPrefs.setDockEdge(item) },
                        size = ToggleIconButtonDefaults.Small,
                        modifier = Modifier.semantics { stateDescription = if (edge == item) "selected" else "not selected" },
                    ) {
                        Icon(UiIcons.painter(UiIcons.dock(item)), contentDescription = "Dock ${item.name}", modifier = Modifier.size(20.dp))
                    }
                    Text(str(dockEdgeLabel(item)), style = PicoTheme.typography.labelSmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1)
                }
            }
        }
        PrimaryButton(str(R.string.dock_full_settings), "Open Full Manager", Modifier.fillMaxWidth(), icon = R.drawable.ic_svb_open) { ManagerLauncher.open(context, Route.Config(MachineId.Ubuntu, ConfigCategory.Display)) }
    }
}

@Composable
private fun QuickLabel(text: String) {
    Text(text, style = PicoTheme.typography.labelMedium, color = PicoTheme.colorScheme.labelSecondary)
}

@Composable
private fun QuickSwitch(label: String, checked: Boolean, name: String, onChange: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(label, Modifier.weight(1f), style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelPrimary)
        Switch(checked, onChange, Modifier.semantics { contentDescription = name; stateDescription = if (checked) "on" else "off" })
    }
}
