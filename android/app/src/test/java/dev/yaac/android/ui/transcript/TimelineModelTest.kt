package dev.yaac.android.ui.transcript

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TimelineModelTest {
    @Test
    fun floatingJumpKeepsClearOfAnApprovalWhenTheViewportHasRoom() {
        assertEquals(452, jumpPillTop(500, 48, emptyList(), gap = 4))
        assertEquals(308, jumpPillTop(500, 48, listOf(360..499), gap = 4))
        assertEquals(148, jumpPillTop(500, 48, listOf(200..340, 360..499), gap = 4))
        assertEquals(452, jumpPillTop(500, 48, listOf(0..499), gap = 4))
    }

    @Test
    fun accessibilityNavigationAdvancesEvenWhenTheViewportCannotScrollFarther() {
        val index = TimelineIndex(listOf(
            TimelineEntry("first", "first", "", null, false),
            TimelineEntry("boundary", "boundary", "", null, true),
            TimelineEntry("second", "second", "", null, false),
            TimelineEntry("third", "third", "", null, false),
        ))
        val second = index.adjacentPrompt(null, visible = 0, later = true)
        assertEquals("second", second?.id)
        val third = index.adjacentPrompt(second?.id, visible = 0, later = true)
        assertEquals("third", third?.id)
        assertEquals(null, index.adjacentPrompt(third?.id, visible = 0, later = true))
        assertEquals("second", index.adjacentPrompt(third?.id, visible = 0, later = false)?.id)
    }

    @Test fun short_chats_are_centered_at_the_shared_pitch() {
        val track = TimelineModel.geometry(5, 400f, 28f, 12f, 32f)!!
        assertEquals(5, track.capacity)
        assertEquals(176f, track.yOf(0), 0f)
        assertEquals(12f, track.yOf(1) - track.yOf(0), 0f)
        assertEquals(224f, track.yOf(4), 0f)
        assertEquals(0, track.slotAt(20f))
        assertEquals(4, track.slotAt(380f))
        assertNull(track.edgeAt(20f))
        for (slot in 0 until track.capacity) assertEquals(slot, track.slotAt(track.yOf(slot)))
    }

    @Test fun paging_traverses_every_mark_at_the_same_pitch() {
        val count = 192
        val track = TimelineModel.geometry(count, 400f, 28f, 12f, 32f)!!
        assertEquals(23, track.capacity)
        assertEquals(TimelineEdge.Earlier, track.edgeAt(59f))
        assertNull(track.edgeAt(60f))
        assertNull(track.edgeAt(339f))
        assertEquals(TimelineEdge.Later, track.edgeAt(340f))
        for (slot in 0 until track.capacity) assertEquals(slot, track.slotAt(track.yOf(slot)))

        for (edge in TimelineEdge.entries) {
            val lastStart = count - track.capacity
            val first = if (edge == TimelineEdge.Later) 0 else lastStart
            val starts = generateSequence(first) { start ->
                TimelineModel.page(start, count, track.capacity, edge).takeIf { it != start }
            }
            val covered = starts.flatMap { it until it + track.capacity }.toSet()
            assertEquals((0 until count).toSet(), covered)
        }
    }

    @Test fun following_shifts_only_as_needed_to_keep_visible_prompts_in_the_window() {
        assertEquals(45, TimelineModel.follow(100, 20, null, 53..56, false, false))
        assertEquals(45, TimelineModel.follow(100, 20, 45, 58..61, false, false))
        assertEquals(51, TimelineModel.follow(100, 20, 45, 68..70, false, false))
        assertEquals(32, TimelineModel.follow(100, 20, 51, 32..35, false, false))
        assertEquals(0, TimelineModel.follow(100, 20, 51, 2..6, true, false))
        assertEquals(80, TimelineModel.follow(100, 20, 51, 95..97, false, true))
        assertEquals(78, TimelineModel.follow(100, 20, 51, 78..97, false, true))
    }

    @Test fun a_window_anchor_survives_live_appends_and_newly_loaded_boundary_marks() {
        val first = TimelineEntry("wire-id-1", "~echo:op-1", "First", null, false)
        val second = TimelineEntry("wire-id-2", "wire-id-2", "Second", null, false)
        val third = TimelineEntry("wire-id-3", "wire-id-3", "Third", null, false)
        val boundary = TimelineEntry("compact", "compact", "Context compacted", null, true)
        val anchor = TimelineIndex(listOf(first, second)).anchorAt(1)
        val updated = TimelineIndex(listOf(first, boundary, second, third))
        assertEquals(2, updated.position(anchor))
        assertEquals(0, updated.loadedRows["~echo:op-1"])
        assertEquals(1, updated.countPrompts(0, 2))
        assertEquals(0, updated.countPrompts(1, 2))
        assertEquals(2, updated.countPrompts(2, 4))
        assertEquals(second, updated[second.id])
    }
}
