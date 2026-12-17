package com.spatialvbox.app.functions

import android.app.Activity
import android.app.Application
import android.content.Context
import android.os.Bundle
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.desktop.DesktopSession
import com.spatialvbox.app.desktop.StageDesktop
import com.spatialvbox.functions.FunctionBridge
import com.spatialvbox.functions.FunctionHandler
import com.spatialvbox.functions.FunctionResult
import com.spatialvbox.functions.FunctionTable
import java.util.concurrent.atomic.AtomicInteger
import org.json.JSONObject

/** Whether one of the app's windows is in front (a window can only be opened then). */
object AppForeground : Application.ActivityLifecycleCallbacks {
    private val started = AtomicInteger(0)

    val inFront: Boolean get() = started.get() > 0

    /** Runs once the app is next in front (main thread). */
    @Volatile var whenInFront: ((Activity) -> Unit)? = null

    override fun onActivityStarted(activity: Activity) {
        started.incrementAndGet()
    }

    override fun onActivityResumed(activity: Activity) {
        whenInFront?.let {
            whenInFront = null
            it(activity)
        }
    }

    override fun onActivityStopped(activity: Activity) {
        started.updateAndGet { (it - 1).coerceAtLeast(0) }
    }

    override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) = Unit
    override fun onActivityPaused(activity: Activity) = Unit
    override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) = Unit
    override fun onActivityDestroyed(activity: Activity) = Unit
}

/** Argument values the functions accept, and the status document (pure, unit-tested). */
object AppFunctionModel {
    fun powerMode(input: String): String? =
        when (input.replace(Regex("[\\s_-]"), "").lowercase()) {
            "laptopsleep", "sleep" -> "LaptopSleep"
            "stayawake", "remotedevstayawake", "awake" -> "StayAwake"
            else -> null
        }

    fun networkMode(input: String): String? =
        when (input.trim().lowercase()) {
            "mirrored" -> "Mirrored"
            "nat" -> "Nat"
            "mesh" -> "Mesh"
            "none" -> "None"
            else -> null
        }

    fun status(snapshot: CoreSnapshot, stageActive: Boolean, desktopWindowOpen: Boolean): JSONObject =
        JSONObject()
            .put("version", snapshot.version)
            .put("linux", snapshot.runtime.guestState)
            .put("power_mode", snapshot.power.mode)
            .put("power_state", snapshot.power.state)
            .put("network_mode", snapshot.net.mode)
            .put("ssh_connections", snapshot.ssh.connections.size)
            .put("desktop_enabled", snapshot.desktop.enabled)
            .put("desktop_session", snapshot.desktop.sessionState)
            .put("display_server", snapshot.stage3.server)
            .put("desktop_window_open", desktopWindowOpen)
            .put("linux_windows", snapshot.stage3.windows.count { it.mapped })
            .put("stage_active", stageActive)
            .put("code_server", snapshot.desktop.codeServerState)
            .put("guest_agent_connected", snapshot.stage3.agent.connected)
            .put("avf_level", snapshot.stage3.avf.level)
            .put("vm_state", snapshot.stage3.vm.state)
}

/**
 * What each registered App Function does. The same operations as the control panel's buttons:
 * runtime operations go to the resident core, window operations to this process's containers.
 */
object AppFunctions : FunctionHandler {
    fun install(application: Application) {
        application.registerActivityLifecycleCallbacks(AppForeground)
        FunctionBridge.handler = this
    }

    override fun execute(context: Context, function: FunctionTable.Function, arguments: Map<String, Any>): FunctionResult {
        val app = context.applicationContext
        CoreClient.connect(app)
        CoreClient.awaitService(5_000) ?: return FunctionResult.failed(FunctionResult.CODE_PRECONDITION, "the SpatialVBox core service is not available")
        return when (function.name) {
            "getStatus" -> status("status read")
            "startRuntime" -> core("guest_start", JSONObject(), "Linux is starting")
            "stopRuntime" -> core("guest_stop", JSONObject(), "Linux is stopping")
            "setPowerMode" -> {
                val mode = AppFunctionModel.powerMode(arguments["mode"] as String)
                    ?: return FunctionResult.failed(FunctionResult.CODE_INVALID_ARGUMENT, "mode must be LaptopSleep or StayAwake")
                core("power_set", JSONObject().put("mode", mode), "power mode is $mode")
            }
            "setNetworkMode" -> {
                val mode = AppFunctionModel.networkMode(arguments["mode"] as String)
                    ?: return FunctionResult.failed(FunctionResult.CODE_INVALID_ARGUMENT, "mode must be Mirrored, Nat, Mesh or None")
                core("net_set", JSONObject().put("mode", mode), "network mode is $mode")
            }
            "openDesktop" -> openDesktop(app)
            "closeDesktop" -> closeDesktop(app, arguments["stop"] == true)
            "openCodeServer" -> openCodeServer(app)
            "launchStage" -> launchStage(app, arguments["immersive"] == true)
            "leaveStage" -> {
                if (!StageDesktop.active.value) return status("the Stage was not open")
                StageDesktop.leave(app)
                status("left the Stage")
            }
            else -> FunctionResult.failed(FunctionResult.CODE_NOT_FOUND, "no function '${function.name}'")
        }
    }

    private fun status(message: String): FunctionResult {
        val snapshot = CoreClient.fetchSnapshot() ?: return FunctionResult.failed(FunctionResult.CODE_PRECONDITION, "the core has no state yet")
        return FunctionResult.done(message, AppFunctionModel.status(snapshot, StageDesktop.active.value, DesktopSession.windowOpen).toString())
    }

    private fun core(op: String, args: JSONObject, done: String): FunctionResult {
        val response = CoreClient.requestBlocking(op, args)
        if (!response.optBoolean("ok")) return FunctionResult.failed(FunctionResult.CODE_FAILED, "$op failed: ${response.optString("error")}")
        return status(done)
    }

    private fun openDesktop(app: Context): FunctionResult {
        val response = CoreClient.requestBlocking("desktop_set", JSONObject().put("enabled", true))
        if (!response.optBoolean("ok")) return FunctionResult.failed(FunctionResult.CODE_FAILED, "desktop_set failed: ${response.optString("error")}")
        val desktop = CoreClient.fetchSnapshot()?.desktop
        val open = { context: Context -> DesktopSession.openWindow(context, desktop?.width ?: 1920, desktop?.height ?: 1080) }
        return if (AppForeground.inFront) {
            if (!StageDesktop.active.value && !DesktopSession.windowOpen) open(app)
            status(if (StageDesktop.active.value) "desktop is shown in the Stage" else "desktop started, window open")
        } else {
            // PICO OS only lets an app that is in front open a window.
            AppForeground.whenInFront = { open(it) }
            status("desktop started headless; its window opens when SpatialVBox is next in front")
        }
    }

    private fun closeDesktop(app: Context, stop: Boolean): FunctionResult {
        AppForeground.whenInFront = null
        if (StageDesktop.active.value) StageDesktop.leave(app)
        if (DesktopSession.windowOpen) DesktopSession.closeWindow(app)
        if (stop) return core("desktop_set", JSONObject().put("enabled", false), "desktop stopped")
        return status("desktop window closed; the desktop keeps running headless")
    }

    private fun openCodeServer(app: Context): FunctionResult {
        val response = CoreClient.requestBlocking("desktop_set", JSONObject().put("code_server", JSONObject().put("enabled", true)))
        if (!response.optBoolean("ok")) return FunctionResult.failed(FunctionResult.CODE_FAILED, "desktop_set failed: ${response.optString("error")}")
        var desktop = CoreClient.fetchSnapshot()?.desktop
        val deadline = System.currentTimeMillis() + 20_000
        while (desktop != null && desktop.codeServerInstalled && !desktop.codeServerHealthy && System.currentTimeMillis() < deadline) {
            Thread.sleep(500)
            desktop = CoreClient.fetchSnapshot()?.desktop
        }
        desktop ?: return FunctionResult.failed(FunctionResult.CODE_PRECONDITION, "the core has no state yet")
        if (!desktop.codeServerInstalled) return FunctionResult.failed(FunctionResult.CODE_PRECONDITION, "code-server is not installed in the Linux guest")
        val opened = DesktopSession.openInBrowser(app, desktop.codeServerUrl)
        val extra = JSONObject().put("url", desktop.codeServerUrl).put("healthy", desktop.codeServerHealthy).put("browser_opened", opened).put("state", desktop.codeServerState)
        return when {
            !desktop.codeServerHealthy -> FunctionResult.failed(FunctionResult.CODE_FAILED, "code-server did not become healthy: ${desktop.codeServerState} ${desktop.codeServerDetail}", extra.toString())
            opened -> FunctionResult.done("code-server is running; opened ${desktop.codeServerUrl} in the browser", extra.toString())
            else -> FunctionResult.done("code-server is running at ${desktop.codeServerUrl}; the browser could not be opened from the background", extra.toString())
        }
    }

    private fun launchStage(app: Context, immersive: Boolean): FunctionResult {
        if (StageDesktop.active.value) return status("the Stage is already open")
        if (!AppForeground.inFront) return FunctionResult.failed(FunctionResult.CODE_PRECONDITION, "SpatialVBox must be in front to enter Full Space")
        val desktop = CoreClient.fetchSnapshot()?.desktop
        if (desktop == null || !desktop.enabled) return FunctionResult.failed(FunctionResult.CODE_PRECONDITION, "the desktop is not started; call openDesktop first")
        StageDesktop.enter(app, immersive)
        // Entering is asynchronous: the system decides whether Full Space is allowed.
        val deadline = System.currentTimeMillis() + 5_000
        while (StageDesktop.status.value == "opening" && System.currentTimeMillis() < deadline) Thread.sleep(100)
        return if (StageDesktop.active.value) status("Stage ${StageDesktop.status.value}") else FunctionResult.failed(FunctionResult.CODE_FAILED, "Stage ${StageDesktop.status.value}")
    }
}
