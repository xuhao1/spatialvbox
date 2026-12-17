package com.spatialvbox.app.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.R
import com.spatialvbox.app.control.ControlPanelModel
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.theme.text
import com.spatialvbox.app.ui.actions.MigrationFlow
import com.spatialvbox.app.ui.actions.VmActions
import com.spatialvbox.app.ui.components.ActionSetting
import com.spatialvbox.app.ui.components.NoticeBar
import com.spatialvbox.app.ui.components.QuietButton
import com.spatialvbox.app.ui.components.RowDivider
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SettingRow
import com.spatialvbox.app.ui.components.StepList
import com.spatialvbox.app.ui.components.ValueSetting
import com.spatialvbox.app.ui.model.InstallStep
import com.spatialvbox.app.ui.model.StepStatus
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.model.UiText
import com.spatialvbox.app.ui.nav.DevPage
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.theme.str

/** App-level settings: language, system readiness for a full VM backend, backup, about. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun AppSettingsScreen(snapshot: CoreSnapshot?) {
    Page(str(R.string.nav_settings)) {
        SettingGroup(str(R.string.settings_general)) {
            ValueSetting(R.drawable.ic_svb_globe, str(R.string.language), str(R.string.language_follows_system), str(R.string.language_hint))
        }

        val avf = snapshot?.stage3?.avf
        SettingGroup(str(R.string.system_title)) {
            if (avf != null && avf.change.isNotEmpty()) NoticeBar(str(R.string.system_changed, avf.change), Tone.Attention, Modifier.padding(12.dp))
            SettingRow(
                R.drawable.ic_svb_hmd, str(R.string.system_vm_backend),
                Labels.avfVerdict(avf?.level.orEmpty()).text(),
            ) {
                QuietButton(str(R.string.system_check_again), "Check Android Virtualization Framework again") { VmActions.probeAvf() }
            }
            RowDivider()
            ValueSetting(null, str(R.string.system_backend_now), snapshot?.runtime?.backend.orEmpty().ifEmpty { "—" }, str(if (avf?.backendUnlocked == true) R.string.system_avf_unlocked else R.string.system_avf_locked))
        }

        val migration by MigrationFlow.state.collectAsState()
        SettingGroup(str(R.string.backup_title)) {
            SettingRow(null, str(R.string.backup_export), str(R.string.backup_hint), below = {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    QuietButton(str(R.string.backup_for_vm), "Export migration bundle for a Linux virtual machine", enabled = !migration.busy, icon = R.drawable.ic_svb_export) { MigrationFlow.run("linux-vm") }
                    QuietButton(str(R.string.backup_for_proot), "Export migration bundle for a fresh proot guest", enabled = !migration.busy, icon = R.drawable.ic_svb_export) { MigrationFlow.run("proot") }
                }
            })
            if (migration.phase != MigrationFlow.Phase.Idle) {
                RowDivider()
                StepList(backupSteps(migration))
                val lines = migration.lines()
                if (lines.isNotEmpty()) {
                    Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        lines.forEach { Text(it, style = PicoTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace), color = PicoTheme.colorScheme.labelSecondary) }
                    }
                }
            }
        }

        SettingGroup(str(R.string.about_title)) {
            ValueSetting(R.drawable.ic_svb_info, str(R.string.about_version), snapshot?.version.orEmpty().ifEmpty { "—" })
            RowDivider()
            ValueSetting(R.drawable.ic_svb_clock, str(R.string.about_uptime), snapshot?.let { ControlPanelModel.duration(it.uptimeMs) } ?: "—")
            RowDivider()
            SettingRow(R.drawable.ic_svb_eye_slash, str(R.string.action_run_in_background), str(R.string.about_background))
            RowDivider()
            ActionSetting(R.drawable.ic_svb_bug, str(R.string.cat_developer), str(R.string.about_developer_hint), str(R.string.action_open), "Open Developer Diagnostics") { UiNav.go(Route.Developer(DevPage.Runtime)) }
        }
    }
}

private fun backupSteps(state: MigrationFlow.State): List<InstallStep> {
    fun status(active: MigrationFlow.Phase, done: Boolean): StepStatus =
        when {
            state.phase == active -> StepStatus.Active
            done -> StepStatus.Done
            state.phase == MigrationFlow.Phase.Failed -> StepStatus.Failed
            else -> StepStatus.Pending
        }
    return listOf(
        InstallStep(UiText.of(R.string.backup_step_export), status(MigrationFlow.Phase.Exporting, state.export != null)),
        InstallStep(UiText.of(R.string.backup_step_verify), status(MigrationFlow.Phase.Verifying, state.inspect != null)),
        InstallStep(UiText.of(R.string.backup_step_plan), status(MigrationFlow.Phase.Planning, state.plan != null)),
    )
}
