package com.spatialvbox.app.desktop

import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.os.SystemClock
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.foundation.Image
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.pointer.PointerEvent
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.isBackPressed
import androidx.compose.ui.input.pointer.isForwardPressed
import androidx.compose.ui.input.pointer.isPrimaryPressed
import androidx.compose.ui.input.pointer.isSecondaryPressed
import androidx.compose.ui.input.pointer.isTertiaryPressed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.viewinterop.AndroidView
import android.util.Log
import com.pico.spatial.core.ecs.AccessibilityComponent
import com.pico.spatial.core.ecs.Entity
import com.pico.spatial.core.ecs.ModelComponent
import com.pico.spatial.core.ecs.TransformComponent
import com.pico.spatial.core.ecs.ViewCoordinateSpace
import com.pico.spatial.core.math.Vector3
import kotlin.math.abs
import com.pico.spatial.core.ecs.VideoComponent
import com.pico.spatial.core.ecs.resource.BlendingMode
import com.pico.spatial.core.ecs.resource.MaterialCullingMode
import com.pico.spatial.core.ecs.resource.MeshResource
import com.pico.spatial.core.ecs.resource.SurfaceRenderTexture
import com.pico.spatial.core.ecs.resource.TextureResource
import com.pico.spatial.core.ecs.resource.UnlitMaterial
import com.pico.spatial.core.ecs.resource.VideoMaterial
import com.pico.spatial.core.ecs.video.VideoDimensionMode
import com.pico.spatial.ui.foundation.content.SpatialView
import com.pico.spatial.ui.foundation.content.setAccessibilityActions
import com.pico.spatial.ui.platform.LengthUnit
import com.pico.spatial.ui.platform.LocalPhysicalLengthConverter
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.ui.viewport.DesktopChrome
import com.spatialvbox.app.ui.viewport.ViewportUiState
import com.spatialvbox.app.ui.viewport.viewportWatch
import com.spatialvbox.display.DisplayNative
import kotlinx.coroutines.delay

/**
 * The desktop window: a non-default Planar container without the frosted-glass background.
 *
 * It is frameless: the 16:9 area that shows the output `Surface` fills the window and nothing
 * is drawn over it. The controls (among them "Close Desktop (Keep Headless)": the title bar's
 * close button would make PICO OS stop the whole app when this is its last window, measured in
 * Stage 1) are in the bar that [DesktopChrome] attaches outside the window.
 */
@Composable
fun DesktopWindow() {
    val snapshot by CoreClient.snapshot.collectAsState()
    val desktop = snapshot?.desktop

    // While the window exists the core treats a desktop as attached (power state machine).
    DisposableEffect(Unit) {
        CoreClient.attach()
        DesktopSession.onWindowComposed(true)
        onDispose {
            DesktopSession.onWindowComposed(false)
            CoreClient.detach()
        }
    }

    val width = desktop?.width ?: 1920
    val height = desktop?.height ?: 1080
    val backend = desktop?.backend ?: "SurfaceRenderTexture"

    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Box(Modifier.aspectRatio(width.toFloat() / height.toFloat()).viewportWatch()) {
            // A different resolution tier or backend is a different output: the old Surface
            // is unplugged and released before the new one is created.
            key(width, height, backend) {
                val pointer = remember { PointerLink() }
                val focus = remember { FocusRequester() }
                // A SurfaceView sits behind the window's 2D layer, so a Compose image can be
                // the pointer there. The render-texture screen is a 3D plane in front of the
                // 2D layer; its pointer is an entity of its own (see PointerEntity).
                DesktopInput(width, height, pointer, focus, drawOverlay = backend == "SurfaceView") {
                    if (backend == "SurfaceView") {
                        SurfaceViewOutput(width, height)
                    } else {
                        RenderTextureOutput(width, height, pointer, focus) { ViewportUiState.physicalWidthMeters.value = it }
                    }
                }
            }
        }
    }
    // The control bar, Quick Settings and the input-method strip: windows attached outside.
    DesktopChrome()
}

// ---- output: SurfaceRenderTexture (default) ------------------------------------------------------

/**
 * Owns the one entity, material and render texture of the desktop screen. The entity count is
 * constant for the life of the window; everything is released explicitly on dispose (PERF-K062).
 */
private class RenderTextureScreen(private val width: Int, private val height: Int) {
    val entity = Entity()
    private val material = VideoMaterial(BlendingMode.OPAQUE, VideoDimensionMode.MONO, MaterialCullingMode.BACK)
    private val texture = SurfaceRenderTexture(width, height, 3)
    private val surface =
        run {
            // toGlobal keeps the texture alive across component swaps; closed in dispose().
            texture.toGlobal()
            material.bindSurfaceRenderTexture(texture)
            texture.acquireSurface()
        }

    private val token = surface?.let { DesktopSession.attach(it, width, height) } ?: 0L

    private var placed: Triple<Float, Float, Float>? = null
    private val pointer = PointerEntity().also { entity.addChild(it.entity) }

    /** Connects the window's input layer to the pointer entity. */
    fun bind(link: PointerLink) {
        link.onImage = { image -> pointer.setImage(image, metersPerDesktopPixel()) }
        link.currentImage?.let { pointer.setImage(it, metersPerDesktopPixel()) }
        link.onMove = { x, y, areaWidth, areaHeight ->
            val size = placed
            if (size != null && areaWidth > 0 && areaHeight > 0) {
                // Layout pixels (origin top-left, y down) to the plane's metres (origin centre, y up).
                pointer.moveTo((x / areaWidth - 0.5f) * size.first, (0.5f - y / areaHeight) * size.second, metersPerDesktopPixel())
            }
        }
        link.onHide = { pointer.hide() }
    }

    private fun metersPerDesktopPixel(): Float = (placed?.first ?: 0f) / width

    /**
     * Fits the plane to the content area and puts it on the window's 2D panel. The origin of a
     * `SpatialView` is the centre of its volume, so an entity left at z = 0 floats half the
     * view's depth in front of the panel (measured: it then hid the window's 2D layer by parallax).
     * `backZ` is the panel's depth in the view's spatial space. The texture keeps the desktop's
     * resolution whatever the plane's size.
     */
    fun place(widthMeters: Float, heightMeters: Float, backZ: Float) {
        val key = Triple(widthMeters, heightMeters, backZ)
        if (placed == key || widthMeters <= 0f || heightMeters <= 0f) return
        placed = key
        entity.components.set(VideoComponent(MeshResource.createPlane(widthMeters, heightMeters, 0f), material))
        entity.components.get<TransformComponent>()?.position = Vector3(0f, 0f, backZ + PANEL_CLEARANCE_M)
        pointer.rescale(metersPerDesktopPixel())
        Log.i("SVBoxUi", "desktop plane %.4f x %.4f m at z=%.4f m".format(widthMeters, heightMeters, backZ + PANEL_CLEARANCE_M))
    }

    fun dispose() {
        // Unplug first: the display core must have dropped its EGL surface before the buffer
        // queue behind it is destroyed.
        DesktopSession.detach(token) {
            surface?.release()
            pointer.dispose()
            entity.destroy()
            texture.close()
        }
    }
}

/** Semantic id of the desktop screen entity (accessibility contract). */
private const val DESKTOP_SCREEN_ID = "desktop.screen"

/** Gap between the window's 2D panel and the screen plane, so the two never z-fight. */
private const val PANEL_CLEARANCE_M = 0.0005f

@Composable
private fun RenderTextureOutput(width: Int, height: Int, pointer: PointerLink, focus: FocusRequester, onPhysicalWidth: (Float) -> Unit) {
    val converter = LocalPhysicalLengthConverter.current
    val screen = remember { RenderTextureScreen(width, height).also { it.bind(pointer) } }
    val context = LocalContext.current
    val hostView = LocalView.current
    var viewSize by remember { mutableStateOf(IntSize.Zero) }
    // Size the plane was last measured for. `update` can run on every recomposition; the
    // conversion below is only needed when the layout really changed.
    val measuredFor = remember { arrayOf(IntSize.Zero) }
    DisposableEffect(Unit) { onDispose { screen.dispose() } }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        // Physical size of the content area: what the window's dp are in metres at the current
        // world scale. It gives the angular size of the desktop (reported under Developer)
        // and is the plane's size until the view has been measured in its own spatial space.
        val widthMeters = converter.dpToLength(maxWidth, LengthUnit.Meters)
        val heightMeters = converter.dpToLength(maxHeight, LengthUnit.Meters)
        LaunchedEffect(widthMeters) { onPhysicalWidth(widthMeters) }
        val measured = viewSize
        SpatialView(
            modifier = Modifier.fillMaxSize().onSizeChanged { viewSize = it },
            initial = { content, _ ->
                screen.entity.components.set(AccessibilityComponent(label = "Linux desktop", value = "${width}x$height").apply { isAccessibilityElement = true })
                content.addEntity(screen.entity)
                // The screen is one node of the accessibility tree, with the window's own actions.
                content.setAccessibilityActions(screen.entity, DESKTOP_SCREEN_ID) {
                    onClick(label = "Give keyboard focus") {
                        hostView.isFocusable = true
                        hostView.isFocusableInTouchMode = true
                        hostView.requestFocus()
                        runCatching { focus.requestFocus() }.isSuccess
                    }
                    customActions =
                        listOf(
                            CustomAccessibilityAction("Close Desktop (Keep Headless)") {
                                DesktopSession.closeWindow(context)
                                true
                            },
                            CustomAccessibilityAction("Launch Stage") {
                                StageDesktop.enter(context)
                                true
                            },
                        )
                }
            },
            update = update@{ content, _ ->
                if (measured == IntSize.Zero || measuredFor[0] == measured) return@update
                measuredFor[0] = measured
                // The view's top-left-back corner in its spatial space (metres, origin at the
                // centre of the volume): its x and y are the half extents, its z is the panel.
                val corner = content.convertPosition(Vector3.ZERO, ViewCoordinateSpace.Local, content.localSpatialCoordinateSpace)
                val planeWidth = abs(corner.x) * 2f
                val planeHeight = abs(corner.y) * 2f
                if (planeWidth > 0f && planeHeight > 0f) {
                    screen.place(planeWidth, planeHeight, -abs(corner.z))
                } else {
                    screen.place(widthMeters, heightMeters, 0f)
                }
            },
        )
    }
}

// ---- output: SurfaceView (fallback) --------------------------------------------------------------

@Composable
private fun SurfaceViewOutput(width: Int, height: Int) {
    AndroidView(
        modifier = Modifier.fillMaxSize(),
        factory = { context ->
            SurfaceView(context).apply {
                holder.setFixedSize(width, height)
                // The default SurfaceView format on this ROM is RGB_565 (Stage 0), which bands
                // grey ramps. The display core writes RGBA_8888.
                holder.setFormat(PixelFormat.RGBA_8888)
                holder.addCallback(
                    object : SurfaceHolder.Callback {
                        private var token = 0L

                        override fun surfaceCreated(holder: SurfaceHolder) = Unit

                        override fun surfaceChanged(holder: SurfaceHolder, format: Int, w: Int, h: Int) {
                            token = DesktopSession.attach(holder.surface, width, height)
                        }

                        // Must not return before the display core stopped using the surface.
                        override fun surfaceDestroyed(holder: SurfaceHolder) = DesktopSession.detachBlocking(token)
                    }
                )
            }
        },
    )
}

// ---- input and pointer ---------------------------------------------------------------------------

private class PointerImage(val bitmap: Bitmap, val xhot: Int, val yhot: Int)

/** Carries pointer position and shape from the input layer to whatever draws the pointer. */
private class PointerLink {
    var currentImage: PointerImage? = null
    var onMove: ((x: Float, y: Float, areaWidth: Int, areaHeight: Int) -> Unit)? = null
    var onHide: (() -> Unit)? = null
    var onImage: ((PointerImage) -> Unit)? = null

    fun publishImage(image: PointerImage) {
        currentImage = image
        onImage?.invoke(image)
    }
}

/** How far the pointer floats in front of the screen plane. */
private const val POINTER_LIFT_M = 0.001f

/**
 * The pointer of the render-texture screen: one small textured plane, a child of the screen
 * entity. It is moved by this process's own input events, so it follows the hand at the UI's
 * frame rate with no round trip through the guest and no desktop redraw (the X server's own
 * pointer sprite is hidden). One entity for the life of the window; its texture is replaced when
 * the guest changes the pointer shape and closed explicitly.
 */
private class PointerEntity {
    val entity = Entity().apply { enabled = false }
    private val material =
        UnlitMaterial.create(BlendingMode.TRANSPARENT).apply {
            // Drawn over the screen whatever the depth buffer says, and without tone mapping so
            // the pointer has the guest's colours.
            setDepthWrite(false)
            setApplyToneMapping(false)
        }
    private var texture: TextureResource? = null
    private var image: PointerImage? = null
    private var meshFor = 0f

    fun setImage(next: PointerImage, metersPerPixel: Float) {
        val created = runCatching { TextureResource.create(next.bitmap) }.getOrNull() ?: return
        material.setBaseColorTexture(created)
        texture?.close()
        texture = created
        image = next
        meshFor = 0f
        rescale(metersPerPixel)
    }

    /** Sizes the pointer's plane so one image pixel covers one desktop pixel. */
    fun rescale(metersPerPixel: Float) {
        val current = image ?: return
        if (metersPerPixel <= 0f || meshFor == metersPerPixel) return
        meshFor = metersPerPixel
        entity.components.set(ModelComponent(MeshResource.createPlane(current.bitmap.width * metersPerPixel, current.bitmap.height * metersPerPixel, 0f), material))
    }

    /** Puts the pointer's hot spot at (x, y) metres from the centre of the screen plane. */
    fun moveTo(x: Float, y: Float, metersPerPixel: Float) {
        val current = image ?: return
        val centerX = x + (current.bitmap.width / 2f - current.xhot) * metersPerPixel
        val centerY = y - (current.bitmap.height / 2f - current.yhot) * metersPerPixel
        entity.components.get<TransformComponent>()?.position = Vector3(centerX, centerY, POINTER_LIFT_M)
        if (!entity.enabled) entity.enabled = true
    }

    fun hide() {
        if (entity.enabled) entity.enabled = false
    }

    fun dispose() {
        entity.destroy()
        texture?.close()
        material.close()
    }
}

/**
 * Captures keyboard and pointer input over the output and draws the pointer.
 *
 * Events go straight into the shared lock-free channel on the UI thread. The pointer image is a
 * layer of this process, moved by `graphicsLayer` at the position of the local input event: the
 * pointer follows the hand at the UI's own frame rate, without waiting for the guest to redraw.
 */
@Composable
private fun DesktopInput(
    desktopWidth: Int,
    desktopHeight: Int,
    link: PointerLink,
    focus: FocusRequester,
    drawOverlay: Boolean,
    content: @Composable () -> Unit,
) {
    val hostView = LocalView.current
    var area by remember { mutableStateOf(IntSize.Zero) }
    val bounds = remember { arrayOf(InputRect.Empty) }
    val windowLoc = remember { IntArray(2) }
    // Read only inside graphicsLayer, so pointer motion triggers neither recomposition nor layout.
    val pointer = remember { mutableStateOf(Offset.Unspecified) }
    // Show a crisp built-in arrow cursor immediately until X11/Wayland publishes its first sprite.
    val fallbackCursor = remember { PointerImage(createDefaultCursorBitmap(), 2, 2) }
    var image by remember { mutableStateOf<PointerImage?>(fallbackCursor) }
    val density = LocalDensity.current

    LaunchedEffect(fallbackCursor) { link.publishImage(fallbackCursor) }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    // Retry channel mapping until `:core` finishes exposing the shared input ring.
    LaunchedEffect(Unit) {
        while (!DesktopSession.channelReady) {
            DesktopSession.ensureChannelAsync()
            delay(500)
        }
    }
    // Primary input path: capture hardware mouse (hover, left/right/middle/side clicks, scroll)
    // and Bluetooth/USB keyboard directly at Android's Window.Callback before SpatialView or
    // Compose focus traversal can drop or hijack events.
    val hookActive =
        rememberDesktopWindowInputHook(
            guestWindow = 0,
            desktopWidth = desktopWidth,
            desktopHeight = desktopHeight,
            boundsProvider = { bounds[0] },
            pausedProvider = { ViewportUiState.dialogOpen.value },
            composeFocus = focus,
            onLocalMove = { x, y, w, h ->
                pointer.value = Offset(x, y)
                link.onMove?.invoke(x, y, w, h)
            },
            onLocalHide = {
                pointer.value = Offset.Unspecified
                link.onHide?.invoke()
            },
            onPointerActivity = { ViewportUiState.notePointerActivity(SystemClock.uptimeMillis()) },
        )
    // Joystick motion and the captured pointer arrive at the hosting view, not through Compose.
    GameInputBinding(window = 0)
    // The pointer shape changes rarely; a cheap generation check a few times per second.
    LaunchedEffect(Unit) {
        val pixels = IntArray(DisplayNative.CURSOR_MAX * DisplayNative.CURSOR_MAX)
        val meta = IntArray(4)
        var generation = 0
        while (true) {
            val next = DesktopSession.readCursor(generation, pixels, meta)
            if (next != generation && meta[0] > 0 && meta[1] > 0) {
                generation = next
                val shape = PointerImage(Bitmap.createBitmap(pixels, meta[0], meta[1], Bitmap.Config.ARGB_8888), meta[2], meta[3])
                image = shape
                link.publishImage(shape)
            }
            delay(150)
        }
    }

    Box(
        Modifier.fillMaxSize()
            .onSizeChanged { area = it }
            .onGloballyPositioned { coords ->
                hostView.getLocationInWindow(windowLoc)
                val pos = coords.positionInRoot()
                bounds[0] = InputRect(windowLoc[0] + pos.x, windowLoc[1] + pos.y, coords.size.width.toFloat(), coords.size.height.toFloat())
            }
            .focusRequester(focus)
            .focusable()
            .onPreviewKeyEvent { event ->
                if (hookActive) return@onPreviewKeyEvent false
                forwardKeyToGuest(0, event.nativeKeyEvent)
            }
            .pointerInput(desktopWidth, desktopHeight, hookActive) {
                if (hookActive) return@pointerInput
                awaitPointerEventScope {
                    var buttons = 0
                    while (true) {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        val change = event.changes.firstOrNull() ?: continue
                        if (event.type == PointerEventType.Exit) {
                            pointer.value = Offset.Unspecified
                            link.onHide?.invoke()
                            continue
                        }
                        pointer.value = change.position
                        link.onMove?.invoke(change.position.x, change.position.y, size.width, size.height)
                        val (x, y) = DesktopLayout.toDesktop(change.position.x, change.position.y, size.width, size.height, desktopWidth, desktopHeight)
                        DesktopSession.push(DisplayNative.KIND_POINTER_ABS, x, y, 0)
                        if (event.type == PointerEventType.Press) {
                            runCatching { focus.requestFocus() }
                            GameInput.onClick(0)
                        }
                        if (event.type == PointerEventType.Scroll) {
                            // Compose: +y scrolls content up (wheel towards the user). Channel:
                            // +vertical is away from the user, 120 units per detent.
                            val scroll = change.scrollDelta
                            DesktopSession.push(DisplayNative.KIND_SCROLL, (scroll.x * 120).toInt(), (-scroll.y * 120).toInt(), 0)
                        }
                        val now = buttonMask(event, change.type, change.pressed)
                        var changed = now xor buttons
                        while (changed != 0) {
                            val bit = Integer.lowestOneBit(changed)
                            DesktopSession.push(DisplayNative.KIND_BUTTON, bit, 0, if (now and bit != 0) 1 else 0)
                            changed = changed xor bit
                        }
                        buttons = now
                        event.changes.forEach { it.consume() }
                    }
                }
            }
    ) {
        content()
        val current = image
        if (drawOverlay && current != null && area.width > 0) {
            // Desktop pixels to layout pixels: the pointer scales with the desktop.
            val scale = area.width.toFloat() / desktopWidth
            Image(
                bitmap = current.bitmap.asImageBitmap(),
                contentDescription = null,
                modifier =
                    Modifier.size(with(density) { (current.bitmap.width * scale).toDp() }, with(density) { (current.bitmap.height * scale).toDp() })
                        .graphicsLayer {
                            val at = pointer.value
                            if (at == Offset.Unspecified) {
                                alpha = 0f
                            } else {
                                alpha = 1f
                                translationX = at.x - current.xhot * scale
                                translationY = at.y - current.yhot * scale
                            }
                        },
            )
        }
    }
}

/** Android `MotionEvent` button bits for the buttons held in this event. */
private fun buttonMask(event: PointerEvent, type: PointerType, pressed: Boolean): Int {
    if (type != PointerType.Mouse) {
        // Touch, stylus and ray input have one "button": contact.
        return if (pressed) 1 else 0
    }
    val buttons = event.buttons
    var mask = 0
    if (buttons.isPrimaryPressed) mask = mask or 1
    if (buttons.isSecondaryPressed) mask = mask or 2
    if (buttons.isTertiaryPressed) mask = mask or 4
    if (buttons.isBackPressed) mask = mask or 8
    if (buttons.isForwardPressed) mask = mask or 16
    // Some sources (injected events, and pointers the system synthesises from a ray) report a
    // press without any button bit; contact then means the primary button.
    if (mask == 0 && pressed) mask = 1
    return mask
}

/** The window's status line, shown under Developer > Display (unit-tested on the JVM). */
object DesktopText {
    fun title(width: Int, height: Int, backend: String, gpu: String, widthMeters: Float, session: String, output: String): String {
        val parts = mutableListOf("SpatialVBox Desktop", "${width}x$height", if (backend == "SurfaceView") "SurfaceView" else "RenderTexture")
        if (gpu.isNotEmpty()) parts += "GPU $gpu"
        if (widthMeters > 0f) parts += "%.2f m wide".format(widthMeters)
        parts += if (session == "Running") output.ifEmpty { "connecting" } else "desktop ${session.ifEmpty { "off" }.lowercase()}"
        return parts.joinToString(" · ")
    }
}
