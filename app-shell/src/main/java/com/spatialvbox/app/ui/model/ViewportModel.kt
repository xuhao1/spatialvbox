package com.spatialvbox.app.ui.model

import com.spatialvbox.app.desktop.DesktopLayout

/**
 * Which edge of a Linux screen its floating control bar docks to. The default is the right
 * edge: PICO OS keeps its own Dock below the windows, so a bar at the bottom would sit on it.
 */
enum class ControlDockEdge {
    Right, Left, Top, Bottom;

    /** Right and left bars are vertical capsules, top and bottom bars horizontal ones. */
    val vertical: Boolean get() = this == Right || this == Left

    /** The edge the one-tap switcher moves to next: Right, Left, Top, Bottom, Right, ... */
    fun next(): ControlDockEdge = values()[(ordinal + 1) % values().size]

    companion object {
        val DEFAULT = Right

        /** A stored preference; anything unknown (or never stored) is the default edge. */
        fun parse(name: String?): ControlDockEdge = values().firstOrNull { it.name.equals(name, ignoreCase = true) } ?: DEFAULT
    }
}

/** Anchor point on the owning window (the SDK's `NormalizedPoint3D` constant of the same name). */
enum class DockAnchor { RightFront, LeftFront, TopFront, BottomFront }

/** Which point of the attached content sits on the anchor (`AugmentContentAlignment`). */
enum class DockAlignment { CenterLeft, CenterRight, BottomCenter, TopCenter }

/** Where an attached bar goes: anchor, alignment, offset in dp, and its orientation. */
data class DockPlacement(val anchor: DockAnchor, val alignment: DockAlignment, val offsetXDp: Int, val offsetYDp: Int, val vertical: Boolean)

data class WindowBoundsDp(val minWidth: Int, val minHeight: Int, val maxWidth: Int, val maxHeight: Int)

/** Pure rules of the frameless Linux windows: docking, size limits, sharpness, bar visibility. */
object ViewportModel {
    /** Gap between the window's edge and anything attached to it, in dp. */
    const val GAP_DP = 16
    /** Forward depth offset of attached bars so the focused VM window never occludes them. */
    const val FORWARD_Z_DP = 16
    /** Reserved thickness of the control bar capsule when opening Quick Settings beside it. */
    const val BAR_VERTICAL_WIDTH_DP = 104
    const val BAR_HORIZONTAL_HEIGHT_DP = 84
    /** Gap between the control bar and the separate Quick Settings augment. */
    const val PANEL_GAP_DP = 12
    /**
     * Height of the strip below a window where PICO OS shows the window's own bar (drag handle
     * and close button), in dp. Measured on the emulator: the handle reaches about 70 dp below
     * the window. Anything docked below the window starts past it.
     */
    const val SYSTEM_BAR_DP = 72
    /** A sharper tier is suggested once it would itself be shown magnified by this factor. */
    const val SHARPER_MARGIN = 1.1f
    /** System limit of a Planar window's width, and the height that goes with 16:9. */
    const val MAX_WIDTH_DP = 2700
    const val MAX_HEIGHT_DP = 1800
    /** The manager window: 16:9, from a strict 1920x1080 px (density 2) up to 1920x1080 dp. */
    val MANAGER_BOUNDS = WindowBoundsDp(960, 540, 1920, 1080)
    /** How long the window's size must be stable before a sharper tier is suggested. */
    const val SETTLE_MS = 600L
    /** A controller counts as "in use" for this long after its last event. */
    const val CONTROLLER_IDLE_MS = 5_000L

    fun dock(edge: ControlDockEdge): DockPlacement =
        when (edge) {
            ControlDockEdge.Right -> DockPlacement(DockAnchor.RightFront, DockAlignment.CenterLeft, GAP_DP, 0, vertical = true)
            ControlDockEdge.Left -> DockPlacement(DockAnchor.LeftFront, DockAlignment.CenterRight, -GAP_DP, 0, vertical = true)
            ControlDockEdge.Top -> DockPlacement(DockAnchor.TopFront, DockAlignment.BottomCenter, 0, -GAP_DP, vertical = false)
            ControlDockEdge.Bottom -> DockPlacement(DockAnchor.BottomFront, DockAlignment.TopCenter, 0, GAP_DP + SYSTEM_BAR_DP, vertical = false)
        }

    /**
     * The input-method strip is a horizontal bar above the window, except when the control bar
     * is already there: then it goes below, so the two never overlap.
     */
    fun inputStrip(controlEdge: ControlDockEdge): DockPlacement = dock(if (controlEdge == ControlDockEdge.Top) ControlDockEdge.Bottom else ControlDockEdge.Top)

    /**
     * Placement of the Quick Settings panel as its own Augment on the far side of the control bar.
     */
    fun quickSettings(edge: ControlDockEdge): DockPlacement =
        when (edge) {
            ControlDockEdge.Right ->
                DockPlacement(DockAnchor.RightFront, DockAlignment.CenterLeft, GAP_DP + BAR_VERTICAL_WIDTH_DP + PANEL_GAP_DP, 0, vertical = true)
            ControlDockEdge.Left ->
                DockPlacement(DockAnchor.LeftFront, DockAlignment.CenterRight, -(GAP_DP + BAR_VERTICAL_WIDTH_DP + PANEL_GAP_DP), 0, vertical = true)
            ControlDockEdge.Top ->
                DockPlacement(DockAnchor.TopFront, DockAlignment.BottomCenter, 0, -(GAP_DP + BAR_HORIZONTAL_HEIGHT_DP + PANEL_GAP_DP), vertical = false)
            ControlDockEdge.Bottom ->
                DockPlacement(DockAnchor.BottomFront, DockAlignment.TopCenter, 0, GAP_DP + SYSTEM_BAR_DP + BAR_HORIZONTAL_HEIGHT_DP + PANEL_GAP_DP, vertical = false)
        }

    /**
     * The Quick Settings panel opens on the same edge, on the far side of the bar. True when
     * the panel comes before the bar in layout order (left of it, or above it).
     */
    fun quickPanelBeforeBar(edge: ControlDockEdge): Boolean = edge == ControlDockEdge.Left || edge == ControlDockEdge.Top

    /**
     * Size limits of the desktop window: never smaller than 1:1 (the buffer must not be
     * minified), never larger than the system allows at the desktop's aspect.
     */
    fun desktopBounds(desktopWidth: Int, desktopHeight: Int): WindowBoundsDp {
        val (minWidth, minHeight) = DesktopLayout.nativeContentDp(desktopWidth, desktopHeight)
        return bounds(minWidth, minHeight, desktopWidth, desktopHeight)
    }

    /** The same for a Linux window of its own, which is never offered narrower than 360 dp. */
    fun linuxWindowBounds(width: Int, height: Int): WindowBoundsDp {
        val safeWidth = width.coerceAtLeast(1)
        val minWidth = (safeWidth / DesktopLayout.DENSITY).toInt().coerceIn(360, 1920)
        return bounds(minWidth, minWidth * height.coerceAtLeast(1) / safeWidth, safeWidth, height.coerceAtLeast(1))
    }

    private fun bounds(minWidth: Int, minHeight: Int, aspectWidth: Int, aspectHeight: Int): WindowBoundsDp {
        var maxWidth = MAX_WIDTH_DP
        var maxHeight = maxWidth * aspectHeight / aspectWidth
        if (maxHeight > MAX_HEIGHT_DP) {
            maxHeight = MAX_HEIGHT_DP
            maxWidth = maxHeight * aspectWidth / aspectHeight
        }
        return WindowBoundsDp(minWidth, minHeight, maxOf(maxWidth, minWidth), maxOf(maxHeight, minHeight))
    }

    /** Panel pixels per buffer pixel for a content area `contentWidthDp` wide (> 1 = magnified). */
    fun magnification(contentWidthDp: Float, desktopWidth: Int): Float = if (desktopWidth <= 0) 0f else contentWidthDp * DesktopLayout.DENSITY / desktopWidth

    /**
     * The next resolution tier, when the window has been enlarged enough for it to be sharper;
     * null otherwise. The next tier must itself still be magnified (by [SHARPER_MARGIN]), so
     * nothing is suggested at the default size: 1080p suggests 2K from 1408 dp, 2K suggests 4K
     * from 2112 dp. Shrinking never suggests a lower tier: that would save memory, not sharpen
     * anything.
     */
    fun sharperTier(resolution: String, contentWidthDp: Float): String? {
        // Explicit 720p performance tier stays put so games keep native zero-copy 720p.
        if (resolution == "720p") return null
        val index = Labels.RESOLUTIONS.indexOf(resolution)
        if (index < 0 || index == Labels.RESOLUTIONS.lastIndex) return null
        val next = Labels.RESOLUTIONS[index + 1]
        return if (magnification(contentWidthDp, Labels.pixels(next).first) >= SHARPER_MARGIN - 0.0005f) next else null
    }

    /** The tier to switch to automatically: the sharper one, and only if the user opted in. */
    fun autoUpgrade(resolution: String, contentWidthDp: Float, enabled: Boolean): String? = if (enabled) sharperTier(resolution, contentWidthDp) else null

    /**
     * Whether the control bar is shown. Outside Game Mode the bar always stays visible (even
     * when pointer capture is toggled); during Game Mode it hides while the pointer is locked
     * or a controller is actively playing, unless the input strip or Quick Settings is open.
     */
    fun barVisible(pointerCaptured: Boolean, gameActive: Boolean, controllerActive: Boolean, pointerMoved: Boolean, inputShown: Boolean, quickOpen: Boolean): Boolean =
        when {
            inputShown || quickOpen -> true
            !gameActive -> true
            pointerCaptured -> false
            controllerActive && !pointerMoved -> false
            else -> true
        }

    /** Title of a Linux window in its bar: the title, else the app id, at most 28 characters. */
    fun windowTitle(title: String, appId: String, id: Int): String {
        val text = title.ifBlank { appId.ifBlank { "Linux window $id" } }
        return if (text.length <= 28) text else text.take(27) + "…"
    }
}
