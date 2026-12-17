package com.spatialvbox.app.platform

import android.os.Bundle
import com.pico.spatial.ui.platform.stub.SpatialLaunchActivity
import com.spatialvbox.app.control.CoreClient
import java.lang.ref.WeakReference

class LaunchActivity : SpatialLaunchActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        current = WeakReference(this)
        // Starting the foreground service is only allowed from a foreground component. Once
        // started it outlives this activity: closing the window leaves Linux and SSH running.
        CoreClient.connect(this)
    }

    override fun onResume() {
        super.onResume()
        // Idempotent. Covers a launch that happened while the headset was asleep, when Android
        // refuses to start a foreground service because the activity is not yet in front.
        CoreClient.connect(this)
    }

    companion object {
        @Volatile private var current: WeakReference<LaunchActivity>? = null

        /** Closes the control window the way the user would, leaving the `:core` service running. */
        fun closeWindow(): Boolean {
            val activity = current?.get() ?: return false
            activity.runOnUiThread { activity.finishAndRemoveTask() }
            return true
        }
    }
}
