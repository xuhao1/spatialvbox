package com.spatialvbox.app.desktop

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.util.Log
import android.view.InputDevice
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.Window
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.window.DialogWindowProvider
import com.spatialvbox.display.DisplayNative

/** Rectangle of the Linux screen in its hosting Android `Window`'s pixel coordinates. */
data class InputRect(val left: Float, val top: Float, val width: Float, val height: Float) {
    val valid: Boolean get() = width > 0f && height > 0f

    fun contains(x: Float, y: Float): Boolean = valid && x >= left && x <= left + width && y >= top && y <= top + height

    companion object {
        val Empty = InputRect(0f, 0f, 0f, 0f)
    }
}

/** What a `Window.Callback` key hook should do with one Android `KeyEvent`. */
sealed class DesktopKeyDecision {
    /** Let Android / PICO OS handle the key (volume, power, home, app switch). */
    object PassThrough : DesktopKeyDecision()

    /** Swallow the event without forwarding (key repeat — Linux repeats held keys itself). */
    object Consume : DesktopKeyDecision()

    /** Send a key press or release into the shared display input ring. */
    data class ForwardKey(val scanCode: Int, val keyCode: Int, val down: Boolean) : DesktopKeyDecision()

    /** Commit composed text via the guest IME / Unicode bridge. */
    data class CommitText(val text: String) : DesktopKeyDecision()
}

/**
 * Pure translation from Android `KeyEvent` fields to guest keyboard actions (unit-tested on JVM).
 *
 * Matches `display-core/rust/src/keymap.rs` so hardware scan codes (`1..247`) pass through intact,
 * Bluetooth `KEYCODE_BACK` (Esc on many Android keyboards) becomes Linux Escape instead of closing
 * the VM window, and system-only hardware keys still reach PICO OS.
 */
object DesktopKeyTranslator {
    private const val EVDEV_ESC = 1
    private const val MAX_X11_EVDEV = 247

    private val SYSTEM_KEYS =
        setOf(
            KeyEvent.KEYCODE_VOLUME_UP,
            KeyEvent.KEYCODE_VOLUME_DOWN,
            KeyEvent.KEYCODE_VOLUME_MUTE,
            KeyEvent.KEYCODE_POWER,
            KeyEvent.KEYCODE_HOME,
            KeyEvent.KEYCODE_APP_SWITCH,
            KeyEvent.KEYCODE_SLEEP,
            KeyEvent.KEYCODE_WAKEUP,
            KeyEvent.KEYCODE_SOFT_SLEEP,
            KeyEvent.KEYCODE_HEADSETHOOK,
            KeyEvent.KEYCODE_BRIGHTNESS_DOWN,
            KeyEvent.KEYCODE_BRIGHTNESS_UP,
        )

    fun isSystemKey(keyCode: Int): Boolean = keyCode in SYSTEM_KEYS

    /** Whether `keymap.rs` maps this Android `keyCode` when `scanCode == 0`. */
    fun hasAndroidKeyMapping(keyCode: Int): Boolean =
        keyCode in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 ||
            keyCode in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z ||
            keyCode in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 ||
            keyCode in KeyEvent.KEYCODE_NUMPAD_0..KeyEvent.KEYCODE_NUMPAD_9 ||
            keyCode in EXTRA_MAPPED_KEYS

    private val EXTRA_MAPPED_KEYS =
        setOf(
            KeyEvent.KEYCODE_DPAD_UP,
            KeyEvent.KEYCODE_DPAD_DOWN,
            KeyEvent.KEYCODE_DPAD_LEFT,
            KeyEvent.KEYCODE_DPAD_RIGHT,
            KeyEvent.KEYCODE_COMMA,
            KeyEvent.KEYCODE_PERIOD,
            KeyEvent.KEYCODE_ALT_LEFT,
            KeyEvent.KEYCODE_ALT_RIGHT,
            KeyEvent.KEYCODE_SHIFT_LEFT,
            KeyEvent.KEYCODE_SHIFT_RIGHT,
            KeyEvent.KEYCODE_TAB,
            KeyEvent.KEYCODE_SPACE,
            KeyEvent.KEYCODE_ENTER,
            KeyEvent.KEYCODE_DEL,
            KeyEvent.KEYCODE_GRAVE,
            KeyEvent.KEYCODE_MINUS,
            KeyEvent.KEYCODE_EQUALS,
            KeyEvent.KEYCODE_LEFT_BRACKET,
            KeyEvent.KEYCODE_RIGHT_BRACKET,
            KeyEvent.KEYCODE_BACKSLASH,
            KeyEvent.KEYCODE_SEMICOLON,
            KeyEvent.KEYCODE_APOSTROPHE,
            KeyEvent.KEYCODE_SLASH,
            KeyEvent.KEYCODE_PAGE_UP,
            KeyEvent.KEYCODE_PAGE_DOWN,
            KeyEvent.KEYCODE_ESCAPE,
            KeyEvent.KEYCODE_FORWARD_DEL,
            KeyEvent.KEYCODE_CTRL_LEFT,
            KeyEvent.KEYCODE_CTRL_RIGHT,
            KeyEvent.KEYCODE_CAPS_LOCK,
            KeyEvent.KEYCODE_SCROLL_LOCK,
            KeyEvent.KEYCODE_META_LEFT,
            KeyEvent.KEYCODE_META_RIGHT,
            KeyEvent.KEYCODE_SYSRQ,
            KeyEvent.KEYCODE_BREAK,
            KeyEvent.KEYCODE_MOVE_HOME,
            KeyEvent.KEYCODE_MOVE_END,
            KeyEvent.KEYCODE_INSERT,
            KeyEvent.KEYCODE_NUM_LOCK,
            KeyEvent.KEYCODE_NUMPAD_DIVIDE,
            KeyEvent.KEYCODE_NUMPAD_MULTIPLY,
            KeyEvent.KEYCODE_NUMPAD_SUBTRACT,
            KeyEvent.KEYCODE_NUMPAD_ADD,
            KeyEvent.KEYCODE_NUMPAD_DOT,
            KeyEvent.KEYCODE_NUMPAD_ENTER,
            KeyEvent.KEYCODE_MENU,
        )

    fun translate(
        action: Int,
        keyCode: Int,
        scanCode: Int,
        repeatCount: Int,
        source: Int,
        unicodeChar: Int = 0,
        characters: String? = null,
    ): DesktopKeyDecision {
        if (isSystemKey(keyCode)) return DesktopKeyDecision.PassThrough

        // Many Bluetooth keyboards report the Esc key as Android KEYCODE_BACK; translate keyboard
        // Back to Linux Escape so pressing Esc inside Linux never closes the VM window.
        val isKeyboard = (source and InputDevice.SOURCE_KEYBOARD) == InputDevice.SOURCE_KEYBOARD
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            if (!isKeyboard && scanCode != EVDEV_ESC) return DesktopKeyDecision.PassThrough
            return when (action) {
                KeyEvent.ACTION_DOWN -> if (repeatCount == 0) DesktopKeyDecision.ForwardKey(EVDEV_ESC, KeyEvent.KEYCODE_ESCAPE, true) else DesktopKeyDecision.Consume
                KeyEvent.ACTION_UP -> DesktopKeyDecision.ForwardKey(EVDEV_ESC, KeyEvent.KEYCODE_ESCAPE, false)
                else -> DesktopKeyDecision.Consume
            }
        }

        val safeScan = if (scanCode in 1..MAX_X11_EVDEV) scanCode else 0
        return when (action) {
            KeyEvent.ACTION_DOWN -> {
                if (repeatCount > 0) return DesktopKeyDecision.Consume
                if (safeScan == 0 && !hasAndroidKeyMapping(keyCode)) {
                    val printable = unicodeChar >= 0x20 && (unicodeChar and KeyCharacterMap.COMBINING_ACCENT) == 0
                    if (printable) return DesktopKeyDecision.CommitText(unicodeChar.toChar().toString())
                    return DesktopKeyDecision.PassThrough
                }
                DesktopKeyDecision.ForwardKey(safeScan, keyCode, true)
            }
            KeyEvent.ACTION_UP -> {
                if (safeScan == 0 && !hasAndroidKeyMapping(keyCode)) return DesktopKeyDecision.Consume
                DesktopKeyDecision.ForwardKey(safeScan, keyCode, false)
            }
            KeyEvent.ACTION_MULTIPLE -> {
                if (!characters.isNullOrEmpty()) DesktopKeyDecision.CommitText(characters) else DesktopKeyDecision.Consume
            }
            else -> DesktopKeyDecision.PassThrough
        }
    }
}

/** Sink receiving translated pointer events (implemented by `DesktopSession` at runtime, mocked in tests). */
interface DesktopPointerSink {
    fun moveAbsolute(desktopX: Int, desktopY: Int, localX: Float, localY: Float, areaWidth: Int, areaHeight: Int)

    fun button(buttonBit: Int, down: Boolean)

    fun scroll(horizontal120: Int, vertical120: Int)

    fun hidePointer()

    fun onPress() {}
}

/**
 * Pure state machine turning raw Android `MotionEvent` fields (both touch/ray and Bluetooth mouse
 * hover/button/scroll) into lock-free guest pointer events (unit-tested on JVM).
 *
 * Handles Android / PICO OS 6 mouse semantics directly:
 *  - `ACTION_HOVER_ENTER` / `ACTION_HOVER_MOVE` / `ACTION_HOVER_EXIT` move and hide the cursor.
 *  - `ACTION_BUTTON_PRESS` / `ACTION_BUTTON_RELEASE` (used by PICO OS 6 for right, middle, back
 *    and forward mouse buttons even without `ACTION_DOWN` / `ACTION_UP`) update the exact button
 *    bitmask using both `buttonState` and `actionButton`.
 *  - `ACTION_DOWN` / `ACTION_MOVE` / `ACTION_UP` / `ACTION_CANCEL` handle both mouse primary drag
 *    and button-less ray / touch / hand-pinch contact without duplicate button transitions.
 *  - `ACTION_SCROLL` forwards high-resolution horizontal and vertical wheel deltas (120 per detent).
 */
class DesktopPointerState(private val sink: DesktopPointerSink) {
    private var buttons = 0
    private var syntheticPrimary = false
    private var hasCursor = false
    private var lastLocalX = 0f
    private var lastLocalY = 0f
    private var swipeActive = false
    private var lastSwipeX = 0f
    private var lastSwipeY = 0f
    private val swipeRemainder = GameInput.Remainder()

    val pressedButtons: Int get() = buttons

    fun hasPressedButtons(): Boolean = buttons != 0

    fun onMotion(
        actionMasked: Int,
        windowX: Float,
        windowY: Float,
        bounds: InputRect,
        desktopWidth: Int,
        desktopHeight: Int,
        buttonState: Int,
        actionButton: Int,
        hScroll: Float = 0f,
        vScroll: Float = 0f,
        classification: Int = MotionEvent.CLASSIFICATION_NONE,
        gestureScrollX: Float = 0f,
        gestureScrollY: Float = 0f,
    ): Boolean {
        if (!bounds.valid || desktopWidth <= 0 || desktopHeight <= 0) return false

        // Android 14+ TouchpadInputMapper delivers two-finger trackpad scrolling as a
        // CLASSIFICATION_TWO_FINGER_SWIPE touch stream (ACTION_DOWN/MOVE/UP with buttonState=0).
        // Convert it directly into smooth wheel scroll without ever synthesizing a primary click.
        if (classification == MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE || swipeActive && (actionMasked == MotionEvent.ACTION_UP || actionMasked == MotionEvent.ACTION_CANCEL)) {
            if (classification == MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE) {
                return handleTwoFingerSwipe(actionMasked, windowX, windowY, bounds, desktopWidth, desktopHeight, gestureScrollX, gestureScrollY)
            }
            swipeActive = false
            swipeRemainder.reset()
            return true
        }
        if (classification == MotionEvent.CLASSIFICATION_PINCH) {
            return bounds.contains(windowX, windowY)
        }

        val inside = bounds.contains(windowX, windowY)
        if (actionMasked == MotionEvent.ACTION_HOVER_EXIT) {
            syntheticPrimary = false
            if (buttons == 0) sink.hidePointer()
            return inside || buttons == 0
        }
        if (!inside && buttons == 0) return false

        val localX = (windowX - bounds.left).coerceIn(0f, bounds.width)
        val localY = (windowY - bounds.top).coerceIn(0f, bounds.height)
        lastLocalX = localX
        lastLocalY = localY
        hasCursor = true
        val areaW = bounds.width.toInt().coerceAtLeast(1)
        val areaH = bounds.height.toInt().coerceAtLeast(1)
        val (dx, dy) = DesktopLayout.toDesktop(localX, localY, areaW, areaH, desktopWidth, desktopHeight)
        sink.moveAbsolute(dx, dy, localX, localY, areaW, areaH)

        if (actionMasked == MotionEvent.ACTION_SCROLL) {
            val hx = (hScroll * 120f).toInt()
            val vy = (vScroll * 120f).toInt()
            if (hx != 0 || vy != 0) sink.scroll(hx, vy)
        }

        val stateMask = buttonState and BUTTON_MASK_ALL
        val actionBit = actionButton and BUTTON_MASK_ALL
        val nextButtons =
            when (actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    sink.onPress()
                    if (stateMask != 0) {
                        syntheticPrimary = false
                        stateMask
                    } else {
                        syntheticPrimary = true
                        MotionEvent.BUTTON_PRIMARY
                    }
                }
                MotionEvent.ACTION_MOVE -> {
                    if (stateMask != 0) {
                        syntheticPrimary = false
                        stateMask
                    } else if (syntheticPrimary) {
                        MotionEvent.BUTTON_PRIMARY
                    } else {
                        0
                    }
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    syntheticPrimary = false
                    stateMask
                }
                MotionEvent.ACTION_BUTTON_PRESS -> {
                    sink.onPress()
                    syntheticPrimary = false
                    (buttons or stateMask or actionBit) and BUTTON_MASK_ALL
                }
                MotionEvent.ACTION_BUTTON_RELEASE -> {
                    syntheticPrimary = false
                    val fromState = if (actionBit != 0) (buttons or stateMask) and actionBit.inv() else stateMask
                    fromState and BUTTON_MASK_ALL
                }
                MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE, MotionEvent.ACTION_SCROLL -> {
                    syntheticPrimary = false
                    stateMask
                }
                else -> buttons
            }

        emitButtonDiff(nextButtons)
        return true
    }

    /**
     * Applies relative pointer motion (from a raw `SOURCE_TOUCHPAD` or trackball) inside [bounds],
     * clamping the cursor to the viewport and updating real hardware buttons without synthesizing
     * a left click on finger contact.
     */
    fun onRelativeMotion(
        deltaX: Float,
        deltaY: Float,
        bounds: InputRect,
        desktopWidth: Int,
        desktopHeight: Int,
        actionMasked: Int = MotionEvent.ACTION_MOVE,
        buttonState: Int = 0,
        actionButton: Int = 0,
        scrollH120: Int = 0,
        scrollV120: Int = 0,
    ): Boolean {
        if (!bounds.valid || desktopWidth <= 0 || desktopHeight <= 0) return false
        if (!hasCursor) {
            lastLocalX = bounds.width / 2f
            lastLocalY = bounds.height / 2f
            hasCursor = true
        }
        val areaW = bounds.width.toInt().coerceAtLeast(1)
        val areaH = bounds.height.toInt().coerceAtLeast(1)
        if (deltaX != 0f || deltaY != 0f) {
            val scaleX = bounds.width / desktopWidth.toFloat()
            val scaleY = bounds.height / desktopHeight.toFloat()
            lastLocalX = (lastLocalX + deltaX * scaleX).coerceIn(0f, bounds.width)
            lastLocalY = (lastLocalY + deltaY * scaleY).coerceIn(0f, bounds.height)
            val (dx, dy) = DesktopLayout.toDesktop(lastLocalX, lastLocalY, areaW, areaH, desktopWidth, desktopHeight)
            sink.moveAbsolute(dx, dy, lastLocalX, lastLocalY, areaW, areaH)
        }
        if (scrollH120 != 0 || scrollV120 != 0) sink.scroll(scrollH120, scrollV120)

        val stateMask = buttonState and BUTTON_MASK_ALL
        val actionBit = actionButton and BUTTON_MASK_ALL
        val nextButtons =
            when (actionMasked) {
                MotionEvent.ACTION_BUTTON_PRESS -> {
                    sink.onPress()
                    (buttons or stateMask or actionBit) and BUTTON_MASK_ALL
                }
                MotionEvent.ACTION_BUTTON_RELEASE ->
                    if (actionBit != 0) ((buttons or stateMask) and actionBit.inv()) and BUTTON_MASK_ALL else stateMask
                else -> {
                    if (stateMask != 0 && buttons == 0) sink.onPress()
                    stateMask
                }
            }
        syntheticPrimary = false
        emitButtonDiff(nextButtons)
        return true
    }

    private fun handleTwoFingerSwipe(
        actionMasked: Int,
        windowX: Float,
        windowY: Float,
        bounds: InputRect,
        desktopWidth: Int,
        desktopHeight: Int,
        gestureScrollX: Float,
        gestureScrollY: Float,
    ): Boolean {
        val inside = bounds.contains(windowX, windowY)
        if (!inside && !swipeActive) return false
        when (actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                swipeActive = true
                lastSwipeX = windowX
                lastSwipeY = windowY
                swipeRemainder.reset()
                if (inside) {
                    val localX = (windowX - bounds.left).coerceIn(0f, bounds.width)
                    val localY = (windowY - bounds.top).coerceIn(0f, bounds.height)
                    lastLocalX = localX
                    lastLocalY = localY
                    hasCursor = true
                    val areaW = bounds.width.toInt().coerceAtLeast(1)
                    val areaH = bounds.height.toInt().coerceAtLeast(1)
                    val (dx, dy) = DesktopLayout.toDesktop(localX, localY, areaW, areaH, desktopWidth, desktopHeight)
                    sink.moveAbsolute(dx, dy, localX, localY, areaW, areaH)
                }
            }
            MotionEvent.ACTION_MOVE -> {
                if (!swipeActive) {
                    swipeActive = true
                    lastSwipeX = windowX
                    lastSwipeY = windowY
                    return true
                }
                val hasAxis = gestureScrollX != 0f || gestureScrollY != 0f
                val dx = if (hasAxis) gestureScrollX else (lastSwipeX - windowX)
                val dy = if (hasAxis) gestureScrollY else (lastSwipeY - windowY)
                lastSwipeX = windowX
                lastSwipeY = windowY
                val (hx, vy) = swipeRemainder.take((dx / GESTURE_SCROLL_PX_PER_DETENT) * 120f, (-dy / GESTURE_SCROLL_PX_PER_DETENT) * 120f)
                if (hx != 0 || vy != 0) sink.scroll(hx, vy)
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                swipeActive = false
                swipeRemainder.reset()
            }
        }
        return true
    }

    /** Releases any held buttons (called when the window loses focus or is disposed). */
    fun releaseAll(hide: Boolean = false) {
        syntheticPrimary = false
        swipeActive = false
        swipeRemainder.reset()
        emitButtonDiff(0)
        if (hide) sink.hidePointer()
    }

    private fun emitButtonDiff(next: Int) {
        var changed = next xor buttons
        while (changed != 0) {
            val bit = Integer.lowestOneBit(changed)
            sink.button(bit, next and bit != 0)
            changed = changed xor bit
        }
        buttons = next
    }

    companion object {
        const val GESTURE_SCROLL_PX_PER_DETENT = 32f

        const val BUTTON_MASK_ALL =
            MotionEvent.BUTTON_PRIMARY or
                MotionEvent.BUTTON_SECONDARY or
                MotionEvent.BUTTON_TERTIARY or
                MotionEvent.BUTTON_BACK or
                MotionEvent.BUTTON_FORWARD

        fun isMouseOrTrackpadSource(source: Int, toolType: Int = MotionEvent.TOOL_TYPE_UNKNOWN): Boolean =
            (source and InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE ||
                (source and InputDevice.SOURCE_MOUSE_RELATIVE) == InputDevice.SOURCE_MOUSE_RELATIVE ||
                (source and InputDevice.SOURCE_TOUCHPAD) == InputDevice.SOURCE_TOUCHPAD ||
                (source and InputDevice.SOURCE_TRACKBALL) == InputDevice.SOURCE_TRACKBALL ||
                toolType == MotionEvent.TOOL_TYPE_MOUSE

        fun isRawTouchpadSource(source: Int): Boolean =
            (source and InputDevice.SOURCE_TOUCHPAD) == InputDevice.SOURCE_TOUCHPAD &&
                (source and InputDevice.SOURCE_MOUSE) != InputDevice.SOURCE_MOUSE

        fun isPointerGenericMotion(actionMasked: Int, source: Int = InputDevice.SOURCE_UNKNOWN): Boolean =
            actionMasked == MotionEvent.ACTION_HOVER_ENTER ||
                actionMasked == MotionEvent.ACTION_HOVER_MOVE ||
                actionMasked == MotionEvent.ACTION_HOVER_EXIT ||
                actionMasked == MotionEvent.ACTION_BUTTON_PRESS ||
                actionMasked == MotionEvent.ACTION_BUTTON_RELEASE ||
                actionMasked == MotionEvent.ACTION_SCROLL ||
                (actionMasked == MotionEvent.ACTION_MOVE && isMouseOrTrackpadSource(source))
    }
}

/** Sink receiving curved-screen Stage pointer events (unit-tested on JVM). */
interface StagePointerSink {
    fun moveAbsolute(desktopX: Int, desktopY: Int)

    fun button(buttonBit: Int, down: Boolean)

    fun scroll(horizontal120: Int, vertical120: Int)

    fun onPress() {}
}

/**
 * Pure pointer state machine for mouse, Bluetooth trackpad, and trackball input in Full Space
 * Curved Stage (`DesktopStage`), where there is no 2D Planar panel rect to hit-test against.
 *
 * Maps incoming `SOURCE_MOUSE` absolute window/display coordinates, `AXIS_RELATIVE_X/Y`,
 * `SOURCE_MOUSE_RELATIVE`, raw `SOURCE_TOUCHPAD` deltas, trackball motion, and Android 14+
 * `CLASSIFICATION_TWO_FINGER_SWIPE` gestures into unified desktop pixel coordinates on window 0.
 */
class StagePointerState(private val sink: StagePointerSink) {
    private var cursorX = 0f
    private var cursorY = 0f
    private var initialized = false
    private var buttons = 0
    private var syntheticPrimary = false
    private var hasLastAbs = false
    private var lastAbsX = 0f
    private var lastAbsY = 0f
    private var swipeActive = false
    private var lastSwipeX = 0f
    private var lastSwipeY = 0f
    private val swipeRemainder = GameInput.Remainder()

    val pressedButtons: Int get() = buttons
    val currentX: Int get() = cursorX.toInt()
    val currentY: Int get() = cursorY.toInt()

    /** Keeps mouse/trackpad coordinates synced with eye-gaze / controller ray hits on window 0. */
    fun syncExternal(desktopX: Int, desktopY: Int) {
        cursorX = desktopX.toFloat()
        cursorY = desktopY.toFloat()
        initialized = true
    }

    /** Moves the cursor by a relative delta (pixels) and emits absolute desktop coordinates. */
    fun moveRelative(dx: Float, dy: Float, desktopWidth: Int, desktopHeight: Int, emit: Boolean = true) {
        if (desktopWidth <= 0 || desktopHeight <= 0) return
        ensureInitialized(desktopWidth, desktopHeight)
        cursorX = (cursorX + dx).coerceIn(0f, (desktopWidth - 1).toFloat())
        cursorY = (cursorY + dy).coerceIn(0f, (desktopHeight - 1).toFloat())
        if (emit) sink.moveAbsolute(cursorX.toInt(), cursorY.toInt())
    }

    fun onRelativeMotion(
        dx: Float,
        dy: Float,
        desktopWidth: Int,
        desktopHeight: Int,
        actionMasked: Int = MotionEvent.ACTION_MOVE,
        buttonState: Int = 0,
        actionButton: Int = 0,
        scrollH120: Int = 0,
        scrollV120: Int = 0,
    ): Boolean {
        if (desktopWidth <= 0 || desktopHeight <= 0) return false
        ensureInitialized(desktopWidth, desktopHeight)
        if (dx != 0f || dy != 0f) moveRelative(dx, dy, desktopWidth, desktopHeight, emit = true)
        if (scrollH120 != 0 || scrollV120 != 0) sink.scroll(scrollH120, scrollV120)
        applyButtons(actionMasked, buttonState, actionButton, allowSyntheticPrimary = false)
        return true
    }

    fun onMotion(
        actionMasked: Int,
        source: Int,
        windowX: Float,
        windowY: Float,
        windowWidth: Float,
        windowHeight: Float,
        desktopWidth: Int,
        desktopHeight: Int,
        buttonState: Int,
        actionButton: Int,
        hScroll: Float = 0f,
        vScroll: Float = 0f,
        relX: Float = 0f,
        relY: Float = 0f,
        axisMaxX: Float = 0f,
        axisMaxY: Float = 0f,
        classification: Int = MotionEvent.CLASSIFICATION_NONE,
        gestureScrollX: Float = 0f,
        gestureScrollY: Float = 0f,
    ): Boolean {
        if (desktopWidth <= 0 || desktopHeight <= 0) return false
        ensureInitialized(desktopWidth, desktopHeight)

        if (classification == MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE || swipeActive && (actionMasked == MotionEvent.ACTION_UP || actionMasked == MotionEvent.ACTION_CANCEL)) {
            if (classification == MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE) {
                when (actionMasked) {
                    MotionEvent.ACTION_DOWN -> {
                        swipeActive = true
                        lastSwipeX = windowX
                        lastSwipeY = windowY
                        swipeRemainder.reset()
                    }
                    MotionEvent.ACTION_MOVE -> {
                        if (!swipeActive) {
                            swipeActive = true
                            lastSwipeX = windowX
                            lastSwipeY = windowY
                        } else {
                            val hasAxis = gestureScrollX != 0f || gestureScrollY != 0f
                            val dx = if (hasAxis) gestureScrollX else (lastSwipeX - windowX)
                            val dy = if (hasAxis) gestureScrollY else (lastSwipeY - windowY)
                            lastSwipeX = windowX
                            lastSwipeY = windowY
                            val (hx, vy) = swipeRemainder.take((dx / DesktopPointerState.GESTURE_SCROLL_PX_PER_DETENT) * 120f, (-dy / DesktopPointerState.GESTURE_SCROLL_PX_PER_DETENT) * 120f)
                            if (hx != 0 || vy != 0) sink.scroll(hx, vy)
                        }
                    }
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                        swipeActive = false
                        swipeRemainder.reset()
                    }
                }
                return true
            }
            swipeActive = false
            swipeRemainder.reset()
            return true
        }
        if (classification == MotionEvent.CLASSIFICATION_PINCH) return true

        val isRelativeSource = (source and InputDevice.SOURCE_MOUSE_RELATIVE) == InputDevice.SOURCE_MOUSE_RELATIVE
        if (isRelativeSource) {
            val dx = if (relX != 0f || relY != 0f) relX else windowX
            val dy = if (relX != 0f || relY != 0f) relY else windowY
            moveRelative(dx, dy, desktopWidth, desktopHeight, emit = true)
        } else if (relX != 0f || relY != 0f) {
            moveRelative(relX, relY, desktopWidth, desktopHeight, emit = true)
        } else if (actionMasked != MotionEvent.ACTION_HOVER_EXIT) {
            val spanW: Float
            val spanH: Float
            when {
                windowWidth >= MIN_SPAN_PX && windowHeight >= MIN_SPAN_PX && windowX <= windowWidth + 4f && windowY <= windowHeight + 4f -> {
                    spanW = windowWidth
                    spanH = windowHeight
                }
                axisMaxX >= MIN_SPAN_PX && axisMaxY >= MIN_SPAN_PX -> {
                    spanW = axisMaxX
                    spanH = axisMaxY
                }
                else -> {
                    spanW = 0f
                    spanH = 0f
                }
            }
            if (spanW > 0f && spanH > 0f) {
                cursorX = ((windowX / spanW) * desktopWidth).coerceIn(0f, (desktopWidth - 1).toFloat())
                cursorY = ((windowY / spanH) * desktopHeight).coerceIn(0f, (desktopHeight - 1).toFloat())
                sink.moveAbsolute(cursorX.toInt(), cursorY.toInt())
            } else {
                if (hasLastAbs) {
                    moveRelative(windowX - lastAbsX, windowY - lastAbsY, desktopWidth, desktopHeight, emit = true)
                } else {
                    sink.moveAbsolute(cursorX.toInt(), cursorY.toInt())
                }
                lastAbsX = windowX
                lastAbsY = windowY
                hasLastAbs = true
            }
        }

        if (actionMasked == MotionEvent.ACTION_SCROLL) {
            val hx = (hScroll * 120f).toInt()
            val vy = (vScroll * 120f).toInt()
            if (hx != 0 || vy != 0) sink.scroll(hx, vy)
        }

        applyButtons(actionMasked, buttonState, actionButton, allowSyntheticPrimary = !isRelativeSource)
        return true
    }

    fun releaseAll() {
        syntheticPrimary = false
        swipeActive = false
        swipeRemainder.reset()
        hasLastAbs = false
        emitButtonDiff(0)
    }

    private fun ensureInitialized(desktopWidth: Int, desktopHeight: Int) {
        if (!initialized) {
            cursorX = desktopWidth / 2f
            cursorY = desktopHeight / 2f
            initialized = true
        }
    }

    private fun applyButtons(actionMasked: Int, buttonState: Int, actionButton: Int, allowSyntheticPrimary: Boolean) {
        val stateMask = buttonState and DesktopPointerState.BUTTON_MASK_ALL
        val actionBit = actionButton and DesktopPointerState.BUTTON_MASK_ALL
        val nextButtons =
            when (actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    sink.onPress()
                    if (stateMask != 0) {
                        syntheticPrimary = false
                        stateMask
                    } else if (allowSyntheticPrimary) {
                        syntheticPrimary = true
                        MotionEvent.BUTTON_PRIMARY
                    } else {
                        0
                    }
                }
                MotionEvent.ACTION_MOVE -> {
                    if (stateMask != 0) {
                        syntheticPrimary = false
                        stateMask
                    } else if (syntheticPrimary) {
                        MotionEvent.BUTTON_PRIMARY
                    } else {
                        0
                    }
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    syntheticPrimary = false
                    stateMask
                }
                MotionEvent.ACTION_BUTTON_PRESS -> {
                    sink.onPress()
                    syntheticPrimary = false
                    (buttons or stateMask or actionBit) and DesktopPointerState.BUTTON_MASK_ALL
                }
                MotionEvent.ACTION_BUTTON_RELEASE -> {
                    syntheticPrimary = false
                    val fromState = if (actionBit != 0) (buttons or stateMask) and actionBit.inv() else stateMask
                    fromState and DesktopPointerState.BUTTON_MASK_ALL
                }
                MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE, MotionEvent.ACTION_HOVER_EXIT, MotionEvent.ACTION_SCROLL -> {
                    syntheticPrimary = false
                    stateMask
                }
                else -> buttons
            }
        emitButtonDiff(nextButtons)
    }

    private fun emitButtonDiff(next: Int) {
        var changed = next xor buttons
        while (changed != 0) {
            val bit = Integer.lowestOneBit(changed)
            sink.button(bit, next and bit != 0)
            changed = changed xor bit
        }
        buttons = next
    }

    private companion object {
        const val MIN_SPAN_PX = 64f
    }
}

/**
 * Installs a delegating `Window.Callback` on the hosting Android `Window` of a Linux screen so
 * PICO Bluetooth/USB mouse and keyboard events reach the VM directly — even when `SpatialView`
 * (`AndroidView`) fills the window or Compose focus has drifted.
 *
 * Returns `true` when the native window hook is active (callers then skip redundant Compose
 * pointer/key forwarding to avoid duplicate events).
 */
@Composable
fun rememberDesktopWindowInputHook(
    guestWindow: Int,
    desktopWidth: Int,
    desktopHeight: Int,
    boundsProvider: () -> InputRect,
    pausedProvider: () -> Boolean,
    composeFocus: FocusRequester,
    onLocalMove: (x: Float, y: Float, areaW: Int, areaH: Int) -> Unit = { _, _, _, _ -> },
    onLocalHide: () -> Unit = {},
    onPointerActivity: () -> Unit = {},
): Boolean {
    val view = LocalView.current
    val hostWindow = remember(view) { view.findHostWindow() }
    val boundsRef = rememberUpdatedState(boundsProvider)
    val pausedRef = rememberUpdatedState(pausedProvider)
    val widthRef = rememberUpdatedState(desktopWidth)
    val heightRef = rememberUpdatedState(desktopHeight)
    val moveRef = rememberUpdatedState(onLocalMove)
    val hideRef = rememberUpdatedState(onLocalHide)
    val activityRef = rememberUpdatedState(onPointerActivity)

    DisposableEffect(hostWindow, view, guestWindow) {
        val window = hostWindow ?: return@DisposableEffect onDispose {}
        val previous = window.callback ?: return@DisposableEffect onDispose {}
        var loggedKey = false
        var loggedPointer = false
        var loggedMotionMeta = false
        val rawTouchpad = GameInput.TouchpadDeltaTracker()

        fun resolvedBounds(): InputRect {
            val b = boundsRef.value()
            if (b.valid) return b
            return if (view.width > 0 && view.height > 0) InputRect(0f, 0f, view.width.toFloat(), view.height.toFloat()) else InputRect.Empty
        }

        val pointerState =
            DesktopPointerState(
                object : DesktopPointerSink {
                    override fun moveAbsolute(desktopX: Int, desktopY: Int, localX: Float, localY: Float, areaWidth: Int, areaHeight: Int) {
                        if (!loggedPointer) {
                            loggedPointer = true
                            Log.i(TAG, "window input hook forwarding pointer to guest window $guestWindow (${desktopX},${desktopY})")
                        }
                        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
                        DesktopSession.pushTo(guestWindow, DisplayNative.KIND_POINTER_ABS, desktopX, desktopY, 0)
                        moveRef.value(localX, localY, areaWidth, areaHeight)
                        activityRef.value()
                    }

                    override fun button(buttonBit: Int, down: Boolean) {
                        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
                        DesktopSession.pushTo(guestWindow, DisplayNative.KIND_BUTTON, buttonBit, 0, if (down) 1 else 0)
                        activityRef.value()
                    }

                    override fun scroll(horizontal120: Int, vertical120: Int) {
                        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
                        DesktopSession.pushTo(guestWindow, DisplayNative.KIND_SCROLL, horizontal120, vertical120, 0)
                        activityRef.value()
                    }

                    override fun hidePointer() {
                        hideRef.value()
                    }

                    override fun onPress() {
                        requestHostFocus(view, composeFocus)
                        GameInput.onClick(guestWindow)
                    }
                }
            )

        fun forwardRawTouchpad(event: MotionEvent): Boolean {
            val delta = extractRawTouchpadDelta(rawTouchpad, event)
            return pointerState.onRelativeMotion(
                deltaX = delta.moveX,
                deltaY = delta.moveY,
                bounds = resolvedBounds(),
                desktopWidth = widthRef.value,
                desktopHeight = heightRef.value,
                actionMasked = event.actionMasked,
                buttonState = event.buttonState,
                actionButton = event.actionButton,
                scrollH120 = delta.scrollH120,
                scrollV120 = delta.scrollV120,
            )
        }

        val callback =
            object : Window.Callback by previous {
                override fun dispatchKeyEvent(event: KeyEvent?): Boolean {
                    if (event == null || pausedRef.value()) return previous.dispatchKeyEvent(event)
                    if (forwardKeyToGuest(guestWindow, event, onFirstKey = {
                            if (!loggedKey) {
                                loggedKey = true
                                Log.i(TAG, "window input hook forwarding keys to guest window $guestWindow (scan=${event.scanCode} code=${event.keyCode})")
                            }
                        })
                    ) {
                        return true
                    }
                    return previous.dispatchKeyEvent(event)
                }

                override fun dispatchKeyShortcutEvent(event: KeyEvent?): Boolean {
                    if (event == null || pausedRef.value()) return previous.dispatchKeyShortcutEvent(event)
                    if (forwardKeyToGuest(guestWindow, event)) return true
                    return previous.dispatchKeyShortcutEvent(event)
                }

                override fun dispatchGenericMotionEvent(event: MotionEvent?): Boolean {
                    if (event == null) return previous.dispatchGenericMotionEvent(event)
                    if (GameInput.motion(event)) return true
                    if (!pausedRef.value() && DesktopPointerState.isPointerGenericMotion(event.actionMasked, event.source)) {
                        if (!loggedMotionMeta) {
                            loggedMotionMeta = true
                            Log.i(
                                TAG,
                                "window $guestWindow first generic motion: source=0x${event.source.toString(16)} tool=${event.firstToolType()} action=${event.actionMasked} class=${event.classification} pos=(${event.x},${event.y}) bounds=${resolvedBounds()}",
                            )
                        }
                        if (DesktopPointerState.isRawTouchpadSource(event.source)) {
                            if (forwardRawTouchpad(event)) return true
                        }
                        val handled =
                            pointerState.onMotion(
                                actionMasked = event.actionMasked,
                                windowX = event.x,
                                windowY = event.y,
                                bounds = resolvedBounds(),
                                desktopWidth = widthRef.value,
                                desktopHeight = heightRef.value,
                                buttonState = event.buttonState,
                                actionButton = event.actionButton,
                                hScroll = if (event.actionMasked == MotionEvent.ACTION_SCROLL) event.getAxisValue(MotionEvent.AXIS_HSCROLL) else 0f,
                                vScroll = if (event.actionMasked == MotionEvent.ACTION_SCROLL) event.getAxisValue(MotionEvent.AXIS_VSCROLL) else 0f,
                                classification = event.classification,
                                gestureScrollX = event.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_X_DISTANCE),
                                gestureScrollY = event.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_Y_DISTANCE),
                            )
                        if (handled) return true
                    }
                    return previous.dispatchGenericMotionEvent(event)
                }

                override fun dispatchTouchEvent(event: MotionEvent?): Boolean {
                    if (event != null && !pausedRef.value()) {
                        if (!loggedMotionMeta && DesktopPointerState.isMouseOrTrackpadSource(event.source, event.firstToolType())) {
                            loggedMotionMeta = true
                            Log.i(
                                TAG,
                                "window $guestWindow first pointer touch: source=0x${event.source.toString(16)} tool=${event.firstToolType()} action=${event.actionMasked} class=${event.classification} pos=(${event.x},${event.y}) bounds=${resolvedBounds()}",
                            )
                        }
                        if (DesktopPointerState.isRawTouchpadSource(event.source)) {
                            forwardRawTouchpad(event)
                        } else {
                            pointerState.onMotion(
                                actionMasked = event.actionMasked,
                                windowX = event.x,
                                windowY = event.y,
                                bounds = resolvedBounds(),
                                desktopWidth = widthRef.value,
                                desktopHeight = heightRef.value,
                                buttonState = event.buttonState,
                                actionButton = 0,
                                classification = event.classification,
                                gestureScrollX = event.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_X_DISTANCE),
                                gestureScrollY = event.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_Y_DISTANCE),
                            )
                        }
                    }
                    // Always delegate so Android / PICO OS keeps window focus activation and
                    // accessibility touch handling intact; Compose fallback is disabled while
                    // this hook is active, so events are never duplicated.
                    return previous.dispatchTouchEvent(event)
                }

                override fun dispatchTrackballEvent(event: MotionEvent?): Boolean {
                    if (event != null && !pausedRef.value()) {
                        val button = if (event.actionMasked == MotionEvent.ACTION_DOWN) MotionEvent.BUTTON_PRIMARY else 0
                        val handled =
                            pointerState.onRelativeMotion(
                                deltaX = event.x * TRACKBALL_STEP_PX,
                                deltaY = event.y * TRACKBALL_STEP_PX,
                                bounds = resolvedBounds(),
                                desktopWidth = widthRef.value,
                                desktopHeight = heightRef.value,
                                actionMasked = event.actionMasked,
                                buttonState = event.buttonState or button,
                                actionButton = button,
                            )
                        if (handled) return true
                    }
                    return previous.dispatchTrackballEvent(event)
                }

                override fun onWindowFocusChanged(hasFocus: Boolean) {
                    previous.onWindowFocusChanged(hasFocus)
                    if (hasFocus) {
                        requestHostFocus(view, composeFocus)
                        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
                    } else {
                        rawTouchpad.reset()
                        pointerState.releaseAll(hide = false)
                    }
                }
            }

        window.callback = callback
        requestHostFocus(view, composeFocus)
        Log.i(TAG, "installed Window.Callback input hook for guest window $guestWindow")
        onDispose {
            rawTouchpad.reset()
            pointerState.releaseAll(hide = true)
            if (window.callback === callback) window.callback = previous
        }
    }
    return hostWindow != null
}

/**
 * Installs a `Window.Callback` hook on the Full Space Curved Stage (`DesktopStage`) Activity
 * window so Bluetooth keyboards, mice, trackpads, and trackballs work on the curved screen
 * alongside eye-gaze pinch and controller rays (which stay untouched via `detectSpatialPointerEvent`).
 *
 * Returns a pair of `(hookActive, stagePointerState)` so eye-gaze hits and captured relative
 * motion can keep the shared curved-screen cursor coordinates in sync.
 */
@Composable
fun rememberStageWindowInputHook(
    desktopWidth: Int,
    desktopHeight: Int,
    composeFocus: FocusRequester,
    onCursorMove: (desktopX: Int, desktopY: Int) -> Unit,
): Pair<Boolean, StagePointerState> {
    val view = LocalView.current
    val hostWindow = remember(view) { view.findHostWindow() }
    val widthRef = rememberUpdatedState(desktopWidth)
    val heightRef = rememberUpdatedState(desktopHeight)
    val moveRef = rememberUpdatedState(onCursorMove)

    val pointerState =
        remember(view) {
            StagePointerState(
                object : StagePointerSink {
                    override fun moveAbsolute(desktopX: Int, desktopY: Int) {
                        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
                        DesktopSession.pushTo(0, DisplayNative.KIND_POINTER_ABS, desktopX, desktopY, 0)
                        moveRef.value(desktopX, desktopY)
                    }

                    override fun button(buttonBit: Int, down: Boolean) {
                        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
                        DesktopSession.pushTo(0, DisplayNative.KIND_BUTTON, buttonBit, 0, if (down) 1 else 0)
                    }

                    override fun scroll(horizontal120: Int, vertical120: Int) {
                        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
                        DesktopSession.pushTo(0, DisplayNative.KIND_SCROLL, horizontal120, vertical120, 0)
                    }

                    override fun onPress() {
                        requestHostFocus(view, composeFocus)
                        GameInput.onClick(0)
                    }
                }
            )
        }

    DisposableEffect(hostWindow, view, pointerState) {
        val window = hostWindow ?: return@DisposableEffect onDispose {}
        val previous = window.callback ?: return@DisposableEffect onDispose {}
        var loggedKey = false
        var loggedPointer = false
        val rawTouchpad = GameInput.TouchpadDeltaTracker()

        fun logFirstPointer(kind: String, event: MotionEvent) {
            if (!loggedPointer) {
                loggedPointer = true
                val decor = window.decorView
                Log.i(
                    TAG,
                    "stage input hook first $kind: source=0x${event.source.toString(16)} tool=${event.firstToolType()} action=${event.actionMasked} class=${event.classification} pos=(${event.x},${event.y}) decor=${decor.width}x${decor.height}",
                )
            }
        }

        fun forwardMouseOrTrackpad(kind: String, event: MotionEvent): Boolean {
            logFirstPointer(kind, event)
            if (DesktopPointerState.isRawTouchpadSource(event.source)) {
                val delta = extractRawTouchpadDelta(rawTouchpad, event)
                return pointerState.onRelativeMotion(
                    dx = delta.moveX,
                    dy = delta.moveY,
                    desktopWidth = widthRef.value,
                    desktopHeight = heightRef.value,
                    actionMasked = event.actionMasked,
                    buttonState = event.buttonState,
                    actionButton = event.actionButton,
                    scrollH120 = delta.scrollH120,
                    scrollV120 = delta.scrollV120,
                )
            }
            val decor = window.decorView
            val rangeX = event.device?.getMotionRange(MotionEvent.AXIS_X, event.source)
            val rangeY = event.device?.getMotionRange(MotionEvent.AXIS_Y, event.source)
            return pointerState.onMotion(
                actionMasked = event.actionMasked,
                source = event.source,
                windowX = event.x,
                windowY = event.y,
                windowWidth = decor.width.toFloat(),
                windowHeight = decor.height.toFloat(),
                desktopWidth = widthRef.value,
                desktopHeight = heightRef.value,
                buttonState = event.buttonState,
                actionButton = event.actionButton,
                hScroll = if (event.actionMasked == MotionEvent.ACTION_SCROLL) event.getAxisValue(MotionEvent.AXIS_HSCROLL) else 0f,
                vScroll = if (event.actionMasked == MotionEvent.ACTION_SCROLL) event.getAxisValue(MotionEvent.AXIS_VSCROLL) else 0f,
                relX = event.getAxisValue(MotionEvent.AXIS_RELATIVE_X),
                relY = event.getAxisValue(MotionEvent.AXIS_RELATIVE_Y),
                axisMaxX = rangeX?.max ?: 0f,
                axisMaxY = rangeY?.max ?: 0f,
                classification = event.classification,
                gestureScrollX = event.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_X_DISTANCE),
                gestureScrollY = event.getAxisValue(MotionEvent.AXIS_GESTURE_SCROLL_Y_DISTANCE),
            )
        }

        val callback =
            object : Window.Callback by previous {
                override fun dispatchKeyEvent(event: KeyEvent?): Boolean {
                    if (event == null) return previous.dispatchKeyEvent(event)
                    if (forwardKeyToGuest(0, event, onFirstKey = {
                            if (!loggedKey) {
                                loggedKey = true
                                Log.i(TAG, "stage input hook forwarding keys (scan=${event.scanCode} code=${event.keyCode})")
                            }
                        })
                    ) {
                        return true
                    }
                    return previous.dispatchKeyEvent(event)
                }

                override fun dispatchKeyShortcutEvent(event: KeyEvent?): Boolean {
                    if (event != null && forwardKeyToGuest(0, event)) return true
                    return previous.dispatchKeyShortcutEvent(event)
                }

                override fun dispatchGenericMotionEvent(event: MotionEvent?): Boolean {
                    if (event == null) return previous.dispatchGenericMotionEvent(event)
                    if (GameInput.motion(event)) return true
                    if (DesktopPointerState.isMouseOrTrackpadSource(event.source, event.firstToolType()) &&
                        DesktopPointerState.isPointerGenericMotion(event.actionMasked, event.source)
                    ) {
                        if (forwardMouseOrTrackpad("generic", event)) return true
                    }
                    return previous.dispatchGenericMotionEvent(event)
                }

                override fun dispatchTouchEvent(event: MotionEvent?): Boolean {
                    // Only intercept hardware mouse / trackpad events; leave gaze-pinch and
                    // controller/hand-ray spatial events untouched for detectSpatialPointerEvent.
                    if (event != null && DesktopPointerState.isMouseOrTrackpadSource(event.source, event.firstToolType())) {
                        forwardMouseOrTrackpad("touch", event)
                    }
                    return previous.dispatchTouchEvent(event)
                }

                override fun dispatchTrackballEvent(event: MotionEvent?): Boolean {
                    if (event != null) {
                        logFirstPointer("trackball", event)
                        val button = if (event.actionMasked == MotionEvent.ACTION_DOWN) MotionEvent.BUTTON_PRIMARY else 0
                        if (pointerState.onRelativeMotion(
                                dx = event.x * TRACKBALL_STEP_PX,
                                dy = event.y * TRACKBALL_STEP_PX,
                                desktopWidth = widthRef.value,
                                desktopHeight = heightRef.value,
                                actionMasked = event.actionMasked,
                                buttonState = event.buttonState or button,
                                actionButton = button,
                            )
                        ) {
                            return true
                        }
                    }
                    return previous.dispatchTrackballEvent(event)
                }

                override fun onWindowFocusChanged(hasFocus: Boolean) {
                    previous.onWindowFocusChanged(hasFocus)
                    if (hasFocus) {
                        requestHostFocus(view, composeFocus)
                        if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
                    } else {
                        rawTouchpad.reset()
                        pointerState.releaseAll()
                    }
                }
            }

        window.callback = callback
        requestHostFocus(view, composeFocus)
        Log.i(TAG, "installed Stage Window.Callback input hook")
        onDispose {
            rawTouchpad.reset()
            pointerState.releaseAll()
            if (window.callback === callback) window.callback = previous
        }
    }
    return (hostWindow != null) to pointerState
}

private fun MotionEvent.firstToolType(): Int = if (pointerCount > 0) getToolType(0) else MotionEvent.TOOL_TYPE_UNKNOWN

private fun extractRawTouchpadDelta(tracker: GameInput.TouchpadDeltaTracker, event: MotionEvent): GameInput.TouchpadDelta {
    val res = event.device?.getMotionRange(MotionEvent.AXIS_X, event.source)?.resolution ?: 0f
    val scale = if (res > 0f) (12f / res).coerceIn(0.25f, 2.0f) else GameInput.TouchpadDeltaTracker.DEFAULT_MOVE_SCALE
    val action = event.actionMasked
    val count = event.pointerCount
    var moveX = 0f
    var moveY = 0f
    var scrollH = 0
    var scrollV = 0
    fun add(d: GameInput.TouchpadDelta) {
        moveX += d.moveX
        moveY += d.moveY
        scrollH += d.scrollH120
        scrollV += d.scrollV120
    }
    if (count >= 2 && action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL) {
        if (action == MotionEvent.ACTION_MOVE) {
            for (h in 0 until event.historySize) {
                add(tracker.onTwoFinger(action, (event.getHistoricalX(0, h) + event.getHistoricalX(1, h)) * 0.5f, (event.getHistoricalY(0, h) + event.getHistoricalY(1, h)) * 0.5f))
            }
        }
        add(tracker.onTwoFinger(action, (event.getX(0) + event.getX(1)) * 0.5f, (event.getY(0) + event.getY(1)) * 0.5f))
    } else if (count == 1) {
        val id = event.getPointerId(0)
        if (action == MotionEvent.ACTION_MOVE) {
            for (h in 0 until event.historySize) {
                add(tracker.onSingle(action, id, event.getHistoricalX(0, h), event.getHistoricalY(0, h), scale))
            }
        }
        add(tracker.onSingle(action, id, event.getX(0), event.getY(0), scale))
    } else {
        tracker.reset()
    }
    return GameInput.TouchpadDelta(moveX, moveY, scrollH, scrollV)
}

private const val TRACKBALL_STEP_PX = 24f

/**
 * Installs a keyboard-only forwarding hook on a floating `Augment` (control bar / quick settings)
 * dialog window so typing on a Bluetooth keyboard still reaches the Linux VM even immediately
 * after clicking a button on the side bar.
 */
@Composable
fun AugmentKeyForwardHook(guestWindow: Int) {
    val view = LocalView.current
    val dialogWindow = remember(view) { view.findHostWindow() }
    DisposableEffect(dialogWindow, guestWindow) {
        val window = dialogWindow ?: return@DisposableEffect onDispose {}
        val previous = window.callback ?: return@DisposableEffect onDispose {}
        val callback =
            object : Window.Callback by previous {
                override fun dispatchKeyEvent(event: KeyEvent?): Boolean {
                    if (event != null && forwardKeyToGuest(guestWindow, event)) return true
                    return previous.dispatchKeyEvent(event)
                }

                override fun dispatchKeyShortcutEvent(event: KeyEvent?): Boolean {
                    if (event != null && forwardKeyToGuest(guestWindow, event)) return true
                    return previous.dispatchKeyShortcutEvent(event)
                }
            }
        window.callback = callback
        onDispose {
            if (window.callback === callback) window.callback = previous
        }
    }
}

internal fun forwardKeyToGuest(guestWindow: Int, event: KeyEvent, onFirstKey: () -> Unit = {}): Boolean {
    if (GameInput.onKey(guestWindow, event)) return true
    val decision =
        DesktopKeyTranslator.translate(
            action = event.action,
            keyCode = event.keyCode,
            scanCode = event.scanCode,
            repeatCount = event.repeatCount,
            source = event.source,
            unicodeChar = event.unicodeChar,
            characters = event.characters,
        )
    return when (decision) {
        DesktopKeyDecision.PassThrough -> false
        DesktopKeyDecision.Consume -> true
        is DesktopKeyDecision.ForwardKey -> {
            onFirstKey()
            if (!DesktopSession.channelReady) DesktopSession.ensureChannelAsync()
            DesktopSession.pushTo(guestWindow, DisplayNative.KIND_KEY, decision.scanCode, decision.keyCode, if (decision.down) 1 else 0)
            true
        }
        is DesktopKeyDecision.CommitText -> {
            onFirstKey()
            ImeBridge.commit(guestWindow, decision.text)
            true
        }
    }
}

private fun requestHostFocus(view: View, composeFocus: FocusRequester) {
    view.isFocusable = true
    view.isFocusableInTouchMode = true
    view.requestFocus()
    runCatching { composeFocus.requestFocus() }
}

private fun View.findHostWindow(): Window? {
    var current: Any? = this
    while (current != null) {
        if (current is DialogWindowProvider) return current.window
        current = (current as? View)?.parent
    }
    return context.findActivityWindow()
}

private fun Context.findActivityWindow(): Window? {
    var current: Context? = this
    while (current is ContextWrapper) {
        if (current is Activity) return current.window
        current = current.baseContext
    }
    return (current as? Activity)?.window
}

/**
 * Built-in fallback arrow cursor shown immediately over the VM screen before the guest X11/Wayland
 * server pushes its first cursor sprite over the shared display channel.
 */
internal fun createDefaultCursorBitmap(): Bitmap {
    val size = 28
    val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bitmap)
    val path =
        Path().apply {
            moveTo(2f, 2f)
            lineTo(2f, 22f)
            lineTo(7.5f, 17f)
            lineTo(11.5f, 25f)
            lineTo(14.5f, 23.5f)
            lineTo(10.5f, 15.5f)
            lineTo(17.5f, 15.5f)
            close()
        }
    val stroke =
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.BLACK
            style = Paint.Style.STROKE
            strokeWidth = 2.2f
            strokeJoin = Paint.Join.ROUND
        }
    val fill =
        Paint(Paint.ANTI_ALIAS_FLAG).apply {
            color = Color.WHITE
            style = Paint.Style.FILL
        }
    canvas.drawPath(path, stroke)
    canvas.drawPath(path, fill)
    return bitmap
}

private const val TAG = "SVBoxUi"
