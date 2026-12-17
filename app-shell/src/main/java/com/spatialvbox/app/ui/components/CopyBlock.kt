package com.spatialvbox.app.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.IconButton
import com.pico.spatial.ui.design.IconButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.windows.LocalSnackbarHostState
import com.spatialvbox.app.R
import com.spatialvbox.app.ui.actions.Core
import com.spatialvbox.app.ui.model.PrepareItem
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text
import kotlinx.coroutines.launch

/** Returns a function that copies text to the Android clipboard and confirms it in a snackbar. */
@Composable
fun rememberCopier(): (label: String, text: String) -> Unit {
    val context = LocalContext.current
    val host = LocalSnackbarHostState.current
    val scope = rememberCoroutineScope()
    val copied = str(R.string.action_copied)
    val failed = str(R.string.msg_copy_failed)
    return { label, text ->
        val ok = Core.copy(context, label, text)
        scope.launch { host.show(if (ok) copied else failed) }
    }
}

/** Returns a function that shows a short message in the window's snackbar. */
@Composable
fun rememberNotifier(): (String) -> Unit {
    val host = LocalSnackbarHostState.current
    val scope = rememberCoroutineScope()
    return { message -> scope.launch { host.show(message) } }
}

@Composable
fun CopyIconButton(name: String, text: String, label: String = name) {
    val copy = rememberCopier()
    IconButton(
        onClick = { copy(label, text) },
        size = IconButtonDefaults.Small,
        colors = IconButtonDefaults.iconButtonColors(containerColor = Color.Transparent, contentColor = PicoTheme.colorScheme.labelPrimary),
    ) {
        Icon(UiIcons.painter(R.drawable.ic_svb_copy), contentDescription = name, modifier = Modifier.size(18.dp))
    }
}

/** Monospaced lines (a command, a config snippet) with one copy button. */
@Composable
fun CopyBlock(lines: List<String>, name: String, modifier: Modifier = Modifier) {
    val style = PicoTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace)
    Row(
        modifier.fillMaxWidth().background(Color(0x33000000), RoundedCornerShape(12.dp)).padding(start = 14.dp, top = 8.dp, bottom = 8.dp, end = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            lines.forEach { Text(it, style = style, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        }
        CopyIconButton(name, lines.joinToString("\n"))
    }
}

/**
 * "Setup Required": components the Linux guest still lacks. They are installed from a computer
 * today, so each row names the script and offers to copy it.
 */
@Composable
fun PrepareChecklist(items: List<PrepareItem>, modifier: Modifier = Modifier) {
    if (items.isEmpty()) return
    SettingGroup(str(R.string.prep_title), modifier) {
        Text(str(R.string.prep_hint), Modifier.padding(horizontal = 16.dp, vertical = 6.dp), style = PicoTheme.typography.bodySmall, color = PicoTheme.colorScheme.labelSecondary)
        items.forEachIndexed { index, item ->
            Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 4.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Icon(UiIcons.painter(R.drawable.ic_svb_circle), null, Modifier.size(18.dp), tint = PicoTheme.colorScheme.alert)
                Column(Modifier.weight(1f)) {
                    Text(item.name.text(), style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(item.script, style = PicoTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace), color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                CopyIconButton("Copy Command ${index + 1}", item.script, "command")
            }
        }
    }
}
