package com.spatialvbox.app.ui.actions

import com.spatialvbox.app.control.PortRule
import org.json.JSONArray
import org.json.JSONObject

/** Network mode, switches, proxy, PortGate rules, mesh. */
object NetActions {
    fun set(key: String, value: Any) = Core.set("net_set", key, value)

    fun proxy(enabled: Boolean, http: String, socks: String) =
        Core.send("net_set", JSONObject().put("proxy", JSONObject().put("enabled", enabled).put("http", http.trim()).put("socks", socks.trim())))

    fun putRule(rule: PortRule) =
        Core.send(
            "rule_put",
            JSONObject().put(
                "rule",
                JSONObject().put("id", rule.id).put("label", rule.label).put("port", rule.port).put("target_port", rule.targetPort).put("allow", JSONArray(rule.allow)).put("enabled", rule.enabled),
            ),
        )

    fun deleteRule(id: String) = Core.set("rule_del", "id", id)

    fun meshUp() = Core.send("mesh_up")

    /** A rule from the "Add Rule" form; null when the port is not a valid TCP port. */
    fun ruleFrom(label: String, port: String, targetPort: String, allow: String): PortRule? {
        val number = port.trim().toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
        val target = targetPort.trim().toIntOrNull()?.takeIf { it in 1..65535 } ?: number
        val name = label.trim().ifEmpty { "Port $number" }
        return PortRule("user-$number", name, number, target, allow.split(',').map { it.trim() }.filter { it.isNotEmpty() }, enabled = true)
    }
}
