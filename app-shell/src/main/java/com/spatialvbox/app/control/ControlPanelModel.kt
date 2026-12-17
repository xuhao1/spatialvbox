package com.spatialvbox.app.control

/** Pure presentation helpers of the control panel (unit-tested on the JVM). */
object ControlPanelModel {
    /**
     * `~/.ssh/config` entries for this headset: over the USB bridge (always works, independent of
     * Wi-Fi and VPN), over the local network when Mirrored mode exposes SSH, and the rescue shell.
     */
    fun sshConfig(port: Int, lanAddress: String?, lanReachable: Boolean): String {
        fun host(alias: String, hostName: String, user: String, comment: String) =
            """
            |# $comment
            |Host $alias
            |    HostName $hostName
            |    Port $port
            |    User $user
            |    IdentitiesOnly yes
            """.trimMargin()
        val blocks = mutableListOf(
            host("spatialvbox-usb", "127.0.0.1", "dev", "USB bridge: run the adb forward command first"),
            host("spatialvbox-rescue", "127.0.0.1", "rescue", "L0 rescue shell (works with the Linux guest stopped)"),
        )
        if (lanReachable && lanAddress != null) {
            blocks.add(1, host("spatialvbox", lanAddress, "dev", "Local network (Mirrored mode, or a forwarded port in NAT mode)"))
        }
        return blocks.joinToString("\n\n")
    }

    /**
     * One `adb forward` command per port for the USB bridge. Plain `adb` is used: pico-cli 1.0.0
     * has no adb pass-through command, and it drives the same adb server.
     */
    fun usbForwardCommands(ports: List<Int>, serial: String? = null): List<String> {
        val target = if (serial.isNullOrBlank()) "" else " -s $serial"
        return ports.distinct().sorted().map { "adb$target forward tcp:$it tcp:$it" }
    }

    fun duration(ms: Long): String {
        val seconds = ms / 1000
        return when {
            seconds < 60 -> "${seconds}s"
            seconds < 3600 -> "${seconds / 60}m ${seconds % 60}s"
            else -> "${seconds / 3600}h ${seconds % 3600 / 60}m"
        }
    }

    fun megabytes(mb: Long): String = if (mb >= 1024) "%.1f GB".format(mb / 1024.0) else "$mb MB"

    fun netModeSummary(mode: String): String =
        when (mode) {
            "Mirrored" -> "Shares the headset's network. SSH is offered to the local network through PortGate and advertised over mDNS."
            "Nat" -> "Isolated. Nothing is reachable from other machines except the ports you forward below."
            "Mesh" -> "Like NAT on the local network, plus a user-space Tailscale tunnel inside Linux for a fixed private address."
            "None" -> "Offline sandbox. No listeners, no DNS, no proxy; only the USB bridge if it is enabled."
            else -> ""
        }

    /** One line for the overview: what the desktop is doing and where its pixels go. */
    fun desktopSummary(desktop: DesktopInfo): String {
        if (!desktop.enabled) return "off (Linux and SSH run headless)"
        val services = "X ${desktop.xState.lowercase()}, session ${desktop.sessionState.lowercase()}"
        val output =
            if (desktop.display.attached) "${desktop.display.outputWidth}x${desktop.display.outputHeight} window attached, ${desktop.display.fps} fps"
            else "no window attached (headless, GPU idle)"
        return "${desktop.resolution} · $services · $output · GPU ${desktop.gpuEffective.ifEmpty { "?" }}"
    }

    /** Why a frame rate of zero is the healthy reading for an unchanged screen. */
    fun presentationSummary(display: DisplayTelemetry): String =
        when {
            !display.engine -> "display core not started"
            !display.attached -> "output detached: no GPU context, nothing is submitted"
            display.fps == 0 -> "static screen: 0 frames submitted in the last second" + (display.idleMs?.let { " (idle ${duration(it)})" } ?: "")
            else -> "${display.fps} frames/s, %.1f%% of the screen uploaded per frame, %d rect(s)/s".format(display.damagePercent, display.damageRectsPerSecond)
        }

    fun gpuMemory(bytes: Long, budgetBytes: Long): String {
        val mb = { value: Long -> "%.0f MB".format(value / 1048576.0) }
        return "${mb(bytes)} of ${mb(budgetBytes)} budget"
    }

    fun gpuTierLabel(tier: String): String =
        when (tier) {
            "L1" -> "L1 Turnip + Zink"
            "L2" -> "L2 Vulkan Wrapper"
            "L3" -> "L3 Venus / gfxstream"
            "L4" -> "L4 llvmpipe"
            else -> tier
        }

    fun powerStateSummary(power: PowerInfo): String =
        when (power.state) {
            "ActiveDesktop" -> "Display on, control panel attached."
            "HeadlessRunning" -> when (power.reason) {
                "NoDesktop" -> "Display on, no window attached. Linux and SSH keep running."
                "StayAwake" -> "Display off. Staying awake${if (power.plugged && power.mode != "StayAwake") " because external power is connected" else ""}."
                "SshActive" -> "Display off. ${power.sshSessions} SSH connection(s) are keeping Linux awake."
                "SshLinger" -> "Display off. Last SSH connection closed; sleeping in ${duration(power.timerRemainingMs)}."
                else -> "Running without a desktop."
            }
            "GraceTimer" -> "Display off. Sleeping in ${duration(power.timerRemainingMs)} unless the display comes back."
            "LaptopSleep" -> "Linux is frozen and wake locks are released."
            else -> ""
        }
}
