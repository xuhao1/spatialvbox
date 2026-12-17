package com.spatialvbox.display

import android.view.Surface

/**
 * JNI surface of the display core (`libsvbox_display.so`, built from display-core/rust and
 * display-core/cpp). Kotlin holds no display logic: these calls only carry the `Surface`, file
 * descriptors and JSON across the language boundary.
 *
 * Two processes load the library for different halves:
 *  - `:core` runs the engine (X11 client, Wayland compositor, presenter, scanout sink, audio
 *    bridge): [nativeConfigure], [nativeAttach], [nativeDetach], [nativeAttachOutput],
 *    [nativeDetachOutput], [nativeRequest], [nativeStats], [nativeCapture], [nativeChannelFds].
 *  - the UI process only maps the shared channel: [nativeChannelOpen], [nativePush],
 *    [nativeCursorRead], [nativeDesktopSize], [nativeChannelClose], and since Stage 4
 *    [nativeGamepadKey], [nativeGamepadAxes], [nativeGamepadRemoved], [nativePointerLock].
 */
object DisplayNative {
    /** Input event kinds; values match `EventKind` in display-core/rust/src/channel.rs. */
    const val KIND_KEY = 1
    const val KIND_POINTER_ABS = 2
    const val KIND_POINTER_REL = 3
    const val KIND_BUTTON = 4
    const val KIND_SCROLL = 5

    /** The UI holds (`c` = 1) or gave up (`c` = 0) Android pointer capture for a window. */
    const val KIND_POINTER_CAPTURE = 9

    /** Largest pointer image edge; [nativeCursorRead] needs `CURSOR_MAX * CURSOR_MAX` ints. */
    const val CURSOR_MAX = 128

    init {
        System.loadLibrary("svbox_display")
    }

    // ---- `:core` process ----

    /** Applies the wanted configuration (the snapshot's `desktop.display_core` object). */
    @JvmStatic external fun nativeConfigure(configJson: String): String

    /** Hot-plugs the output. Returns `{"ok":true}` or `{"ok":false,"error":...}`. */
    @JvmStatic external fun nativeAttach(surface: Surface, width: Int, height: Int): String

    /** Hot-unplugs the output; returns after the GPU context is destroyed. */
    @JvmStatic external fun nativeDetach()

    /**
     * Hot-plugs the output of one guest window (Wayland mode). Window 0 is the main output, the
     * same as [nativeAttach]; every other top-level window has an output of its own.
     */
    @JvmStatic external fun nativeAttachOutput(window: Int, surface: Surface, width: Int, height: Int): String

    @JvmStatic external fun nativeDetachOutput(window: Int)

    /**
     * Window management, clipboard and input-method operations of the display core, for example
     * `nativeRequest("clipboard_set", "{\"text\":\"...\"}")`. Returns `{"ok":true,"result":...}`
     * or `{"ok":false,"error":...}`.
     */
    @JvmStatic external fun nativeRequest(op: String, argsJson: String): String

    @JvmStatic external fun nativeStats(): String

    @JvmStatic external fun nativeCapture(directory: String): String

    /** `[sharedMemoryFd, eventFd]`, owned by the caller, or null. */
    @JvmStatic external fun nativeChannelFds(): IntArray?

    // ---- UI process ----

    /** Maps the channel; the descriptors stay owned by the caller. Returns 0 on failure. */
    @JvmStatic external fun nativeChannelOpen(sharedMemoryFd: Int, eventFd: Int): Long

    @JvmStatic external fun nativeChannelClose(handle: Long)

    /** Queues one input event without blocking (call from one thread only). */
    @JvmStatic external fun nativePush(handle: Long, kind: Int, a: Int, b: Int, c: Int)

    /** Same as [nativePush] for an event captured in the PICO window of guest window [window]. */
    @JvmStatic external fun nativePushTo(handle: Long, window: Int, kind: Int, a: Int, b: Int, c: Int)

    /** `width shl 32 or height` of the desktop in pixels, 0 while unknown. */
    @JvmStatic external fun nativeDesktopSize(handle: Long): Long

    /**
     * Copies the pointer image if it changed since [lastGeneration]: straight-alpha ARGB into
     * [pixels], `[width, height, xhot, yhot]` into [meta]. Returns the new generation.
     */
    @JvmStatic external fun nativeCursorRead(handle: Long, lastGeneration: Int, pixels: IntArray, meta: IntArray): Int

    // ---- UI process: game controllers and pointer lock (Stage 4) ----

    /**
     * A key event of a game controller ([device] = `InputDevice` id, [vendorProduct] =
     * `vendorId shl 16 or productId`). Returns true when the key is a gamepad control and was
     * forwarded; false means it is an ordinary key.
     */
    @JvmStatic external fun nativeGamepadKey(handle: Long, device: Int, vendorProduct: Int, keyCode: Int, down: Boolean): Boolean

    /**
     * The axes of one joystick `MotionEvent`: eight floats in the order `AXIS_X`, `AXIS_Y`,
     * `AXIS_Z`, `AXIS_RZ`, left trigger, right trigger, `AXIS_HAT_X`, `AXIS_HAT_Y`. The native
     * side forwards only the values that changed.
     */
    @JvmStatic external fun nativeGamepadAxes(handle: Long, device: Int, vendorProduct: Int, axes: FloatArray)

    @JvmStatic external fun nativeGamepadRemoved(handle: Long, device: Int)

    /**
     * The guest's pointer-lock request as `serial shl 32 or (window + 1)`; the low half is 0
     * when no guest program holds a lock. The serial changes whenever the answer does.
     */
    @JvmStatic external fun nativePointerLock(handle: Long): Long
}
