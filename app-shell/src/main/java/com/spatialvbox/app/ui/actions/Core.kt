package com.spatialvbox.app.ui.actions

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.util.Log
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.ui.UiData
import kotlinx.coroutines.flow.MutableStateFlow
import org.json.JSONObject

/**
 * The one door from the new UI to the core. Operations and arguments are the same ones the
 * classic panel sends. With preview data (debug tooling) nothing is sent. A failed operation is
 * published in [failure] for the manager's snackbar; success is silent, because the next
 * snapshot is the receipt.
 */
object Core {
    /** Text of the most recent failed operation, with a serial so equal texts are shown again. */
    val failure = MutableStateFlow<Pair<Int, String>?>(null)
    private var serial = 0

    fun send(op: String, args: JSONObject = JSONObject(), onResult: (JSONObject) -> Unit = {}) {
        if (!UiData.live) {
            Log.i("SVBoxUi", "preview data: '$op' not sent")
            return
        }
        CoreClient.request(op, args) { response ->
            if (!response.optBoolean("ok")) failure.value = ++serial to "$op: ${response.optString("error")}"
            onResult(response)
        }
    }

    fun set(op: String, key: String, value: Any) = send(op, JSONObject().put(key, value))

    /** Runs a local (UI-process) action unless preview data is shown. */
    inline fun local(block: () -> Unit) {
        if (UiData.live) block()
    }

    fun copy(context: Context, label: String, text: String): Boolean =
        runCatching { context.getSystemService(ClipboardManager::class.java)?.setPrimaryClip(ClipData.newPlainText(label, text)) }.isSuccess
}
