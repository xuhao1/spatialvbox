package com.spatialvbox.app.ui.actions

import android.content.Context
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.control.GameActions
import com.spatialvbox.app.desktop.DesktopSession
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.app.ui.UiData
import com.spatialvbox.app.ui.model.PlanOp
import com.spatialvbox.app.ui.model.WizardDraft
import com.spatialvbox.app.ui.model.WizardModel
import com.spatialvbox.app.ui.viewport.ViewportPrefs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

/**
 * Sends the wizard's plan to the core, one operation after the other, and stops at the first
 * one that fails. Progress shown to the user comes from the snapshot ([WizardModel.installSteps]);
 * this object only knows which operation it is at and the error it stopped on.
 */
object WizardRunner {
    data class Run(val started: Boolean = false, val index: Int = 0, val total: Int = 0, val error: String = "", val finished: Boolean = false, val draft: WizardDraft? = null)

    val run = MutableStateFlow(Run())
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var job: Job? = null

    /** How long Linux may take to install and boot before the run gives up waiting. */
    private const val BOOT_TIMEOUT_MS = 20 * 60_000L

    fun reset() {
        if (job?.isActive == true) return
        run.value = Run()
    }

    val busy: Boolean get() = job?.isActive == true

    fun start(context: Context, draft: WizardDraft, from: Int = 0) {
        if (busy || !UiData.live) return
        val app = context.applicationContext
        val plan = WizardModel.plan(draft, CoreClient.snapshot.value?.runtime?.guestState.orEmpty())
        run.value = Run(started = true, index = from, total = plan.size, draft = draft)
        job =
            scope.launch {
                for (index in from until plan.size) {
                    run.value = run.value.copy(index = index, error = "")
                    val error = execute(app, plan[index])
                    if (error != null) {
                        run.value = run.value.copy(error = error)
                        return@launch
                    }
                }
                run.value = run.value.copy(index = plan.size, finished = true)
            }
    }

    /** Runs again from the operation that failed. */
    fun retry(context: Context) {
        val current = run.value
        val draft = current.draft ?: return
        if (current.error.isNotEmpty()) start(context, draft, current.index)
    }

    private suspend fun execute(app: Context, op: PlanOp): String? =
        when (op.op) {
            WizardModel.WAIT_RUNNING -> awaitRunning()
            WizardModel.OPEN_DESKTOP -> {
                val desktop = CoreClient.snapshot.value?.desktop
                DesktopSession.openWindow(app, desktop?.width ?: 1920, desktop?.height ?: 1080)
                null
            }
            WizardModel.ENTER_STAGE -> withContext(Dispatchers.Main) { StageDesktop.enter(app, ViewportPrefs.stageImmersive.value); null }
            WizardModel.LAUNCH_GAME -> withContext(Dispatchers.Main) { GameActions.launch(app); null }
            else -> {
                val response = CoreClient.requestBlocking(op.op, toJson(op.args))
                if (response.optBoolean("ok")) null else "${op.op}: ${response.optString("error")}"
            }
        }

    private suspend fun awaitRunning(): String? {
        val deadline = System.currentTimeMillis() + BOOT_TIMEOUT_MS
        while (System.currentTimeMillis() < deadline) {
            val runtime = CoreClient.snapshot.value?.runtime
            when (runtime?.guestState) {
                "Running" -> return null
                "Failed" -> return runtime.guestDetail.ifEmpty { "Linux failed to start" }
            }
            delay(1_000)
        }
        return "Linux did not start in time"
    }

    /** Plan arguments (strings, numbers, booleans, nested maps, lists) as the JSON the core takes. */
    fun toJson(args: Map<String, Any>): JSONObject {
        val json = JSONObject()
        for ((key, value) in args) json.put(key, jsonValue(value))
        return json
    }

    @Suppress("UNCHECKED_CAST")
    private fun jsonValue(value: Any): Any =
        when (value) {
            is Map<*, *> -> toJson(value as Map<String, Any>)
            is List<*> -> JSONArray(value)
            else -> value
        }
}
