package com.spatialvbox.app.ui.actions

/** The QEMU virtual machine and the AVF observer. */
object VmActions {
    fun set(key: String, value: Any) = Core.set("vm_set", key, value)

    fun restart() = Core.send("vm_restart")

    fun probeAvf() = Core.send("avf_probe")
}
