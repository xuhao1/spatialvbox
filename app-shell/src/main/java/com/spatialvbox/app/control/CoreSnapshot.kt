package com.spatialvbox.app.control

import org.json.JSONArray
import org.json.JSONObject

/**
 * Immutable view of one state snapshot of the Rust core (`Shared::snapshot` in
 * runtime-core/rust/src/daemon.rs), parsed once per snapshot off the main thread so composables
 * only read plain fields.
 */
data class CoreSnapshot(
    val version: String,
    val uptimeMs: Long,
    val runtime: RuntimeInfo,
    val ram: RamInfo,
    val power: PowerInfo,
    val net: NetInfo,
    val ssh: SshInfo,
    val desktop: DesktopInfo,
    /** Stage 3 state; parsed separately so the Stage 1 and 2 model is unchanged. */
    val stage3: Stage3Info = Stage3Info.EMPTY,
    /** Stage 4 state (Game Profile, presenter, gamepad, audio path), parsed separately too. */
    val game: GameInfo = GameInfo.EMPTY,
) {
    companion object {
        fun parse(json: String): CoreSnapshot {
            val root = JSONObject(json)
            val android = root.obj("android").obj("status")
            return CoreSnapshot(
                version = root.optString("version"),
                uptimeMs = root.optLong("uptime_ms"),
                runtime = RuntimeInfo.parse(root.obj("runtime")),
                ram = RamInfo.parse(root.obj("ram")),
                power = PowerInfo.parse(root.obj("power"), android),
                net = NetInfo.parse(root.obj("net"), android),
                ssh = SshInfo.parse(root.obj("ssh")),
                desktop = DesktopInfo.parse(root.obj("desktop"), root.obj("gpu")),
                stage3 = Stage3Info.parse(root),
                game = GameInfo.parse(root),
            )
        }
    }
}

data class RuntimeInfo(
    val backend: String,
    val guestState: String,
    val guestDetail: String,
    val guestOs: String,
    val frozen: Boolean,
    val guestProcs: Int,
    val l0Procs: Int,
    val coreCgroup: String,
    val coreCpus: String,
    val guestCpus: String,
    val cpusetOk: Boolean,
    val systemd: Boolean,
) {
    companion object {
        fun parse(o: JSONObject): RuntimeInfo {
            val cpuset = o.obj("cpuset")
            return RuntimeInfo(
                backend = o.optString("backend"),
                guestState = o.optString("guest_state"),
                guestDetail = o.optString("guest_detail"),
                guestOs = o.text("guest_os"),
                frozen = o.optBoolean("frozen"),
                guestProcs = o.optInt("guest_procs"),
                l0Procs = o.optInt("l0_procs"),
                coreCgroup = cpuset.text("core_cgroup"),
                coreCpus = cpuset.text("core_cpus"),
                guestCpus = cpuset.text("guest_cpus"),
                cpusetOk = cpuset.optBoolean("ok"),
                systemd = o.obj("capabilities").optBoolean("systemd"),
            )
        }
    }
}

data class RamInfo(
    val guestRssMb: Long,
    val guestPssMb: Long?,
    val l0RssMb: Long,
    val coreRssMb: Long,
    val availableMb: Long?,
    val softMb: Long,
    val hardMb: Long,
    val level: String,
    val throttleCycles: Long,
    val top: List<String>,
) {
    /** PSS when sampled, RSS otherwise: the figure the watchdog compares with its limits. */
    val guestMb: Long get() = guestPssMb ?: guestRssMb

    companion object {
        fun parse(o: JSONObject): RamInfo {
            val limits = o.obj("limits")
            return RamInfo(
                guestRssMb = o.optLong("guest_rss_mb"),
                guestPssMb = o.longOrNull("guest_pss_mb"),
                l0RssMb = o.optLong("l0_rss_mb"),
                coreRssMb = o.optLong("core_rss_mb"),
                availableMb = o.longOrNull("mem_available_mb"),
                softMb = limits.optLong("soft_mb"),
                hardMb = limits.optLong("hard_mb"),
                level = o.optString("level"),
                throttleCycles = o.optLong("throttle_cycles"),
                top = o.array("top").objects().map { "${it.optLong("rss_mb")} MB · ${it.optString("name")}" },
            )
        }
    }
}

data class PowerInfo(
    val state: String,
    val reason: String,
    val mode: String,
    val autoStayAwakeOnPower: Boolean,
    val sshDeferral: Boolean,
    val lowBatteryPct: Int,
    val graceMs: Long,
    val sshLingerMs: Long,
    val effectiveStayAwake: Boolean,
    val screenOn: Boolean,
    val plugged: Boolean,
    val batteryPct: Int,
    val sshSessions: Int,
    val timerKind: String?,
    val timerRemainingMs: Long,
    val lastResumeMs: Double?,
    val wakeLockHeld: Boolean,
    val wifiLockHeld: Boolean,
    val signals: List<String>,
    val history: List<String>,
) {
    companion object {
        fun parse(o: JSONObject, androidStatus: JSONObject): PowerInfo {
            val config = o.obj("config")
            val inputs = o.obj("inputs")
            val timer = o.optJSONObject("timer")
            val thaw = o.optJSONObject("last_thaw")
            return PowerInfo(
                state = o.optString("state"),
                reason = o.optString("reason"),
                mode = config.optString("mode"),
                autoStayAwakeOnPower = config.optBoolean("auto_stay_awake_on_power"),
                sshDeferral = config.optBoolean("ssh_deferral"),
                lowBatteryPct = config.optInt("low_battery_pct"),
                graceMs = config.optLong("grace_ms"),
                sshLingerMs = config.optLong("ssh_linger_ms"),
                effectiveStayAwake = o.optBoolean("effective_stay_awake"),
                screenOn = inputs.optBoolean("screen_on"),
                plugged = inputs.optBoolean("plugged"),
                batteryPct = inputs.optInt("battery_pct"),
                sshSessions = inputs.optInt("ssh_sessions"),
                timerKind = timer?.optString("kind"),
                timerRemainingMs = timer?.optLong("remaining_ms") ?: 0,
                lastResumeMs = thaw?.optDouble("resume_latency_ms")?.takeUnless { it.isNaN() },
                wakeLockHeld = androidStatus.optBoolean("wake_lock"),
                wifiLockHeld = androidStatus.optBoolean("wifi_lock"),
                signals = o.array("signal_log").objects().takeLast(4).reversed().map { entry ->
                    val confirmations = entry.obj("confirmed_after_ms")
                    val later = confirmations.keys().asSequence().joinToString { "$it +${confirmations.optLong(it)} ms" }
                    "screen ${if (entry.optBoolean("screen_on")) "on" else "off"} · first: ${entry.optString("first_source")}" +
                        if (later.isEmpty()) "" else " · then $later"
                },
                history = o.array("history").objects().takeLast(5).reversed().map {
                    "${it.optString("from")} → ${it.optString("to")}${it.optString("reason").let { r -> if (r.isEmpty()) "" else " ($r)" }} · ${it.optString("cause")}"
                },
            )
        }
    }
}

data class GateListener(val rule: String, val bind: String, val target: String, val allow: String, val listening: Boolean, val accepted: Long, val denied: Long, val active: Long, val error: String)

data class PortRule(val id: String, val label: String, val port: Int, val targetPort: Int, val allow: List<String>, val enabled: Boolean)

data class NetInfo(
    val mode: String,
    val dnsSync: Boolean,
    val usbBridge: Boolean,
    val proxyEnabled: Boolean,
    val proxyHttp: String,
    val proxySocks: String,
    val noProxy: String,
    val resolvConf: String,
    val notes: List<String>,
    val listeners: List<GateListener>,
    val rules: List<PortRule>,
    val mdnsWanted: String,
    val mdnsRegistered: String,
    val mdnsError: String,
    val meshState: String,
    val meshDetail: String,
    val meshIps: List<String>,
    val meshAuthUrl: String,
    val lanAddresses: List<String>,
    val vpnActive: Boolean,
    val usbConnected: Boolean,
    val usbPorts: List<Int>,
    val sshPort: Int,
) {
    companion object {
        fun parse(o: JSONObject, androidStatus: JSONObject): NetInfo {
            val config = o.obj("config")
            val proxy = config.obj("proxy")
            val mesh = o.obj("mesh")
            val usb = o.obj("usb")
            return NetInfo(
                mode = config.optString("mode"),
                dnsSync = config.optBoolean("dns_sync"),
                usbBridge = config.optBoolean("usb_bridge"),
                proxyEnabled = proxy.optBoolean("enabled"),
                proxyHttp = proxy.optString("http"),
                proxySocks = proxy.optString("socks"),
                noProxy = o.obj("guest_env").optString("NO_PROXY"),
                resolvConf = o.text("resolv_conf"),
                notes = o.array("notes").strings(),
                listeners = o.array("gate").objects().map {
                    GateListener(
                        rule = it.optString("rule"),
                        bind = it.optString("bind"),
                        target = it.optString("target"),
                        allow = it.array("allow").strings().joinToString(", "),
                        listening = it.optBoolean("listening"),
                        accepted = it.optLong("accepted"),
                        denied = it.optLong("denied"),
                        active = it.optLong("active"),
                        error = it.text("error"),
                    )
                },
                rules = config.array("rules").objects().map {
                    PortRule(it.optString("id"), it.optString("label"), it.optInt("port"), it.optInt("target_port"), it.array("allow").strings(), it.optBoolean("enabled"))
                },
                mdnsWanted = o.optJSONObject("mdns")?.let { "${it.optString("name")} ${it.optString("service_type")} :${it.optInt("port")}" }.orEmpty(),
                mdnsRegistered = androidStatus.text("mdns_registered"),
                mdnsError = androidStatus.text("mdns_error"),
                meshState = mesh.optString("state"),
                meshDetail = mesh.optString("detail"),
                meshIps = mesh.array("ips").strings(),
                meshAuthUrl = mesh.optString("auth_url"),
                lanAddresses = o.array("lan_addresses").strings(),
                vpnActive = o.optBoolean("vpn_active"),
                usbConnected = usb.optBoolean("connected"),
                usbPorts = usb.array("ports").let { ports -> (0 until ports.length()).map(ports::optInt) },
                sshPort = config.optInt("ssh_port", 8022),
            )
        }
    }
}

data class SshKey(val type: String, val comment: String, val fingerprint: String)

data class SshSession(val pid: Int, val target: String, val kind: String, val command: String, val tty: String)

data class SshConnection(val pid: Int, val client: String, val sessions: List<SshSession>)

data class SshInfo(
    val running: Boolean,
    val listen: String,
    val port: Int,
    val hostKeyFingerprint: String,
    val error: String,
    val keys: List<SshKey>,
    val connections: List<SshConnection>,
    val log: List<String>,
) {
    companion object {
        fun parse(o: JSONObject) = SshInfo(
            running = o.optBoolean("running"),
            listen = o.text("listen"),
            port = o.optInt("port", 8022),
            hostKeyFingerprint = o.optString("host_key_fingerprint"),
            error = o.text("error"),
            keys = o.array("keys").objects().map { SshKey(it.optString("key_type"), it.optString("comment"), it.optString("fingerprint")) },
            connections = o.array("connections").objects().map { connection ->
                SshConnection(
                    pid = connection.optInt("pid"),
                    client = connection.optString("client"),
                    sessions = connection.array("sessions").objects().map {
                        SshSession(it.optInt("pid"), it.optString("target"), it.optString("kind"), it.optString("command"), it.text("tty"))
                    },
                )
            },
            // Each entry is "<epoch ms> <sshd line>"; the panel shows the line only.
            log = o.array("log").strings().takeLast(6).map { it.substringAfter(' ') },
        )
    }
}

private fun JSONObject.obj(name: String): JSONObject = optJSONObject(name) ?: JSONObject()
private fun JSONObject.array(name: String): JSONArray = optJSONArray(name) ?: JSONArray()
private fun JSONObject.text(name: String): String = if (isNull(name)) "" else optString(name)
private fun JSONObject.longOrNull(name: String): Long? = if (isNull(name)) null else optLong(name)
private fun JSONArray.objects(): List<JSONObject> = (0 until length()).mapNotNull(::optJSONObject)
private fun JSONArray.strings(): List<String> = (0 until length()).map(::optString)

/** One rung of the GPU ladder as the core evaluated it. */
data class GpuRung(val tier: String, val title: String, val available: Boolean, val reason: String, val probe: String)

/** Live numbers of the display core (`desktop.display` in the snapshot). */
data class DisplayTelemetry(
    val engine: Boolean,
    val attached: Boolean,
    val outputWidth: Int,
    val outputHeight: Int,
    val source: String,
    val transport: String,
    val fps: Int,
    val frames: Long,
    val fullFrames: Long,
    val damagePercent: Double,
    val damageRectsPerSecond: Int,
    val presentUsAvg: Int,
    val presentUsMax: Int,
    val idleMs: Long?,
    val gpuBytes: Long,
    val gpuBudgetBytes: Long,
    val errors: Long,
    val lastError: String,
    val renderer: String,
    val srgbFullRange: Boolean,
    val x11State: String,
    val x11Detail: String,
    val inputEvents: Long,
    val inputDropped: Long,
    val scanoutState: String,
    val scanoutFlips: Long,
    val pixelCheck: String,
) {
    companion object {
        fun parse(o: JSONObject): DisplayTelemetry {
            val display = o.obj("display")
            val presenter = runCatching { JSONObject(display.text("presenter").ifEmpty { "{}" }) }.getOrDefault(JSONObject())
            val x11 = o.obj("x11")
            val input = o.obj("input")
            val scanout = o.obj("scanout")
            val check = display.optJSONObject("pixel_check")
            return DisplayTelemetry(
                engine = o.has("display"),
                attached = display.optBoolean("attached"),
                outputWidth = display.optInt("output_width"),
                outputHeight = display.optInt("output_height"),
                source = display.text("source"),
                transport = display.text("transport"),
                fps = display.optInt("fps"),
                frames = display.optLong("frames"),
                fullFrames = display.optLong("full_frames"),
                damagePercent = display.optDouble("damage_percent", 0.0),
                damageRectsPerSecond = display.optInt("damage_rects_per_s"),
                presentUsAvg = display.optInt("present_us_avg"),
                presentUsMax = display.optInt("present_us_max"),
                idleMs = display.longOrNull("idle_us")?.let { it / 1000 },
                gpuBytes = o.optLong("gpu_bytes"),
                gpuBudgetBytes = o.optLong("gpu_budget_bytes"),
                errors = display.optLong("errors"),
                lastError = display.text("last_error"),
                renderer = presenter.text("renderer"),
                srgbFullRange = presenter.optBoolean("dataspace_is_srgb_full_range"),
                x11State = x11.text("state"),
                x11Detail = x11.text("detail"),
                inputEvents = input.optLong("events"),
                inputDropped = input.optLong("dropped"),
                scanoutState = scanout.text("state"),
                scanoutFlips = scanout.optLong("flips"),
                pixelCheck =
                    when {
                        check == null -> ""
                        check.optBoolean("cpu_match") && (check.optBoolean("gpu_match") || !check.optBoolean("gpu_checked")) ->
                            "match (frame ${check.optInt("frame")}, CRC %08x)".format(check.optLong("guest_crc"))
                        else -> "MISMATCH guest %08x host-cpu %08x host-gpu %08x".format(check.optLong("guest_crc"), check.optLong("host_cpu_crc"), check.optLong("host_gpu_crc"))
                    },
            )
        }
    }
}

/** Desktop services, display output and GPU ladder (`desktop` and `gpu` in the snapshot). */
data class DesktopInfo(
    val enabled: Boolean,
    val resolution: String,
    val width: Int,
    val height: Int,
    val backend: String,
    val framebufferKind: String,
    val xInstalled: Boolean,
    val sessionInstalled: Boolean,
    val codeServerInstalled: Boolean,
    val xState: String,
    val xDetail: String,
    val sessionState: String,
    val sessionDetail: String,
    val codeServerEnabled: Boolean,
    val codeServerPort: Int,
    val codeServerRequiresPassword: Boolean,
    val codeServerState: String,
    val codeServerDetail: String,
    val codeServerUrl: String,
    val codeServerHealthy: Boolean,
    val codeServerPassword: String,
    val gpuEstimateMb: Long,
    val gpuBudgetMb: Long,
    val display: DisplayTelemetry,
    val gpuRequested: String,
    val gpuEffective: String,
    val gpuFellBack: Boolean,
    val gpuAutoFallback: Boolean,
    val gpuSysmem: Boolean,
    val gpuProbing: Boolean,
    val gpuNotes: List<String>,
    val gpuLadder: List<GpuRung>,
) {
    companion object {
        fun parse(o: JSONObject, gpu: JSONObject): DesktopInfo {
            val config = o.obj("config")
            val installed = o.obj("installed")
            val code = o.obj("code_server")
            val codeConfig = config.obj("code_server")
            val codeStatus = code.obj("status")
            val gpuConfig = gpu.obj("config")
            val plan = gpu.obj("plan")
            return DesktopInfo(
                enabled = config.optBoolean("enabled"),
                resolution = config.text("resolution").ifEmpty { "1080p" },
                width = o.optInt("width", 1920),
                height = o.optInt("height", 1080),
                backend = config.text("backend").ifEmpty { "SurfaceRenderTexture" },
                framebufferKind = config.text("framebuffer"),
                xInstalled = installed.optBoolean("x_server"),
                sessionInstalled = installed.optBoolean("session"),
                codeServerInstalled = installed.optBoolean("code_server"),
                xState = o.obj("x").text("state"),
                xDetail = o.obj("x").text("detail"),
                sessionState = o.obj("session").text("state"),
                sessionDetail = o.obj("session").text("detail"),
                codeServerEnabled = codeConfig.optBoolean("enabled"),
                codeServerPort = codeConfig.optInt("port", 8080),
                codeServerRequiresPassword = codeConfig.optBoolean("require_password", true),
                codeServerState = codeStatus.text("state"),
                codeServerDetail = codeStatus.text("detail"),
                codeServerUrl = code.text("url"),
                codeServerHealthy = code.optBoolean("healthy"),
                codeServerPassword = code.text("password"),
                gpuEstimateMb = o.optLong("gpu_estimate_mb"),
                gpuBudgetMb = o.optLong("gpu_budget_mb", 200),
                display = DisplayTelemetry.parse(o.obj("display")),
                gpuRequested = plan.text("requested").ifEmpty { gpuConfig.text("tier") },
                gpuEffective = plan.text("effective"),
                gpuFellBack = plan.optBoolean("fell_back"),
                gpuAutoFallback = gpuConfig.optBoolean("auto_fallback", true),
                gpuSysmem = gpuConfig.optBoolean("tu_sysmem"),
                gpuProbing = gpu.optBoolean("probing"),
                gpuNotes = plan.array("notes").strings(),
                gpuLadder =
                    plan.array("ladder").objects().map {
                        GpuRung(
                            tier = it.text("tier"),
                            title = it.text("title"),
                            available = it.optBoolean("available"),
                            reason = it.text("reason"),
                            probe = it.optJSONObject("probe")?.text("detail").orEmpty(),
                        )
                    },
            )
        }
    }
}
