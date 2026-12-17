package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.nav.ConfigCategory

data class SummaryCard(val category: ConfigCategory, val line1: UiText, val line2: UiText)

/** Two lines per settings category on the machine page (spec 4.5). */
object SummaryModel {
    val ORDER = listOf(ConfigCategory.Display, ConfigCategory.Network, ConfigCategory.Power, ConfigCategory.InputGame, ConfigCategory.Remote, ConfigCategory.Sharing)

    fun cards(s: CoreSnapshot, env: UiEnv): List<SummaryCard> = ORDER.map { card(it, s, env) }

    fun card(category: ConfigCategory, s: CoreSnapshot, env: UiEnv): SummaryCard =
        when (category) {
            ConfigCategory.Display -> {
                val desktop = s.desktop
                val tier = Labels.gpuTierShort(desktop.gpuEffective.ifEmpty { desktop.gpuRequested })
                SummaryCard(
                    category,
                    UiText.Plain("${desktop.resolution} · ${s.stage3.server}"),
                    if (desktop.gpuFellBack) UiText.of(R.string.sum_gpu_fallback, tier) else tier,
                )
            }
            ConfigCategory.Network ->
                SummaryCard(category, Labels.netMode(s.net.mode), UiText.of(R.string.sum_net_rules, s.net.rules.count { it.enabled }, s.net.listeners.count { it.listening }))
            ConfigCategory.Power -> {
                val power = s.power
                val auto =
                    when {
                        power.autoStayAwakeOnPower && power.sshDeferral -> UiText.of(R.string.sum_power_both)
                        power.autoStayAwakeOnPower -> UiText.of(R.string.power_awake_charging)
                        power.sshDeferral -> UiText.of(R.string.power_ssh_delay)
                        else -> UiText.of(R.string.sum_power_none)
                    }
                SummaryCard(category, Labels.powerMode(power.mode), auto)
            }
            ConfigCategory.InputGame -> {
                val pads = s.game.gamepadPads
                SummaryCard(
                    category,
                    if (pads > 0) UiText.of(R.string.res_gamepad_value, pads) else UiText.of(R.string.res_gamepad_none),
                    UiText.of(
                        R.string.sum_input_line,
                        UiText.of(if (env.capturedWindow >= 0) R.string.sum_mouse_locked else R.string.sum_mouse_free),
                        UiText.of(if (s.game.mangohud) R.string.state_on else R.string.state_off),
                    ),
                )
            }
            ConfigCategory.Remote -> {
                val ssh = s.ssh
                SummaryCard(
                    category,
                    if (ssh.running) UiText.of(R.string.sum_ssh_running, ssh.port, ssh.connections.size) else UiText.of(R.string.sum_ssh_stopped),
                    UiText.of(R.string.sum_code_server, UiText.of(if (s.desktop.codeServerEnabled) R.string.state_on else R.string.state_off)),
                )
            }
            ConfigCategory.Sharing ->
                SummaryCard(category, UiText.of(R.string.sum_clipboard), UiText.of(if (s.stage3.textInputActive) R.string.sum_ime_text else R.string.sum_ime_keys))
            ConfigCategory.General -> SummaryCard(category, UiText.Plain(s.runtime.guestOs), UiText.Plain(s.runtime.backend))
        }
}
