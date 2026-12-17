package com.spatialvbox.app.desktop

import android.content.Context
import android.os.Bundle
import android.util.Log
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.isPrimaryPressed
import androidx.compose.ui.input.pointer.isSecondaryPressed
import androidx.compose.ui.input.pointer.isTertiaryPressed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.IntSize
import kotlinx.coroutines.delay
import com.pico.spatial.core.ecs.AccessibilityComponent
import com.pico.spatial.core.ecs.TransformComponent
import com.pico.spatial.core.ecs.ViewCoordinateSpace
import com.pico.spatial.core.ecs.resource.MeshResource
import com.pico.spatial.core.math.Vector3
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.foundation.content.SpatialView
import com.pico.spatial.ui.foundation.content.setAccessibilityActions
import com.pico.spatial.ui.platform.containers.closeWindowContainer
import com.pico.spatial.ui.platform.containers.openWindowContainer
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.control.LinuxWindow
import com.spatialvbox.app.control.Stage3Info
import com.spatialvbox.app.ui.viewport.LinuxWindowChrome
import com.spatialvbox.display.DisplayNative
import kotlin.math.abs
import org.json.JSONObject

/**
 * One PICO window per Linux top-level window (Wayland display server).
 *
 * The compositor in `:core` gives every top-level window its own image and its own output. The
 * primary window (the oldest one, usually the Xwayland desktop) is shown by the main desktop
 * window; this object opens a Planar window for each of the others and closes it when the Linux
 * window goes away. Closing a PICO window only unplugs that output: the program keeps running.
 */
object LinuxWindows {
    const val WINDOW_ID = "LinuxWindow"
    const val ARG_WINDOW = "window"
    private const val TAG = "SVBoxUi"

    /** Linux window ids that currently have a PICO window. */
    private val opened = HashSet<Int>()
    /** Windows the user closed on the PICO side; they are not reopened until they are remapped. */
    private val dismissed = HashSet<Int>()
    /** Windows whose content is on screen, and when each still missing one was last asked for. */
    private val composed = HashSet<Int>()
    private val requestedAt = HashMap<Int, Long>()

    /** Size the next window opens with, in dp (read by the container's properties). */
    @Volatile var requestedSizeDp: Pair<Int, Int> = 640 to 400

    fun tag(window: Int) = "wl-$window"

    /**
     * In Game Mode the game window is promoted to primary and the empty Xwayland bridge surface
     * (`org.freedesktop.Xwayland`, "Xwayland on :1") is demoted out of primary. Opening a PICO
     * window or side screen for it would place a full-screen black rectangle over the game.
     */
    fun isBackgroundXwayland(window: LinuxWindow): Boolean =
        window.appId == "org.freedesktop.Xwayland" || window.title.startsWith("Xwayland")

    fun visibleExtraWindows(windows: List<LinuxWindow>, gameActive: Boolean): List<LinuxWindow> =
        if (gameActive) windows.filterNot(::isBackgroundXwayland) else windows

    /** Pure: which windows to open and to close for the current list. */
    fun plan(
        current: List<LinuxWindow>,
        opened: Set<Int>,
        dismissed: Set<Int>,
        suspended: Boolean,
        gameActive: Boolean = false,
    ): Pair<List<LinuxWindow>, List<Int>> {
        if (suspended) return emptyList<LinuxWindow>() to opened.toList().sorted()
        val wanted = visibleExtraWindows(current, gameActive).filter { it.id !in dismissed }
        val open = wanted.filter { it.id !in opened }
        val close = opened.filter { id -> wanted.none { it.id == id } }.sorted()
        return open to close
    }

    /**
     * Pure: windows that were asked for at least [RETRY_MS] ago and still have no content.
     * PICO OS ignores a request to open a window while none of the app's windows is in front
     * (measured: right after the focused window closed), so a request can be lost without error.
     */
    fun overdue(opened: Set<Int>, composed: Set<Int>, requestedAt: Map<Int, Long>, now: Long): List<Int> =
        opened.filter { it !in composed && now - (requestedAt[it] ?: 0L) >= RETRY_MS }.sorted()

    const val RETRY_MS = 3_000L

    /** Window size for a Linux window of `width` x `height` pixels: 1:1 on the panel, never tiny. */
    fun windowSizeDp(width: Int, height: Int): Pair<Int, Int> {
        val contentWidth = (width / DesktopLayout.DENSITY).toInt().coerceIn(360, 1920)
        val contentHeight = contentWidth * height.coerceAtLeast(1) / width.coerceAtLeast(1)
        return contentWidth to contentHeight + DesktopLayout.TOOLBAR_DP
    }

    /**
     * Brings the PICO windows in line with the compositor's window list. `suspended` closes all
     * of them (the desktop is headless, or its screens are shown in the Stage instead).
     */
    @Synchronized
    fun sync(context: Context, stage3: Stage3Info, suspended: Boolean, gameActive: Boolean = false) {
        val app = context.applicationContext
        val current = if (stage3.server == "Wayland") visibleExtraWindows(stage3.extraWindows, gameActive) else emptyList()
        dismissed.retainAll(current.map { it.id }.toSet())
        val (open, close) = plan(current, opened, dismissed, suspended, gameActive)
        for (id in close) {
            opened.remove(id)
            requestedAt.remove(id)
            Log.i(TAG, "closing the window of Linux window $id")
            DesktopSession.runOnMain { runCatching { app.closeWindowContainer(WINDOW_ID, tag(id)) } }
        }
        val now = android.os.SystemClock.elapsedRealtime()
        val retry = overdue(opened, composed, requestedAt, now).mapNotNull { id -> current.firstOrNull { it.id == id } }
        for (window in open + retry) {
            val again = !opened.add(window.id)
            requestedAt[window.id] = now
            Log.i(TAG, "${if (again) "asking again for" else "opening"} a window for Linux window ${window.id} '${window.title}' ${window.width}x${window.height}")
            val size = windowSizeDp(window.width, window.height)
            DesktopSession.runOnMain {
                requestedSizeDp = size
                runCatching { app.openWindowContainer(WINDOW_ID, tag(window.id), Bundle().apply { putInt(ARG_WINDOW, window.id) }) }
                    .onFailure { Log.w(TAG, "cannot open a window for Linux window ${window.id}", it) }
            }
        }
        DesktopSession.extraOutputs = opened.size
    }

    /**
     * A Linux window's content entered or left the screen. Leaving while this object still
     * wants the window means the user closed it from the title bar: the program keeps running
     * and the window is not opened again.
     */
    @Synchronized
    fun onComposed(window: Int, now: Boolean) {
        if (now) {
            composed.add(window)
        } else {
            composed.remove(window)
            if (opened.remove(window)) {
                dismissed.add(window)
                requestedAt.remove(window)
                DesktopSession.extraOutputs = opened.size
                Log.i(TAG, "the window of Linux window $window was closed by the user; the program keeps running")
            }
        }
    }

    /** The user closed the PICO window: keep the program running, do not reopen the window. */
    @Synchronized
    fun dismiss(context: Context, window: Int) {
        dismissed.add(window)
        opened.remove(window)
        requestedAt.remove(window)
        DesktopSession.extraOutputs = opened.size
        val app = context.applicationContext
        DesktopSession.runOnMain { runCatching { app.closeWindowContainer(WINDOW_ID, tag(window)) } }
    }

    @Synchronized fun openedIds(): List<Int> = opened.sorted()

    /** Windows whose content is really on screen. */
    @Synchronized fun composedIds(): List<Int> = composed.sorted()
}

/** Content of one Linux window's PICO window. `args` is the bundle the window was opened with. */
@Composable
fun LinuxWindowContent(args: Bundle?) {
    val id = args?.getInt(LinuxWindows.ARG_WINDOW) ?: 0
    val snapshot by CoreClient.snapshot.collectAsState()
    val window = snapshot?.stage3?.windows?.firstOrNull { it.id == id }

    DisposableEffect(Unit) {
        CoreClient.attach()
        LinuxWindows.onComposed(id, true)
        onDispose {
            LinuxWindows.onComposed(id, false)
            CoreClient.detach()
        }
    }

    // Frameless: the Linux window's image fills the PICO window.
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        if (window != null && window.width > 0 && window.height > 0) {
            Box(Modifier.aspectRatio(window.width.toFloat() / window.height.toFloat())) {
                // A Linux window that changes size gets a new output of that size.
                key(window.width, window.height) { LinuxWindowScreen(id, window.width, window.height, window.title) }
            }
        } else {
            Text("This Linux window is gone.", style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
        }
    }
    // Title, input method, hide and close: a bar attached outside the window.
    LinuxWindowChrome(id, window)
}

/**
 * Semantic id of a Linux window's screen entity. Every Linux window is a PICO window of its own,
 * so the id is unique inside its window; the window's title tells them apart.
 */
private const val LINUX_WINDOW_SCREEN_ID = "linux.window.screen"

/** The window's image on a plane, and its keyboard and pointer input. */
@Composable
private fun LinuxWindowScreen(window: Int, width: Int, height: Int, title: String) {
    val hostView = LocalView.current
    val screen = remember { OutputScreen(window, width, height) }
    var viewSize by remember { mutableStateOf(IntSize.Zero) }
    val measuredFor = remember { arrayOf(IntSize.Zero) }
    val bounds = remember { arrayOf(InputRect.Empty) }
    val windowLoc = remember { IntArray(2) }
    val focus = remember { FocusRequester() }
    DisposableEffect(Unit) { onDispose { screen.dispose() } }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    LaunchedEffect(Unit) {
        while (!DesktopSession.channelReady) {
            DesktopSession.ensureChannelAsync()
            delay(500)
        }
    }
    val hookActive =
        rememberDesktopWindowInputHook(
            guestWindow = window,
            desktopWidth = width,
            desktopHeight = height,
            boundsProvider = { bounds[0] },
            pausedProvider = { false },
            composeFocus = focus,
        )
    GameInputBinding(window)
    val measured = viewSize
    Box(
        Modifier.fillMaxSize()
            .onGloballyPositioned { coords ->
                hostView.getLocationInWindow(windowLoc)
                val pos = coords.positionInRoot()
                bounds[0] = InputRect(windowLoc[0] + pos.x, windowLoc[1] + pos.y, coords.size.width.toFloat(), coords.size.height.toFloat())
            }
            .focusRequester(focus)
            .focusable()
            .semantics {
                contentDescription = "Linux window $title"
                stateDescription = "${width}x$height"
            }
            .onPreviewKeyEvent { event ->
                if (hookActive) return@onPreviewKeyEvent false
                forwardKeyToGuest(window, event.nativeKeyEvent)
            }
            .pointerInput(width, height, hookActive) {
                if (hookActive) return@pointerInput
                awaitPointerEventScope {
                    var buttons = 0
                    while (true) {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        val change = event.changes.firstOrNull() ?: continue
                        if (event.type == PointerEventType.Exit) continue
                        val (x, y) = DesktopLayout.toDesktop(change.position.x, change.position.y, size.width, size.height, width, height)
                        DesktopSession.pushTo(window, DisplayNative.KIND_POINTER_ABS, x, y, 0)
                        if (event.type == PointerEventType.Press) {
                            runCatching { focus.requestFocus() }
                            GameInput.onClick(window)
                        }
                        if (event.type == PointerEventType.Scroll) {
                            val scroll = change.scrollDelta
                            DesktopSession.pushTo(window, DisplayNative.KIND_SCROLL, (scroll.x * 120).toInt(), (-scroll.y * 120).toInt(), 0)
                        }
                        var now = 0
                        if (change.type != PointerType.Mouse) {
                            now = if (change.pressed) 1 else 0
                        } else {
                            if (event.buttons.isPrimaryPressed) now = now or 1
                            if (event.buttons.isSecondaryPressed) now = now or 2
                            if (event.buttons.isTertiaryPressed) now = now or 4
                            if (now == 0 && change.pressed) now = 1
                        }
                        var changed = now xor buttons
                        while (changed != 0) {
                            val bit = Integer.lowestOneBit(changed)
                            DesktopSession.pushTo(window, DisplayNative.KIND_BUTTON, bit, 0, if (now and bit != 0) 1 else 0)
                            changed = changed xor bit
                        }
                        buttons = now
                        event.changes.forEach { it.consume() }
                    }
                }
            }
    ) {
        SpatialView(
            modifier = Modifier.fillMaxSize().onSizeChanged { viewSize = it },
            initial = { content, _ ->
                screen.entity.components.set(AccessibilityComponent(label = "Linux window $title", value = "${width}x$height").apply { isAccessibilityElement = true })
                content.addEntity(screen.entity)
                // The screen is a node of the accessibility tree with the one action it supports.
                content.setAccessibilityActions(screen.entity, LINUX_WINDOW_SCREEN_ID) {
                    onClick(label = "Give keyboard focus") {
                        OutputLinks.request("window_activate", JSONObject().put("window", window))
                        true
                    }
                }
            },
            update = update@{ content, _ ->
                if (measured == IntSize.Zero || measuredFor[0] == measured) return@update
                measuredFor[0] = measured
                // The view's origin is the centre of its volume: put the plane on the back face,
                // which is the window's 2D panel (Stage 2 finding).
                val corner = content.convertPosition(Vector3.ZERO, ViewCoordinateSpace.Local, content.localSpatialCoordinateSpace)
                val (planeWidth, planeHeight) = abs(corner.x) * 2f to abs(corner.y) * 2f
                if (planeWidth > 0f && planeHeight > 0f) {
                    screen.setMesh(Triple(planeWidth, planeHeight, corner.z)) { MeshResource.createPlane(planeWidth, planeHeight, 0f) }
                    screen.entity.components.get<TransformComponent>()?.position = Vector3(0f, 0f, -abs(corner.z) + 0.0005f)
                }
            },
        )
    }
}

/** A Linux window's status line, shown under Developer > Display (unit-tested on the JVM). */
object LinuxWindowText {
    fun title(window: LinuxWindow?): String {
        window ?: return "Linux window (closed)"
        val parts = mutableListOf(window.title.ifEmpty { window.appId.ifEmpty { "Linux window ${window.id}" } }, "${window.width}x${window.height}")
        if (window.scale120 != 120) parts += "scale %.2fx".format(window.scale120 / 120f)
        parts +=
            when {
                window.direct -> "zero-copy (host dma-buf)"
                window.buffer == "host-dmabuf" -> "host dma-buf, composed"
                window.buffer == "dmabuf-mapped" -> "dma-buf, mapped"
                window.buffer == "shm" -> "shared memory"
                else -> window.buffer
            }
        return parts.joinToString(" · ")
    }
}
