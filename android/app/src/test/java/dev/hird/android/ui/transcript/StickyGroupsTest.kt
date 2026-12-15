package dev.hird.android.ui.transcript

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import dev.hird.android.ui.groupTurnDiffs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StickyGroupsTest {
    private fun row(json: String): JsonObject = Json.parseToJsonElement(json).jsonObject

    @Test
    fun openTranscriptGroups_finds_worked_nested_run_and_standalone_run() {
        val rows = listOf(
            row("""{"id":"u1","kind":"user"}"""),
            row("""{"id":"~worked:t1","kind":"worked","groupOpen":true}"""),
            row("""{"id":"~run:c1","kind":"activity","groupOpen":true,"workedGroup":"~worked:t1"}"""),
            row("""{"id":"c1","kind":"tool","foldRun":"~run:c1","workedGroup":"~worked:t1"}"""),
            row("""{"id":"c2","kind":"tool","foldRun":"~run:c1","workedGroup":"~worked:t1"}"""),
            row("""{"id":"a1","kind":"agent"}"""),
            row("""{"id":"~run:s1","kind":"activity","groupOpen":true}"""),
            row("""{"id":"s1","kind":"tool","foldRun":"~run:s1"}"""),
            row("""{"id":"s2","kind":"tool","foldRun":"~run:s1"}"""),
            row("""{"id":"~run:closed","kind":"activity","groupOpen":false}"""),
            row("""{"id":"~changes:t1","kind":"changes","turnId":"t1","groupOpen":true}"""),
            row("""{"id":"f1","kind":"file","turnId":"t1","activityToggle":{"id":"toggleFile:0"}}"""),
            row("""{"id":"f2","kind":"file","turnId":"t1","activityToggle":{"id":"toggleFile:1"}}"""),
        )
        assertEquals(
            listOf(
                OpenTranscriptGroup(header = 1, end = 4, depth = 0),
                OpenTranscriptGroup(header = 2, end = 4, depth = 1),
                OpenTranscriptGroup(header = 6, end = 8, depth = 0),
                OpenTranscriptGroup(header = 10, end = 12, depth = 0),
            ),
            openTranscriptGroups(rows),
        )
    }

    @Test
    fun stickyOverlaySlots_pins_stacks_and_pushes_off_with_body_end() {
        val groups = listOf(
            OpenTranscriptGroup(header = 1, end = 5, depth = 0),
            OpenTranscriptGroup(header = 2, end = 4, depth = 1),
        )
        val heights = mapOf(1 to 40, 2 to 40)

        // Header still below viewport top: nothing sticky.
        assertTrue(
            stickyOverlaySlots(
                groups = groups,
                firstVisibleIndex = 1,
                visibleItems = listOf(VisibleItemSpan(1, offset = 0, size = 40)),
                beforeContentPadding = 8,
                measuredHeightPx = heights::get,
                defaultHeightPx = 40,
            ).isEmpty(),
        )

        // Deep inside nested group: both headers pinned (outer at 0, inner at 40).
        assertEquals(
            listOf(
                StickyOverlaySlot(header = 1, depth = 0, topPx = 0, clipTopPx = 0),
                StickyOverlaySlot(header = 2, depth = 1, topPx = 40, clipTopPx = 40),
            ),
            stickyOverlaySlots(
                groups = groups,
                firstVisibleIndex = 3,
                visibleItems = listOf(
                    VisibleItemSpan(3, offset = -10, size = 60),
                    VisibleItemSpan(4, offset = 50, size = 200),
                ),
                beforeContentPadding = 0,
                measuredHeightPx = heights::get,
                defaultHeightPx = 40,
            ),
        )

        // Inner body nearing end (bottom = 65 < 40 + 40): inner tucks up under outer (topPx = 25, clipTopPx = 40).
        assertEquals(
            listOf(
                StickyOverlaySlot(header = 1, depth = 0, topPx = 0, clipTopPx = 0),
                StickyOverlaySlot(header = 2, depth = 1, topPx = 25, clipTopPx = 40),
            ),
            stickyOverlaySlots(
                groups = groups,
                firstVisibleIndex = 4,
                visibleItems = listOf(
                    VisibleItemSpan(4, offset = -35, size = 100),
                    VisibleItemSpan(5, offset = 65, size = 200),
                ),
                beforeContentPadding = 0,
                measuredHeightPx = heights::get,
                defaultHeightPx = 40,
            ),
        )

        // Outer body nearing end (bottom = 18 < 40): inner gone, outer slides out (topPx = -22).
        assertEquals(
            listOf(
                StickyOverlaySlot(header = 1, depth = 0, topPx = -22, clipTopPx = 0),
            ),
            stickyOverlaySlots(
                groups = groups,
                firstVisibleIndex = 5,
                visibleItems = listOf(
                    VisibleItemSpan(5, offset = -82, size = 100),
                ),
                beforeContentPadding = 0,
                measuredHeightPx = heights::get,
                defaultHeightPx = 40,
            ),
        )

        // Past outer body: nothing sticky.
        assertTrue(
            stickyOverlaySlots(
                groups = groups,
                firstVisibleIndex = 6,
                visibleItems = listOf(VisibleItemSpan(6, offset = 0, size = 100)),
                beforeContentPadding = 0,
                measuredHeightPx = heights::get,
                defaultHeightPx = 40,
            ).isEmpty(),
        )
    }

    @Test
    fun worked_group_ends_before_its_turn_changes_after_diffs_move_under_them() {
        // As projected: the turn's diffs sit among its work and carry its workedGroup.
        val projected = listOf(
            row("""{"id":"u1","kind":"user","turnId":"t1"}"""),
            row("""{"id":"~worked:t1","kind":"worked","turnId":"t1","groupOpen":true}"""),
            row("""{"id":"~run:c1","kind":"activity","turnId":"t1","groupOpen":true,"workedGroup":"~worked:t1"}"""),
            row("""{"id":"c1","kind":"tool","turnId":"t1","foldRun":"~run:c1","workedGroup":"~worked:t1"}"""),
            row("""{"id":"f1","kind":"file","turnId":"t1","foldRun":"~run:c1","workedGroup":"~worked:t1","activityToggle":{"id":"toggleFile:0"}}"""),
            row("""{"id":"c2","kind":"tool","turnId":"t1","workedGroup":"~worked:t1"}"""),
            row("""{"id":"a1","kind":"agent","turnId":"t1"}"""),
            row("""{"id":"~changes:t1","kind":"changes","turnId":"t1","groupOpen":true}"""),
        )
        val rows = groupTurnDiffs(projected)
        assertEquals(listOf("u1", "~worked:t1", "~run:c1", "c1", "c2", "a1", "~changes:t1", "f1"), rows.map { it["id"].toString().trim('"') })
        assertFalse(rows[7].containsKey("workedGroup"))
        assertEquals(
            listOf(
                OpenTranscriptGroup(header = 1, end = 4, depth = 0),
                OpenTranscriptGroup(header = 2, end = 3, depth = 1),
                OpenTranscriptGroup(header = 6, end = 7, depth = 0),
            ),
            openTranscriptGroups(rows),
        )
    }

    @Test
    fun stickyHeaderRow_pins_a_failed_turn_without_its_error() {
        val failed = row("""{"id":"~worked:t1","kind":"worked","groupOpen":true,"groupError":"Turn failed\nline 2"}""")
        assertFalse(stickyHeaderRow(failed).containsKey("groupError"))
        assertEquals("~worked:t1", stickyHeaderRow(failed)["id"].toString().trim('"'))
        val plain = row("""{"id":"~run:c1","kind":"activity","groupOpen":true}""")
        assertTrue(stickyHeaderRow(plain) === plain)
    }
}
