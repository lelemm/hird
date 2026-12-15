package dev.hird.android.ui.transcript

import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.serialization.json.JsonObject

/**
 * One open collapsible message grouper in the projected Android transcript:
 * - depth 0: an open turn work summary (`kind == "worked"`) or a standalone open activity/script
 *   group (`id` starting with `"~run:"`).
 * - depth 1: an open activity/script group nested inside an open turn work summary.
 */
internal data class OpenTranscriptGroup(
    val header: Int,
    val end: Int,
    val depth: Int,
)

/** Minimal layout info for one visible LazyColumn item, for pure unit testing. */
internal data class VisibleItemSpan(
    val index: Int,
    val offset: Int,
    val size: Int,
)

/** One sticky group header to draw in the transcript's top overlay. */
internal data class StickyOverlaySlot(
    val header: Int,
    val depth: Int,
    /** Top edge relative to the transcript viewport top (may be negative while sliding out). */
    val topPx: Int,
    /** Clip top relative to the transcript viewport top (0 for depth 0, outer bottom for depth 1). */
    val clipTopPx: Int,
)

/** Find every open collapsible message grouper and its inclusive end row index. */
internal fun openTranscriptGroups(rows: List<JsonObject>): List<OpenTranscriptGroup> {
    val out = mutableListOf<OpenTranscriptGroup>()
    var workedEnd = -1
    for (i in rows.indices) {
        if (workedEnd in 0 until i) workedEnd = -1
        val row = rows[i]
        if (!row["groupOpen"].flag()) continue
        val id = row["id"].str
        when {
            row["kind"].str == "worked" -> {
                var end = -1
                for (j in rows.lastIndex downTo i + 1) {
                    if (rows[j]["workedGroup"].text == id) {
                        end = j
                        break
                    }
                }
                if (end > i) {
                    out += OpenTranscriptGroup(header = i, end = end, depth = 0)
                    workedEnd = end
                }
            }
            id.startsWith("~run:") -> {
                // A run's lines follow its header without a gap.
                var end = i
                while (end + 1 < rows.size && rows[end + 1]["foldRun"].text == id) end++
                if (end > i) {
                    val depth = if (workedEnd >= end && row["workedGroup"].text != null) 1 else 0
                    out += OpenTranscriptGroup(header = i, end = end, depth = depth)
                }
            }
            row["kind"].str == "changes" -> {
                val turnId = row["turnId"].text
                if (turnId != null) {
                    var end = i
                    while (end + 1 < rows.size &&
                        rows[end + 1]["turnId"].text == turnId &&
                        rows[end + 1]["activityToggle"]["id"].str.startsWith("toggleFile:")
                    ) {
                        end++
                    }
                    if (end > i) {
                        out += OpenTranscriptGroup(header = i, end = end, depth = 0)
                    }
                }
            }
        }
    }
    return out
}

/**
 * Compute up to two sticky overlay headers (depth 0 outer, depth 1 inner) for the current scroll
 * state. Coordinates are in pixels relative to the top edge of the LazyColumn viewport.
 */
internal fun stickyOverlaySlots(
    groups: List<OpenTranscriptGroup>,
    firstVisibleIndex: Int,
    visibleItems: List<VisibleItemSpan>,
    beforeContentPadding: Int,
    measuredHeightPx: (Int) -> Int?,
    defaultHeightPx: Int,
): List<StickyOverlaySlot> {
    if (groups.isEmpty() || visibleItems.isEmpty()) return emptyList()
    val byIndex = HashMap<Int, VisibleItemSpan>(visibleItems.size * 2)
    for (item in visibleItems) byIndex[item.index] = item

    fun itemTop(index: Int): Int? = byIndex[index]?.let { it.offset + beforeContentPadding }
    fun itemBottom(index: Int): Int? = byIndex[index]?.let { it.offset + it.size + beforeContentPadding }
    fun scrolledAbove(index: Int, edge: Int): Boolean {
        val top = itemTop(index)
        return if (top != null) top < edge else index < firstVisibleIndex
    }
    fun bodyBottom(end: Int): Int {
        if (end < firstVisibleIndex) return Int.MIN_VALUE / 2
        return itemBottom(end) ?: (Int.MAX_VALUE / 2)
    }
    fun heightOf(header: Int): Int =
        measuredHeightPx(header) ?: byIndex[header]?.size ?: defaultHeightPx.coerceAtLeast(1)

    val outer = groups.firstOrNull { g ->
        g.depth == 0 && scrolledAbove(g.header, 0) && bodyBottom(g.end) > 0
    } ?: return emptyList()

    val h0 = heightOf(outer.header)
    val b0 = bodyBottom(outer.end)
    val y0 = minOf(0, b0 - h0)
    val slot1 = y0 + h0
    val result = mutableListOf(
        StickyOverlaySlot(header = outer.header, depth = 0, topPx = y0, clipTopPx = 0),
    )

    val inner = groups.firstOrNull { g ->
        g.depth == 1 && g.header > outer.header && g.end <= outer.end &&
            scrolledAbove(g.header, slot1) && bodyBottom(g.end) > slot1
    }
    if (inner != null) {
        val h1 = heightOf(inner.header)
        val b1 = bodyBottom(inner.end)
        val y1 = minOf(slot1, b1 - h1)
        result += StickyOverlaySlot(header = inner.header, depth = 1, topPx = y1, clipTopPx = maxOf(0, slot1))
    }
    return result
}

/** The row drawn in the sticky overlay: the header line only, without a failed turn's error. */
internal fun stickyHeaderRow(row: JsonObject): JsonObject =
    if (row.containsKey("groupError")) JsonObject(row - "groupError") else row
