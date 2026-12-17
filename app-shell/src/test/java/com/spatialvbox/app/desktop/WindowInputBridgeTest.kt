package com.spatialvbox.app.desktop

import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class WindowInputBridgeTest {
    private class FakeSink : DesktopPointerSink {
        val log = ArrayList<String>()

        override fun moveAbsolute(desktopX: Int, desktopY: Int, localX: Float, localY: Float, areaWidth: Int, areaHeight: Int) {
            log += "move:$desktopX,$desktopY"
        }

        override fun button(buttonBit: Int, down: Boolean) {
            log += "btn:$buttonBit:${if (down) 1 else 0}"
        }

        override fun scroll(horizontal120: Int, vertical120: Int) {
            log += "scroll:$horizontal120,$vertical120"
        }

        override fun hidePointer() {
            log += "hide"
        }

        override fun onPress() {
            log += "press"
        }
    }

    private val bounds = InputRect(left = 100f, top = 50f, width = 960f, height = 540f)

    @Test
    fun hoverMovesCursorAndExitHidesWhenNoButtonHeld() {
        val sink = FakeSink()
        val state = DesktopPointerState(sink)

        assertTrue(state.onMotion(MotionEvent.ACTION_HOVER_ENTER, 580f, 320f, bounds, 1920, 1080, 0, 0))
        assertTrue(state.onMotion(MotionEvent.ACTION_HOVER_MOVE, 100f, 50f, bounds, 1920, 1080, 0, 0))
        assertTrue(state.onMotion(MotionEvent.ACTION_HOVER_EXIT, 100f, 50f, bounds, 1920, 1080, 0, 0))

        assertEquals(listOf("move:960,540", "move:0,0", "hide"), sink.log)
    }

    @Test
    fun mouseLeftClickDownAndButtonPressDoNotDuplicateButtonEvents() {
        val sink = FakeSink()
        val state = DesktopPointerState(sink)

        state.onMotion(MotionEvent.ACTION_DOWN, 580f, 320f, bounds, 1920, 1080, MotionEvent.BUTTON_PRIMARY, 0)
        state.onMotion(MotionEvent.ACTION_BUTTON_PRESS, 580f, 320f, bounds, 1920, 1080, MotionEvent.BUTTON_PRIMARY, MotionEvent.BUTTON_PRIMARY)
        state.onMotion(MotionEvent.ACTION_MOVE, 600f, 320f, bounds, 1920, 1080, MotionEvent.BUTTON_PRIMARY, 0)
        state.onMotion(MotionEvent.ACTION_BUTTON_RELEASE, 600f, 320f, bounds, 1920, 1080, 0, MotionEvent.BUTTON_PRIMARY)
        state.onMotion(MotionEvent.ACTION_UP, 600f, 320f, bounds, 1920, 1080, 0, 0)

        assertEquals(listOf("btn:1:1", "btn:1:0"), sink.log.filter { it.startsWith("btn:") })
        assertEquals(0, state.pressedButtons)
    }

    @Test
    fun picoOsRightAndMiddleClickWithoutActionDownStillWork() {
        val sink = FakeSink()
        val state = DesktopPointerState(sink)

        // Right-click arriving ONLY as ACTION_BUTTON_PRESS / RELEASE (even if buttonState lags at 0).
        state.onMotion(MotionEvent.ACTION_BUTTON_PRESS, 580f, 320f, bounds, 1920, 1080, 0, MotionEvent.BUTTON_SECONDARY)
        assertEquals(MotionEvent.BUTTON_SECONDARY, state.pressedButtons)
        state.onMotion(MotionEvent.ACTION_BUTTON_RELEASE, 580f, 320f, bounds, 1920, 1080, 0, MotionEvent.BUTTON_SECONDARY)
        assertEquals(0, state.pressedButtons)

        // Middle-click and side buttons.
        state.onMotion(MotionEvent.ACTION_BUTTON_PRESS, 580f, 320f, bounds, 1920, 1080, MotionEvent.BUTTON_TERTIARY, MotionEvent.BUTTON_TERTIARY)
        state.onMotion(MotionEvent.ACTION_BUTTON_PRESS, 580f, 320f, bounds, 1920, 1080, MotionEvent.BUTTON_TERTIARY or MotionEvent.BUTTON_BACK, MotionEvent.BUTTON_BACK)
        state.onMotion(MotionEvent.ACTION_BUTTON_RELEASE, 580f, 320f, bounds, 1920, 1080, MotionEvent.BUTTON_TERTIARY, MotionEvent.BUTTON_BACK)
        state.onMotion(MotionEvent.ACTION_BUTTON_RELEASE, 580f, 320f, bounds, 1920, 1080, 0, MotionEvent.BUTTON_TERTIARY)

        assertEquals(
            listOf("btn:2:1", "btn:2:0", "btn:4:1", "btn:8:1", "btn:8:0", "btn:4:0"),
            sink.log.filter { it.startsWith("btn:") },
        )
    }

    @Test
    fun rayOrTouchContactWithoutButtonStateSynthesizesPrimaryButton() {
        val sink = FakeSink()
        val state = DesktopPointerState(sink)

        state.onMotion(MotionEvent.ACTION_DOWN, 200f, 150f, bounds, 1920, 1080, 0, 0)
        state.onMotion(MotionEvent.ACTION_MOVE, 300f, 200f, bounds, 1920, 1080, 0, 0)
        // Dragging outside the viewport still releases cleanly on UP.
        state.onMotion(MotionEvent.ACTION_UP, 10f, 10f, bounds, 1920, 1080, 0, 0)

        assertEquals(listOf("btn:1:1", "btn:1:0"), sink.log.filter { it.startsWith("btn:") })
        assertEquals(0, state.pressedButtons)
    }

    @Test
    fun scrollForwardsHighResolutionDetentsAndIgnoresOutOfBoundsIdleEvents() {
        val sink = FakeSink()
        val state = DesktopPointerState(sink)

        assertFalse(state.onMotion(MotionEvent.ACTION_HOVER_MOVE, 10f, 10f, bounds, 1920, 1080, 0, 0))
        assertTrue(sink.log.isEmpty())

        assertTrue(state.onMotion(MotionEvent.ACTION_SCROLL, 580f, 320f, bounds, 1920, 1080, 0, 0, hScroll = 0.5f, vScroll = -2f))
        assertEquals(listOf("move:960,540", "scroll:60,-240"), sink.log)
    }

    @Test
    fun releaseAllReleasesAnyStuckButtonsOnFocusLoss() {
        val sink = FakeSink()
        val state = DesktopPointerState(sink)

        state.onMotion(MotionEvent.ACTION_BUTTON_PRESS, 580f, 320f, bounds, 1920, 1080, MotionEvent.BUTTON_PRIMARY or MotionEvent.BUTTON_SECONDARY, MotionEvent.BUTTON_PRIMARY)
        state.releaseAll(hide = true)

        assertEquals(listOf("btn:1:1", "btn:2:1", "btn:1:0", "btn:2:0"), sink.log.filter { it.startsWith("btn:") })
        assertEquals("hide", sink.log.last())
        assertFalse(state.hasPressedButtons())
    }

    @Test
    fun hardwareKeysForwardWithoutRepeatAndPassSystemKeysThrough() {
        assertEquals(
            DesktopKeyDecision.ForwardKey(scanCode = 30, keyCode = KeyEvent.KEYCODE_A, down = true),
            DesktopKeyTranslator.translate(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_A, scanCode = 30, repeatCount = 0, source = InputDevice.SOURCE_KEYBOARD),
        )
        assertEquals(
            DesktopKeyDecision.Consume,
            DesktopKeyTranslator.translate(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_A, scanCode = 30, repeatCount = 2, source = InputDevice.SOURCE_KEYBOARD),
        )
        assertEquals(
            DesktopKeyDecision.ForwardKey(scanCode = 30, keyCode = KeyEvent.KEYCODE_A, down = false),
            DesktopKeyTranslator.translate(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_A, scanCode = 30, repeatCount = 0, source = InputDevice.SOURCE_KEYBOARD),
        )
        // Out-of-X11-range scan codes clear scanCode so keymap.rs falls back to Android keyCode.
        assertEquals(
            DesktopKeyDecision.ForwardKey(scanCode = 0, keyCode = KeyEvent.KEYCODE_ENTER, down = true),
            DesktopKeyTranslator.translate(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_ENTER, scanCode = 300, repeatCount = 0, source = InputDevice.SOURCE_KEYBOARD),
        )
        for (systemKey in listOf(KeyEvent.KEYCODE_VOLUME_UP, KeyEvent.KEYCODE_VOLUME_DOWN, KeyEvent.KEYCODE_POWER, KeyEvent.KEYCODE_HOME, KeyEvent.KEYCODE_APP_SWITCH)) {
            assertEquals(
                DesktopKeyDecision.PassThrough,
                DesktopKeyTranslator.translate(KeyEvent.ACTION_DOWN, systemKey, scanCode = 0, repeatCount = 0, source = InputDevice.SOURCE_KEYBOARD),
            )
        }
    }

    @Test
    fun keyboardBackBecomesLinuxEscapeWhileNonKeyboardBackPassesThrough() {
        assertEquals(
            DesktopKeyDecision.ForwardKey(scanCode = 1, keyCode = KeyEvent.KEYCODE_ESCAPE, down = true),
            DesktopKeyTranslator.translate(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_BACK, scanCode = 158, repeatCount = 0, source = InputDevice.SOURCE_KEYBOARD),
        )
        assertEquals(
            DesktopKeyDecision.ForwardKey(scanCode = 1, keyCode = KeyEvent.KEYCODE_ESCAPE, down = false),
            DesktopKeyTranslator.translate(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_BACK, scanCode = 158, repeatCount = 0, source = InputDevice.SOURCE_KEYBOARD),
        )
        assertEquals(
            DesktopKeyDecision.PassThrough,
            DesktopKeyTranslator.translate(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_BACK, scanCode = 0, repeatCount = 0, source = InputDevice.SOURCE_UNKNOWN),
        )
    }

    @Test
    fun unmappedPrintableUnicodeAndActionMultipleCommitText() {
        assertEquals(
            DesktopKeyDecision.CommitText("€"),
            DesktopKeyTranslator.translate(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_UNKNOWN, scanCode = 0, repeatCount = 0, source = InputDevice.SOURCE_KEYBOARD, unicodeChar = '€'.code),
        )
        assertEquals(
            DesktopKeyDecision.CommitText("你好"),
            DesktopKeyTranslator.translate(KeyEvent.ACTION_MULTIPLE, KeyEvent.KEYCODE_UNKNOWN, scanCode = 0, repeatCount = 0, source = InputDevice.SOURCE_KEYBOARD, characters = "你好"),
        )
    }

    @Test
    fun trackpadTwoFingerSwipeScrollsWithoutSynthesizingPrimaryClick() {
        val sink = FakeSink()
        val state = DesktopPointerState(sink)

        assertTrue(
            state.onMotion(
                actionMasked = MotionEvent.ACTION_DOWN,
                windowX = 580f,
                windowY = 320f,
                bounds = bounds,
                desktopWidth = 1920,
                desktopHeight = 1080,
                buttonState = 0,
                actionButton = 0,
                classification = MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE,
            )
        )
        assertTrue(
            state.onMotion(
                actionMasked = MotionEvent.ACTION_MOVE,
                windowX = 580f,
                windowY = 288f,
                bounds = bounds,
                desktopWidth = 1920,
                desktopHeight = 1080,
                buttonState = 0,
                actionButton = 0,
                classification = MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE,
                gestureScrollX = 0f,
                gestureScrollY = 32f,
            )
        )
        assertTrue(
            state.onMotion(
                actionMasked = MotionEvent.ACTION_UP,
                windowX = 580f,
                windowY = 288f,
                bounds = bounds,
                desktopWidth = 1920,
                desktopHeight = 1080,
                buttonState = 0,
                actionButton = 0,
                classification = MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE,
            )
        )

        assertTrue("two-finger swipe must not press mouse buttons", sink.log.none { it.startsWith("btn:") })
        assertEquals(listOf("scroll:0,-120"), sink.log.filter { it.startsWith("scroll:") })
        assertEquals(0, state.pressedButtons)
    }

    @Test
    fun desktopRelativeMotionMovesFromCenterAndRespectsSourceClassification() {
        assertTrue(DesktopPointerState.isMouseOrTrackpadSource(InputDevice.SOURCE_MOUSE))
        assertTrue(DesktopPointerState.isMouseOrTrackpadSource(InputDevice.SOURCE_TOUCHPAD))
        assertTrue(DesktopPointerState.isMouseOrTrackpadSource(InputDevice.SOURCE_MOUSE_RELATIVE))
        assertTrue(DesktopPointerState.isMouseOrTrackpadSource(InputDevice.SOURCE_TRACKBALL))
        assertFalse(DesktopPointerState.isMouseOrTrackpadSource(InputDevice.SOURCE_TOUCHSCREEN))
        assertTrue(DesktopPointerState.isRawTouchpadSource(InputDevice.SOURCE_TOUCHPAD))
        assertFalse(DesktopPointerState.isRawTouchpadSource(InputDevice.SOURCE_MOUSE or InputDevice.SOURCE_TOUCHPAD))

        val sink = FakeSink()
        val state = DesktopPointerState(sink)
        assertTrue(state.onRelativeMotion(100f, -50f, bounds, 1920, 1080))
        assertEquals(listOf("move:1060,490"), sink.log)
        assertEquals(0, state.pressedButtons)
    }

    @Test
    fun stagePointerMapsMouseTrackpadButtonsAndSyncsWithEyeGaze() {
        val log = ArrayList<String>()
        val state =
            StagePointerState(
                object : StagePointerSink {
                    override fun moveAbsolute(desktopX: Int, desktopY: Int) {
                        log += "move:$desktopX,$desktopY"
                    }

                    override fun button(buttonBit: Int, down: Boolean) {
                        log += "btn:$buttonBit:${if (down) 1 else 0}"
                    }

                    override fun scroll(horizontal120: Int, vertical120: Int) {
                        log += "scroll:$horizontal120,$vertical120"
                    }
                }
            )

        // Absolute mouse across the Stage decor window maps cleanly to desktop pixels.
        assertTrue(
            state.onMotion(
                actionMasked = MotionEvent.ACTION_HOVER_MOVE,
                source = InputDevice.SOURCE_MOUSE,
                windowX = 960f,
                windowY = 540f,
                windowWidth = 1920f,
                windowHeight = 1080f,
                desktopWidth = 1280,
                desktopHeight = 720,
                buttonState = 0,
                actionButton = 0,
            )
        )
        assertEquals(640, state.currentX)
        assertEquals(360, state.currentY)

        // Right-click button press & release.
        state.onMotion(
            actionMasked = MotionEvent.ACTION_BUTTON_PRESS,
            source = InputDevice.SOURCE_MOUSE,
            windowX = 960f,
            windowY = 540f,
            windowWidth = 1920f,
            windowHeight = 1080f,
            desktopWidth = 1280,
            desktopHeight = 720,
            buttonState = MotionEvent.BUTTON_SECONDARY,
            actionButton = MotionEvent.BUTTON_SECONDARY,
        )
        state.onMotion(
            actionMasked = MotionEvent.ACTION_BUTTON_RELEASE,
            source = InputDevice.SOURCE_MOUSE,
            windowX = 960f,
            windowY = 540f,
            windowWidth = 1920f,
            windowHeight = 1080f,
            desktopWidth = 1280,
            desktopHeight = 720,
            buttonState = 0,
            actionButton = MotionEvent.BUTTON_SECONDARY,
        )
        assertEquals(listOf("btn:2:1", "btn:2:0"), log.filter { it.startsWith("btn:") })

        // Eye-gaze hit syncs coordinates; relative trackpad delta continues from there.
        state.syncExternal(200, 100)
        state.onRelativeMotion(50f, -25f, desktopWidth = 1280, desktopHeight = 720)
        assertEquals(250, state.currentX)
        assertEquals(75, state.currentY)

        // Two-finger trackpad swipe in Stage scrolls without clicking.
        state.onMotion(
            actionMasked = MotionEvent.ACTION_DOWN,
            source = InputDevice.SOURCE_MOUSE,
            windowX = 500f,
            windowY = 500f,
            windowWidth = 1920f,
            windowHeight = 1080f,
            desktopWidth = 1280,
            desktopHeight = 720,
            buttonState = 0,
            actionButton = 0,
            classification = MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE,
        )
        state.onMotion(
            actionMasked = MotionEvent.ACTION_MOVE,
            source = InputDevice.SOURCE_MOUSE,
            windowX = 500f,
            windowY = 468f,
            windowWidth = 1920f,
            windowHeight = 1080f,
            desktopWidth = 1280,
            desktopHeight = 720,
            buttonState = 0,
            actionButton = 0,
            classification = MotionEvent.CLASSIFICATION_TWO_FINGER_SWIPE,
            gestureScrollY = -32f,
        )
        assertEquals(listOf("scroll:0,120"), log.filter { it.startsWith("scroll:") })
        assertEquals(0, state.pressedButtons)
    }
}
