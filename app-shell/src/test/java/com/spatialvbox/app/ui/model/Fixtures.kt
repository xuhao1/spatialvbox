package com.spatialvbox.app.ui.model

import com.spatialvbox.app.control.CoreSnapshot
import java.io.File
import org.json.JSONObject

/**
 * The debug build's preview snapshots, used as test input: real snapshots of the `:core`
 * service with a few fields changed (see `src/debug/tools/make_ui_fixtures.py`). Parsing them
 * with `CoreSnapshot.parse` keeps the models honest about what the core really sends.
 */
object Fixtures {
    private val dir: File by lazy { listOf(File("src/debug/assets/ui-fixtures"), File("app-shell/src/debug/assets/ui-fixtures")).first { it.isDirectory } }

    val names: List<String> get() = dir.listFiles { file -> file.extension == "json" }!!.map { it.nameWithoutExtension }.sorted()

    fun json(name: String): JSONObject = JSONObject(File(dir, "$name.json").readText())

    fun snapshot(name: String): CoreSnapshot = CoreSnapshot.parse(json(name).getJSONObject("snapshot").toString())

    fun env(name: String, nowMs: Long = 0L): UiEnv = json(name).getJSONObject("env").let { UiEnv(it.optBoolean("window_open"), it.optBoolean("stage_active"), it.optInt("captured_window", -1), nowMs) }
}
