package com.spatialvbox.app.control

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DesktopModelTest {
    @Test
    fun desktopAndGpuSectionsAreParsed() {
        val desktop = CoreSnapshot.parse(SNAPSHOT).desktop
        assertTrue(desktop.enabled)
        assertEquals("1080p", desktop.resolution)
        assertEquals(1920 to 1080, desktop.width to desktop.height)
        assertEquals("SurfaceRenderTexture", desktop.backend)
        assertTrue(desktop.xInstalled && desktop.sessionInstalled && desktop.codeServerInstalled)
        assertEquals("Running", desktop.xState)
        assertEquals("XFCE4", desktop.sessionDetail)
        assertEquals(31L, desktop.gpuEstimateMb)
        assertEquals(200L, desktop.gpuBudgetMb)

        assertTrue(desktop.codeServerEnabled && desktop.codeServerHealthy)
        assertEquals("http://127.0.0.1:8080/", desktop.codeServerUrl)
        assertEquals("example-only", desktop.codeServerPassword)

        val display = desktop.display
        assertTrue(display.engine && display.attached)
        assertEquals(1920 to 1080, display.outputWidth to display.outputHeight)
        assertEquals(90, display.fps)
        assertEquals(44.4, display.damagePercent, 0.1)
        assertEquals(852, display.presentUsAvg)
        assertEquals(16L, display.idleMs)
        assertEquals("Adreno (TM) 840", display.renderer)
        assertTrue(display.srgbFullRange)
        assertEquals("Running", display.x11State)
        assertEquals(1443L, display.inputEvents)
        assertEquals("match (frame 200, CRC e421da66)", display.pixelCheck)

        assertEquals("L2", desktop.gpuRequested)
        assertEquals("L4", desktop.gpuEffective)
        assertTrue(desktop.gpuFellBack && desktop.gpuAutoFallback)
        assertEquals(4, desktop.gpuLadder.size)
        assertEquals("Turnip Adreno (TM) 840, Vulkan 1.4.368", desktop.gpuLadder[0].probe)
        assertFalse(desktop.gpuLadder[1].available)
        assertTrue(desktop.gpuLadder[1].reason.contains("wrapper"))
        assertEquals(1, desktop.gpuNotes.size)
    }

    @Test
    fun aSnapshotFromStage1HasADisabledDesktop() {
        val desktop = CoreSnapshot.parse("{}").desktop
        assertFalse(desktop.enabled)
        assertEquals("1080p", desktop.resolution)
        assertEquals(1920 to 1080, desktop.width to desktop.height)
        assertEquals("SurfaceRenderTexture", desktop.backend)
        assertFalse(desktop.display.engine)
        assertEquals("", desktop.display.pixelCheck)
        assertTrue(desktop.gpuLadder.isEmpty())
        assertEquals("off (Linux and SSH run headless)", ControlPanelModel.desktopSummary(desktop))
        assertEquals("display core not started", ControlPanelModel.presentationSummary(desktop.display))
    }

    @Test
    fun summariesExplainZeroFramesAndDetachedOutputs() {
        val desktop = CoreSnapshot.parse(SNAPSHOT).desktop
        assertEquals(
            "1080p · X running, session running · 1920x1080 window attached, 90 fps · GPU L4",
            ControlPanelModel.desktopSummary(desktop),
        )
        assertEquals(
            "90 frames/s, 44.4% of the screen uploaded per frame, 90 rect(s)/s",
            ControlPanelModel.presentationSummary(desktop.display),
        )
        val static = desktop.display.copy(fps = 0, idleMs = 75_000)
        assertEquals("static screen: 0 frames submitted in the last second (idle 1m 15s)", ControlPanelModel.presentationSummary(static))
        val detached = desktop.display.copy(attached = false)
        assertEquals("output detached: no GPU context, nothing is submitted", ControlPanelModel.presentationSummary(detached))
        assertTrue(ControlPanelModel.desktopSummary(desktop.copy(display = detached)).contains("no window attached (headless, GPU idle)"))
    }

    @Test
    fun pixelCheckMismatchIsSpelledOut() {
        val mismatch = SNAPSHOT.replace("\"cpu_match\":true", "\"cpu_match\":false").replace("\"host_cpu_crc\":3827423846", "\"host_cpu_crc\":16909060")
        assertEquals("MISMATCH guest e421da66 host-cpu 01020304 host-gpu e421da66", CoreSnapshot.parse(mismatch).desktop.display.pixelCheck)
    }

    @Test
    fun gpuLabelsAndMemoryAreReadable() {
        assertEquals("L1 Turnip + Zink", ControlPanelModel.gpuTierLabel("L1"))
        assertEquals("L4 llvmpipe", ControlPanelModel.gpuTierLabel("L4"))
        assertEquals("", ControlPanelModel.gpuTierLabel(""))
        assertEquals("32 MB of 200 MB budget", ControlPanelModel.gpuMemory(33_177_600, 209_715_200))
        assertEquals("0 MB of 200 MB budget", ControlPanelModel.gpuMemory(0, 209_715_200))
    }

    private companion object {
        /** `desktop` and `gpu` as the core reports them (trimmed from a snapshot taken on the headset). */
        val SNAPSHOT =
            """
            {"version":"0.1.0-stage2",
             "desktop":{
               "config":{"enabled":true,"resolution":"1080p","backend":"SurfaceRenderTexture","framebuffer":"Memfd",
                 "code_server":{"enabled":true,"port":8080,"require_password":true}},
               "installed":{"x_server":true,"session":true,"code_server":true},
               "width":1920,"height":1080,
               "x":{"state":"Running","detail":"Xvfb :0 (3840x2160 allocation)","pid":768,"restarts":0,"log":[]},
               "session":{"state":"Running","detail":"XFCE4","pid":781,"restarts":0,"log":[]},
               "code_server":{"status":{"state":"Running","detail":"answering on 127.0.0.1:8080 after 1 s","pid":10085},
                 "url":"http://127.0.0.1:8080/","healthy":true,"password":"example-only"},
               "framebuffer":{"kind":"memfd","generation":1},
               "gpu_budget_mb":200,"gpu_estimate_mb":31,
               "display":{"version":"0.1.0-stage2","gpu_bytes":33177600,"gpu_budget_bytes":209715200,
                 "display":{"attached":true,"output_width":1920,"output_height":1080,"mode_width":1920,"mode_height":1080,
                   "source":"windowed","transport":"shared-memory (damage upload)","frames":9273,"full_frames":12,"fps":90,
                   "damage_rects_per_s":90,"damage_pixels_per_s":82944000,"damage_percent":44.44444274902344,
                   "present_us_avg":852,"present_us_max":3357,"idle_us":16000,"errors":0,"last_error":"",
                   "presenter":"{\"renderer\":\"Adreno (TM) 840\",\"dataspace_is_srgb_full_range\":true,\"format\":1}",
                   "pixel_check":{"frame":200,"guest_crc":3827423846,"host_cpu_crc":3827423846,"host_gpu_crc":3827423846,
                     "gpu_checked":true,"cpu_match":true,"gpu_match":true}},
                 "x11":{"state":"Running","detail":"1920x1080 via x11 (3840 px stride)","connects":1,"presenting":true},
                 "input":{"events":1443,"errors":0,"dropped":0,"pending":0},
                 "scanout":{"state":"Listening","flips":781,"verified":21,"failed":0}}},
             "gpu":{"config":{"tier":"L2","auto_fallback":true,"tu_sysmem":false},"probing":false,
               "plan":{"requested":"L2","effective":"L4","fell_back":true,
                 "notes":["L2 is unavailable (no Vulkan wrapper ICD in the guest); using L4 instead."],
                 "ladder":[
                   {"tier":"L1","title":"Mesa Turnip (KGSL) + Zink","available":true,"reason":"","probe":{"ok":true,"detail":"Turnip Adreno (TM) 840, Vulkan 1.4.368"}},
                   {"tier":"L2","title":"Vulkan Wrapper -> vendor Adreno driver","available":false,"reason":"no Vulkan wrapper ICD in the guest","probe":null},
                   {"tier":"L3","title":"Venus / gfxstream","available":false,"reason":"no Venus render server","probe":null},
                   {"tier":"L4","title":"llvmpipe / lavapipe (CPU)","available":true,"reason":"","probe":{"ok":true,"detail":"llvmpipe (LLVM 20.1.2, 128 bits), Vulkan 1.4.318"}}]}}}
            """.trimIndent()
    }
}
