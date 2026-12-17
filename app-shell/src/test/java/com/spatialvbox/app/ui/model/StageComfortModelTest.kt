package com.spatialvbox.app.ui.model

import com.spatialvbox.app.desktop.StageLayout
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.sqrt
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StageComfortModelTest {
    private val tolerance = 0.0001f

    @Test
    fun defaultsAreTheStageLayoutConstants() {
        val comfort = StageComfort()
        assertEquals(StageLayout.RADIUS_M, comfort.radius, tolerance)
        assertEquals(StageLayout.MAIN_ARC_M, comfort.arcLength, tolerance)
        assertEquals(StageLayout.CENTER_HEIGHT_M, comfort.centerHeight, tolerance)
        // With the defaults the main screen is exactly the one Stage 3 measured.
        assertEquals(StageLayout.mainArc(1920, 1080), StageComfortModel.mainArc(1920, 1080, comfort))
    }

    @Test
    fun valuesAreClampedToTheirRanges() {
        val low = StageComfortModel.clamp(StageComfort(0.2f, 0.5f, -3f))
        assertEquals(1.2f, low.radius, tolerance)
        assertEquals(1.8f, low.arcLength, tolerance)
        assertEquals(-0.50f, low.centerHeight, tolerance)
        val high = StageComfortModel.clamp(StageComfort(9f, 9f, 9f))
        assertEquals(2.4f, high.radius, tolerance)
        assertEquals(3.2f, high.arcLength, tolerance)
        assertEquals(0.40f, high.centerHeight, tolerance)
    }

    @Test
    fun steppingMovesOneStepAndStopsAtTheEnds() {
        val radius = StageComfortModel.RADIUS
        assertEquals(1.8f, radius.stepped(1.6f, +1), tolerance)
        assertEquals(1.4f, radius.stepped(1.6f, -1), tolerance)
        assertEquals(2.4f, radius.stepped(2.4f, +1), tolerance)
        assertEquals(1.2f, radius.stepped(1.2f, -1), tolerance)
        assertTrue(radius.atMin(1.2f) && radius.atMax(2.4f))
        assertFalse(radius.atMin(1.6f) || radius.atMax(1.6f))
        val height = StageComfortModel.HEIGHT
        // Steps are taken from the current value, so the default (-0.08 m) is kept as it is.
        assertEquals(-0.08f, height.clamp(-0.08f), tolerance)
        assertEquals(-0.03f, height.stepped(-0.08f, +1), tolerance)
        assertEquals(-0.13f, height.stepped(-0.08f, -1), tolerance)
        assertEquals(-0.50f, height.stepped(-0.48f, -1), tolerance)
        var value = height.min
        var steps = 0
        while (!height.atMax(value)) {
            value = height.stepped(value, +1)
            steps++
        }
        assertEquals(18, steps)
    }

    @Test
    fun theScreenKeepsTheDesktopAspectAtEverySize() {
        for (arcLength in listOf(1.8f, 2.4f, 3.2f)) {
            val arc = StageComfortModel.mainArc(1920, 1080, StageComfort(arcLength = arcLength))
            assertEquals(arcLength * 9f / 16f, arc.height, tolerance)
            assertEquals(0f, arc.centerAngle, tolerance)
        }
        // Even the widest screen at the shortest distance stays in front of the user.
        assertTrue(StageComfortModel.mainArc(1920, 1080, StageComfort(1.2f, 3.2f)).degrees < 180f)
    }

    // ---- control panel placement (default: right of the screen, clear of the system Dock) ----

    private val arc = StageComfortModel.mainArc(1920, 1080, StageComfort())
    private val halfWidth = 0.06f
    private val halfHeight = 0.15f

    private fun pose(edge: ControlDockEdge, on: StageLayout.Arc = arc) = StageComfortModel.panelPose(edge, on, halfWidth, halfHeight)

    @Test
    fun byDefaultThePanelStandsRightOfTheScreenAtItsCentreHeight() {
        val pose = pose(ControlDockEdge.DEFAULT)
        assertTrue(pose.vertical)
        assertTrue(pose.x > 0f)
        assertEquals(arc.centerHeight, pose.y, tolerance)
        // Past the screen's right edge by the gap (measured along the arc to the panel's near edge).
        val angle = atan2(pose.x, -pose.z)
        assertEquals(arc.halfAngle + (StageComfortModel.SIDE_GAP_M + halfWidth) / arc.radius, angle, tolerance)
        assertTrue((angle - arc.halfAngle) * arc.radius - halfWidth >= StageComfortModel.SIDE_GAP_M - tolerance)
        // A little nearer than the screen, and turned to face the user.
        assertEquals(arc.radius - StageComfortModel.NEARER_M, sqrt(pose.x * pose.x + pose.z * pose.z), tolerance)
        assertEquals(-Math.toDegrees(angle.toDouble()).toFloat(), pose.yawDeg, 0.01f)
        assertEquals(0f, pose.pitchDeg, tolerance)
    }

    @Test
    fun theLeftPanelMirrorsTheRightOne() {
        val right = pose(ControlDockEdge.Right)
        val left = pose(ControlDockEdge.Left)
        assertEquals(-right.x, left.x, tolerance)
        assertEquals(right.y, left.y, tolerance)
        assertEquals(right.z, left.z, tolerance)
        assertEquals(-right.yawDeg, left.yawDeg, tolerance)
        assertTrue(left.vertical)
    }

    @Test
    fun topAndBottomPanelsAreCentredHorizontalAndLeanTowardsTheUser() {
        val top = pose(ControlDockEdge.Top)
        val bottom = pose(ControlDockEdge.Bottom)
        for (pose in listOf(top, bottom)) {
            assertFalse(pose.vertical)
            assertEquals(0f, pose.x, tolerance)
            assertEquals(0f, pose.yawDeg, tolerance)
        }
        assertEquals(arc.centerHeight + arc.height / 2f + StageComfortModel.VERTICAL_GAP_M + halfHeight, top.y, tolerance)
        assertEquals(arc.centerHeight - arc.height / 2f - StageComfortModel.VERTICAL_GAP_M - halfHeight, bottom.y, tolerance)
        assertEquals(StageComfortModel.TILT_DEG, top.pitchDeg, tolerance)
        assertEquals(-StageComfortModel.TILT_DEG, bottom.pitchDeg, tolerance)
    }

    @Test
    fun noPanelPositionOverlapsTheScreen() {
        for (comfort in listOf(StageComfort(), StageComfort(1.2f, 3.2f, 0.2f), StageComfort(2.4f, 1.8f, -0.3f))) {
            val screen = StageComfortModel.mainArc(1920, 1080, comfort)
            for (edge in ControlDockEdge.values()) {
                val pose = pose(edge, screen)
                if (edge.vertical) {
                    assertTrue("$edge $comfort", abs(atan2(pose.x, -pose.z)) * screen.radius - halfWidth > screen.arcLength / 2f)
                } else {
                    assertTrue("$edge $comfort", abs(pose.y - screen.centerHeight) - halfHeight > screen.height / 2f)
                }
            }
        }
    }

    @Test
    fun switchingTheDockEdgeMovesOnlyThePanel() {
        // The arc (and so the screen's mesh and its output) does not depend on the dock edge.
        val before = StageComfortModel.mainArc(1920, 1080, StageComfort())
        val poses = ControlDockEdge.values().map { pose(it, before) }
        assertEquals(4, poses.toSet().size)
        assertEquals(before, StageComfortModel.mainArc(1920, 1080, StageComfort()))
    }

    @Test
    fun thePanelGrowsWithTheDistanceAndNeverShrinks() {
        fun scale(radius: Float) = StageComfortModel.panelScale(StageComfortModel.mainArc(1920, 1080, StageComfort(radius = radius)))
        assertEquals(1.15f, scale(1.2f), tolerance)
        assertEquals(1.55f, scale(1.6f), tolerance)
        assertEquals(2.35f, scale(2.4f), tolerance)
        assertEquals(1f, StageComfortModel.panelScale(StageLayout.Arc(0f, 1f, 1f, radius = 0.5f)), tolerance)
    }

    @Test
    fun thePanelFollowsTheComfortSettings() {
        val far = StageComfortModel.mainArc(1920, 1080, StageComfort(radius = 2.4f, centerHeight = 0.1f))
        val pose = pose(ControlDockEdge.Right, far)
        assertEquals(0.1f, pose.y, tolerance)
        assertEquals(2.4f - StageComfortModel.NEARER_M, sqrt(pose.x * pose.x + pose.z * pose.z), tolerance)
    }
}
