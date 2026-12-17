package com.spatialvbox.app.ui.screens.developer

import androidx.compose.runtime.Composable
import com.spatialvbox.app.control.ControlPanel
import com.spatialvbox.app.stage0.ui.Stage0Panel

/**
 * The control panel of Stages 1 to 4, exactly as it was: same tabs, same buttons, same stable
 * names, same `panel_tab` behaviour. It is composed only while this page is shown, so its
 * controls never coexist with the manager's controls of the same name.
 */
@Composable
internal fun ClassicPanelPage() {
    ControlPanel()
}

/** The Stage 0 gate harness: probes, the display A/B test windows, heartbeat, input events. */
@Composable
internal fun Stage0Page() {
    Stage0Panel()
}
