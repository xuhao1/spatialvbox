package com.spatialvbox.runtime;

import android.os.IBinder;
import android.os.ParcelFileDescriptor;
import android.view.Surface;
import com.spatialvbox.runtime.IRuntimeCoreCallback;

/**
 * Binder interface of the resident `:core` process, used by the UI process.
 *
 * State travels as JSON documents produced by the Rust core (`Shared::snapshot` in
 * runtime-core/rust/src/daemon.rs); commands are the core's control operations. Keeping one
 * schema on both sides of the Binder means a new field needs no AIDL change.
 */
interface IRuntimeCore {
    /** Latest state snapshot, or an empty string while the core is still starting. */
    String getSnapshot();

    /**
     * Subscribes to snapshots (delivered at most about once per second). While at least one
     * callback is registered the power state machine treats the desktop as attached; a UI
     * process that dies is unregistered automatically.
     */
    void registerCallback(IRuntimeCoreCallback callback);

    void unregisterCallback(IRuntimeCoreCallback callback);

    /**
     * Runs one control operation, for example `request("net_set", "{\"mode\":\"Nat\"}")`.
     * Returns `{"ok":true,"result":...}` or `{"ok":false,"error":"..."}`.
     */
    String request(String op, String argsJson);

    /**
     * Hot-plugs the desktop output: the display core in `:core` starts presenting into
     * `surface` (buffers `width` x `height`, RGBA_8888, sRGB full range). `owner` is any Binder
     * of the calling process; when that process dies the output is detached automatically.
     * Returns `{"ok":true}` or `{"ok":false,"error":"..."}`.
     */
    String attachDesktopSurface(in Surface surface, int width, int height, IBinder owner);

    /**
     * Hot-unplugs the desktop output and returns once the display core has destroyed its GPU
     * context. Linux, the X server and every desktop program keep running.
     */
    void detachDesktopSurface();

    /**
     * Hot-plugs the output of one guest window (Wayland display server): every top-level window
     * other than the primary one is presented into a `Surface` of its own. `window` is the id
     * from the snapshot's window list; 0 is the main desktop output.
     */
    String attachOutputSurface(int window, in Surface surface, int width, int height, IBinder owner);

    /** Hot-unplugs the output of one guest window. The window itself keeps running. */
    void detachOutputSurface(int window);

    /**
     * The lock-free input and cursor channel: `[shared memory, eventfd]`. The UI process maps the
     * memory and writes input events into it without any Binder call per event.
     */
    ParcelFileDescriptor[] openDisplayChannel();
}
