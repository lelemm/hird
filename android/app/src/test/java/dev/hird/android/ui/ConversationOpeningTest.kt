package dev.hird.android.ui

import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ConversationOpeningTest {
    @Test
    fun a_tap_waits_for_its_own_shell_and_transcript_not_a_late_frame_from_another_thread() {
        val open = ConversationOpening("b", "Conversation B", "sidebar.open", 1)
        assertFalse(open.arrived("a", "a"))
        assertFalse(open.arrived("b", "a"))
        assertFalse(open.arrived("a", "b"))
        assertTrue(open.arrived("b", "b"))
    }

    @Test
    fun cold_open_is_not_empty_and_a_refresh_keeps_its_cached_state() {
        fun frame(state: String) = Json.parseToJsonElement("""{"rows":[],"history":{"state":"$state"}}""")
        assertEquals(ConversationHistory.Opening, conversationHistory(null, false))
        assertEquals(ConversationHistory.Opening, conversationHistory(frame("opening"), false))
        assertEquals(ConversationHistory.Ready, conversationHistory(frame("ready"), false))
        assertEquals(ConversationHistory.Offline, conversationHistory(frame("offline"), true))
        assertEquals(ConversationHistory.Failed, conversationHistory(frame("failed"), false))
        assertEquals(ConversationHistory.Syncing, conversationHistory(frame("syncing"), true))
        assertEquals(ConversationHistory.Syncing, conversationHistory(Json.parseToJsonElement("""{"loading":true}"""), true))
    }
}
