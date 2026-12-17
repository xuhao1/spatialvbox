package com.spatialvbox.app.ui.actions

import com.spatialvbox.app.control.Stage3Model
import com.spatialvbox.app.ui.UiData
import kotlinx.coroutines.flow.MutableStateFlow
import org.json.JSONObject

/**
 * Environment backup: export, verify what was written, then write the rebuild plan next to it.
 * The same three operations the classic panel's Migration card runs; the result survives page
 * changes, not process death.
 */
object MigrationFlow {
    enum class Phase { Idle, Exporting, Verifying, Planning, Done, Failed }

    data class State(val phase: Phase = Phase.Idle, val export: JSONObject? = null, val inspect: JSONObject? = null, val plan: JSONObject? = null, val error: String = "") {
        val busy: Boolean get() = phase == Phase.Exporting || phase == Phase.Verifying || phase == Phase.Planning

        /** Path of the last exported backup, if any. */
        val bundle: String get() = export?.optString("bundle").orEmpty()

        fun lines(): List<String> = Stage3Model.migrationLines(export, inspect, plan, error)
    }

    val state = MutableStateFlow(State())

    /** `target` is `linux-vm` or `proot`. */
    fun run(target: String) {
        if (state.value.busy || !UiData.live) return
        state.value = State(Phase.Exporting)
        Core.send("migrate_export") { exported ->
            if (!exported.optBoolean("ok")) {
                state.value = State(Phase.Failed, error = exported.optString("error"))
                return@send
            }
            val result = exported.optJSONObject("result") ?: JSONObject()
            val bundle = JSONObject().put("bundle", result.optString("bundle"))
            state.value = State(Phase.Verifying, export = result)
            Core.send("migrate_inspect", bundle) { inspected ->
                val inspect = if (inspected.optBoolean("ok")) inspected.optJSONObject("result") else null
                val inspectError = if (inspected.optBoolean("ok")) "" else inspected.optString("error")
                state.value = State(Phase.Planning, result, inspect, error = inspectError)
                Core.send("migrate_plan", JSONObject(bundle.toString()).put("target", target)) { planned ->
                    val ok = planned.optBoolean("ok")
                    state.value = State(if (ok && inspectError.isEmpty()) Phase.Done else Phase.Failed, result, inspect, if (ok) planned.optJSONObject("result") else null, if (ok) inspectError else planned.optString("error"))
                }
            }
        }
    }

    /** Verifies an existing backup without changing anything (the wizard's restore template). */
    fun verify(bundle: String) {
        if (state.value.busy || !UiData.live || bundle.isBlank()) return
        val previous = state.value
        state.value = previous.copy(phase = Phase.Verifying, error = "")
        Core.send("migrate_inspect", JSONObject().put("bundle", bundle)) { inspected ->
            val ok = inspected.optBoolean("ok")
            state.value = previous.copy(phase = if (ok) Phase.Done else Phase.Failed, inspect = if (ok) inspected.optJSONObject("result") else null, error = if (ok) "" else inspected.optString("error"))
        }
    }
}
