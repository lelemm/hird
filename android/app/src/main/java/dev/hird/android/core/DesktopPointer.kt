package dev.hird.android.core

import android.graphics.Bitmap
import java.util.Base64
import kotlinx.serialization.json.JsonElement

/** A position object represents one update. Reusing it on a shape change keeps
 * Compose from reapplying an old position over more recent local input. */
internal class DesktopPosition(val x: Int, val y: Int)
internal class DesktopShape(
    val bitmap: Bitmap? = null, val hotX: Int = 0, val hotY: Int = 0, val hidden: Boolean = false,
)
internal class DesktopPointer(val stream: Long, val position: DesktopPosition?, val shape: DesktopShape?) {
    fun mergedWith(previous: DesktopPointer?): DesktopPointer {
        if (previous?.stream != stream) return this
        return DesktopPointer(stream, position ?: previous.position, shape ?: previous.shape)
    }

    companion object {
        /** Called on the frame thread, independently of the picture buffer. */
        fun decode(value: JsonElement?): DesktopPointer? {
            val stream = value["stream"].long ?: return null
            val point = value["position"].list
            val position = if (point.size == 2) DesktopPosition(point[0].int ?: return null, point[1].int ?: return null) else null
            val shape = value["shape"].obj?.let {
                when (it["kind"].str) {
                    "hidden" -> DesktopShape(hidden = true)
                    "bitmap" -> bitmap(it) ?: DesktopShape()
                    else -> DesktopShape()
                }
            }
            return DesktopPointer(stream, position, shape)
        }

        private fun bitmap(shape: JsonElement): DesktopShape? {
            val w = shape["width"].int ?: return null
            val h = shape["height"].int ?: return null
            if (w !in 1..384 || h !in 1..384) return null
            val hot = shape["hotspot"].list
            val x = hot.getOrNull(0).int ?: return null
            val y = hot.getOrNull(1).int ?: return null
            if (x !in 0 until w || y !in 0 until h) return null
            val rgba = runCatching { Base64.getDecoder().decode(shape["rgba"].str) }.getOrNull() ?: return null
            if (rgba.size != w * h * 4) return null
            fun channel(i: Int) = rgba[i].toInt() and 255
            // createBitmap takes straight ARGB and premultiplies for Canvas.
            val colors = IntArray(w * h) { i ->
                val j = i * 4
                (channel(j + 3) shl 24) or (channel(j) shl 16) or (channel(j + 1) shl 8) or channel(j + 2)
            }
            return DesktopShape(Bitmap.createBitmap(colors, w, h, Bitmap.Config.ARGB_8888), x, y)
        }
    }
}
