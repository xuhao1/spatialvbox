package com.spatialvbox.app.desktop

import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.sin
import kotlin.math.sqrt
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class StageLayoutTest {
    private val main = StageLayout.mainArc(1920, 1080)

    @Test
    fun primaryScreenKeepsTheDesktopAspectAndFacesTheUser() {
        assertEquals(StageLayout.MAIN_ARC_M * 9f / 16f, main.height, 1e-4f)
        assertEquals(0f, main.centerAngle, 0f)
        // 2.4 m of arc at 1.6 m is 86 degrees: wide, and still inside the comfortable field.
        assertEquals(85.9f, main.degrees, 0.1f)
        assertEquals(22.3f, StageLayout.pixelsPerDegree(1920, main), 0.1f)
    }

    @Test
    fun everyVertexIsOnTheCylinderAndItsNormalPointsAtTheAxis() {
        val geometry = StageLayout.curved(main)
        assertEquals((StageLayout.SEGMENTS + 1) * 2, geometry.vertexCount)
        assertEquals(StageLayout.SEGMENTS * 6, geometry.indices.size)
        for (vertex in 0 until geometry.vertexCount) {
            val x = geometry.positions[vertex * 3]
            val y = geometry.positions[vertex * 3 + 1]
            val z = geometry.positions[vertex * 3 + 2]
            assertEquals(StageLayout.RADIUS_M, sqrt(x * x + z * z), 1e-4f)
            assertTrue(z < 0f)
            assertTrue(abs(y - StageLayout.CENTER_HEIGHT_M) <= main.height / 2f + 1e-4f)
            // Normal = -position / R in the horizontal plane.
            assertEquals(-x / StageLayout.RADIUS_M, geometry.normals[vertex * 3], 1e-4f)
            assertEquals(-z / StageLayout.RADIUS_M, geometry.normals[vertex * 3 + 2], 1e-4f)
        }
    }

    @Test
    fun trianglesAreCounterClockwiseSeenFromTheUser() {
        val geometry = StageLayout.curved(main, segments = 4)
        for (triangle in 0 until geometry.indices.size / 3) {
            val (a, b, c) = (0..2).map { geometry.indices[triangle * 3 + it] }
            fun p(i: Int, axis: Int) = geometry.positions[i * 3 + axis]
            val ux = p(b, 0) - p(a, 0); val uy = p(b, 1) - p(a, 1); val uz = p(b, 2) - p(a, 2)
            val vx = p(c, 0) - p(a, 0); val vy = p(c, 1) - p(a, 1); val vz = p(c, 2) - p(a, 2)
            // Face normal (u x v) must point the same way as the vertex normal: at the user.
            val nx = uy * vz - uz * vy
            val nz = ux * vy - uy * vx
            assertTrue(nx * geometry.normals[a * 3] + nz * geometry.normals[a * 3 + 2] > 0f)
        }
    }

    @Test
    fun imageIsUprightForEitherTextureConvention() {
        // Vertex 0 is bottom-left, vertex 1 top-left; the last two are bottom-right, top-right.
        val topZero = StageLayout.curved(main, segments = 2, topV = 0f)
        assertEquals(1f, topZero.uvs[1], 0f)
        assertEquals(0f, topZero.uvs[3], 0f)
        assertEquals(0f, topZero.uvs[0], 0f)
        assertEquals(1f, topZero.uvs[topZero.uvs.size - 2], 0f)
        val topOne = StageLayout.curved(main, segments = 2, topV = 1f)
        assertEquals(0f, topOne.uvs[1], 0f)
        assertEquals(1f, topOne.uvs[3], 0f)
        val mirrored = StageLayout.curved(main, segments = 2, rightU = 0f)
        assertEquals(1f, mirrored.uvs[0], 0f)
    }

    @Test
    fun aPointOnTheScreenMapsToItsPixel() {
        val geometry = StageLayout.curved(main, segments = 2)
        fun pixel(vertex: Int) = StageLayout.toPixel(geometry.positions[vertex * 3], geometry.positions[vertex * 3 + 1], geometry.positions[vertex * 3 + 2], main, 1920, 1080)
        assertEquals(0 to 1079, pixel(0)) // bottom-left
        assertEquals(0 to 0, pixel(1)) // top-left
        assertEquals(960 to 0, pixel(3)) // top-centre
        assertEquals(1919 to 1079, pixel(4)) // bottom-right
        // Straight ahead, a millimetre below the screen's centre, is the middle of the desktop.
        assertEquals(960 to 540, StageLayout.toPixel(0f, StageLayout.CENTER_HEIGHT_M - 0.001f, -StageLayout.RADIUS_M, main, 1920, 1080))
        // Beside or above the screen there is no pixel.
        assertNull(StageLayout.toPixel(StageLayout.RADIUS_M, StageLayout.CENTER_HEIGHT_M, 0f, main, 1920, 1080))
        assertNull(StageLayout.toPixel(0f, StageLayout.CENTER_HEIGHT_M + 1.2f, -StageLayout.RADIUS_M, main, 1920, 1080))
    }

    @Test
    fun sideScreensSitBesideThePrimaryOneWithoutOverlap() {
        val right = StageLayout.sideArc(1, main, 800, 600)
        val left = StageLayout.sideArc(-1, main, 800, 600)
        assertEquals(-right.centerAngle, left.centerAngle, 1e-6f)
        val gap = right.centerAngle - right.halfAngle - main.halfAngle
        assertEquals(StageLayout.GAP_M / StageLayout.RADIUS_M, gap, 1e-5f)
        assertEquals(800f / 600f, right.arcLength / right.height, 1e-4f)
        assertTrue(right.arcLength <= StageLayout.SIDE_ARC_M + 1e-5f)
        // A tall window is limited by height instead of by width.
        val tall = StageLayout.sideArc(1, main, 400, 1200)
        assertEquals(StageLayout.SIDE_HEIGHT_M, tall.height, 1e-5f)
        assertEquals(400f / 1200f, tall.arcLength / tall.height, 1e-4f)
        // Primary plus both side screens stay well inside a half circle.
        assertTrue(right.centerAngle + right.halfAngle < Math.toRadians(100.0))
        assertNotNull(StageLayout.toPixel(StageLayout.RADIUS_M * kotlin.math.sin(right.centerAngle), StageLayout.CENTER_HEIGHT_M, -StageLayout.RADIUS_M * kotlin.math.cos(right.centerAngle), right, 800, 600))
    }

    @Test
    fun horizontalYawCancelsHeadPitchAndRoll() {
        fun mul(a: FloatArray, b: FloatArray) =
            floatArrayOf(
                a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
                a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
                a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
                a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
            )
        fun axis(ax: Float, ay: Float, az: Float, deg: Double): FloatArray {
            val half = Math.toRadians(deg) / 2.0
            val s = sin(half).toFloat()
            return floatArrayOf(ax * s, ay * s, az * s, cos(half).toFloat())
        }
        fun yawDeg(q: FloatArray) = Math.toDegrees(StageLayout.horizontalYaw(q[0], q[1], q[2], q[3]).toDouble()).toFloat()

        assertEquals(0f, yawDeg(floatArrayOf(0f, 0f, 0f, 1f)), 1e-3f)
        assertEquals(90f, yawDeg(axis(0f, 1f, 0f, 90.0)), 1e-3f)
        assertEquals(-90f, yawDeg(axis(0f, 1f, 0f, -90.0)), 1e-3f)
        assertEquals(180f, abs(yawDeg(axis(0f, 1f, 0f, 180.0))), 1e-3f)
        // Looking down 35° or up 25° with head tilt keeps the screen upright facing straight ahead.
        assertEquals(0f, yawDeg(mul(axis(1f, 0f, 0f, -35.0), axis(0f, 0f, 1f, 15.0))), 1e-3f)
        assertEquals(0f, yawDeg(mul(axis(1f, 0f, 0f, 25.0), axis(0f, 0f, 1f, -20.0))), 1e-3f)
        // Combined yaw (-40° right), pitch (-30° down), roll (+20°): horizontal yaw stays -40°.
        val combined = mul(mul(axis(0f, 1f, 0f, -40.0), axis(1f, 0f, 0f, -30.0)), axis(0f, 0f, 1f, 20.0))
        assertEquals(-40f, yawDeg(combined), 1e-2f)
        // Looking straight up or straight down does not produce NaN and keeps facing direction.
        val downYaw = yawDeg(mul(axis(0f, 1f, 0f, 30.0), axis(1f, 0f, 0f, -90.0)))
        assertEquals(30f, downYaw, 1e-2f)
        val upYaw = yawDeg(mul(axis(0f, 1f, 0f, -60.0), axis(1f, 0f, 0f, 90.0)))
        assertEquals(-60f, upYaw, 1e-2f)
    }

    @Test
    fun cursorPoseSitsJustInFrontOfTheCurvedScreenAndMatchesToPixel() {
        val center = StageLayout.cursorPose(960f, 540f, 1920, 1080, main, liftMeters = 0.004f)
        assertEquals(0f, center.x, 1e-4f)
        assertEquals(StageLayout.CENTER_HEIGHT_M, center.y, 1e-4f)
        assertEquals(-(StageLayout.RADIUS_M - 0.004f), center.z, 1e-4f)
        assertEquals(0f, center.yawRad, 1e-4f)

        val right = StageLayout.cursorPose(1920f, 0f, 1920, 1080, main, liftMeters = 0.004f)
        assertEquals(StageLayout.RADIUS_M - 0.004f, sqrt(right.x * right.x + right.z * right.z), 1e-4f)
        assertEquals(-main.halfAngle, right.yawRad, 1e-4f)
        assertEquals(StageLayout.CENTER_HEIGHT_M + main.height / 2f, right.y, 1e-4f)
        assertEquals(1919 to 0, StageLayout.toPixel(right.x, right.y, right.z, main, 1920, 1080))
    }
}
