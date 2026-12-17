package com.spatialvbox.app.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.LinearProgressDefaults
import com.pico.spatial.ui.design.LinearProgressIndicator
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.foundation.hover.spatialHoverEffect
import com.spatialvbox.app.R
import com.spatialvbox.app.ui.model.ResourceTile
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.theme.Dimens
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.text
import com.spatialvbox.app.ui.theme.toneColor

/**
 * An inset surface on the window's glass. The window's own material is the only blur; cards
 * are a flat fill painted over it (no extra blur, stroke or shadow).
 */
@Composable
fun InsetCard(modifier: Modifier = Modifier, shape: Shape = Dimens.cardShape, selected: Boolean = false, content: @Composable ColumnScope.() -> Unit) {
    Column(
        modifier =
            modifier
                .background(if (selected) MachineColors.insetSelected else MachineColors.inset, shape)
                .then(if (selected) Modifier.border(1.dp, MachineColors.accent, shape) else Modifier),
        content = content,
    )
}

/** Makes a custom card a button: spatial hover on its own shape, one accessible name. */
fun Modifier.cardClick(name: String, shape: Shape = Dimens.cardShape, enabled: Boolean = true, state: String = "", onClick: () -> Unit): Modifier =
    clip(shape)
        .spatialHoverEffect()
        .clickable(enabled = enabled, onClick = onClick)
        .semantics(mergeDescendants = true) {
            contentDescription = name
            role = Role.Button
            if (state.isNotEmpty()) stateDescription = state
        }

/** One reading of the resource strip; the memory tile carries a bar with its two limit marks. */
@Composable
fun MetricTile(tile: ResourceTile, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val label = tile.label.text()
    val value = tile.value.text()
    InsetCard(modifier.cardClick("$label: $value", onClick = onClick)) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Icon(UiIcons.painter(UiIcons.resource(tile.kind)), null, Modifier.size(22.dp), tint = PicoTheme.colorScheme.labelSecondary)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(label, style = PicoTheme.typography.labelMedium, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1)
                Text(
                    value, style = PicoTheme.typography.titleSmall, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    color = if (tile.tone == Tone.Attention || tile.tone == Tone.Error) toneColor(tile.tone) else PicoTheme.colorScheme.labelPrimary,
                )
                tile.progress?.let { progress -> LimitBar(progress, tile.softMark, tile.hardMark, toneColor(tile.tone)) }
            }
        }
    }
}

/** A thin progress bar with the soft and hard limit marks drawn over it. */
@Composable
fun LimitBar(progress: Float, softMark: Float?, hardMark: Float?, color: Color, modifier: Modifier = Modifier) {
    val soft = PicoTheme.colorScheme.alert
    val hard = PicoTheme.colorScheme.error
    LinearProgressIndicator(
        progress = { progress },
        modifier =
            modifier.fillMaxWidth().drawWithContent {
                drawContent()
                softMark?.let { drawLine(soft, Offset(size.width * it, 0f), Offset(size.width * it, size.height), strokeWidth = 2.dp.toPx()) }
                hardMark?.let { drawLine(hard, Offset(size.width * it, 0f), Offset(size.width * it, size.height), strokeWidth = 2.dp.toPx()) }
            },
        colors = LinearProgressDefaults.linearProgressColors(backgroundColor = PicoTheme.colorScheme.fillSecondary, indicatorColor = color),
    )
}

/** A settings category on the machine page: its name and two lines of what is set now. */
@Composable
fun SummaryCardView(icon: Int, title: String, line1: String, line2: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    InsetCard(modifier.cardClick(title, onClick = onClick)) {
        Row(Modifier.fillMaxWidth().padding(16.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Icon(UiIcons.painter(icon), null, Modifier.padding(top = 2.dp).size(20.dp), tint = PicoTheme.colorScheme.labelSecondary)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, style = PicoTheme.typography.titleSmall, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(line1, style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(line2, style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            Icon(UiIcons.painter(R.drawable.ic_svb_chevron_right), null, Modifier.align(Alignment.CenterVertically).size(16.dp), tint = PicoTheme.colorScheme.labelTertiary)
        }
    }
}

/**
 * A choice that needs a sentence of explanation (network mode, power mode, template, GPU tier).
 * Single selection is the caller's; the selected card has the accent outline and a check.
 */
@Composable
fun OptionCard(
    title: String,
    subtitle: String,
    selected: Boolean,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    icon: Int? = null,
    iconColor: Color? = null,
    badge: String = "",
    badgeTone: Tone = Tone.Idle,
    name: String = title,
    onClick: () -> Unit,
) {
    InsetCard(
        modifier.cardClick(name, enabled = enabled, state = if (selected) "selected" else "not selected", onClick = onClick).semantics { this.selected = selected },
        selected = selected,
    ) {
        Row(Modifier.fillMaxWidth().padding(16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            if (icon != null) {
                if (iconColor != null) IconTile(icon, iconColor, 44.dp) else Icon(UiIcons.painter(icon), null, Modifier.size(24.dp), tint = PicoTheme.colorScheme.labelSecondary)
            }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(title, style = PicoTheme.typography.titleSmall, color = if (enabled) PicoTheme.colorScheme.labelPrimary else PicoTheme.colorScheme.labelTertiary, maxLines = 2, overflow = TextOverflow.Ellipsis)
                if (subtitle.isNotEmpty()) Text(subtitle, style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary, maxLines = 3, overflow = TextOverflow.Ellipsis)
                if (badge.isNotEmpty()) {
                    Spacer(Modifier.height(2.dp))
                    Chip(badge, badgeTone)
                }
            }
            Box(Modifier.size(22.dp), contentAlignment = Alignment.Center) {
                if (selected) Icon(UiIcons.painter(R.drawable.ic_svb_check_circle), null, Modifier.size(22.dp), tint = MachineColors.accent)
                else Icon(UiIcons.painter(R.drawable.ic_svb_circle), null, Modifier.size(22.dp), tint = PicoTheme.colorScheme.labelTertiary)
            }
        }
    }
}

/** A small rounded label (template badge, offline mode, compatibility checks). */
@Composable
fun Chip(text: String, tone: Tone, modifier: Modifier = Modifier) {
    val color = toneColor(tone)
    Text(
        text,
        modifier = modifier.background(color.copy(alpha = 0.18f), RoundedCornerShape(50)).padding(horizontal = 10.dp, vertical = 3.dp),
        style = PicoTheme.typography.labelMedium,
        color = if (tone == Tone.Idle) PicoTheme.colorScheme.labelSecondary else PicoTheme.colorScheme.labelPrimary,
        maxLines = 1,
    )
}

/** A full-width note under the hero card: a failure reason, a blocker, a first-run hint. */
@Composable
fun NoticeBar(text: String, tone: Tone, modifier: Modifier = Modifier, trailing: (@Composable () -> Unit)? = null) {
    val color = toneColor(tone)
    Row(
        modifier.fillMaxWidth().background(color.copy(alpha = 0.14f), Dimens.cardShape).padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(UiIcons.painter(if (tone == Tone.Idle || tone == Tone.Busy) R.drawable.ic_svb_info else R.drawable.ic_svb_warning), null, Modifier.size(20.dp), tint = if (tone == Tone.Idle) PicoTheme.colorScheme.labelSecondary else color)
        Text(text, Modifier.weight(1f), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelPrimary)
        if (trailing != null) {
            Spacer(Modifier.width(4.dp))
            trailing()
        }
    }
}
