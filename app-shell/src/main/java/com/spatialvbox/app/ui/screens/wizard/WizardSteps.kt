package com.spatialvbox.app.ui.screens.wizard

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextArea
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.actions.MigrationFlow
import com.spatialvbox.app.ui.actions.WizardRunner
import com.spatialvbox.app.ui.components.NoticeBar
import com.spatialvbox.app.ui.components.OptionCard
import com.spatialvbox.app.ui.components.PrepareChecklist
import com.spatialvbox.app.ui.components.QuietButton
import com.spatialvbox.app.ui.components.RowDivider
import com.spatialvbox.app.ui.components.SegmentSetting
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.SettingRow
import com.spatialvbox.app.ui.components.StepList
import com.spatialvbox.app.ui.components.SwitchSetting
import com.spatialvbox.app.ui.components.ValueSetting
import com.spatialvbox.app.ui.model.InstallStep
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.PrepareModel
import com.spatialvbox.app.ui.model.Presentation
import com.spatialvbox.app.ui.model.Template
import com.spatialvbox.app.ui.model.TemplateCard
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.model.WizardDraft
import com.spatialvbox.app.ui.model.WizardModel
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.nav.WizardStep
import com.spatialvbox.app.ui.screens.Grid
import com.spatialvbox.app.ui.screens.config.NetworkModeCards
import com.spatialvbox.app.ui.screens.config.SliderSetting
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text

@Composable
internal fun TemplateStep(cards: List<TemplateCard>, draft: WizardDraft, onChange: (WizardDraft) -> Unit) {
    Grid(cards, columns = 2, gap = 14) { card, modifier ->
        val status = card.badge.text()
        OptionCard(
            card.title.text(), card.subtitle.text(), draft.template == card.template, modifier, enabled = card.selectable,
            icon = templateIcon(card.template), iconColor = templateColor(card.template),
            badge = if (card.recommended) "${str(R.string.tpl_recommended)} · $status" else status, badgeTone = card.badgeTone,
            name = "Template ${card.template.name}",
        ) { onChange(draft.copy(template = card.template)) }
    }
    // Importing an ISO or disk image, and Windows on ARM, are not offered: the core cannot do it yet.
    NoticeBar(str(R.string.tpl_custom_unavailable), Tone.Idle)
}

private fun templateIcon(template: Template): Int =
    when (template) {
        Template.Ubuntu -> UiIcons.machine(MachineId.Ubuntu)
        Template.Gaming -> UiIcons.machine(MachineId.GameMode)
        Template.Alpine -> UiIcons.machine(MachineId.AlpineVm)
        Template.Restore -> R.drawable.ic_svb_export
    }

private fun templateColor(template: Template) =
    when (template) {
        Template.Ubuntu -> MachineColors.ubuntu
        Template.Gaming -> MachineColors.gaming
        Template.Alpine -> MachineColors.alpine
        Template.Restore -> MachineColors.neutral
    }

@Composable
internal fun HardwareStep(draft: WizardDraft, onChange: (WizardDraft) -> Unit) {
    when (draft.template) {
        Template.Restore -> NoticeBar(str(R.string.wizard_restore_no_hardware), Tone.Idle)
        Template.Alpine ->
            SettingGroup(str(R.string.general_hardware)) {
                SliderSetting(R.drawable.ic_svb_memory, str(R.string.res_memory), str(R.string.tpl_alpine_hint), draft.vmMemoryMb.toFloat(), 512f..4096f, "Wizard VM memory", { "${(it / 256f).toInt() * 256} MB" }, { (it / 256f).toInt() * 256f }) {
                    onChange(draft.copy(vmMemoryMb = it.toInt()))
                }
                RowDivider()
                SliderSetting(R.drawable.ic_svb_cpu, str(R.string.res_cpu), "", draft.vmCpus.toFloat(), 1f..4f, "Wizard VM CPUs", { "${Math.round(it)}" }, { Math.round(it).toFloat() }) { onChange(draft.copy(vmCpus = Math.round(it))) }
            }
        else -> {
            SettingGroup {
                val (width, height) = Labels.pixels(draft.resolution)
                SegmentSetting(R.drawable.ic_svb_tv, str(R.string.display_resolution), str(R.string.display_resolution_hint, width, height), Labels.RESOLUTIONS.map { it to it }, draft.resolution, "Wizard resolution") {
                    onChange(draft.copy(resolution = it))
                }
            }
            Grid(Presentation.values().toList(), columns = 3, gap = 10) { mode, modifier ->
                val (title, hint, icon) =
                    when (mode) {
                        Presentation.Window -> Triple(R.string.present_window, R.string.present_window_hint, R.drawable.ic_svb_rectangle)
                        Presentation.MultiWindow -> Triple(R.string.present_multi, R.string.present_multi_hint, R.drawable.ic_svb_windows)
                        Presentation.Curved -> Triple(R.string.curved_screen, R.string.present_curved_hint, R.drawable.ic_svb_fullscreen)
                    }
                OptionCard(str(title), str(hint), draft.presentation == mode, modifier, icon = icon, name = "Wizard presentation ${mode.name}") { onChange(draft.copy(presentation = mode)) }
            }
            Grid(listOf("L1", "L4"), columns = 2, gap = 10) { tier, modifier ->
                OptionCard(
                    Labels.gpuTier(tier).text(), str(if (tier == "L1") R.string.gpu_turnip_hint else R.string.gpu_software_hint), draft.gpuTier == tier, modifier,
                    icon = R.drawable.ic_svb_cpu, name = "Wizard graphics $tier",
                ) { onChange(draft.copy(gpuTier = tier)) }
            }
            SettingGroup {
                SliderSetting(
                    R.drawable.ic_svb_memory, str(R.string.memory_soft), str(R.string.memory_hint, Labels.megabytes(WizardModel.hardMb(draft.softMb).toLong())),
                    draft.softMb.toFloat(), WizardModel.MIN_SOFT_MB.toFloat()..WizardModel.MAX_SOFT_MB.toFloat(), "Wizard memory",
                    { Labels.megabytes(WizardModel.snapSoft(it.toInt()).toLong()) }, { WizardModel.snapSoft(it.toInt()).toFloat() },
                ) { onChange(draft.copy(softMb = it.toInt())) }
                RowDivider()
                SwitchSetting(R.drawable.ic_svb_volume, str(R.string.display_audio), str(R.string.display_audio_hint), draft.audio, "Wizard sound") { onChange(draft.copy(audio = it)) }
                RowDivider()
                SwitchSetting(R.drawable.ic_svb_sound_wave, str(R.string.game_low_latency), str(R.string.game_low_latency_hint), draft.lowLatencyAudio, "Wizard low-latency audio") { onChange(draft.copy(lowLatencyAudio = it)) }
            }
        }
    }
}

@Composable
internal fun NetworkStep(draft: WizardDraft, onChange: (WizardDraft) -> Unit) {
    if (draft.template == Template.Restore) {
        NoticeBar(str(R.string.wizard_restore_no_hardware), Tone.Idle)
        return
    }
    NetworkModeCards(draft.netMode) { onChange(draft.copy(netMode = it)) }
    SettingGroup {
        SwitchSetting(R.drawable.ic_svb_globe, str(R.string.net_dns_sync), str(R.string.net_dns_sync_hint), draft.dnsSync, "Wizard DNS sync") { onChange(draft.copy(dnsSync = it)) }
        RowDivider()
        SwitchSetting(R.drawable.ic_svb_shield, str(R.string.net_proxy), str(R.string.net_proxy_hint), draft.proxy, "Wizard proxy") { onChange(draft.copy(proxy = it)) }
        RowDivider()
        SwitchSetting(R.drawable.ic_svb_usb, str(R.string.net_usb_bridge), str(R.string.net_usb_wizard_hint), draft.usbBridge, "Wizard USB bridge") { onChange(draft.copy(usbBridge = it)) }
    }
    SettingGroup(str(R.string.ssh_add_key)) {
        Column(Modifier.padding(16.dp)) {
            TextArea(
                value = draft.sshKey, onValueChange = { onChange(draft.copy(sshKey = it)) }, minLines = 2, maxLines = 3,
                modifier = Modifier.fillMaxWidth().semantics { contentDescription = "Wizard public key" },
                placeholder = { Text(str(R.string.ssh_key_placeholder)) },
            )
        }
    }
}

@Composable
internal fun ReviewStep(draft: WizardDraft, snapshot: CoreSnapshot?, run: WizardRunner.Run, steps: List<InstallStep>, onChange: (WizardDraft) -> Unit) {
    if (draft.template == Template.Restore) {
        RestoreReview()
        return
    }
    val template = WizardModel.cards(snapshot).first { it.template == draft.template }
    if (!run.started) {
        SettingGroup {
            ReviewRow(str(R.string.wizard_step_template), template.title.text() + " · " + template.badge.text(), WizardStep.Template)
            RowDivider()
            ReviewRow(
                str(R.string.wizard_step_hardware),
                if (draft.template == Template.Alpine) "${draft.vmCpus} vCPU · ${draft.vmMemoryMb} MB"
                else listOf(draft.resolution, str(presentationLabel(draft.presentation)), Labels.gpuTierShort(draft.gpuTier).text(), Labels.megabytes(WizardModel.snapSoft(draft.softMb).toLong())).joinToString(" · "),
                WizardStep.Hardware,
            )
            RowDivider()
            ReviewRow(
                str(R.string.wizard_step_network),
                listOf(Labels.netMode(draft.netMode).text(), if (draft.sshKey.isBlank()) str(R.string.wizard_no_key) else str(R.string.wizard_with_key)).joinToString(" · "),
                WizardStep.Network,
            )
        }
        if (draft.template == Template.Ubuntu && snapshot != null && snapshot.runtime.guestState != "NotInstalled") {
            SettingGroup {
                SwitchSetting(R.drawable.ic_svb_refresh, str(R.string.action_reinstall), str(R.string.general_reinstall_hint), draft.reinstall, "Wizard reinstall") { onChange(draft.copy(reinstall = it)) }
            }
        }
        NoticeBar(str(R.string.wizard_single_runtime), Tone.Idle)
    } else {
        SettingGroup(str(R.string.wizard_progress)) { StepList(steps) }
        if (run.error.isNotEmpty()) NoticeBar(run.error, Tone.Error)
    }
    snapshot?.let { PrepareChecklist(PrepareModel.items(WizardModel.machineOf(draft.template), it)) }
}

private fun presentationLabel(mode: Presentation): Int =
    when (mode) {
        Presentation.Window -> R.string.present_window
        Presentation.MultiWindow -> R.string.present_multi
        Presentation.Curved -> R.string.curved_screen
    }

@Composable
private fun ReviewRow(title: String, value: String, step: WizardStep) {
    SettingRow(null, title, value) { QuietButton(str(R.string.action_edit), "Edit ${step.name}") { UiNav.go(Route.Wizard(step)) } }
}

/**
 * Restoring from a backup stops at verification: the backup is inspected (file count, SHA-256
 * checks), nothing is overwritten. The restore operation itself is not offered until its effect
 * on an existing environment has been confirmed.
 */
@Composable
private fun RestoreReview() {
    val state by MigrationFlow.state.collectAsState()
    SettingGroup(str(R.string.tpl_restore)) {
        ValueSetting(R.drawable.ic_svb_folder, str(R.string.restore_last_backup), state.bundle.ifEmpty { str(R.string.restore_none) }, str(R.string.restore_hint))
        RowDivider()
        SettingRow(R.drawable.ic_svb_shield, str(R.string.restore_verify), str(R.string.restore_verify_hint)) {
            QuietButton(str(R.string.restore_verify), "Verify backup", enabled = state.bundle.isNotEmpty() && !state.busy) { MigrationFlow.verify(state.bundle) }
        }
        val lines = state.lines()
        if (lines.isNotEmpty()) {
            Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                lines.forEach { Text(it, style = PicoTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace), color = PicoTheme.colorScheme.labelSecondary) }
            }
        }
    }
    NoticeBar(str(R.string.restore_limited), Tone.Idle)
}
