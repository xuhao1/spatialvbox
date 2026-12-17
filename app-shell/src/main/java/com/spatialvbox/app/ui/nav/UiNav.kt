package com.spatialvbox.app.ui.nav

import com.spatialvbox.app.ui.model.MachineId
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/** Current route of the manager window, shared by every entry that can navigate it. */
object UiNav {
    private val state = MutableStateFlow<Route>(Route.Machine(MachineId.Ubuntu))
    val route: StateFlow<Route> = state

    /** Scroll offset (pixels) tooling asks the current page to show; -1 = leave it alone. */
    val scroll = MutableStateFlow(-1)

    fun go(route: Route) {
        state.value = route
    }

    /** The machine the current route belongs to (the last one for app-level routes). */
    @Volatile var lastMachine: MachineId = MachineId.Ubuntu
        private set

    fun remember(route: Route) {
        when (route) {
            is Route.Machine -> lastMachine = route.id
            is Route.Config -> lastMachine = route.id
            else -> Unit
        }
    }

    /** Names of the classic panel's tabs, as the debug control socket's `panel_tab` knows them. */
    val LEGACY_TABS = listOf("Overview", "Power", "Network", "Ssh", "Desktop", "Game", "System", "Diagnostics")

    /**
     * Where a `panel_tab tab=<name>` request lands: the classic panel, which then switches to
     * that tab itself exactly as before. Unknown names do not navigate.
     */
    fun legacyRoute(tab: String): Route? = if (LEGACY_TABS.any { it.equals(tab, ignoreCase = true) }) Route.Developer(DevPage.ClassicPanel) else null
}
