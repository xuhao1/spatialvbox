package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Spec 4.3: every row of the three state tables, from parsed snapshots. */
class MachineModelTest {
    private fun res(text: UiText) = (text as UiText.Res).id

    private fun ubuntu(name: String, env: UiEnv = Fixtures.env(name)) = MachineModel.state(MachineId.Ubuntu, Fixtures.snapshot(name), env)

    @Test
    fun noSnapshotMeansConnectingAndNoAction() {
        for (id in MachineId.values()) {
            val state = MachineModel.state(id, null, UiEnv())
            assertEquals(R.string.status_connecting, res(state.status))
            assertTrue(state.busy)
            assertNull(state.primary)
        }
    }

    @Test
    fun ubuntuNotInstalledOffersInstall() {
        val state = ubuntu("not-installed")
        assertEquals(R.string.status_not_installed, res(state.status))
        assertEquals(MachineAction.Install, state.primary?.action)
        assertEquals("Start Runtime", state.primary?.action?.stableName)
        assertEquals(listOf(MachineAction.OpenWizard), state.secondary.map { it.action })
    }

    @Test
    fun ubuntuInstallingIsBusyAndShowsTheCoreDetail() {
        val state = ubuntu("installing")
        assertEquals(R.string.status_installing, res(state.status))
        assertTrue(state.busy)
        assertNull(state.primary)
        assertEquals(UiText.Plain("Unpacking ubuntu-24.04-arm64 (1.9 GB)"), state.subtitle)
    }

    @Test
    fun ubuntuFailedShowsReasonAndRetry() {
        val state = ubuntu("error")
        assertEquals(Tone.Error, state.tone)
        assertEquals(MachineAction.Retry, state.primary?.action)
        assertTrue((state.notice as UiText.Plain).text.contains("checksum"))
        assertEquals(listOf(MachineAction.OpenDeveloper), state.secondary.map { it.action })
    }

    @Test
    fun ubuntuStoppedStartsDesktopOrHeadless() {
        val state = ubuntu("stopped")
        assertEquals(R.string.status_stopped, res(state.status))
        assertEquals(MachineAction.StartDesktop, state.primary?.action)
        assertEquals(R.string.action_start, res(state.primary!!.label))
        assertEquals(listOf(MachineAction.StartHeadless), state.secondary.map { it.action })
    }

    @Test
    fun ubuntuStartingCanOnlyBeStopped() {
        val starting = Fixtures.snapshot("stopped").let { it.copy(runtime = it.runtime.copy(guestState = "Starting")) }
        val state = MachineModel.state(MachineId.Ubuntu, starting, UiEnv())
        assertEquals(R.string.status_starting, res(state.status))
        assertTrue(state.busy)
        assertEquals(listOf(MachineAction.StopLinux), state.secondary.map { it.action })
    }

    @Test
    fun ubuntuSleepingHasNoAction() {
        val state = ubuntu("sleeping")
        assertEquals(R.string.status_sleeping, res(state.status))
        assertNull(state.primary)
        assertTrue(state.secondary.isEmpty())
        // A sleeping power state without the frozen flag reads the same.
        val unfrozen = Fixtures.snapshot("sleeping").let { it.copy(runtime = it.runtime.copy(frozen = false)) }
        assertEquals(R.string.status_sleeping, res(MachineModel.state(MachineId.Ubuntu, unfrozen, UiEnv()).status))
    }

    @Test
    fun ubuntuRunningWithWindowHidesItAsPrimary() {
        val state = ubuntu("running-desktop")
        assertEquals(R.string.status_running, res(state.status))
        assertEquals(Tone.Running, state.tone)
        assertEquals(MachineAction.RunInBackground, state.primary?.action)
        assertEquals("Close Desktop", state.primary?.action?.stableName)
        assertEquals(listOf(MachineAction.CurvedScreen, MachineAction.OpenCodeServer, MachineAction.CopySsh), state.secondary.map { it.action })
    }

    @Test
    fun ubuntuDesktopWithoutWindowIsHeadlessAndOpensWindow() {
        val state = ubuntu("headless")
        assertEquals(R.string.status_headless, res(state.status))
        assertEquals(MachineAction.OpenWindow, state.primary?.action)
        assertTrue(state.primary!!.enabled)
        assertEquals(listOf(MachineAction.CurvedScreen, MachineAction.StopDesktop), state.secondary.map { it.action })
        assertTrue(MachineAction.StopDesktop.confirm)
    }

    @Test
    fun desktopStillStartingDisablesOpenWindow() {
        val snapshot = Fixtures.snapshot("headless").let { it.copy(desktop = it.desktop.copy(sessionState = "Starting")) }
        val state = MachineModel.state(MachineId.Ubuntu, snapshot, UiEnv())
        assertFalse(state.primary!!.enabled)
        assertEquals(R.string.action_desktop_starting, res(state.primary!!.label))
    }

    @Test
    fun ubuntuWithoutDesktopIsHeadlessAndStartsDesktop() {
        val state = ubuntu("game-idle")
        assertEquals(R.string.status_headless, res(state.status))
        assertEquals(MachineAction.StartDesktop, state.primary?.action)
        assertEquals(MachineAction.StopLinux, state.secondary.last().action)
        assertTrue(MachineAction.StopLinux.confirm)
    }

    @Test
    fun ubuntuOnCurvedScreenLeavesItAsPrimary() {
        val state = ubuntu("running-desktop", UiEnv(stageActive = true))
        assertEquals(R.string.status_running_curved, res(state.status))
        assertEquals(MachineAction.ExitCurvedScreen, state.primary?.action)
        assertEquals("Leave Stage", state.primary?.action?.stableName)
    }

    @Test
    fun ubuntuInGameModePointsToGameMode() {
        val state = ubuntu("game-window")
        assertEquals(R.string.status_in_game_mode, res(state.status))
        assertEquals(MachineAction.ViewGameMode, state.primary?.action)
    }

    @Test
    fun gameModeNeedsLinuxFirst() {
        val state = MachineModel.state(MachineId.GameMode, Fixtures.snapshot("stopped"), UiEnv())
        assertEquals(R.string.status_needs_linux, res(state.status))
        assertEquals(MachineAction.StartAndLaunchBigPicture, state.primary?.action)
        assertEquals(listOf(MachineAction.StartAndLaunchCyberpunk), state.secondary.map { it.action })
        assertTrue(state.primary!!.enabled)
        assertTrue(state.secondary.single().enabled)
        // Nothing to start from while Linux is not even installed.
        assertFalse(MachineModel.state(MachineId.GameMode, Fixtures.snapshot("not-installed"), UiEnv()).primary!!.enabled)
    }

    @Test
    fun gameModeWithoutItsSessionNeedsSetup() {
        val snapshot = Fixtures.snapshot("game-idle").let { it.copy(game = it.game.copy(installed = it.game.installed.copy(gameSession = false))) }
        val state = MachineModel.state(MachineId.GameMode, snapshot, UiEnv())
        assertEquals(R.string.status_setup_required, res(state.status))
        assertFalse(state.primary!!.enabled)
    }

    @Test
    fun gameModeIdleOffersBigPictureAndCyberpunkQuickButtons() {
        val state = MachineModel.state(MachineId.GameMode, Fixtures.snapshot("game-idle"), UiEnv())
        assertEquals(R.string.status_stopped, res(state.status))
        assertEquals(MachineAction.LaunchBigPicture, state.primary?.action)
        assertEquals("Launch Steam Big Picture", state.primary?.action?.stableName)
        assertEquals(listOf(MachineAction.LaunchCyberpunk), state.secondary.map { it.action })
        assertEquals("Launch Cyberpunk 2077", state.secondary.single().action.stableName)
        assertTrue(state.badges.isEmpty())
    }

    @Test
    fun gameModeSessionStartingCanOnlyBeLeft() {
        val snapshot = Fixtures.snapshot("game-window").let { it.copy(game = it.game.copy(sessionState = "Starting", sessionDetail = "starting gamescope")) }
        val state = MachineModel.state(MachineId.GameMode, snapshot, UiEnv())
        assertTrue(state.busy)
        assertEquals(UiText.Plain("starting gamescope"), state.subtitle)
        assertEquals(listOf(MachineAction.ExitGameMode), state.secondary.map { it.action })
    }

    @Test
    fun gameModeInWindowOpensCurvedScreen() {
        val state = MachineModel.state(MachineId.GameMode, Fixtures.snapshot("game-window"), Fixtures.env("game-window"))
        assertEquals(R.string.status_running, res(state.status))
        assertEquals(MachineAction.CurvedScreen, state.primary?.action)
        assertEquals(listOf(MachineAction.LaunchCyberpunk, MachineAction.ExitGameMode, MachineAction.RestartLauncher), state.secondary.map { it.action })
    }

    @Test
    fun gameModeWithoutWindowOpensWindowFirstAndOffersCurvedScreen() {
        val state = MachineModel.state(MachineId.GameMode, Fixtures.snapshot("game-window"), UiEnv(windowOpen = false, stageActive = false))
        assertEquals(R.string.status_running, res(state.status))
        assertEquals(MachineAction.OpenWindow, state.primary?.action)
        assertEquals(
            listOf(MachineAction.CurvedScreen, MachineAction.LaunchCyberpunk, MachineAction.ExitGameMode, MachineAction.RestartLauncher),
            state.secondary.map { it.action },
        )
    }

    @Test
    fun gameModeOnCurvedScreenWithOfflineModeShowsBadgeAndDuration() {
        val snapshot = Fixtures.snapshot("game-offline").let { it.copy(game = it.game.copy(offlineSinceMs = 1_000_000)) }
        val state = MachineModel.state(MachineId.GameMode, snapshot, UiEnv(stageActive = true, nowMs = 1_000_000 + 185_000))
        assertEquals(R.string.status_running_curved, res(state.status))
        assertEquals(MachineAction.ExitGameMode, state.primary?.action)
        assertEquals("Leave Game Mode", state.primary?.action?.stableName)
        assertEquals(listOf(R.string.badge_offline_mode), state.badges.map { res(it.label) })
        assertEquals(UiText.Res(R.string.hint_offline_for, listOf(3L, 5L)), state.subtitle)
    }

    @Test
    fun alpineNeedsLinuxAndPointsToUbuntu() {
        val state = MachineModel.state(MachineId.AlpineVm, Fixtures.snapshot("stopped"), UiEnv())
        assertEquals(R.string.status_needs_linux, res(state.status))
        assertFalse(state.primary!!.enabled)
        assertEquals(listOf(MachineAction.ViewUbuntu), state.secondary.map { it.action })
    }

    @Test
    fun alpineWithoutImageNeedsSetup() {
        val snapshot = Fixtures.snapshot("alpine-stopped").let { it.copy(stage3 = it.stage3.copy(vm = it.stage3.vm.copy(missing = "the Alpine disk image"))) }
        val state = MachineModel.state(MachineId.AlpineVm, snapshot, UiEnv())
        assertEquals(R.string.status_setup_required, res(state.status))
        assertFalse(state.primary!!.enabled)
    }

    @Test
    fun alpineStoppedStartsAndShowsItsChecks() {
        val state = MachineModel.state(MachineId.AlpineVm, Fixtures.snapshot("alpine-stopped"), UiEnv())
        assertEquals(R.string.status_stopped, res(state.status))
        assertEquals(MachineAction.StartVm, state.primary?.action)
        val badge = state.badges.single()
        assertEquals(Tone.Running, badge.tone)
        assertEquals(R.string.badge_checks, res(badge.label))
        assertEquals(listOf<Any>(7, 7), (badge.label as UiText.Res).args)
    }

    @Test
    fun alpineBootingCanBeStoppedAndAFailureShowsItsReason() {
        val base = Fixtures.snapshot("alpine-running")
        val booting = base.copy(stage3 = base.stage3.copy(vm = base.stage3.vm.copy(state = "Starting", detail = "waiting for the guest agent")))
        val state = MachineModel.state(MachineId.AlpineVm, booting, UiEnv())
        assertTrue(state.busy)
        assertEquals(listOf(MachineAction.StopVm), state.secondary.map { it.action })
        val failed = base.copy(stage3 = base.stage3.copy(vm = base.stage3.vm.copy(state = "Failed", detail = "qemu exited with status 1")))
        val failedState = MachineModel.state(MachineId.AlpineVm, failed, UiEnv())
        assertEquals(Tone.Error, failedState.tone)
        assertNotNull(failedState.notice)
        assertFalse(failedState.busy)
    }

    @Test
    fun alpineRunningStopsAsPrimaryAndShowsBootTime() {
        val state = MachineModel.state(MachineId.AlpineVm, Fixtures.snapshot("alpine-running"), UiEnv())
        assertEquals(R.string.status_running, res(state.status))
        assertEquals(MachineAction.StopVm, state.primary?.action)
        assertTrue(MachineAction.StopVm.confirm)
        assertEquals(listOf(MachineAction.RestartVm), state.secondary.map { it.action })
        assertEquals(UiText.Res(R.string.hint_vm_running_boot, listOf("Alpine Linux v3.21", "41.2")), state.subtitle)
    }

    @Test
    fun sidebarShowsTheSameStatusAsThePage() {
        for (name in Fixtures.names.filter { it != "connecting" }) {
            for (id in MachineId.values()) {
                val env = Fixtures.env(name)
                val state = MachineModel.state(id, Fixtures.snapshot(name), env)
                assertEquals("$name $id", state.status to state.tone, MachineModel.sidebar(id, Fixtures.snapshot(name), env))
            }
        }
    }

    @Test
    fun atMostOnePrimaryAndNoDuplicateStableNamesOnAPage() {
        for (name in Fixtures.names.filter { it != "connecting" }) {
            for (id in MachineId.values()) {
                val state = MachineModel.state(id, Fixtures.snapshot(name), Fixtures.env(name))
                val names = (listOfNotNull(state.primary) + state.secondary).map { it.action.stableName }
                assertEquals("$name $id: $names", names.size, names.toSet().size)
                // A page that is busy offers no primary action.
                if (state.busy) assertNull("$name $id", state.primary)
            }
        }
    }
}
