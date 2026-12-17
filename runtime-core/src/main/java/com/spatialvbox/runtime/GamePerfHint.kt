package com.spatialvbox.runtime

import android.app.GameManager
import android.app.GameState
import android.content.Context
import android.os.PerformanceHintManager
import android.os.Process
import android.system.Os
import android.util.Log
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

/**
 * Sanctioned Android ADPF (`PerformanceHintManager`) and `GameManager` integration for Game Mode.
 *
 * While Game Mode is active, reports `GameState.MODE_GAMEPLAY_UNINTERRUPTIBLE` and maintains an
 * ADPF hint session tracking the busiest same-UID threads (guest game workers + display thread)
 * so the platform PowerHAL / scheduler raises CPU boost ceilings without busy-spinning or thermal
 * bypasses. Released immediately when Game Mode exits.
 */
class GamePerfHint(private val context: Context) {
    private val gameManager = runCatching { context.getSystemService(GameManager::class.java) }.getOrNull()
    private val hintManager = runCatching { context.getSystemService(PerformanceHintManager::class.java) }.getOrNull()
    private val myUid = Process.myUid()
    private val executor = Executors.newSingleThreadScheduledExecutor { Thread(it, "game-perf-hint") }

    @Volatile private var active = false
    @Volatile private var latestFrameNs = DEFAULT_ACTUAL_WORK_NS
    private var tickTask: ScheduledFuture<*>? = null
    private var session: PerformanceHintManager.Session? = null
    private var sessionTids: IntArray = IntArray(0)
    private var prevTicks = HashMap<Int, Long>()
    private var lastScanMs = 0L

    @Synchronized
    fun setGameActive(wanted: Boolean, displayFps: Double = 0.0) {
        if (displayFps > 1.0) {
            val frameNs = (1_000_000_000.0 / displayFps).toLong().coerceIn(TARGET_WORK_NS, MAX_REPORTED_WORK_NS)
            latestFrameNs = frameNs
        }
        if (wanted == active) return
        active = wanted
        if (wanted) {
            setGameState(GameState.MODE_GAMEPLAY_UNINTERRUPTIBLE)
            prevTicks.clear()
            lastScanMs = 0L
            tickTask?.cancel(false)
            tickTask = executor.scheduleWithFixedDelay(::pulse, INITIAL_DELAY_MS, REPORT_INTERVAL_MS, TimeUnit.MILLISECONDS)
            Log.i(TAG, "game-perf: ADPF hint controller enabled (hintManager=${hintManager != null}, gameManager=${gameManager != null})")
        } else {
            tickTask?.cancel(false)
            tickTask = null
            executor.execute {
                closeSession()
                prevTicks.clear()
            }
            setGameState(GameState.MODE_NONE)
            Log.i(TAG, "game-perf: ADPF hint controller disabled")
        }
    }

    @Synchronized
    fun release() {
        active = false
        tickTask?.cancel(false)
        tickTask = null
        runCatching {
            executor.submit {
                closeSession()
                prevTicks.clear()
            }.get(1, TimeUnit.SECONDS)
        }
        setGameState(GameState.MODE_NONE)
        executor.shutdownNow()
    }

    private fun setGameState(mode: Int) {
        val gm = gameManager ?: return
        runCatching {
            gm.setGameState(GameState(false, mode))
        }.onFailure {
            Log.w(TAG, "game-perf: setGameState($mode) failed: ${it.message}")
        }
    }

    private fun closeSession() {
        val s = session ?: return
        session = null
        sessionTids = IntArray(0)
        runCatching { s.close() }
    }

    private fun pulse() {
        if (!active) return
        val hm = hintManager ?: return
        val nowMs = System.nanoTime() / 1_000_000L
        if (session == null || nowMs - lastScanMs >= SCAN_INTERVAL_MS) {
            lastScanMs = nowMs
            val topTids = sampleBusiestThreads()
            if (topTids.isNotEmpty()) {
                val cur = session
                if (cur == null) {
                    createSession(hm, topTids)
                } else if (!topTids.contentEquals(sessionTids)) {
                    val updated = runCatching {
                        cur.setThreads(topTids)
                        sessionTids = topTids
                        true
                    }.getOrDefault(false)
                    if (!updated) {
                        closeSession()
                        createSession(hm, topTids)
                    }
                }
            }
        }

        val live = session ?: return
        val actualNs = latestFrameNs.coerceAtLeast(DEFAULT_ACTUAL_WORK_NS)
        runCatching {
            live.reportActualWorkDuration(actualNs)
        }.onFailure { err ->
            Log.w(TAG, "game-perf: hint report failed (${err.message}); recreating session")
            closeSession()
        }
    }

    private fun createSession(hm: PerformanceHintManager, tids: IntArray) {
        // Some HALs cap hint sessions at MaxGraphicsPipelineThreadsCount (5-6 on this headset).
        val candidates = ArrayList<IntArray>(3).apply {
            add(tids)
            if (tids.size > FALLBACK_MID_TIDS) add(tids.copyOf(FALLBACK_MID_TIDS))
            if (tids.size > FALLBACK_HINT_TIDS) add(tids.copyOf(FALLBACK_HINT_TIDS))
        }
        for (attempt in candidates) {
            val created = runCatching { hm.createHintSession(attempt, TARGET_WORK_NS) }.getOrNull()
            if (created != null) {
                runCatching { created.setPreferPowerEfficiency(false) }
                session = created
                sessionTids = attempt
                Log.i(TAG, "game-perf: ADPF hint session started for ${attempt.size} threads ${attempt.contentToString()} target=${TARGET_WORK_NS / 1_000_000}ms")
                return
            }
        }
        Log.w(TAG, "game-perf: createHintSession returned null for ${tids.contentToString()}")
    }

    /** Returns up to [MAX_HINT_TIDS] busiest live TIDs belonging to our UID, sorted descending by CPU delta. */
    private fun sampleBusiestThreads(): IntArray {
        val currentTicks = HashMap<Int, Long>(128)
        val deltas = ArrayList<Pair<Int, Long>>(64)
        val proc = File("/proc")
        val entries = proc.list() ?: return IntArray(0)
        for (name in entries) {
            val pid = name.toIntOrNull() ?: continue
            val uid = runCatching { Os.stat("/proc/$pid").st_uid }.getOrNull() ?: continue
            if (uid != myUid) continue
            val taskDir = File("/proc/$pid/task")
            val tids = taskDir.list() ?: continue
            for (tname in tids) {
                val tid = tname.toIntOrNull() ?: continue
                val ticks = readThreadTicks(pid, tid) ?: continue
                currentTicks[tid] = ticks
                val prev = prevTicks[tid]
                if (prev != null) {
                    val delta = ticks - prev
                    if (delta > 0L) deltas.add(tid to delta)
                }
            }
        }
        prevTicks = currentTicks
        if (deltas.isEmpty()) {
            // First sample: bootstrap with our own thread until next tick has deltas.
            return intArrayOf(Process.myTid())
        }
        deltas.sortByDescending { it.second }
        val count = minOf(deltas.size, MAX_HINT_TIDS)
        val out = IntArray(count) { deltas[it].first }
        out.sort()
        return out
    }

    private fun readThreadTicks(pid: Int, tid: Int): Long? {
        val text = runCatching { File("/proc/$pid/task/$tid/stat").readText() }.getOrNull() ?: return null
        val rparen = text.lastIndexOf(')')
        if (rparen < 0 || rparen + 2 >= text.length) return null
        // Fields after ") ": state(0) ppid(1) ... utime(11) stime(12)
        var field = 0
        var i = rparen + 2
        val n = text.length
        var utime = 0L
        var stime = 0L
        while (i < n && field <= 12) {
            while (i < n && text[i] == ' ') i++
            val start = i
            while (i < n && text[i] != ' ') i++
            if (field == 11) {
                utime = text.substring(start, i).toLongOrNull() ?: return null
            } else if (field == 12) {
                stime = text.substring(start, i).toLongOrNull() ?: return null
            }
            field++
        }
        return if (field > 12) utime + stime else null
    }

    companion object {
        private const val TAG = CoreLink.TAG
        private const val TARGET_WORK_NS = 11_111_111L        // 90 Hz XR target
        private const val DEFAULT_ACTUAL_WORK_NS = 28_000_000L // ~35 FPS work hint when display is detached
        private const val MAX_REPORTED_WORK_NS = 66_000_000L
        private const val INITIAL_DELAY_MS = 500L
        private const val REPORT_INTERVAL_MS = 100L
        private const val SCAN_INTERVAL_MS = 5_000L
        private const val MAX_HINT_TIDS = 8
        private const val FALLBACK_MID_TIDS = 6
        private const val FALLBACK_HINT_TIDS = 5
    }
}
