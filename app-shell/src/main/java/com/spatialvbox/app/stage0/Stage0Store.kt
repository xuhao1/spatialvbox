package com.spatialvbox.app.stage0

import android.content.Context
import android.util.Log
import com.spatialvbox.app.stage0.probes.DisplayProbes
import com.spatialvbox.app.stage0.probes.ExecProbes
import com.spatialvbox.app.stage0.probes.GpuProbes
import com.spatialvbox.app.stage0.probes.HeartbeatProbe
import com.spatialvbox.app.stage0.probes.InputProbes
import com.spatialvbox.app.stage0.probes.NetProbes
import com.spatialvbox.app.stage0.probes.PhantomProbes
import java.io.File
import java.util.concurrent.Executors
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import org.json.JSONArray
import org.json.JSONObject

/**
 * Runs Stage 0 probes off the main thread, publishes their results to the diagnostics panel and
 * mirrors them to `files/stage0/report.json` and logcat (tag [TAG]) as evidence.
 */
object Stage0Store {
    const val TAG = "SVBoxStage0"

    val probes: List<Probe> =
        PhantomProbes.all + HeartbeatProbe.all + GpuProbes.all + NetProbes.all + ExecProbes.all +
            DisplayProbes.all + InputProbes.all

    private val state = MutableStateFlow<Map<String, ProbeResult>>(emptyMap())
    val results: StateFlow<Map<String, ProbeResult>> = state

    // Short probes run one at a time so GPU timings are not disturbed by each other.
    private val serial = Executors.newSingleThreadExecutor { Thread(it, "stage0-probes") }
    // Soak-style probes (minutes) must not block the short ones.
    private val longRunning = Executors.newCachedThreadPool { Thread(it, "stage0-soak") }

    @Volatile private var appContext: Context? = null

    fun init(context: Context) {
        if (appContext != null) return
        appContext = context.applicationContext
        state.value = probes.associate { it.id to pending(it) }
    }

    fun stage0Dir(context: Context): File = File(context.filesDir, "stage0").apply { mkdirs() }

    fun runAuto() = probes.filter { it.auto }.forEach { run(it.id) }

    fun run(id: String, soak: Boolean = false) {
        val context = appContext ?: return
        val probe = probes.firstOrNull { it.id == id } ?: return
        publish(probe, ProbeOutcome(ProbeStatus.RUNNING, "running…"))
        (if (soak) longRunning else serial).execute {
            val outcome =
                try {
                    probe.run(context) { progress -> publish(probe, ProbeOutcome(ProbeStatus.RUNNING, progress)) }
                } catch (t: Throwable) {
                    Log.e(TAG, "probe ${probe.id} crashed", t)
                    ProbeOutcome(ProbeStatus.FAIL, "${t.javaClass.simpleName}: ${t.message}")
                }
            publish(probe, outcome)
            log(probe, outcome)
            persist(context)
        }
    }

    private fun pending(probe: Probe) =
        ProbeResult(probe.id, probe.gate, probe.title, ProbeOutcome(ProbeStatus.PENDING, "not run yet"), 0L)

    private fun publish(probe: Probe, outcome: ProbeOutcome) {
        val result = ProbeResult(probe.id, probe.gate, probe.title, outcome, System.currentTimeMillis())
        state.update { it + (probe.id to result) }
    }

    private fun log(probe: Probe, outcome: ProbeOutcome) {
        Log.i(TAG, "[${probe.gate.label}] ${probe.id} ${outcome.status}: ${outcome.summary}")
        outcome.details.forEach { Log.i(TAG, "    ${probe.id}: $it") }
    }

    @Synchronized
    private fun persist(context: Context) {
        val root = JSONObject()
        root.put("generated_at_ms", System.currentTimeMillis())
        root.put("package", context.packageName)
        root.put("target_sdk", context.applicationInfo.targetSdkVersion)
        val array = JSONArray()
        state.value.values.sortedBy { it.id }.forEach { result ->
            val entry = JSONObject()
            entry.put("id", result.id)
            entry.put("gate", result.gate.label)
            entry.put("title", result.title)
            entry.put("status", result.outcome.status.name)
            entry.put("summary", result.outcome.summary)
            entry.put("details", JSONArray(result.outcome.details))
            entry.put("updated_at_ms", result.updatedAtMs)
            // Keep native JSON structured so the report stays machine readable.
            result.outcome.raw?.let { raw ->
                entry.put("raw", runCatching { JSONObject(raw) as Any }.getOrDefault(raw))
            }
            array.put(entry)
        }
        root.put("probes", array)
        File(stage0Dir(context), "report.json").writeText(root.toString(1))
    }
}
