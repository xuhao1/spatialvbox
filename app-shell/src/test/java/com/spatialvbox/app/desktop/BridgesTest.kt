package com.spatialvbox.app.desktop

import com.spatialvbox.app.control.LinuxWindow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class BridgesTest {
    private val s = ImeModel.SENTINEL

    @Test
    fun plainTypingIsCommittedAndTheFieldIsEmptiedAgain() {
        val step = ImeModel.step(s + "a", -1, -1)
        assertEquals("a", step.commit)
        assertEquals("", step.preedit)
        assertEquals(0, step.backspaces)
        assertEquals(s, step.field)
        assertNull(step.fieldComposition)
    }

    @Test
    fun pinyinBeingComposedIsPreeditAndNothingIsCommitted() {
        val step = ImeModel.step(s + "nihao", 1, 6)
        assertEquals("", step.commit)
        assertEquals("nihao", step.preedit)
        assertEquals(s + "nihao", step.field)
        assertEquals(1 to 6, step.fieldComposition)
    }

    @Test
    fun choosingACandidateCommitsTheChineseText() {
        val step = ImeModel.step(s + "你好", -1, -1)
        assertEquals("你好", step.commit)
        assertEquals("", step.preedit)
        assertEquals(s, step.field)
    }

    @Test
    fun aCandidateFollowedByMorePinyinCommitsOnlyTheFinishedPart() {
        // "你好" was chosen and the input method is already composing "shi".
        val step = ImeModel.step(s + "你好shi", 3, 6)
        assertEquals("你好", step.commit)
        assertEquals("shi", step.preedit)
        assertEquals(s + "shi", step.field)
        assertEquals(1 to 4, step.fieldComposition)
    }

    @Test
    fun deletingTheSentinelIsOneBackspace() {
        val step = ImeModel.step("", -1, -1)
        assertEquals(1, step.backspaces)
        assertEquals("", step.commit)
        assertEquals(s, step.field)
    }

    @Test
    fun anEmptyFieldSendsNothing() {
        val step = ImeModel.step(s, -1, -1)
        assertEquals("", step.commit)
        assertEquals(0, step.backspaces)
        assertEquals(s, step.field)
    }

    private fun window(id: Int, primary: Boolean = false, width: Int = 800, height: Int = 600) =
        LinuxWindow(id, "w$id", "app", width, height, 120, mapped = true, primary = primary, presenting = false, direct = false, buffer = "shm")

    @Test
    fun everyExtraLinuxWindowGetsAWindowAndGoneOnesAreClosed() {
        val (open, close) = LinuxWindows.plan(listOf(window(2), window(3)), opened = setOf(3, 7), dismissed = emptySet(), suspended = false)
        assertEquals(listOf(2), open.map { it.id })
        assertEquals(listOf(7), close)
    }

    @Test
    fun hiddenWindowsStayHiddenAndTheStageClosesAll() {
        val (open, close) = LinuxWindows.plan(listOf(window(2), window(3)), opened = setOf(2), dismissed = setOf(3), suspended = false)
        assertEquals(emptyList<Int>(), open.map { it.id })
        assertEquals(emptyList<Int>(), close)
        val (none, all) = LinuxWindows.plan(listOf(window(2), window(3)), opened = setOf(2, 3), dismissed = emptySet(), suspended = true)
        assertEquals(0, none.size)
        assertEquals(listOf(2, 3), all)
    }

    @Test
    fun backgroundXwaylandIsSuppressedInGameModeOnly() {
        val xwayland = window(1, width = 1920, height = 1080).copy(title = "Xwayland on :1", appId = "org.freedesktop.Xwayland")
        val launcher = window(3, width = 960, height = 540).copy(title = "Launcher", appId = "steam_app_1091500")
        val (openInGame, closeInGame) = LinuxWindows.plan(listOf(xwayland, launcher), opened = setOf(1), dismissed = emptySet(), suspended = false, gameActive = true)
        assertEquals(listOf(3), openInGame.map { it.id })
        assertEquals(listOf(1), closeInGame)
        val (openOnDesktop, closeOnDesktop) = LinuxWindows.plan(listOf(xwayland, launcher), opened = emptySet(), dismissed = emptySet(), suspended = false, gameActive = false)
        assertEquals(listOf(1, 3), openOnDesktop.map { it.id })
        assertEquals(emptyList<Int>(), closeOnDesktop)
    }

    @Test
    fun aWindowRequestThatProducedNoWindowIsRepeated() {
        val requested = mapOf(2 to 1_000L, 3 to 5_000L, 4 to 1_000L)
        // 2 was asked for long ago and never appeared; 3 was asked for just now; 4 is on screen.
        assertEquals(listOf(2), LinuxWindows.overdue(opened = setOf(2, 3, 4), composed = setOf(4), requestedAt = requested, now = 6_000L))
        assertEquals(listOf(2, 3), LinuxWindows.overdue(setOf(2, 3, 4), setOf(4), requested, now = 5_000L + LinuxWindows.RETRY_MS))
        assertEquals(emptyList<Int>(), LinuxWindows.overdue(setOf(4), setOf(4), requested, now = 99_000L))
    }

    @Test
    fun linuxWindowOpensAtOneToOneAndNeverTiny() {
        // 1484 px at density 2 is 742 dp; the height follows the aspect, plus the strip.
        assertEquals(742 to 427 + DesktopLayout.TOOLBAR_DP, LinuxWindows.windowSizeDp(1484, 854))
        assertEquals(360, LinuxWindows.windowSizeDp(200, 100).first)
    }

    @Test
    fun stripNamesTheWindowAndHowItsPixelsArrive() {
        assertEquals("w2 · 800x600 · shared memory", LinuxWindowText.title(window(2)))
        assertEquals("w2 · 800x600 · scale 1.50x · zero-copy (host dma-buf)", LinuxWindowText.title(window(2).copy(scale120 = 180, direct = true, buffer = "host-dmabuf")))
        assertEquals("Linux window (closed)", LinuxWindowText.title(null))
    }
}
