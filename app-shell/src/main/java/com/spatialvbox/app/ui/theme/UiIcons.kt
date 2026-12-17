package com.spatialvbox.app.ui.theme

import androidx.annotation.DrawableRes
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.res.painterResource
import com.spatialvbox.app.R
import com.spatialvbox.app.ui.model.ControlDockEdge
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.ResourceKind
import com.spatialvbox.app.ui.nav.ConfigCategory

/**
 * Icons of the manager: vector drawables converted from the design library's ICON 7 catalogue
 * (same path geometry), plus a few app-owned glyphs the catalogue has no shape for (chevrons,
 * terminal prompt, the four dock positions).
 */
object UiIcons {
    @Composable fun painter(@DrawableRes id: Int): Painter = painterResource(id)

    @DrawableRes
    fun machine(id: MachineId): Int =
        when (id) {
            MachineId.Ubuntu -> R.drawable.ic_svb_computer
            MachineId.GameMode -> R.drawable.ic_svb_gamepad
            MachineId.AlpineVm -> R.drawable.ic_svb_cube
        }

    @DrawableRes
    fun category(category: ConfigCategory): Int =
        when (category) {
            ConfigCategory.General -> R.drawable.ic_svb_settings
            ConfigCategory.Display -> R.drawable.ic_svb_tv
            ConfigCategory.Network -> R.drawable.ic_svb_network
            ConfigCategory.Power -> R.drawable.ic_svb_moon
            ConfigCategory.Remote -> R.drawable.ic_svb_terminal
            ConfigCategory.InputGame -> R.drawable.ic_svb_gamepad
            ConfigCategory.Sharing -> R.drawable.ic_svb_layers
        }

    @DrawableRes
    fun resource(kind: ResourceKind): Int =
        when (kind) {
            ResourceKind.Cpu -> R.drawable.ic_svb_cpu
            ResourceKind.Memory -> R.drawable.ic_svb_memory
            ResourceKind.Network -> R.drawable.ic_svb_network
            ResourceKind.Power -> R.drawable.ic_svb_bolt
            ResourceKind.Graphics -> R.drawable.ic_svb_tv
            ResourceKind.Gamepad -> R.drawable.ic_svb_gamepad
            ResourceKind.Ssh -> R.drawable.ic_svb_terminal
        }

    @DrawableRes
    fun dock(edge: ControlDockEdge): Int =
        when (edge) {
            ControlDockEdge.Right -> R.drawable.ic_svb_dock_right
            ControlDockEdge.Left -> R.drawable.ic_svb_dock_left
            ControlDockEdge.Top -> R.drawable.ic_svb_dock_top
            ControlDockEdge.Bottom -> R.drawable.ic_svb_dock_bottom
        }
}
