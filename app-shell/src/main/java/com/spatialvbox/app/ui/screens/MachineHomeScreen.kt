package com.spatialvbox.app.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.CircularProgressIndicator
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.menu.Menu
import com.pico.spatial.ui.design.menu.MenuItem
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.platform.LaunchActivity
import com.spatialvbox.app.ui.actions.Core
import com.spatialvbox.app.ui.actions.DisplayActions
import com.spatialvbox.app.ui.actions.MachineActions
import com.spatialvbox.app.ui.components.Chip
import com.spatialvbox.app.ui.components.ConfirmDialog
import com.spatialvbox.app.ui.components.IconTile
import com.spatialvbox.app.ui.components.InsetCard
import com.spatialvbox.app.ui.components.MetricTile
import com.spatialvbox.app.ui.components.NoticeBar
import com.spatialvbox.app.ui.components.PrepareChecklist
import com.spatialvbox.app.ui.components.PrimaryButton
import com.spatialvbox.app.ui.components.QuietButton
import com.spatialvbox.app.ui.components.SettingGroup
import com.spatialvbox.app.ui.components.StatusPill
import com.spatialvbox.app.ui.components.SummaryCardView
import com.spatialvbox.app.ui.components.rememberNotifier
import com.spatialvbox.app.ui.model.ActionSpec
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.MachineAction
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.MachineModel
import com.spatialvbox.app.ui.model.MachineUiState
import com.spatialvbox.app.ui.model.PrepareModel
import com.spatialvbox.app.ui.model.ResourceModel
import com.spatialvbox.app.ui.model.SummaryModel
import com.spatialvbox.app.ui.model.Tone
import com.spatialvbox.app.ui.model.UiEnv
import com.spatialvbox.app.ui.model.ViewportModel
import com.spatialvbox.app.ui.nav.ConfigCategory
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.nav.categoriesOf
import com.spatialvbox.app.ui.theme.Dimens
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text
import com.spatialvbox.app.ui.viewport.ViewportPrefs

/**
 * A machine's page: its state as a pill, the one action that state calls for, four readings,
 * and what is configured. Nothing here is a raw counter; those live under Developer.
 */
@Composable
fun MachineHomeScreen(id: MachineId, snapshot: CoreSnapshot?, env: UiEnv) {
    val context = LocalContext.current
    val state = MachineModel.state(id, snapshot, env)
    var confirming by remember { mutableStateOf<MachineAction?>(null) }
    var menuOpen by remember { mutableStateOf(false) }
    val notify = rememberNotifier()
    val sshCopied = str(R.string.msg_ssh_copied)
    val copyFailed = str(R.string.msg_copy_failed)
    val run: (MachineAction) -> Unit = { action ->
        if (action.confirm) confirming = action
        else MachineActions.perform(context, action, snapshot) { notify(if (Core.copy(context, "ssh", MachineActions.SSH_COMMAND)) sshCopied else copyFailed) }
    }

    Page(
        title = MachineModel.name(id).text(),
        scrollKey = id,
        trailing = {
            // Closes this window from inside the app, which leaves Linux and SSH running. The
            // title bar's own close button is different: PICO OS then stops the whole app.
            QuietButton(str(R.string.action_run_in_background), "Hide window, keep running") { Core.local { LaunchActivity.closeWindow() } }
            BarIconButton(R.drawable.ic_svb_settings, "Machine Settings") { UiNav.go(Route.Config(id, ConfigCategory.General)) }
            Box {
                BarIconButton(R.drawable.ic_svb_ellipsis, "More actions") { menuOpen = true }
                if (menuOpen) {
                    Menu(onDismissRequest = { menuOpen = false }) {
                        MenuItem(title = { Text(str(R.string.action_restart_session)) }, onClick = { menuOpen = false; confirming = MachineAction.RestartLauncher })
                        MenuItem(title = { Text(str(R.string.action_stop_linux)) }, onClick = { menuOpen = false; confirming = MachineAction.StopLinux })
                        MenuItem(title = { Text(str(R.string.backup_export)) }, onClick = { menuOpen = false; UiNav.go(Route.AppSettings) })
                    }
                }
            }
        },
    ) {
        HeroCard(id, state, run)
        state.notice?.let { NoticeBar(it.text(), state.tone) }
        if (snapshot != null) {
            if (id == MachineId.GameMode && MachineModel.linuxRunning(snapshot) && snapshot.desktop.enabled && !snapshot.game.active) {
                NoticeBar(str(R.string.hint_game_switches_session), Tone.Idle)
            }
            com.spatialvbox.app.control.GameModel.blockers(snapshot.game.installed, snapshot.game.launcher).takeIf { id == MachineId.GameMode && it.isNotEmpty() }?.let {
                NoticeBar(str(R.string.hint_steam_blocked), Tone.Attention)
            }
            BackgroundHint()
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                ResourceModel.tiles(id, snapshot).forEach { tile ->
                    MetricTile(tile, Modifier.weight(1f)) { UiNav.go(Route.Config(if (tile.target in categoriesOf(id)) id else MachineId.Ubuntu, tile.target)) }
                }
            }
            PrepareChecklist(PrepareModel.items(id, snapshot))
            Text(str(R.string.settings_title), Modifier.padding(start = 4.dp, top = 4.dp), style = PicoTheme.typography.titleSmall, color = PicoTheme.colorScheme.labelSecondary)
            BoxWithConstraints(Modifier.fillMaxWidth()) {
                val cards = SummaryModel.cards(snapshot, env).filter { it.category in categoriesOf(id) }
                Grid(cards, columns = if (maxWidth >= 840.dp) 3 else 2) { card, modifier ->
                    SummaryCardView(UiIcons.category(card.category), Labels.category(card.category).text(), card.line1.text(), card.line2.text(), modifier) {
                        UiNav.go(Route.Config(id, card.category))
                    }
                }
            }
            if (id == MachineId.Ubuntu) LinuxWindowsList(snapshot)
        }
    }

    confirming?.let { action ->
        val (title, message) = confirmText(action)
        ConfirmDialog(title, message, danger = action != MachineAction.RestartLauncher, onConfirm = { MachineActions.perform(context, action, snapshot) }, onDismiss = { confirming = null })
    }
}

@Composable
private fun confirmText(action: MachineAction): Pair<String, String> =
    when (action) {
        MachineAction.StopLinux -> str(R.string.confirm_stop_linux_title) to str(R.string.confirm_stop_linux)
        MachineAction.StopDesktop -> str(R.string.confirm_stop_desktop_title) to str(R.string.confirm_stop_desktop)
        MachineAction.StopVm -> str(R.string.confirm_stop_vm_title) to str(R.string.confirm_stop_vm)
        MachineAction.ExitGameMode -> str(R.string.confirm_exit_game_title) to str(R.string.confirm_exit_game)
        else -> str(R.string.confirm_restart_session_title) to str(R.string.confirm_restart_session)
    }

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun HeroCard(id: MachineId, state: MachineUiState, run: (MachineAction) -> Unit) {
    InsetCard(Modifier.fillMaxWidth(), shape = Dimens.heroShape) {
        Row(Modifier.fillMaxWidth().padding(24.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(24.dp)) {
            IconTile(UiIcons.machine(id), MachineColors.of(id), 96.dp)
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    StatusPill(state.status.text(), state.tone)
                    state.badges.forEach { Chip(it.label.text(), it.tone, Modifier.align(Alignment.CenterVertically)) }
                }
                Text(state.subtitle.text(), style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelSecondary, maxLines = 2, overflow = TextOverflow.Ellipsis)
                FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (state.busy) Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
                    state.primary?.let { spec -> PrimaryButton(spec.label.text(), spec.action.stableName, enabled = spec.enabled, icon = primaryIcon(spec), state = state.status.text()) { run(spec.action) } }
                    state.secondary.forEach { spec ->
                        QuietButton(spec.label.text(), spec.action.stableName, Modifier.align(Alignment.CenterVertically), enabled = spec.enabled) { run(spec.action) }
                    }
                }
            }
        }
    }
}

private fun primaryIcon(spec: ActionSpec): Int =
    when (spec.action) {
        MachineAction.StopVm, MachineAction.ExitGameMode, MachineAction.StopLinux -> R.drawable.ic_svb_power
        MachineAction.OpenWindow, MachineAction.StartDesktop -> R.drawable.ic_svb_computer
        MachineAction.CurvedScreen, MachineAction.ExitCurvedScreen -> R.drawable.ic_svb_fullscreen
        MachineAction.RunInBackground -> R.drawable.ic_svb_eye_slash
        MachineAction.Install -> R.drawable.ic_svb_export
        MachineAction.Retry -> R.drawable.ic_svb_refresh
        MachineAction.ViewGameMode,
        MachineAction.LaunchGameMode,
        MachineAction.StartAndLaunchGameMode,
        MachineAction.LaunchBigPicture,
        MachineAction.StartAndLaunchBigPicture,
        MachineAction.LaunchCyberpunk,
        MachineAction.StartAndLaunchCyberpunk -> R.drawable.ic_svb_gamepad
        else -> R.drawable.ic_svb_play
    }

/** Shown until dismissed: how to leave Linux running without a window. */
@Composable
private fun BackgroundHint() {
    val dismissed by ViewportPrefs.backgroundHintDismissed.collectAsState()
    if (dismissed) return
    NoticeBar(str(R.string.hint_background), Tone.Idle) { QuietButton(str(R.string.action_got_it), "Dismiss hint") { ViewportPrefs.dismissBackgroundHint() } }
}

/** Titles of the Linux windows that have a PICO window of their own (Wayland). */
@Composable
private fun LinuxWindowsList(snapshot: CoreSnapshot) {
    val context = LocalContext.current
    val windows = com.spatialvbox.app.desktop.LinuxWindows.visibleExtraWindows(snapshot.stage3.extraWindows, snapshot.game.active)
    if (snapshot.stage3.server != "Wayland" || windows.isEmpty()) return
    SettingGroup(str(R.string.windows_title)) {
        windows.take(6).forEach { window ->
            Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                com.pico.spatial.ui.design.Icon(UiIcons.painter(R.drawable.ic_svb_windows), null, Modifier.size(18.dp), tint = PicoTheme.colorScheme.labelSecondary)
                Text(ViewportModel.windowTitle(window.title, window.appId, window.id), Modifier.weight(1f), style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1)
            }
        }
        if (!env(snapshot)) QuietButton(str(R.string.action_open_window), "Open Desktop Window", Modifier.padding(horizontal = 16.dp, vertical = 6.dp)) { DisplayActions.openWindow(context, snapshot.desktop.width, snapshot.desktop.height) }
    }
}

private fun env(snapshot: CoreSnapshot): Boolean = com.spatialvbox.app.desktop.DesktopSession.windowOpen || !snapshot.desktop.enabled
