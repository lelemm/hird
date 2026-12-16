package dev.hird.android.ui

import android.graphics.ComposeShader
import android.graphics.LinearGradient
import android.graphics.Matrix
import android.graphics.PorterDuff
import android.graphics.RadialGradient
import android.graphics.Shader
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.ShaderBrush
import dev.hird.android.core.double
import dev.hird.android.core.get
import dev.hird.android.core.list
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonElement

/**
 * A harness logo's own multi-colour paint (the controller's `logoPaints`, sent once with the
 * design metrics; AGY's gradient): layers filled in order inside the logo's path, each a
 * gradient in the logo's view-box coordinates, faded by the alpha of an optional mask gradient.
 */
class LogoPaint(private val layers: List<Pair<Gradient, Gradient?>>) {
    class Gradient(private val radial: Boolean, private val geometry: FloatArray, private val offsets: FloatArray, private val colors: IntArray) {
        fun shader(): Shader =
            if (radial) {
                val (cx, cy, rx, ry) = geometry.toList()
                // A unit circle at the centre, scaled about it into the ellipse.
                RadialGradient(cx, cy, 1f, colors, offsets, Shader.TileMode.CLAMP).apply {
                    setLocalMatrix(Matrix().apply { setScale(rx.coerceAtLeast(1e-3f), ry.coerceAtLeast(1e-3f), cx, cy) })
                }
            } else {
                val (x1, y1, x2, y2) = geometry.toList()
                LinearGradient(x1, y1, x2, y2, colors, offsets, Shader.TileMode.CLAMP)
            }
    }

    /** One brush per layer, in drawing order. */
    val brushes: List<ShaderBrush> by lazy {
        layers.map { (color, mask) ->
            val shader = if (mask == null) color.shader() else ComposeShader(color.shader(), mask.shader(), PorterDuff.Mode.DST_IN)
            object : ShaderBrush() {
                override fun createShader(size: Size): Shader = shader
            }
        }
    }

    companion object {
        /** `[{ "d": path, "layers": [{ "color": gradient, "mask"?: gradient }] }]` → path → paint. */
        fun table(json: JsonElement?): Map<String, LogoPaint> = json.list.mapNotNull { entry ->
            val d = entry["d"].text ?: return@mapNotNull null
            val layers = entry["layers"].list.mapNotNull { layer ->
                val color = gradient(layer["color"]) ?: return@mapNotNull null
                color to gradient(layer["mask"])
            }
            if (layers.isEmpty()) null else d to LogoPaint(layers)
        }.toMap()

        private fun gradient(json: JsonElement?): Gradient? {
            val radial = json["radial"] != null
            val geometry = (json["radial"] ?: json["linear"]).list.mapNotNull { it.double?.toFloat() }
            if (geometry.size != 4) return null
            val stops = json["stops"].list.mapNotNull { stop ->
                val t = stop.list.getOrNull(0).double?.toFloat() ?: return@mapNotNull null
                val c = runCatching { android.graphics.Color.parseColor(stop.list.getOrNull(1).text) }.getOrNull() ?: return@mapNotNull null
                t to c
            }
            if (stops.isEmpty()) return null
            // Android wants two stops at least; a single one is a flat colour.
            val padded = if (stops.size == 1) listOf(0f to stops[0].second, 1f to stops[0].second) else stops
            return Gradient(radial, geometry.toFloatArray(), padded.map { it.first }.toFloatArray(), padded.map { it.second }.toIntArray())
        }
    }
}
