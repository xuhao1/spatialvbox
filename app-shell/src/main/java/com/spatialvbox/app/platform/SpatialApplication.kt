package com.spatialvbox.app.platform

import android.app.Application
import com.pico.spatial.ui.foundation.dsl.launch
import com.spatialvbox.app.BuildConfig
import com.spatialvbox.app.desktop.Stage3Watcher
import com.spatialvbox.app.functions.AppFunctions
import com.spatialvbox.app.mainApp
import com.spatialvbox.app.stage0.Stage0ControlSocket
import com.spatialvbox.app.stage0.Stage0Store

class SpatialApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        // This class is also instantiated in the resident `:core` process, which is headless:
        // it must not create Spatial containers or run the UI-side diagnostics.
        if (getProcessName() != packageName) return
        Stage0Store.init(this)
        // adb-only automation channel for collecting evidence; never present in release builds.
        if (BuildConfig.DEBUG) Stage0ControlSocket.start(this)
        // Stage 3: App Functions, and the watcher that keeps Linux windows and the clipboard in step.
        AppFunctions.install(this)
        Stage3Watcher.start(this)
        launch(::mainApp)
    }
}
