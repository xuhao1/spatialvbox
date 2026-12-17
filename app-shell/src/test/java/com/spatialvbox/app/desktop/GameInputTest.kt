package com.spatialvbox.app.desktop

import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import com.spatialvbox.app.desktop.GameInput.CaptureStep
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class GameInputTest {
    @Test
    fun controllersAreRecognisedByTheirSourceBits() {
        assertTrue(GameInput.isController(InputDevice.SOURCE_GAMEPAD))
        assertTrue(GameInput.isController(InputDevice.SOURCE_JOYSTICK))
        // A pad's D-pad reports both: it is still a controller.
        assertTrue(GameInput.isController(InputDevice.SOURCE_GAMEPAD or InputDevice.SOURCE_KEYBOARD))
        assertFalse(GameInput.isController(InputDevice.SOURCE_KEYBOARD))
        assertFalse(GameInput.isController(InputDevice.SOURCE_MOUSE))
        // SOURCE_JOYSTICK and SOURCE_MOUSE share the low class bits with other sources: a
        // touchscreen must not be mistaken for a joystick.
        assertFalse(GameInput.isController(InputDevice.SOURCE_TOUCHSCREEN))
    }

    @Test
    fun vendorAndProductArePackedIntoOneInt() {
        assertEquals(0x045e02fd, GameInput.vendorProduct(0x045e, 0x02fd))
        assertEquals(0x054c0ce6, GameInput.vendorProduct(0x054c, 0x0ce6))
        assertEquals(0, GameInput.vendorProduct(0, 0))
    }

    @Test
    fun triggersTakeWhicheverAxisThePadUses() {
        // An Xbox pad over Bluetooth reports BRAKE / GAS, a DualSense LTRIGGER / RTRIGGER.
        val xbox = GameInput.axes(0.5f, -0.5f, 0.25f, -1f, 0f, 0.75f, 0f, 1f, -1f, 0f)
        assertArrayEquals(floatArrayOf(0.5f, -0.5f, 0.25f, -1f, 0.75f, 1f, -1f, 0f), xbox, 0f)
        val dualSense = GameInput.axes(0f, 0f, 0f, 0f, 0.5f, 0f, 0.25f, 0f, 0f, 1f)
        assertArrayEquals(floatArrayOf(0f, 0f, 0f, 0f, 0.5f, 0.25f, 0f, 1f), dualSense, 0f)
        // The caller's buffer is reused: no allocation per event.
        val buffer = FloatArray(8)
        assertTrue(GameInput.axes(1f, 0f, 0f, 0f, 0f, 0f, 0f, 0f, 0f, 0f, buffer) === buffer)
    }

    @Test
    fun ctrlAltGivesTheCapturedPointerBack() {
        // Ctrl held, Alt goes down; or the other way round.
        assertTrue(GameInput.isReleaseChord(KeyEvent.KEYCODE_ALT_LEFT, ctrlHeld = true, altHeld = true))
        assertTrue(GameInput.isReleaseChord(KeyEvent.KEYCODE_CTRL_RIGHT, ctrlHeld = true, altHeld = true))
        // Either key alone is an ordinary key (crouch, walk).
        assertFalse(GameInput.isReleaseChord(KeyEvent.KEYCODE_CTRL_LEFT, ctrlHeld = true, altHeld = false))
        assertFalse(GameInput.isReleaseChord(KeyEvent.KEYCODE_ALT_LEFT, ctrlHeld = false, altHeld = true))
        // Ctrl+Alt held and a third key pressed is a shortcut of the guest, not a release.
        assertFalse(GameInput.isReleaseChord(KeyEvent.KEYCODE_DEL, ctrlHeld = true, altHeld = true))
    }

    @Test
    fun fractionalMouseMotionIsNotLost() {
        val remainder = GameInput.Remainder()
        // Ten moves of 0.3 px are three whole pixels, not zero.
        val moved = (1..10).sumOf { remainder.take(0.3f, -0.3f).first }
        assertEquals(3, moved)
        assertEquals(5 to -2, GameInput.Remainder().take(5.9f, -2.4f))
        val both = GameInput.Remainder()
        assertEquals(0 to 0, both.take(0.6f, 0.6f))
        assertEquals(1 to 1, both.take(0.6f, 0.6f))
    }

    @Test
    fun captureFollowsTheGuestLockAndTheUser() {
        // A game locks the pointer: take the capture.
        assertEquals(CaptureStep.Take, GameInput.captureStep(guestLocksThisWindow = true, userWants = false, userReleased = false, captured = false))
        assertEquals(CaptureStep.Keep, GameInput.captureStep(guestLocksThisWindow = true, userWants = false, userReleased = false, captured = true))
        // The game opens its menu and unlocks: give the pointer back.
        assertEquals(CaptureStep.Release, GameInput.captureStep(guestLocksThisWindow = false, userWants = false, userReleased = false, captured = true))
        // The user pressed Ctrl+Alt: release even though the game still wants the lock, and do
        // not take it again until the user clicks into the window.
        assertEquals(CaptureStep.Release, GameInput.captureStep(guestLocksThisWindow = true, userWants = false, userReleased = true, captured = true))
        assertEquals(CaptureStep.Keep, GameInput.captureStep(guestLocksThisWindow = true, userWants = false, userReleased = true, captured = false))
        // The capture button (X11 games have no lock protocol to ask with).
        assertEquals(CaptureStep.Take, GameInput.captureStep(guestLocksThisWindow = false, userWants = true, userReleased = false, captured = false))
        assertEquals(CaptureStep.Keep, GameInput.captureStep(guestLocksThisWindow = false, userWants = true, userReleased = false, captured = true))
        // Nothing wanted, nothing held.
        assertEquals(CaptureStep.Keep, GameInput.captureStep(guestLocksThisWindow = false, userWants = false, userReleased = false, captured = false))
    }

    @Test
    fun capturedTouchpadTracksRelativeDeltasWithoutJumpingOnTouchDown() {
        assertTrue(GameInput.TouchpadDeltaTracker.isRawCapturedTouchpad(InputDevice.SOURCE_TOUCHPAD))
        assertFalse(GameInput.TouchpadDeltaTracker.isRawCapturedTouchpad(InputDevice.SOURCE_MOUSE_RELATIVE))
        assertFalse(GameInput.TouchpadDeltaTracker.isRawCapturedTouchpad(InputDevice.SOURCE_MOUSE_RELATIVE or InputDevice.SOURCE_TOUCHPAD))

        val tracker = GameInput.TouchpadDeltaTracker(moveScale = 1.0f, scrollUnitsPerDetent = 30f)
        // Touching down at absolute pad coordinate (1200, 800) must produce zero delta.
        assertEquals(GameInput.TouchpadDelta(), tracker.onSingle(MotionEvent.ACTION_DOWN, 0, 1200f, 800f))
        // Moving to (1215, 790) emits (+15, -10), never raw (+1215, +790).
        assertEquals(GameInput.TouchpadDelta(moveX = 15f, moveY = -10f), tracker.onSingle(MotionEvent.ACTION_MOVE, 0, 1215f, 790f))
        // Lifting and touching down elsewhere re-anchors with zero jump.
        assertEquals(GameInput.TouchpadDelta(), tracker.onSingle(MotionEvent.ACTION_UP, 0, 1215f, 790f))
        assertEquals(GameInput.TouchpadDelta(), tracker.onSingle(MotionEvent.ACTION_DOWN, 1, 300f, 400f))
        assertEquals(GameInput.TouchpadDelta(moveX = -20f, moveY = 5f), tracker.onSingle(MotionEvent.ACTION_MOVE, 1, 280f, 405f))

        // Two-finger move produces scroll detents and returning to one finger re-anchors cleanly.
        assertEquals(GameInput.TouchpadDelta(), tracker.onTwoFinger(MotionEvent.ACTION_POINTER_DOWN, 500f, 500f))
        val scroll = tracker.onTwoFinger(MotionEvent.ACTION_MOVE, 500f, 470f)
        assertEquals(0f, scroll.moveX, 0f)
        assertEquals(120, scroll.scrollV120)
        assertEquals(GameInput.TouchpadDelta(), tracker.onTwoFinger(MotionEvent.ACTION_POINTER_UP, 500f, 470f))
        // First single-finger move after lifting second finger re-anchors without jumping.
        assertEquals(GameInput.TouchpadDelta(), tracker.onSingle(MotionEvent.ACTION_MOVE, 1, 650f, 650f))
        assertEquals(GameInput.TouchpadDelta(moveX = 10f, moveY = 0f), tracker.onSingle(MotionEvent.ACTION_MOVE, 1, 660f, 650f))
    }
}
