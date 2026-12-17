package com.spatialvbox.app.stage0.probes

import com.spatialvbox.app.stage0.DisplayAb
import com.spatialvbox.app.stage0.Gate
import com.spatialvbox.app.stage0.Probe
import com.spatialvbox.app.stage0.ProbeOutcome
import com.spatialvbox.app.stage0.ProbeStatus

/** PSW-04 (b): whether each presentation path accepted and posted 1080p frames. */
object DisplayProbes {
    private val displayAb =
        Probe("display_ab", Gate.PSW04, "1080p chart: SurfaceRenderTexture vs SurfaceView", auto = true) { _, _ ->
            val status = DisplayAb.status.toSortedMap()
            if (status.isEmpty()) {
                return@Probe ProbeOutcome(ProbeStatus.PENDING, "open the A/B windows from the Display tab")
            }
            // A path counts once it has posted frames, whether its window is still open or already closed.
            val posting = status.filterValues { it.removePrefix("closed; last: ").startsWith("frames=") }
            ProbeOutcome(
                if (posting.size == status.size) ProbeStatus.PASS else ProbeStatus.WARN,
                "${posting.size}/${status.size} paths posted frames: ${status.keys.joinToString()}",
                status.map { "${it.key}: ${it.value}" },
            )
        }

    val all = listOf(displayAb)
}
