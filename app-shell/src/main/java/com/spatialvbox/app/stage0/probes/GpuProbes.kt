package com.spatialvbox.app.stage0.probes

import android.content.Context
import com.spatialvbox.app.stage0.Gate
import com.spatialvbox.app.stage0.NativeProbes
import com.spatialvbox.app.stage0.Probe
import com.spatialvbox.app.stage0.ProbeOutcome
import com.spatialvbox.app.stage0.ProbeStatus
import com.spatialvbox.app.stage0.Stage0Store
import java.io.File
import org.json.JSONArray
import org.json.JSONObject

/** PSW-02: GPU access and capability probes backed by `libstage0probe.so`. */
object GpuProbes {
    /** File name of an optional Mesa Turnip ICD, looked up in nativeLibraryDir and `files/stage0/`. */
    const val TURNIP_ICD = "libvulkan_freedreno.so"

    fun turnipIcd(context: Context): File? =
        listOf(
            File(context.applicationInfo.nativeLibraryDir, TURNIP_ICD),
            File(Stage0Store.stage0Dir(context), TURNIP_ICD),
        ).firstOrNull { it.exists() }

    private fun JSONArray.strings(): List<String> = (0 until length()).map { getString(it) }

    private val kgsl =
        Probe("kgsl_access", Gate.PSW02, "/dev/kgsl-3d0 from app sandbox", auto = true) { _, _ ->
            val raw = NativeProbes.kgslProbe()
            val json = JSONObject(raw)
            val node = json.getJSONObject("kgsl")
            val details = mutableListOf<String>()
            details += "mode=${node.optString("mode")} uid=${node.optInt("owner_uid")} gid=${node.optInt("owner_gid")}"
            val opened = node.optBoolean("open_rdwr")
            if (!opened) {
                return@Probe ProbeOutcome(ProbeStatus.FAIL, "open(O_RDWR) denied: ${node.optString("open_error")}", details, raw)
            }
            val info = node.optJSONObject("device_info")
            details += "chip_id=${info?.optString("chip_id")} gpu_model=${node.optString("gpu_model", node.optString("gpu_model_error"))}"
            details += "kgsl ${node.optString("version")} ubwc_mode=${node.optString("ubwc_mode", "n/a")} highest_bank_bit=${node.optString("highest_bank_bit", "n/a")}"
            details += "drawctxt create=${node.optBoolean("drawctxt_create")} destroy=${node.optBoolean("drawctxt_destroy")} ${node.optString("drawctxt_create_error")}"
            val dri = json.getJSONArray("dri_nodes")
            for (i in 0 until dri.length()) {
                val d = dri.getJSONObject(i)
                details += "${d.getString("path")}: open=${d.getBoolean("open_rdwr")} ${d.optString("open_error")}"
            }
            val heap = json.getJSONObject("dma_heap_system")
            details += "/dev/dma_heap/system: open=${heap.optBoolean("open")} alloc=${heap.optBoolean("alloc_4k")} ${heap.optString("open_error")}${heap.optString("alloc_error")}"
            val usable = info != null && node.optBoolean("drawctxt_create")
            ProbeOutcome(
                if (usable) ProbeStatus.PASS else ProbeStatus.WARN,
                "open O_RDWR ok, chip ${info?.optString("chip_id") ?: "?"}, draw context ${if (node.optBoolean("drawctxt_create")) "created" else "refused"}",
                details,
                raw,
            )
        }

    private val ahb =
        Probe("ahb_linear_uds", Gate.PSW02, "Linear AHardwareBuffer + private Unix socket", auto = true) { context, _ ->
            val raw = NativeProbes.ahbUdsProbe(Stage0Store.stage0Dir(context).path)
            val json = JSONObject(raw)
            val linear = json.getJSONObject("linear_allocation")
            val gpuOnly = json.getJSONObject("gpu_only_allocation")
            val socket = json.getJSONObject("private_unix_socket")
            val details =
                listOf(
                    "linear 1920x1080 RGBA8: allocate=${linear.optInt("allocate_rc")} stride=${linear.optInt("stride_pixels")}px " +
                        "bytesPerStride=${linear.optInt("bytes_per_stride")} cpuLock=${linear.optInt("cpu_lock_rc")}",
                    "gpu-only usage: allocate=${gpuOnly.optInt("allocate_rc")} stride=${gpuOnly.optInt("stride_pixels")}px cpuLock=${gpuOnly.optInt("cpu_lock_rc")}",
                    "socket ${socket.optString("path")} mode=${socket.optString("socket_mode")} bind/listen=${socket.optBoolean("bind_listen")} connect=${socket.optBoolean("connect")}",
                    "AHB over socket: send=${socket.optInt("ahb_send_rc", -1)} recv=${socket.optInt("ahb_recv_rc", -1)} " +
                        "sameId=${socket.optBoolean("same_buffer_id")} pixelsMatch=${socket.optBoolean("pixels_match_after_transfer")}",
                    "abstract-namespace bind available=${json.optBoolean("abstract_namespace_bind")} (not used: visible to other apps)",
                )
            val ok =
                linear.optInt("allocate_rc", -1) == 0 && linear.optInt("cpu_lock_rc", -1) == 0 &&
                    socket.optBoolean("pixels_match_after_transfer")
            ProbeOutcome(
                if (ok) ProbeStatus.PASS else ProbeStatus.FAIL,
                "stride ${linear.optInt("stride_pixels")}px, handle passed over private UDS: ${socket.optBoolean("pixels_match_after_transfer")}",
                details,
                raw,
            )
        }

    private fun summariseVulkan(raw: String): ProbeOutcome {
        val json = JSONObject(raw)
        val details = mutableListOf<String>()
        details += "source: ${json.optString("driver_source")}"
        json.optString("error").takeIf { it.isNotEmpty() }?.let { error ->
            val device = json.optJSONObject("device")
            if (device == null) return ProbeOutcome(ProbeStatus.FAIL, error, details, raw)
            details += "error: $error"
        }
        val device = json.getJSONObject("device")
        details += "${device.optString("name")} · Vulkan ${device.optString("api_version")} · ${device.optString("driver_name")} ${device.optString("driver_info")}"
        details += "conformance ${device.optString("conformance_version")} · ${json.optInt("device_extension_count")} device extensions · " +
            "UAB descriptors ${device.optLong("maxUpdateAfterBindDescriptorsInAllPools")}"
        json.optJSONObject("ahb_import")?.let {
            details += "AHB import: ext=${it.optBoolean("extension_present")} stride=${it.optInt("stride_pixels")}px " +
                "props=${it.optInt("get_properties", -99)} image=${it.optInt("create_image", -99)} " +
                "memory=${it.optInt("import_memory", -99)} target=${it.optBoolean("imported_as_render_target")}"
        }
        val sync = json.optJSONObject("render_and_sync")
        sync?.let {
            details += "sync_file: export=${it.optInt("export_sync_fd", -99)} fd=${it.optBoolean("sync_fd_is_file")} " +
                "name='${it.optString("sync_file_name")}' merge=${it.optBoolean("sync_file_merge")} " +
                "signalled=${it.optBoolean("sync_file_poll_signalled")} wait=${it.optDouble("sync_file_wait_ms", 0.0)}ms"
            details += "CPU readback through AHB: ${it.optString("center_pixel_rgba")} expected ${it.optString("expected_rgba")} match=${it.optBoolean("readback_matches")}"
            details += "Vulkan readback (vkCmdCopyImageToBuffer): ${it.optString("vulkan_readback_rgba")} match=${it.optBoolean("vulkan_readback_matches")}"
        }
        json.optJSONObject("sync_fd_capabilities")?.let {
            details += "SYNC_FD fence export/import=${it.optBoolean("fence_exportable")}/${it.optBoolean("fence_importable")} " +
                "semaphore export/import=${it.optBoolean("semaphore_exportable")}/${it.optBoolean("semaphore_importable")}"
        }
        val bench = json.optJSONObject("benchmark_1080p")
        bench?.let {
            details += "benchmark target: ${it.optString("target")}"
            for (name in listOf("light", "medium", "heavy")) {
                it.optJSONObject(name)?.let { s ->
                    details += "  $name (${s.optInt("shader_iterations")} it): avg ${s.optDouble("avg_ms")}ms p95 ${s.optDouble("p95_ms")}ms " +
                        "= ${"%.0f".format(s.optDouble("avg_fps"))} fps over ${s.optInt("frames")} frames"
                }
            }
        }
        json.optJSONObject("vkd3d_proton_reference")?.let {
            details += "VKD3D-Proton reference: Vulkan1.3=${it.optBoolean("vulkan_1_3")} UAB>=1M=${it.optBoolean("update_after_bind_descriptors_ge_1m")}"
            details += "  expected extensions missing: ${it.getJSONArray("expected_extensions_missing").strings().ifEmpty { listOf("none") }}"
            details += "  baseline features missing: ${it.getJSONArray("baseline_features_missing").strings().ifEmpty { listOf("none") }}"
            details += "  optional present: ${it.getJSONArray("optional_extensions_present").strings()}"
            details += "  optional missing: ${it.getJSONArray("optional_extensions_missing").strings()}"
        }
        json.optJSONObject("formats_sampled")?.let { details += "formats: $it" }
        val pipelineOk =
            json.optBoolean("completed") && json.optJSONObject("ahb_import")?.optBoolean("imported_as_render_target") == true &&
                sync?.optBoolean("readback_matches") == true
        val light = bench?.optJSONObject("light")
        val rendersCorrectly = sync?.optBoolean("vulkan_readback_matches") == true
        val sharing =
            when {
                pipelineOk -> "AHB+sync_file ok"
                rendersCorrectly -> "renders correctly but AHB contents differ (buffer layout mismatch)"
                else -> "rendering/AHB path incomplete"
            }
        return ProbeOutcome(
            if (pipelineOk) ProbeStatus.PASS else ProbeStatus.WARN,
            "${device.optString("name")} Vulkan ${device.optString("api_version")}, $sharing" +
                (light?.let { ", light ${"%.2f".format(it.optDouble("avg_ms"))}ms" } ?: ""),
            details,
            raw,
        )
    }

    private val vendor =
        Probe("vulkan_vendor", Gate.PSW02, "Vendor Vulkan driver (L2 wrapper target)", auto = true) { _, _ ->
            summariseVulkan(NativeProbes.gpuProbe("", true))
        }

    // Not auto-run: an experimental userspace GPU driver can crash the process, and a crash on
    // every launch would hide all other results.
    private val turnip =
        Probe("vulkan_turnip", Gate.PSW02, "Mesa Turnip ICD on KGSL (L1)", auto = false) { context, _ ->
            val icd = turnipIcd(context)
                ?: return@Probe ProbeOutcome(
                    ProbeStatus.INFO,
                    "no Turnip ICD bundled ($TURNIP_ICD); L1 not measured in this build",
                )
            summariseVulkan(NativeProbes.gpuProbe(icd.path, true))
        }

    val all = listOf(kgsl, ahb, vendor, turnip)
}
