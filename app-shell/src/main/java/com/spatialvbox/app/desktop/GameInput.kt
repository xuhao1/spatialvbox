package com.spatialvbox.app.desktop

import android.content.Context
import android.hardware.input.InputManager
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import com.spatialvbox.display.DisplayNative
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Game input of a window: Android game controllers and the captured (relative) pointer.
 *
 * Kotlin only reads the Android events here; what a button or an axis means on the Linux side is
 * decided in Rust (display-core/rust/src/gamepad.rs), which also forwards only what changed.
 *
 *  - **Controllers.** Key events of `SOURCE_GAMEPAD` devices and the axes of `SOURCE_JOYSTICK`
 *    motion events go into the shared input ring and come out in the guest as an evdev gamepad
 *    (no `/dev/uinput`, no root).
 *  - **Pointer capture.** When a guest program locks the pointer (a first-person game; the
 *    Wayland compositor reports it through the ring's header) or the user asks for it, the
 *    window takes `View.requestPointerCapture()`: the mouse then reports raw deltas with no
 *    screen edge to stop at. Ctrl+Alt gives the pointer back, as in every virtual machine.
 */
object GameInput {
    /** Axis order of `DisplayNative.nativeGamepadAxes`. Triggers have two possible sources each. */
    val STICK_AXES = intArrayOf(MotionEvent.AXIS_X, MotionEvent.AXIS_Y, MotionEvent.AXIS_Z, MotionEvent.AXIS_RZ)

    fun isController(source: Int): Boolean =
        source and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD || source and InputDevice.SOURCE_JOYSTICK == InputDevice.SOURCE_JOYSTICK

    fun vendorProduct(vendorId: Int, productId: Int): Int = (vendorId and 0xffff shl 16) or (productId and 0xffff)

    /**
     * The eight values of one joystick event in the order the native side expects: left stick,
     * right stick, left trigger, right trigger, hat. A pad reports its triggers either as
     * `LTRIGGER` / `RTRIGGER` or as `BRAKE` / `GAS`; whichever is pressed further counts.
     */
    fun axes(x: Float, y: Float, z: Float, rz: Float, lTrigger: Float, brake: Float, rTrigger: Float, gas: Float, hatX: Float, hatY: Float, out: FloatArray = FloatArray(8)): FloatArray {
        out[0] = x
        out[1] = y
        out[2] = z
        out[3] = rz
        out[4] = maxOf(lTrigger, brake)
        out[5] = maxOf(rTrigger, gas)
        out[6] = hatX
        out[7] = hatY
        return out
    }

    /** Ctrl+Alt (the second of the two going down) gives a captured pointer back. */
    fun isReleaseChord(keyCode: Int, ctrlHeld: Boolean, altHeld: Boolean): Boolean {
        val ctrl = keyCode == KeyEvent.KEYCODE_CTRL_LEFT || keyCode == KeyEvent.KEYCODE_CTRL_RIGHT
        val alt = keyCode == KeyEvent.KEYCODE_ALT_LEFT || keyCode == KeyEvent.KEYCODE_ALT_RIGHT
        return (ctrl && altHeld) || (alt && ctrlHeld)
    }

    /** Whole pixels of a relative motion, keeping the fraction for the next event. */
    class Remainder {
        private var carryX = 0f
        private var carryY = 0f

        fun take(dx: Float, dy: Float): Pair<Int, Int> {
            carryX += dx
            carryY += dy
            val x = carryX.toInt()
            val y = carryY.toInt()
            carryX -= x
            carryY -= y
            return x to y
        }

        fun reset() {
            carryX = 0f
            carryY = 0f
        }
    }

    /** Result of one raw touchpad (`SOURCE_TOUCHPAD`) sample: relative move or two-finger scroll. */
    data class TouchpadDelta(val moveX: Float = 0f, val moveY: Float = 0f, val scrollH120: Int = 0, val scrollV120: Int = 0)

    /**
     * Converts raw absolute finger coordinates from an Android `SOURCE_TOUCHPAD` device (as sent
     * during pointer capture or by unmapped Bluetooth trackpads) into smooth relative deltas (1
     * finger) and high-resolution scroll detents (2 fingers). Re-anchors cleanly whenever the
     * finger count changes so lifting or adding a finger never causes a cursor jump.
     */
    class TouchpadDeltaTracker(private val moveScale: Float = DEFAULT_MOVE_SCALE, private val scrollUnitsPerDetent: Float = DEFAULT_SCROLL_UNITS) {
        private var trackingId = NO_POINTER
        private var lastX = 0f
        private var lastY = 0f
        private var twoFinger = false
        private var lastMidX = 0f
        private var lastMidY = 0f
        private val scrollRemainder = Remainder()

        fun reset() {
            trackingId = NO_POINTER
            twoFinger = false
            scrollRemainder.reset()
        }

        fun onSingle(actionMasked: Int, pointerId: Int, x: Float, y: Float, scale: Float = moveScale): TouchpadDelta {
            when (actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    twoFinger = false
                    trackingId = pointerId
                    lastX = x
                    lastY = y
                    return ZERO
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    reset()
                    return ZERO
                }
                MotionEvent.ACTION_MOVE, MotionEvent.ACTION_HOVER_MOVE -> {
                    if (twoFinger || trackingId != pointerId) {
                        twoFinger = false
                        trackingId = pointerId
                        lastX = x
                        lastY = y
                        return ZERO
                    }
                    val dx = (x - lastX) * scale
                    val dy = (y - lastY) * scale
                    lastX = x
                    lastY = y
                    return if (dx != 0f || dy != 0f) TouchpadDelta(moveX = dx, moveY = dy) else ZERO
                }
                else -> return ZERO
            }
        }

        fun onTwoFinger(actionMasked: Int, midX: Float, midY: Float): TouchpadDelta {
            when (actionMasked) {
                MotionEvent.ACTION_POINTER_DOWN -> {
                    twoFinger = true
                    trackingId = NO_POINTER
                    lastMidX = midX
                    lastMidY = midY
                    scrollRemainder.reset()
                    return ZERO
                }
                MotionEvent.ACTION_MOVE -> {
                    if (!twoFinger) {
                        twoFinger = true
                        trackingId = NO_POINTER
                        lastMidX = midX
                        lastMidY = midY
                        return ZERO
                    }
                    val dx = midX - lastMidX
                    val dy = midY - lastMidY
                    lastMidX = midX
                    lastMidY = midY
                    val (hx, vy) = scrollRemainder.take((dx / scrollUnitsPerDetent) * 120f, (-dy / scrollUnitsPerDetent) * 120f)
                    return if (hx != 0 || vy != 0) TouchpadDelta(scrollH120 = hx, scrollV120 = vy) else ZERO
                }
                MotionEvent.ACTION_POINTER_UP -> {
                    twoFinger = false
                    trackingId = NO_POINTER
                    scrollRemainder.reset()
                    return ZERO
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    reset()
                    return ZERO
                }
                else -> return ZERO
            }
        }

        companion object {
            const val NO_POINTER = -1
            const val DEFAULT_MOVE_SCALE = 0.7f
            const val DEFAULT_SCROLL_UNITS = 36f
            val ZERO = TouchpadDelta()

            /** True when the event comes from a raw touchpad (absolute pad coords, not relative mouse deltas). */
            fun isRawCapturedTouchpad(source: Int): Boolean =
                (source and InputDevice.SOURCE_TOUCHPAD) == InputDevice.SOURCE_TOUCHPAD &&
                    (source and InputDevice.SOURCE_MOUSE_RELATIVE) != InputDevice.SOURCE_MOUSE_RELATIVE
        }
    }

    /** What the capture logic should do, given what the guest wants, the user wants and what is. */
    enum class CaptureStep { Take, Release, Keep }

    fun captureStep(guestLocksThisWindow: Boolean, userWants: Boolean, userReleased: Boolean, captured: Boolean): CaptureStep =
        when {
            captured && userReleased -> CaptureStep.Release
            captured && !guestLocksThisWindow && !userWants -> CaptureStep.Release
            !captured && !userReleased && (guestLocksThisWindow || userWants) -> CaptureStep.Take
            else -> CaptureStep.Keep
        }

    // ---- state shown in the windows and read by tooling ----

    private val captureState = MutableStateFlow(-1)

    /** Window whose view holds pointer capture (0 = the main screen), or -1. */
    val capturedWindow: StateFlow<Int> = captureState

    /** The user asked for capture in this window (toolbar button, or tooling). */
    @Volatile var userWantsWindow = -1

    @Volatile var controllerEvents = 0L
        private set
    @Volatile var relativeEvents = 0L
        private set
    @Volatile var lastController = ""
        private set

    fun status(): String =
        "captured=${captureState.value} user_wants=$userWantsWindow controller_events=$controllerEvents relative_events=$relativeEvents controller='$lastController'"

    // ---- controllers ----

    /** A key event; true when it belonged to a controller and was forwarded. */
    fun key(event: KeyEvent): Boolean {
        if (!isController(event.source)) return false
        val device = event.device
        val down =
            when (event.action) {
                KeyEvent.ACTION_DOWN -> if (event.repeatCount == 0) true else return true
                KeyEvent.ACTION_UP -> false
                else -> return false
            }
        val consumed = DesktopSession.gamepadKey(event.deviceId, vendorProduct(device?.vendorId ?: 0, device?.productId ?: 0), event.keyCode, down)
        if (consumed) note(device)
        return consumed
    }

    private val axisBuffer = FloatArray(8)

    /** A generic motion event; true when it was a joystick event and was forwarded. */
    fun motion(event: MotionEvent): Boolean {
        if (event.source and InputDevice.SOURCE_JOYSTICK != InputDevice.SOURCE_JOYSTICK || event.action != MotionEvent.ACTION_MOVE) return false
        val device = event.device
        val values =
            axes(
                event.getAxisValue(MotionEvent.AXIS_X), event.getAxisValue(MotionEvent.AXIS_Y), event.getAxisValue(MotionEvent.AXIS_Z), event.getAxisValue(MotionEvent.AXIS_RZ),
                event.getAxisValue(MotionEvent.AXIS_LTRIGGER), event.getAxisValue(MotionEvent.AXIS_BRAKE), event.getAxisValue(MotionEvent.AXIS_RTRIGGER), event.getAxisValue(MotionEvent.AXIS_GAS),
                event.getAxisValue(MotionEvent.AXIS_HAT_X), event.getAxisValue(MotionEvent.AXIS_HAT_Y), axisBuffer,
            )
        DesktopSession.gamepadAxes(event.deviceId, vendorProduct(device?.vendorId ?: 0, device?.productId ?: 0), values)
        note(device)
        return true
    }

    @Volatile private var watching = false

    /**
     * Tells the bridge when a controller goes away (switched off, out of range), so its pad
     * slot is released and the next controller gets pad 0 again instead of a new slot.
     */
    fun watchDevices(context: Context) {
        if (watching) return
        watching = true
        val manager = context.applicationContext.getSystemService(InputManager::class.java) ?: return
        manager.registerInputDeviceListener(
            object : InputManager.InputDeviceListener {
                override fun onInputDeviceAdded(deviceId: Int) {}

                override fun onInputDeviceChanged(deviceId: Int) {}

                override fun onInputDeviceRemoved(deviceId: Int) = DesktopSession.gamepadRemoved(deviceId)
            },
            // The input ring has one producer: the main thread.
            Handler(Looper.getMainLooper()),
        )
    }

    private fun note(device: InputDevice?) {
        controllerEvents++
        if (device != null && controllerEvents % 64 == 1L) lastController = "${device.name} ${"%04x:%04x".format(device.vendorId, device.productId)}"
    }

    // ---- pointer capture of one window ----

    internal class Binding(
        private val view: View,
        private val window: Int,
        private val onRelativeMove: (Int, Int) -> Unit = { _, _ -> },
    ) {
        private val remainder = Remainder()
        private val touchpad = TouchpadDeltaTracker()
        private var buttons = 0
        private var userReleased = false
        private var announced = false
        private var loggedCaptured = false

        fun install() {
            view.setOnGenericMotionListener { _, event -> motion(event) }
            view.setOnCapturedPointerListener { _, event -> captured(event) }
        }

        fun uninstall() {
            view.setOnGenericMotionListener(null)
            view.setOnCapturedPointerListener(null)
            if (view.hasPointerCapture()) view.releasePointerCapture()
            touchpad.reset()
            announce(false)
            if (userWantsWindow == window) userWantsWindow = -1
        }

        /** The user pressed the release chord. */
        fun release() {
            userReleased = true
            if (userWantsWindow == window) userWantsWindow = -1
        }

        /** A click into the window ends a user release: the guest may have its lock again. */
        fun clicked() {
            userReleased = false
        }

        /** Brings the view's capture in line with what the guest and the user want. */
        fun poll() {
            val lock = DesktopSession.pointerLock()
            val guestLocks = (lock and 0xffffffffL) == window.toLong() + 1
            when (captureStep(guestLocks, userWantsWindow == window, userReleased, view.hasPointerCapture())) {
                CaptureStep.Take -> if (view.hasWindowFocus()) view.requestPointerCapture()
                CaptureStep.Release -> view.releasePointerCapture()
                CaptureStep.Keep -> {}
            }
            announce(view.hasPointerCapture())
        }

        private fun announce(captured: Boolean) {
            if (captured == announced) return
            announced = captured
            if (!captured) touchpad.reset()
            // The compositor ends the guest's lock when the capture is gone, and the X server
            // simply stops getting relative motion.
            DesktopSession.pushTo(window, DisplayNative.KIND_POINTER_CAPTURE, 0, 0, if (captured) 1 else 0)
            if (captured) captureState.value = window else if (captureState.value == window) captureState.value = -1
        }

        private fun captured(event: MotionEvent): Boolean {
            val rawTouchpad = TouchpadDeltaTracker.isRawCapturedTouchpad(event.source)
            if (!loggedCaptured) {
                loggedCaptured = true
                Log.i(
                    "SVBoxUi",
                    "captured pointer window $window: source=0x${event.source.toString(16)} rawTouchpad=$rawTouchpad action=${event.actionMasked} ptrs=${event.pointerCount}",
                )
            }
            if (rawTouchpad) {
                handleCapturedTouchpad(event)
            } else {
                when (event.actionMasked) {
                    MotionEvent.ACTION_MOVE, MotionEvent.ACTION_HOVER_MOVE -> {
                        // A captured mouse reports its movement in x / y, batched samples first.
                        for (index in 0 until event.historySize) move(event.getHistoricalX(index), event.getHistoricalY(index))
                        var dx = event.x
                        var dy = event.y
                        if (dx == 0f && dy == 0f) {
                            dx = event.getAxisValue(MotionEvent.AXIS_RELATIVE_X)
                            dy = event.getAxisValue(MotionEvent.AXIS_RELATIVE_Y)
                        }
                        move(dx, dy)
                    }
                    MotionEvent.ACTION_SCROLL -> {
                        val vertical = event.getAxisValue(MotionEvent.AXIS_VSCROLL)
                        val horizontal = event.getAxisValue(MotionEvent.AXIS_HSCROLL)
                        DesktopSession.pushTo(window, DisplayNative.KIND_SCROLL, (horizontal * 120).toInt(), (vertical * 120).toInt(), 0)
                    }
                }
            }
            val stateMask = event.buttonState and DesktopPointerState.BUTTON_MASK_ALL
            val actionBit = event.actionButton and DesktopPointerState.BUTTON_MASK_ALL
            val next =
                when (event.actionMasked) {
                    MotionEvent.ACTION_BUTTON_PRESS -> (buttons or stateMask or actionBit) and DesktopPointerState.BUTTON_MASK_ALL
                    MotionEvent.ACTION_BUTTON_RELEASE ->
                        if (actionBit != 0) ((buttons or stateMask) and actionBit.inv()) and DesktopPointerState.BUTTON_MASK_ALL else stateMask
                    MotionEvent.ACTION_DOWN ->
                        // On a captured touchpad, touching a finger down moves the pointer; only
                        // physical buttonState (clickpad click) presses a mouse button.
                        if (rawTouchpad) stateMask else if (stateMask != 0) stateMask else MotionEvent.BUTTON_PRIMARY
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> stateMask
                    else -> stateMask
                }
            var changed = next xor buttons
            while (changed != 0) {
                val bit = Integer.lowestOneBit(changed)
                DesktopSession.pushTo(window, DisplayNative.KIND_BUTTON, bit, 0, if (next and bit != 0) 1 else 0)
                changed = changed xor bit
            }
            buttons = next
            return true
        }

        private fun handleCapturedTouchpad(event: MotionEvent) {
            val scale = touchpadScale(event)
            val action = event.actionMasked
            val count = event.pointerCount
            if (count >= 2 && action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL) {
                if (action == MotionEvent.ACTION_MOVE) {
                    for (h in 0 until event.historySize) {
                        val mx = (event.getHistoricalX(0, h) + event.getHistoricalX(1, h)) * 0.5f
                        val my = (event.getHistoricalY(0, h) + event.getHistoricalY(1, h)) * 0.5f
                        emitTouchpad(touchpad.onTwoFinger(action, mx, my))
                    }
                }
                val mx = (event.getX(0) + event.getX(1)) * 0.5f
                val my = (event.getY(0) + event.getY(1)) * 0.5f
                emitTouchpad(touchpad.onTwoFinger(action, mx, my))
                return
            }
            if (count == 1) {
                val id = event.getPointerId(0)
                if (action == MotionEvent.ACTION_MOVE) {
                    for (h in 0 until event.historySize) {
                        emitTouchpad(touchpad.onSingle(action, id, event.getHistoricalX(0, h), event.getHistoricalY(0, h), scale))
                    }
                }
                emitTouchpad(touchpad.onSingle(action, id, event.getX(0), event.getY(0), scale))
            } else {
                touchpad.reset()
            }
        }

        private fun emitTouchpad(delta: TouchpadDelta) {
            if (delta.moveX != 0f || delta.moveY != 0f) move(delta.moveX, delta.moveY)
            if (delta.scrollH120 != 0 || delta.scrollV120 != 0) {
                DesktopSession.pushTo(window, DisplayNative.KIND_SCROLL, delta.scrollH120, delta.scrollV120, 0)
            }
        }

        private fun touchpadScale(event: MotionEvent): Float {
            val res = event.device?.getMotionRange(MotionEvent.AXIS_X, event.source)?.resolution ?: 0f
            return if (res > 0f) (12f / res).coerceIn(0.25f, 2.0f) else TouchpadDeltaTracker.DEFAULT_MOVE_SCALE
        }

        private fun move(dx: Float, dy: Float) {
            val (x, y) = remainder.take(dx, dy)
            if (x != 0 || y != 0) {
                relativeEvents++
                DesktopSession.pushTo(window, DisplayNative.KIND_POINTER_REL, x, y, 0)
                onRelativeMove(x, y)
            }
        }
    }

    private val bindings = HashMap<Int, Binding>()

    /** Key handling shared by every window: controller keys and the release chord. */
    fun onKey(window: Int, event: KeyEvent): Boolean {
        if (key(event)) return true
        if (event.action == KeyEvent.ACTION_DOWN && captureState.value == window && isReleaseChord(event.keyCode, event.isCtrlPressed, event.isAltPressed)) {
            bindings[window]?.release()
        }
        return false
    }

    fun onClick(window: Int) {
        bindings[window]?.clicked()
    }

    /** Asks for (or gives up) pointer capture in [window] on the user's behalf. */
    fun userCapture(window: Int, on: Boolean) {
        if (on) {
            userWantsWindow = window
            bindings[window]?.clicked()
        } else {
            bindings[window]?.release()
        }
    }

    internal fun register(window: Int, binding: Binding?) {
        if (binding == null) bindings.remove(window) else bindings[window] = binding
    }
}

/**
 * Connects the view that hosts this composition to [GameInput] for guest window [window]
 * (0 = the main screen): joystick motion, captured-pointer events and the capture state.
 */
@Composable
fun GameInputBinding(window: Int, onRelativeMove: (Int, Int) -> Unit = { _, _ -> }) {
    val view = LocalView.current
    val context = LocalContext.current
    val moveRef = rememberUpdatedState(onRelativeMove)
    LaunchedEffect(Unit) { GameInput.watchDevices(context) }
    val binding = remember(view, window) { GameInput.Binding(view, window) { dx, dy -> moveRef.value(dx, dy) } }
    DisposableEffect(binding) {
        binding.install()
        GameInput.register(window, binding)
        onDispose {
            GameInput.register(window, null)
            binding.uninstall()
        }
    }
    // Ten times a second is plenty for "a game just grabbed the mouse" and costs one JNI read.
    LaunchedEffect(binding) {
        while (true) {
            binding.poll()
            delay(100)
        }
    }
}
