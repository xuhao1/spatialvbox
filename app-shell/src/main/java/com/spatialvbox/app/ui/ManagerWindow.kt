package com.spatialvbox.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.windows.LocalSnackbarHostState
import com.pico.spatial.ui.design.windows.SnackbarHost
import com.spatialvbox.app.R
import com.spatialvbox.app.control.ControlPanelNav
import com.spatialvbox.app.control.CoreClient
import com.spatialvbox.app.ui.actions.Core
import com.spatialvbox.app.ui.components.Chip
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.screens.AppSettingsScreen
import com.spatialvbox.app.ui.screens.MachineHomeScreen
import com.spatialvbox.app.ui.screens.SidebarPane
import com.spatialvbox.app.ui.screens.config.ConfigCenter
import com.spatialvbox.app.ui.screens.developer.DeveloperScreen
import com.spatialvbox.app.ui.screens.wizard.WizardHost
import com.spatialvbox.app.ui.theme.Dimens
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.SvbTheme
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.viewport.ViewportPrefs

/**
 * Root of the default Planar window: the virtual-machine manager. A sidebar of machines and a
 * content pane, like UTM or Parallels Desktop. Everything shown is derived from the core's
 * snapshot (about 1 Hz, PERF-K011); a control sends one operation and waits for the next
 * snapshot instead of keeping its own copy of a setting.
 */
@Composable
fun ManagerWindow() {
    val context = LocalContext.current
    LaunchedEffect(Unit) {
        ViewportPrefs.ensure(context)
        UiData.installDebugHooks(context)
    }
    // While this window is composed the core treats the desktop as attached.
    DisposableEffect(Unit) {
        CoreClient.attach()
        onDispose { CoreClient.detach() }
    }
    // `panel_tab` of the debug control socket still works: it lands on the classic panel,
    // which switches to the requested tab and scroll offset itself.
    val legacyTab by ControlPanelNav.tab.collectAsState()
    val legacyScroll by ControlPanelNav.scroll.collectAsState()
    LaunchedEffect(legacyTab, legacyScroll) { UiNav.legacyRoute(legacyTab)?.let(UiNav::go) }

    SvbTheme {
        SnackbarHost {
            val route by UiNav.route.collectAsState()
            val snapshot = UiData.snapshot()
            val env = UiData.env()
            val preview by UiData.previewName.collectAsState()
            LaunchedEffect(route) { UiNav.remember(route) }
            FailureSnackbar()
            Box(Modifier.fillMaxSize().clip(Dimens.windowShape).background(MachineColors.glassTint)) {
                val current = route
                if (current is Route.Wizard) {
                    WizardHost(current.step, snapshot)
                } else {
                    Row(Modifier.fillMaxSize()) {
                        SidebarPane(current, snapshot, env)
                        Box(Modifier.weight(1f).fillMaxSize()) {
                            when (current) {
                                is Route.Machine -> MachineHomeScreen(current.id, snapshot, env)
                                is Route.Config -> ConfigCenter(current.id, current.category, snapshot, env)
                                is Route.AppSettings -> AppSettingsScreen(snapshot)
                                is Route.Developer -> DeveloperScreen(current.page, snapshot)
                                is Route.Wizard -> Unit
                            }
                        }
                    }
                }
                // Captures made with preview data must never pass for measurements.
                if (preview.isNotEmpty()) Chip(str(R.string.badge_preview), Tone.Attention, Modifier.align(Alignment.TopCenter).padding(top = 10.dp))
            }
        }
    }
}

/** Only failures are announced; a successful operation shows in the next snapshot. */
@Composable
private fun FailureSnackbar() {
    val failure by Core.failure.collectAsState()
    val host = LocalSnackbarHostState.current
    LaunchedEffect(failure) { failure?.let { host.show(it.second) } }
}
