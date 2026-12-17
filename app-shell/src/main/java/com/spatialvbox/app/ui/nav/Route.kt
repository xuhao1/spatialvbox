package com.spatialvbox.app.ui.nav

import com.spatialvbox.app.ui.model.MachineId

enum class ConfigCategory { General, Display, Network, Power, Remote, InputGame, Sharing }

enum class WizardStep { Template, Hardware, Network, Review }

enum class DevPage { Runtime, Display, Power, Network, Ssh, Avf, Vm, ClassicPanel, Stage0 }

/** Where the manager window is. A navigation position, never a copy of a setting. */
sealed interface Route {
    data class Machine(val id: MachineId) : Route

    data class Config(val id: MachineId, val category: ConfigCategory) : Route

    data class Wizard(val step: WizardStep) : Route

    data object AppSettings : Route

    data class Developer(val page: DevPage) : Route

    companion object {
        /**
         * Parses `machine:Ubuntu`, `config:GameMode:Display`, `wizard:Review`, `settings`,
         * `dev:ClassicPanel` (used by the manager launcher and by debug tooling). Unknown text
         * gives null.
         */
        fun parse(text: String): Route? {
            val parts = text.trim().split(':')
            fun <T : Enum<T>> pick(values: Array<T>, index: Int): T? = parts.getOrNull(index)?.let { name -> values.firstOrNull { it.name.equals(name, ignoreCase = true) } }
            return when (parts[0].lowercase()) {
                "machine" -> pick(MachineId.values(), 1)?.let(::Machine)
                "config" -> pick(MachineId.values(), 1)?.let { id -> pick(ConfigCategory.values(), 2)?.let { Config(id, it) } }
                "wizard" -> Wizard(pick(WizardStep.values(), 1) ?: WizardStep.Template)
                "settings" -> AppSettings
                "dev" -> Developer(pick(DevPage.values(), 1) ?: DevPage.Runtime)
                else -> null
            }
        }
    }
}

/** Categories a machine's settings sidebar lists (spec 6). */
fun categoriesOf(id: MachineId): List<ConfigCategory> =
    when (id) {
        MachineId.AlpineVm -> ConfigCategory.values().filter { it != ConfigCategory.InputGame }
        else -> ConfigCategory.values().toList()
    }
