package com.spatialvbox.app.ui.actions

import android.content.Context
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.control.GameActions
import com.spatialvbox.app.ui.model.MachineAction
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.nav.DevPage
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.nav.WizardStep

/** Runs a machine page's button. Every branch is an existing operation or an existing UI-side call. */
object MachineActions {
    /** The command "Copy SSH Command" puts on the clipboard: the USB-bridge alias of `~/.ssh/config`. */
    const val SSH_COMMAND = "ssh spatialvbox-usb"

    fun perform(context: Context, action: MachineAction, snapshot: CoreSnapshot?, onCopySsh: () -> Unit = {}) {
        val app = context.applicationContext
        when (action) {
            MachineAction.Install, MachineAction.Retry, MachineAction.StartHeadless -> RuntimeActions.start()
            MachineAction.StartDesktop ->
                if (snapshot != null && snapshot.runtime.guestState == "Running") {
                    DisplayActions.startDesktop(app, snapshot)
                } else {
                    // Linux first; the desktop is switched on once the start was accepted.
                    RuntimeActions.start { if (it.optBoolean("ok") && snapshot != null) DisplayActions.startDesktop(app, snapshot.copy(desktop = snapshot.desktop.copy(enabled = false))) }
                }
            MachineAction.OpenWindow -> snapshot?.let { DisplayActions.openWindow(app, it.desktop.width, it.desktop.height) }
            MachineAction.RunInBackground -> DisplayActions.hideWindow(app)
            MachineAction.StopDesktop -> DisplayActions.stopDesktop(app)
            MachineAction.StopLinux -> RuntimeActions.stop()
            MachineAction.CurvedScreen -> DisplayActions.enterStage(app)
            MachineAction.ExitCurvedScreen -> DisplayActions.leaveStage(app)
            MachineAction.OpenCodeServer -> snapshot?.let { DisplayActions.openCodeServer(app, it) }
            MachineAction.CopySsh -> onCopySsh()
            MachineAction.OpenWizard -> UiNav.go(Route.Wizard(WizardStep.Template))
            MachineAction.OpenDeveloper -> UiNav.go(Route.Developer(DevPage.Runtime))
            MachineAction.ViewGameMode -> UiNav.go(Route.Machine(MachineId.GameMode))
            MachineAction.ViewUbuntu -> UiNav.go(Route.Machine(MachineId.Ubuntu))
            MachineAction.LaunchGameMode -> Core.local { GameActions.launch(app) }
            MachineAction.StartAndLaunchGameMode -> RuntimeActions.start { if (it.optBoolean("ok")) GameActions.launch(app) }
            MachineAction.LaunchBigPicture -> Core.local { GameActions.launchBigPicture(app) }
            MachineAction.StartAndLaunchBigPicture -> RuntimeActions.start { if (it.optBoolean("ok")) GameActions.launchBigPicture(app) }
            MachineAction.LaunchCyberpunk -> Core.local { GameActions.launchCyberpunk2077(app) }
            MachineAction.StartAndLaunchCyberpunk -> RuntimeActions.start { if (it.optBoolean("ok")) GameActions.launchCyberpunk2077(app) }
            MachineAction.ExitGameMode -> Core.local { GameActions.leave(app) }
            MachineAction.RestartLauncher -> DisplayActions.restartSession()
            MachineAction.StartVm -> VmActions.set("enabled", true)
            MachineAction.StopVm -> VmActions.set("enabled", false)
            MachineAction.RestartVm -> VmActions.restart()
        }
    }
}
