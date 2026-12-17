package com.spatialvbox.app.ui.actions

import android.content.Context
import android.content.Intent
import android.util.Log
import com.spatialvbox.app.platform.LaunchActivity
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav

/**
 * Brings the manager window to the front on a given page. The manager may have been closed
 * with "Run in Background", so it is started again; the app is in front at that moment (the
 * request comes from one of its own windows), which is when PICO OS allows opening a window.
 */
object ManagerLauncher {
    fun open(context: Context, route: Route): Boolean {
        UiNav.go(route)
        val app = context.applicationContext
        return runCatching {
            app.startActivity(Intent(app, LaunchActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_REORDER_TO_FRONT))
        }.onFailure { Log.w("SVBoxUi", "cannot open the manager", it) }.isSuccess
    }
}
