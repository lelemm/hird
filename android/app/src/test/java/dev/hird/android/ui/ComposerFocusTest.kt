package dev.hird.android.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ComposerFocusTest {
    @Test fun openingAnEditorNeverRestoresFocusFromItsInitialFrame() {
        assertFalse(ComposerFocusRequests().update(false, true))
        assertFalse(ComposerFocusRequests().update(true, true))
    }

    @Test fun creatingANewDraftCanRequestTypingImmediately() {
        val requests = ComposerFocusRequests(newDraft = true)
        assertTrue(requests.update(true, true))
        assertFalse(requests.update(true, true))
    }

    @Test fun explicitFocusRequestAfterOpeningIsConsumedOnce() {
        val requests = ComposerFocusRequests()
        assertFalse(requests.update(false, true))
        assertTrue(requests.update(true, true))
        assertFalse(requests.update(true, true))
        assertFalse(requests.update(false, true))
        assertTrue(requests.update(true, true))
    }

    @Test fun becomingEditableDoesNotReplayAnOldRequest() {
        val requests = ComposerFocusRequests()
        assertFalse(requests.update(false, true))
        assertFalse(requests.update(true, false))
        assertFalse(requests.update(true, true))
    }
}
