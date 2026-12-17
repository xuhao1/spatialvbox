package com.spatialvbox.app.ui.actions

import org.json.JSONObject

/** SSH keys and sessions. */
object RemoteActions {
    fun addKey(key: String, onResult: (Boolean) -> Unit = {}) = Core.send("ssh_key_add", JSONObject().put("key", key.trim())) { onResult(it.optBoolean("ok")) }

    fun removeKey(fingerprint: String) = Core.set("ssh_key_del", "fingerprint", fingerprint)

    fun disconnect(pid: Int) = Core.set("ssh_kick", "pid", pid)
}
