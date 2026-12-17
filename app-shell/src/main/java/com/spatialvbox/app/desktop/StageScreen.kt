package com.spatialvbox.app.desktop

import android.content.Context
import android.graphics.Bitmap
import android.util.Log
import androidx.compose.foundation.focusable
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.pico.spatial.core.container.SpatialViewContent
import com.pico.spatial.core.ecs.AccessibilityComponent
import com.pico.spatial.core.ecs.AnchorComponent
import com.pico.spatial.core.ecs.BoundingBox
import com.pico.spatial.core.ecs.CollisionComponent
import com.pico.spatial.core.ecs.Entity
import com.pico.spatial.core.ecs.InteractableComponent
import com.pico.spatial.core.ecs.ModelComponent
import com.pico.spatial.core.ecs.TransformComponent
import com.pico.spatial.core.ecs.ViewCoordinateSpace
import com.pico.spatial.core.ecs.anchor.AnchorTarget
import com.pico.spatial.core.ecs.resource.BlendingMode
import com.pico.spatial.core.ecs.resource.MeshModel
import com.pico.spatial.core.ecs.resource.MeshResource
import com.pico.spatial.core.ecs.resource.PhysicsMaterialResource
import com.pico.spatial.core.ecs.resource.ShapeResource
import com.pico.spatial.core.ecs.resource.TextureResource
import com.pico.spatial.core.ecs.resource.UnlitMaterial
import com.pico.spatial.core.math.Color4
import com.pico.spatial.core.math.Quat
import com.pico.spatial.core.math.Vector2
import com.pico.spatial.core.math.Vector3
import com.pico.spatial.core.ecs.AttachmentPanelComponent
import com.pico.spatial.tracking.DataProvider
import com.pico.spatial.tracking.hmd.HMDTrackingProvider
import com.pico.spatial.ui.foundation.content.SpatialView
import com.pico.spatial.ui.foundation.content.panelSize
import com.pico.spatial.ui.foundation.content.setAccessibilityActions
import com.pico.spatial.ui.foundation.gesture.SpatialPointerInfo
import com.pico.spatial.ui.foundation.gesture.TargetEntity
import com.pico.spatial.ui.foundation.gesture.detectSpatialPointerEvent
import com.pico.spatial.ui.platform.LengthUnit
import com.pico.spatial.ui.platform.LocalPhysicalLengthConverter
import com.pico.spatial.ui.platform.LocalSpatialContainerRecenterManager
import com.pico.spatial.ui.platform.SpatialContainerRecenterListener
import com.pico.spatial.ui.platform.containers.OpenStageResult
import com.pico.spatial.ui.platform.containers.StageStyle
import com.pico.spatial.ui.platform.containers.closeStage
import com.pico.spatial.ui.platform.containers.openStage
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.ui.model.ControlDockEdge
import com.spatialvbox.app.ui.model.StageComfort
import com.spatialvbox.app.ui.model.StageComfortModel
import com.spatialvbox.app.ui.stage.StageComfortStore
import com.spatialvbox.app.ui.stage.StageControlPanel
import com.spatialvbox.app.ui.viewport.ViewportPrefs
import com.spatialvbox.display.DisplayNative
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.sin
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import org.json.JSONObject

/**
 * Full Space "curved multi-screen" mode.
 *
 * Entering the Stage moves outputs, nothing else: the main desktop window and the Linux windows
 * unplug their `Surface`s, the Stage plugs in its own, and the X server / Wayland compositor and
 * every program keep running in `:core` throughout. Leaving does the reverse.
 */
object StageDesktop {
    const val STAGE_ID = "DesktopStage"
    private const val TAG = "SVBoxUi"

    private val state = MutableStateFlow(false)
    private val message = MutableStateFlow("")
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)

    /** True from the moment the Stage is requested until it is closed. */
    val active: StateFlow<Boolean> = state

    /** Outcome of the last enter / leave, for the control panel. */
    val status: StateFlow<String> = message

    /** Whether extra Linux windows are shown as side screens. */
    val sideScreens = MutableStateFlow(true)

    /**
     * Keep the screens upright whatever the head's tilt when the Stage opens (the default).
     * Off, they take the head's full orientation: only useful for captures on a headset that is
     * lying on a desk at some angle.
     */
    val levelToHorizon = MutableStateFlow(true)

    /** Diagnostic: coloured balls around the Stage's origin (debug control socket only). */
    val probe = MutableStateFlow(false)

    /** Diagnostic: flat panels instead of curved ones (debug control socket only). */
    val flatScreens = MutableStateFlow(false)

    /** What the scene currently shows, for the control panel and for tooling. */
    val scene = MutableStateFlow("")

    /** The desktop window was open when the Stage was entered, so leaving opens it again. */
    @Volatile private var reopenWindow = false
    @Volatile private var composed = false

    fun enter(context: Context, immersive: Boolean = false) {
        if (state.value) return
        val app = context.applicationContext
        state.value = true
        message.value = "opening"
        reopenWindow = DesktopSession.windowOpen
        scope.launch {
            // Planar screens go first: one output has one Surface.
            if (reopenWindow) DesktopSession.closeWindow(app)
            CoreClient.snapshot.value?.let { LinuxWindows.sync(app, it.stage3, suspended = true) }
            val style = if (immersive) StageStyle.Full else StageStyle.Mixed
            val result = runCatching { app.openStage(STAGE_ID, style) }
            val outcome = result.getOrNull()
            if (outcome is OpenStageResult.Allowed) {
                message.value = "open (${style.name})"
                Log.i(TAG, "stage opened, style ${style.name}")
            } else {
                val why =
                    when (outcome) {
                        is OpenStageResult.NotAllowed -> "the system did not allow Full Space"
                        is OpenStageResult.Error -> "error ${outcome.code}: ${outcome.reason}"
                        else -> result.exceptionOrNull()?.message ?: "unknown result"
                    }
                Log.w(TAG, "stage not opened: $why")
                message.value = "not opened: $why"
                restore(app)
            }
        }
    }

    fun leave(context: Context) {
        if (!state.value) return
        val app = context.applicationContext
        scope.launch {
            runCatching { closeStage() }.onFailure { Log.w(TAG, "closeStage failed", it) }
            message.value = "closed"
            restore(app)
        }
    }

    /** The Stage's content entered or left the composition (the system can close a Stage too). */
    internal fun onComposed(context: Context, now: Boolean) {
        val was = composed
        composed = now
        if (was && !now && state.value) {
            message.value = "closed by the system"
            restore(context.applicationContext)
        }
    }

    private fun restore(app: Context) {
        if (!state.value) return
        state.value = false
        scene.value = ""
        if (reopenWindow) {
            reopenWindow = false
            val desktop = CoreClient.snapshot.value?.desktop
            DesktopSession.openWindow(app, desktop?.width ?: 1920, desktop?.height ?: 1080)
        }
    }
}

/** One screen the Stage should show. */
private data class ScreenSpec(val window: Int, val width: Int, val height: Int, val title: String, val side: Int)

private class StageCursorBitmap(val bitmap: Bitmap, val xhot: Int, val yhot: Int, val blank: Boolean = false)

/**
 * 3D pointer sprite floating just in front of the primary curved (or flat) screen in Stage mode,
 * keeping a constant 1-entity footprint and releasing its GPU texture and material on dispose.
 */
private class StagePointerEntity {
    val entity = Entity().apply { enabled = false }
    private val material =
        UnlitMaterial.create(BlendingMode.TRANSPARENT).apply {
            setDepthWrite(false)
            setApplyToneMapping(false)
        }
    private var texture: TextureResource? = null
    private var image: StageCursorBitmap? = null
    private var meshKey: Triple<Int, Float, Float>? = null
    private var lastDesktopX = -1
    private var lastDesktopY = -1

    fun setImage(next: StageCursorBitmap, arc: StageLayout.Arc?, desktopWidth: Int, desktopHeight: Int) {
        image = next
        if (next.blank) {
            entity.enabled = false
            return
        }
        val created = runCatching { TextureResource.create(next.bitmap) }.getOrNull() ?: return
        material.setBaseColorTexture(created)
        texture?.close()
        texture = created
        meshKey = null
        if (arc != null && desktopWidth > 0 && desktopHeight > 0) {
            rescale(arc, desktopWidth, desktopHeight)
            if (lastDesktopX >= 0 && lastDesktopY >= 0) {
                moveTo(lastDesktopX, lastDesktopY, desktopWidth, desktopHeight, arc, StageDesktop.flatScreens.value)
            }
        }
    }

    fun rescale(arc: StageLayout.Arc, desktopWidth: Int, desktopHeight: Int) {
        val current = image ?: return
        if (current.blank || desktopWidth <= 0 || desktopHeight <= 0) return
        val wM = current.bitmap.width * (arc.arcLength / desktopWidth.toFloat())
        val hM = current.bitmap.height * (arc.height / desktopHeight.toFloat())
        val key = Triple(System.identityHashCode(current.bitmap), wM, hM)
        if (meshKey == key || wM <= 0f || hM <= 0f) return
        meshKey = key
        entity.components.set(ModelComponent(MeshResource.createPlane(wM, hM, 0f), material))
    }

    fun moveTo(desktopX: Int, desktopY: Int, desktopWidth: Int, desktopHeight: Int, arc: StageLayout.Arc, flat: Boolean) {
        lastDesktopX = desktopX
        lastDesktopY = desktopY
        val current = image ?: return
        if (current.blank || desktopWidth <= 0 || desktopHeight <= 0) {
            if (entity.enabled) entity.enabled = false
            return
        }
        rescale(arc, desktopWidth, desktopHeight)
        val pose =
            StageLayout.cursorPose(
                desktopX = desktopX.toFloat(),
                desktopY = desktopY.toFloat(),
                desktopWidth = desktopWidth,
                desktopHeight = desktopHeight,
                arc = arc,
                centerOffsetPxX = current.bitmap.width / 2f - current.xhot,
                centerOffsetPxY = current.bitmap.height / 2f - current.yhot,
                flat = flat,
            )
        entity.components.get<TransformComponent>()?.let { transform ->
            transform.position = Vector3(pose.x, pose.y, pose.z)
            transform.quaternion = Quat(0f, sin(pose.yawRad / 2f), 0f, cos(pose.yawRad / 2f))
        }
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
 * The Stage's entities: a head anchor, a root, one entity per screen and the two control-panel
 * attachments (one shaped for the sides, one for top and bottom; only one is enabled). Screens
 * are created and disposed only when the set of screens or a screen's resolution changes, so
 * the entity count is constant while the Stage is shown (checked with scene-inspector);
 * everything is released explicitly. Comfort settings (distance, size, height) and the panel's
 * dock edge only replace a mesh or move the panel: no output is ever re-attached for them.
 */
private class StageScene {
    private class Shown(val spec: ScreenSpec, val arc: StageLayout.Arc, val screen: OutputScreen)

    /**
     * Parent entity in the SpatialView. Normally stays at the view origin while [root] is placed
     * directly at the HMD's Stage-space eye pose (converted via [convertPositionFrom]). Only if
     * `HMDTrackingProvider` yields no pose does it fall back to a one-shot camera [AnchorComponent].
     */
    private val stageOrigin = Entity()
    /** Child of [stageOrigin] at the user's eye height, levelled to the horizon by default. */
    val root = Entity().apply { enabled = false }
    private val shown = ArrayList<Shown>()
    private var content: SpatialViewContent? = null
    private var placed = false
    /** Texture coordinates of the engine's own plane, so a custom mesh shows the image upright. */
    private val uv by lazy { probePlaneUv() }
    private var buttons = 0
    /** Comfort settings the shown screens were last fitted to, and the main screen's arc. */
    private var fitted: StageComfort? = null
    private var mainArc: StageLayout.Arc? = null
    private var mainSize: Pair<Int, Int> = 1920 to 1080
    private val pointerEntity = StagePointerEntity()
    private var panelVertical: Entity? = null
    private var panelHorizontal: Entity? = null
    private var panelPlaced: Any? = null

    fun bind(content: SpatialViewContent) {
        this.content = content
        root.addChild(pointerEntity.entity)
        stageOrigin.addChild(root)
        content.addEntity(stageOrigin)
        if (StageDesktop.probe.value) addProbe(content)
    }

    fun setCursorImage(image: StageCursorBitmap) {
        pointerEntity.setImage(image, mainArc, mainSize.first, mainSize.second)
    }

    fun moveCursor(desktopX: Int, desktopY: Int) {
        val arc = mainArc ?: return
        pointerEntity.moveTo(desktopX, desktopY, mainSize.first, mainSize.second, arc, StageDesktop.flatScreens.value)
    }

    fun hideCursor() {
        pointerEntity.hide()
    }

    /**
     * Remembers the two control-panel attachments. They join the scene as children of the root
     * once the screens are placed ([adoptPanels]), so they stand with the screens wherever the
     * head anchor put them: the anchor's pose is applied by the system and is not something this
     * process can add to a transform itself.
     */
    fun bindPanels(vertical: Entity?, horizontal: Entity?) {
        panelVertical = vertical
        panelHorizontal = horizontal
    }

    /**
     * Adds the panel attachments under the root, after the root became visible. An attachment
     * that enters the scene under a disabled parent was found not to be drawn at all (PICO
     * emulator 6.3.0), so they are never added earlier and never disabled: the shape that is not
     * docked is parked out of sight and has no content.
     */
    private fun adoptPanels() {
        if (panelsAdopted || !placed) return
        panelsAdopted = true
        panelVertical?.let { root.addChild(it) }
        panelHorizontal?.let { root.addChild(it) }
    }

    private var panelsAdopted = false
    private var panelRequest: Triple<ControlDockEdge, Pair<Float, Float>, Pair<Float, Float>>? = null

    /**
     * Docks the control panel to an edge of the main screen. Only the panel entity's transform
     * changes (and which of the two shapes is the docked one); screens and outputs are untouched.
     * `halfVertical` / `halfHorizontal` are half the size, in metres, of the two panel shapes.
     */
    fun placePanel(edge: ControlDockEdge, halfVertical: Pair<Float, Float>, halfHorizontal: Pair<Float, Float>) {
        panelRequest = Triple(edge, halfVertical, halfHorizontal)
        val arc = mainArc ?: return
        if (!placed) return
        adoptPanels()
        val key = listOf(edge, arc, halfVertical, halfHorizontal)
        if (panelPlaced == key) return
        panelPlaced = key
        val (halfWidth, halfHeight) = if (edge.vertical) halfVertical else halfHorizontal
        // The panel grows with the distance, so its buttons look the same size at any distance.
        val scale = StageComfortModel.panelScale(arc)
        val pose = StageComfortModel.panelPose(edge, arc, halfWidth * scale, halfHeight * scale)
        val panel = if (edge.vertical) panelVertical else panelHorizontal
        park(if (edge.vertical) panelHorizontal else panelVertical)
        panel ?: return
        val yaw = Math.toRadians(pose.yawDeg.toDouble()).toFloat() / 2f
        val pitch = Math.toRadians(pose.pitchDeg.toDouble()).toFloat() / 2f
        panel.components.get<TransformComponent>()?.let { transform ->
            transform.position = Vector3(pose.x, pose.y, pose.z)
            // Turn towards the user about the vertical axis, then lean about the panel's own X.
            transform.quaternion = Quat(0f, sin(yaw), 0f, cos(yaw)).times(Quat(sin(pitch), 0f, 0f, cos(pitch)))
            transform.scaleVector = Vector3(scale, scale, scale)
        }
        Log.i(TAG, "stage panel docked ${edge.name}: %.2f %.2f %.2f, yaw %.0f°, pitch %.0f°".format(pose.x, pose.y, pose.z, pose.yawDeg, pose.pitchDeg))
    }

    /** Moves the panel shape that is not docked out of sight (it stays enabled, see [adoptPanels]). */
    private fun park(panel: Entity?) {
        panel?.components?.get<TransformComponent>()?.position = Vector3(0f, PARKED_Y_M, 0f)
    }

    /** Docks the panel with the last request, once the screens have been placed. */
    fun refreshPanel() {
        panelRequest?.let { placePanel(it.first, it.second, it.third) }
    }

    /**
     * Diagnostic (debug control socket only): coloured balls on a grid around the Stage's
     * origin, so a capture shows where the camera of a headset nobody wears is looking. Red
     * grows with the direction (0 = ahead, clockwise in 45 degree steps), green with the height
     * (-1, 0, 1, 2 m), and blue falls with the direction.
     */
    private fun addProbe(content: SpatialViewContent) {
        val mesh = MeshResource.createSphere(0.12f)
        for (direction in 0 until 8) {
            for (level in 0 until 4) {
                val material = UnlitMaterial.create(BlendingMode.OPAQUE)
                material.setBaseColor(Color4(direction / 7f, level / 3f, 1f - direction / 7f, 1f))
                material.setApplyToneMapping(false)
                val angle = direction * (Math.PI / 4).toFloat()
                val ball = Entity()
                ball.components.set(ModelComponent(mesh, material))
                ball.components.get<TransformComponent>()?.position = Vector3(1.5f * sin(angle), level - 1f, -1.5f * cos(angle))
                content.addEntity(ball)
                probe += ball
            }
        }
        Log.i(TAG, "stage probe: ${probe.size} balls at 1.5 m, heights -1..2 m")
    }

    private val probe = ArrayList<Entity>()

    /**
     * Places the screen cylinder at the HMD's Stage-space eye pose. With [level] true, head pitch
     * and roll are cancelled so the cylinder stands upright facing the user's horizontal gaze.
     * Safe to call again on recenter without hiding or recreating screens.
     */
    fun placeAtHmd(position: Vector3, rotation: Quat, level: Boolean) {
        if (stageOrigin.components.has(AnchorComponent::class.java)) {
            stageOrigin.components.remove(AnchorComponent::class.java)
        }
        val stageRot =
            if (level) {
                val yaw = StageLayout.horizontalYaw(rotation.x, rotation.y, rotation.z, rotation.w)
                Quat(0f, sin(yaw / 2f), 0f, cos(yaw / 2f))
            } else {
                rotation
            }
        val localPos = runCatching { stageOrigin.convertPositionFrom(position, null) }.getOrDefault(position)
        val localRot = runCatching { stageOrigin.convertRotationFrom(stageRot, null) }.getOrDefault(stageRot)
        root.components.get<TransformComponent>()?.let { transform ->
            transform.position = localPos
            transform.quaternion = localRot
        }
        placed = true
        root.enabled = true
        Log.i(
            TAG,
            "stage placed: hmd at %.2f %.2f %.2f -> root %.2f %.2f %.2f, yaw %.0f deg, %s".format(
                position.x, position.y, position.z, localPos.x, localPos.y, localPos.z,
                Math.toDegrees(StageLayout.horizontalYaw(rotation.x, rotation.y, rotation.z, rotation.w).toDouble()),
                if (level) "levelled" else "as the head is tilted",
            ),
        )
    }

    /**
     * Fallback when `HMDTrackingProvider` does not yield a pose: tether [stageOrigin] to the
     * system camera target once and keep [root] at `(0, 0, 0)` relative to the camera. Never add
     * an eye-height offset under a camera anchor — the anchor itself is already at eye height.
     */
    fun placeWithCameraAnchor(reason: String) {
        stageOrigin.components.set(AnchorComponent(AnchorTarget.createCameraTarget(), AnchorComponent.TrackingMode.ONCE))
        root.components.get<TransformComponent>()?.let { transform ->
            transform.position = Vector3.ZERO
            transform.quaternion = Quat.identity()
        }
        placed = true
        root.enabled = true
        Log.i(TAG, "stage placed: camera anchor fallback ($reason), root at 0.00 0.00 0.00")
    }

    fun owns(entity: Entity?): Boolean = entity != null && shown.any { it.screen.entity == entity }

    fun apply(wanted: List<ScreenSpec>, comfort: StageComfort) {
        val content = content ?: return
        val sameScreens = shown.map { it.spec.copy(title = "") } == wanted.map { it.copy(title = "") }
        if (sameScreens && fitted == comfort) return
        val main = wanted.firstOrNull { it.side == 0 }
        val mainArc = StageComfortModel.mainArc(main?.width ?: 1920, main?.height ?: 1080, comfort)
        fun arcOf(spec: ScreenSpec) = if (spec.side == 0) mainArc else StageLayout.sideArc(spec.side, mainArc, spec.width, spec.height)
        val keep = ArrayList<Shown>()
        for (old in shown) {
            if (wanted.any { it.copy(title = "") == old.spec.copy(title = "") }) {
                // Same output, possibly a new distance, size or height: only the mesh and the
                // hit shape are replaced. The texture and its Surface stay attached.
                val arc = arcOf(old.spec)
                if (arc != old.arc) fit(old.screen, old.spec, arc)
                keep += Shown(old.spec, arc, old.screen)
            } else {
                old.screen.dispose()
            }
        }
        for (spec in wanted) {
            if (keep.any { it.spec.copy(title = "") == spec.copy(title = "") }) continue
            val arc = arcOf(spec)
            val screen = OutputScreen(spec.window, spec.width, spec.height, cullBackFaces = false)
            fit(screen, spec, arc)
            root.addChild(screen.entity)
            runCatching { publishActions(content, screen.entity, spec) }.onFailure { Log.w(TAG, "screen ${spec.window}: accessibility actions unavailable", it) }
            keep += Shown(spec, arc, screen)
            Log.i(TAG, "stage screen ${spec.window}: ${spec.width}x${spec.height} on %.0f deg, %.2f m tall".format(arc.degrees, arc.height))
        }
        shown.clear()
        shown.addAll(keep)
        fitted = comfort
        this.mainArc = mainArc
        this.mainSize = (main?.width ?: 1920) to (main?.height ?: 1080)
        pointerEntity.rescale(mainArc, mainSize.first, mainSize.second)
        // Anchor, root, cursor, one per screen, and the two control-panel attachments.
        StageDesktop.scene.value = shown.joinToString { "window ${it.spec.window} ${it.spec.width}x${it.spec.height} on %.0f°".format(it.arc.degrees) } + " · ${5 + shown.size} entities"
    }

    /** Gives a screen the mesh of its arc, and the same surface as the hit target of rays and pinches. */
    private fun fit(screen: OutputScreen, spec: ScreenSpec, arc: StageLayout.Arc) {
        val mesh =
            if (StageDesktop.flatScreens.value) {
                // Diagnostic: a flat panel as wide as the arc's chord, at the arc's distance.
                screen.entity.components.get<TransformComponent>()?.position =
                    Vector3(arc.radius * sin(arc.centerAngle), arc.centerHeight, -arc.radius * cos(arc.centerAngle))
                screen.setMesh("flat" to arc) { MeshResource.createPlane(2f * arc.radius * sin(arc.halfAngle), arc.height, 0f) }
            } else {
                screen.setMesh(arc) { curvedMesh(arc, "svbox-screen-${spec.window}") }
            }
        mesh?.let { Log.i(TAG, "screen ${spec.window} mesh: ${it.getVertexCount()} vertices, ${it.getTriangleCount()} triangles, uv=${it.hasUv0()}, normals=${it.hasNormals()}, bounds ${it.getBoundingBox()}") }
        if (mesh != null) {
            runCatching {
                screen.entity.components.set(InteractableComponent())
                screen.entity.components.set(CollisionComponent(collisionShape = listOf(ShapeResource.createStaticMesh(mesh)), physicsMaterial = PhysicsMaterialResource()))
            }.onFailure { Log.w(TAG, "screen ${spec.window}: no collision shape, pointer input is off", it) }
        }
    }

    /**
     * Publishes the screen's actions under the semantic id of its position. The three ids are
     * literals so the accessibility contract can list them from source.
     */
    private fun publishActions(content: SpatialViewContent, entity: Entity, spec: ScreenSpec) {
        val focus = {
            if (spec.window != 0) OutputLinks.request("window_activate", JSONObject().put("window", spec.window))
            true
        }
        val leave = listOf(CustomAccessibilityAction("Leave Stage") { StageActions.leave(); true })
        entity.components.set(AccessibilityComponent(label = spec.title.ifEmpty { "Linux screen" }, value = "${spec.width}x${spec.height}").apply { isAccessibilityElement = true })
        when (spec.side) {
            0 ->
                content.setAccessibilityActions(entity, "stage.screen.main") {
                    onClick(label = "Give keyboard focus", action = focus)
                    customActions = leave
                }
            1 ->
                content.setAccessibilityActions(entity, "stage.screen.right") {
                    onClick(label = "Give keyboard focus", action = focus)
                    customActions = leave
                }
            else ->
                content.setAccessibilityActions(entity, "stage.screen.left") {
                    onClick(label = "Give keyboard focus", action = focus)
                    customActions = leave
                }
        }
    }

    /** A ray or pinch on a screen becomes a pointer position and button state of that window. */
    fun onPointer(infos: List<SpatialPointerInfo>, onMainCursor: (Int, Int) -> Unit = { _, _ -> }) {
        val content = content ?: return
        val info = infos.firstOrNull() ?: return
        val target = shown.firstOrNull { it.screen.entity == info.targetedEntity } ?: return
        val hit = content.convertPosition(Vector3(info.x, info.y, info.z), ViewCoordinateSpace.Local, content.localSpatialCoordinateSpace)
        // The cylinder is defined around the root entity, which stands at the user's eye pose.
        val at = root.convertPositionFrom(hit, stageOrigin)
        val pixel = StageLayout.toPixel(at.x, at.y, at.z, target.arc, target.spec.width, target.spec.height) ?: return
        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
        DesktopSession.pushTo(target.spec.window, DisplayNative.KIND_POINTER_ABS, pixel.first, pixel.second, 0)
        if (target.spec.window == 0) {
            moveCursor(pixel.first, pixel.second)
            onMainCursor(pixel.first, pixel.second)
        }
        val now = if (info.pressed) 1 else 0
        if (now != buttons) {
            if (now == 1) GameInput.onClick(target.spec.window)
            buttons = now
            DesktopSession.pushTo(target.spec.window, DisplayNative.KIND_BUTTON, 1, 0, now)
        }
    }

    fun dispose() {
        shown.forEach { it.screen.dispose() }
        shown.clear()
        // Screens detach asynchronously and destroy their own entities; the root and anchor go last.
        DesktopSession.runOrdered {
            DesktopSession.runOnMain {
                probe.forEach { it.destroy() }
                probe.clear()
                pointerEntity.dispose()
                // The attachment entities belong to the view; they go with its content.
                panelVertical = null
                panelHorizontal = null
                root.destroy()
                stageOrigin.destroy()
            }
        }
    }

    private fun curvedMesh(arc: StageLayout.Arc, name: String): MeshResource {
        val geometry = StageLayout.curved(arc, topV = uv.first, rightU = uv.second)
        val positions = ArrayList<Vector3>(geometry.vertexCount)
        val normals = ArrayList<Vector3>(geometry.vertexCount)
        val uvs = ArrayList<Vector2>(geometry.vertexCount)
        var minX = Float.MAX_VALUE
        var maxX = -Float.MAX_VALUE
        var minZ = Float.MAX_VALUE
        var maxZ = -Float.MAX_VALUE
        for (vertex in 0 until geometry.vertexCount) {
            val x = geometry.positions[vertex * 3]
            val z = geometry.positions[vertex * 3 + 2]
            positions += Vector3(x, geometry.positions[vertex * 3 + 1], z)
            normals += Vector3(geometry.normals[vertex * 3], geometry.normals[vertex * 3 + 1], geometry.normals[vertex * 3 + 2])
            uvs += Vector2(geometry.uvs[vertex * 2], geometry.uvs[vertex * 2 + 1])
            minX = minOf(minX, x)
            maxX = maxOf(maxX, x)
            minZ = minOf(minZ, z)
            maxZ = maxOf(maxZ, z)
        }
        val model = MeshModel(positions = positions, triangleIndices = geometry.indices.toList(), normals = normals, uv0 = uvs)
        val bounds =
            BoundingBox(
                Vector3((minX + maxX) / 2f, arc.centerHeight, (minZ + maxZ) / 2f),
                Vector3((maxX - minX) / 2f, arc.height / 2f, (maxZ - minZ) / 2f + 0.001f),
            )
        return MeshResource.createWithMeshModel(model, bounds, name)
    }

    /** (v of the top row, u of the right column) of `MeshResource.createPlane`. */
    private fun probePlaneUv(): Pair<Float, Float> =
        runCatching {
            val plane = MeshResource.createPlane(1f, 1f, 0f)
            val positions = plane.getPositions() ?: error("the plane has no positions")
            val uv = plane.getUv0() ?: error("the plane has no texture coordinates")
            var top = 0
            var right = 0
            for (vertex in 0 until positions.size / 3) {
                if (positions[vertex * 3 + 1] > positions[top * 3 + 1]) top = vertex
                if (positions[vertex * 3] > positions[right * 3]) right = vertex
            }
            val result = (if (uv[top * 2 + 1] >= 0.5f) 1f else 0f) to (if (uv[right * 2] >= 0.5f) 1f else 0f)
            plane.close()
            Log.i(TAG, "engine plane: top row v=${result.first}, right column u=${result.second}")
            result
        }.getOrElse {
            Log.w(TAG, "cannot read the engine plane's texture coordinates, assuming v=0 at the top", it)
            0f to 1f
        }

    private companion object {
        const val TAG = "SVBoxUi"
        /** Where an unused panel shape waits: far below the floor, out of sight and out of reach. */
        const val PARKED_Y_M = -100f
    }
}

/** Lets entity actions and the control panel reach the Stage without holding a `Context`. */
internal object StageActions {
    @Volatile var leave: () -> Unit = {}
    @Volatile var recenter: () -> Unit = {}
}

/** Content of the `DesktopStage` container. */
@Composable
fun DesktopStageContent() {
    val snapshot by CoreClient.snapshot.collectAsState()
    val sideScreens by StageDesktop.sideScreens.collectAsState()
    val context = LocalContext.current
    val scene = remember { StageScene() }
    val comfort by StageComfortStore.comfort.collectAsState()
    val dockEdge by StageComfortStore.dockEdge.collectAsState()
    var recenterNonce by remember { mutableIntStateOf(0) }
    val recenterManager = LocalSpatialContainerRecenterManager.current
    // The control panel is two attachments of fixed size: a tall one for the sides and a wide
    // one for top and bottom. Half their physical size places them a set gap off the screen.
    val converter = LocalPhysicalLengthConverter.current
    val verticalPanel = panelSize(PANEL_VERTICAL_DP.first.dp, PANEL_VERTICAL_DP.second.dp)
    val horizontalPanel = panelSize(PANEL_HORIZONTAL_DP.first.dp, PANEL_HORIZONTAL_DP.second.dp)
    val halfVertical = converter.dpToLength((PANEL_VERTICAL_DP.first / 2).dp, LengthUnit.Meters) to converter.dpToLength((PANEL_VERTICAL_DP.second / 2).dp, LengthUnit.Meters)
    val halfHorizontal = converter.dpToLength((PANEL_HORIZONTAL_DP.first / 2).dp, LengthUnit.Meters) to converter.dpToLength((PANEL_HORIZONTAL_DP.second / 2).dp, LengthUnit.Meters)
    val focus = remember { FocusRequester() }

    DisposableEffect(Unit) {
        CoreClient.attach()
        ViewportPrefs.ensure(context)
        StageActions.leave = { StageDesktop.leave(context) }
        StageActions.recenter = { recenterNonce++ }
        StageDesktop.onComposed(context, true)
        onDispose {
            scene.dispose()
            StageActions.leave = {}
            StageActions.recenter = {}
            StageDesktop.onComposed(context, false)
            CoreClient.detach()
        }
    }
    DisposableEffect(recenterManager) {
        val listener =
            object : SpatialContainerRecenterListener {
                override fun onRecenter() {
                    recenterNonce++
                }
            }
        runCatching { recenterManager.register(listener) }
        onDispose { runCatching { recenterManager.unregister(listener) } }
    }
    val desktop = snapshot?.desktop
    val desktopWidth = desktop?.width ?: 1920
    val desktopHeight = desktop?.height ?: 1080
    val fallbackCursor = remember { StageCursorBitmap(createDefaultCursorBitmap(), 2, 2) }

    LaunchedEffect(scene, fallbackCursor) { scene.setCursorImage(fallbackCursor) }
    LaunchedEffect(Unit) { runCatching { focus.requestFocus() } }
    LaunchedEffect(Unit) {
        while (!DesktopSession.channelReady) {
            DesktopSession.ensureChannelAsync()
            delay(500)
        }
    }
    LaunchedEffect(scene) {
        val pixels = IntArray(DisplayNative.CURSOR_MAX * DisplayNative.CURSOR_MAX)
        val meta = IntArray(4)
        var generation = 0
        while (true) {
            val next = DesktopSession.readCursor(generation, pixels, meta)
            if (next != generation && meta[0] > 0 && meta[1] > 0) {
                generation = next
                val blank = meta[0] == 1 && meta[1] == 1 && (pixels[0] ushr 24) == 0
                val shape =
                    StageCursorBitmap(
                        bitmap = Bitmap.createBitmap(pixels, meta[0], meta[1], Bitmap.Config.ARGB_8888),
                        xhot = meta[2],
                        yhot = meta[3],
                        blank = blank,
                    )
                scene.setCursorImage(shape)
            }
            delay(150)
        }
    }

    val (hookActive, stagePointer) =
        rememberStageWindowInputHook(
            desktopWidth = desktopWidth,
            desktopHeight = desktopHeight,
            composeFocus = focus,
            onCursorMove = { x, y -> scene.moveCursor(x, y) },
        )
    GameInputBinding(
        window = 0,
        onRelativeMove = { dx, dy ->
            // When the user locks mouse/trackpad manually (without the guest locking the pointer),
            // move the 3D cursor in lockstep with the Wayland unlocked cursor.
            if ((DesktopSession.pointerLock() and 0xffffffffL) == 0L) {
                stagePointer.moveRelative(dx.toFloat(), dy.toFloat(), desktopWidth, desktopHeight, emit = false)
                scene.moveCursor(stagePointer.currentX, stagePointer.currentY)
            } else {
                scene.hideCursor()
            }
        },
    )
    // Sample the live HMD pose in Stage space once on entry (and on recenter) so the curved
    // screen sits at eye height and is levelled to the horizon. Falls back to a one-shot camera
    // anchor at zero local offset if HMD tracking is unavailable.
    LaunchedEffect(scene, recenterNonce) {
        val level = StageDesktop.levelToHorizon.value
        val provider = runCatching { HMDTrackingProvider() }.getOrNull()
        if (provider == null) {
            scene.placeWithCameraAnchor("provider unavailable")
            scene.refreshPanel()
            return@LaunchedEffect
        }
        try {
            provider.start()
            var placedY: Float? = null
            var abortReason: String? = null
            for (attempt in 0 until 48) {
                val support = provider.supportState
                if (support == DataProvider.SupportState.DEVICE_NOT_SUPPORTED || support == DataProvider.SupportState.WITHOUT_PERMISSION) {
                    abortReason = support.name
                    break
                }
                val pose = provider.latestData.hmdPose
                val valid = provider.state == DataProvider.State.STARTED && (pose.position != Vector3.ZERO || abs(pose.rotation.w) < 0.99999f)
                if (valid) {
                    scene.placeAtHmd(pose.position, pose.rotation, level)
                    scene.refreshPanel()
                    placedY = pose.position.y
                    break
                }
                delay(25)
            }
            val initialY = placedY
            if (initialY == null) {
                scene.placeWithCameraAnchor(abortReason ?: "no HMD pose (${provider.supportState.name})")
                scene.refreshPanel()
            } else {
                // After a warm resume or system recenter, PICO's HMD reference frame can settle
                // ~800 ms later with a height jump. Watch briefly and re-align once if it shifts.
                for (tick in 0 until 20) {
                    delay(50)
                    val pose = provider.latestData.hmdPose
                    if ((pose.position != Vector3.ZERO || abs(pose.rotation.w) < 0.99999f) && abs(pose.position.y - initialY) > 0.15f) {
                        delay(150)
                        val settled = provider.latestData.hmdPose
                        scene.placeAtHmd(settled.position, settled.rotation, level)
                        scene.refreshPanel()
                        break
                    }
                }
            }
        } catch (ce: CancellationException) {
            throw ce
        } catch (t: Throwable) {
            Log.w("SVBoxUi", "HMD tracking failed, falling back to camera anchor", t)
            scene.placeWithCameraAnchor(t.javaClass.simpleName)
            scene.refreshPanel()
        } finally {
            runCatching { provider.stop() }
        }
    }

    val stage3 = snapshot?.stage3
    val wanted = ArrayList<ScreenSpec>()
    wanted += ScreenSpec(0, desktopWidth, desktopHeight, stage3?.primaryWindow?.title?.ifEmpty { null } ?: "Linux desktop", 0)
    if (sideScreens && stage3 != null && stage3.server == "Wayland") {
        LinuxWindows.visibleExtraWindows(stage3.extraWindows, snapshot?.game?.active == true).take(StageLayout.MAX_SIDE_SCREENS).forEachIndexed { index, window ->
            wanted += ScreenSpec(window.id, window.width, window.height, window.title.ifEmpty { window.appId }, if (index == 0) 1 else -1)
        }
    }

    SpatialView(
        // No size modifier: in a Stage an unsized SpatialView is the whole space. With a size
        // it becomes a bounded volume (0.51 m deep) that clips everything outside it, which
        // hides screens standing 1.6 m away (measured on the device).
        modifier =
            Modifier.semantics { contentDescription = "Linux desktop, curved screens" }
                .focusRequester(focus)
                .focusable()
                .onPreviewKeyEvent { event ->
                    if (hookActive) return@onPreviewKeyEvent false
                    forwardKeyToGuest(0, event.nativeKeyEvent)
                }
                .pointerInput(scene, stagePointer) {
                    detectSpatialPointerEvent(context, TargetEntity.any { scene.owns(it) }) { infos ->
                        scene.onPointer(infos) { x, y -> stagePointer.syncExternal(x, y) }
                        true
                    }
                },
        attachments = {
            AttachmentPanel(id = "stage.controls.vertical", size = verticalPanel, alignment = AttachmentPanelComponent.Alignment.CENTER) { StageControlPanel(vertical = true) }
            AttachmentPanel(id = "stage.controls.horizontal", size = horizontalPanel, alignment = AttachmentPanelComponent.Alignment.CENTER) { StageControlPanel(vertical = false) }
        },
        initial = { content, attachments ->
            scene.bind(content)
            // The panel's owner entities are nodes of the accessibility tree; the buttons inside
            // keep their own native semantics. The one panel-wide operation is moving the panel
            // to another edge of the screen. Ids are literals so the contract can list them.
            var vertical: Entity? = null
            var horizontal: Entity? = null
            attachments.entity("stage.controls.vertical")?.let { panel ->
                panel.components.set(AccessibilityComponent(label = "Curved screen controls", value = "beside the screen").apply { isAccessibilityElement = true })
                content.setAccessibilityActions(panel, "stage.controls.vertical") {
                    customActions = listOf(CustomAccessibilityAction("Move Controls To Next Edge") { StageComfortStore.cycleDock(); true })
                }
                vertical = panel
            }
            attachments.entity("stage.controls.horizontal")?.let { panel ->
                panel.components.set(AccessibilityComponent(label = "Curved screen controls", value = "above or below the screen").apply { isAccessibilityElement = true })
                content.setAccessibilityActions(panel, "stage.controls.horizontal") {
                    customActions = listOf(CustomAccessibilityAction("Move Controls To Next Edge") { StageComfortStore.cycleDock(); true })
                }
                horizontal = panel
            }
            scene.bindPanels(vertical, horizontal)
            scene.apply(wanted, comfort)
            scene.placePanel(dockEdge, halfVertical, halfHorizontal)
        },
        update = { _, _ ->
            scene.apply(wanted, comfort)
            scene.placePanel(dockEdge, halfVertical, halfHorizontal)
        },
    )
}

/** Size of the Stage's two control-panel attachments, in dp (width to height). */
private val PANEL_VERTICAL_DP = 236 to 600
private val PANEL_HORIZONTAL_DP = 1260 to 116
