package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import com.spatialvbox.app.ui.nav.ConfigCategory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ResourceModelTest {
    private val running = Fixtures.snapshot("running-desktop")

    @Test
    fun ubuntuShowsCpuMemoryNetworkPower() {
        val tiles = ResourceModel.tiles(MachineId.Ubuntu, running)
        assertEquals(listOf(ResourceKind.Cpu, ResourceKind.Memory, ResourceKind.Network, ResourceKind.Power), tiles.map { it.kind })
        assertEquals(UiText.Res(R.string.res_cpu_value, listOf(4, "0-3")), tiles[0].value)
        assertEquals(Tone.Idle, tiles[0].tone)
        assertEquals(UiText.Res(R.string.res_memory_value, listOf("2.1 GB", "5.0 GB")), tiles[1].value)
        assertEquals(ConfigCategory.Network, tiles[2].target)
        assertEquals(UiText.Res(R.string.res_power_value, listOf(UiText.Res(R.string.power_smart_sleep), 82)), tiles[3].value)
    }

    @Test
    fun memoryBarKeepsUsageBelowSoftBelowHard() {
        val tile = ResourceModel.memory(running)
        assertTrue(tile.progress!! < tile.softMark!!)
        assertTrue(tile.softMark!! < tile.hardMark!!)
        assertTrue(tile.hardMark!! < 1f)
        assertEquals(Tone.Running, tile.tone)
        assertEquals(Tone.Attention, ResourceModel.memoryTone("Warn"))
        assertEquals(Tone.Error, ResourceModel.memoryTone("Throttle"))
    }

    @Test
    fun cpuSetThatIsNotTheExpectedOneIsFlagged() {
        val odd = Fixtures.snapshot("not-installed")
        val tile = ResourceModel.cpu(odd)
        assertEquals(if (odd.runtime.cpusetOk) Tone.Idle else Tone.Attention, tile.tone)
        assertEquals(0, Labels.cpuCount(""))
        assertEquals(4, Labels.cpuCount("0-3"))
        assertEquals(6, Labels.cpuCount("0-3,6-7"))
        assertEquals(5, Labels.cpuCount("0-3, 6"))
    }

    @Test
    fun chargingAndKeepAwakeShowInThePowerTile() {
        val charging = running.copy(power = running.power.copy(plugged = true, mode = "StayAwake"))
        assertEquals(UiText.Res(R.string.res_power_value_charging, listOf(UiText.Res(R.string.power_keep_awake), 82)), ResourceModel.power(charging).value)
    }

    @Test
    fun gameModeShowsGraphicsFreedMemoryGamepadAndOfflineNetwork() {
        val tiles = ResourceModel.tiles(MachineId.GameMode, Fixtures.snapshot("game-offline"))
        assertEquals(listOf(ResourceKind.Graphics, ResourceKind.Memory, ResourceKind.Gamepad, ResourceKind.Network), tiles.map { it.kind })
        assertEquals(UiText.Plain("Vulkan"), tiles[0].value)
        assertEquals(R.string.res_memory_freed, (tiles[1].value as UiText.Res).id)
        assertEquals(912L, (tiles[1].value as UiText.Res).args[1])
        assertEquals(UiText.Res(R.string.res_gamepad_value, listOf(1)), tiles[2].value)
        // Offline mode: the network tile says None whatever the stored mode is.
        assertEquals(UiText.Res(R.string.net_mode_none), tiles[3].value)
        assertEquals(Tone.Attention, tiles[3].tone)
    }

    @Test
    fun gameModeIdleHasNoPresenterAndNoGamepad() {
        val tiles = ResourceModel.tiles(MachineId.GameMode, Fixtures.snapshot("game-idle"))
        assertEquals(UiText.Res(R.string.res_gamepad_none), tiles[2].value)
        assertNull(tiles[2].progress)
    }

    @Test
    fun alpineShowsItsOwnCpuAndMemory() {
        val tiles = ResourceModel.tiles(MachineId.AlpineVm, Fixtures.snapshot("alpine-running"))
        assertEquals(UiText.Res(R.string.res_vm_cpu_value, listOf(2)), tiles[0].value)
        assertEquals(UiText.Plain("1.0 GB"), tiles[1].value)
        assertEquals(UiText.Res(R.string.ssh_entry_ubuntu), tiles[3].value)
        assertEquals(ConfigCategory.Remote, tiles[3].target)
    }
}

class SummaryModelTest {
    private val running = Fixtures.snapshot("running-desktop")

    private fun card(category: ConfigCategory, env: UiEnv = UiEnv()) = SummaryModel.card(category, running, env)

    @Test
    fun sixCardsInTheSpecOrder() {
        assertEquals(
            listOf(ConfigCategory.Display, ConfigCategory.Network, ConfigCategory.Power, ConfigCategory.InputGame, ConfigCategory.Remote, ConfigCategory.Sharing),
            SummaryModel.cards(running, UiEnv()).map { it.category },
        )
    }

    @Test
    fun displayShowsResolutionServerAndTier() {
        assertEquals(UiText.Plain("1080p · X11"), card(ConfigCategory.Display).line1)
        assertEquals(UiText.Res(R.string.gpu_turnip_short), card(ConfigCategory.Display).line2)
        val fellBack = running.copy(desktop = running.desktop.copy(gpuEffective = "L4", gpuFellBack = true))
        assertEquals(UiText.Res(R.string.sum_gpu_fallback, listOf(UiText.Res(R.string.gpu_software))), SummaryModel.card(ConfigCategory.Display, fellBack, UiEnv()).line2)
    }

    @Test
    fun networkCountsEnabledRulesAndListeners() {
        assertEquals(UiText.Res(R.string.net_mode_mirrored), card(ConfigCategory.Network).line1)
        assertEquals(UiText.Res(R.string.sum_net_rules, listOf(1, 1)), card(ConfigCategory.Network).line2)
    }

    @Test
    fun powerNamesTheAutomaticRulesInEffect() {
        fun line(auto: Boolean, ssh: Boolean) = SummaryModel.card(ConfigCategory.Power, running.copy(power = running.power.copy(autoStayAwakeOnPower = auto, sshDeferral = ssh)), UiEnv()).line2
        assertEquals(UiText.Res(R.string.sum_power_both), line(true, true))
        assertEquals(UiText.Res(R.string.power_awake_charging), line(true, false))
        assertEquals(UiText.Res(R.string.power_ssh_delay), line(false, true))
        assertEquals(UiText.Res(R.string.sum_power_none), line(false, false))
    }

    @Test
    fun inputShowsGamepadsMouseLockAndOverlay() {
        assertEquals(UiText.Res(R.string.res_gamepad_none), card(ConfigCategory.InputGame).line1)
        val locked = card(ConfigCategory.InputGame, UiEnv(capturedWindow = 0)).line2 as UiText.Res
        assertEquals(UiText.Res(R.string.sum_mouse_locked), locked.args[0])
        val free = card(ConfigCategory.InputGame).line2 as UiText.Res
        assertEquals(UiText.Res(R.string.sum_mouse_free), free.args[0])
    }

    @Test
    fun remoteShowsSshPortSessionsAndCodeServer() {
        assertEquals(UiText.Res(R.string.sum_ssh_running, listOf(8022, 1)), card(ConfigCategory.Remote).line1)
        assertEquals(UiText.Res(R.string.sum_code_server, listOf(UiText.Res(R.string.state_on))), card(ConfigCategory.Remote).line2)
        val stopped = running.copy(ssh = running.ssh.copy(running = false))
        assertEquals(UiText.Res(R.string.sum_ssh_stopped), SummaryModel.card(ConfigCategory.Remote, stopped, UiEnv()).line1)
    }

    @Test
    fun sharingReflectsTextInput() {
        assertEquals(UiText.Res(R.string.sum_ime_keys), card(ConfigCategory.Sharing).line2)
        val text = running.copy(stage3 = running.stage3.copy(textInputActive = true))
        assertEquals(UiText.Res(R.string.sum_ime_text), SummaryModel.card(ConfigCategory.Sharing, text, UiEnv()).line2)
    }
}

class PrepareModelTest {
    @Test
    fun nothingIsListedBeforeLinuxIsInstalledOrWhenAllIsPresent() {
        for (id in MachineId.values().filter { it != MachineId.AlpineVm }) assertTrue(PrepareModel.items(id, Fixtures.snapshot("not-installed")).isEmpty())
        for (id in MachineId.values()) assertTrue("$id", PrepareModel.items(id, Fixtures.snapshot("running-desktop")).isEmpty())
    }

    @Test
    fun missingDesktopPackagesNameTheirScripts() {
        val items = PrepareModel.desktop(Fixtures.snapshot("setup-required"))
        assertEquals(listOf(R.string.prep_x_server, R.string.prep_session, R.string.prep_code_server), items.map { (it.name as UiText.Res).id })
        assertEquals(listOf(PrepareModel.STAGE2_GUEST, PrepareModel.STAGE2_GUEST, PrepareModel.STAGE2_CODE), items.map { it.script })
    }

    @Test
    fun waylandAndSoundAddTheirOwnComponents() {
        val base = Fixtures.snapshot("running-desktop")
        val snapshot = base.copy(stage3 = base.stage3.copy(server = "Wayland", xwaylandInstalled = false, audioEnabled = true, pulseInstalled = false))
        assertEquals(listOf(PrepareModel.STAGE3_GUEST, PrepareModel.STAGE3_GUEST), PrepareModel.desktop(snapshot).map { it.script })
        // Xwayland is only needed by the Wayland display server.
        assertTrue(PrepareModel.desktop(base.copy(stage3 = base.stage3.copy(server = "X11", xwaylandInstalled = false))).isEmpty())
    }

    @Test
    fun gameComponentsDependOnTheLauncher() {
        val base = Fixtures.snapshot("game-idle")
        val bare = base.copy(game = base.game.copy(installed = base.game.installed.copy(gameSession = false, gamepadShim = false, fex = false, steam = false, bigPicture = false, proton = false, mangohud = false)))
        assertEquals(6, PrepareModel.game(bare).size)
        assertTrue(PrepareModel.game(bare).any { it.script == PrepareModel.STAGE4_BIGPICTURE })
        // Having Pegasus Big Picture installed satisfies the Big Picture item without Valve's Steam client.
        assertEquals(5, PrepareModel.game(bare.copy(game = bare.game.copy(installed = bare.game.installed.copy(bigPicture = true)))).size)
        // A custom command needs neither FEX, Steam Big Picture nor Proton.
        assertEquals(3, PrepareModel.game(bare.copy(game = bare.game.copy(launcher = "Command"))).size)
    }

    @Test
    fun virtualMachineListsWhatTheCoreReportsMissing() {
        val base = Fixtures.snapshot("alpine-stopped")
        val missing = base.copy(stage3 = base.stage3.copy(vm = base.stage3.vm.copy(missing = "the Alpine disk image")))
        assertEquals(listOf(PrepareItem(UiText.Plain("the Alpine disk image"), PrepareModel.STAGE3_VM)), PrepareModel.vm(missing))
    }
}
