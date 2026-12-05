package dev.yaac.android.ui.transcript

import kotlin.math.roundToInt

/** Fixed-pitch P591 geometry, using the shared rail metrics in local pixels. */
internal data class TimelineGeometry(
    val height: Float,
    val inset: Float,
    val pitch: Float,
    val band: Float,
    val capacity: Int,
) {
    private val firstY = (height - pitch * (capacity - 1)) / 2f

    fun yOf(slot: Int): Float = firstY + slot * pitch
    fun containsMark(y: Float): Boolean =
        y >= yOf(0) - pitch / 2 && y <= yOf(capacity - 1) + pitch / 2

    fun slotAt(y: Float): Int = ((y - firstY) / pitch).roundToInt().coerceIn(0, capacity - 1)

    fun edgeAt(y: Float): TimelineEdge? = when {
        band <= 0f -> null
        y < inset + band -> TimelineEdge.Earlier
        y >= height - inset - band -> TimelineEdge.Later
        else -> null
    }
}

internal enum class TimelineEdge { Earlier, Later }

internal data class TimelineAnchor(val id: String, val index: Int)

internal data class TimelineEntry(
    val id: String,
    val rowId: String,
    val title: String,
    val stamp: String?,
    val boundary: Boolean,
)

internal class TimelineIndex(val entries: List<TimelineEntry>) {
    private val ids = entries.mapIndexed { i, entry -> entry.id to i }.toMap()
    val loadedRows = entries.mapIndexed { i, entry -> entry.rowId to i }.toMap()
    private val promptCounts = IntArray(entries.size + 1).apply {
        entries.forEachIndexed { i, entry -> this[i + 1] = this[i] + if (entry.boundary) 0 else 1 }
    }

    operator fun get(id: String): TimelineEntry? = ids[id]?.let(entries::get)
    fun anchorAt(i: Int) = TimelineAnchor(entries[i].id, i)
    fun position(anchor: TimelineAnchor?): Int = anchor?.let { ids[it.id] ?: it.index } ?: 0
    fun adjacentPrompt(cursor: String?, visible: Int, later: Boolean): TimelineEntry? {
        val current = cursor?.let(ids::get) ?: visible
        val candidates = if (later) current + 1 until entries.size else current - 1 downTo 0
        return candidates.firstOrNull { !entries[it].boundary }?.let(entries::get)
    }

    fun countPrompts(start: Int, end: Int): Int = promptCounts[end] - promptCounts[start]
}

internal object TimelineModel {
    const val HOLD_MS = 500L

    fun geometry(
        count: Int, height: Float, inset: Float, pitch: Float, pageBand: Float,
    ): TimelineGeometry? {
        val usable = height - 2 * inset
        if (count == 0 || usable <= 0f) return null
        val band = if (count * pitch > usable) minOf(pageBand, usable / 3f) else 0f
        val capacity = ((usable - 2 * band) / pitch).toInt().coerceIn(1, count)
        return TimelineGeometry(height, inset, pitch, band, capacity)
    }

    /** Match core's follow mode: retain the start until the visible prompt span needs a shift. */
    fun follow(
        count: Int, capacity: Int, previous: Int?, visible: IntRange?,
        atStart: Boolean, atEnd: Boolean,
    ): Int {
        val lastStart = count - capacity
        val preferred = when {
            atEnd -> lastStart
            atStart -> 0
            previous != null -> previous
            visible != null -> visible.first - (capacity - (visible.last - visible.first + 1)).coerceAtLeast(0) / 2
            else -> 0
        }
        if (visible == null) return preferred.coerceIn(0, lastStart)
        val high = minOf(visible.first, lastStart)
        val low = (visible.last + 1 - capacity).coerceIn(0, high)
        return preferred.coerceIn(low, high)
    }

    fun page(start: Int, count: Int, capacity: Int, edge: TimelineEdge): Int = when (edge) {
        TimelineEdge.Earlier -> (start - capacity).coerceAtLeast(0)
        TimelineEdge.Later -> (start + capacity).coerceAtMost(count - capacity)
    }
}

/** Move the filled jump pill above a protected request when room permits. */
internal fun jumpPillTop(viewportHeight: Int, pillHeight: Int, protectedRows: List<IntRange>, gap: Int): Int {
    val desired = (viewportHeight - pillHeight).coerceAtLeast(0)
    var top = desired
    for (row in protectedRows.sortedByDescending { it.first }) {
        if (row.first < top + pillHeight && row.last >= top) {
            val above = row.first - pillHeight - gap
            // A viewport occupied entirely by a tall card still needs a jump route.
            if (above < 0) return desired
            top = above
        }
    }
    return top
}
