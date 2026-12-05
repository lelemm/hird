package dev.yaac.android.ui

import dev.yaac.android.core.FrameJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlinx.serialization.json.JsonObject

class RequestCardTest {
    @Test fun readsControllerPreviewAndBothDisclosureLabels() {
        val line = FrameJson.parseToJsonElement(
            """{"text":"a\nb\nc\nd","fold":{"preview":"a\nb\nc","all":"Show all 4 lines","fewer":"Show fewer lines"}}""",
        )

        assertEquals(ApprovalExcerpt("a\nb\nc", "Show all 4 lines", "Show fewer lines"), ApprovalExcerpt.read(line))
    }

    @Test fun anIncompleteDisclosureLeavesTheFullCommandVisible() {
        val line = FrameJson.parseToJsonElement(
            """{"text":"a\nb\nc\nd","fold":{"preview":"a\nb\nc","all":"Show all 4 lines"}}""",
        )

        assertNull(ApprovalExcerpt.read(line))
    }

    @Test fun recognizesLegacyAndCurrentChoiceDescriptors() {
        val question = FrameJson.parseToJsonElement(
            """{"id":"q","text":"Choose one","options":["Legacy",{"id":"current","label":"Current"}]}""",
        )

        assertTrue(supportsRequestQuestion(question))
    }

    @Test fun rejectsAnUnknownControlInsteadOfTreatingItAsFreeText() {
        val question = FrameJson.parseToJsonElement(
            """{"id":"q","text":"Choose one","options":{"kind":"slider"}}""",
        )

        assertFalse(supportsRequestQuestion(question))
    }
    @Test fun dismissIsAvailableWithoutAnswersAndDoesNotSendDraftValues() {
        val row = FrameJson.parseToJsonElement(
            """{"id":"card","questions":[{"id":"secret","text":"A question","options":[]}]}""",
        ) as JsonObject
        val state = RowState()
        val answer = localNoticeAction("answerQuestions", "Submit answer")
        val dismiss = localNoticeAction("dismissQuestion", "Don't answer")
        for (unsupported in listOf(false, true)) {
            val offered = questionActions(listOf(answer, dismiss), row, state, unsupported)
            assertFalse(offered[0].enabled)
            assertTrue(offered[1].enabled)
        }
        state.other["secret"] = "sensitive unsent answer"
        for (action in listOf("dismissQuestion", "confirmQuestionDismissal", "cancelQuestionDismissal", "confirmQuestionDismissalAndStop:turn")) {
            val payload = transcriptActionPayload(row, "thread", localNoticeAction(action, "Don't answer"), true, state)
            assertEquals(mapOf("id" to "card", "action" to action, "threadId" to "thread"), payload)
        }
    }

    @Test fun submitWaitsForEachRequiredAnswer() {
        val row = FrameJson.parseToJsonElement(
            """{"questions":[{"id":"choice","options":["Option"],"missingAnswer":"Choose one"},
                {"id":"text","options":[],"missingAnswer":"Enter text"}]}""",
        ) as JsonObject
        val state = RowState()
        val actions = listOf(localNoticeAction("answerQuestions", "Submit answer"))

        assertEquals("Choose one", questionActions(actions, row, state).single().detail)
        state.selected["choice"] = setOf("Option")
        assertEquals("Enter text", questionActions(actions, row, state).single().detail)
        state.other["text"] = "  "
        assertFalse(questionActions(actions, row, state).single().enabled)
        state.other["text"] = "A reply"
        assertTrue(questionActions(actions, row, state).single().enabled)
    }
}
