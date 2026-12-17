package com.spatialvbox.app.ui.theme

import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import com.pico.spatial.ui.design.LocalContentColor
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.defaultColorScheme
import com.spatialvbox.app.ui.model.Tone

/**
 * Dark-glass `PicoTheme` colour scheme matching `docs/validation/ui-design-visual-guide.md`.
 *
 * SDK 6.3.4's `systemColorScheme(context)` ignores `UI_MODE_NIGHT_YES` and always returns the
 * light-glass palette (dark text roles), which produces low-contrast black text over our dark
 * frosted glass tint (`#C2141822`). Defining the dark-glass roles explicitly guarantees crisp
 * `#F4F7FB` / `#A5B1C3` legibility across manager, floating `Augment` bars and Stage panels
 * regardless of whether the host/emulator appearance is light or dark.
 */
private val darkGlassScheme =
    defaultColorScheme(
        fillPrimary = Color(0xFF3862EF),
        fillSecondary = Color(0x28FFFFFF),
        fillTertiary = Color(0x18FFFFFF),
        fillLight = Color(0x38FFFFFF),
        labelPrimaryLight = Color(0xFFFFFFFF),
        labelPrimary = Color(0xFFF4F7FB),
        labelSecondary = Color(0xFFA5B1C3),
        labelTertiary = Color(0xFF8390A5),
        labelQuaternary = Color(0xFF5D6A80),
        lightenHover = Color(0x1FFFFFFF),
        lightenPressed = Color(0x33FFFFFF),
        error = Color(0xFFFF6B70),
        alert = Color(0xFFFFC35C),
        passable = Color(0xFF72E689),
        interaction = Color(0xFF426BFF),
        dividerLine = Color(0x24FFFFFF),
    )

@Composable
fun SvbTheme(content: @Composable () -> Unit) {
    PicoTheme(colorScheme = darkGlassScheme) {
        CompositionLocalProvider(LocalContentColor provides darkGlassScheme.labelPrimary, content = content)
    }
}

/** Theme role of a status colour. */
@Composable
fun toneColor(tone: Tone): Color =
    when (tone) {
        Tone.Running -> PicoTheme.colorScheme.passable
        Tone.Busy -> PicoTheme.colorScheme.interaction
        Tone.Attention -> PicoTheme.colorScheme.alert
        Tone.Error -> PicoTheme.colorScheme.error
        Tone.Idle -> PicoTheme.colorScheme.labelTertiary
    }
