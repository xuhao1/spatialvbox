package com.spatialvbox.app.stage0

import android.content.Context

enum class ProbeStatus { PENDING, RUNNING, PASS, WARN, FAIL, INFO }

/** Stage 0 gate a probe belongs to. */
enum class Gate(val label: String, val title: String) {
    PSW01("PSW-01", "Phantom processes & K0 heartbeat"),
    PSW02("PSW-02", "Adreno 840v2 GPU path"),
    PSW03("PSW-03", "Network modes & PortGate"),
    PSW04("PSW-04", "jniLibs exec, proot & display A/B"),
}

/** What a probe measured. [raw] is the unprocessed evidence (native JSON or command output). */
data class ProbeOutcome(
    val status: ProbeStatus,
    val summary: String,
    val details: List<String> = emptyList(),
    val raw: String? = null,
)

data class ProbeResult(
    val id: String,
    val gate: Gate,
    val title: String,
    val outcome: ProbeOutcome,
    val updatedAtMs: Long,
)

/**
 * A single measurement. [auto] probes are side-effect free and run on launch; the others spawn
 * processes, open sockets or take minutes and only run on request.
 */
class Probe(
    val id: String,
    val gate: Gate,
    val title: String,
    val auto: Boolean,
    val run: (context: Context, progress: (String) -> Unit) -> ProbeOutcome,
)
