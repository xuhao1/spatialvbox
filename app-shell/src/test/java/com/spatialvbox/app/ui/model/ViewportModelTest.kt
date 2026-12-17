package com.spatialvbox.app.ui.model

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ViewportModelTest {
    // ---- four-edge control dock (user decision: default right, clear of the system Dock) ----

    @Test
    fun theDefaultDockEdgeIsRightAlsoForUnknownOrMissingPreferences() {
        assertEquals(ControlDockEdge.Right, ControlDockEdge.DEFAULT)
        assertEquals(ControlDockEdge.Right, ControlDockEdge.parse(null))
        assertEquals(ControlDockEdge.Right, ControlDockEdge.parse(""))
        assertEquals(ControlDockEdge.Right, ControlDockEdge.parse("Centre"))
        assertEquals(ControlDockEdge.Left, ControlDockEdge.parse("left"))
        for (edge in ControlDockEdge.values()) assertEquals(edge, ControlDockEdge.parse(edge.name))
    }

    @Test
    fun rightDockIsAVerticalCapsuleSixteenDpOffTheRightEdge() {
        assertEquals(DockPlacement(DockAnchor.RightFront, DockAlignment.CenterLeft, 16, 0, vertical = true), ViewportModel.dock(ControlDockEdge.Right))
    }

    @Test
    fun leftDockMirrorsTheRightOne() {
        assertEquals(DockPlacement(DockAnchor.LeftFront, DockAlignment.CenterRight, -16, 0, vertical = true), ViewportModel.dock(ControlDockEdge.Left))
    }

    @Test
    fun topAndBottomDocksAreHorizontalCapsules() {
        assertEquals(DockPlacement(DockAnchor.TopFront, DockAlignment.BottomCenter, 0, -16, vertical = false), ViewportModel.dock(ControlDockEdge.Top))
        // Below the window the system shows the window's own bar: the dock starts past it.
        assertEquals(DockPlacement(DockAnchor.BottomFront, DockAlignment.TopCenter, 0, 16 + ViewportModel.SYSTEM_BAR_DP, vertical = false), ViewportModel.dock(ControlDockEdge.Bottom))
    }

    @Test
    fun everyEdgeHasItsOwnAnchorAndPointsAwayFromTheWindow() {
        val placements = ControlDockEdge.values().map(ViewportModel::dock)
        assertEquals(4, placements.map { it.anchor }.toSet().size)
        assertEquals(4, placements.map { it.alignment }.toSet().size)
        for (edge in ControlDockEdge.values()) {
            val placement = ViewportModel.dock(edge)
            assertEquals(edge.vertical, placement.vertical)
            // Exactly one axis is offset: by the gap, plus the system bar's strip below the window.
            val expected = ViewportModel.GAP_DP + if (edge == ControlDockEdge.Bottom) ViewportModel.SYSTEM_BAR_DP else 0
            assertEquals(expected, kotlin.math.abs(placement.offsetXDp) + kotlin.math.abs(placement.offsetYDp))
            assertTrue(placement.offsetXDp == 0 || placement.offsetYDp == 0)
        }
    }

    @Test
    fun theSwitcherCyclesThroughAllFourEdges() {
        var edge = ControlDockEdge.DEFAULT
        val seen = ArrayList<ControlDockEdge>()
        repeat(4) {
            seen += edge
            edge = edge.next()
        }
        assertEquals(listOf(ControlDockEdge.Right, ControlDockEdge.Left, ControlDockEdge.Top, ControlDockEdge.Bottom), seen)
        assertEquals(ControlDockEdge.Right, edge)
    }

    @Test
    fun theInputStripAvoidsTheControlBar() {
        // Above the window, unless the bar is there: then below.
        for (edge in listOf(ControlDockEdge.Right, ControlDockEdge.Left, ControlDockEdge.Bottom)) {
            assertEquals(ViewportModel.dock(ControlDockEdge.Top), ViewportModel.inputStrip(edge))
        }
        assertEquals(ViewportModel.dock(ControlDockEdge.Bottom), ViewportModel.inputStrip(ControlDockEdge.Top))
        assertTrue(ViewportModel.inputStrip(ControlDockEdge.Top).offsetYDp > ViewportModel.SYSTEM_BAR_DP)
        for (edge in ControlDockEdge.values()) {
            assertNotEquals("bar and strip share an anchor at $edge", ViewportModel.dock(edge).anchor, ViewportModel.inputStrip(edge).anchor)
            assertFalse(ViewportModel.inputStrip(edge).vertical)
        }
    }

    @Test
    fun quickSettingsOpenOnTheFarSideOfTheBar() {
        assertFalse(ViewportModel.quickPanelBeforeBar(ControlDockEdge.Right))
        assertTrue(ViewportModel.quickPanelBeforeBar(ControlDockEdge.Left))
        assertTrue(ViewportModel.quickPanelBeforeBar(ControlDockEdge.Top))
        assertFalse(ViewportModel.quickPanelBeforeBar(ControlDockEdge.Bottom))
        assertEquals(16, ViewportModel.FORWARD_Z_DP)
        for (edge in ControlDockEdge.values()) {
            val bar = ViewportModel.dock(edge)
            val panel = ViewportModel.quickSettings(edge)
            assertEquals(bar.anchor, panel.anchor)
            assertEquals(bar.alignment, panel.alignment)
            assertEquals(bar.vertical, panel.vertical)
            assertTrue(
                "quick settings should sit further from the window than the bar at $edge",
                kotlin.math.abs(panel.offsetXDp) + kotlin.math.abs(panel.offsetYDp) >
                    kotlin.math.abs(bar.offsetXDp) + kotlin.math.abs(bar.offsetYDp) + 80,
            )
        }
    }

    // ---- window size limits ----

    @Test
    fun managerIsSixteenByNineFromFullHdPixelsToFullHdDp() {
        val bounds = ViewportModel.MANAGER_BOUNDS
        assertEquals(WindowBoundsDp(960, 540, 1920, 1080), bounds)
        assertEquals(bounds.minWidth * 9, bounds.minHeight * 16)
        assertEquals(bounds.maxWidth * 9, bounds.maxHeight * 16)
    }

    @Test
    fun desktopWindowIsNeverBelowOneToOneNorAboveTheSystemLimit() {
        assertEquals(WindowBoundsDp(960, 540, 2700, 1518), ViewportModel.desktopBounds(1920, 1080))
        assertEquals(WindowBoundsDp(1280, 720, 2700, 1518), ViewportModel.desktopBounds(2560, 1440))
        assertEquals(WindowBoundsDp(1920, 1080, 2700, 1518), ViewportModel.desktopBounds(3840, 2160))
        for ((width, height) in listOf(1920 to 1080, 2560 to 1440, 3840 to 2160)) {
            val bounds = ViewportModel.desktopBounds(width, height)
            assertTrue(bounds.minWidth <= bounds.maxWidth && bounds.minHeight <= bounds.maxHeight)
            // At the minimum the buffer maps 1:1 onto panel pixels.
            assertEquals(1f, ViewportModel.magnification(bounds.minWidth.toFloat(), width), 0.0001f)
        }
    }

    @Test
    fun linuxWindowsKeepTheirAspectAndAMinimumWidth() {
        assertEquals(WindowBoundsDp(742, 427, 2700, 1553), ViewportModel.linuxWindowBounds(1484, 854))
        // A tall window is limited by the system's height.
        val tall = ViewportModel.linuxWindowBounds(800, 1600)
        assertEquals(1800, tall.maxHeight)
        assertEquals(900, tall.maxWidth)
        assertEquals(400, tall.minWidth)
        assertEquals(360, ViewportModel.linuxWindowBounds(200, 100).minWidth)
        assertTrue(ViewportModel.linuxWindowBounds(0, 0).minWidth >= 360)
    }

    // ---- sharpness suggestion ----

    @Test
    fun aSharperTierIsSuggestedOnceTheWindowIsMagnifiedEnough() {
        // 1080p at its default 1280 dp suggests nothing; 2K pays off once it is itself magnified 1.1x.
        assertNull(ViewportModel.sharperTier("1080p", 960f))
        assertNull(ViewportModel.sharperTier("1080p", 1280f))
        assertNull(ViewportModel.sharperTier("1080p", 1400f))
        assertEquals("2K", ViewportModel.sharperTier("1080p", 1408f))
        assertNull(ViewportModel.sharperTier("2K", 2100f))
        assertEquals("4K", ViewportModel.sharperTier("2K", 2112f))
        // Nothing above 4K, nothing for unknown tiers, never a lower tier.
        assertNull(ViewportModel.sharperTier("4K", 2700f))
        assertNull(ViewportModel.sharperTier("720p", 2700f))
    }

    @Test
    fun theResolutionOnlyChangesByItselfWhenTheUserOptedIn() {
        assertNull(ViewportModel.autoUpgrade("1080p", 1600f, enabled = false))
        assertEquals("2K", ViewportModel.autoUpgrade("1080p", 1600f, enabled = true))
        assertNull(ViewportModel.autoUpgrade("1080p", 1280f, enabled = true))
    }

    // ---- bar visibility ----

    @Test
    fun theBarIsShownByDefault() {
        assertTrue(ViewportModel.barVisible(pointerCaptured = false, gameActive = false, controllerActive = false, pointerMoved = false, inputShown = false, quickOpen = false))
    }

    @Test
    fun theBarStaysVisibleOutsideGameModeEvenWhenPointerIsCaptured() {
        assertTrue(ViewportModel.barVisible(pointerCaptured = true, gameActive = false, controllerActive = false, pointerMoved = true, inputShown = false, quickOpen = false))
        assertFalse(ViewportModel.barVisible(pointerCaptured = true, gameActive = true, controllerActive = false, pointerMoved = true, inputShown = false, quickOpen = false))
    }

    @Test
    fun theBarHidesWhilePlayingWithAControllerAndReturnsWithThePointer() {
        assertFalse(ViewportModel.barVisible(pointerCaptured = false, gameActive = true, controllerActive = true, pointerMoved = false, inputShown = false, quickOpen = false))
        assertTrue(ViewportModel.barVisible(pointerCaptured = false, gameActive = true, controllerActive = true, pointerMoved = true, inputShown = false, quickOpen = false))
        // A controller outside Game Mode does not hide it.
        assertTrue(ViewportModel.barVisible(pointerCaptured = false, gameActive = false, controllerActive = true, pointerMoved = false, inputShown = false, quickOpen = false))
    }

    @Test
    fun anOpenInputStripOrQuickSettingsKeepsTheBar() {
        assertTrue(ViewportModel.barVisible(pointerCaptured = true, gameActive = true, controllerActive = true, pointerMoved = false, inputShown = true, quickOpen = false))
        assertTrue(ViewportModel.barVisible(pointerCaptured = true, gameActive = true, controllerActive = true, pointerMoved = false, inputShown = false, quickOpen = true))
    }

    @Test
    fun windowTitlesAreShortenedToTwentyEightCharacters() {
        assertEquals("Terminal", ViewportModel.windowTitle("Terminal", "foot", 4))
        assertEquals("foot", ViewportModel.windowTitle("  ", "foot", 4))
        assertEquals("Linux window 4", ViewportModel.windowTitle("", "", 4))
        val long = ViewportModel.windowTitle("A very long window title that never ends", "", 1)
        assertEquals(28, long.length)
        assertTrue(long.endsWith("…"))
    }
}
