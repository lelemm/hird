package dev.hird.android.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class DesktopKeysTest {
    private val events = mutableListOf<Event>()
    private val keys = DesktopKeys().apply { input = { events.addAll(it) } }

    @Test
    fun unicodeTextAndLatchedShortcut() {
        keys.text("São Paulo")
        assertEquals(listOf(mapOf("kind" to "text", "text" to "São Paulo")), events)
        events.clear()
        keys.toggle(29)
        keys.text("c")
        assertEquals(listOf(29, 46, 46, 29), events.map { it["scancode"] })
        assertEquals(listOf(true, true, false, false), events.map { it["down"] })
        assertTrue(keys.modifiers.isEmpty())
    }

    @Test
    fun secureAttentionLeavesHeldControlDown() {
        keys.toggle(29)
        keys.toggle(29)
        keys.secureAttention()
        assertEquals(listOf(29, 56, 0xe053, 0xe053, 56), events.map { it["scancode"] })
        assertEquals(2, keys.modifiers[29])
        keys.toggle(29)
        assertEquals(false, events.last()["down"])
    }
}
