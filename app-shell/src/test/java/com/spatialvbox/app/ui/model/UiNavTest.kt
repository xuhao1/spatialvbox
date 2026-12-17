package com.spatialvbox.app.ui.model

import com.spatialvbox.app.ui.nav.ConfigCategory
import com.spatialvbox.app.ui.nav.DevPage
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.nav.WizardStep
import com.spatialvbox.app.ui.nav.categoriesOf
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class UiNavTest {
    @Test
    fun theEightClassicTabNamesLandOnTheClassicPanel() {
        val tabs = listOf("Overview", "Power", "Network", "Ssh", "Desktop", "Game", "System", "Diagnostics")
        assertEquals(tabs, UiNav.LEGACY_TABS)
        for (tab in tabs) {
            assertEquals(tab, Route.Developer(DevPage.ClassicPanel), UiNav.legacyRoute(tab))
            assertEquals(tab, Route.Developer(DevPage.ClassicPanel), UiNav.legacyRoute(tab.lowercase()))
        }
    }

    @Test
    fun unknownOrEmptyTabNamesDoNotNavigate() {
        assertNull(UiNav.legacyRoute(""))
        assertNull(UiNav.legacyRoute("Settings"))
    }

    @Test
    fun routesParseFromText() {
        assertEquals(Route.Machine(MachineId.GameMode), Route.parse("machine:GameMode"))
        assertEquals(Route.Config(MachineId.Ubuntu, ConfigCategory.Display), Route.parse("config:ubuntu:display"))
        assertEquals(Route.Wizard(WizardStep.Review), Route.parse("wizard:Review"))
        assertEquals(Route.Wizard(WizardStep.Template), Route.parse("wizard"))
        assertEquals(Route.AppSettings, Route.parse(" settings "))
        assertEquals(Route.Developer(DevPage.ClassicPanel), Route.parse("dev:ClassicPanel"))
        assertEquals(Route.Developer(DevPage.Runtime), Route.parse("dev"))
        assertNull(Route.parse("machine:Windows"))
        assertNull(Route.parse("config:Ubuntu"))
        assertNull(Route.parse("nowhere"))
    }

    @Test
    fun navigationRemembersTheLastMachine() {
        UiNav.go(Route.Config(MachineId.AlpineVm, ConfigCategory.Remote))
        UiNav.remember(UiNav.route.value)
        UiNav.remember(Route.AppSettings)
        assertEquals(MachineId.AlpineVm, UiNav.lastMachine)
        UiNav.go(Route.Machine(MachineId.Ubuntu))
        UiNav.remember(UiNav.route.value)
        assertEquals(MachineId.Ubuntu, UiNav.lastMachine)
    }

    @Test
    fun theVirtualMachineHasNoInputAndGameCategory() {
        assertEquals(ConfigCategory.values().toList(), categoriesOf(MachineId.Ubuntu))
        assertEquals(ConfigCategory.values().toList(), categoriesOf(MachineId.GameMode))
        assertFalse(ConfigCategory.InputGame in categoriesOf(MachineId.AlpineVm))
        assertTrue(ConfigCategory.Remote in categoriesOf(MachineId.AlpineVm))
    }
}
