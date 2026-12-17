package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.control.GameActions

/** The three workspaces of the one Linux runtime, shown as machines in the sidebar. */
enum class MachineId { Ubuntu, GameMode, AlpineVm }

/** Colour role of a status: maps to theme roles in the UI, never to a fixed colour here. */
enum class Tone { Running, Busy, Attention, Error, Idle }

/**
 * What a button of a machine page does. [stableName] is the English accessibility name that
 * automation and assistants find the control by; it is the same in every locale.
 */
enum class MachineAction(val stableName: String, val confirm: Boolean = false) {
    Install("Start Runtime"),
    Retry("Start Runtime"),
    StartHeadless("Start Runtime"),
    StartDesktop("Open Desktop"),
    OpenWindow("Open Desktop"),
    RunInBackground("Close Desktop"),
    StopDesktop("Stop Desktop Session", confirm = true),
    StopLinux("Stop Runtime", confirm = true),
    CurvedScreen("Launch Stage"),
    ExitCurvedScreen("Leave Stage"),
    OpenCodeServer("Open code-server"),
    CopySsh("Copy SSH Command"),
    OpenWizard("New Virtual Machine"),
    OpenDeveloper("Open Developer Diagnostics"),
    ViewGameMode("Show Game Mode"),
    ViewUbuntu("Show Ubuntu Workstation"),
    LaunchGameMode("Launch Game Mode"),
    StartAndLaunchGameMode("Launch Game Mode"),
    LaunchBigPicture("Launch Steam Big Picture"),
    StartAndLaunchBigPicture("Launch Steam Big Picture"),
    LaunchCyberpunk("Launch Cyberpunk 2077"),
    StartAndLaunchCyberpunk("Launch Cyberpunk 2077"),
    ExitGameMode("Leave Game Mode", confirm = true),
    RestartLauncher("Restart Game Launcher"),
    StartVm("Start Virtual Machine"),
    StopVm("Stop Virtual Machine", confirm = true),
    RestartVm("Restart virtual machine"),
}

data class ActionSpec(val action: MachineAction, val label: UiText, val enabled: Boolean = true)

/** A small coloured chip next to the status (offline mode, compatibility checks). */
data class MachineBadge(val label: UiText, val tone: Tone)

/** Everything the hero card of a machine page shows, derived from one snapshot. */
data class MachineUiState(
    val status: UiText,
    val tone: Tone,
    val subtitle: UiText,
    val primary: ActionSpec? = null,
    val secondary: List<ActionSpec> = emptyList(),
    /** Work is in progress and no primary action applies: the UI shows a progress indicator. */
    val busy: Boolean = false,
    /** A problem the user should read (failure reason, a blocker). */
    val notice: UiText? = null,
    val badges: List<MachineBadge> = emptyList(),
)

/** UI-process facts that are not part of the core's snapshot. */
data class UiEnv(val windowOpen: Boolean = false, val stageActive: Boolean = false, val capturedWindow: Int = -1, val nowMs: Long = 0L)

/**
 * State of each machine page (spec 4.3): the status pill, the one primary action and the
 * secondary ones are derived from the snapshot, top to bottom, first match wins.
 */
object MachineModel {
    private fun text(id: Int, vararg args: Any) = UiText.Res(id, args.toList())

    private fun action(action: MachineAction, label: Int, enabled: Boolean = true) = ActionSpec(action, text(label), enabled)

    fun name(id: MachineId): UiText =
        text(
            when (id) {
                MachineId.Ubuntu -> R.string.machine_ubuntu
                MachineId.GameMode -> R.string.machine_gaming
                MachineId.AlpineVm -> R.string.machine_alpine
            }
        )

    fun tagline(id: MachineId): UiText =
        text(
            when (id) {
                MachineId.Ubuntu -> R.string.machine_ubuntu_tagline
                MachineId.GameMode -> R.string.machine_gaming_tagline
                MachineId.AlpineVm -> R.string.machine_alpine_tagline
            }
        )

    fun linuxRunning(snapshot: CoreSnapshot): Boolean = snapshot.runtime.guestState == "Running"

    fun sleeping(snapshot: CoreSnapshot): Boolean = snapshot.runtime.frozen || snapshot.power.state == "LaptopSleep"

    fun state(id: MachineId, snapshot: CoreSnapshot?, env: UiEnv): MachineUiState {
        snapshot ?: return MachineUiState(text(R.string.status_connecting), Tone.Busy, text(R.string.hint_connecting), busy = true)
        return when (id) {
            MachineId.Ubuntu -> ubuntu(snapshot, env)
            MachineId.GameMode -> game(snapshot, env)
            MachineId.AlpineVm -> alpine(snapshot)
        }
    }

    /** Short status word and dot colour for the sidebar row. */
    fun sidebar(id: MachineId, snapshot: CoreSnapshot?, env: UiEnv): Pair<UiText, Tone> = state(id, snapshot, env).let { it.status to it.tone }

    private fun ubuntu(s: CoreSnapshot, env: UiEnv): MachineUiState {
        val runtime = s.runtime
        val desktop = s.desktop
        val tagline = tagline(MachineId.Ubuntu)
        return when {
            runtime.guestState == "NotInstalled" ->
                MachineUiState(
                    text(R.string.status_not_installed), Tone.Idle, text(R.string.hint_not_installed),
                    primary = action(MachineAction.Install, R.string.action_install),
                    secondary = listOf(action(MachineAction.OpenWizard, R.string.action_new_vm)),
                )
            runtime.guestState == "Installing" ->
                MachineUiState(text(R.string.status_installing), Tone.Busy, detail(runtime.guestDetail, R.string.hint_installing), busy = true)
            runtime.guestState == "Failed" ->
                MachineUiState(
                    text(R.string.status_error), Tone.Error, tagline,
                    primary = action(MachineAction.Retry, R.string.action_retry),
                    secondary = listOf(action(MachineAction.OpenDeveloper, R.string.nav_developer)),
                    notice = detail(runtime.guestDetail, R.string.hint_failed),
                )
            runtime.guestState == "Stopped" ->
                MachineUiState(
                    text(R.string.status_stopped), Tone.Idle, tagline,
                    primary = action(MachineAction.StartDesktop, R.string.action_start),
                    secondary = listOf(action(MachineAction.StartHeadless, R.string.action_start_headless)),
                )
            runtime.guestState == "Starting" ->
                MachineUiState(text(R.string.status_starting), Tone.Busy, detail(runtime.guestDetail, R.string.hint_starting), busy = true, secondary = listOf(action(MachineAction.StopLinux, R.string.action_stop)))
            runtime.guestState != "Running" ->
                MachineUiState(UiText.Plain(runtime.guestState), Tone.Busy, detail(runtime.guestDetail, R.string.hint_starting), busy = true)
            sleeping(s) -> MachineUiState(text(R.string.status_sleeping), Tone.Attention, text(R.string.hint_sleeping))
            s.game.active ->
                MachineUiState(text(R.string.status_in_game_mode), Tone.Running, text(R.string.hint_in_game_mode), primary = action(MachineAction.ViewGameMode, R.string.action_view_game_mode))
            env.stageActive ->
                MachineUiState(
                    text(R.string.status_running_curved), Tone.Running, tagline,
                    primary = action(MachineAction.ExitCurvedScreen, R.string.action_exit_curved),
                    secondary = listOf(action(MachineAction.OpenCodeServer, R.string.action_open_code_server), action(MachineAction.CopySsh, R.string.action_copy_ssh)),
                )
            desktop.enabled && env.windowOpen ->
                MachineUiState(
                    text(R.string.status_running), Tone.Running, tagline,
                    primary = action(MachineAction.RunInBackground, R.string.action_run_in_background),
                    secondary =
                        listOf(
                            action(MachineAction.CurvedScreen, R.string.action_curved_screen),
                            action(MachineAction.OpenCodeServer, R.string.action_open_code_server),
                            action(MachineAction.CopySsh, R.string.action_copy_ssh),
                        ),
                )
            desktop.enabled -> {
                val ready = desktop.xState == "Running" && desktop.sessionState == "Running"
                MachineUiState(
                    text(R.string.status_headless), Tone.Running, text(R.string.hint_headless_desktop),
                    primary = if (ready) action(MachineAction.OpenWindow, R.string.action_open_window) else action(MachineAction.OpenWindow, R.string.action_desktop_starting, enabled = false),
                    secondary = listOf(action(MachineAction.CurvedScreen, R.string.action_curved_screen, ready), action(MachineAction.StopDesktop, R.string.action_stop_desktop)),
                )
            }
            else ->
                MachineUiState(
                    text(R.string.status_headless), Tone.Running, text(R.string.hint_headless),
                    primary = action(MachineAction.StartDesktop, R.string.action_start_desktop),
                    secondary =
                        listOf(
                            action(MachineAction.OpenCodeServer, R.string.action_open_code_server),
                            action(MachineAction.CopySsh, R.string.action_copy_ssh),
                            action(MachineAction.StopLinux, R.string.action_stop),
                        ),
                )
        }
    }

    private fun game(s: CoreSnapshot, env: UiEnv): MachineUiState {
        val game = s.game
        val tagline = tagline(MachineId.GameMode)
        val badges =
            if (game.offlineProof) listOf(MachineBadge(text(R.string.badge_offline_mode), Tone.Running)) else emptyList()
        val hasCustomCommand = game.launcher == "Command" && game.command.isNotBlank() && game.command.trim() != GameActions.CYBERPUNK_COMMAND
        val switchAction =
            if (game.launcher == "Command") action(MachineAction.LaunchBigPicture, R.string.action_launch_big_picture)
            else action(MachineAction.LaunchCyberpunk, R.string.action_launch_cyberpunk)
        return when {
            !linuxRunning(s) -> {
                val canStart = s.runtime.guestState == "Stopped"
                MachineUiState(
                    text(R.string.status_needs_linux), Tone.Idle, text(R.string.hint_game_needs_linux),
                    primary = action(MachineAction.StartAndLaunchBigPicture, R.string.action_launch_big_picture, enabled = canStart),
                    secondary = listOf(action(MachineAction.StartAndLaunchCyberpunk, R.string.action_launch_cyberpunk, enabled = canStart)),
                )
            }
            !game.installed.gameSession ->
                MachineUiState(text(R.string.status_setup_required), Tone.Attention, text(R.string.hint_setup_required), primary = action(MachineAction.LaunchBigPicture, R.string.action_launch_big_picture, enabled = false))
            !game.active ->
                MachineUiState(
                    text(R.string.status_stopped), Tone.Idle, tagline,
                    primary = action(MachineAction.LaunchBigPicture, R.string.action_launch_big_picture),
                    secondary =
                        buildList {
                            add(action(MachineAction.LaunchCyberpunk, R.string.action_launch_cyberpunk))
                            if (hasCustomCommand) add(action(MachineAction.LaunchGameMode, R.string.action_launch_game_mode))
                        },
                )
            game.sessionState != "Running" ->
                MachineUiState(
                    text(R.string.status_starting), Tone.Busy, detail(game.sessionDetail, R.string.hint_game_starting), busy = true,
                    secondary = listOf(action(MachineAction.ExitGameMode, R.string.action_exit_game_mode)), badges = badges,
                )
            env.stageActive ->
                MachineUiState(
                    text(R.string.status_running_curved), Tone.Running, gameSubtitle(s, env),
                    primary = action(MachineAction.ExitGameMode, R.string.action_exit_game_mode),
                    secondary = listOf(action(MachineAction.ExitCurvedScreen, R.string.action_exit_curved), switchAction, action(MachineAction.RestartLauncher, R.string.action_restart_launcher)),
                    badges = badges,
                )
            env.windowOpen ->
                MachineUiState(
                    text(R.string.status_running), Tone.Running, gameSubtitle(s, env),
                    primary = action(MachineAction.CurvedScreen, R.string.action_curved_screen),
                    secondary = listOf(switchAction, action(MachineAction.ExitGameMode, R.string.action_exit_game_mode), action(MachineAction.RestartLauncher, R.string.action_restart_launcher)),
                    badges = badges,
                )
            else ->
                MachineUiState(
                    text(R.string.status_running), Tone.Running, gameSubtitle(s, env),
                    primary = action(MachineAction.OpenWindow, R.string.action_open_window),
                    secondary = listOf(action(MachineAction.CurvedScreen, R.string.action_curved_screen), switchAction, action(MachineAction.ExitGameMode, R.string.action_exit_game_mode), action(MachineAction.RestartLauncher, R.string.action_restart_launcher)),
                    badges = badges,
                )
        }
    }

    private fun gameSubtitle(s: CoreSnapshot, env: UiEnv): UiText {
        val game = s.game
        if (!game.offlineProof) return tagline(MachineId.GameMode)
        val seconds = if (game.offlineSinceMs > 0 && env.nowMs > 0) (env.nowMs - game.offlineSinceMs).coerceAtLeast(0) / 1000 else 0
        return text(R.string.hint_offline_for, seconds / 60, seconds % 60)
    }

    private fun alpine(s: CoreSnapshot): MachineUiState {
        val vm = s.stage3.vm
        val tagline = tagline(MachineId.AlpineVm)
        val badges =
            if (vm.seams.isEmpty()) emptyList()
            else listOf(MachineBadge(text(R.string.badge_checks, vm.seamsOk, vm.seams.size), if (vm.seamsOk == vm.seams.size) Tone.Running else Tone.Attention))
        return when {
            !linuxRunning(s) ->
                MachineUiState(
                    text(R.string.status_needs_linux), Tone.Idle, text(R.string.hint_vm_needs_linux),
                    primary = action(MachineAction.StartVm, R.string.action_start, enabled = false),
                    secondary = listOf(action(MachineAction.ViewUbuntu, R.string.action_view_ubuntu)), badges = badges,
                )
            vm.missing.isNotEmpty() ->
                MachineUiState(text(R.string.status_setup_required), Tone.Attention, text(R.string.hint_setup_required), primary = action(MachineAction.StartVm, R.string.action_start, enabled = false), badges = badges)
            !vm.enabled -> MachineUiState(text(R.string.status_stopped), Tone.Idle, tagline, primary = action(MachineAction.StartVm, R.string.action_start), badges = badges)
            vm.state != "Running" -> {
                val failed = vm.state == "Failed"
                MachineUiState(
                    if (failed) text(R.string.status_error) else text(R.string.status_starting),
                    if (failed) Tone.Error else Tone.Busy,
                    detail(vm.detail, R.string.hint_starting),
                    busy = !failed,
                    secondary = listOf(action(MachineAction.StopVm, R.string.action_stop)),
                    notice = if (failed && vm.detail.isNotEmpty()) UiText.Plain(vm.detail) else null,
                    badges = badges,
                )
            }
            else -> {
                val boot = vm.bootMs
                val subtitle =
                    when {
                        vm.guestOs.isNotEmpty() && boot != null -> text(R.string.hint_vm_running_boot, vm.guestOs, "%.1f".format(boot / 1000.0))
                        vm.guestOs.isNotEmpty() -> UiText.Plain(vm.guestOs)
                        else -> tagline
                    }
                MachineUiState(
                    text(R.string.status_running), Tone.Running, subtitle,
                    primary = action(MachineAction.StopVm, R.string.action_stop),
                    secondary = listOf(action(MachineAction.RestartVm, R.string.action_restart)),
                    badges = badges,
                )
            }
        }
    }

    private fun detail(value: String, fallback: Int): UiText = if (value.isBlank()) text(fallback) else UiText.Plain(value)
}
