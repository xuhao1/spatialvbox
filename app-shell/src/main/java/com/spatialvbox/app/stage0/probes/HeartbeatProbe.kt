package com.spatialvbox.app.stage0.probes

import com.spatialvbox.app.stage0.Gate
import com.spatialvbox.app.stage0.HeartbeatService
import com.spatialvbox.app.stage0.Probe
import com.spatialvbox.app.stage0.ProbeOutcome
import com.spatialvbox.app.stage0.ProbeStatus
import java.io.File

/** PSW-01: analyses the CSV written by [HeartbeatService]. */
object HeartbeatProbe {
    private class Sample(val monotonicNs: Long, val boottimeNs: Long, val interactive: Boolean, val wakeLock: Boolean, val charging: Boolean)

    /** Summary of one contiguous screen state (interactive or not). */
    private class Segment(val interactive: Boolean) {
        var samples = 0
        var boottimeNs = 0L
        var suspendedNs = 0L
        var maxGapNs = 0L
        var lateTicks = 0
    }

    fun analyse(file: File): ProbeOutcome {
        if (!file.exists()) return ProbeOutcome(ProbeStatus.PENDING, "no heartbeat recorded yet")
        val samples =
            file.readLines().drop(1).mapNotNull { line ->
                val f = line.split(',')
                if (f.size < 7) null
                else Sample(f[2].toLong(), f[3].toLong(), f[4] == "1", f[5] == "1", f[6] == "1")
            }
        if (samples.size < 2) return ProbeOutcome(ProbeStatus.RUNNING, "collecting samples (${samples.size})")

        val segments = mutableListOf<Segment>()
        for (i in 1 until samples.size) {
            val previous = samples[i - 1]
            val current = samples[i]
            // A gap is attributed to the screen state that was active while it elapsed.
            val segment =
                segments.lastOrNull()?.takeIf { it.interactive == previous.interactive }
                    ?: Segment(previous.interactive).also { segments += it }
            val bootDelta = current.boottimeNs - previous.boottimeNs
            val monoDelta = current.monotonicNs - previous.monotonicNs
            segment.samples++
            segment.boottimeNs += bootDelta
            segment.suspendedNs += (bootDelta - monoDelta).coerceAtLeast(0)
            segment.maxGapNs = maxOf(segment.maxGapNs, bootDelta)
            if (bootDelta > LATE_TICK_NS) segment.lateTicks++
        }

        val first = samples.first()
        val last = samples.last()
        val totalBootS = (last.boottimeNs - first.boottimeNs) / 1e9
        val totalSuspendS = ((last.boottimeNs - first.boottimeNs) - (last.monotonicNs - first.monotonicNs)) / 1e9
        val screenOff = segments.filter { !it.interactive }
        val offBootS = screenOff.sumOf { it.boottimeNs } / 1e9
        val offSuspendS = screenOff.sumOf { it.suspendedNs } / 1e9
        val offMaxGapS = (screenOff.maxOfOrNull { it.maxGapNs } ?: 0L) / 1e9

        val details = mutableListOf<String>()
        details += "service running=${HeartbeatService.running} wakelock=${first.wakeLock} charging(first/last)=${first.charging}/${last.charging}"
        details += "samples=${samples.size} wall(BOOTTIME)=${"%.1f".format(totalBootS)}s BOOTTIME-MONOTONIC drift=${"%.3f".format(totalSuspendS)}s"
        segments.forEachIndexed { index, s ->
            details +=
                "segment $index screen=${if (s.interactive) "on" else "off"} ticks=${s.samples} " +
                    "span=${"%.1f".format(s.boottimeNs / 1e9)}s suspended=${"%.3f".format(s.suspendedNs / 1e9)}s " +
                    "maxGap=${"%.2f".format(s.maxGapNs / 1e9)}s lateTicks=${s.lateTicks}"
        }
        val summary =
            "wakelock=${first.wakeLock}: screen-off ${"%.0f".format(offBootS)}s, suspended ${"%.2f".format(offSuspendS)}s, " +
                "max gap ${"%.2f".format(offMaxGapS)}s"
        val status =
            when {
                screenOff.isEmpty() -> ProbeStatus.INFO
                // With a wake lock the CPU must stay up; without one, suspension is the expected result.
                first.wakeLock -> if (offSuspendS < 1.0 && offMaxGapS < 3.0) ProbeStatus.PASS else ProbeStatus.FAIL
                else -> ProbeStatus.INFO
            }
        return ProbeOutcome(status, summary, details)
    }

    private const val LATE_TICK_NS = 2_500_000_000L

    private val heartbeat =
        Probe("k0_heartbeat", Gate.PSW01, "K0 heartbeat (MONOTONIC vs BOOTTIME)", auto = true) { context, _ ->
            analyse(HeartbeatService.csvFile(context))
        }

    val all = listOf(heartbeat)
}
