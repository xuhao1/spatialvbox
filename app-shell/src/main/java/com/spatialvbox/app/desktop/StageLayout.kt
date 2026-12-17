package com.spatialvbox.app.desktop

import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.sin

/**
 * Pure geometry of the Full Space "curved multi-screen" mode (unit-tested on the JVM).
 *
 * Every screen is a piece of one vertical cylinder around the user. Coordinates are those of the
 * scene's root entity, which is put at the user's head when the Stage opens and levelled to the
 * horizon: +X right, +Y up, -Z the direction the user was facing. A point of the cylinder at
 * angle `a` (0 = straight ahead, positive to the right) is `(R sin a, y, -R cos a)`. All screens
 * are at the same distance from the eyes, which is what makes a wide desktop readable to its
 * edges, and at the same height whether the user sits or stands.
 */
object StageLayout {
    /** Distance from the user to every screen, in metres. */
    const val RADIUS_M = 1.6f
    /** Height of the screens' centre relative to the eyes, in metres: slightly below eye level. */
    const val CENTER_HEIGHT_M = -0.08f
    /** Arc length of the primary screen, in metres (86 degrees at [RADIUS_M]). */
    const val MAIN_ARC_M = 2.4f
    /** Largest arc length and height of a side screen, in metres. */
    const val SIDE_ARC_M = 1.1f
    const val SIDE_HEIGHT_M = 1.2f
    /** Gap between neighbouring screens along the arc, in metres. */
    const val GAP_M = 0.08f
    /** Quads along the arc. At 86 degrees one quad spans 1.8 degrees: no visible facets. */
    const val SEGMENTS = 48
    /** At most this many side screens (one on each side). */
    const val MAX_SIDE_SCREENS = 2

    /** One screen: where it is on the cylinder and how tall it is. Angles in radians. */
    data class Arc(val centerAngle: Float, val arcLength: Float, val height: Float, val radius: Float = RADIUS_M, val centerHeight: Float = CENTER_HEIGHT_M) {
        val halfAngle: Float get() = arcLength / radius / 2f
        val degrees: Float get() = Math.toDegrees((arcLength / radius).toDouble()).toFloat()
    }

    /** The primary screen: straight ahead, [MAIN_ARC_M] wide, as tall as the desktop's aspect asks. */
    fun mainArc(desktopWidth: Int, desktopHeight: Int): Arc =
        Arc(0f, MAIN_ARC_M, MAIN_ARC_M * desktopHeight.coerceAtLeast(1) / desktopWidth.coerceAtLeast(1))

    /**
     * A side screen next to the primary one. `side` is -1 for the left and +1 for the right.
     * The window keeps its aspect and fits into [SIDE_ARC_M] x [SIDE_HEIGHT_M].
     */
    fun sideArc(side: Int, main: Arc, windowWidth: Int, windowHeight: Int): Arc {
        val aspect = windowWidth.coerceAtLeast(1).toFloat() / windowHeight.coerceAtLeast(1)
        var arc = SIDE_ARC_M
        var height = arc / aspect
        if (height > SIDE_HEIGHT_M) {
            height = SIDE_HEIGHT_M
            arc = height * aspect
        }
        val center = main.halfAngle + GAP_M / main.radius + arc / main.radius / 2f
        return Arc(if (side < 0) -center else center, arc, height, main.radius, main.centerHeight)
    }

    /** Vertex data of a curved screen: `positions` and `normals` are xyz triples, `uvs` are pairs. */
    class Geometry(val positions: FloatArray, val normals: FloatArray, val uvs: FloatArray, val indices: IntArray) {
        val vertexCount: Int get() = positions.size / 3
    }

    /**
     * Builds the screen as two rows of vertices along the arc. The image's left edge is at the
     * smaller angle. `topV` is the texture coordinate of the image's top row (0 or 1, whichever
     * the engine's own plane uses) and `rightU` that of its right column. Triangles are counter-
     * clockwise seen from the cylinder's axis, so the front face is the one the user looks at.
     */
    fun curved(arc: Arc, segments: Int = SEGMENTS, topV: Float = 0f, rightU: Float = 1f): Geometry {
        val columns = segments.coerceAtLeast(1) + 1
        val positions = FloatArray(columns * 2 * 3)
        val normals = FloatArray(columns * 2 * 3)
        val uvs = FloatArray(columns * 2 * 2)
        val bottom = arc.centerHeight - arc.height / 2f
        val top = arc.centerHeight + arc.height / 2f
        for (column in 0 until columns) {
            val fraction = column.toFloat() / (columns - 1)
            val angle = arc.centerAngle - arc.halfAngle + fraction * 2f * arc.halfAngle
            val x = arc.radius * sin(angle)
            val z = -arc.radius * cos(angle)
            val u = if (rightU >= 0.5f) fraction else 1f - fraction
            for (row in 0..1) {
                val vertex = column * 2 + row
                positions[vertex * 3] = x
                positions[vertex * 3 + 1] = if (row == 0) bottom else top
                positions[vertex * 3 + 2] = z
                // Towards the axis: the surface faces the user.
                normals[vertex * 3] = -sin(angle)
                normals[vertex * 3 + 1] = 0f
                normals[vertex * 3 + 2] = cos(angle)
                uvs[vertex * 2] = u
                uvs[vertex * 2 + 1] = if (row == 0) 1f - topV else topV
            }
        }
        val indices = IntArray((columns - 1) * 6)
        for (column in 0 until columns - 1) {
            val bottomLeft = column * 2
            val topLeft = bottomLeft + 1
            val bottomRight = bottomLeft + 2
            val topRight = bottomLeft + 3
            val at = column * 6
            indices[at] = bottomLeft
            indices[at + 1] = bottomRight
            indices[at + 2] = topRight
            indices[at + 3] = bottomLeft
            indices[at + 4] = topRight
            indices[at + 5] = topLeft
        }
        return Geometry(positions, normals, uvs, indices)
    }

    /**
     * Maps a point in the root entity's space (metres) to a pixel of the screen on `arc` showing a
     * `width` x `height` image, or null when the point is beside the screen. Used for pointer
     * input: a ray hit on the curved surface becomes a desktop position.
     */
    fun toPixel(x: Float, y: Float, z: Float, arc: Arc, width: Int, height: Int): Pair<Int, Int>? {
        if (width <= 0 || height <= 0 || arc.arcLength <= 0f || arc.height <= 0f) return null
        val angle = atan2(x, -z)
        val u = (angle - (arc.centerAngle - arc.halfAngle)) / (2f * arc.halfAngle)
        val v = (arc.centerHeight + arc.height / 2f - y) / arc.height
        // A little slack: the hit point of a ray on a faceted surface is not exactly on the arc.
        if (u < -0.01f || u > 1.01f || v < -0.01f || v > 1.01f) return null
        return (u * width).toInt().coerceIn(0, width - 1) to (v * height).toInt().coerceIn(0, height - 1)
    }

    /** Pose of a 3D cursor sprite floating in front of a screen in the root entity's space. */
    data class CursorPose(val x: Float, val y: Float, val z: Float, val yawRad: Float)

    /**
     * Maps a desktop pixel `(desktopX, desktopY)` (with optional pixel offset from hot-spot to
     * cursor-bitmap centre) to a 3D pose [liftMeters] in front of [arc], tangent to the cylinder
     * (or flat plane when [flat] is true) and facing the viewer.
     */
    fun cursorPose(
        desktopX: Float,
        desktopY: Float,
        desktopWidth: Int,
        desktopHeight: Int,
        arc: Arc,
        centerOffsetPxX: Float = 0f,
        centerOffsetPxY: Float = 0f,
        liftMeters: Float = 0.004f,
        flat: Boolean = false,
    ): CursorPose {
        val w = desktopWidth.coerceAtLeast(1).toFloat()
        val h = desktopHeight.coerceAtLeast(1).toFloat()
        val u = ((desktopX + centerOffsetPxX) / w).coerceIn(-0.05f, 1.05f)
        val v = ((desktopY + centerOffsetPxY) / h).coerceIn(-0.05f, 1.05f)
        val y = arc.centerHeight + (0.5f - v) * arc.height
        if (flat) {
            val chord = 2f * arc.radius * sin(arc.halfAngle)
            val localX = (u - 0.5f) * chord
            val cx = arc.radius * sin(arc.centerAngle)
            val cz = -arc.radius * cos(arc.centerAngle)
            val cosC = cos(arc.centerAngle)
            val sinC = sin(arc.centerAngle)
            val x = cx + localX * cosC - liftMeters * sinC
            val z = cz + localX * sinC + liftMeters * cosC
            return CursorPose(x, y, z, -arc.centerAngle)
        }
        val angle = arc.centerAngle - arc.halfAngle + u * (2f * arc.halfAngle)
        val r = (arc.radius - liftMeters).coerceAtLeast(0.1f)
        return CursorPose(r * sin(angle), y, -r * cos(angle), -angle)
    }

    /** Buffer pixels per degree of the primary screen (legibility figure for the report). */
    fun pixelsPerDegree(desktopWidth: Int, arc: Arc): Float = if (arc.degrees <= 0f) 0f else desktopWidth / arc.degrees

    /**
     * Horizontal yaw (radians around +Y, 0 = -Z forward, positive = left) of a right-handed unit
     * quaternion `(qx, qy, qz, qw)`. Cancels head pitch and roll so the screen cylinder stays
     * upright; when looking nearly straight up or down, falls back to the head's up vector on XZ.
     */
    fun horizontalYaw(qx: Float, qy: Float, qz: Float, qw: Float): Float {
        // Forward (0, 0, -1) rotated by q.
        val fx = -2f * (qx * qz + qw * qy)
        val fy = 2f * (qw * qx - qy * qz)
        val fz = -(1f - 2f * (qx * qx + qy * qy))
        if (fx * fx + fz * fz >= 1e-4f) return atan2(-fx, -fz)
        // Looking nearly straight up/down: project +/-Y onto the horizontal plane.
        val sign = if (fy > 0f) -1f else 1f
        val ux = sign * 2f * (qx * qy - qw * qz)
        val uz = sign * 2f * (qy * qz + qw * qx)
        return if (ux * ux + uz * uz >= 1e-4f) atan2(-ux, -uz) else 0f
    }
}
