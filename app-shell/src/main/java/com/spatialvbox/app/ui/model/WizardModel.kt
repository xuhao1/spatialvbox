package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot

enum class Template { Ubuntu, Gaming, Alpine, Restore }

enum class Presentation { Window, MultiWindow, Curved }

/** What the wizard has collected. Nothing is sent to the core before "Install" on the last step. */
data class WizardDraft(
    val template: Template = Template.Ubuntu,
    val resolution: String = "1080p",
    val presentation: Presentation = Presentation.Window,
    val gpuTier: String = "L1",
    val softMb: Int = WizardModel.DEFAULT_SOFT_MB,
    val audio: Boolean = true,
    val lowLatencyAudio: Boolean = false,
    val vmMemoryMb: Int = 1024,
    val vmCpus: Int = 2,
    val netMode: String = "Mirrored",
    val dnsSync: Boolean = true,
    val usbBridge: Boolean = true,
    val proxy: Boolean = false,
    val proxyHttp: String = "",
    val proxySocks: String = "",
    val sshKey: String = "",
    val reinstall: Boolean = false,
)

/**
 * One step of the commit plan: a core operation with its arguments, or one of the local steps
 * whose name starts with `@` (wait for Linux, open the desktop, enter Game Mode, ...).
 */
data class PlanOp(val op: String, val args: Map<String, Any> = emptyMap())

enum class StepStatus { Pending, Active, Done, Failed, Manual }

data class InstallStep(val label: UiText, val status: StepStatus, val detail: UiText? = null)

/** A template card of step 1: what it is, its badge, and whether it can be chosen now. */
data class TemplateCard(val template: Template, val title: UiText, val subtitle: UiText, val badge: UiText, val badgeTone: Tone, val selectable: Boolean, val recommended: Boolean = false)

object WizardModel {
    const val DEFAULT_SOFT_MB = 3072
    const val MIN_SOFT_MB = 3072
    const val MAX_SOFT_MB = 5120
    const val SOFT_STEP_MB = 256
    /** The hard limit follows the soft one at the distance of the defaults (3072 / 5120 MB). */
    const val HARD_GAP_MB = 2048

    const val WAIT_RUNNING = "@wait_running"
    const val OPEN_DESKTOP = "@open_desktop"
    const val ENTER_STAGE = "@enter_stage"
    const val LAUNCH_GAME = "@launch_game"

    fun snapSoft(mb: Int): Int = (((mb.coerceIn(MIN_SOFT_MB, MAX_SOFT_MB) - MIN_SOFT_MB + SOFT_STEP_MB / 2) / SOFT_STEP_MB) * SOFT_STEP_MB + MIN_SOFT_MB).coerceAtMost(MAX_SOFT_MB)

    fun hardMb(softMb: Int): Int = snapSoft(softMb) + HARD_GAP_MB

    /** A draft that starts from what the runtime is configured with now. */
    fun draftFrom(s: CoreSnapshot?): WizardDraft {
        s ?: return WizardDraft()
        return WizardDraft(
            resolution = s.desktop.resolution,
            presentation = if (s.stage3.server == "Wayland") Presentation.MultiWindow else Presentation.Window,
            gpuTier = s.desktop.gpuRequested.ifEmpty { "L1" },
            softMb = snapSoft(s.ram.softMb.toInt()),
            audio = s.stage3.audioEnabled,
            lowLatencyAudio = s.game.audio.lowLatency,
            vmMemoryMb = s.stage3.vm.memoryMb.takeIf { it > 0 } ?: 1024,
            vmCpus = s.stage3.vm.cpus.takeIf { it > 0 } ?: 2,
            netMode = s.net.mode.ifEmpty { "Mirrored" },
            dnsSync = s.net.dnsSync,
            usbBridge = s.net.usbBridge,
            proxy = s.net.proxyEnabled,
            proxyHttp = s.net.proxyHttp,
            proxySocks = s.net.proxySocks,
        )
    }

    fun cards(s: CoreSnapshot?): List<TemplateCard> {
        val guestInstalled = s != null && s.runtime.guestState != "NotInstalled"
        val gameMissing = s?.let { PrepareModel.game(it).size } ?: 0
        val vmMissing = s?.stage3?.vm?.missing.orEmpty()
        fun text(id: Int, vararg args: Any) = UiText.Res(id, args.toList())
        return listOf(
            TemplateCard(
                Template.Ubuntu, text(R.string.machine_ubuntu), text(R.string.tpl_ubuntu_hint),
                text(if (guestInstalled) R.string.tpl_installed else R.string.status_not_installed), if (guestInstalled) Tone.Running else Tone.Idle, selectable = true, recommended = true,
            ),
            TemplateCard(
                Template.Gaming, text(R.string.machine_gaming), text(R.string.tpl_gaming_hint),
                when {
                    !guestInstalled -> text(R.string.tpl_needs_ubuntu)
                    gameMissing == 0 -> text(R.string.tpl_ready)
                    else -> text(R.string.tpl_missing, gameMissing)
                },
                if (guestInstalled && gameMissing == 0) Tone.Running else Tone.Attention, selectable = guestInstalled,
            ),
            TemplateCard(
                Template.Alpine, text(R.string.machine_alpine), text(R.string.tpl_alpine_hint),
                when {
                    !guestInstalled -> text(R.string.tpl_needs_ubuntu)
                    vmMissing.isEmpty() -> text(R.string.tpl_image_ready)
                    else -> text(R.string.status_setup_required)
                },
                if (guestInstalled && vmMissing.isEmpty()) Tone.Running else Tone.Attention, selectable = guestInstalled && vmMissing.isEmpty(),
            ),
            TemplateCard(Template.Restore, text(R.string.tpl_restore), text(R.string.tpl_restore_hint), text(R.string.tpl_verify_only), Tone.Idle, selectable = true),
        )
    }

    /**
     * The operations "Install" sends, in order (spec 5.4). A failed step stops the run there.
     * The restore template has no plan: it only verifies a backup.
     */
    fun plan(draft: WizardDraft, guestState: String): List<PlanOp> {
        if (draft.template == Template.Restore) return emptyList()
        val ops = ArrayList<PlanOp>()
        ops +=
            PlanOp(
                "net_set",
                mapOf(
                    "mode" to draft.netMode, "dns_sync" to draft.dnsSync, "usb_bridge" to draft.usbBridge,
                    "proxy" to mapOf("enabled" to draft.proxy, "http" to draft.proxyHttp.trim(), "socks" to draft.proxySocks.trim()),
                ),
            )
        if (draft.template != Template.Alpine) {
            ops += PlanOp("ram_set", mapOf("soft_mb" to snapSoft(draft.softMb), "hard_mb" to hardMb(draft.softMb)))
            ops += PlanOp("gpu_set", mapOf("tier" to draft.gpuTier))
            ops +=
                PlanOp(
                    "desktop_set",
                    mapOf(
                        "resolution" to draft.resolution,
                        "server" to if (draft.presentation == Presentation.Window) "X11" else "Wayland",
                        "audio" to draft.audio,
                        "audio_low_latency" to draft.lowLatencyAudio,
                    ),
                )
        }
        if (draft.sshKey.isNotBlank()) ops += PlanOp("ssh_key_add", mapOf("key" to draft.sshKey.trim()))
        when {
            draft.reinstall && draft.template == Template.Ubuntu -> ops += PlanOp("guest_reinstall")
            guestState != "Running" -> ops += PlanOp("guest_start")
        }
        ops += PlanOp(WAIT_RUNNING)
        when (draft.template) {
            Template.Ubuntu -> {
                ops += PlanOp("desktop_set", mapOf("enabled" to true))
                ops += PlanOp(if (draft.presentation == Presentation.Curved) ENTER_STAGE else OPEN_DESKTOP)
            }
            Template.Gaming -> ops += PlanOp(LAUNCH_GAME)
            Template.Alpine -> {
                ops += PlanOp("vm_set", mapOf("memory_mb" to draft.vmMemoryMb, "cpus" to draft.vmCpus))
                ops += PlanOp("vm_set", mapOf("enabled" to true))
            }
            Template.Restore -> Unit
        }
        return ops
    }

    /**
     * The progress checklist of the last step, derived from the snapshot alone. The core has
     * no percentage, so a step is waiting, in progress, done or failed; components that must be
     * installed from a computer show as [StepStatus.Manual].
     */
    fun installSteps(s: CoreSnapshot?, template: Template, started: Boolean): List<InstallStep> {
        fun text(id: Int) = UiText.of(id)
        val state = s?.runtime?.guestState.orEmpty()
        val detail = s?.runtime?.guestDetail.orEmpty().takeIf { it.isNotBlank() }?.let { UiText.Plain(it) }
        val unpack =
            when {
                !started -> StepStatus.Pending
                state == "Installing" -> StepStatus.Active
                state == "NotInstalled" || state.isEmpty() -> StepStatus.Pending
                else -> StepStatus.Done
            }
        val boot =
            when {
                !started -> StepStatus.Pending
                state == "Running" -> StepStatus.Done
                state == "Failed" -> StepStatus.Failed
                state == "Starting" -> StepStatus.Active
                else -> StepStatus.Pending
            }
        val steps = arrayListOf(InstallStep(text(R.string.step_unpack), unpack, detail.takeIf { unpack == StepStatus.Active }), InstallStep(text(R.string.step_boot), boot, detail.takeIf { boot != StepStatus.Done && boot != StepStatus.Pending }))
        if (template != Template.Alpine) {
            val desktop =
                when {
                    boot != StepStatus.Done || s == null -> StepStatus.Pending
                    s.desktop.xState == "Running" && s.desktop.sessionState == "Running" -> StepStatus.Done
                    s.desktop.xState == "Failed" || s.desktop.sessionState == "Failed" -> StepStatus.Failed
                    s.desktop.enabled -> StepStatus.Active
                    else -> StepStatus.Pending
                }
            steps += InstallStep(text(R.string.step_desktop), desktop)
        } else {
            val vm =
                when {
                    boot != StepStatus.Done || s == null -> StepStatus.Pending
                    s.stage3.vm.state == "Running" -> StepStatus.Done
                    s.stage3.vm.state == "Failed" -> StepStatus.Failed
                    s.stage3.vm.enabled -> StepStatus.Active
                    else -> StepStatus.Pending
                }
            steps += InstallStep(text(R.string.step_vm), vm)
        }
        val missing = s?.let { PrepareModel.items(machineOf(template), it) }.orEmpty()
        val components =
            when {
                boot != StepStatus.Done -> StepStatus.Pending
                missing.isEmpty() -> StepStatus.Done
                else -> StepStatus.Manual
            }
        steps += InstallStep(text(R.string.step_components), components, if (components == StepStatus.Manual) UiText.of(R.string.step_components_manual, missing.size) else null)
        return steps
    }

    fun machineOf(template: Template): MachineId =
        when (template) {
            Template.Gaming -> MachineId.GameMode
            Template.Alpine -> MachineId.AlpineVm
            else -> MachineId.Ubuntu
        }

    fun finished(steps: List<InstallStep>): Boolean = steps.none { it.status == StepStatus.Pending || it.status == StepStatus.Active || it.status == StepStatus.Failed }

    fun failed(steps: List<InstallStep>): Boolean = steps.any { it.status == StepStatus.Failed }
}
