package com.spatialvbox.app.stage0.probes

import android.content.Context
import android.content.pm.ApplicationInfo
import com.spatialvbox.app.stage0.Gate
import com.spatialvbox.app.stage0.NativeProbes
import com.spatialvbox.app.stage0.Probe
import com.spatialvbox.app.stage0.ProbeOutcome
import com.spatialvbox.app.stage0.ProbeStatus
import com.spatialvbox.app.stage0.Stage0Store
import java.io.File
import org.json.JSONObject

/**
 * Locations and environment of the L0 proot toolchain shipped in `jniLibs`.
 * proot and its loader are only ever executed from nativeLibraryDir; the guest rootfs lives in
 * the app data directory and is loaded by `proot-loader` through mmap.
 */
class ProotRuntime(context: Context) {
    val nativeLibDir = File(context.applicationInfo.nativeLibraryDir)
    val proot = File(nativeLibDir, "libproot.so")
    val loader = File(nativeLibDir, "libproot-loader.so")
    // Canonical path on purpose. Inside the app's mount namespace /data/user/0 is a symlink to
    // /data/data, and proot canonicalises the rootfs path: link2symlink targets recorded under
    // /data/user/0/... would not match it and every emulated hard link would resolve to ENOENT.
    private val stage0Dir: File = Stage0Store.stage0Dir(context).canonicalFile
    val rootfs = File(stage0Dir, "rootfs")
    val rootfsStamp = File(stage0Dir, "rootfs.installed")
    /** Tarball pushed by `tools/stage0/push-rootfs.sh` (app-specific external storage). */
    val rootfsTarball = File(context.getExternalFilesDir(null), "stage0/rootfs.tar.gz")
    private val tmpDir = File(context.cacheDir, "proot-tmp").apply { mkdirs() }

    private val env =
        mapOf(
            "PROOT_LOADER" to loader.path,
            "PROOT_TMP_DIR" to tmpDir.path,
            // Hard links are emulated with symlinks kept next to the rootfs (app domains may not link()).
            "PROOT_L2S_DIR" to File(rootfs, ".l2s").path,
            "LD_LIBRARY_PATH" to nativeLibDir.path,
        )

    /** Runs a host (bionic) binary under proot with a fake root identity. */
    fun host(args: List<String>, timeoutMs: Long = 30_000): ExecResult =
        ProcessRunner.exec(listOf(proot.path, "--link2symlink", "-0") + args, env, timeoutMs)

    /** Runs a shell script inside the guest rootfs. */
    fun guest(script: String, timeoutMs: Long = 60_000): ExecResult =
        ProcessRunner.exec(
            listOf(
                proot.path, "--kill-on-exit", "--link2symlink", "-0",
                "-r", rootfs.path,
                "-b", "/dev", "-b", "/proc", "-b", "/sys",
                "-w", "/root",
                "/usr/bin/env", "-i",
                "HOME=/root",
                "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                "LANG=C.UTF-8", "TERM=xterm-256color",
                "/bin/sh", "-c", script,
            ),
            env,
            timeoutMs,
        )

    /** True when the rootfs was unpacked for this exact (canonical) location. */
    val rootfsInstalled: Boolean
        get() = rootfsStamp.exists() && rootfsStamp.readText().contains("at ${rootfs.path}\n")

    /** Unpacks [rootfsTarball] with the host `tar` running under proot so hard links become symlinks. */
    fun installRootfs(): ExecResult {
        rootfs.deleteRecursively()
        rootfsStamp.delete()
        File(rootfs, ".l2s").mkdirs()
        val result =
            host(
                listOf("/system/bin/tar", "-xzf", rootfsTarball.path, "-C", rootfs.path, "--exclude=./dev/*", "--exclude=dev/*"),
                timeoutMs = 300_000,
            )
        // tar reports non-zero for device nodes it may not create; the stamp records a usable tree.
        if (File(rootfs, "bin").exists() || File(rootfs, "usr/bin").exists()) {
            rootfsStamp.writeText("installed from ${rootfsTarball.name} (${rootfsTarball.length()} bytes) at ${rootfs.path}\n")
        }
        return result
    }
}

/** PSW-04 (a): executing L0 tools from `jniLibs` and loading Linux binaries under PUI SELinux. */
object ExecProbes {
    /** Script run by the guest probe; overridable from the adb command receiver. */
    @Volatile var guestScript: String =
        "head -n 2 /etc/os-release; uname -srm; id; ldd --version | head -n 1; " +
            "ls -l /proc/self/exe; dpkg --print-architecture; perl -e 'print \"perl ok \", 6*7, \"\\n\"'"

    private val jniLibsExec =
        Probe("jnilibs_execve", Gate.PSW04, "execve() from nativeLibraryDir", auto = true) { context, _ ->
            val info = context.applicationInfo
            val libDir = File(info.nativeLibraryDir)
            val details = mutableListOf<String>()
            details += "targetSdk=${info.targetSdkVersion} extractNativeLibs=${info.flags and ApplicationInfo.FLAG_EXTRACT_NATIVE_LIBS != 0}"
            details += "nativeLibraryDir=${libDir.path}"
            details += "files: " + (libDir.list()?.sorted()?.joinToString() ?: "unreadable")

            val exe = File(libDir, "libstage0exec.so")
            val direct = ProcessRunner.exec(listOf(exe.path, "info"))
            details += "exec ${exe.name}: ${direct.describe()}"
            direct.output.lines().forEach { details += "    $it" }

            // Negative control: the same bytes copied to the app data dir must be refused (W^X).
            val copy = File(Stage0Store.stage0Dir(context), "stage0exec-copy")
            exe.copyTo(copy, overwrite = true)
            copy.setExecutable(true, true)
            val fromData = ProcessRunner.exec(listOf(copy.path, "info"))
            copy.delete()
            details += "exec copy in app data dir (control): ${fromData.describe()}"

            val ok = direct.succeeded && direct.output.contains("STAGE0_EXEC_OK")
            ProbeOutcome(
                if (ok) ProbeStatus.PASS else ProbeStatus.FAIL,
                "nativeLibraryDir exec ${if (ok) "allowed" else "DENIED"}; app-data exec ${if (fromData.succeeded) "allowed" else "denied (expected)"}",
                details,
                direct.output,
            )
        }

    private val execMem =
        Probe("exec_memory", Gate.PSW04, "Executable memory rules (mmap/mprotect)", auto = true) { context, _ ->
            val raw = NativeProbes.execMemProbe(Stage0Store.stage0Dir(context).path)
            val json = JSONObject(raw)
            val cases = listOf("anon_rw_then_rx", "anon_rwx", "app_data_file_mmap_exec", "memfd_mmap_exec")
            val details =
                cases.map { name ->
                    val c = json.getJSONObject(name)
                    "$name: ${if (c.getBoolean("allowed")) "allowed" else "denied ${c.optString("error")}"} — ${c.getString("meaning")}"
                }
            val fileMap = json.getJSONObject("app_data_file_mmap_exec").getBoolean("allowed")
            ProbeOutcome(
                if (fileMap) ProbeStatus.PASS else ProbeStatus.FAIL,
                "app-data mmap(PROT_EXEC) ${if (fileMap) "allowed" else "DENIED"}; " +
                    "JIT RW→RX ${if (json.getJSONObject("anon_rw_then_rx").getBoolean("allowed")) "allowed" else "denied"}",
                details,
                raw,
            )
        }

    private val prootHost =
        Probe("proot_host", Gate.PSW04, "proot + proot-loader from jniLibs (host binary)", auto = true) { context, _ ->
            val runtime = ProotRuntime(context)
            val details = mutableListOf<String>()
            val version = ProcessRunner.exec(listOf(runtime.proot.path, "--version"), mapOf("LD_LIBRARY_PATH" to runtime.nativeLibDir.path))
            details += "proot --version: ${version.describe()} ${version.output.lineSequence().firstOrNull { it.isNotBlank() }.orEmpty()}"
            // ptrace + seccomp + loader exec, all without a guest rootfs.
            val id = runtime.host(listOf("/system/bin/id"))
            details += "proot -0 /system/bin/id: ${id.describe()}"
            id.output.lines().take(4).forEach { details += "    $it" }
            val ok = id.succeeded && id.output.contains("uid=0")
            ProbeOutcome(
                if (ok) ProbeStatus.PASS else ProbeStatus.FAIL,
                if (ok) "ptrace/seccomp tracer and loader work; fake root uid=0" else "proot failed: ${id.describe()}",
                details,
                id.output,
            )
        }

    private val prootGuest =
        Probe("proot_guest", Gate.PSW04, "Ubuntu ARM64 binaries via proot-loader mmap", auto = true) { context, progress ->
            val runtime = ProotRuntime(context)
            val details = mutableListOf<String>()
            if (!runtime.rootfsInstalled) {
                if (!runtime.rootfsTarball.exists()) {
                    return@Probe ProbeOutcome(
                        ProbeStatus.PENDING,
                        "rootfs not installed; run tools/stage0/push-rootfs.sh",
                        listOf("expected tarball: ${runtime.rootfsTarball.path}"),
                    )
                }
                progress("extracting ${runtime.rootfsTarball.name}…")
                val install = runtime.installRootfs()
                details += "rootfs extract: ${install.describe()}"
                install.output.lines().filter { it.isNotBlank() }.take(6).forEach { details += "    $it" }
                if (!runtime.rootfsInstalled) {
                    return@Probe ProbeOutcome(ProbeStatus.FAIL, "rootfs extraction failed: ${install.describe()}", details, install.output)
                }
            }
            details += runtime.rootfsStamp.readText().trim()
            val run = runtime.guest(guestScript)
            details += "guest script: ${run.describe()}"
            run.output.lines().forEach { details += "    $it" }
            val ok = run.succeeded && run.output.contains("Ubuntu")
            ProbeOutcome(
                if (ok) ProbeStatus.PASS else ProbeStatus.FAIL,
                if (ok) "glibc guest runs: ${run.output.lineSequence().first()} (${run.elapsedMs}ms)" else "guest failed: ${run.describe()}",
                details,
                run.output,
            )
        }

    val all = listOf(jniLibsExec, execMem, prootHost, prootGuest)
}
