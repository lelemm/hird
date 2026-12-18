package dev.hird.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

class RowKeyTest {
    @Test
    fun one_thread_under_two_tags_has_two_distinct_keys_that_both_name_it() {
        // Grouped by tag, a thread with two tags is listed in both sections.
        val id = "devbox/thread-1"
        val review = rowKey("g|tag:review", id)
        val blocked = rowKey("g|tag:blocked", id)
        assertNotEquals(review, blocked)
        assertEquals(id, rowKeyId(review))
        assertEquals(id, rowKeyId(blocked))
        // A search row keeps its plain key.
        assertEquals(id, rowKeyId("row:$id"))
    }
}
