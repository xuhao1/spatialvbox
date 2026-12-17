package com.spatialvbox.app.ui.screens.developer

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.pico.spatial.ui.design.SegmentControl
import com.pico.spatial.ui.design.SegmentItem
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TitleBar
import com.spatialvbox.app.R
import com.spatialvbox.app.control.CoreSnapshot
import com.spatialvbox.app.ui.nav.DevPage
import com.spatialvbox.app.ui.nav.Route
import com.spatialvbox.app.ui.nav.UiNav
import com.spatialvbox.app.ui.theme.str

private val METRIC_PAGES = listOf(DevPage.Runtime, DevPage.Display, DevPage.Power, DevPage.Network, DevPage.Ssh, DevPage.Avf, DevPage.Vm)

/**
 * Developer & Diagnostics: the one place where raw counters and internal terms are shown.
 * "Metrics" regroups the evidence by topic; "Classic Panel" is the previous control panel,
 * embedded unchanged (tooling's `panel_tab` lands there); "Stage 0 Probes" is the gate harness.
 */
@Composable
fun DeveloperScreen(page: DevPage, snapshot: CoreSnapshot?) {
    val metrics = page in METRIC_PAGES
    Column(Modifier.fillMaxSize()) {
        TitleBar(modifier = Modifier.fillMaxWidth(), title = { Text(str(R.string.cat_developer), fontWeight = FontWeight.Bold, maxLines = 1) })
        Column(Modifier.fillMaxWidth().padding(horizontal = 32.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            SegmentControl {
                SegmentItem(selected = metrics, onClick = { UiNav.go(Route.Developer(DevPage.Runtime)) }, title = { Text(str(R.string.dev_metrics)) })
                SegmentItem(selected = page == DevPage.ClassicPanel, onClick = { UiNav.go(Route.Developer(DevPage.ClassicPanel)) }, title = { Text(str(R.string.dev_classic)) })
                SegmentItem(selected = page == DevPage.Stage0, onClick = { UiNav.go(Route.Developer(DevPage.Stage0)) }, title = { Text(str(R.string.dev_stage0)) })
            }
            if (metrics) {
                SegmentControl {
                    METRIC_PAGES.forEach { item ->
                        SegmentItem(selected = page == item, onClick = { UiNav.go(Route.Developer(item)) }, title = { Text(metricLabel(item), maxLines = 1) })
                    }
                }
            }
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            when (page) {
                DevPage.ClassicPanel -> ClassicPanelPage()
                DevPage.Stage0 -> Stage0Page()
                else -> {
                    val scroll = rememberScrollState()
                    val requested by UiNav.scroll.collectAsState()
                    LaunchedEffect(requested, page) { if (requested >= 0) scroll.scrollTo(requested) }
                    Column(Modifier.fillMaxSize().verticalScroll(scroll).padding(start = 32.dp, end = 32.dp, top = 16.dp, bottom = 32.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        if (snapshot != null) MetricsPage(page, snapshot)
                    }
                }
            }
        }
    }
}

@Composable
private fun metricLabel(page: DevPage): String =
    when (page) {
        DevPage.Runtime -> str(R.string.dev_runtime)
        DevPage.Display -> str(R.string.dev_display)
        DevPage.Power -> str(R.string.dev_power)
        DevPage.Network -> str(R.string.dev_network)
        DevPage.Ssh -> "SSH"
        DevPage.Avf -> "AVF"
        else -> str(R.string.dev_vm)
    }
