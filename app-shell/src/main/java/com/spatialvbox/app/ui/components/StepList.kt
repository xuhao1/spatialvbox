package com.spatialvbox.app.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.CircularProgressDefaults
import com.pico.spatial.ui.design.CircularProgressIndicator
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.foundation.hover.spatialHoverEffect
import com.spatialvbox.app.R
import com.spatialvbox.app.ui.model.InstallStep
import com.spatialvbox.app.ui.model.StepStatus
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.text

/**
 * The wizard's four numbered steps with connecting lines. Finished steps show a check and can
 * be tapped to go back; the SDK has no stepper component, so this row is drawn here.
 */
@Composable
fun StepIndicator(labels: List<String>, current: Int, modifier: Modifier = Modifier, onSelect: (Int) -> Unit) {
    Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.Top) {
        labels.forEachIndexed { index, label ->
            val done = index < current
            val active = index == current
            Column(
                Modifier.weight(1f)
                    .clip(CircleShape)
                    .then(if (done) Modifier.spatialHoverEffect().clickable { onSelect(index) } else Modifier)
                    .semantics(mergeDescendants = true) {
                        contentDescription = "Step ${index + 1}"
                        stateDescription = if (active) "current" else if (done) "done" else "upcoming"
                        if (done) role = Role.Button
                    },
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.weight(1f).height(2.dp).background(if (index == 0) Color.Transparent else if (index <= current) MachineColors.accent else MachineColors.stroke))
                    Box(
                        Modifier.size(34.dp)
                            .background(if (active || done) MachineColors.accent else Color.Transparent, CircleShape)
                            .then(if (active || done) Modifier else Modifier.border(1.5.dp, PicoTheme.colorScheme.labelTertiary, CircleShape)),
                        contentAlignment = Alignment.Center,
                    ) {
                        if (done) Icon(UiIcons.painter(R.drawable.ic_svb_check), null, Modifier.size(18.dp), tint = Color.White)
                        else Text("${index + 1}", style = PicoTheme.typography.titleSmall, color = if (active) Color.White else PicoTheme.colorScheme.labelSecondary)
                    }
                    Box(Modifier.weight(1f).height(2.dp).background(if (index == labels.lastIndex) Color.Transparent else if (index < current) MachineColors.accent else MachineColors.stroke))
                }
                Text(
                    label, style = if (active) PicoTheme.typography.titleSmall else PicoTheme.typography.bodyMedium,
                    color = if (active) PicoTheme.colorScheme.labelPrimary else PicoTheme.colorScheme.labelSecondary, maxLines = 1, textAlign = TextAlign.Center,
                )
            }
        }
    }
}

/** Installation checklist: each step is waiting, in progress, done, failed, or to do by hand. */
@Composable
fun StepList(steps: List<InstallStep>, modifier: Modifier = Modifier) {
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        steps.forEach { step ->
            Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                Box(Modifier.size(24.dp), contentAlignment = Alignment.Center) {
                    when (step.status) {
                        // The core reports no percentage: progress is indeterminate, never a made-up number.
                        StepStatus.Active -> CircularProgressIndicator(progressSize = CircularProgressDefaults.Small)
                        StepStatus.Done -> Icon(UiIcons.painter(R.drawable.ic_svb_check_circle), null, Modifier.size(22.dp), tint = PicoTheme.colorScheme.passable)
                        StepStatus.Failed -> Icon(UiIcons.painter(R.drawable.ic_svb_warning), null, Modifier.size(22.dp), tint = PicoTheme.colorScheme.error)
                        StepStatus.Manual -> Icon(UiIcons.painter(R.drawable.ic_svb_tools), null, Modifier.size(20.dp), tint = PicoTheme.colorScheme.alert)
                        StepStatus.Pending -> Icon(UiIcons.painter(R.drawable.ic_svb_circle), null, Modifier.size(20.dp), tint = PicoTheme.colorScheme.labelTertiary)
                    }
                }
                Column(Modifier.weight(1f)) {
                    Text(step.label.text(), style = PicoTheme.typography.bodyLarge, color = if (step.status == StepStatus.Pending) PicoTheme.colorScheme.labelSecondary else PicoTheme.colorScheme.labelPrimary)
                    step.detail?.let { Text(it.text(), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary) }
                }
            }
        }
    }
}
