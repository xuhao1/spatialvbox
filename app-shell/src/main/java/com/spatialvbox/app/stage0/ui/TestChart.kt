package com.spatialvbox.app.stage0.ui

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Typeface

/**
 * 1920x1080 sharpness chart for the display A/B gate (PSW-04). Everything is drawn 1:1 in buffer
 * pixels and never scaled, so any softness seen in the headset comes from the presentation path.
 *
 * Contents: 12/13/14/16 px monospace code on dark and light themes, 1 px line and checker
 * patterns, single-pixel RGB stripes (chroma subsampling shows up as colour smear), and an sRGB
 * grey ramp with near-black / near-white patches (limited-range video levels crush them).
 */
object TestChart {
    const val WIDTH = 1920
    const val HEIGHT = 1080

    private val codeLines =
        listOf(
            "fn main() { let il1 = [0O, 1lI, |!]; }  // 0O 1lI |! {} [] () <> ;: ,. '\"`",
            "for (int i = 0; i < n; ++i) sum += a[i] * b[i] >> 2;",
            "const url = \"https://127.0.0.1:8022/~user?q=%20#L42\";",
            "if (x != y && !(a <= b || c >= d)) return -1e-9f;",
            "#define MIN(a,b) ((a)<(b)?(a):(b))  /* mmmm WWWW iiii llll */",
            "$ ssh -p 8022 dev@192.168.31.194 'ls -la | grep \"\\.rs$\"'",
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz 0123456789",
            "漢字かな한글 → ≤ ≥ ≠ ± × ÷ λ π ∑ ∂ — CJK and symbols",
        )
    private val darkPalette = intArrayOf(0xFFD4D4D4.toInt(), 0xFF569CD6.toInt(), 0xFFCE9178.toInt(), 0xFF6A9955.toInt())
    private val lightPalette = intArrayOf(0xFF1F1F1F.toInt(), 0xFF0000FF.toInt(), 0xFFA31515.toInt(), 0xFF008000.toInt())

    private val linePaint = Paint().apply { isAntiAlias = false; strokeWidth = 0f }
    private fun textPaint(sizePx: Float, color: Int) =
        Paint().apply {
            isAntiAlias = true
            isSubpixelText = false
            typeface = Typeface.MONOSPACE
            textSize = sizePx
            this.color = color
        }

    /** The static part of the chart, rendered once. */
    val background: Bitmap by lazy {
        Bitmap.createBitmap(WIDTH, HEIGHT, Bitmap.Config.ARGB_8888).also { drawStatic(Canvas(it)) }
    }

    /** Draws one frame: static chart plus the live header and input-event lines. */
    fun drawFrame(canvas: Canvas, header: String, frame: Long, events: List<String>) {
        canvas.drawBitmap(background, 0f, 0f, null)
        canvas.drawText(header, 20f, 36f, textPaint(20f, Color.WHITE))
        // 1 px wide marker that steps 8 px per frame: shows the surface is live and where it tears.
        linePaint.color = Color.YELLOW
        val x = (frame * 8 % WIDTH).toFloat()
        canvas.drawRect(x, 50f, x + 1f, 58f, linePaint)
        val eventPaint = textPaint(12f, 0xFFD4D4D4.toInt())
        events.take(9).forEachIndexed { index, line ->
            canvas.drawText(line.take(68), 1416f, 756f + index * 16f, eventPaint)
        }
    }

    private fun drawStatic(canvas: Canvas) {
        canvas.drawColor(0xFF101010.toInt())
        // Full-frame 1 px border: a missing edge means the buffer is cropped or overscanned.
        linePaint.color = Color.WHITE
        canvas.drawRect(0f, 0f, WIDTH.toFloat(), 1f, linePaint)
        canvas.drawRect(0f, HEIGHT - 1f, WIDTH.toFloat(), HEIGHT.toFloat(), linePaint)
        canvas.drawRect(0f, 0f, 1f, HEIGHT.toFloat(), linePaint)
        canvas.drawRect(WIDTH - 1f, 0f, WIDTH.toFloat(), HEIGHT.toFloat(), linePaint)

        drawCodePanel(canvas, 16, 0xFF1E1E1E.toInt(), darkPalette, 0xFF808080.toInt())
        drawCodePanel(canvas, 976, Color.WHITE, lightPalette, 0xFF606060.toInt())
        drawPatterns(canvas)
        drawRamp(canvas)
    }

    private fun drawCodePanel(canvas: Canvas, left: Int, backgroundColor: Int, palette: IntArray, labelColor: Int) {
        linePaint.color = backgroundColor
        canvas.drawRect(left.toFloat(), 64f, left + 928f, 704f, linePaint)
        var y = 84f
        val label = textPaint(11f, labelColor)
        for ((size, lineCount) in listOf(12f to 8, 13f to 8, 14f to 6, 16f to 5)) {
            canvas.drawText("${size.toInt()} px monospace", left + 12f, y, label)
            y += 6f
            val lineHeight = (size * 1.35f).toInt().toFloat()
            repeat(lineCount) { index ->
                y += lineHeight
                canvas.drawText(codeLines[index], left + 12f, y, textPaint(size, palette[index % palette.size]))
            }
            y += 22f
        }
    }

    private fun drawPatterns(canvas: Canvas) {
        val top = 740
        val size = 144
        val label = textPaint(11f, 0xFFB0B0B0.toInt())
        val patterns: List<Pair<String, (Int, Int) -> Int>> =
            listOf(
                "1px vertical" to { x, _ -> if (x % 2 == 0) Color.WHITE else Color.BLACK },
                "1px horizontal" to { _, y -> if (y % 2 == 0) Color.WHITE else Color.BLACK },
                "1px checker" to { x, y -> if ((x + y) % 2 == 0) Color.WHITE else Color.BLACK },
                "2px vertical" to { x, _ -> if (x / 2 % 2 == 0) Color.WHITE else Color.BLACK },
                "1px grid /8 on black" to { x, y -> if (x % 8 == 0 || y % 8 == 0) Color.WHITE else Color.BLACK },
                "1px grid /8 on white" to { x, y -> if (x % 8 == 0 || y % 8 == 0) Color.BLACK else Color.WHITE },
                "1px diagonal /6" to { x, y -> if ((x + y) % 6 == 0) Color.WHITE else Color.BLACK },
                "1px R,G,B columns" to { x, _ -> intArrayOf(Color.RED, Color.GREEN, Color.BLUE)[x % 3] },
            )
        patterns.forEachIndexed { index, (name, pixel) ->
            val left = 16 + index * (size + 30)
            val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
            for (y in 0 until size) for (x in 0 until size) bitmap.setPixel(x, y, pixel(x, y))
            canvas.drawBitmap(bitmap, left.toFloat(), top.toFloat(), null)
            canvas.drawText(name, left.toFloat(), top - 8f, label)
        }
        canvas.drawText("input events (newest first)", 1416f, top - 8f, label)
    }

    private fun drawRamp(canvas: Canvas) {
        val label = textPaint(10f, 0xFFB0B0B0.toInt())
        // 33 discrete sRGB code values.
        val steps = (0..31).map { it * 8 } + 255
        val stepWidth = 58
        steps.forEachIndexed { index, value ->
            linePaint.color = Color.rgb(value, value, value)
            val left = 3f + index * stepWidth
            canvas.drawRect(left, 912f, left + stepWidth, 962f, linePaint)
            canvas.drawText(value.toString(), left + 4f, 908f, label)
        }
        // Continuous 0..255 gradient across the full width.
        for (x in 0 until WIDTH) {
            val value = Math.round(x * 255f / (WIDTH - 1))
            linePaint.color = Color.rgb(value, value, value)
            canvas.drawRect(x.toFloat(), 968f, x + 1f, 996f, linePaint)
        }
        // Near-black on black and near-white on white: both must stay distinguishable (full range).
        linePaint.color = Color.BLACK
        canvas.drawRect(16f, 1004f, 16f + 9 * 44f, 1040f, linePaint)
        linePaint.color = Color.WHITE
        canvas.drawRect(440f, 1004f, 440f + 9 * 44f, 1040f, linePaint)
        for (i in 0 until 9) {
            val dark = i * 2
            linePaint.color = Color.rgb(dark, dark, dark)
            canvas.drawRect(20f + i * 44f, 1008f, 56f + i * 44f, 1036f, linePaint)
            canvas.drawText(dark.toString(), 22f + i * 44f, 1056f, label)
            val bright = 239 + i * 2
            linePaint.color = Color.rgb(bright, bright, bright)
            canvas.drawRect(444f + i * 44f, 1008f, 480f + i * 44f, 1036f, linePaint)
            canvas.drawText(bright.toString(), 446f + i * 44f, 1056f, label)
        }
        val bars = intArrayOf(Color.RED, Color.GREEN, Color.BLUE, Color.CYAN, Color.MAGENTA, Color.YELLOW, Color.WHITE, 0xFF808080.toInt())
        bars.forEachIndexed { index, color ->
            linePaint.color = color
            canvas.drawRect(880f + index * 64f, 1004f, 940f + index * 64f, 1040f, linePaint)
        }
        canvas.drawText("sRGB primaries / secondaries / white / 50% grey", 880f, 1056f, label)
        canvas.drawText("grey ramp: 33 steps, continuous 0-255, near-black 0-16, near-white 239-255", 1416f, 1056f, label)
    }
}
