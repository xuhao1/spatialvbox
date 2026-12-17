package com.spatialvbox.app.control

import org.json.JSONObject

/** What Game Mode needs in the guest, as the core finds it on disk. */
data class GameInstalled(
    val gameSession: Boolean,
    val gamepadShim: Boolean,
    val fex: Boolean,
    val steam: Boolean,
    val proton: Boolean,
    val mangohud: Boolean,
    /** Whether the headset's kernel has user namespaces; Valve's graphical Steam client needs them. */
    val userNamespaces: Boolean = true,
    /** Native ARM64 Pegasus Frontend + gameOS Steam Big Picture launcher (needs no user namespaces). */
    val bigPicture: Boolean = false,
    /** Whether the Cyberpunk 2077 quick-launch script is installed in the guest. */
    val cyberpunk2077: Boolean = false,
)

/** RAM figures around entering Game Mode. `null` = not measured yet. */
data class GameReclaim(val guestBeforeMb: Long, val guestAfterMb: Long?, val availableBeforeMb: Long, val availableAfterMb: Long?)

/** The low-latency audio path as the display core reports it. */
data class AudioPath(val lowLatency: Boolean, val state: String, val rate: Int, val burstFrames: Int, val bufferFrames: Int, val lowLatencyPath: Boolean, val nominalUs: Int, val measuredMaxUs: Int, val xruns: Long, val bufferGrown: Long)

/**
 * Stage 4 state of a snapshot: the Game Profile (`game`), and what the display core reports
 * about the presenter, zero-copy presentation, the gamepad bridge and the audio path. Parsed
 * separately so the model of the earlier stages is unchanged.
 */
data class GameInfo(
    val active: Boolean,
    val sinceMs: Long,
    val launcher: String,
    val command: String,
    val mangohud: Boolean,
    val offlineProof: Boolean,
    val offlineSinceMs: Long,
    val offlineReturnsTo: String,
    val netMode: String,
    val sessionState: String,
    val sessionDetail: String,
    val reclaim: GameReclaim?,
    val ramSoftMb: Long,
    val ramHardMb: Long,
    val installed: GameInstalled,
    // Display core.
    val presenterPreference: String,
    val presenterKind: String,
    val vulkanAvailable: Boolean,
    val clientZeroCopy: Boolean,
    val clientDirectFrames: Long,
    val clientPixelChecks: Long,
    val clientPixelFailures: Long,
    val dmabufNote: String,
    val gamepadState: String,
    val gamepadPads: Int,
    val gamepadClients: Int,
    val gamepadEvents: Long,
    val pointerLockWindow: Int?,
    val audio: AudioPath,
) {
    companion object {
        val EMPTY = parse(JSONObject())

        fun parse(root: JSONObject): GameInfo {
            val game = root.obj("game")
            val config = game.obj("config")
            val offline = game.obj("offline_proof")
            val installed = game.obj("installed")
            val session = game.obj("session")
            val reclaim = game.optJSONObject("reclaim")
            val limits = game.obj("ram_limits")
            val desktop = root.obj("desktop")
            val display = desktop.obj("display")
            val presenter = display.obj("presenter")
            val main = display.obj("display")
            val counters = display.obj("wayland").obj("counters")
            val gamepad = display.obj("gamepad")
            val audio = display.obj("audio")
            val sink = audio.obj("sink")
            fun optLong(o: JSONObject, key: String): Long? = if (o.has(key) && !o.isNull(key)) o.optLong(key) else null
            return GameInfo(
                active = game.optBoolean("active"),
                sinceMs = game.optLong("since_ms"),
                launcher = config.optString("launcher", "SteamBigPicture"),
                command = config.optString("command"),
                mangohud = config.optBoolean("mangohud", true),
                offlineProof = offline.optBoolean("active"),
                offlineSinceMs = offline.optLong("since_ms"),
                offlineReturnsTo = if (offline.isNull("returns_to")) "" else offline.optString("returns_to"),
                netMode = game.optString("net_mode"),
                sessionState = session.optString("state"),
                sessionDetail = session.optString("detail"),
                reclaim = reclaim?.let { GameReclaim(it.optLong("guest_before_mb"), optLong(it, "guest_after_mb"), it.optLong("available_before_mb"), optLong(it, "available_after_mb")) },
                ramSoftMb = limits.optLong("soft_mb"),
                ramHardMb = limits.optLong("hard_mb"),
                installed =
                    GameInstalled(
                        gameSession = installed.optBoolean("game_session"),
                        gamepadShim = installed.optBoolean("gamepad_shim"),
                        fex = installed.optBoolean("fex"),
                        steam = installed.optBoolean("steam"),
                        proton = installed.optBoolean("proton"),
                        mangohud = installed.optBoolean("mangohud"),
                        userNamespaces = installed.optBoolean("user_namespaces", true),
                        bigPicture = installed.optBoolean("big_picture"),
                        cyberpunk2077 = installed.optBoolean("cyberpunk2077"),
                    ),
                presenterPreference = presenter.optString("preference", desktop.obj("config").optString("presenter", "auto").lowercase()),
                presenterKind = main.optString("presenter_kind"),
                vulkanAvailable = presenter.optBoolean("vulkan"),
                clientZeroCopy = presenter.optBoolean("client_dmabuf_zero_copy"),
                clientDirectFrames = counters.optLong("client_direct_frames"),
                clientPixelChecks = counters.optLong("client_verified"),
                clientPixelFailures = counters.optLong("client_verify_failed"),
                dmabufNote = main.obj("presenter_counters").optString("dmabuf_note"),
                gamepadState = gamepad.optString("state", "Off"),
                gamepadPads = gamepad.optInt("pads"),
                gamepadClients = gamepad.optInt("clients"),
                gamepadEvents = gamepad.optLong("events_in"),
                pointerLockWindow = if (display.has("pointer_lock") && !display.isNull("pointer_lock")) display.optInt("pointer_lock") else null,
                audio =
                    AudioPath(
                        lowLatency = audio.optBoolean("low_latency"),
                        state = audio.optString("state", "Off"),
                        rate = sink.optInt("rate"),
                        burstFrames = sink.optInt("burst_frames"),
                        bufferFrames = sink.optInt("buffer_frames"),
                        lowLatencyPath = sink.optBoolean("low_latency"),
                        nominalUs = audio.optInt("nominal_latency_us"),
                        measuredMaxUs = audio.optInt("measured_latency_us_max"),
                        xruns = audio.optLong("xruns"),
                        bufferGrown = audio.optLong("buffer_grown"),
                    ),
            )
        }
    }
}

/** Display text of the Game tab and the Game Mode strip. Pure, unit-tested. */
object GameModel {
    fun launcherLabel(launcher: String, command: String): String =
        when (launcher) {
            "Command" ->
                when {
                    command.isBlank() -> "custom command (not set)"
                    command.trim() == GameActions.CYBERPUNK_COMMAND -> "Cyberpunk 2077"
                    else -> "command: $command"
                }
            else -> "Steam Big Picture"
        }

    /** One line that says what Game Mode is doing right now. */
    fun headline(game: GameInfo): String =
        if (!game.active) {
            "Off · the desktop profile is in effect"
        } else {
            listOf("On", launcherLabel(game.launcher, game.command), "session ${game.sessionState.ifEmpty { "starting" }}", if (game.offlineProof) "OFFLINE (network mode None)" else "network ${game.netMode}")
                .joinToString(" · ")
        }

    /** What is missing in the guest for Game Mode, each with the script that provides it. */
    fun missing(installed: GameInstalled, launcher: String): List<String> =
        buildList {
            if (!installed.gameSession) add("the game session launcher: tools/stage4/provision-guest.sh")
            if (!installed.gamepadShim) add("the gamepad shim (controllers will not reach Linux): tools/stage4/provision-guest.sh")
            if (launcher != "Command") {
                if (!installed.fex) add("FEX-Emu (x86 translation): tools/stage4/provision-guest.sh")
                if (!installed.bigPicture && !installed.steam) add("Steam Big Picture (Pegasus + gameOS): tools/stage4/install-bigpicture.sh")
                if (!installed.proton) add("Proton (Wine + VKD3D-Proton): tools/stage4/provision-guest.sh")
            }
            if (!installed.mangohud) add("MangoHud (no overlay): tools/stage4/provision-guest.sh")
        }

    /**
     * What stands in the way of the chosen launcher although everything is installed. Valve's
     * graphical Steam client needs user namespaces; installing native ARM64 Pegasus + gameOS
     * (`bigPicture`) removes that blocker completely.
     */
    fun blockers(installed: GameInstalled, launcher: String): List<String> =
        buildList {
            if (launcher != "Command" && !installed.bigPicture && !installed.userNamespaces) {
                add("Valve's graphical Steam client needs kernel user namespaces. Install native ARM64 Steam Big Picture (Pegasus + gameOS) with tools/stage4/install-bigpicture.sh, or start a game with the custom command launcher.")
            }
        }

    /** Label of the one-tap button: it names what the session will start. */
    fun launchLabel(launcher: String): String = if (launcher == "Command") "Launch Game Mode (custom command)" else "Launch Game Mode (Steam Big Picture)"

    /** The custom command as the Game tab shows it. */
    fun commandText(command: String): String = command.ifBlank { "not set. From a computer: tools/stage1/s1.py game_set launcher=Command command=<program>" }

    fun reclaim(reclaim: GameReclaim?): String =
        when {
            reclaim == null -> "not measured (Game Mode has not been entered since the service started)"
            reclaim.guestAfterMb == null || reclaim.availableAfterMb == null ->
                "measuring… before: Linux ${reclaim.guestBeforeMb} MB, ${reclaim.availableBeforeMb} MB available to the system"
            else ->
                "Linux ${reclaim.guestBeforeMb} → ${reclaim.guestAfterMb} MB (${signed(reclaim.guestBeforeMb - reclaim.guestAfterMb)} MB freed) · " +
                    "available ${reclaim.availableBeforeMb} → ${reclaim.availableAfterMb} MB (${signed(reclaim.availableAfterMb - reclaim.availableBeforeMb)} MB)"
        }

    private fun signed(value: Long) = if (value >= 0) "+$value" else value.toString()

    fun offline(game: GameInfo, nowMs: Long): String =
        if (game.offlineProof) {
            val seconds = if (game.offlineSinceMs > 0) (nowMs - game.offlineSinceMs).coerceAtLeast(0) / 1000 else 0
            "ON for ${seconds / 60} min ${seconds % 60} s · network mode None: nothing leaves or reaches Linux · returns to ${game.offlineReturnsTo.ifEmpty { "the previous mode" }}"
        } else {
            "off · network mode ${game.netMode.ifEmpty { "?" }}"
        }

    fun presenter(game: GameInfo): String {
        val kind =
            when (game.presenterKind) {
                "vulkan" -> "vendor Vulkan"
                "egl" -> "vendor EGL"
                else -> "no output attached"
            }
        val zeroCopy =
            when {
                game.presenterKind == "egl" -> "client buffers are copied (EGL imports host buffers only)"
                game.clientZeroCopy -> "client buffers presented with no CPU copy"
                game.vulkanAvailable -> "client dma-buf import not offered by the driver"
                else -> "Vulkan presenter not available"
            }
        return "$kind (preference ${game.presenterPreference}) · $zeroCopy"
    }

    fun zeroCopy(game: GameInfo): String =
        if (game.clientDirectFrames == 0L) {
            "no client-allocated buffer presented yet"
        } else {
            "${game.clientDirectFrames} frames · pixel checks ${game.clientPixelChecks} passed, ${game.clientPixelFailures} failed" + if (game.dmabufNote.isEmpty()) "" else " · ${game.dmabufNote}"
        }

    fun gamepad(game: GameInfo): String =
        when (game.gamepadState) {
            "Listening" -> "${game.gamepadPads} controller(s) · ${game.gamepadClients} Linux program(s) reading · ${game.gamepadEvents} events"
            "Off", "" -> "off"
            else -> game.gamepadState
        }

    fun pointer(game: GameInfo, capturedWindow: Int): String =
        when {
            capturedWindow >= 0 -> "captured by ${if (capturedWindow == 0) "the main screen" else "Linux window $capturedWindow"} · Ctrl+Alt releases it"
            game.pointerLockWindow != null -> "a Linux program asked for the pointer; click its window to give it"
            else -> "free"
        }

    fun audio(audio: AudioPath): String {
        if (audio.burstFrames == 0 || audio.rate == 0) return if (audio.lowLatency) "low latency requested · no stream open" else "desktop profile · no stream open"
        fun ms(frames: Int) = "%.1f".format(frames * 1000.0 / audio.rate)
        val path = if (audio.lowLatencyPath) "low-latency path" else "normal path"
        val measured = if (audio.measuredMaxUs > 0) " · measured max %.1f ms".format(audio.measuredMaxUs / 1000.0) else ""
        return "$path · burst ${audio.burstFrames} frames (${ms(audio.burstFrames)} ms) · buffer ${audio.bufferFrames} frames (${ms(audio.bufferFrames)} ms)$measured · ${audio.xruns} underruns" +
            if (audio.bufferGrown > 0) " · buffer grown ${audio.bufferGrown}×" else ""
    }
}

private fun JSONObject.obj(name: String): JSONObject = optJSONObject(name) ?: JSONObject()
