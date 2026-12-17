package com.spatialvbox.app.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Button
import com.pico.spatial.ui.design.ButtonDefaults
import com.pico.spatial.ui.design.Divider
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.SegmentControl
import com.pico.spatial.ui.design.SegmentItem
import com.pico.spatial.ui.design.Switch
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.ui.theme.UiIcons

/** A titled group of setting rows on one inset card. */
@Composable
fun SettingGroup(title: String = "", modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (title.isNotEmpty()) Text(title, Modifier.padding(start = 4.dp), style = PicoTheme.typography.labelLarge, color = PicoTheme.colorScheme.labelSecondary)
        InsetCard(Modifier.fillMaxWidth()) { Column(Modifier.padding(vertical = 6.dp), content = content) }
    }
}

/** Icon, title and one line of explanation on the left; the control on the right. */
@Composable
fun SettingRow(icon: Int?, title: String, hint: String = "", modifier: Modifier = Modifier, below: (@Composable ColumnScope.() -> Unit)? = null, trailing: (@Composable () -> Unit)? = null) {
    Column(modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(Modifier.fillMaxWidth().heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            if (icon != null) Icon(UiIcons.painter(icon), null, Modifier.size(22.dp), tint = PicoTheme.colorScheme.labelSecondary) else Box(Modifier.width(0.dp))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, style = PicoTheme.typography.bodyLarge, color = PicoTheme.colorScheme.labelPrimary)
                if (hint.isNotEmpty()) Text(hint, style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
            }
            if (trailing != null) trailing()
        }
        if (below != null) below()
    }
}

@Composable
fun RowDivider() {
    Divider(Modifier.padding(horizontal = 16.dp))
}

/** A switch row. `name` is the control's stable accessibility name. */
@Composable
fun SwitchSetting(icon: Int?, title: String, hint: String, checked: Boolean, name: String, enabled: Boolean = true, below: (@Composable ColumnScope.() -> Unit)? = null, onChange: (Boolean) -> Unit) {
    SettingRow(icon, title, hint, below = below) {
        Switch(
            checked = checked,
            onCheckedChange = onChange,
            enabled = enabled,
            modifier = Modifier.semantics { contentDescription = name; stateDescription = if (checked) "on" else "off" },
        )
    }
}

/** A short enumerated choice on the right of its row. Options are (value, label). */
@Composable
fun SegmentSetting(icon: Int?, title: String, hint: String, options: List<Pair<String, String>>, selected: String, name: String, onSelect: (String) -> Unit) {
    SettingRow(icon, title, hint) {
        // A SegmentControl takes all the width it is offered: it gets what its labels need
        // (Latin about 9 dp a letter, CJK about 16 dp), so the row's title keeps its place.
        val width = options.sumOf { (_, label) -> (label.sumOf { if (it.code > 0x2E7F) 16 else 9 as Int } + 36).coerceAtLeast(76) }.coerceAtMost(440)
        Box(Modifier.width(width.dp).semantics { contentDescription = name; stateDescription = selected }) {
            SegmentControl {
                options.forEach { (value, label) ->
                    SegmentItem(selected = selected.equals(value, ignoreCase = true), onClick = { onSelect(value) }, title = { Text(label, maxLines = 1) })
                }
            }
        }
    }
}

/** A read-only fact. */
@Composable
fun ValueSetting(icon: Int?, title: String, value: String, hint: String = "", valueColor: Color = PicoTheme.colorScheme.labelSecondary) {
    SettingRow(icon, title, hint) {
        Text(value, Modifier.widthIn(max = 420.dp), style = PicoTheme.typography.bodyMedium, color = valueColor, maxLines = 2, overflow = TextOverflow.Ellipsis, textAlign = androidx.compose.ui.text.style.TextAlign.End)
    }
}


/** A row whose control is one button. */
@Composable
fun ActionSetting(icon: Int?, title: String, hint: String, action: String, name: String, enabled: Boolean = true, onClick: () -> Unit) {
    SettingRow(icon, title, hint) { QuietButton(action, name, enabled = enabled, onClick = onClick) }
}

/** A secondary button: transparent fill, the label in the primary text colour. */
@Composable
fun QuietButton(label: String, name: String, modifier: Modifier = Modifier, enabled: Boolean = true, icon: Int? = null, state: String = "", onClick: () -> Unit) {
    Button(
        onClick = onClick,
        enabled = enabled,
        size = ButtonDefaults.Small,
        colors = ButtonDefaults.buttonColors(containerColor = PicoTheme.colorScheme.fillSecondary, contentColor = PicoTheme.colorScheme.labelPrimary),
        leadingIcon = icon?.let { id -> { Icon(UiIcons.painter(id), null, Modifier.size(16.dp)) } },
        modifier = modifier.semantics { contentDescription = name; role = Role.Button; if (state.isNotEmpty()) stateDescription = state },
    ) {
        Text(label, maxLines = 1)
    }
}

/** The one primary button of a page or dialog, in the accent colour. */
@Composable
fun PrimaryButton(label: String, name: String, modifier: Modifier = Modifier, enabled: Boolean = true, icon: Int? = null, state: String = "", onClick: () -> Unit) {
    Button(
        onClick = onClick,
        enabled = enabled,
        size = ButtonDefaults.Regular,
        colors = ButtonDefaults.buttonColors(containerColor = com.spatialvbox.app.ui.theme.MachineColors.accent, contentColor = Color.White),
        leadingIcon = icon?.let { id -> { Icon(UiIcons.painter(id), null, Modifier.size(18.dp)) } },
        modifier = modifier.semantics { contentDescription = name; role = Role.Button; if (state.isNotEmpty()) stateDescription = state },
    ) {
        Text(label, maxLines = 1)
    }
}
