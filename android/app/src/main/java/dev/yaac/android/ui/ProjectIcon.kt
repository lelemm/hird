package dev.yaac.android.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.platform.LocalDensity
import dev.yaac.android.core.get
import dev.yaac.android.core.text
import dev.yaac.android.core.int
import dev.yaac.android.core.obj
import dev.yaac.android.core.objects
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** The fixed icon slot never changes shape as the hub's bounded variant arrives. Decorative
 * beside the project name. The PNG is keyed by its contents, not by the project name. */
@Composable
internal fun ProjectIcon(icon: JsonElement?, size: Dp, send: (String, Any?) -> Unit) {
    val name = icon["name"].text ?: return
    val edge = projectIconEdge(size.value, LocalDensity.current.density)
    val png = icon["variants"][edge.toString()].text
    val id = icon["id"].text
    val revision = icon["revision"].text
    val hub = icon["hub"].text
    LaunchedEffect(hub, id, revision, edge, png) {
        if (png == null && id != null && revision != null) {
            send("projectIcon.visible", mapOf("hub" to hub, "project" to id, "edge" to edge, "revision" to revision))
        }
    }
    val bitmap = remember(png) { decodePng(png) }
    val c = LocalYaac.current
    Box(Modifier.size(size), contentAlignment = Alignment.Center) {
        if (bitmap != null) {
            Image(bitmap, null, Modifier.size(size), contentScale = ContentScale.Fit)
        } else {
            Box(Modifier.size(size).clip(RoundedCornerShape(3.dp)).background(c.rule), contentAlignment = Alignment.Center) {
                T(icon["monogram"].text ?: name, LocalType.current.small.copy(fontSize = (size.value * .64f).sp), c.muted, maxLines = 1)
            }
        }
    }
}


/** Candidate at the four placement sizes, on both standard light and dark grounds. */
@Composable
internal fun ProjectIconPreviews(previews: List<JsonObject>) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        T("Preview", LocalType.current.small, LocalYaac.current.muted)
        val bitmaps = remember(previews) { previews.map { decodePng(it["png"].text) to (it["edge"].int ?: 0) } }
        for ((label, ground) in listOf("Dark" to Color(0xFF252525), "Light" to Color(0xFFF0F0F0))) {
            Row(Modifier.clip(RoundedCornerShape(8.dp)).background(ground).padding(12.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                for ((bitmap, edge) in bitmaps) {
                    if (bitmap != null && edge in listOf(12,16,20,32)) {
                        Image(bitmap, "$label preview, $edge dp", Modifier.size(edge.dp), contentScale = ContentScale.Fit)
                    }
                }
            }
        }
    }
}

/** Variant ceiling: at least the rendered pixel edge, but never a large original. */
internal fun projectIconEdge(slotDp: Float, density: Float): Int {
    val pixels = slotDp * density
    return listOf(12,16,20,24,32,40,48,64,128).firstOrNull { it >= pixels } ?: 128
}


/** Only the controller's explicit modal projection may open the icon dialog. */
internal fun projectIconDialog(settings: JsonElement?): JsonObject? = settings["projectIconDialog"].obj
internal fun projectIconBrowserEntries(dialog: JsonElement?): List<JsonObject> = dialog["browserEntries"].objects
