package com.spatialvbox.app.stage0

import com.spatialvbox.app.stage0.probes.HeartbeatProbe
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class HeartbeatProbeTest {
    private val second = 1_000_000_000L

    /** Builds a heartbeat CSV. Each tick is (monotonic step, boottime step, interactive) in seconds. */
    private fun csv(wakeLock: Boolean, ticks: List<Triple<Double, Double, Boolean>>): File {
        val file = File.createTempFile("heartbeat", ".csv").apply { deleteOnExit() }
        var monotonic = 5 * second
        var boottime = 9 * second
        val lines = mutableListOf("seq,realtime_ms,monotonic_ns,boottime_ns,interactive,wakelock,charging")
        var interactive = true
        ticks.forEachIndexed { index, (monoStep, bootStep, nextInteractive) ->
            lines += "$index,0,$monotonic,$boottime,${if (interactive) 1 else 0},${if (wakeLock) 1 else 0},0"
            monotonic += (monoStep * second).toLong()
            boottime += (bootStep * second).toLong()
            interactive = nextInteractive
        }
        lines += "${ticks.size},0,$monotonic,$boottime,${if (interactive) 1 else 0},${if (wakeLock) 1 else 0},0"
        file.writeText(lines.joinToString("\n"))
        return file
    }

    @Test
    fun wakeLockRunWithoutGapsPasses() {
        val ticks = listOf(Triple(1.0, 1.0, false)) + List(120) { Triple(1.0, 1.0, false) } + Triple(1.0, 1.0, true)
        val outcome = HeartbeatProbe.analyse(csv(wakeLock = true, ticks))
        assertEquals(ProbeStatus.PASS, outcome.status)
        assertTrue(outcome.summary, outcome.summary.contains("suspended 0.00s"))
    }

    @Test
    fun wakeLockRunThatWasSuspendedFails() {
        // One tick where BOOTTIME advanced 60 s but MONOTONIC only 1 s: the CPU was suspended.
        val ticks = listOf(Triple(1.0, 1.0, false), Triple(1.0, 60.0, false), Triple(1.0, 1.0, true))
        val outcome = HeartbeatProbe.analyse(csv(wakeLock = true, ticks))
        assertEquals(ProbeStatus.FAIL, outcome.status)
        assertTrue(outcome.summary, outcome.summary.contains("suspended 59.00s"))
    }

    @Test
    fun frozenProcessShowsAsGapWithoutSuspend() {
        // Both clocks advanced 45 s between two ticks: the device stayed up but the process did not run.
        val ticks = listOf(Triple(1.0, 1.0, false), Triple(45.0, 45.0, false), Triple(1.0, 1.0, true))
        val outcome = HeartbeatProbe.analyse(csv(wakeLock = true, ticks))
        assertEquals(ProbeStatus.FAIL, outcome.status)
        assertTrue(outcome.summary, outcome.summary.contains("max gap 45.00s"))
    }

    @Test
    fun suspendWithoutWakeLockIsReportedNotFailed() {
        val ticks = listOf(Triple(1.0, 1.0, false), Triple(1.0, 90.0, false), Triple(1.0, 1.0, true))
        val outcome = HeartbeatProbe.analyse(csv(wakeLock = false, ticks))
        assertEquals(ProbeStatus.INFO, outcome.status)
        assertTrue(outcome.summary, outcome.summary.contains("suspended 89.00s"))
    }
}
