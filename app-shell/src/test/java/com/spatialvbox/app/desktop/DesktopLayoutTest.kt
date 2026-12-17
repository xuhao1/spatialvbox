package com.spatialvbox.app.desktop

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class DesktopLayoutTest {
    @Test
    fun windowNeverMinifiesTheBuffer() {
        // density 2: a 1080p buffer needs 960 dp for 1:1; the default window shows it magnified.
        assertEquals(960 to 540, DesktopLayout.nativeContentDp(1920, 1080))
        val (fhdWidth, fhdHeight) = DesktopLayout.windowSizeDp(1920, 1080)
        assertEquals(1280, fhdWidth)
        assertEquals(720 + 2 * DesktopLayout.TOOLBAR_DP, fhdHeight)
        // 2K is exactly 1:1 at the default width; 4K needs a wider window.
        assertEquals(1280 to 720 + 2 * DesktopLayout.TOOLBAR_DP, DesktopLayout.windowSizeDp(2560, 1440))
        assertEquals(1920 to 1080 + 2 * DesktopLayout.TOOLBAR_DP, DesktopLayout.windowSizeDp(3840, 2160))
        for ((width, height) in listOf(1920 to 1080, 2560 to 1440, 3840 to 2160)) {
            val contentWidthDp = DesktopLayout.windowSizeDp(width, height).first.toFloat()
            assertTrue("$width: buffer pixels per panel pixel must not exceed 1", DesktopLayout.bufferPixelsPerPanelPixel(width, contentWidthDp) <= 1f)
        }
        assertEquals(0.75f, DesktopLayout.bufferPixelsPerPanelPixel(1920, 1280f), 0.0001f)
        assertEquals(1.5f, DesktopLayout.bufferPixelsPerPanelPixel(1920, 640f), 0.0001f) // shrunk by the user: minified
    }

    @Test
    fun stripsKeepTheDesktopCentredInTheWindow() {
        val (_, windowHeight) = DesktopLayout.windowSizeDp(1920, 1080)
        val contentHeight = windowHeight - 2 * DesktopLayout.TOOLBAR_DP
        // Equal space above and below: the centre of the content is the centre of the window.
        assertEquals(windowHeight / 2f, DesktopLayout.TOOLBAR_DP + contentHeight / 2f, 0.0001f)
    }

    @Test
    fun pointerPositionsMapToDesktopPixels() {
        // Content area of 2560x1440 layout pixels showing a 1920x1080 desktop.
        assertEquals(0 to 0, DesktopLayout.toDesktop(0f, 0f, 2560, 1440, 1920, 1080))
        assertEquals(960 to 540, DesktopLayout.toDesktop(1280f, 720f, 2560, 1440, 1920, 1080))
        assertEquals(1919 to 1079, DesktopLayout.toDesktop(2560f, 1440f, 2560, 1440, 1920, 1080))
        // Positions outside the area (a drag that leaves the window) are clamped, not wrapped.
        assertEquals(0 to 1079, DesktopLayout.toDesktop(-50f, 9999f, 2560, 1440, 1920, 1080))
        assertEquals(0 to 0, DesktopLayout.toDesktop(10f, 10f, 0, 0, 1920, 1080))
    }

    @Test
    fun angularResolutionFollowsPlaneSizeAndDistance() {
        // The measured window: 1.024 m wide. Seen from 1.2 m it spans 46.2 degrees.
        val fhd = DesktopLayout.pixelsPerDegree(1920, 1.024f, 1.2f)
        assertEquals(41.5f, fhd, 0.5f)
        // The same plane shows more pixels per degree at 2K, and fewer when it is closer.
        assertTrue(DesktopLayout.pixelsPerDegree(2560, 1.024f, 1.2f) > fhd)
        assertTrue(DesktopLayout.pixelsPerDegree(1920, 1.024f, 0.8f) < fhd)
        assertEquals(0f, DesktopLayout.pixelsPerDegree(1920, 0f, 1.2f), 0f)
    }

    @Test
    fun controlStripTextSaysWhatIsHappening() {
        assertEquals(
            "SpatialVBox Desktop · 1920x1080 · RenderTexture · GPU L1 · 1.02 m wide · presenting 1920x1080",
            DesktopText.title(1920, 1080, "SurfaceRenderTexture", "L1", 1.024f, "Running", "presenting 1920x1080"),
        )
        assertEquals(
            "SpatialVBox Desktop · 2560x1440 · SurfaceView · desktop off",
            DesktopText.title(2560, 1440, "SurfaceView", "", 0f, "", ""),
        )
        assertTrue(DesktopText.title(1920, 1080, "SurfaceRenderTexture", "L4", 0f, "Running", "").endsWith("connecting"))
        assertTrue(DesktopText.title(1920, 1080, "SurfaceRenderTexture", "L1", 0f, "Waiting", "x").endsWith("desktop waiting"))
    }
}
