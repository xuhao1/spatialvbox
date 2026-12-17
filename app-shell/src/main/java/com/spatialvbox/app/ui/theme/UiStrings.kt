package com.spatialvbox.app.ui.theme

import android.content.Context
import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import com.spatialvbox.app.R
import com.spatialvbox.app.ui.model.ControlDockEdge
import com.spatialvbox.app.ui.model.UiText

/**
 * Resolves model text against the string resources of the current locale. All visible copy is
 * in `res/values/strings.xml` (English) and `res/values-zh/strings.xml` (Simplified Chinese);
 * the app follows the system language.
 */
fun UiText.resolve(context: Context): String =
    when (this) {
        is UiText.Plain -> text
        is UiText.Res -> if (args.isEmpty()) context.getString(id) else context.getString(id, *args.map { if (it is UiText) it.resolve(context) else it }.toTypedArray())
    }

@Composable
@ReadOnlyComposable
fun UiText.text(): String {
    // Reading the configuration makes the text follow a locale change.
    LocalConfiguration.current
    return resolve(LocalContext.current)
}

@Composable @ReadOnlyComposable fun str(@StringRes id: Int): String = stringResource(id)

@Composable @ReadOnlyComposable fun str(@StringRes id: Int, vararg args: Any): String = stringResource(id, *args)

@StringRes
fun dockEdgeLabel(edge: ControlDockEdge): Int =
    when (edge) {
        ControlDockEdge.Right -> R.string.dock_right
        ControlDockEdge.Left -> R.string.dock_left
        ControlDockEdge.Top -> R.string.dock_top
        ControlDockEdge.Bottom -> R.string.dock_bottom
    }

@StringRes fun onOff(on: Boolean): Int = if (on) R.string.state_on else R.string.state_off
