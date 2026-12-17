package com.spatialvbox.app.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.IconButton
import com.pico.spatial.ui.design.IconButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TitleBar
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.theme.UiIcons

/**
 * A content page of the manager: the SDK title bar (the page's name, never the app's) over a
 * scrolling column. The body's insets are 32 dp left, right and bottom; the bar has its own.
 */
@Composable
fun Page(title: String, trailing: @Composable RowScope.() -> Unit = {}, scrollKey: Any = title, content: @Composable ColumnScope.() -> Unit) {
    val scroll = rememberScrollState()
    val requested by UiNav.scroll.collectAsState()
    LaunchedEffect(requested, scrollKey) { if (requested >= 0) scroll.scrollTo(requested) }
    Column(Modifier.fillMaxSize()) {
        TitleBar(modifier = Modifier.fillMaxWidth(), title = { Text(title, fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis) }, trailingActions = trailing)
        Column(
            Modifier.weight(1f).fillMaxWidth().verticalScroll(scroll).padding(start = 32.dp, end = 32.dp, bottom = 32.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
            content = content,
        )
    }
}

/** A small transparent icon button for title bars and rows; `name` is its accessible name. */
@Composable
fun BarIconButton(icon: Int, name: String, enabled: Boolean = true, onClick: () -> Unit) {
    IconButton(
        onClick = onClick,
        enabled = enabled,
        size = IconButtonDefaults.Small,
        colors = IconButtonDefaults.iconButtonColors(containerColor = Color.Transparent, contentColor = PicoTheme.colorScheme.labelPrimary),
    ) {
        Icon(UiIcons.painter(icon), contentDescription = name, modifier = Modifier.size(18.dp))
    }
}

/** Lays items out in rows of `columns` equal cells. */
@Composable
fun <T> Grid(items: List<T>, columns: Int, gap: Int = 12, cell: @Composable (T, Modifier) -> Unit) {
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(gap.dp)) {
        items.chunked(columns).forEach { row ->
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(gap.dp)) {
                row.forEach { cell(it, Modifier.weight(1f)) }
                repeat(columns - row.size) { androidx.compose.foundation.layout.Spacer(Modifier.weight(1f)) }
            }
        }
    }
}
