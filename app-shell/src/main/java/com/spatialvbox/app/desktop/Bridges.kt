package com.spatialvbox.app.desktop

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.util.Log
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextField
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.control.Stage3Info
import com.spatialvbox.display.DisplayNative
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import org.json.JSONObject

/**
 * Two-way clipboard between Android and the Linux desktop.
 *
 * It lives in the UI process because Android only lets the focused app read the clipboard. The
 * Linux side is the display core in `:core`: it owns the X11 / Wayland selection on behalf of
 * Android (`clipboard_set`) and reports selections made by Linux programs (`clipboard_get`, with
 * a serial in the snapshot so nothing is polled).
 */
object ClipboardBridge {
    private const val TAG = "SVBoxUi"
    private const val MAX_CHARS = 1_000_000

    private var lastFromGuest: String? = null
    private var lastToGuest: String? = null
    private var hostStamp = -1L
    private var guestSerial = -1L
    private var registered = false
    private val counters = MutableStateFlow("")

    /** Counters for the control panel: how many clips went each way. */
    val status: StateFlow<String> = counters
    @Volatile private var toGuest = 0
    @Volatile private var toHost = 0

    private fun publish(last: String) {
        counters.value = "$toGuest to Linux · $toHost to Android · $last"
    }

    fun start(context: Context) {
        if (registered) return
        registered = true
        val app = context.applicationContext
        DesktopSession.runOnMain {
            app.getSystemService(ClipboardManager::class.java)?.addPrimaryClipChangedListener { pushHost(app) }
        }
    }

    /**
     * Android to Linux: sends the clip if it is new text (main thread). Returns false when the
     * clipboard could not be read, which is what Android answers while none of the app's
     * windows has the focus.
     */
    fun pushHost(context: Context): Boolean {
        val manager = context.getSystemService(ClipboardManager::class.java) ?: return false
        // The description is free to read; the content is only read when the clip is new, so
        // Android's "pasted from clipboard" notice appears once per clip at most.
        val description = runCatching { manager.primaryClipDescription }.getOrNull() ?: return false
        val stamp = description.timestamp
        if (stamp == hostStamp) return true
        val text = runCatching { manager.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(context)?.toString() }.getOrNull() ?: return false
        hostStamp = stamp
        sendToGuest(text)
        return true
    }

    /** Sends `text` to Linux unless Linux already has it. */
    fun sendToGuest(text: String) {
        if (text.isEmpty() || text.length > MAX_CHARS || text == lastFromGuest || text == lastToGuest) return
        lastToGuest = text
        OutputLinks.request("clipboard_set", JSONObject().put("text", text)) { response ->
            if (response.optBoolean("ok")) {
                toGuest++
                publish("Android → Linux ${text.length} chars via ${response.optJSONObject("result")?.optString("via").orEmpty()}")
            } else {
                lastToGuest = null
            }
        }
    }

    /** Linux to Android: fetches the selection when the snapshot shows a newer one. */
    fun onSnapshot(context: Context, stage3: Stage3Info) {
        val serial = stage3.clipboardGuestSerial
        if (serial == guestSerial) return
        val first = guestSerial < 0
        guestSerial = serial
        // The serial at startup is history, not a new selection.
        if (first || serial == 0L) return
        val app = context.applicationContext
        OutputLinks.request("clipboard_get") { response ->
            val text = response.optJSONObject("result")?.optString("text").orEmpty()
            if (text.isEmpty() || text == lastToGuest) return@request
            DesktopSession.runOnMain {
                lastFromGuest = text
                runCatching { app.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText("Linux", text)) }
                    .onSuccess {
                        toHost++
                        publish("Linux → Android ${text.length} chars")
                    }
                    .onFailure { Log.w(TAG, "cannot set the Android clipboard", it) }
            }
        }
    }
}

/**
 * Turns edits of an Android text field into what a Linux program should receive.
 *
 * The field always holds a zero-width sentinel followed by the text being composed. Text outside
 * the composing region is committed and removed from the field; the composing region is shown to
 * Linux as preedit; a missing sentinel means the user pressed backspace on an empty field.
 * Pure, unit-tested on the JVM.
 */
object ImeModel {
    const val SENTINEL = "​"

    /** `fieldComposition` is the composing range inside `field`, or null. */
    data class Step(val commit: String, val preedit: String, val backspaces: Int, val field: String, val fieldComposition: Pair<Int, Int>?)

    fun step(text: String, compositionStart: Int, compositionEnd: Int): Step {
        if (!text.startsWith(SENTINEL)) {
            // The sentinel itself was deleted: one backspace for Linux, whatever else is there
            // (an IME may replace the whole field) is committed.
            return Step(text.replace(SENTINEL, ""), "", 1, SENTINEL, null)
        }
        val body = text.substring(SENTINEL.length)
        val start = (compositionStart - SENTINEL.length).coerceIn(0, body.length)
        val end = (compositionEnd - SENTINEL.length).coerceIn(start, body.length)
        if (compositionStart < 0 || start == end) return Step(body, "", 0, SENTINEL, null)
        val composing = body.substring(start, end)
        // Committed text can only sit before the composing region; anything after it is kept
        // out of Linux until the composition ends.
        val commit = body.substring(0, start)
        val field = SENTINEL + composing + body.substring(end)
        return Step(commit, composing, 0, field, SENTINEL.length to SENTINEL.length + composing.length)
    }
}

/** Sends committed text, preedit and the two keys an input method produces to one Linux window. */
object ImeBridge {
    private const val SCAN_BACKSPACE = 14
    private const val SCAN_ENTER = 28
    private const val KEYCODE_ENTER = 66
    private const val KEYCODE_DEL = 67
    @Volatile var commits = 0
        private set
    @Volatile var lastResult = ""
        private set

    fun commit(window: Int, text: String, onResult: (JSONObject) -> Unit = {}) {
        if (text.isEmpty()) return
        // Line breaks are the Enter key, not text.
        val lines = text.split('\n')
        lines.forEachIndexed { index, line ->
            if (line.isNotEmpty()) {
                OutputLinks.request("text_commit", JSONObject().put("text", line).put("window", window)) { response ->
                    commits++
                    val result = response.optJSONObject("result")
                    lastResult = if (response.optBoolean("ok")) "${result?.optInt("chars")} chars via ${result?.optString("via")}" else response.optString("error")
                    onResult(response)
                }
            }
            if (index < lines.size - 1) DesktopSession.runOnMain { key(window, SCAN_ENTER, KEYCODE_ENTER) }
        }
    }

    fun preedit(window: Int, text: String) {
        OutputLinks.request("text_preedit", JSONObject().put("text", text).put("window", window))
    }

    fun backspace(window: Int) = key(window, SCAN_BACKSPACE, KEYCODE_DEL)

    fun enter(window: Int) = key(window, SCAN_ENTER, KEYCODE_ENTER)

    /** Main thread only (the input channel has a single producer). */
    private fun key(window: Int, scan: Int, keycode: Int) {
        DesktopSession.pushTo(window, DisplayNative.KIND_KEY, scan, keycode, 1)
        DesktopSession.pushTo(window, DisplayNative.KIND_KEY, scan, keycode, 0)
    }
}

/**
 * Input-method strip of a desktop window: an Android text field, so the system keyboard and any
 * Chinese / Japanese / Korean input method work as in every other app. What is typed goes to the
 * Linux program that has the focus: `zwp_text_input_v3` when it speaks it, otherwise as key
 * events for the text's Unicode characters.
 */
@Composable
fun ImeStrip(window: Int, modifier: Modifier = Modifier) {
    var value by remember { mutableStateOf(TextFieldValue(ImeModel.SENTINEL, TextRange(ImeModel.SENTINEL.length))) }
    var shownPreedit by remember { mutableStateOf("") }
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        TextField(
            value = value,
            onValueChange = { next ->
                val step = ImeModel.step(next.text, next.composition?.start ?: -1, next.composition?.end ?: -1)
                repeat(step.backspaces) { ImeBridge.backspace(window) }
                ImeBridge.commit(window, step.commit)
                if (step.preedit != shownPreedit) {
                    shownPreedit = step.preedit
                    ImeBridge.preedit(window, step.preedit)
                }
                val composition = step.fieldComposition
                value =
                    if (composition == null) {
                        TextFieldValue(step.field, TextRange(step.field.length))
                    } else {
                        // Keep the input method's own cursor inside its composition.
                        val cursor = (next.selection.end - (next.text.length - step.field.length)).coerceIn(composition.first, composition.second)
                        TextFieldValue(step.field, TextRange(cursor), TextRange(composition.first, composition.second))
                    }
            },
            modifier = Modifier.fillMaxWidth().semantics { contentDescription = "Type into Linux with the Android input method" },
            placeholder = { Text("Type here with the system keyboard or a Chinese input method; text goes to the focused Linux program") },
            singleLine = true,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
            keyboardActions = KeyboardActions(onSend = { ImeBridge.enter(window) }),
        )
    }
}

/**
 * Follows the core's snapshots in the UI process and keeps the Stage 3 pieces in step with them:
 * one PICO window per Linux window, and the clipboard. Started once per UI process.
 */
object Stage3Watcher {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private var started = false

    fun start(context: Context) {
        if (started) return
        started = true
        val app = context.applicationContext
        ClipboardBridge.start(app)
        scope.launch {
            CoreClient.snapshot.collect { snapshot ->
                snapshot ?: return@collect
                val showing = DesktopSession.windowOpen || DesktopSession.extraOutputs > 0 || StageDesktop.active.value
                // Linux windows follow the main desktop window; in the Stage they are side screens.
                LinuxWindows.sync(app, snapshot.stage3, suspended = StageDesktop.active.value || !DesktopSession.windowOpen, gameActive = snapshot.game.active)
                if (showing && snapshot.desktop.enabled) {
                    ClipboardBridge.onSnapshot(app, snapshot.stage3)
                    ClipboardBridge.pushHost(app)
                }
            }
        }
    }
}
