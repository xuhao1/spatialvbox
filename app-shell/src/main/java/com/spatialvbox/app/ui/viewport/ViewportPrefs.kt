package com.spatialvbox.app.ui.viewport

import android.content.Context
import android.content.SharedPreferences
import com.spatialvbox.app.ui.model.ControlDockEdge
import com.spatialvbox.app.ui.model.StageComfort
import com.spatialvbox.app.ui.model.StageComfortModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Presentation preferences of the UI process, kept in the app's own preference file: where the
 * control bars dock, whether an enlarged window may raise the resolution, the curved screen's
 * comfort settings. They describe how this headset shows Linux, so they are not core settings.
 */
object ViewportPrefs {
    private const val FILE = "ui_viewport"
    private const val KEY_DOCK = "dock_edge"
    private const val KEY_STAGE_DOCK = "stage_dock_edge"
    private const val KEY_AUTO_UPGRADE = "auto_upgrade_resolution"
    private const val KEY_IMMERSIVE = "stage_immersive"
    private const val KEY_HINT = "background_hint_dismissed"
    private const val KEY_RADIUS = "stage_radius"
    private const val KEY_ARC = "stage_arc"
    private const val KEY_HEIGHT = "stage_height"

    @Volatile private var prefs: SharedPreferences? = null

    private val dock = MutableStateFlow(ControlDockEdge.DEFAULT)
    private val stageDock = MutableStateFlow(ControlDockEdge.DEFAULT)
    private val autoUpgradeState = MutableStateFlow(false)
    private val immersiveState = MutableStateFlow(false)
    private val hintState = MutableStateFlow(false)
    private val comfortState = MutableStateFlow(StageComfort())

    /** Dock edge of the desktop and Linux windows' control bars (default: right). */
    val dockEdge: StateFlow<ControlDockEdge> = dock
    /** Dock edge of the curved screen's control panel (default: right). */
    val stageDockEdge: StateFlow<ControlDockEdge> = stageDock
    val autoUpgrade: StateFlow<Boolean> = autoUpgradeState
    val stageImmersive: StateFlow<Boolean> = immersiveState
    val backgroundHintDismissed: StateFlow<Boolean> = hintState
    val comfort: StateFlow<StageComfort> = comfortState

    /** Loads the stored values once; safe to call from every window. */
    fun ensure(context: Context) {
        if (prefs != null) return
        synchronized(this) {
            if (prefs != null) return
            val file = context.applicationContext.getSharedPreferences(FILE, Context.MODE_PRIVATE)
            dock.value = ControlDockEdge.parse(file.getString(KEY_DOCK, null))
            stageDock.value = ControlDockEdge.parse(file.getString(KEY_STAGE_DOCK, null))
            autoUpgradeState.value = file.getBoolean(KEY_AUTO_UPGRADE, false)
            immersiveState.value = file.getBoolean(KEY_IMMERSIVE, false)
            hintState.value = file.getBoolean(KEY_HINT, false)
            comfortState.value =
                StageComfortModel.clamp(
                    StageComfort(
                        file.getFloat(KEY_RADIUS, StageComfortModel.RADIUS.default),
                        file.getFloat(KEY_ARC, StageComfortModel.ARC.default),
                        file.getFloat(KEY_HEIGHT, StageComfortModel.HEIGHT.default),
                    )
                )
            prefs = file
        }
    }

    fun setDockEdge(edge: ControlDockEdge) {
        dock.value = edge
        prefs?.edit()?.putString(KEY_DOCK, edge.name)?.apply()
    }

    fun setStageDockEdge(edge: ControlDockEdge) {
        stageDock.value = edge
        prefs?.edit()?.putString(KEY_STAGE_DOCK, edge.name)?.apply()
    }

    fun setAutoUpgrade(on: Boolean) {
        autoUpgradeState.value = on
        prefs?.edit()?.putBoolean(KEY_AUTO_UPGRADE, on)?.apply()
    }

    fun setStageImmersive(on: Boolean) {
        immersiveState.value = on
        prefs?.edit()?.putBoolean(KEY_IMMERSIVE, on)?.apply()
    }

    fun dismissBackgroundHint() {
        hintState.value = true
        prefs?.edit()?.putBoolean(KEY_HINT, true)?.apply()
    }

    fun setComfort(next: StageComfort) {
        val safe = StageComfortModel.clamp(next)
        comfortState.value = safe
        prefs?.edit()?.putFloat(KEY_RADIUS, safe.radius)?.putFloat(KEY_ARC, safe.arcLength)?.putFloat(KEY_HEIGHT, safe.centerHeight)?.apply()
    }
}

/** Open / closed state of the desktop window's attached panels (UI state, not a preference). */
object ViewportUiState {
    val quickSettingsOpen = MutableStateFlow(false)
    val inputShown = MutableStateFlow(false)
    /** True while an in-window modal confirmation dialog is shown (pauses raw key capture). */
    val dialogOpen = MutableStateFlow(false)
    /** Last uptime ms a pointer moved or clicked over the desktop viewport. */
    @Volatile var lastPointerActivityAt = 0L
    /** Physical width of the desktop's content area, in metres (for the diagnostics line). */
    val physicalWidthMeters = MutableStateFlow(0f)
    /** Width of the desktop's content area in dp, once it has settled. */
    val contentWidthDp = MutableStateFlow(0f)
    /** Whether the Stage's control panel is expanded. */
    val stagePanelExpanded = MutableStateFlow(false)

    fun notePointerActivity(nowMs: Long) {
        lastPointerActivityAt = nowMs
    }
}
