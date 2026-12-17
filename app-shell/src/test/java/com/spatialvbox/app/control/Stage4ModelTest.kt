package com.spatialvbox.app.control

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class Stage4ModelTest {
    // The Stage 4 parts of a snapshot as the core and the display core produce them in Game Mode.
    private val snapshot =
        """
        {"version":"0.1.0-stage4","uptime_ms":1000,
         "game":{"active":true,"since_ms":1000,"net_mode":"None",
           "config":{"active":true,"launcher":"SteamBigPicture","command":"","mangohud":true},
           "offline_proof":{"active":true,"since_ms":60000,"returns_to":"Mirrored"},
           "reclaim":{"guest_before_mb":1450,"guest_after_mb":310,"available_before_mb":3300,"available_after_mb":4350},
           "session":{"state":"Running","detail":"game session (Steam Big Picture)"},
           "ram_limits":{"soft_mb":8192,"hard_mb":10240},
           "installed":{"game_session":true,"gamepad_shim":true,"fex":true,"steam":false,"proton":true,"mangohud":false}},
         "desktop":{"config":{"presenter":"Auto"},
           "display":{"presenter":{"preference":"auto","vulkan":true,"client_dmabuf_zero_copy":true},
             "display":{"presenter_kind":"vulkan","presenter_counters":{"dmabuf_note":"gpu copy (driver has no importable linear-tiling sampled image for this format)"}},
             "wayland":{"counters":{"client_direct_frames":571,"client_verified":2,"client_verify_failed":0}},
             "gamepad":{"state":"Listening","pads":1,"clients":2,"events_in":41},
             "pointer_lock":2,
             "audio":{"state":"Playing","low_latency":true,"nominal_latency_us":4000,"measured_latency_us_max":9000,"xruns":0,"buffer_grown":0,
               "sink":{"rate":48000,"burst_frames":96,"buffer_frames":192,"low_latency":true}}}}}
        """.trimIndent()

    @Test
    fun parsesTheGameProfileAndTheDisplayCoreFacts() {
        val game = CoreSnapshot.parse(snapshot).game
        assertTrue(game.active && game.offlineProof && game.mangohud)
        assertEquals("SteamBigPicture", game.launcher)
        assertEquals("Mirrored", game.offlineReturnsTo)
        assertEquals(GameReclaim(1450, 310, 3300, 4350), game.reclaim)
        assertEquals(8192L to 10240L, game.ramSoftMb to game.ramHardMb)
        assertEquals(GameInstalled(gameSession = true, gamepadShim = true, fex = true, steam = false, proton = true, mangohud = false), game.installed)
        assertEquals("vulkan", game.presenterKind)
        assertTrue(game.clientZeroCopy)
        assertEquals(571L, game.clientDirectFrames)
        assertEquals(2, game.pointerLockWindow)
        assertEquals(AudioPath(lowLatency = true, state = "Playing", rate = 48000, burstFrames = 96, bufferFrames = 192, lowLatencyPath = true, nominalUs = 4000, measuredMaxUs = 9000, xruns = 0, bufferGrown = 0), game.audio)
    }

    @Test
    fun aSnapshotOfAnEarlierStageIsSimplyNotInGameMode() {
        val game = CoreSnapshot.parse("""{"version":"0.1.0-stage3","desktop":{"display":{}}}""").game
        assertFalse(game.active || game.offlineProof)
        assertNull(game.reclaim)
        assertNull(game.pointerLockWindow)
        assertEquals("Off · the desktop profile is in effect", GameModel.headline(game))
        assertEquals("off", GameModel.gamepad(game))
        assertEquals("free", GameModel.pointer(game, capturedWindow = -1))
        assertEquals("desktop profile · no stream open", GameModel.audio(game.audio))
    }

    @Test
    fun theTextsSayWhatASkepticAsksFor() {
        val game = CoreSnapshot.parse(snapshot).game
        assertEquals("On · Steam Big Picture · session Running · OFFLINE (network mode None)", GameModel.headline(game))
        assertEquals("Linux 1450 → 310 MB (+1140 MB freed) · available 3300 → 4350 MB (+1050 MB)", GameModel.reclaim(game.reclaim))
        assertEquals("ON for 2 min 5 s · network mode None: nothing leaves or reaches Linux · returns to Mirrored", GameModel.offline(game, nowMs = 60_000 + 125_000))
        assertEquals("vendor Vulkan (preference auto) · client buffers presented with no CPU copy", GameModel.presenter(game))
        assertEquals("571 frames · pixel checks 2 passed, 0 failed · gpu copy (driver has no importable linear-tiling sampled image for this format)", GameModel.zeroCopy(game))
        assertEquals("1 controller(s) · 2 Linux program(s) reading · 41 events", GameModel.gamepad(game))
        assertEquals("a Linux program asked for the pointer; click its window to give it", GameModel.pointer(game, capturedWindow = -1))
        assertEquals("captured by Linux window 2 · Ctrl+Alt releases it", GameModel.pointer(game, capturedWindow = 2))
        assertEquals("captured by the main screen · Ctrl+Alt releases it", GameModel.pointer(game, capturedWindow = 0))
        assertEquals("low-latency path · burst 96 frames (2.0 ms) · buffer 192 frames (4.0 ms) · measured max 9.0 ms · 0 underruns", GameModel.audio(game.audio))
    }

    @Test
    fun missingPiecesNameTheScriptThatInstallsThem() {
        val game = CoreSnapshot.parse(snapshot).game
        assertEquals(
            listOf("Steam Big Picture (Pegasus + gameOS): tools/stage4/install-bigpicture.sh", "MangoHud (no overlay): tools/stage4/provision-guest.sh"),
            GameModel.missing(game.installed, game.launcher),
        )
        // A custom command needs neither Steam, Proton nor FEX.
        val nothing = GameInstalled(gameSession = false, gamepadShim = false, fex = false, steam = false, proton = false, mangohud = true)
        assertEquals(2, GameModel.missing(nothing, "Command").size)
        assertEquals(5, GameModel.missing(nothing, "SteamBigPicture").size)
        assertTrue(GameModel.missing(GameInstalled(true, true, true, true, true, true), "SteamBigPicture").isEmpty())
        assertTrue(GameModel.missing(GameInstalled(true, true, true, false, true, true, userNamespaces = false, bigPicture = true), "SteamBigPicture").isEmpty())
    }

    @Test
    fun aKernelWithoutUserNamespacesBlocksValveSteamUnlessPegasusBigPictureIsInstalled() {
        val complete = GameInstalled(true, true, true, true, true, true, userNamespaces = false)
        // Nothing is missing: everything is installed. Without Pegasus Big Picture, user namespaces block Valve's client.
        assertTrue(GameModel.missing(complete, "SteamBigPicture").isEmpty())
        assertTrue(GameModel.blockers(complete, "SteamBigPicture").single().contains("user namespaces"))
        assertTrue(GameModel.blockers(complete, "Command").isEmpty())
        assertTrue(GameModel.blockers(complete.copy(userNamespaces = true), "SteamBigPicture").isEmpty())
        // Native ARM64 Pegasus + gameOS removes the user-namespace blocker.
        assertTrue(GameModel.blockers(complete.copy(bigPicture = true), "SteamBigPicture").isEmpty())
        // The button names what it starts, and an unset command says how to set one.
        assertEquals("Launch Game Mode (custom command)", GameModel.launchLabel("Command"))
        assertEquals("Launch Game Mode (Steam Big Picture)", GameModel.launchLabel("SteamBigPicture"))
        assertEquals("Cyberpunk 2077", GameModel.launcherLabel("Command", GameActions.CYBERPUNK_COMMAND))
        assertTrue(GameModel.commandText("").startsWith("not set"))
        assertEquals("/opt/game/run.sh", GameModel.commandText("/opt/game/run.sh"))
    }

    @Test
    fun reclaimAndPresenterCoverTheOtherStates() {
        assertTrue(GameModel.reclaim(null).startsWith("not measured"))
        assertTrue(GameModel.reclaim(GameReclaim(1450, null, 3300, null)).startsWith("measuring… before: Linux 1450 MB"))
        // More memory in use afterwards (a game started in the meantime) is shown as it is.
        assertEquals("Linux 300 → 5300 MB (-5000 MB freed) · available 4000 → 900 MB (-3100 MB)", GameModel.reclaim(GameReclaim(300, 5300, 4000, 900)))
        val game = CoreSnapshot.parse(snapshot).game
        assertEquals("vendor EGL (preference egl) · client buffers are copied (EGL imports host buffers only)", GameModel.presenter(game.copy(presenterKind = "egl", presenterPreference = "egl")))
        assertEquals("no output attached (preference auto) · client buffers presented with no CPU copy", GameModel.presenter(game.copy(presenterKind = "")))
        assertEquals("no client-allocated buffer presented yet", GameModel.zeroCopy(game.copy(clientDirectFrames = 0)))
        assertEquals("command: vkcube-wayland", GameModel.launcherLabel("Command", "vkcube-wayland"))
        assertEquals("custom command (not set)", GameModel.launcherLabel("Command", " "))
    }
}
