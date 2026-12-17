package com.spatialvbox.app.ui.screens.config

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.CircularProgressIndicator
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Slider
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.components.NoticeBar
import com.spatialvbox.app.ui.components.PrimaryButton
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SettingRow
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.model.UiEnv
import com.spatialvbox.app.ui.nav.ConfigCategory
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.screens.Page
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text

/**
 * A machine's settings. Every control shows the snapshot's value and sends one operation when
 * changed; there is no Save button and no local copy of a setting. Power, network, SSH and
 * sharing belong to the one Linux runtime, so the other two machines link to Ubuntu's page.
 */
@Composable
fun ConfigCenter(id: MachineId, category: ConfigCategory, snapshot: CoreSnapshot?, env: UiEnv) {
    Page(Labels.category(category).text(), scrollKey = id to category) {
        if (snapshot == null) {
            CircularProgressIndicator()
            return@Page
        }
        val shared =
            when (id) {
                MachineId.Ubuntu -> false
                MachineId.GameMode -> category in setOf(ConfigCategory.Network, ConfigCategory.Power, ConfigCategory.Remote, ConfigCategory.Sharing)
                MachineId.AlpineVm -> category in setOf(ConfigCategory.Network, ConfigCategory.Power)
            }
        if (shared) {
            SharedPage(category)
            return@Page
        }
        when (category) {
            ConfigCategory.General -> GeneralPage(id, snapshot)
            ConfigCategory.Display -> if (id == MachineId.AlpineVm) VmDisplayPage(snapshot) else DisplayPage(id, snapshot, env)
            ConfigCategory.Network -> NetworkPage(snapshot)
            ConfigCategory.Power -> PowerPage(snapshot)
            ConfigCategory.Remote -> RemotePage(id, snapshot)
            ConfigCategory.InputGame -> InputGamePage(snapshot, env)
            ConfigCategory.Sharing -> SharingPage(id, snapshot)
        }
    }
}

/** A category that belongs to the whole Linux runtime, reached from another machine. */
@Composable
private fun SharedPage(category: ConfigCategory) {
    NoticeBar(str(R.string.shared_hint), Tone.Idle)
    PrimaryButton(str(R.string.shared_go), "Go to shared settings") { UiNav.go(Route.Config(MachineId.Ubuntu, category)) }
}

/**
 * A slider that follows the snapshot until the user drags it, and sends its value once, on
 * release. `format` renders the value shown beside the title.
 */
@Composable
fun SliderSetting(icon: Int?, title: String, hint: String, value: Float, range: ClosedFloatingPointRange<Float>, name: String, format: (Float) -> String, snap: (Float) -> Float = { it }, onCommit: (Float) -> Unit) {
    var dragging by remember { mutableStateOf(false) }
    var local by remember { mutableFloatStateOf(value) }
    val shown = if (dragging) local else value
    SettingRow(icon, title, hint, below = {
        Slider(
            value = shown.coerceIn(range.start, range.endInclusive),
            onValueChange = { dragging = true; local = snap(it) },
            onValueChangeFinished = { if (dragging) onCommit(local); dragging = false },
            valueRange = range,
            modifier = Modifier.padding(horizontal = 4.dp).semantics { contentDescription = name; stateDescription = format(shown) },
        )
    }) {
        Text(format(shown), style = PicoTheme.typography.titleSmall, color = PicoTheme.colorScheme.labelPrimary)
    }
}

/** A titled group whose rows only appear after "Show" is tapped (advanced settings). */
@Composable
fun CollapsedGroup(title: String, name: String, content: @Composable () -> Unit) {
    var open by remember { mutableStateOf(false) }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        SettingGroup {
            SettingRow(R.drawable.ic_svb_sliders, title, "") {
                com.spatialvbox.app.ui.components.QuietButton(str(if (open) R.string.action_hide else R.string.action_show), name, state = if (open) "expanded" else "collapsed") { open = !open }
            }
        }
        if (open) content()
    }
}
