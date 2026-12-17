package com.spatialvbox.app.stage0.probes

import android.content.Context
import android.provider.Settings
import com.spatialvbox.app.stage0.Gate
import com.spatialvbox.app.stage0.Probe
import com.spatialvbox.app.stage0.ProbeOutcome
import com.spatialvbox.app.stage0.ProbeStatus
import java.io.File

/**
 * PSW-01: the `max_phantom_processes` limit (default 32) SIGKILLs child processes of apps.
 * The limit lives in DeviceConfig, which an app cannot read, so the app-side evidence is
 * behavioural: spawn more than 32 children and count how many survive.
 */
object PhantomProbes {
    /** Children spawned by [soak]; overridable from the adb command receiver. */
    @Volatile var childCount: Int = 48
    @Volatile var soakSeconds: Int = 150

    private val config =
        Probe("phantom_config", Gate.PSW01, "Phantom process limit (app view)", auto = true) { context, _ ->
            val details = mutableListOf<String>()
            val monitorFlag =
                runCatching { Settings.Global.getString(context.contentResolver, "settings_enable_monitor_phantom_procs") }
                    .fold({ it ?: "unset (monitoring enabled by default)" }, { "unreadable: ${it.javaClass.simpleName}" })
            details += "Settings.Global settings_enable_monitor_phantom_procs = $monitorFlag"
            val deviceConfig =
                ProcessRunner.exec(
                    listOf("/system/bin/device_config", "get", "activity_manager", "max_phantom_processes"),
                    timeoutMs = 5_000,
                )
            details += "device_config get from app sandbox: ${deviceConfig.describe()} ${deviceConfig.output.lineSequence().firstOrNull().orEmpty()}"
            details += "Authoritative value: `adb shell dumpsys activity settings | grep max_phantom_processes`"
            ProbeOutcome(
                ProbeStatus.INFO,
                "limit is not app-readable; run the soak probe for behavioural evidence",
                details,
            )
        }

    private val soak =
        Probe("phantom_soak", Gate.PSW01, "Phantom process soak (child survival)", auto = false) { context, progress ->
            val count = childCount
            val seconds = soakSeconds
            val exe = File(context.applicationInfo.nativeLibraryDir, "libstage0exec.so").path
            val children = mutableListOf<Process>()
            try {
                repeat(count) {
                    children += ProcessBuilder(exe, "sleep", (seconds + 120).toString()).start()
                }
                val timeline = mutableListOf<String>()
                var alive = children.count { it.isAlive }
                timeline += "t=0s alive=$alive/$count"
                val start = System.nanoTime()
                while (true) {
                    val elapsed = (System.nanoTime() - start) / 1_000_000_000
                    if (elapsed >= seconds) break
                    Thread.sleep(10_000)
                    alive = children.count { it.isAlive }
                    val t = (System.nanoTime() - start) / 1_000_000_000
                    timeline += "t=${t}s alive=$alive/$count"
                    progress("t=${t}s alive=$alive/$count")
                }
                val killed = children.filter { !it.isAlive }
                val exitCodes = killed.groupingBy { it.exitValue() }.eachCount()
                val status = if (alive == count) ProbeStatus.PASS else ProbeStatus.FAIL
                ProbeOutcome(
                    status,
                    "$alive/$count children alive after ${seconds}s" +
                        if (killed.isEmpty()) "" else " (exit codes $exitCodes; 137 = SIGKILL)",
                    timeline,
                )
            } finally {
                children.forEach { it.destroyForcibly() }
            }
        }

    val all = listOf(config, soak)
}
