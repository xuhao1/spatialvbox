package com.spatialvbox.runtime;

/** Snapshot stream from `:core` to a UI process. One-way: a slow UI never blocks the core. */
oneway interface IRuntimeCoreCallback {
    void onSnapshot(String json);
}
