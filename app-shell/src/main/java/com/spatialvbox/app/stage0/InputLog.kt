package com.spatialvbox.app.stage0

import android.util.Log
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Ring buffer of keyboard / pointer events seen by Stage 0 windows (PSW-04 input capture check).
 * Discrete events are always recorded; high-rate motion is coalesced so the panel refreshes at
 * no more than a couple of Hz.
 */
object InputLog {
    private const val TAG = "SVBoxInput"
    private const val CAPACITY = 24
    private const val MOTION_INTERVAL_MS = 500L

    private val state = MutableStateFlow<List<String>>(emptyList())
    val events: StateFlow<List<String>> = state

    @Volatile private var lastMotionMs = 0L
    @Volatile var total: Long = 0
        private set

    fun key(window: String, event: KeyEvent) {
        val action = if (event.action == KeyEvent.ACTION_DOWN) "down" else "up"
        record(
            "$window key $action ${KeyEvent.keyCodeToString(event.keyCode)} scan=${event.scanCode} " +
                "meta=0x${event.metaState.toString(16)} ${describeDevice(event.device)}"
        )
    }

    fun motion(window: String, event: MotionEvent, captured: Boolean = false) {
        val discrete =
            when (event.actionMasked) {
                MotionEvent.ACTION_MOVE, MotionEvent.ACTION_HOVER_MOVE -> false
                else -> true
            }
        val now = System.currentTimeMillis()
        if (!discrete && now - lastMotionMs < MOTION_INTERVAL_MS) return
        if (!discrete) lastMotionMs = now
        val scroll =
            if (event.actionMasked == MotionEvent.ACTION_SCROLL) {
                " vscroll=${event.getAxisValue(MotionEvent.AXIS_VSCROLL)} hscroll=${event.getAxisValue(MotionEvent.AXIS_HSCROLL)}"
            } else ""
        record(
            "$window ${if (captured) "captured " else ""}${MotionEvent.actionToString(event.actionMasked)} " +
                "x=${"%.1f".format(event.x)} y=${"%.1f".format(event.y)} buttons=0x${event.buttonState.toString(16)} " +
                "tool=${toolName(event.getToolType(0))}$scroll ${describeDevice(event.device)}"
        )
    }

    fun note(message: String) = record(message)

    private fun record(line: String) {
        total++
        Log.i(TAG, line)
        state.value = (listOf("#$total $line") + state.value).take(CAPACITY)
    }

    private fun toolName(type: Int) =
        when (type) {
            MotionEvent.TOOL_TYPE_MOUSE -> "mouse"
            MotionEvent.TOOL_TYPE_FINGER -> "finger"
            MotionEvent.TOOL_TYPE_STYLUS -> "stylus"
            else -> "type$type"
        }

    private fun describeDevice(device: InputDevice?): String =
        if (device == null) "dev=virtual" else "dev='${device.name}' external=${device.isExternal}"
}
