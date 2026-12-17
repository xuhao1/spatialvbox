package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.nav.ConfigCategory

enum class ResourceKind { Cpu, Memory, Network, Power, Graphics, Gamepad, Ssh }

/**
 * One tile of the resource strip. [progress], [softMark] and [hardMark] are fractions of the
 * bar (memory only); tapping the tile opens [target].
 */
data class ResourceTile(
    val kind: ResourceKind,
    val label: UiText,
    val value: UiText,
    val tone: Tone = Tone.Idle,
    val progress: Float? = null,
    val softMark: Float? = null,
    val hardMark: Float? = null,
    val target: ConfigCategory = ConfigCategory.General,
)

/** The four readings under a machine's hero card (spec 4.4). */
object ResourceModel {
    fun tiles(id: MachineId, s: CoreSnapshot): List<ResourceTile> =
        when (id) {
            MachineId.Ubuntu -> listOf(cpu(s), memory(s), network(s), power(s))
            MachineId.GameMode -> listOf(graphics(s), gameMemory(s), gamepad(s), network(s))
            MachineId.AlpineVm -> vm(s)
        }

    fun cpu(s: CoreSnapshot): ResourceTile {
        val set = s.runtime.guestCpus.ifEmpty { s.runtime.coreCpus }
        val count = Labels.cpuCount(set)
        val value = if (count > 0) UiText.of(R.string.res_cpu_value, count, set) else UiText.Plain("—")
        return ResourceTile(ResourceKind.Cpu, UiText.of(R.string.res_cpu), value, if (s.runtime.cpusetOk) Tone.Idle else Tone.Attention)
    }

    fun memoryTone(level: String): Tone =
        when (level) {
            "Normal", "" -> Tone.Running
            "Warn" -> Tone.Attention
            else -> Tone.Error
        }

    fun memory(s: CoreSnapshot): ResourceTile {
        val ram = s.ram
        // The bar spans a little past the hard limit so both marks are visible inside it.
        val span = (ram.hardMb * 1.1f).coerceAtLeast(1f)
        return ResourceTile(
            ResourceKind.Memory,
            UiText.of(R.string.res_memory),
            UiText.of(R.string.res_memory_value, Labels.megabytes(ram.guestMb), Labels.megabytes(ram.hardMb)),
            memoryTone(ram.level),
            progress = (ram.guestMb / span).coerceIn(0f, 1f),
            softMark = (ram.softMb / span).coerceIn(0f, 1f),
            hardMark = (ram.hardMb / span).coerceIn(0f, 1f),
        )
    }

    private fun gameMemory(s: CoreSnapshot): ResourceTile {
        val reclaim = s.game.reclaim
        val after = reclaim?.guestAfterMb
        val base = memory(s)
        if (reclaim == null || after == null) return base
        val freed = (reclaim.guestBeforeMb - after).coerceAtLeast(0)
        return base.copy(value = UiText.of(R.string.res_memory_freed, Labels.megabytes(s.ram.guestMb), freed))
    }

    fun network(s: CoreSnapshot): ResourceTile {
        val offline = s.game.offlineProof
        return ResourceTile(
            ResourceKind.Network,
            UiText.of(R.string.res_network),
            Labels.netMode(if (offline) "None" else s.net.mode),
            if (offline) Tone.Attention else Tone.Idle,
            target = ConfigCategory.Network,
        )
    }

    fun power(s: CoreSnapshot): ResourceTile {
        val power = s.power
        val source = if (power.plugged) R.string.res_power_value_charging else R.string.res_power_value
        return ResourceTile(ResourceKind.Power, UiText.of(R.string.res_power), UiText.of(source, Labels.powerMode(power.mode), power.batteryPct), target = ConfigCategory.Power)
    }

    private fun graphics(s: CoreSnapshot): ResourceTile {
        val value =
            when (s.game.presenterKind) {
                "vulkan" -> UiText.Plain("Vulkan")
                "egl" -> UiText.Plain("EGL")
                else -> UiText.of(R.string.res_graphics_idle)
            }
        return ResourceTile(ResourceKind.Graphics, UiText.of(R.string.res_graphics), value, target = ConfigCategory.Display)
    }

    private fun gamepad(s: CoreSnapshot): ResourceTile {
        val pads = s.game.gamepadPads
        val value = if (pads > 0) UiText.of(R.string.res_gamepad_value, pads) else UiText.of(R.string.res_gamepad_none)
        return ResourceTile(ResourceKind.Gamepad, UiText.of(R.string.res_gamepad), value, if (pads > 0) Tone.Running else Tone.Idle, target = ConfigCategory.InputGame)
    }

    private fun vm(s: CoreSnapshot): List<ResourceTile> {
        val vm = s.stage3.vm
        return listOf(
            ResourceTile(ResourceKind.Cpu, UiText.of(R.string.res_cpu), if (vm.cpus > 0) UiText.of(R.string.res_vm_cpu_value, vm.cpus) else UiText.Plain("—")),
            ResourceTile(ResourceKind.Memory, UiText.of(R.string.res_memory), if (vm.memoryMb > 0) UiText.Plain(Labels.megabytes(vm.memoryMb.toLong())) else UiText.Plain("—")),
            network(s),
            ResourceTile(
                ResourceKind.Ssh, UiText.of(R.string.res_ssh_entry),
                UiText.of(if (vm.sshEntry == "PortForward") R.string.ssh_entry_vm else R.string.ssh_entry_ubuntu),
                target = ConfigCategory.Remote,
            ),
        )
    }
}
