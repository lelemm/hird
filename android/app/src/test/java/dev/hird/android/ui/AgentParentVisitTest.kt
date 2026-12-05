package dev.hird.android.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AgentParentVisitTest {
    private val visit = AgentParentVisit("target/child", "target/parent", atHidden = true)

    @Test
    fun backFromTheListEntryDoesNotOpenAnOlderChat() {
        assertTrue(backGoesToAgentList("target/parent", "target/parent", canBack = true))
        assertFalse(backGoesToAgentList("target/child", "target/parent", canBack = true))
        assertTrue(backGoesToAgentList("target/parent", null, canBack = false))
    }

    @Test
    fun backInterceptsOnlyTheSelectedParent() {
        assertFalse(visit.canReturnFrom("target/child"))
        assertTrue(visit.canReturnFrom("target/parent"))
        assertFalse(visit.canReturnFrom("target/unrelated"))
    }

    @Test
    fun backRestoresTheOriginalSelectionAfterBothViewsReturn() {
        assertFalse(visit.restoreSelection("target/child", "target/child"))
        val returning = visit.copy(returning = true)
        assertFalse(returning.canReturnFrom("target/parent"))
        assertFalse(returning.restoreSelection("target/child", "target/parent"))
        assertTrue(returning.restoreSelection("target/child", "target/child"))
        assertTrue(returning.atHidden)
    }
}
