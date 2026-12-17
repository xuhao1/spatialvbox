package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import com.spatialvbox.app.ui.nav.ConfigCategory

/** Names of the core's enumerated values, as string resources. */
object Labels {
    val NET_MODES = listOf("Mirrored", "Nat", "Mesh", "None")
    val RESOLUTIONS = listOf("720p", "1080p", "2K", "4K")
    val GPU_TIERS = listOf("L1", "L2", "L3", "L4")

    fun netMode(mode: String): UiText =
        when (mode) {
            "Mirrored" -> UiText.of(R.string.net_mode_mirrored)
            "Nat" -> UiText.of(R.string.net_mode_nat)
            "Mesh" -> UiText.of(R.string.net_mode_mesh)
            "None" -> UiText.of(R.string.net_mode_none)
            else -> UiText.Plain(mode.ifEmpty { "—" })
        }

    fun netModeHint(mode: String): UiText =
        when (mode) {
            "Mirrored" -> UiText.of(R.string.net_mode_mirrored_hint)
            "Nat" -> UiText.of(R.string.net_mode_nat_hint)
            "Mesh" -> UiText.of(R.string.net_mode_mesh_hint)
            "None" -> UiText.of(R.string.net_mode_none_hint)
            else -> UiText.Plain("")
        }

    fun powerMode(mode: String): UiText = if (mode == "StayAwake") UiText.of(R.string.power_keep_awake) else UiText.of(R.string.power_smart_sleep)

    fun gpuTier(tier: String): UiText =
        when (tier) {
            "L1" -> UiText.of(R.string.gpu_turnip)
            "L2" -> UiText.of(R.string.gpu_wrapper)
            "L3" -> UiText.of(R.string.gpu_venus)
            "L4" -> UiText.of(R.string.gpu_software)
            else -> UiText.Plain(tier.ifEmpty { "—" })
        }

    fun gpuTierShort(tier: String): UiText =
        when (tier) {
            "L1" -> UiText.of(R.string.gpu_turnip_short)
            "L4" -> UiText.of(R.string.gpu_software)
            else -> gpuTier(tier)
        }

    fun category(category: ConfigCategory): UiText =
        UiText.of(
            when (category) {
                ConfigCategory.General -> R.string.cat_general
                ConfigCategory.Display -> R.string.cat_display
                ConfigCategory.Network -> R.string.cat_network
                ConfigCategory.Power -> R.string.cat_power
                ConfigCategory.Remote -> R.string.cat_remote
                ConfigCategory.InputGame -> R.string.cat_input
                ConfigCategory.Sharing -> R.string.cat_sharing
            }
        )

    /** What the system's virtualization level means for the user, in one sentence. */
    fun avfVerdict(level: String): UiText =
        UiText.of(
            when (level) {
                "NoHypervisor" -> R.string.avf_no_hypervisor
                "HypervisorOnly" -> R.string.avf_hypervisor_only
                "FrameworkLocked" -> R.string.avf_framework_locked
                "ProtectedOnly" -> R.string.avf_protected_only
                "NonProtectedAvailable" -> R.string.avf_non_protected
                "CustomVmReady" -> R.string.avf_ready
                else -> R.string.system_not_checked
            }
        )

    /** What the power state machine is doing now, as a sentence (states of the core's `power.state`). */
    fun powerState(state: String, reason: String, plugged: Boolean, mode: String, sshSessions: Int, remaining: String): UiText =
        when (state) {
            "ActiveDesktop" -> UiText.of(R.string.power_state_active)
            "HeadlessRunning" ->
                when (reason) {
                    "NoDesktop" -> UiText.of(R.string.power_state_no_window)
                    "StayAwake" -> UiText.of(if (plugged && mode != "StayAwake") R.string.power_state_awake_charging else R.string.power_state_awake)
                    "SshActive" -> UiText.of(R.string.power_state_ssh, sshSessions)
                    "SshLinger" -> UiText.of(R.string.power_state_ssh_linger, remaining)
                    else -> UiText.of(R.string.power_state_headless)
                }
            "GraceTimer" -> UiText.of(R.string.power_state_grace, remaining)
            "LaptopSleep" -> UiText.of(R.string.power_state_sleeping)
            else -> UiText.Plain(state.ifEmpty { "—" })
        }

    /** Pixel size of a resolution tier. */
    fun pixels(resolution: String): Pair<Int, Int> =
        when (resolution) {
            "720p" -> 1280 to 720
            "2K" -> 2560 to 1440
            "4K" -> 3840 to 2160
            else -> 1920 to 1080
        }

    /** "0-3" is four cores, "0-3,6" five; unreadable text gives 0. */
    fun cpuCount(set: String): Int =
        set.split(',').sumOf { part ->
            val bounds = part.trim().split('-').mapNotNull { it.trim().toIntOrNull() }
            when (bounds.size) {
                1 -> 1
                2 -> (bounds[1] - bounds[0] + 1).coerceAtLeast(0)
                else -> 0
            }
        }

    fun megabytes(mb: Long): String = if (mb >= 1024) "%.1f GB".format(mb / 1024.0) else "$mb MB"
}
