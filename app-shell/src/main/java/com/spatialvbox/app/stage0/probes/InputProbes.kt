package com.spatialvbox.app.stage0.probes

import android.view.InputDevice
import com.spatialvbox.app.stage0.Gate
import com.spatialvbox.app.stage0.InputLog
import com.spatialvbox.app.stage0.Probe
import com.spatialvbox.app.stage0.ProbeOutcome
import com.spatialvbox.app.stage0.ProbeStatus

/** PSW-04 (b): input devices visible to the app and events received by Stage 0 windows. */
object InputProbes {
    private fun sources(device: InputDevice): String =
        buildList {
            if (device.supportsSource(InputDevice.SOURCE_KEYBOARD)) add("keyboard")
            if (device.supportsSource(InputDevice.SOURCE_MOUSE)) add("mouse")
            if (device.supportsSource(InputDevice.SOURCE_MOUSE_RELATIVE)) add("mouse-relative")
            if (device.supportsSource(InputDevice.SOURCE_TOUCHPAD)) add("touchpad")
            if (device.supportsSource(InputDevice.SOURCE_TOUCHSCREEN)) add("touchscreen")
            if (device.supportsSource(InputDevice.SOURCE_GAMEPAD)) add("gamepad")
            if (device.supportsSource(InputDevice.SOURCE_JOYSTICK)) add("joystick")
        }.joinToString("+").ifEmpty { "0x${device.sources.toString(16)}" }

    private val devices =
        Probe("input_devices", Gate.PSW04, "Input devices & captured events", auto = true) { _, _ ->
            val all = InputDevice.getDeviceIds().toList().mapNotNull { InputDevice.getDevice(it) }
            val details =
                all.map { d ->
                    "id=${d.id} '${d.name}' ${sources(d)} external=${d.isExternal} virtual=${d.isVirtual} " +
                        "alphabetic=${d.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC} " +
                        "vid:pid=${"%04x".format(d.vendorId)}:${"%04x".format(d.productId)}"
                }
            val externalKeyboards = all.count { it.isExternal && it.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC }
            val externalMice = all.count { it.isExternal && it.supportsSource(InputDevice.SOURCE_MOUSE) }
            ProbeOutcome(
                if (externalKeyboards + externalMice > 0) ProbeStatus.PASS else ProbeStatus.INFO,
                "${all.size} devices; external keyboards=$externalKeyboards mice=$externalMice; events captured=${InputLog.total}",
                details + InputLog.events.value.take(8).map { "event $it" },
            )
        }

    val all = listOf(devices)
}
