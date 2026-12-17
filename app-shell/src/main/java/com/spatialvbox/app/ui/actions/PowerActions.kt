package com.spatialvbox.app.ui.actions

/** Power mode and its two automatic rules. */
object PowerActions {
    fun mode(mode: String) = Core.set("power_set", "mode", mode)

    fun keepAwakeWhileCharging(on: Boolean) = Core.set("power_set", "auto_stay_awake_on_power", on)

    fun delaySleepDuringSsh(on: Boolean) = Core.set("power_set", "ssh_deferral", on)
}
