package com.spatialvbox.app.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.toneColor

/** The coloured dot of a status. Always shown next to its word: colour alone says nothing. */
@Composable
fun StatusDot(tone: Tone, modifier: Modifier = Modifier, size: Dp = 8.dp) {
    Box(modifier.size(size).background(toneColor(tone), CircleShape))
}

/** Status capsule: dot and word on a faint wash of the status colour. */
@Composable
fun StatusPill(text: String, tone: Tone, modifier: Modifier = Modifier) {
    val color = toneColor(tone)
    Row(
        modifier = modifier.background(color.copy(alpha = 0.16f), RoundedCornerShape(50)).padding(horizontal = 12.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        StatusDot(tone, size = 8.dp)
        Text(text, style = PicoTheme.typography.labelLarge, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1)
    }
}

/** A machine's (or a category's) icon on its rounded colour tile. */
@Composable
fun IconTile(icon: Int, color: Color, size: Dp, modifier: Modifier = Modifier, corner: Dp = size / 4) {
    Box(modifier.size(size).background(color, RoundedCornerShape(corner)), contentAlignment = Alignment.Center) {
        Icon(UiIcons.painter(icon), contentDescription = null, modifier = Modifier.size(size * 0.56f), tint = Color.White)
    }
}
