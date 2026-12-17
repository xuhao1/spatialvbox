package com.spatialvbox.app.ui.stage

import com.spatialvbox.app.ui.model.ControlDockEdge
import com.spatialvbox.app.ui.model.StageComfort
import com.spatialvbox.app.ui.model.StageComfortModel
import com.spatialvbox.app.ui.viewport.ViewportPrefs
import kotlinx.coroutines.flow.StateFlow

/**
 * Comfort settings of the curved screen (distance, size, height) and where its control panel
 * docks. Stored with the other presentation preferences; changing them never touches the core
 * and never re-attaches an output, only the screen's mesh and the panel's transform change.
 */
object StageComfortStore {
    val comfort: StateFlow<StageComfort> get() = ViewportPrefs.comfort
    val dockEdge: StateFlow<ControlDockEdge> get() = ViewportPrefs.stageDockEdge

    fun stepRadius(direction: Int) = ViewportPrefs.setComfort(comfort.value.let { it.copy(radius = StageComfortModel.RADIUS.stepped(it.radius, direction)) })

    fun stepArc(direction: Int) = ViewportPrefs.setComfort(comfort.value.let { it.copy(arcLength = StageComfortModel.ARC.stepped(it.arcLength, direction)) })

    fun stepHeight(direction: Int) = ViewportPrefs.setComfort(comfort.value.let { it.copy(centerHeight = StageComfortModel.HEIGHT.stepped(it.centerHeight, direction)) })

    fun cycleDock() = ViewportPrefs.setStageDockEdge(dockEdge.value.next())
}
