package com.spatialvbox.app.ui.model

import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot

/** A guest component that still has to be installed from a computer, with the script that does it. */
data class PrepareItem(val name: UiText, val script: String)

/** The "Setup Required" checklist of each machine (spec 4.3). Empty when nothing is missing. */
object PrepareModel {
    const val STAGE2_GUEST = "tools/stage2/provision-guest.sh"
    const val STAGE2_CODE = "tools/stage2/install-code-server.sh"
    const val STAGE3_GUEST = "tools/stage3/provision-guest.sh"
    const val STAGE3_VM = "tools/stage3/provision-vm.sh"
    const val STAGE4_GUEST = "tools/stage4/provision-guest.sh"
    const val STAGE4_STEAM = "tools/stage4/install-steam.sh"
    const val STAGE4_BIGPICTURE = "tools/stage4/install-bigpicture.sh"

    private fun item(name: Int, script: String) = PrepareItem(UiText.of(name), script)

    fun items(id: MachineId, s: CoreSnapshot): List<PrepareItem> =
        when (id) {
            MachineId.Ubuntu -> desktop(s)
            MachineId.GameMode -> game(s)
            MachineId.AlpineVm -> vm(s)
        }

    fun desktop(s: CoreSnapshot): List<PrepareItem> {
        // Nothing can be checked before the guest itself exists.
        if (s.runtime.guestState == "NotInstalled" || s.runtime.guestState == "Installing") return emptyList()
        val desktop = s.desktop
        return buildList {
            if (!desktop.xInstalled) add(item(R.string.prep_x_server, STAGE2_GUEST))
            if (!desktop.sessionInstalled) add(item(R.string.prep_session, STAGE2_GUEST))
            if (!desktop.codeServerInstalled) add(item(R.string.prep_code_server, STAGE2_CODE))
            if (s.stage3.server == "Wayland" && !s.stage3.xwaylandInstalled) add(item(R.string.prep_xwayland, STAGE3_GUEST))
            if (s.stage3.audioEnabled && !s.stage3.pulseInstalled) add(item(R.string.prep_pulse, STAGE3_GUEST))
        }
    }

    fun game(s: CoreSnapshot): List<PrepareItem> {
        if (s.runtime.guestState == "NotInstalled" || s.runtime.guestState == "Installing") return emptyList()
        val installed = s.game.installed
        return buildList {
            if (!installed.gameSession) add(item(R.string.prep_game_session, STAGE4_GUEST))
            if (!installed.gamepadShim) add(item(R.string.prep_gamepad, STAGE4_GUEST))
            if (s.game.launcher != "Command") {
                if (!installed.fex) add(item(R.string.prep_fex, STAGE4_GUEST))
                if (!installed.bigPicture && !installed.steam) add(item(R.string.prep_big_picture, STAGE4_BIGPICTURE))
                if (!installed.proton) add(item(R.string.prep_proton, STAGE4_GUEST))
            }
            if (!installed.mangohud) add(item(R.string.prep_mangohud, STAGE4_GUEST))
        }
    }

    fun vm(s: CoreSnapshot): List<PrepareItem> = if (s.stage3.vm.missing.isEmpty()) emptyList() else listOf(PrepareItem(UiText.Plain(s.stage3.vm.missing), STAGE3_VM))
}
