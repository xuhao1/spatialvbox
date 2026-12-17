package com.spatialvbox.app.stage0

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Broadcast transport for [Stage0Commands]:
 *
 *   adb shell am broadcast -n com.spatialvbox.app/.stage0.Stage0CommandReceiver \
 *       -a com.spatialvbox.app.STAGE0 --es cmd <command> [--es key value ...]
 *
 * Prefer [Stage0ControlSocket]; see [Stage0Commands] for why.
 */
class Stage0CommandReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val extras = intent.extras
        val args =
            extras?.keySet().orEmpty().filter { it != "cmd" }.associateWith { key ->
                @Suppress("DEPRECATION") extras?.get(key)?.toString().orEmpty()
            }
        Stage0Commands.execute(context, intent.getStringExtra("cmd").orEmpty(), args)
    }
}
