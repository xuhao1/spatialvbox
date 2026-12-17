package com.spatialvbox.app.control

import org.json.JSONArray
import org.json.JSONObject

/** One top-level window of the Wayland compositor. Window ids are also output ids. */
data class LinuxWindow(
    val id: Int,
    val title: String,
    val appId: String,
    val width: Int,
    val height: Int,
    val scale120: Int,
    val mapped: Boolean,
    val primary: Boolean,
    val presenting: Boolean,
    /** Presented by the GPU straight from the client's buffer (no copy). */
    val direct: Boolean,
    /** `shm`, `dmabuf-mapped`, `host-dmabuf` or `none`. */
    val buffer: String,
)

data class AgentInfo(val kind: String, val connected: Boolean, val endpoint: String, val os: String, val kernel: String, val hosting: String, val version: String, val heartbeats: Long, val rttUs: Long)

data class AvfInfo(
    val level: String,
    val label: String,
    val backendUnlocked: Boolean,
    val hypervisor: String,
    val linuxTerminal: String,
    val protectedVm: String,
    val nonProtectedVm: String,
    val findings: List<String>,
    val blockers: List<String>,
    /** What changed since the previous observation (an OTA, usually); empty when nothing did. */
    val change: String,
    val observations: Long,
)

data class VmSeam(val name: String, val implementation: String, val ok: Boolean, val evidence: String)

data class VmInfo(
    val enabled: Boolean,
    val state: String,
    val detail: String,
    val missing: String,
    val guestOs: String,
    val memoryMb: Int,
    val cpus: Int,
    val sshEntry: String,
    val wantedSshEntry: String,
    val agentTransport: String,
    val bootMs: Long?,
    val qemuVersion: String,
    val runState: String,
    val displaySummary: String,
    val seams: List<VmSeam>,
    val seamsOk: Int,
)

/**
 * Stage 3 parts of a snapshot: display server and its windows, audio, GuestAgent, AVF observer,
 * virtual machine. Kept apart from the Stage 1 and 2 model so those stay exactly as they were.
 */
data class Stage3Info(
    val server: String,
    val waylandScale120: Int,
    val xwaylandInstalled: Boolean,
    val windows: List<LinuxWindow>,
    val waylandSummary: String,
    val textInputActive: Boolean,
    val clipboardGuestSerial: Long,
    val audioEnabled: Boolean,
    val audioUnitState: String,
    val audioUnitDetail: String,
    val pulseInstalled: Boolean,
    val audioSummary: String,
    val agent: AgentInfo,
    val avf: AvfInfo,
    val vm: VmInfo,
) {
    /** The window shown by the main desktop window and the Stage screen. */
    val primaryWindow: LinuxWindow? get() = windows.firstOrNull { it.primary && it.mapped }

    /**
     * Windows that get a PICO window of their own. Tiny helper windows (clipboard tools map a
     * 1x1 one for a moment to be allowed to copy) are not worth a window that flashes by.
     */
    val extraWindows: List<LinuxWindow> get() = windows.filter { it.mapped && !it.primary && it.width >= MIN_WINDOW_PX && it.height >= MIN_WINDOW_PX }

    companion object {
        /** Smallest side, in pixels, of a Linux window that is shown in a PICO window. */
        const val MIN_WINDOW_PX = 48

        val EMPTY: Stage3Info = parse(JSONObject())

        fun parse(root: JSONObject): Stage3Info {
            val desktop = root.obj("desktop")
            val config = desktop.obj("config")
            val display = desktop.obj("display")
            val wayland = display.obj("wayland")
            val counters = wayland.obj("counters")
            val audio = display.obj("audio")
            val audioUnit = desktop.obj("audio")
            val windows =
                wayland.array("windows").objects().map {
                    LinuxWindow(
                        id = it.optInt("id"),
                        title = it.optString("title"),
                        appId = it.optString("app_id"),
                        width = it.optInt("width"),
                        height = it.optInt("height"),
                        scale120 = it.optInt("scale_120", 120),
                        mapped = it.optBoolean("mapped"),
                        primary = it.optBoolean("primary"),
                        presenting = it.optBoolean("presenting"),
                        direct = it.optBoolean("direct"),
                        buffer = it.optString("buffer"),
                    )
                }
            return Stage3Info(
                server = config.optString("server", "X11"),
                waylandScale120 = config.optInt("wayland_scale_120", 120),
                xwaylandInstalled = desktop.obj("installed").optBoolean("xwayland"),
                windows = windows,
                waylandSummary =
                    if (display.isNull("wayland")) {
                        ""
                    } else {
                        "${counters.optLong("clients")} clients · ${counters.optLong("commits")} commits · ${counters.optLong("composed_frames")} composed, " +
                            "${counters.optLong("direct_frames")} zero-copy · ${counters.optLong("shm_buffers")} shm / ${counters.optLong("dmabuf_buffers")} dma-buf buffers"
                    },
                textInputActive = display.obj("text").optBoolean("input_active"),
                clipboardGuestSerial = display.obj("clipboard").optLong("guest_serial"),
                audioEnabled = config.optBoolean("audio"),
                audioUnitState = audioUnit.optString("state"),
                audioUnitDetail = audioUnit.optString("detail"),
                pulseInstalled = desktop.obj("installed").optBoolean("pulseaudio"),
                audioSummary =
                    if (display.isNull("audio") || audio.optString("state").isEmpty()) {
                        ""
                    } else {
                        "${audio.optString("state")} · ${audio.optLong("frames_played")} frames played · ${audio.optLong("streams_opened")} streams · " +
                            "${audio.optLong("xruns")} underruns" + if (audio.optBoolean("pulse_connected")) " · PulseAudio connected" else ""
                    },
                agent = agent(root.obj("agent")),
                avf = avf(root.obj("avf")),
                vm = vm(root.obj("vm")),
            )
        }

        private fun agent(o: JSONObject): AgentInfo {
            val link = o.obj("link")
            val telemetry = link.obj("telemetry")
            return AgentInfo(
                kind = o.optString("kind", "none"),
                connected = link.optBoolean("connected"),
                endpoint = link.optString("endpoint"),
                os = telemetry.optString("os_name"),
                kernel = telemetry.optString("kernel"),
                hosting = telemetry.optString("hosting"),
                version = link.obj("hello").optString("version"),
                heartbeats = link.optLong("heartbeats"),
                rttUs = link.optLong("last_rtt_us"),
            )
        }

        private fun tristate(o: JSONObject, name: String): String = if (o.isNull(name)) "unknown" else if (o.optBoolean(name)) "yes" else "no"

        private fun avf(o: JSONObject): AvfInfo {
            val assessment = o.obj("assessment")
            return AvfInfo(
                level = assessment.optString("level"),
                label = assessment.optString("label"),
                backendUnlocked = assessment.optBoolean("backend_unlocked"),
                hypervisor = assessment.optString("hypervisor"),
                linuxTerminal = assessment.optString("linux_terminal"),
                protectedVm = tristate(assessment, "protected_vm"),
                nonProtectedVm = tristate(assessment, "non_protected_vm"),
                findings = assessment.array("findings").strings(),
                blockers = assessment.array("blockers").strings(),
                change = o.obj("change").optString("summary"),
                observations = o.obj("history").optLong("observations"),
            )
        }

        private fun vm(o: JSONObject): VmInfo {
            val config = o.obj("config")
            val display = o.obj("display")
            val seams = o.array("seams").objects().map { VmSeam(it.optString("name"), it.optString("implementation"), it.optBoolean("ok"), it.optString("evidence")) }
            return VmInfo(
                enabled = config.optBoolean("enabled"),
                state = o.optString("state", "Off"),
                detail = o.optString("detail"),
                missing = if (o.isNull("missing")) "" else o.optString("missing"),
                guestOs = if (o.isNull("guest_os")) "" else o.optString("guest_os"),
                memoryMb = config.optInt("memory_mb"),
                cpus = config.optInt("cpus"),
                sshEntry = o.obj("ssh").optString("entry", "HostExec"),
                wantedSshEntry = config.optString("ssh_entry", "HostExec"),
                agentTransport = config.optString("agent_transport", "Tcp"),
                bootMs = if (o.isNull("boot_ms")) null else o.optLong("boot_ms"),
                qemuVersion = o.obj("qmp").optString("qemu_version"),
                runState = o.obj("qmp").optString("run_state"),
                displaySummary =
                    if (display.optBoolean("connected")) {
                        "VM ${display.optString("vm_mode")} in ${display.optString("sink_mode")} · ${display.optLong("flips")} flips · ${display.optLong("verified")} pixel checks passed, ${display.optLong("failed")} failed"
                    } else {
                        display.optString("last")
                    },
                seams = seams,
                seamsOk = o.optInt("seams_ok"),
            )
        }
    }
}

private fun JSONObject.obj(name: String): JSONObject = optJSONObject(name) ?: JSONObject()
private fun JSONObject.array(name: String): JSONArray = optJSONArray(name) ?: JSONArray()
private fun JSONArray.objects(): List<JSONObject> = (0 until length()).mapNotNull(::optJSONObject)
private fun JSONArray.strings(): List<String> = (0 until length()).map(::optString)
