//! JNI entry points of `libsvbox_display.so` (class `com.spatialvbox.display.DisplayNative`).
//!
//! Deliberately thin: every function converts its arguments and calls the engine or the channel.
//! The `:core` process uses the engine functions; the UI process only maps the shared channel
//! (input producer, cursor reader) and never starts an engine.

use crate::channel::{unpremultiply, EventKind, InputEvent, CURSOR_MAX};
use crate::engine::{sys, Engine, UiChannel, WindowRef};
use jni_sys::{jboolean, jclass, jfloatArray, jint, jintArray, jlong, jobject, jstring, JNIEnv};
use std::ffi::{CStr, CString};
use std::path::Path;

extern "C" {
    fn ANativeWindow_fromSurface(env: *mut JNIEnv, surface: jobject) -> *mut sys::ANativeWindow;
}

unsafe fn rust_string(env: *mut JNIEnv, text: jstring) -> String {
    if text.is_null() {
        return String::new();
    }
    let chars = ((**env).GetStringUTFChars.unwrap())(env, text, std::ptr::null_mut());
    if chars.is_null() {
        return String::new();
    }
    let owned = CStr::from_ptr(chars).to_string_lossy().into_owned();
    ((**env).ReleaseStringUTFChars.unwrap())(env, text, chars);
    owned
}

unsafe fn java_string(env: *mut JNIEnv, text: &str) -> jstring {
    // The strings returned here are ASCII JSON and error messages.
    let text: String = text.chars().map(|c| if c.is_ascii() && c != '\0' { c } else { '?' }).collect();
    let text = CString::new(text).unwrap_or_default();
    ((**env).NewStringUTF.unwrap())(env, text.as_ptr())
}

fn error_json(error: &str) -> String {
    serde_json::json!({"ok": false, "error": error}).to_string()
}

/// A Java string as UTF-8. Unlike `GetStringUTFChars` (modified UTF-8) this is exact for every
/// character, which matters for clipboard and input-method text.
unsafe fn rust_string16(env: *mut JNIEnv, text: jstring) -> String {
    if text.is_null() {
        return String::new();
    }
    let len = ((**env).GetStringLength.unwrap())(env, text) as usize;
    let chars = ((**env).GetStringChars.unwrap())(env, text, std::ptr::null_mut());
    if chars.is_null() {
        return String::new();
    }
    let owned = String::from_utf16_lossy(std::slice::from_raw_parts(chars, len));
    ((**env).ReleaseStringChars.unwrap())(env, text, chars);
    owned
}

/// JSON with every non-ASCII character written as a `\uXXXX` escape, so it survives
/// `NewStringUTF` unchanged and any JSON parser restores the text.
pub fn ascii_json(value: &serde_json::Value) -> String {
    let text = value.to_string();
    if text.is_ascii() {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 16);
    for character in text.chars() {
        if character.is_ascii() {
            out.push(character);
        } else {
            let mut units = [0u16; 2];
            for unit in character.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

// ---- `:core` process -----------------------------------------------------------------------------

/// Applies the wanted display configuration (see `Engine::configure`). Returns `{"ok":true}` or
/// `{"ok":false,"error":...}`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeConfigure(env: *mut JNIEnv, _class: jclass, config: jstring) -> jstring {
    let config = rust_string(env, config);
    let result = serde_json::from_str::<serde_json::Value>(&config)
        .map_err(|e| e.to_string())
        .and_then(|value| Engine::global()?.configure(&value));
    let text = match result {
        Ok(()) => r#"{"ok":true}"#.to_string(),
        Err(error) => error_json(&error),
    };
    java_string(env, &text)
}

/// Hot-plugs the output `Surface` (buffers `width` x `height`).
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeAttach(env: *mut JNIEnv, _class: jclass, surface: jobject, width: jint, height: jint) -> jstring {
    let result = (|| -> Result<(), String> {
        if surface.is_null() {
            return Err("surface is null".into());
        }
        let window = ANativeWindow_fromSurface(env, surface);
        if window.is_null() {
            return Err("ANativeWindow_fromSurface returned null".into());
        }
        // fromSurface returned one reference; WindowRef takes its own and that one is dropped.
        let owned = WindowRef::acquire(window);
        sys::ANativeWindow_release(window);
        Engine::global()?.attach(owned, width.max(0) as u32, height.max(0) as u32)
    })();
    let text = match result {
        Ok(()) => r#"{"ok":true}"#.to_string(),
        Err(error) => error_json(&error),
    };
    java_string(env, &text)
}

/// Hot-unplugs the output. Returns once the GPU context has been destroyed.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeDetach(_env: *mut JNIEnv, _class: jclass) {
    if let Ok(engine) = Engine::global() {
        engine.detach();
    }
}

/// Hot-plugs the output of one guest window (Wayland mode; window 0 is the main output).
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeAttachOutput(env: *mut JNIEnv, _class: jclass, window: jint, surface: jobject, width: jint, height: jint) -> jstring {
    let result = (|| -> Result<(), String> {
        if surface.is_null() {
            return Err("surface is null".into());
        }
        let native = ANativeWindow_fromSurface(env, surface);
        if native.is_null() {
            return Err("ANativeWindow_fromSurface returned null".into());
        }
        let owned = WindowRef::acquire(native);
        sys::ANativeWindow_release(native);
        Engine::global()?.attach_output(window.max(0) as u32, owned, width.max(0) as u32, height.max(0) as u32)
    })();
    let text = match result {
        Ok(()) => r#"{"ok":true}"#.to_string(),
        Err(error) => error_json(&error),
    };
    java_string(env, &text)
}

#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeDetachOutput(_env: *mut JNIEnv, _class: jclass, window: jint) {
    if let Ok(engine) = Engine::global() {
        engine.detach_output(window.max(0) as u32);
    }
}

/// Window management, clipboard and input-method operations (see `Engine::request`). Returns
/// `{"ok":true,"result":...}` or `{"ok":false,"error":...}` as ASCII JSON.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeRequest(env: *mut JNIEnv, _class: jclass, op: jstring, args: jstring) -> jstring {
    let op = rust_string(env, op);
    let args = serde_json::from_str::<serde_json::Value>(&rust_string16(env, args)).unwrap_or(serde_json::Value::Null);
    let answer = match Engine::global().and_then(|engine| engine.request(&op, &args)) {
        Ok(result) => serde_json::json!({"ok": true, "result": result}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    };
    java_string(env, &ascii_json(&answer))
}

#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeStats(env: *mut JNIEnv, _class: jclass) -> jstring {
    let text = match Engine::global() {
        // Window titles may hold any character.
        Ok(engine) => ascii_json(&engine.stats()),
        Err(error) => error_json(&error),
    };
    java_string(env, &text)
}

/// Writes pixel-exact PNG captures into `dir` and returns their description as JSON.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeCapture(env: *mut JNIEnv, _class: jclass, dir: jstring) -> jstring {
    let dir = rust_string(env, dir);
    let text = match Engine::global() {
        Ok(engine) => engine.capture(Path::new(&dir)).to_string(),
        Err(error) => error_json(&error),
    };
    java_string(env, &text)
}

/// `[sharedMemoryFd, eventFd]` of the input / cursor channel, owned by the caller, or null.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeChannelFds(env: *mut JNIEnv, _class: jclass) -> jintArray {
    let Ok((memory, event)) = Engine::global().and_then(Engine::channel_fds) else { return std::ptr::null_mut() };
    let array = ((**env).NewIntArray.unwrap())(env, 2);
    if !array.is_null() {
        let values: [jint; 2] = [memory, event];
        ((**env).SetIntArrayRegion.unwrap())(env, array, 0, 2, values.as_ptr());
    }
    array
}

// ---- UI process -------------------------------------------------------------------------------------

/// Maps the channel. Returns a handle (0 on failure). The descriptors stay owned by the caller.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeChannelOpen(_env: *mut JNIEnv, _class: jclass, memory_fd: jint, event_fd: jint) -> jlong {
    match UiChannel::open(memory_fd, event_fd) {
        Ok(channel) => Box::into_raw(Box::new(channel)) as jlong,
        Err(error) => {
            crate::engine::log(&format!("channel open failed: {error}"));
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeChannelClose(_env: *mut JNIEnv, _class: jclass, handle: jlong) {
    if handle != 0 {
        drop(Box::from_raw(handle as *mut UiChannel));
    }
}

/// Queues one input event (`kind` is an `EventKind` value). Called on the UI thread: no lock,
/// no allocation, no Binder call.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativePush(_env: *mut JNIEnv, _class: jclass, handle: jlong, kind: jint, a: jint, b: jint, c: jint) {
    if handle == 0 {
        return;
    }
    let Some(kind) = EventKind::from_u16(kind as u16) else { return };
    (*(handle as *const UiChannel)).push(InputEvent::new(kind, a, b, c));
}

/// Same as `nativePush`, for an event captured in the PICO window of guest window `window`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativePushTo(_env: *mut JNIEnv, _class: jclass, handle: jlong, window: jint, kind: jint, a: jint, b: jint, c: jint) {
    if handle == 0 {
        return;
    }
    let Some(kind) = EventKind::from_u16(kind as u16) else { return };
    (*(handle as *const UiChannel)).push(InputEvent::for_window(window.clamp(0, u16::MAX as jint) as u16, kind, a, b, c));
}

/// Desktop size in pixels as `width << 32 | height` (0 while unknown).
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeDesktopSize(_env: *mut JNIEnv, _class: jclass, handle: jlong) -> jlong {
    if handle == 0 {
        return 0;
    }
    let (width, height) = (*(handle as *const UiChannel)).view().desktop_size();
    (width as jlong) << 32 | height as jlong
}

/// Reads the pointer image if it changed since `last_generation`.
///
/// `pixels` must hold `CURSOR_MAX * CURSOR_MAX` ints and receives straight-alpha ARGB rows packed
/// at the image's own width; `meta` receives `[width, height, xhot, yhot]`. Returns the new
/// generation, or `last_generation` when nothing changed.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeCursorRead(
    env: *mut JNIEnv,
    _class: jclass,
    handle: jlong,
    last_generation: jint,
    pixels: jintArray,
    meta: jintArray,
) -> jint {
    if handle == 0 || pixels.is_null() || meta.is_null() {
        return last_generation;
    }
    let channel = (*(handle as *const UiChannel)).view();
    if channel.cursor_generation() as jint == last_generation {
        return last_generation;
    }
    let Some((generation, image)) = channel.read_cursor() else { return last_generation };
    let capacity = ((**env).GetArrayLength.unwrap())(env, pixels) as usize;
    if capacity < (CURSOR_MAX * CURSOR_MAX) as usize || ((**env).GetArrayLength.unwrap())(env, meta) < 4 {
        return last_generation;
    }
    let argb: Vec<jint> = image.argb.iter().map(|pixel| unpremultiply(*pixel) as jint).collect();
    ((**env).SetIntArrayRegion.unwrap())(env, pixels, 0, argb.len() as jint, argb.as_ptr());
    let values: [jint; 4] = [image.width as jint, image.height as jint, image.xhot as jint, image.yhot as jint];
    ((**env).SetIntArrayRegion.unwrap())(env, meta, 0, 4, values.as_ptr());
    generation as jint
}

// ---- UI process: game controllers and pointer lock ---------------------------------------------------

/// A key event of an Android game controller (`device` = `InputDevice` id, `vendor_product` =
/// `vendorId << 16 | productId`). Returns true when the key was a gamepad control and was
/// forwarded; false means "treat it as a keyboard key".
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeGamepadKey(_env: *mut JNIEnv, _class: jclass, handle: jlong, device: jint, vendor_product: jint, key_code: jint, down: jboolean) -> jboolean {
    if handle == 0 {
        return 0;
    }
    (*(handle as *const UiChannel)).gamepad_key(device, vendor_product as u32, key_code.max(0) as u32, down != 0) as jboolean
}

/// The axes of one joystick `MotionEvent`: eight floats in the order `AXIS_X`, `AXIS_Y`,
/// `AXIS_Z`, `AXIS_RZ`, left trigger, right trigger, `AXIS_HAT_X`, `AXIS_HAT_Y`. Only values that
/// changed are forwarded.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeGamepadAxes(env: *mut JNIEnv, _class: jclass, handle: jlong, device: jint, vendor_product: jint, axes: jfloatArray) {
    if handle == 0 || axes.is_null() || ((**env).GetArrayLength.unwrap())(env, axes) < 8 {
        return;
    }
    let mut values = [0f32; 8];
    ((**env).GetFloatArrayRegion.unwrap())(env, axes, 0, 8, values.as_mut_ptr());
    (*(handle as *const UiChannel)).gamepad_axes(device, vendor_product as u32, &values);
}

/// The controller with this `InputDevice` id was disconnected.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativeGamepadRemoved(_env: *mut JNIEnv, _class: jclass, handle: jlong, device: jint) {
    if handle != 0 {
        (*(handle as *const UiChannel)).gamepad_removed(device);
    }
}

/// The guest's pointer-lock request as `serial << 32 | (window + 1)`; the low half is 0 when no
/// client holds a lock. The serial changes whenever the answer does.
#[no_mangle]
pub unsafe extern "system" fn Java_com_spatialvbox_display_DisplayNative_nativePointerLock(_env: *mut JNIEnv, _class: jclass, handle: jlong) -> jlong {
    if handle == 0 {
        return 0;
    }
    let (serial, window) = (*(handle as *const UiChannel)).view().pointer_lock();
    (serial as jlong) << 32 | window.map(|window| window as jlong + 1).unwrap_or(0)
}
