package dev.hird.android.ui

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.view.MotionEvent
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicIntegerArray
import java.util.concurrent.atomic.AtomicReferenceArray
import kotlin.math.max

/** JNI delivers a batch on one worker. Only the final draw, placement and
 * gestures run on main. Never modify a bitmap handed to RenderThread. */
internal class DesktopMedia(
    private val count: Int,
    private val floating: Boolean,
    private val clipped: Boolean,
    private val diagnostics: Boolean,
    private val record: (DesktopView, Long, Long, Array<Tile>) -> Unit,
) : DesktopOverlay {
    data class Frame(val bitmap: Bitmap?, val sequence: Long, val timestamp: Long, val ready: Long)
    class Tile {
        var frame: Frame? = null
        val dest = RectF()
        val clip = RectF()
        // Fraction of the visible pane for floating, remote pixels otherwise.
        val placement = RectF()
        var width = 0
        var height = 0
    }

    private val tiles = Array(count) { Tile() }
    private val widths = AtomicIntegerArray(count)
    private fun targetWidth(i: Int) = widths.get(i)
    private val pending = AtomicReferenceArray<Frame>(count)
    private val invalidated = AtomicBoolean()
    private val paint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val label = Paint(Paint.ANTI_ALIAS_FLAG).apply { textAlign = Paint.Align.CENTER }
    private val geometry = FloatArray(16)
    @Volatile private var view: DesktopView? = null
    @Volatile var stopped = false
    var touchSize = 0f
    var panel = 0
    var muted = 0
    var textSize = 0f
    private val paused = Frame(null, 0, 0, 0)
    private val cleared = Frame(null, 0, 0, 0)

    external fun runSource(width: Int, height: Int, fps: Int, streams: Int, script: Boolean, diagnostics: Boolean): Long
    private external fun map(geometry: FloatArray, mode: Int, width: Int, height: Int): Boolean
    private fun active() = !stopped
    private fun clear(i: Int) = pending.set(i, cleared)
    private fun pause(i: Int) = pending.set(i, paused)
    private fun accept(i: Int, width: Int, height: Int, rgba: ByteBuffer, sequence: Long, stamp: Long, ready: Long) {
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        bitmap.setHasAlpha(false)
        rgba.rewind()
        bitmap.copyPixelsFromBuffer(rgba)
        pending.set(i, Frame(bitmap, sequence, stamp, ready))
    }

    private fun publish() {
        val target = view ?: return // first desktop picture will draw pending frames
        if (!stopped && invalidated.compareAndSet(false, true)) target.postInvalidateOnAnimation()
    }

    private fun place(tile: Tile, i: Int, image: Bitmap, w: Float, h: Float) {
        val p = tile.placement
        if (floating) {
            if (p.isEmpty) {
                val x = if (count == 1) .5f else .02f + .49f * (i % 2)
                val y = if (count == 1) .5f else .02f + .49f * (i / 2)
                p.set(x, y, x + .47f, y + .47f)
            }
            geometry[8] = p.left * w
            geometry[9] = p.top * h
            geometry[10] = p.width() * w
            geometry[11] = p.height() * h
        } else {
            // Choose a remote rectangle once. A resize changes the transform,
            // never the desktop coordinates supplied by the source.
            if (p.isEmpty) {
                val side = if (count == 1) 1 else 2
                val x = image.width * (i % side + .05f) / side
                val y = image.height * (i / side + .05f) / side
                p.set(x, y, x + image.width * .9f / side, y + image.height * .9f / side)
            }
            geometry[8] = p.left
            geometry[9] = p.top
            geometry[10] = p.width()
            geometry[11] = p.height()
            geometry[12] = p.left
            geometry[13] = p.top
            geometry[14] = p.width() * .75f
            geometry[15] = p.height()
        }
    }

    override fun draw(view: DesktopView, canvas: Canvas, left: Float, top: Float, scale: Float, image: Bitmap) {
        val start = if (diagnostics) System.nanoTime() else 0
        this.view = view
        invalidated.set(false)
        val w = view.width.toFloat()
        val h = (view.height - view.covered).coerceAtLeast(1).toFloat()
        for (i in tiles.indices) {
            val tile = tiles[i]
            pending.getAndSet(i, null)?.let { next ->
                tile.frame = if (next === cleared) null else next
                next.bitmap?.let { tile.width = it.width; tile.height = it.height }
            }
            tile.dest.setEmpty()
            val frame = tile.frame ?: continue
            val g = geometry
            g[0] = w
            g[1] = h
            g[2] = left
            g[3] = top
            g[4] = image.width * scale
            g[5] = image.height * scale
            g[6] = image.width.toFloat()
            g[7] = image.height.toFloat()
            place(tile, i, image, w, h)
            if (!map(g, if (floating) 0 else if (clipped) 2 else 1, tile.width, tile.height)) continue
            widths.set(i, g[2].toInt())
            tile.dest.set(g[0], g[1], g[0] + g[2], g[1] + g[3])
            tile.clip.set(g[4], g[5], g[4] + g[6], g[5] + g[7])
            canvas.save()
            canvas.clipRect(tile.clip)
            if (frame.bitmap != null) canvas.drawBitmap(frame.bitmap, null, tile.dest, paint)
            else {
                label.color = panel
                canvas.drawRect(tile.dest, label)
                label.color = muted
                label.textSize = textSize
                canvas.drawText("Paused", tile.dest.centerX(), tile.dest.centerY() - (label.ascent() + label.descent()) / 2, label)
            }
            canvas.restore()
        }
        if (diagnostics) record(view, start, System.nanoTime() - start, tiles)
    }

    private var drag: Tile? = null
    private val origin = RectF()
    private var resize = false
    private var x = 0f
    private var y = 0f
    override fun touch(event: MotionEvent): Boolean {
        val view = view ?: return false
        if (!floating) return false
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            drag = tiles.lastOrNull { it.dest.contains(event.x, event.y) }
            val tile = drag ?: return false
            x = event.x
            y = event.y
            origin.set(tile.dest)
            resize = origin.right - x < touchSize && origin.bottom - y < touchSize
        }
        val tile = drag ?: return false
        if (event.actionMasked == MotionEvent.ACTION_MOVE) {
            val w = view.width.toFloat().coerceAtLeast(1f)
            val h = (view.height - view.covered).coerceAtLeast(1).toFloat()
            val dx = event.x - x
            val dy = event.y - y
            val factor = if (resize) max(1 + dx / origin.width(), 1 + dy / origin.height())
                .coerceAtLeast(touchSize * 2 / origin.width()) else 1f
            val width = (origin.width() * factor / w).coerceAtMost(1f)
            val height = (origin.height() * factor / h).coerceAtMost(1f)
            val left = ((origin.left + if (resize) 0f else dx) / w).coerceIn(0f, 1 - width)
            val top = ((origin.top + if (resize) 0f else dy) / h).coerceIn(0f, 1 - height)
            tile.placement.set(left, top, left + width, top + height)
            view.invalidate()
        }
        if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) drag = null
        return true
    }
}
