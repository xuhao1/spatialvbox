package com.spatialvbox.app.desktop

/**
 * Pure geometry of the desktop window (unit-tested on the JVM).
 *
 * The output buffer must never be minified: an external texture has no mipmaps, so showing a
 * 1080p buffer on fewer than 1080 panel rows makes text shimmer. At the headset's density of 2
 * one dp is two panel pixels, so a `W x H` buffer needs a content area of at least `W/2 x H/2` dp.
 */
object DesktopLayout {
    /** Panel pixels per dp on the headset (`density 320`). */
    const val DENSITY = 2f
    /**
     * Height reserved in the window for a control strip, in dp: none. The window is frameless
     * and shows only the screen; its controls are attached bars outside the window
     * (`ui/viewport`). The constant stays so the size formulas keep saying where a strip would
     * be counted.
     */
    const val TOOLBAR_DP = 0
    /** Smallest content width offered: 1080p shown magnified 1.33x, comfortable for 12-13 px text. */
    private const val MIN_CONTENT_WIDTH_DP = 1280

    /** Content size at which the buffer maps 1:1 onto panel pixels. */
    fun nativeContentDp(desktopWidth: Int, desktopHeight: Int): Pair<Int, Int> =
        (desktopWidth / DENSITY).toInt() to (desktopHeight / DENSITY).toInt()

    /** Default window size for a desktop of this resolution: never below 1:1, never tiny. */
    fun windowSizeDp(desktopWidth: Int, desktopHeight: Int): Pair<Int, Int> {
        val (nativeWidth, _) = nativeContentDp(desktopWidth, desktopHeight)
        val width = maxOf(nativeWidth, MIN_CONTENT_WIDTH_DP)
        val height = width * desktopHeight / desktopWidth
        return width to height + 2 * TOOLBAR_DP
    }

    /** Buffer pixels per panel pixel for a content area `contentWidthDp` wide (> 1 = minified). */
    fun bufferPixelsPerPanelPixel(desktopWidth: Int, contentWidthDp: Float): Float =
        if (contentWidthDp <= 0f) 0f else desktopWidth / (contentWidthDp * DENSITY)

    /** Maps a position inside the content area (in its own pixels) to desktop pixels. */
    fun toDesktop(x: Float, y: Float, contentWidth: Int, contentHeight: Int, desktopWidth: Int, desktopHeight: Int): Pair<Int, Int> {
        if (contentWidth <= 0 || contentHeight <= 0) return 0 to 0
        val dx = (x * desktopWidth / contentWidth).toInt().coerceIn(0, desktopWidth - 1)
        val dy = (y * desktopHeight / contentHeight).toInt().coerceIn(0, desktopHeight - 1)
        return dx to dy
    }

    /**
     * Angle the desktop spans horizontally, in degrees, for a plane `widthMeters` wide seen from
     * `distanceMeters`, and the resulting buffer pixels per degree.
     */
    fun pixelsPerDegree(desktopWidth: Int, widthMeters: Float, distanceMeters: Float): Float {
        if (widthMeters <= 0f || distanceMeters <= 0f) return 0f
        val degrees = Math.toDegrees(2.0 * Math.atan(widthMeters / 2.0 / distanceMeters)).toFloat()
        return desktopWidth / degrees
    }
}
