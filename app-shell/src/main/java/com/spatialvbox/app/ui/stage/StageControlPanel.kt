package com.spatialvbox.app.ui.stage

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.IconButton
import com.pico.spatial.ui.design.IconButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.foundation.material.backgroundMaterial
import com.pico.spatial.ui.platform.Material
import com.spatialvbox.app.R
import com.spatialvbox.app.ui.UiData
import com.spatialvbox.app.control.GameActions
import com.spatialvbox.app.desktop.GameInput
import com.spatialvbox.app.desktop.StageActions
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.ui.actions.DisplayActions
import com.spatialvbox.app.ui.model.StageComfortModel
import com.spatialvbox.app.ui.theme.Dimens
import com.spatialvbox.app.ui.theme.SvbTheme
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.viewport.DockButton
import com.spatialvbox.app.ui.viewport.DockCapsule
import com.spatialvbox.app.ui.viewport.DockDivider
import com.spatialvbox.app.ui.viewport.DockToggle
import com.spatialvbox.app.ui.viewport.ViewportUiState
import kotlinx.coroutines.delay

/** How long the expanded panel stays open without being used. */
private const val COLLAPSE_AFTER_MS = 8_000L

/**
 * The curved screen's control panel, shown in an `AttachmentPanel` beside the screen (right
 * by default). Collapsed it is one round handle, so nothing covers the picture while playing;
 * expanded it offers leaving, the comfort settings (distance, size, height) and a few
 * switches, and collapses again after eight seconds without use.
 *
 * `vertical` is the shape of the hosting panel; only the one that matches the current dock
 * edge has content, the other stays empty.
 */
@Composable
fun StageControlPanel(vertical: Boolean) {
    val edge by StageComfortStore.dockEdge.collectAsState()
    if (edge.vertical != vertical) return
    val context = LocalContext.current
    val expanded by ViewportUiState.stagePanelExpanded.collectAsState()
    val snapshot = UiData.snapshot()
    val comfort by StageComfortStore.comfort.collectAsState()
    val sideScreens by StageDesktop.sideScreens.collectAsState()
    val captured by GameInput.capturedWindow.collectAsState()
    var used by remember { mutableIntStateOf(0) }
    LaunchedEffect(expanded, used) {
        if (expanded) {
            delay(COLLAPSE_AFTER_MS)
            ViewportUiState.stagePanelExpanded.value = false
        }
    }
    val game = snapshot?.game

    SvbTheme {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            if (!expanded) {
                Box(Modifier.size(64.dp).clip(CircleShape).backgroundMaterial(enable = true, style = Material.Regular), contentAlignment = Alignment.Center) {
                    IconButton(
                        onClick = { ViewportUiState.stagePanelExpanded.value = true },
                        size = IconButtonDefaults.Regular,
                        colors = IconButtonDefaults.iconButtonColors(containerColor = Color.Transparent, contentColor = PicoTheme.colorScheme.labelPrimary),
                        modifier = Modifier.semantics { stateDescription = "collapsed" },
                    ) {
                        Icon(UiIcons.painter(R.drawable.ic_svb_ellipsis), contentDescription = "Curved screen controls", modifier = Modifier.size(24.dp))
                    }
                }
            } else {
                Box {
                    DockCapsule(vertical) {
                        val touch = { used++ }
                        Pairs(vertical) {
                            DockButton(R.drawable.ic_svb_collapse_window, str(R.string.action_exit_curved), "Leave Stage") { DisplayActions.leaveStage(context) }
                            DockButton(R.drawable.ic_svb_hmd, str(R.string.stage_recenter), "Recenter curved screen") { touch(); StageActions.recenter() }
                        }
                        DockDivider(vertical)
                        Stepper(R.drawable.ic_svb_distance, str(R.string.stage_distance), "%.1f m".format(comfort.radius), "Screen distance", StageComfortModel.RADIUS.atMin(comfort.radius), StageComfortModel.RADIUS.atMax(comfort.radius)) { touch(); StageComfortStore.stepRadius(it) }
                        Stepper(R.drawable.ic_svb_size, str(R.string.stage_size), "%.1f m".format(comfort.arcLength), "Screen size", StageComfortModel.ARC.atMin(comfort.arcLength), StageComfortModel.ARC.atMax(comfort.arcLength)) { touch(); StageComfortStore.stepArc(it) }
                        Stepper(R.drawable.ic_svb_height, str(R.string.stage_height), "%+.2f m".format(comfort.centerHeight), "Screen height", StageComfortModel.HEIGHT.atMin(comfort.centerHeight), StageComfortModel.HEIGHT.atMax(comfort.centerHeight)) { touch(); StageComfortStore.stepHeight(it) }
                        DockDivider(vertical)
                        Pairs(vertical) {
                            if (snapshot?.stage3?.server == "Wayland") {
                                DockToggle(R.drawable.ic_svb_windows, str(R.string.stage_side_windows), "Side windows", sideScreens, if (sideScreens) "on" else "off") { touch(); StageDesktop.sideScreens.value = it }
                            }
                            DockToggle(if (captured == 0) R.drawable.ic_svb_lock else R.drawable.ic_svb_unlock, str(R.string.input_lock_mouse), "Capture pointer", captured == 0, if (captured == 0) "captured, Ctrl+Alt releases" else "free") {
                                touch(); DisplayActions.capturePointer(0, it)
                            }
                        }
                        Pairs(vertical) {
                            DockToggle(R.drawable.ic_svb_volume, str(R.string.stage_sound), "Sound", snapshot?.stage3?.audioEnabled == true, if (snapshot?.stage3?.audioEnabled == true) "on" else "off") { touch(); DisplayActions.desktop("audio", it) }
                            if (game?.active == true) {
                                DockToggle(R.drawable.ic_svb_offline, str(R.string.game_offline), "Offline Proof", game.offlineProof, if (game.offlineProof) "on, network mode None" else "off") { touch(); GameActions.offlineProof(it) }
                            }
                        }
                        if (game?.active == true) {
                            Pairs(vertical) {
                                DockToggle(R.drawable.ic_svb_sliders, "MangoHud", "MangoHud", game.mangohud, if (game.mangohud) "on" else "off") { touch(); DisplayActions.game("mangohud", it) }
                                DockButton(R.drawable.ic_svb_power, str(R.string.action_exit_game_mode), "Leave Game Mode", danger = true) { GameActions.leave(context) }
                            }
                        }
                        DockDivider(vertical)
                        Pairs(vertical) {
                            DockButton(UiIcons.dock(edge), str(R.string.dock_position), "Control dock position", state = edge.name) { touch(); StageComfortStore.cycleDock() }
                            DockButton(R.drawable.ic_svb_cross, str(R.string.action_hide), "Collapse curved screen controls") { ViewportUiState.stagePanelExpanded.value = false }
                        }
                    }
                }
            }
        }
    }
}

/** In a vertical capsule two buttons share a row; in a horizontal one they simply follow each other. */
@Composable
private fun Pairs(vertical: Boolean, content: @Composable () -> Unit) {
    if (vertical) Row(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.Top) { content() } else content()
}

/** Minus, the reading, plus. The buttons stop at the range's ends. */
@Composable
private fun Stepper(icon: Int, label: String, value: String, name: String, atMin: Boolean, atMax: Boolean, onStep: (Int) -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        StepButton(R.drawable.ic_svb_minus, "$name decrease", !atMin) { onStep(-1) }
        Column(Modifier.size(width = 64.dp, height = 46.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Icon(UiIcons.painter(icon), null, Modifier.size(14.dp), tint = PicoTheme.colorScheme.labelSecondary)
                Text(label, style = PicoTheme.typography.labelSmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1)
            }
            Text(value, style = PicoTheme.typography.labelLarge, fontWeight = FontWeight.Bold, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1)
        }
        StepButton(R.drawable.ic_svb_plus, "$name increase", !atMax) { onStep(1) }
    }
}

@Composable
private fun StepButton(icon: Int, name: String, enabled: Boolean, onClick: () -> Unit) {
    IconButton(
        onClick = onClick,
        enabled = enabled,
        size = IconButtonDefaults.Small,
        colors = IconButtonDefaults.iconButtonColors(containerColor = PicoTheme.colorScheme.fillSecondary, contentColor = PicoTheme.colorScheme.labelPrimary),
    ) {
        Icon(UiIcons.painter(icon), contentDescription = name, modifier = Modifier.size(16.dp))
    }
}

