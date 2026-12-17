package com.spatialvbox.app.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.Icon
import com.pico.spatial.ui.design.LocalContentColor
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.SideNavigation
import com.pico.spatial.ui.design.SideNavigationItem
import com.pico.spatial.ui.design.SideNavigationItemDefaults
import com.pico.spatial.ui.design.SideNavigationSection
import com.pico.spatial.ui.design.Text
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.components.IconTile
import com.spatialvbox.app.ui.components.PrimaryButton
import com.spatialvbox.app.ui.components.StatusDot
import com.spatialvbox.app.ui.model.Labels
import com.spatialvbox.app.ui.model.MachineId
import com.spatialvbox.app.ui.model.MachineModel
import com.spatialvbox.app.ui.model.UiEnv
import com.spatialvbox.app.ui.nav.DevPage
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.nav.WizardStep
import com.spatialvbox.app.ui.nav.categoriesOf
import com.spatialvbox.app.ui.theme.Dimens
import com.spatialvbox.app.ui.theme.MachineColors
import com.spatialvbox.app.ui.theme.UiIcons
import com.spatialvbox.app.ui.theme.str
import com.spatialvbox.app.ui.theme.text

/**
 * The window's one navigation column. On machine and app pages it lists the machines; inside
 * a machine's settings it lists the categories instead, so there is never a second switcher.
 */
@Composable
fun SidebarPane(route: Route, snapshot: CoreSnapshot?, env: UiEnv) {
    val modifier = Modifier.width(Dimens.sidebarWidth).fillMaxHeight().background(MachineColors.sidebarTint)
    if (route is Route.Config) SettingsSidebar(route, modifier) else LibrarySidebar(route, snapshot, env, modifier)
}

@Composable
private fun itemColors() =
    SideNavigationItemDefaults.colors(
        selectedContainerColor = MachineColors.accent.copy(alpha = 0.30f),
        selectedContentColor = Color.White,
        unselectedContentColor = PicoTheme.colorScheme.labelPrimary,
    )

@Composable
private fun LibrarySidebar(route: Route, snapshot: CoreSnapshot?, env: UiEnv, modifier: Modifier) {
    SideNavigation(
        modifier = modifier,
        header = {
            Column(Modifier.fillMaxWidth().padding(top = 28.dp, bottom = 20.dp), verticalArrangement = Arrangement.spacedBy(20.dp)) {
                Row(Modifier.padding(start = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Icon(UiIcons.painter(R.drawable.ic_svb_cube), null, Modifier.size(30.dp), tint = PicoTheme.colorScheme.labelPrimary)
                    Text("SpatialVBox", style = PicoTheme.typography.titleLarge, fontWeight = FontWeight.Bold, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1)
                }
                PrimaryButton(str(R.string.action_new_vm), "New Virtual Machine", Modifier.fillMaxWidth(), icon = R.drawable.ic_svb_plus) { UiNav.go(Route.Wizard(WizardStep.Template)) }
            }
        },
    ) {
        SideNavigationSection(title = { Text(str(R.string.nav_machines)) }) {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                MachineId.values().forEach { id ->
                    val (status, tone) = MachineModel.sidebar(id, snapshot, env)
                    val name = MachineModel.name(id).text()
                    val word = status.text()
                    SideNavigationItem(
                        selected = route == Route.Machine(id),
                        colors = itemColors(),
                        contentPadding = PaddingValues(8.dp),
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                        leading = { IconTile(UiIcons.machine(id), MachineColors.of(id), 40.dp) },
                        modifier =
                            Modifier.heightIn(min = 60.dp)
                                .clickable { UiNav.go(Route.Machine(id)) }
                                .semantics(mergeDescendants = true) {
                                    contentDescription = "Machine ${id.name}"
                                    stateDescription = word
                                    role = Role.Tab
                                    selected = route == Route.Machine(id)
                                },
                    ) {
                        Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
                            Text(name, style = PicoTheme.typography.bodyLarge, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                StatusDot(tone)
                                Text(word, style = PicoTheme.typography.labelMedium, color = LocalContentColor.current.copy(alpha = 0.72f), maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }
                    }
                }
            }
        }
        SideNavigationSection(title = { Text(str(R.string.nav_app)) }) {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                NavItem(R.drawable.ic_svb_settings, str(R.string.nav_settings), "App Settings", route is Route.AppSettings, dot = snapshot?.stage3?.avf?.change?.isNotEmpty() == true) { UiNav.go(Route.AppSettings) }
                NavItem(R.drawable.ic_svb_bug, str(R.string.nav_developer), "Developer", route is Route.Developer) { UiNav.go(Route.Developer(DevPage.Runtime)) }
            }
        }
    }
}

@Composable
private fun SettingsSidebar(route: Route.Config, modifier: Modifier) {
    SideNavigation(
        modifier = modifier,
        header = {
            Column(Modifier.fillMaxWidth().padding(top = 22.dp, bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    BarIconButton(R.drawable.ic_svb_arrow_left, "Back to machine") { UiNav.go(Route.Machine(route.id)) }
                    Text(str(R.string.settings_title), style = PicoTheme.typography.titleLarge, fontWeight = FontWeight.Bold, color = PicoTheme.colorScheme.labelPrimary, maxLines = 1)
                }
                Row(Modifier.padding(start = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    IconTile(UiIcons.machine(route.id), MachineColors.of(route.id), 26.dp)
                    Text(MachineModel.name(route.id).text(), style = PicoTheme.typography.bodyMedium, color = PicoTheme.colorScheme.labelSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        },
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            categoriesOf(route.id).forEach { category ->
                NavItem(UiIcons.category(category), Labels.category(category).text(), "Settings ${category.name}", route.category == category) { UiNav.go(Route.Config(route.id, category)) }
            }
        }
        SideNavigationSection(title = { Text(str(R.string.nav_more)) }) {
            NavItem(R.drawable.ic_svb_bug, str(R.string.cat_developer), "Developer", false) { UiNav.go(Route.Developer(DevPage.Runtime)) }
        }
    }
}

@Composable
private fun NavItem(icon: Int, label: String, name: String, selected: Boolean, dot: Boolean = false, onClick: () -> Unit) {
    SideNavigationItem(
        selected = selected,
        colors = itemColors(),
        contentPadding = PaddingValues(8.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        leading = { Box(Modifier.size(32.dp), contentAlignment = Alignment.Center) { Icon(UiIcons.painter(icon), null, Modifier.size(20.dp)) } },
        trailing = { if (dot) Box(Modifier.size(8.dp).background(PicoTheme.colorScheme.alert, CircleShape)) },
        modifier =
            Modifier.heightIn(min = 48.dp).clickable(onClick = onClick).semantics(mergeDescendants = true) {
                contentDescription = name
                role = Role.Tab
                this.selected = selected
            },
    ) {
        // Long names ("Developer & Diagnostics") take a second line instead of being cut.
        Text(label, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
}
