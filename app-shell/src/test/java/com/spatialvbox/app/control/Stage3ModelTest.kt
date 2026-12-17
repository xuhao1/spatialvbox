package com.spatialvbox.app.control

import com.spatialvbox.app.functions.AppFunctionModel
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class Stage3ModelTest {
    private val snapshot =
        """
        {"version":"0.1.0-stage3","uptime_ms":1000,
         "desktop":{"config":{"server":"Wayland","wayland_scale_120":180,"audio":true},
           "installed":{"xwayland":true,"pulseaudio":true},
           "audio":{"state":"Running","detail":"pid 7"},
           "display":{
             "wayland":{"counters":{"clients":3,"commits":10,"composed_frames":8,"direct_frames":2,"shm_buffers":4,"dmabuf_buffers":3},
               "windows":[
                 {"id":1,"title":"Xwayland","app_id":"","width":1920,"height":1080,"scale_120":120,"mapped":true,"primary":true,"presenting":true,"direct":false,"buffer":"shm"},
                 {"id":2,"title":"zerocopy","app_id":"svbox","width":640,"height":360,"scale_120":120,"mapped":true,"primary":false,"presenting":true,"direct":true,"buffer":"host-dmabuf"},
                 {"id":3,"title":"gone","app_id":"","width":10,"height":10,"scale_120":120,"mapped":false,"primary":false,"presenting":false,"direct":false,"buffer":"none"}]},
             "clipboard":{"guest_serial":4},
             "text":{"input_active":true},
             "audio":{"state":"playing","frames_played":48000,"streams_opened":1,"xruns":0,"pulse_connected":true}}},
         "agent":{"kind":"rust","link":{"connected":true,"endpoint":"unix:/run/svbox/agent.sock","heartbeats":12,"last_rtt_us":140,
           "hello":{"version":"0.1.0"},"telemetry":{"os_name":"Ubuntu 24.04","kernel":"6.1","hosting":"proot"}}},
         "avf":{"assessment":{"level":"FrameworkLocked","label":"framework present, locked","backend_unlocked":false,"hypervisor":"gunyah",
           "linux_terminal":"installed, disabled","protected_vm":true,"non_protected_vm":false,"findings":["a","b"],"blockers":["permission"]},
           "history":{"observations":2},"change":{"summary":"build changed"}},
         "vm":{"config":{"enabled":true,"memory_mb":512,"cpus":2,"ssh_entry":"PortForward","agent_transport":"Tcp"},
           "state":"Running","detail":"pid 9","guest_os":"Alpine","boot_ms":41000,"ssh":{"entry":"PortForward"},
           "qmp":{"qemu_version":"8.2.2","run_state":"running"},
           "display":{"connected":true,"vm_mode":"1280x800","sink_mode":"1920x1080","flips":7,"verified":2,"failed":0},
           "seams":[{"name":"ExecBackend","implementation":"QemuTcgBackend","ok":true,"evidence":"vm-exec"},
                    {"name":"ScanoutSink","implementation":"RFB bridge","ok":false,"evidence":""}],"seams_ok":1}}
        """.trimIndent()

    @Test
    fun parsesTheStage3PartsOfASnapshot() {
        val parsed = CoreSnapshot.parse(snapshot).stage3
        assertEquals("Wayland", parsed.server)
        assertEquals(180, parsed.waylandScale120)
        assertEquals(3, parsed.windows.size)
        assertEquals(1, parsed.primaryWindow?.id)
        assertEquals(listOf(2), parsed.extraWindows.map { it.id })
        assertTrue(parsed.extraWindows.single().direct)
        assertEquals("3 clients · 10 commits · 8 composed, 2 zero-copy · 4 shm / 3 dma-buf buffers", parsed.waylandSummary)
        assertEquals(4, parsed.clipboardGuestSerial)
        assertTrue(parsed.textInputActive)
        assertEquals("playing · 48000 frames played · 1 streams · 0 underruns · PulseAudio connected", parsed.audioSummary)
        assertEquals("rust agent 0.1.0 · Ubuntu 24.04 · proot · 12 heartbeats · last round trip 140 µs", Stage3Model.agentSummary(parsed.agent))
        assertEquals("FrameworkLocked", parsed.avf.level)
        assertEquals("yes", parsed.avf.protectedVm)
        assertEquals("no", parsed.avf.nonProtectedVm)
        assertEquals("build changed", parsed.avf.change)
        assertTrue(Stage3Model.avfVerdict(parsed.avf).contains("stays on the proot backend"))
        assertEquals("Running · pid 9 · Alpine · booted in 41.0 s", Stage3Model.vmSummary(parsed.vm))
        assertEquals("PortForward", parsed.vm.sshEntry)
        assertEquals(2, parsed.vm.seams.size)
        assertEquals(1, parsed.vm.seamsOk)
        assertEquals("VM 1280x800 in 1920x1080 · 7 flips · 2 pixel checks passed, 0 failed", parsed.vm.displaySummary)
    }

    @Test
    fun aStage2SnapshotParsesToTheDefaults() {
        val parsed = CoreSnapshot.parse("""{"version":"0.1.0-stage2","desktop":{"config":{}}}""").stage3
        assertEquals("X11", parsed.server)
        assertEquals(emptyList<LinuxWindow>(), parsed.windows)
        assertNull(parsed.primaryWindow)
        assertEquals("", parsed.waylandSummary)
        assertFalse(parsed.agent.connected)
        assertEquals("unknown", parsed.avf.protectedVm)
        assertEquals("off", Stage3Model.vmSummary(parsed.vm))
        assertEquals("HostExec", parsed.vm.sshEntry)
    }

    @Test
    fun scaleLabelsAreShort() {
        assertEquals(listOf("1x", "1.25x", "1.5x", "2x"), listOf(120, 150, 180, 240).map(Stage3Model::scaleLabel))
    }

    @Test
    fun migrationCardSummarisesExportInspectAndPlan() {
        val export = JSONObject("""{"bundle":"/b","ms":812,"manual_packages":120,"extras":12,"dotfiles":3,"userdata":{"files":40,"content_bytes":5242880}}""")
        val inspect = JSONObject("""{"ok":true,"files":40,"files_verified":40,"problems":[]}""")
        val plan = JSONObject("""{"target":"linux-vm","steps":["a","b","c"],"script":"/b/reconstruct.sh"}""")
        assertEquals(
            listOf(
                "bundle  /b",
                "export  40 files, 5 MB of /home and /workspace · 120 packages to reinstall · 12 extra tools · 3 dotfiles · 812 ms",
                "inspect OK · 40 of 40 files verified by SHA-256",
                "plan    linux-vm: 3 steps · /b/reconstruct.sh",
            ),
            Stage3Model.migrationLines(export, inspect, plan, ""),
        )
        assertEquals(listOf("failed: no space"), Stage3Model.migrationLines(null, null, null, "no space"))
    }

    @Test
    fun functionArgumentsAcceptTheNamesPeopleUse() {
        assertEquals("StayAwake", AppFunctionModel.powerMode("stay-awake"))
        assertEquals("StayAwake", AppFunctionModel.powerMode("StayAwake"))
        assertEquals("LaptopSleep", AppFunctionModel.powerMode("Laptop Sleep"))
        assertNull(AppFunctionModel.powerMode("turbo"))
        assertEquals("Nat", AppFunctionModel.networkMode("NAT"))
        assertEquals("None", AppFunctionModel.networkMode("none"))
        assertNull(AppFunctionModel.networkMode("bridged"))
    }

    @Test
    fun statusDocumentCarriesWhatAnAssistantNeeds() {
        val status = AppFunctionModel.status(CoreSnapshot.parse(snapshot), stageActive = true, desktopWindowOpen = false)
        assertEquals("Wayland", status.getString("display_server"))
        assertEquals(2, status.getInt("linux_windows"))
        assertTrue(status.getBoolean("stage_active"))
        assertEquals("FrameworkLocked", status.getString("avf_level"))
        assertEquals("Running", status.getString("vm_state"))
    }
}
