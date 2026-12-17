package com.spatialvbox.app.ui

import android.content.Context
import android.util.Log
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.model.ControlDockEdge
import com.spatialvbox.app.ui.model.StageComfort
import com.spatialvbox.app.ui.model.UiEnv
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.viewport.ViewportPrefs
import com.spatialvbox.app.ui.viewport.ViewportUiState
import org.json.JSONObject

/**
 * Debug builds only: lets tooling put the new UI into any state, so every page can be captured
 * on an emulator that has no Linux installed and where nobody can point at a window.
 *
 * System properties, read once a second (set with `adb -s <emulator> shell setprop <name> <value>`):
 *
 * | Property                        | Effect                                                         |
 * | ------------------------------- | -------------------------------------------------------------- |
 * | `debug.svbox.ui_fixture`        | name of a snapshot in `assets/ui-fixtures/`; empty = live data  |
 * | `debug.svbox.ui_route`          | `machine:Ubuntu`, `config:Ubuntu:Display`, `wizard:Review`, ... |
 * | `debug.svbox.ui_scroll`         | scroll offset of the current page, in pixels                    |
 * | `debug.svbox.ui_dock`           | dock edge of the window control bars (`Right` / `Left` / ...)   |
 * | `debug.svbox.ui_stage_dock`     | dock edge of the curved screen's panel                          |
 * | `debug.svbox.ui_quick`          | `1` opens Quick Settings on the desktop window's bar            |
 * | `debug.svbox.ui_ime`            | `1` shows the input-method strip                                |
 * | `debug.svbox.ui_stage_panel`    | `1` expands the curved screen's panel                           |
 * | `debug.svbox.ui_stage_comfort`  | `distance,size,height` of the curved screen in metres           |
 *
 * With a fixture the manager shows a "Preview Data" badge and sends nothing to the core. A
 * property only acts when its value changes, so the UI's own buttons keep working in between.
 * This class does not exist in release builds; `UiData.installDebugHooks` looks it up by name.
 */
object UiFixtures {
    private const val TAG = "SVBoxUi"
    private val last = HashMap<String, String>()
    @Volatile private var started = false

    @JvmStatic
    fun install(context: Context) {
        if (started) return
        started = true
        val app = context.applicationContext
        Thread({
            while (true) {
                runCatching { poll(app) }.onFailure { Log.w(TAG, "UI preview hook", it) }
                Thread.sleep(1_000)
            }
        }, "ui-fixtures").apply { isDaemon = true }.start()
        Log.i(TAG, "UI preview hook installed (debug build)")
    }

    private fun changed(name: String): String? {
        val value = property("debug.svbox.$name")
        if (last[name] == value) return null
        val first = name !in last
        last[name] = value
        // An unset property at start-up is not a request.
        return if (first && value.isEmpty()) null else value
    }

    private fun poll(context: Context) {
        changed("ui_fixture")?.let { load(context, it) }
        changed("ui_route")?.let { text -> Route.parse(text)?.let(UiNav::go) }
        changed("ui_scroll")?.let { UiNav.scroll.value = it.toIntOrNull() ?: -1 }
        changed("ui_dock")?.takeIf { it.isNotEmpty() }?.let {
            ViewportPrefs.ensure(context)
            ViewportPrefs.setDockEdge(ControlDockEdge.parse(it))
        }
        changed("ui_stage_dock")?.takeIf { it.isNotEmpty() }?.let {
            ViewportPrefs.ensure(context)
            ViewportPrefs.setStageDockEdge(ControlDockEdge.parse(it))
        }
        changed("ui_quick")?.let { ViewportUiState.quickSettingsOpen.value = it == "1" }
        changed("ui_ime")?.let { ViewportUiState.inputShown.value = it == "1" }
        changed("ui_stage_panel")?.let { ViewportUiState.stagePanelExpanded.value = it == "1" }
        changed("ui_stage_comfort")?.split(',')?.mapNotNull { it.trim().toFloatOrNull() }?.takeIf { it.size == 3 }?.let {
            ViewportPrefs.ensure(context)
            ViewportPrefs.setComfort(StageComfort(it[0], it[1], it[2]))
        }
    }

    private fun load(context: Context, name: String) {
        if (name.isEmpty()) {
            UiData.previewName.value = ""
            UiData.previewSnapshot.value = null
            UiData.previewEnv.value = null
            Log.i(TAG, "UI preview off: live data")
            return
        }
        val text = runCatching { context.assets.open("ui-fixtures/$name.json").bufferedReader().use { it.readText() } }.getOrNull()
        if (text == null) {
            Log.w(TAG, "no UI fixture named '$name'")
            return
        }
        val root = JSONObject(text)
        val env = root.optJSONObject("env") ?: JSONObject()
        val snapshot = root.optJSONObject("snapshot")?.also(::resolveTimes)
        UiData.previewSnapshot.value = snapshot?.let { CoreSnapshot.parse(it.toString()) }
        UiData.previewEnv.value = UiEnv(windowOpen = env.optBoolean("window_open"), stageActive = env.optBoolean("stage_active"), capturedWindow = env.optInt("captured_window", -1))
        UiData.previewName.value = name
        Log.i(TAG, "UI preview '$name'")
    }

    /** `since_ms` below zero in a fixture means "that long ago". */
    private fun resolveTimes(snapshot: JSONObject) {
        val now = System.currentTimeMillis()
        val game = snapshot.optJSONObject("game") ?: return
        if (game.optLong("since_ms") < 0) game.put("since_ms", now + game.optLong("since_ms"))
        game.optJSONObject("offline_proof")?.let { if (it.optLong("since_ms") < 0) it.put("since_ms", now + it.optLong("since_ms")) }
    }

    private val getter by lazy { runCatching { Class.forName("android.os.SystemProperties").getMethod("get", String::class.java, String::class.java) }.getOrNull() }

    private fun property(name: String): String {
        getter?.let { method -> runCatching { return method.invoke(null, name, "") as String } }
        return runCatching { Runtime.getRuntime().exec(arrayOf("getprop", name)).inputStream.bufferedReader().use { it.readText().trim() } }.getOrDefault("")
    }
}
