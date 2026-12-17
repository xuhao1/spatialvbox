package com.spatialvbox.app

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.foundation.dsl.ContainerProperties
import com.pico.spatial.ui.foundation.dsl.DefaultWindowContainer
import com.pico.spatial.ui.foundation.dsl.Form
import com.pico.spatial.ui.foundation.dsl.SpatialAppScope
import com.pico.spatial.ui.foundation.dsl.Stage
import com.pico.spatial.ui.foundation.dsl.WindowContainer
import com.pico.spatial.ui.foundation.dsl.WindowContainerSize
import com.pico.spatial.ui.platform.resize.CaptionBarType
import com.pico.spatial.ui.platform.resize.ContainerResizeRestriction
import com.pico.spatial.ui.platform.resize.ContainerResizeType
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.desktop.DesktopSession
import com.spatialvbox.app.desktop.DesktopStageContent
import com.spatialvbox.app.desktop.DesktopWindow
import com.spatialvbox.app.desktop.LinuxWindowContent
import com.spatialvbox.app.desktop.LinuxWindows
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.stage0.DisplayAb
import com.spatialvbox.app.stage0.ui.SurfaceRenderTextureWindow
import com.spatialvbox.app.stage0.ui.SurfaceViewWindow
import com.spatialvbox.app.ui.ManagerWindow
import com.spatialvbox.app.ui.model.ViewportModel

/**
 * Spatial container map of the shell.
 *
 * The default Planar window is the virtual-machine manager (machines, settings, the wizard; the
 * classic control panel and the Stage 0 diagnostics live under its Developer page). The
 * `Desktop` window shows the Linux desktop that `:core` presents into its `Surface`; with the
 * Wayland display server every further Linux window gets a `LinuxWindow` of its own, and the
 * `DesktopStage` shows all of them on curved screens in Full Space. The two Linux window kinds
 * are frameless: only the screen, resizable between 1:1 and the system maximum at the screen's
 * aspect, with a title bar that hides itself and their controls in attached bars outside.
 *
 * `windowConstraints` is a member of the container's content scope and applies to the direct
 * content root, so each constrained window wraps its content in one `Box` here.
 */
fun mainApp(scope: SpatialAppScope) =
    with(scope) {
        DefaultWindowContainer {
            PicoTheme {
                // 16:9, from a strict 1920x1080 px (960x540 dp at density 2) to 1920x1080 dp.
                val bounds = ViewportModel.MANAGER_BOUNDS
                Box(Modifier.fillMaxSize().windowConstraints(minWidth = bounds.minWidth.dp, minHeight = bounds.minHeight.dp, maxWidth = bounds.maxWidth.dp, maxHeight = bounds.maxHeight.dp)) {
                    ManagerWindow()
                }
            }
        }
        // The Linux desktop. Opened from the manager; closing it leaves the desktop running
        // headless in `:core`.
        WindowContainer(
            id = DesktopSession.WINDOW_ID,
            form = Form.Planar,
            properties = {
                val (widthDp, heightDp) = DesktopSession.requestedSizeDp
                defaultSize = WindowContainerSize(widthDp.dp, heightDp.dp)
                // Minimum and maximum both apply (ContentSize); the aspect stays the desktop's.
                resizeType = ContainerResizeType.ContentSize
                defaultResizeRestriction = ContainerResizeRestriction.UniformResizable
                defaultCaptionBarType = CaptionBarType.Default
                // No frosted glass behind an opaque screen (PERF-K071).
                enableMaterialBackground = false
            },
        ) {
            PicoTheme {
                val snapshot by CoreClient.snapshot.collectAsState()
                // Never below 1:1 (an external texture has no mipmaps), never above the system limit.
                val bounds = ViewportModel.desktopBounds(snapshot?.desktop?.width ?: 1920, snapshot?.desktop?.height ?: 1080)
                Box(Modifier.fillMaxSize().windowConstraints(minWidth = bounds.minWidth.dp, minHeight = bounds.minHeight.dp, maxWidth = bounds.maxWidth.dp, maxHeight = bounds.maxHeight.dp)) {
                    DesktopWindow()
                }
            }
        }
        // One window per Linux top-level window (Wayland display server), opened with a tag per
        // window. Closing one only unplugs that output.
        WindowContainer(
            id = LinuxWindows.WINDOW_ID,
            form = Form.Planar,
            properties = {
                val (widthDp, heightDp) = LinuxWindows.requestedSizeDp
                defaultSize = WindowContainerSize(widthDp.dp, heightDp.dp)
                resizeType = ContainerResizeType.ContentSize
                defaultResizeRestriction = ContainerResizeRestriction.UniformResizable
                defaultCaptionBarType = CaptionBarType.Default
                enableMaterialBackground = false
            },
        ) {
            PicoTheme {
                val snapshot by CoreClient.snapshot.collectAsState()
                val args = bundle
                val id = args?.getInt(LinuxWindows.ARG_WINDOW) ?: 0
                val window = snapshot?.stage3?.windows?.firstOrNull { it.id == id }
                val (defaultWidth, defaultHeight) = LinuxWindows.requestedSizeDp
                val bounds = ViewportModel.linuxWindowBounds(window?.width ?: defaultWidth * 2, window?.height ?: defaultHeight * 2)
                Box(Modifier.fillMaxSize().windowConstraints(minWidth = bounds.minWidth.dp, minHeight = bounds.minHeight.dp, maxWidth = bounds.maxWidth.dp, maxHeight = bounds.maxHeight.dp)) {
                    LinuxWindowContent(args)
                }
            }
        }
        // Full Space: the desktop on curved screens around the user. Outputs move here from the
        // windows and back; the Linux side does not notice.
        Stage(id = StageDesktop.STAGE_ID) {
            PicoTheme {
                DesktopStageContent()
            }
        }
        WindowContainer(id = DisplayAb.SRT_WINDOW, form = Form.Planar, properties = { desktopWindow() }) {
            PicoTheme {
                SurfaceRenderTextureWindow()
            }
        }
        WindowContainer(id = DisplayAb.SV_WINDOW, form = Form.Planar, properties = { desktopWindow() }) {
            PicoTheme {
                SurfaceViewWindow()
            }
        }
    }

/** Stage 0 A/B test windows: 16:9, no frosted-glass background (PERF-K071), size chosen when opened. */
private fun ContainerProperties.desktopWindow() {
    val size = DisplayAb.requestedSize
    defaultSize = WindowContainerSize(size.widthDp.dp, size.heightDp.dp)
    defaultResizeRestriction = ContainerResizeRestriction.UniformResizable
    enableMaterialBackground = false
}
