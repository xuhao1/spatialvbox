package com.spatialvbox.runtime

import android.content.Context
import android.content.pm.ApplicationInfo
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.util.Log
import java.io.File
import java.io.OutputStream
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong
import org.json.JSONObject

/**
 * Starts the Rust core (`libspatialvbox_core.so daemon`) and talks to it over its private Unix
 * socket. All decisions are made in the daemon; this class only moves JSON lines.
 *
 * The daemon is executed from nativeLibraryDir (the only location `execve()` is allowed from)
 * and is given canonical `/data/data/<package>` paths, never `/data/user/0/...`: proot
 * canonicalises the rootfs path and link2symlink targets recorded under the other spelling
 * would not resolve.
 */
class CoreLink(
    private val context: Context,
    private val onSnapshot: (String) -> Unit,
    private val onConnected: () -> Unit,
    /** Serves a call from the daemon that needs this process (see `glue_call` in the daemon). */
    private val onCall: (op: String, args: JSONObject) -> JSONObject = { op, _ -> JSONObject().put("error", "unknown call '$op'") },
) {
    private val callWorker = java.util.concurrent.Executors.newSingleThreadExecutor { Thread(it, "core-calls") }
    private val nextId = AtomicLong(1)
    private val pending = ConcurrentHashMap<Long, CompletableFuture<JSONObject>>()
    private val writeLock = Any()
    @Volatile private var process: Process? = null
    @Volatile private var output: OutputStream? = null
    @Volatile private var stopped = false

    val coreRoot: File = File(context.filesDir.canonicalFile, "core")

    fun start() {
        Thread(::superviseLoop, "core-link").start()
    }

    fun stop() {
        stopped = true
        runCatching { request("shutdown", JSONObject(), timeoutMs = 3_000) }
        // Closing stdin is the daemon's "parent is gone" signal.
        runCatching { process?.outputStream?.close() }
        process?.let { if (!it.waitFor(5, TimeUnit.SECONDS)) it.destroyForcibly() }
    }

    /** Sends one control operation and waits for its response (`{"ok":...}`). */
    fun request(op: String, args: JSONObject, timeoutMs: Long = 30_000): JSONObject {
        val out = output ?: return failure("core is not running")
        val id = nextId.getAndIncrement()
        val future = CompletableFuture<JSONObject>()
        pending[id] = future
        try {
            val message = JSONObject(args.toString()).put("id", id).put("op", op)
            synchronized(writeLock) {
                out.write((message.toString() + "\n").toByteArray())
                out.flush()
            }
            return future.get(timeoutMs, TimeUnit.MILLISECONDS)
        } catch (e: Exception) {
            return failure("${e.javaClass.simpleName}: ${e.message}")
        } finally {
            pending.remove(id)
        }
    }

    /** Sends one operation without waiting for the response (platform facts). */
    fun post(op: String, args: JSONObject) {
        val out = output ?: return
        try {
            val message = JSONObject(args.toString()).put("op", op)
            synchronized(writeLock) {
                out.write((message.toString() + "\n").toByteArray())
                out.flush()
            }
        } catch (e: Exception) {
            Log.w(TAG, "post $op failed: ${e.message}")
        }
    }

    private fun failure(message: String) = JSONObject().put("ok", false).put("error", message)

    private fun superviseLoop() {
        while (!stopped) {
            try {
                runOnce()
            } catch (e: Exception) {
                Log.e(TAG, "core link failed", e)
            }
            output = null
            pending.values.forEach { it.complete(failure("core restarted")) }
            if (!stopped) Thread.sleep(RESTART_DELAY_MS)
        }
    }

    private fun runOnce() {
        val info = context.applicationInfo
        val native = File(info.nativeLibraryDir)
        val command = mutableListOf(
            File(native, "libspatialvbox_core.so").path, "daemon",
            "--root", coreRoot.path,
            "--native", native.path,
            "--data-dir", context.dataDir.canonicalPath,
        )
        context.getExternalFilesDir(null)?.let { command += listOf("--ext-dir", it.path) }
        // adb-only automation channel (peer uid is checked by the daemon); never in release builds.
        if (info.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0) command += listOf("--debug-socket", DEBUG_SOCKET)
        Log.i(TAG, "starting core: ${command.joinToString(" ")}")
        val child = ProcessBuilder(command).redirectErrorStream(true).start()
        process = child
        // The daemon logs to stderr; mirror it to logcat.
        val logger = Thread({ child.inputStream.bufferedReader().forEachLine { Log.i(TAG, it) } }, "core-log")
        logger.start()
        try {
            val socket = connect(File(coreRoot, "run/core.sock"), child)
            if (socket != null) {
                socket.use {
                    output = it.outputStream
                    synchronized(writeLock) {
                        it.outputStream.write("{\"op\":\"subscribe\"}\n".toByteArray())
                    }
                    onConnected()
                    it.inputStream.bufferedReader().forEachLine(::dispatch)
                }
            }
        } finally {
            output = null
            if (child.isAlive) {
                runCatching { child.outputStream.close() }
                if (!child.waitFor(5, TimeUnit.SECONDS)) child.destroyForcibly()
            }
            Log.w(TAG, "core exited with ${runCatching { child.exitValue() }.getOrNull()}")
            logger.join(1_000)
        }
    }

    private fun connect(path: File, child: Process): LocalSocket? {
        repeat(100) {
            if (!child.isAlive) return null
            if (path.exists()) {
                val socket = LocalSocket()
                try {
                    socket.connect(LocalSocketAddress(path.path, LocalSocketAddress.Namespace.FILESYSTEM))
                    return socket
                } catch (_: Exception) {
                    runCatching { socket.close() }
                }
            }
            Thread.sleep(50)
        }
        Log.e(TAG, "core control socket did not appear at $path")
        return null
    }

    private fun dispatch(line: String) {
        val message = runCatching { JSONObject(line) }.getOrNull() ?: return
        if (message.optString("event") == "snapshot") {
            message.optJSONObject("data")?.let { onSnapshot(it.toString()) }
        } else if (message.optString("event") == "call") {
            // Answered off the reader thread: a call may take seconds (PNG encoding).
            callWorker.execute {
                val result =
                    runCatching { onCall(message.optString("op"), message.optJSONObject("args") ?: JSONObject()) }
                        .getOrElse { JSONObject().put("error", "${it.javaClass.simpleName}: ${it.message}") }
                post("glue_reply", JSONObject().put("call_id", message.optLong("call_id")).put("result", result))
            }
        } else {
            pending[message.optLong("id")]?.complete(message)
        }
    }

    companion object {
        const val TAG = "SVBoxCore"
        const val DEBUG_SOCKET = "spatialvbox-core"
        private const val RESTART_DELAY_MS = 2_000L
    }
}
