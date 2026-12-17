package com.spatialvbox.app.ui.theme

import androidx.compose.ui.graphics.Color
import com.spatialvbox.app.ui.model.MachineId

/**
 * App-owned content colours. The three machine tiles are the only brand colours of the app;
 * the glass tints follow the visual guide. Controls, text and states use `PicoTheme` roles.
 */
object MachineColors {
    val ubuntu = Color(0xFFE95420)
    val gaming = Color(0xFF5B5FE8)
    val alpine = Color(0xFF1E88C7)
    val neutral = Color(0xFF3A4660)

    /** Main glass: `#141822` at 76 %, painted over the window's system material. */
    val glassTint = Color(0xC2141822)
    /** Sidebar: `#0C111D` at 32 % over the main glass. */
    val sidebarTint = Color(0x520C111D)
    /** Floating bars and panels: `#141822` at 88 %. */
    val barTint = Color(0xE0141822)
    /** Inset cards on the dark glass. */
    val inset = Color(0x8C2A3447)
    val insetSelected = Color(0x29426BFF)
    val accent = Color(0xFF426BFF)
    val stroke = Color(0x1CFFFFFF)

    fun of(id: MachineId): Color =
        when (id) {
            MachineId.Ubuntu -> ubuntu
            MachineId.GameMode -> gaming
            MachineId.AlpineVm -> alpine
        }
}
