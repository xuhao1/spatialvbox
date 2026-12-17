package com.spatialvbox.app.ui.model

import com.spatialvbox.app.desktop.StageLayout
import kotlin.math.cos
import kotlin.math.roundToInt
import kotlin.math.sin

/** Distance, size and height of the curved screen: presentation settings of the UI, not of the core. */
data class StageComfort(val radius: Float = StageComfortModel.RADIUS.default, val arcLength: Float = StageComfortModel.ARC.default, val centerHeight: Float = StageComfortModel.HEIGHT.default)

/** Where the Stage's control panel stands, in the root entity's space (metres, degrees). */
data class StagePanelPose(val x: Float, val y: Float, val z: Float, val yawDeg: Float, val pitchDeg: Float, val vertical: Boolean)

object StageComfortModel {
    data class Range(val min: Float, val max: Float, val step: Float, val default: Float) {
        /** Keeps the value inside the range (to the millimetre). The default itself is never moved. */
        fun clamp(value: Float): Float = (value.coerceIn(min, max) * 1000f).roundToInt() / 1000f

        /** One step up or down from the current value, stopping at the range's ends. */
        fun stepped(value: Float, direction: Int): Float = clamp(clamp(value) + direction * step)

        fun atMin(value: Float): Boolean = clamp(value) <= min + 0.0005f

        fun atMax(value: Float): Boolean = clamp(value) >= max - 0.0005f
    }

    /** Distance to the screen, which is also its radius of curvature: every point is equally far. */
    val RADIUS = Range(1.2f, 2.4f, 0.2f, StageLayout.RADIUS_M)
    /** Arc length of the main screen. */
    val ARC = Range(1.8f, 3.2f, 0.2f, StageLayout.MAIN_ARC_M)
    /** Height of the screen's centre relative to the eyes. */
    val HEIGHT = Range(-0.50f, 0.40f, 0.05f, StageLayout.CENTER_HEIGHT_M)

    /** Gap between the screen's side edge and the panel's nearest edge, in metres. */
    const val SIDE_GAP_M = 0.14f
    /** Gap between the screen's top or bottom edge and the panel. */
    const val VERTICAL_GAP_M = 0.12f
    /** The panel floats this much nearer to the user than the screen. */
    const val NEARER_M = 0.05f
    /** How far a panel above or below the screen leans towards the user, in degrees. */
    const val TILT_DEG = 18f

    /** Distance at which a panel's dp have the size they have in a window, in metres. */
    const val PANEL_REFERENCE_DISTANCE_M = 1.0f

    /**
     * Scale of the control panel, so its buttons keep the angular size they would have on a
     * window at arm's length however far away the screen stands (never smaller than authored).
     */
    fun panelScale(arc: StageLayout.Arc): Float = ((arc.radius - NEARER_M) / PANEL_REFERENCE_DISTANCE_M).coerceIn(1f, 2.5f)

    fun clamp(comfort: StageComfort): StageComfort = StageComfort(RADIUS.clamp(comfort.radius), ARC.clamp(comfort.arcLength), HEIGHT.clamp(comfort.centerHeight))

    /** The main screen's arc for these settings; the height follows the desktop's aspect. */
    fun mainArc(desktopWidth: Int, desktopHeight: Int, comfort: StageComfort): StageLayout.Arc {
        val safe = clamp(comfort)
        return StageLayout.mainArc(desktopWidth, desktopHeight)
            .copy(arcLength = safe.arcLength, height = safe.arcLength * desktopHeight.coerceAtLeast(1) / desktopWidth.coerceAtLeast(1), radius = safe.radius, centerHeight = safe.centerHeight)
    }

    /**
     * Pose of the control panel for a dock edge. Beside the screen it stands on the same
     * cylinder just past the screen's edge, at the height of the screen's centre, turned to
     * face the user; above or below it is centred and leans towards the user.
     * `halfWidthM` / `halfHeightM` are half the panel's own size (already scaled by
     * [panelScale]), so the gap is to its edge.
     */
    fun panelPose(edge: ControlDockEdge, arc: StageLayout.Arc, halfWidthM: Float, halfHeightM: Float): StagePanelPose {
        val radius = (arc.radius - NEARER_M).coerceAtLeast(0.3f)
        return when (edge) {
            ControlDockEdge.Right, ControlDockEdge.Left -> {
                val side = if (edge == ControlDockEdge.Right) 1f else -1f
                val angle = side * (arc.halfAngle + (SIDE_GAP_M + halfWidthM) / arc.radius)
                StagePanelPose(radius * sin(angle), arc.centerHeight, -radius * cos(angle), Math.toDegrees(-angle.toDouble()).toFloat(), 0f, vertical = true)
            }
            ControlDockEdge.Top, ControlDockEdge.Bottom -> {
                val side = if (edge == ControlDockEdge.Top) 1f else -1f
                val y = arc.centerHeight + side * (arc.height / 2f + VERTICAL_GAP_M + halfHeightM)
                StagePanelPose(0f, y, -radius, 0f, side * TILT_DEG, vertical = false)
            }
        }
    }
}
