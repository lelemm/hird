package dev.hird.android.ui.transcript

import dev.hird.android.core.FrameJson
import dev.hird.android.core.objects
import dev.hird.android.ui.isTranscriptCard
import kotlinx.serialization.json.JsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PublicRowTest {
    private fun json(source: String) = FrameJson.parseToJsonElement(source) as JsonObject

    @Test fun unknownRowShowsItsPublicSummaryWhenSpecializedTextIsAbsent() {
        val row = PublicRow.read(json("""{
          "kind":"futureKind","id":"evt-1","fallback":{"summary":"Build index","state":"Paused"},"actions":[]
        }"""))
        assertEquals("Build index", row.summary)
        assertEquals("Paused", row.state)
        assertFalse(row.incompatible)
    }

    @Test fun unknownPendingRequestKeepsItsActionDescriptor() {
        val row = PublicRow.read(json("""{
          "kind":"futureRequest","id":"evt-2","pending":true,
          "fallback":{"summary":"Approve the target?","state":"Waiting for you"},
          "actions":[{"id":"public-response:78:confirm-42","label":"Confirm","enabled":true}]
        }"""))
        val action = row.actions.single()
        assertEquals("public-response:78:confirm-42", action.id)
        assertEquals("Confirm", action.label)
        assertTrue(action.enabled)
    }

    @Test fun actionRequiringUnavailableInputIsVisibleAndDisabled() {
        val row = PublicRow.read(json("""{
          "kind":"futureRequest","id":"evt-3","pending":true,
          "fallback":{"summary":"Choose a target","state":"Waiting for you"},
          "actions":[{"id":"future-picker","label":"Submit","input":"treeSelector","enabled":true}]
        }"""))
        val action = row.actions.single()
        assertEquals("Submit", action.label)
        assertFalse(action.enabled)
        assertNotNull(action.detail)
        assertNotNull(row.limitation)
    }

    @Test fun statusProjectedOnlyThroughPublicNoticesIsVisible() {
        val shell = json("""{
          "newStatusField":{"newState":"Queued for upload"},
          "publicNotices":[{"id":"upload","fallback":{"summary":"Snapshot","state":"Queued for upload"},"actions":[]}]
        }""")
        val notice = PublicRow.read(shell["publicNotices"].objects.single())
        assertEquals("Snapshot", notice.summary)
        assertEquals("Queued for upload", notice.state)
        assertFalse(notice.incompatible)
    }

    @Test fun knownFormKeepsItsSpecializedCard() {
        assertTrue(isTranscriptCard("form"))
        assertFalse(isTranscriptCard("futureForm"))
    }

    @Test fun incompleteDescriptorHasVisibleIncompatibility() {
        val row = PublicRow.read(json("""{"kind":"futureKind","id":"evt-4","actions":[]}"""))
        assertEquals("This item needs a newer HIRD.", row.summary)
        assertTrue(row.incompatible)
    }
}
