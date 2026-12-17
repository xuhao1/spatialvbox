package com.spatialvbox.app.ui.screens.config

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.R
import com.spatialvbox.app.control.ControlPanelModel
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.actions.PowerActions
import com.spatialvbox.app.ui.components.OptionCard
import com.spatialvbox.app.ui.components.RowDivider
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SwitchSetting
import com.spatialvbox.app.ui.components.ValueSetting
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.screens.Grid
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text

/**
 * Power and sleep. The core has two modes; "Keep Awake While Charging" is an automatic rule
 * on top of Smart Sleep, so it is a switch, not a third mode.
 */
@Composable
internal fun PowerPage(s: CoreSnapshot) {
    val power = s.power
    SettingGroup(str(R.string.power_now)) {
        Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(
                Labels.powerState(power.state, power.reason, power.plugged, power.mode, power.sshSessions, ControlPanelModel.duration(power.timerRemainingMs)).text(),
                style = PicoTheme.typography.bodyLarge, color = PicoTheme.colorScheme.labelPrimary,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(24.dp)) {
                Reading(R.drawable.ic_svb_tv, str(if (power.screenOn) R.string.power_display_on else R.string.power_display_off))
                Reading(if (power.plugged) R.drawable.ic_svb_charging else R.drawable.ic_svb_battery, str(if (power.plugged) R.string.power_charging else R.string.power_on_battery))
                Reading(R.drawable.ic_svb_bolt, "${power.batteryPct}%")
            }
        }
    }

    Text(str(R.string.power_mode), Modifier.padding(start = 4.dp), style = PicoTheme.typography.labelLarge, color = PicoTheme.colorScheme.labelSecondary)
    Grid(listOf("LaptopSleep", "StayAwake"), columns = 2) { mode, modifier ->
        val sleep = mode == "LaptopSleep"
        OptionCard(
            Labels.powerMode(mode).text(),
            if (sleep) str(R.string.power_smart_sleep_hint, ControlPanelModel.duration(power.graceMs)) else str(R.string.power_keep_awake_hint),
            power.mode == mode, modifier, icon = if (sleep) R.drawable.ic_svb_moon_sleep else R.drawable.ic_svb_bolt, name = "Power mode $mode",
        ) { if (power.mode != mode) PowerActions.mode(mode) }
    }

    SettingGroup {
        SwitchSetting(R.drawable.ic_svb_charging, str(R.string.power_awake_charging), str(R.string.power_awake_charging_hint), power.autoStayAwakeOnPower, "Keep Awake While Charging") { PowerActions.keepAwakeWhileCharging(it) }
        RowDivider()
        SwitchSetting(R.drawable.ic_svb_terminal, str(R.string.power_ssh_delay), str(R.string.power_ssh_delay_hint, ControlPanelModel.duration(power.sshLingerMs)), power.sshDeferral, "Delay Sleep During SSH") { PowerActions.delaySleepDuringSsh(it) }
        RowDivider()
        ValueSetting(R.drawable.ic_svb_battery, str(R.string.power_low_battery), "${power.lowBatteryPct}%", str(R.string.power_low_battery_hint, power.lowBatteryPct))
    }
}

@Composable
private fun Reading(icon: Int, text: String) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Icon(UiIcons.painter(icon), null, Modifier.size(18.dp), tint = PicoTheme.colorScheme.labelSecondary)
        Text(text, style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1)
    }
}
