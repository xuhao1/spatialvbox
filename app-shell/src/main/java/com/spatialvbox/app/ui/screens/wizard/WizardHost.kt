package com.spatialvbox.app.ui.screens.wizard

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.actions.WizardRunner
import com.spatialvbox.app.ui.components.InsetCard
import com.spatialvbox.app.ui.components.PrimaryButton
import com.spatialvbox.app.ui.components.QuietButton
import com.spatialvbox.app.ui.components.StepIndicator
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.Template
import com.spatialvbox.app.ui.model.WizardDraft
import com.spatialvbox.app.ui.model.WizardModel
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.nav.WizardStep
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text

/**
 * "New Virtual Machine": four steps on the whole window. The core has one Linux runtime, so a
 * template installs it or applies a configuration to it; an installed template says so. Nothing
 * is sent before "Install" on the last step, and cancelling just drops the draft.
 */
@Composable
fun WizardHost(step: WizardStep, snapshot: CoreSnapshot?) {
    val context = LocalContext.current
    var draft by remember { mutableStateOf(WizardModel.draftFrom(snapshot)) }
    val run by WizardRunner.run.collectAsState()
    val cards = WizardModel.cards(snapshot)
    val selectable = cards.firstOrNull { it.template == draft.template }?.selectable == true
    val steps = WizardModel.installSteps(snapshot, draft.template, run.started)
    val requested by UiNav.scroll.collectAsState()
    val scroll = rememberScrollState()
    LaunchedEffect(step) { scroll.scrollTo(0) }
    LaunchedEffect(requested, step) { if (requested >= 0) scroll.scrollTo(requested) }

    fun leave() {
        WizardRunner.reset()
        UiNav.go(Route.Machine(if (run.started) WizardModel.machineOf(draft.template) else UiNav.lastMachine))
    }

    Column(Modifier.fillMaxSize().padding(start = 40.dp, end = 40.dp, top = 28.dp, bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(18.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            Icon(UiIcons.painter(R.drawable.ic_svb_cube), null, Modifier.size(30.dp), tint = PicoTheme.colorScheme.labelPrimary)
            Text("SpatialVBox", style = PicoTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold, color = PicoTheme.colorScheme.labelPrimary)
            Box(Modifier.width(1.dp).height(40.dp).background(MachineColors.stroke))
            Column {
                Text(str(R.string.action_new_vm), style = PicoTheme.typography.titleLarge, fontWeight = FontWeight.Bold, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1)
                Text(str(stepHint(step)), style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        StepIndicator(
            listOf(str(R.string.wizard_step_template), str(R.string.wizard_step_hardware), str(R.string.wizard_step_network), str(R.string.wizard_step_review)),
            current = step.ordinal,
        ) { if (!run.started) UiNav.go(Route.Wizard(WizardStep.values()[it])) }

        Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(scroll), verticalArrangement = Arrangement.spacedBy(14.dp)) {
            when (step) {
                WizardStep.Template -> TemplateStep(cards, draft) { draft = it }
                WizardStep.Hardware -> HardwareStep(draft) { draft = it }
                WizardStep.Network -> NetworkStep(draft) { draft = it }
                WizardStep.Review -> ReviewStep(draft, snapshot, run, steps) { draft = it }
            }
        }

        SummaryBar(draft)

        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            // An installation in progress is not interrupted by leaving the wizard.
            QuietButton(str(if (WizardRunner.busy) R.string.wizard_continue_background else R.string.action_cancel), "Cancel wizard") { leave() }
            Spacer(Modifier.weight(1f))
            if (step.ordinal > 0 && !run.started) QuietButton(str(R.string.action_back), "Wizard back") { UiNav.go(Route.Wizard(WizardStep.values()[step.ordinal - 1])) }
            when {
                step != WizardStep.Review -> PrimaryButton(str(R.string.action_next), "Wizard next", enabled = selectable) { UiNav.go(Route.Wizard(WizardStep.values()[step.ordinal + 1])) }
                draft.template == Template.Restore -> PrimaryButton(str(R.string.action_done), "Wizard done") { leave() }
                !run.started -> PrimaryButton(str(if (draft.reinstall) R.string.action_reinstall else R.string.action_install), "Wizard install", enabled = selectable) { WizardRunner.start(context, draft) }
                run.error.isNotEmpty() -> PrimaryButton(str(R.string.action_retry), "Wizard retry") { WizardRunner.retry(context) }
                run.finished && WizardModel.finished(steps) -> PrimaryButton(str(R.string.action_done), "Wizard done") { leave() }
                else -> PrimaryButton(str(R.string.status_installing), "Wizard install", enabled = false) {}
            }
        }
    }
}

private fun stepHint(step: WizardStep): Int =
    when (step) {
        WizardStep.Template -> R.string.wizard_hint_template
        WizardStep.Hardware -> R.string.wizard_hint_hardware
        WizardStep.Network -> R.string.wizard_hint_network
        WizardStep.Review -> R.string.wizard_hint_review
    }

/** The draft's real choices in one line, always visible above the buttons. */
@Composable
private fun SummaryBar(draft: WizardDraft) {
    val parts =
        when (draft.template) {
            Template.Alpine -> listOf("${draft.vmCpus} vCPU", "${draft.vmMemoryMb} MB RAM", "QEMU", Labels.netMode(draft.netMode).text())
            Template.Restore -> listOf(str(R.string.tpl_restore), str(R.string.tpl_verify_only))
            else -> listOf(draft.resolution, Labels.gpuTierShort(draft.gpuTier).text(), str(R.string.wizard_summary_memory, Labels.megabytes(WizardModel.snapSoft(draft.softMb).toLong())), Labels.netMode(draft.netMode).text())
        }
    InsetCard(Modifier.fillMaxWidth()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterHorizontally)) {
            Icon(UiIcons.painter(R.drawable.ic_svb_cpu), null, Modifier.size(20.dp), tint = PicoTheme.colorScheme.labelSecondary)
            Text(parts.joinToString("  ·  "), style = PicoTheme.typography.bodyLarge, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}
