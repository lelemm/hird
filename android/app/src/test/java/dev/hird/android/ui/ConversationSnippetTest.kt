package dev.hird.android.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.SpanStyle
import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Test

class ConversationSnippetTest {
    @Test
    fun highlights_the_supplied_runs_after_emoji_and_accents() {
        val parts = Json.parseToJsonElement("""[{"text":"🔎 "},{"text":"café","matched":true},{"text":"!"}]""")
        val mark = SpanStyle(background = Color.Yellow)
        val snippet = conversationSnippet(parts, mark)
        assertEquals("🔎 café!", snippet.text)
        val span = snippet.spanStyles.single()
        assertEquals(mark, span.item)
        assertEquals("café", snippet.text.substring(span.start, span.end))
    }
}
