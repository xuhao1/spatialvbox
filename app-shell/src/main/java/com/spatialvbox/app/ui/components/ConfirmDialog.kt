package com.spatialvbox.app.ui.components

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Button
import com.pico.spatial.ui.design.ButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.windows.AlertDialog
import com.spatialvbox.app.R
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.str

/** Confirmation before anything that stops programs or restarts a session. */
@Composable
fun ConfirmDialog(title: String, message: String, confirmLabel: String = str(R.string.action_confirm), danger: Boolean = false, onConfirm: () -> Unit, onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        content = { Text(message, style = PicoTheme.typography.bodyMediumMultiline) },
        buttons = {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(
                    onClick = onDismiss,
                    modifier = Modifier.weight(1f).semantics { contentDescription = "Cancel" },
                    size = ButtonDefaults.Regular,
                    colors = ButtonDefaults.buttonColors(containerColor = PicoTheme.colorScheme.fillSecondary, contentColor = PicoTheme.colorScheme.labelPrimary),
                ) { Text(str(R.string.action_cancel)) }
                Button(
                    onClick = { onConfirm(); onDismiss() },
                    modifier = Modifier.weight(1f).semantics { contentDescription = "Confirm" },
                    size = ButtonDefaults.Regular,
                    colors = ButtonDefaults.buttonColors(containerColor = if (danger) PicoTheme.colorScheme.error else MachineColors.accent, contentColor = Color.White),
                ) { Text(confirmLabel, maxLines = 1) }
            }
        },
    )
}
