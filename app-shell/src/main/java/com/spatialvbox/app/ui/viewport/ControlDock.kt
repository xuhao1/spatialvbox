package com.spatialvbox.app.ui.viewport

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.IconButton
import com.pico.spatial.ui.design.IconButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.ToggleIconButton
import com.pico.spatial.ui.design.ToggleIconButtonDefaults
import com.pico.spatial.ui.foundation.geometry.DpOffset3D
import com.pico.spatial.ui.foundation.material.backgroundMaterial
import com.pico.spatial.ui.platform.Material
import com.pico.spatial.ui.foundation.geometry.NormalizedPoint3D
import com.pico.spatial.ui.foundation.window.Augment
import com.pico.spatial.ui.foundation.window.AugmentContentAlignment
import com.spatialvbox.app.desktop.AugmentKeyForwardHook
import com.spatialvbox.app.ui.model.DockAlignment
import com.spatialvbox.app.ui.model.DockAnchor
import com.spatialvbox.app.ui.model.DockPlacement
import com.spatialvbox.app.ui.model.ViewportModel
import com.spatialvbox.app.ui.theme.Dimens
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.SvbTheme
import com.spatialvbox.app.ui.theme.UiIcons

/**
 * Something attached to the outside of a Linux window: an SDK `Augment` at the model's
 * placement. Matches PICO SDK `Toolbar` / `Subwindow` (`focusable = true`, native
 * `enableMaterialBackground = true`, forward depth [ViewportModel.FORWARD_Z_DP]) so PICO OS 6
 * keeps the attached bar stably visible when the parent VM window gains focus.
 *
 * When [forwardKeysToWindow] is non-null, hardware keyboard events arriving while this bar holds
 * window focus are still forwarded straight into the guest VM.
 */
@Composable
fun DockedAugment(
    placement: DockPlacement,
    cornerRadius: Dp = 36.dp,
    focusable: Boolean = true,
    forwardKeysToWindow: Int? = null,
    content: @Composable () -> Unit,
) {
    Augment(
        anchor =
            when (placement.anchor) {
                DockAnchor.RightFront -> NormalizedPoint3D.RightFront
                DockAnchor.LeftFront -> NormalizedPoint3D.LeftFront
                DockAnchor.TopFront -> NormalizedPoint3D.TopFront
                DockAnchor.BottomFront -> NormalizedPoint3D.BottomFront
            },
        alignment =
            when (placement.alignment) {
                DockAlignment.CenterLeft -> AugmentContentAlignment.CenterLeft
                DockAlignment.CenterRight -> AugmentContentAlignment.CenterRight
                DockAlignment.BottomCenter -> AugmentContentAlignment.BottomCenter
                DockAlignment.TopCenter -> AugmentContentAlignment.TopCenter
            },
        offset = DpOffset3D(placement.offsetXDp.dp, placement.offsetYDp.dp, ViewportModel.FORWARD_Z_DP.dp),
        cornerRadius = cornerRadius,
        enableMaterialBackground = true,
        focusable = focusable,
    ) {
        if (forwardKeysToWindow != null) AugmentKeyForwardHook(forwardKeysToWindow)
        SvbTheme { content() }
    }
}

/** Dark tint over an Augment's native frosted-glass window background (no double material). */
fun Modifier.dockTint(shape: Shape): Modifier = clip(shape).background(MachineColors.barTint)

/** Frosted dark glass on a shape of its own: the system material clipped to the shape, tinted. */
fun Modifier.glassSurface(shape: Shape): Modifier = clip(shape).backgroundMaterial(enable = true, style = Material.Regular).background(MachineColors.barTint)

/** The frosted capsule of a control bar: a column on the left or right edge, a row above or below. */
@Composable
fun DockCapsule(vertical: Boolean, modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    val base = modifier.dockTint(Dimens.capsuleShape).padding(horizontal = if (vertical) 8.dp else 14.dp, vertical = if (vertical) 14.dp else 8.dp)
    if (vertical) {
        Column(base, horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(6.dp)) { content() }
    } else {
        Row(base, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) { content() }
    }
}

/**
 * One button of a bar: an icon over a short always-visible label (the SDK has no tooltip).
 * `name` is the stable accessibility name; `state` is what assistive technology reads back.
 */
@Composable
fun DockButton(icon: Int, label: String, name: String, state: String = "", danger: Boolean = false, badge: Boolean = false, onClick: () -> Unit) {
    Column(Modifier.widthIn(min = 64.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Box {
            IconButton(
                onClick = onClick,
                size = IconButtonDefaults.Small,
                colors = IconButtonDefaults.iconButtonColors(containerColor = Color.Transparent, contentColor = if (danger) PicoTheme.colorScheme.error else PicoTheme.colorScheme.labelPrimary),
                modifier = Modifier.semantics { if (state.isNotEmpty()) stateDescription = state },
            ) {
                Icon(UiIcons.painter(icon), contentDescription = name, modifier = Modifier.size(20.dp))
            }
            if (badge) Box(Modifier.align(Alignment.TopEnd).size(8.dp).background(PicoTheme.colorScheme.alert, CircleShape))
        }
        DockLabel(label)
    }
}

/** A two-state button of a bar; the checked state is drawn by the SDK toggle. */
@Composable
fun DockToggle(icon: Int, label: String, name: String, checked: Boolean, state: String, onChange: (Boolean) -> Unit) {
    Column(Modifier.widthIn(min = 64.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        ToggleIconButton(
            checked = checked,
            onCheckedChange = onChange,
            size = ToggleIconButtonDefaults.Small,
            colors =
                ToggleIconButtonDefaults.toggleIconButtonColors(
                    uncheckedContainerColor = Color.Transparent,
                    uncheckedContentColor = PicoTheme.colorScheme.labelPrimary,
                    checkedContainerColor = MachineColors.accent,
                    checkedContentColor = Color.White,
                ),
            modifier = Modifier.semantics { stateDescription = state },
        ) {
            Icon(UiIcons.painter(icon), contentDescription = name, modifier = Modifier.size(20.dp))
        }
        DockLabel(label)
    }
}

/** A button whose face is a short text (the current resolution tier). */
@Composable
fun DockTextButton(text: String, label: String, name: String, state: String, badge: Boolean = false, onClick: () -> Unit) {
    Column(Modifier.widthIn(min = 64.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Box {
            IconButton(
                onClick = onClick,
                size = IconButtonDefaults.Small,
                colors = IconButtonDefaults.iconButtonColors(containerColor = Color.Transparent, contentColor = PicoTheme.colorScheme.labelPrimary),
                modifier = Modifier.semantics { contentDescription = name; stateDescription = state },
            ) {
                Text(text, style = PicoTheme.typography.labelMedium, fontWeight = FontWeight.Bold, maxLines = 1)
            }
            if (badge) Box(Modifier.align(Alignment.TopEnd).size(8.dp).background(PicoTheme.colorScheme.alert, CircleShape))
        }
        DockLabel(label)
    }
}

@Composable
private fun DockLabel(label: String) {
    Text(label, Modifier.widthIn(max = 84.dp), style = PicoTheme.typography.labelSmall, color = PicoTheme.colorScheme.labelPrimary.copy(alpha = 0.82f), maxLines = 1, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center)
}

/** A thin divider between groups of a bar. */
@Composable
fun DockDivider(vertical: Boolean) {
    Box(Modifier.padding(if (vertical) 2.dp else 0.dp).background(MachineColors.stroke).then(if (vertical) Modifier.size(40.dp, 1.dp) else Modifier.size(1.dp, 40.dp)))
}
