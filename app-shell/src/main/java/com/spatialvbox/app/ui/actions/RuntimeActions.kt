package com.spatialvbox.app.ui.actions

import com.spatialvbox.app.ui.model.WizardModel
import org.json.JSONObject

/** Linux runtime: start, stop, reinstall, memory budget. */
object RuntimeActions {
    fun start(onResult: (JSONObject) -> Unit = {}) = Core.send("guest_start", onResult = onResult)

    fun stop() = Core.send("guest_stop")

    fun reinstall() = Core.send("guest_reinstall")

    /** The hard limit follows the soft one, always above it. */
    fun setMemory(softMb: Int) = Core.send("ram_set", JSONObject().put("soft_mb", WizardModel.snapSoft(softMb)).put("hard_mb", WizardModel.hardMb(softMb)))
}
