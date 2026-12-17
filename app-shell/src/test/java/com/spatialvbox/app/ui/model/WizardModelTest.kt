package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WizardModelTest {
    private fun ops(draft: WizardDraft, guestState: String = "NotInstalled") = WizardModel.plan(draft, guestState)

    @Test
    fun ubuntuPlanFollowsTheSpecOrder() {
        val plan = ops(WizardDraft(sshKey = " ssh-ed25519 AAAA dev "))
        assertEquals(listOf("net_set", "ram_set", "gpu_set", "desktop_set", "ssh_key_add", "guest_start", WizardModel.WAIT_RUNNING, "desktop_set", WizardModel.OPEN_DESKTOP), plan.map { it.op })
        assertEquals(mapOf("key" to "ssh-ed25519 AAAA dev"), plan[4].args)
        assertEquals(mapOf("enabled" to true), plan[7].args)
    }

    @Test
    fun networkChoicesGoIntoOneOperation() {
        val net = ops(WizardDraft(netMode = "Nat", dnsSync = false, usbBridge = true, proxy = true, proxyHttp = " http://127.0.0.1:7890 ")).first()
        assertEquals("net_set", net.op)
        assertEquals("Nat", net.args["mode"])
        assertEquals(false, net.args["dns_sync"])
        assertEquals(true, net.args["usb_bridge"])
        assertEquals(mapOf("enabled" to true, "http" to "http://127.0.0.1:7890", "socks" to ""), net.args["proxy"])
    }

    @Test
    fun theHardLimitIsAlwaysAboveTheSoftLimit() {
        for (soft in listOf(0, 3072, 3100, 3200, 4096, 5120, 99999)) {
            val snapped = WizardModel.snapSoft(soft)
            assertTrue(snapped in WizardModel.MIN_SOFT_MB..WizardModel.MAX_SOFT_MB)
            assertEquals(0, (snapped - WizardModel.MIN_SOFT_MB) % WizardModel.SOFT_STEP_MB)
            assertTrue(WizardModel.hardMb(soft) > snapped)
            val ram = ops(WizardDraft(softMb = soft)).first { it.op == "ram_set" }
            assertEquals(snapped, ram.args["soft_mb"])
            assertEquals(snapped + WizardModel.HARD_GAP_MB, ram.args["hard_mb"])
        }
        // The defaults are the core's: 3072 / 5120 MB.
        assertEquals(5120, WizardModel.hardMb(WizardModel.DEFAULT_SOFT_MB))
    }

    @Test
    fun presentationChoosesTheDisplayServerAndTheWayItOpens() {
        fun desktop(mode: Presentation) = ops(WizardDraft(presentation = mode, resolution = "2K", audio = false, lowLatencyAudio = true))
        assertEquals("X11", desktop(Presentation.Window).first { it.op == "desktop_set" }.args["server"])
        assertEquals("Wayland", desktop(Presentation.MultiWindow).first { it.op == "desktop_set" }.args["server"])
        assertEquals(WizardModel.OPEN_DESKTOP, desktop(Presentation.MultiWindow).last().op)
        assertEquals(WizardModel.ENTER_STAGE, desktop(Presentation.Curved).last().op)
        val args = desktop(Presentation.Window).first { it.op == "desktop_set" }.args
        assertEquals("2K", args["resolution"])
        assertEquals(false, args["audio"])
        assertEquals(true, args["audio_low_latency"])
    }

    @Test
    fun noKeyNoKeyOperationAndARunningGuestIsNotStartedAgain() {
        val plan = ops(WizardDraft(), guestState = "Running")
        assertFalse(plan.any { it.op == "ssh_key_add" })
        assertFalse(plan.any { it.op == "guest_start" || it.op == "guest_reinstall" })
        assertTrue(plan.any { it.op == WizardModel.WAIT_RUNNING })
    }

    @Test
    fun reinstallReplacesStart() {
        val plan = ops(WizardDraft(reinstall = true), guestState = "Running")
        assertTrue(plan.any { it.op == "guest_reinstall" })
        assertFalse(plan.any { it.op == "guest_start" })
        // Only the Ubuntu template can reinstall the system.
        assertFalse(ops(WizardDraft(template = Template.Gaming, reinstall = true), "Running").any { it.op == "guest_reinstall" })
    }

    @Test
    fun gamingPlanEndsInGameMode() {
        val plan = ops(WizardDraft(template = Template.Gaming), guestState = "Stopped")
        assertEquals(WizardModel.LAUNCH_GAME, plan.last().op)
        assertTrue(plan.indexOfFirst { it.op == "guest_start" } < plan.indexOfFirst { it.op == WizardModel.WAIT_RUNNING })
        assertFalse(plan.any { it.op == WizardModel.OPEN_DESKTOP })
    }

    @Test
    fun alpinePlanConfiguresThenStartsTheVmAndLeavesTheDesktopAlone() {
        val plan = ops(WizardDraft(template = Template.Alpine, vmMemoryMb = 2048, vmCpus = 4), guestState = "Running")
        assertEquals(listOf("net_set", WizardModel.WAIT_RUNNING, "vm_set", "vm_set"), plan.map { it.op })
        assertEquals(mapOf("memory_mb" to 2048, "cpus" to 4), plan[2].args)
        assertEquals(mapOf("enabled" to true), plan[3].args)
    }

    @Test
    fun restoreSendsNothing() {
        assertTrue(ops(WizardDraft(template = Template.Restore)).isEmpty())
    }

    @Test
    fun theDraftStartsFromTheCurrentConfiguration() {
        val draft = WizardModel.draftFrom(Fixtures.snapshot("wayland-windows"))
        assertEquals("1080p", draft.resolution)
        assertEquals(Presentation.MultiWindow, draft.presentation)
        assertEquals("L1", draft.gpuTier)
        assertEquals(3072, draft.softMb)
        assertEquals("Mirrored", draft.netMode)
        assertEquals(WizardDraft(), WizardModel.draftFrom(null))
    }

    @Test
    fun templateCardsTellWhatIsInstalledAndWhatCanBeChosen() {
        val fresh = WizardModel.cards(Fixtures.snapshot("not-installed")).associateBy { it.template }
        assertEquals(UiText.Res(R.string.status_not_installed), fresh.getValue(Template.Ubuntu).badge)
        assertTrue(fresh.getValue(Template.Ubuntu).selectable && fresh.getValue(Template.Ubuntu).recommended)
        assertFalse(fresh.getValue(Template.Gaming).selectable)
        assertFalse(fresh.getValue(Template.Alpine).selectable)
        assertTrue(fresh.getValue(Template.Restore).selectable)

        val ready = WizardModel.cards(Fixtures.snapshot("running-desktop")).associateBy { it.template }
        assertEquals(UiText.Res(R.string.tpl_installed), ready.getValue(Template.Ubuntu).badge)
        assertEquals(UiText.Res(R.string.tpl_ready), ready.getValue(Template.Gaming).badge)
        assertEquals(UiText.Res(R.string.tpl_image_ready), ready.getValue(Template.Alpine).badge)
        assertTrue(ready.values.all { it.selectable })

        val base = Fixtures.snapshot("running-desktop")
        val partial = base.copy(game = base.game.copy(installed = base.game.installed.copy(steam = false, proton = false)))
        assertEquals(UiText.Res(R.string.tpl_missing, listOf(2)), WizardModel.cards(partial).first { it.template == Template.Gaming }.badge)
        assertEquals(4, WizardModel.cards(null).size)
    }

    @Test
    fun progressComesFromTheSnapshotAndNeverInventsAPercentage() {
        fun statuses(name: String, started: Boolean = true, template: Template = Template.Ubuntu) = WizardModel.installSteps(Fixtures.snapshot(name), template, started).map { it.status }
        assertEquals(List(4) { StepStatus.Pending }, statuses("not-installed", started = false))
        assertEquals(listOf(StepStatus.Active, StepStatus.Pending, StepStatus.Pending, StepStatus.Pending), statuses("installing"))
        assertEquals(listOf(StepStatus.Done, StepStatus.Failed, StepStatus.Pending, StepStatus.Pending), statuses("error"))
        assertEquals(listOf(StepStatus.Done, StepStatus.Done, StepStatus.Done, StepStatus.Done), statuses("running-desktop"))
        assertEquals(listOf(StepStatus.Done, StepStatus.Done, StepStatus.Pending, StepStatus.Manual), statuses("setup-required"))
        assertEquals(listOf(StepStatus.Done, StepStatus.Done, StepStatus.Done, StepStatus.Done), statuses("alpine-running", template = Template.Alpine))
        assertEquals(StepStatus.Pending, statuses("alpine-stopped", template = Template.Alpine)[2])

        val installing = WizardModel.installSteps(Fixtures.snapshot("installing"), Template.Ubuntu, true)
        assertEquals(UiText.Plain("Unpacking ubuntu-24.04-arm64 (1.9 GB)"), installing[0].detail)
        assertTrue(WizardModel.finished(WizardModel.installSteps(Fixtures.snapshot("running-desktop"), Template.Ubuntu, true)))
        // Components to install by hand do not keep the wizard from finishing; a failure does.
        assertFalse(WizardModel.finished(WizardModel.installSteps(Fixtures.snapshot("setup-required"), Template.Ubuntu, true)))
        assertTrue(WizardModel.failed(WizardModel.installSteps(Fixtures.snapshot("error"), Template.Ubuntu, true)))
        assertEquals(List(4) { StepStatus.Pending }, WizardModel.installSteps(null, Template.Ubuntu, true).map { it.status })
    }

    @Test
    fun everyTemplateMapsToAMachine() {
        assertEquals(MachineId.Ubuntu, WizardModel.machineOf(Template.Ubuntu))
        assertEquals(MachineId.GameMode, WizardModel.machineOf(Template.Gaming))
        assertEquals(MachineId.AlpineVm, WizardModel.machineOf(Template.Alpine))
        assertEquals(MachineId.Ubuntu, WizardModel.machineOf(Template.Restore))
    }
}
