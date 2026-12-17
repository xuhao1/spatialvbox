package com.spatialvbox.app.stage0.ui

import android.graphics.PixelFormat
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.viewinterop.AndroidView
import com.pico.spatial.core.ecs.Entity
import com.pico.spatial.core.ecs.VideoComponent
import com.pico.spatial.core.ecs.resource.BlendingMode
import com.pico.spatial.core.ecs.resource.MaterialCullingMode
import com.pico.spatial.core.ecs.resource.MeshResource
import com.pico.spatial.core.ecs.resource.SurfaceRenderTexture
import com.pico.spatial.core.ecs.resource.VideoMaterial
import com.pico.spatial.core.ecs.video.VideoDimensionMode
import com.pico.spatial.ui.foundation.content.SpatialView
import com.pico.spatial.ui.platform.LengthUnit
import com.pico.spatial.ui.platform.LocalPhysicalLengthConverter
import com.spatialvbox.app.stage0.ChartRenderer
import com.spatialvbox.app.stage0.InputLog
import com.spatialvbox.app.stage0.ui.TestChart.HEIGHT
import com.spatialvbox.app.stage0.ui.TestChart.WIDTH

private const val PATH_SRT = "SurfaceRenderTexture"
private const val PATH_SV = "SurfaceView"

/** Records hardware keyboard and pointer events delivered to a Stage 0 window. */
@Composable
private fun InputCapture(window: String, content: @Composable () -> Unit) {
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    Box(
        Modifier.fillMaxSize()
            .focusRequester(focus)
            .focusable()
            .onPreviewKeyEvent {
                InputLog.key(window, it.nativeKeyEvent)
                false
            }
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    var lastMoveMs = 0L
                    while (true) {
                        val event = awaitPointerEvent(PointerEventPass.Initial)
                        val change = event.changes.firstOrNull() ?: continue
                        val moving = event.type == PointerEventType.Move
                        val now = System.currentTimeMillis()
                        // Motion is high rate; keep the log (and the panel) at a couple of Hz.
                        if (moving && now - lastMoveMs < 500) continue
                        if (moving) lastMoveMs = now
                        InputLog.note(
                            "$window pointer ${event.type} type=${change.type} x=${change.position.x.toInt()} " +
                                "y=${change.position.y.toInt()} buttons=${event.buttons} scroll=${change.scrollDelta}"
                        )
                    }
                }
            }
    ) {
        content()
    }
}

/** Owns the entity, material and render texture of the SurfaceRenderTexture path. */
private class SrtScreen {
    val entity = Entity()
    private val material = VideoMaterial(BlendingMode.OPAQUE, VideoDimensionMode.MONO, MaterialCullingMode.BACK)
    private val texture = SurfaceRenderTexture(WIDTH, HEIGHT, 3)
    private val renderer = ChartRenderer(PATH_SRT)
    private val surface = run {
        // toGlobal keeps the texture alive across component swaps; it is closed explicitly in dispose().
        texture.toGlobal()
        material.bindSurfaceRenderTexture(texture)
        texture.acquireSurface()
    }

    init {
        surface?.let { renderer.attach(it, "texture=${WIDTH}x$HEIGHT maxBuffers=3 valid=${texture.valid}") }
            ?: InputLog.note("SurfaceRenderTexture.acquireSurface() returned null (valid=${texture.valid})")
    }

    /** Fits the video plane to the window. The texture stays 1920x1080. */
    fun resize(widthMeters: Float, heightMeters: Float) {
        entity.components.set(VideoComponent(MeshResource.createPlane(widthMeters, heightMeters, 0f), material))
    }

    fun dispose() {
        renderer.detach()
        surface?.release()
        entity.destroy()
        texture.close()
    }
}

/** Path A: 1080p `Surface` from a `SurfaceRenderTexture`, shown by an opaque `VideoMaterial` plane. */
@Composable
fun SurfaceRenderTextureWindow() {
    val converter = LocalPhysicalLengthConverter.current
    val screen = remember { SrtScreen() }
    DisposableEffect(Unit) { onDispose { screen.dispose() } }
    InputCapture(PATH_SRT) {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val widthMeters = converter.dpToLength(maxWidth, LengthUnit.Meters)
            val heightMeters = converter.dpToLength(maxHeight, LengthUnit.Meters)
            LaunchedEffect(widthMeters, heightMeters) { screen.resize(widthMeters, heightMeters) }
            SpatialView(
                modifier = Modifier.fillMaxSize(),
                initial = { content, _ -> content.addEntity(screen.entity) },
            )
        }
    }
}

/** Path B: classic Android `SurfaceView` with a fixed 1080p buffer hosted in the window's activity. */
@Composable
fun SurfaceViewWindow() {
    val renderer = remember { ChartRenderer(PATH_SV) }
    DisposableEffect(Unit) { onDispose { renderer.detach() } }
    InputCapture(PATH_SV) {
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { context ->
                SurfaceView(context).apply {
                    holder.setFixedSize(WIDTH, HEIGHT)
                    // The default SurfaceView buffer on this ROM is RGB_565 (measured), which bands the
                    // grey ramp. Ask for the same 8-bit RGBA layout the render texture uses.
                    holder.setFormat(PixelFormat.RGBA_8888)
                    holder.addCallback(
                        object : SurfaceHolder.Callback {
                            override fun surfaceCreated(holder: SurfaceHolder) = Unit

                            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                                renderer.attach(holder.surface, "holder=${width}x$height format=$format view=${this@apply.width}x${this@apply.height}px")
                            }

                            override fun surfaceDestroyed(holder: SurfaceHolder) = renderer.detach()
                        }
                    )
                    // Raw view-level events, including relative motion once the pointer is captured.
                    isFocusableInTouchMode = true
                    setOnGenericMotionListener { _, event ->
                        InputLog.motion(PATH_SV, event)
                        false
                    }
                    setOnCapturedPointerListener { _, event ->
                        InputLog.motion(PATH_SV, event, captured = true)
                        true
                    }
                    setOnClickListener {
                        requestPointerCapture()
                        InputLog.note("$PATH_SV requestPointerCapture() → hasPointerCapture=${hasPointerCapture()}")
                    }
                }
            },
        )
    }
}
