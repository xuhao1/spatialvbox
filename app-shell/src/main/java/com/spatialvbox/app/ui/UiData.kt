package com.spatialvbox.app.ui

import android.content.Context
import android.util.Log
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import com.spatialvbox.app.BuildConfig
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.desktop.DesktopSession
import com.spatialvbox.app.desktop.GameInput
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.ui.model.UiEnv
import kotlinx.coroutines.flow.MutableStateFlow

/**
 * What the new UI renders: the core's snapshot (about 1 Hz, the single source of truth), or, in
 * a debug build only, a preview snapshot chosen by tooling so that every state can be captured
 * on an emulator that has no Linux installed. With preview data the UI is marked as such and
 * sends nothing to the core.
 */
object UiData {
    /** Name of the preview snapshot in use; empty = live data. Only debug tooling sets it. */
    val previewName = MutableStateFlow("")
    val previewSnapshot = MutableStateFlow<CoreSnapshot?>(null)
    val previewEnv = MutableStateFlow<UiEnv?>(null)

    val live: Boolean get() = previewName.value.isEmpty()

    @Composable
    fun snapshot(): CoreSnapshot? {
        val name by previewName.collectAsState()
        val preview by previewSnapshot.collectAsState()
        val real by CoreClient.snapshot.collectAsState()
        return if (name.isEmpty()) real else preview
    }

    /** UI-process facts; re-read whenever the snapshot (and so the caller) is recomposed. */
    @Composable
    fun env(): UiEnv {
        val name by previewName.collectAsState()
        val preview by previewEnv.collectAsState()
        val windowOpen by DesktopSession.windowOpenFlow.collectAsState()
        val stage by StageDesktop.active.collectAsState()
        val captured by GameInput.capturedWindow.collectAsState()
        if (name.isNotEmpty()) return (preview ?: UiEnv()).copy(nowMs = System.currentTimeMillis())
        return UiEnv(windowOpen, stage, captured, System.currentTimeMillis())
    }

    /**
     * Installs the debug-only preview hook (class `UiFixtures` of the debug source set). A
     * release build has no such class and nothing happens.
     */
    fun installDebugHooks(context: Context) {
        if (!BuildConfig.DEBUG || hooked) return
        hooked = true
        runCatching {
            Class.forName("com.spatialvbox.app.ui.UiFixtures").getMethod("install", Context::class.java).invoke(null, context.applicationContext)
        }.onFailure { Log.i("SVBoxUi", "no UI preview hook: ${it.javaClass.simpleName}") }
    }

    @Volatile private var hooked = false
}
