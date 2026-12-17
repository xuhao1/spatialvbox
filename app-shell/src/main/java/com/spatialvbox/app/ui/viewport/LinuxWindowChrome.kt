package com.spatialvbox.app.ui.viewport

import androidx.compose.foundation.layout.widthIn
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.R
import com.spatialvbox.app.control.LinuxWindow
import com.spatialvbox.app.desktop.LinuxWindows
import com.spatialvbox.app.desktop.OutputLinks
import com.spatialvbox.app.ui.model.ViewportModel
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.str
import org.json.JSONObject

/**
 * The compact control bar of one Linux window (Wayland): its title, the input method, hide,
 * close the program, and the dock position it shares with the desktop window's bar.
 */
@Composable
fun LinuxWindowChrome(id: Int, window: LinuxWindow?) {
    val context = LocalContext.current
    LaunchedEffect(Unit) { ViewportPrefs.ensure(context) }
    val edge by ViewportPrefs.dockEdge.collectAsState()
    var inputShown by remember(id) { mutableStateOf(false) }
    val title = ViewportModel.windowTitle(window?.title.orEmpty(), window?.appId.orEmpty(), id)

    DockedAugment(ViewportModel.dock(edge), cornerRadius = 36.dp, forwardKeysToWindow = id) {
        DockCapsule(edge.vertical) {
            Text(
                title,
                Modifier.widthIn(max = if (edge.vertical) 84.dp else 240.dp).semantics { contentDescription = "Linux window ${window?.title.orEmpty()}" },
                style = PicoTheme.typography.labelMedium, color = PicoTheme.colorScheme.labelPrimary,
                maxLines = if (edge.vertical) 3 else 1, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center,
            )
            DockDivider(edge.vertical)
            DockToggle(R.drawable.ic_svb_keyboard, str(R.string.dock_keyboard), "Input method", inputShown, if (inputShown) "shown" else "hidden") { inputShown = it }
            DockButton(R.drawable.ic_svb_eye_slash, str(R.string.action_hide), "Hide window (program keeps running)") { LinuxWindows.dismiss(context, id) }
            DockButton(R.drawable.ic_svb_cross, str(R.string.dock_close_program), "Close program", danger = true) { OutputLinks.request("window_close", JSONObject().put("window", id)) }
            DockDivider(edge.vertical)
            DockButton(UiIcons.dock(edge), str(R.string.dock_position), "Control dock position", state = edge.name) { ViewportPrefs.setDockEdge(edge.next()) }
        }
    }
    if (inputShown) InputStripAugment(edge, window = id) { inputShown = false }
}
