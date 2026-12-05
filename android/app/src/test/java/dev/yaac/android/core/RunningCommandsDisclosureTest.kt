package dev.yaac.android.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RunningCommandsDisclosureTest {
    private val live = StartupFrame(false, 1)

    private fun composer(key: String) = jsonOf("key" to key, "runningCommands" to mapOf("title" to "Show running commands · 1"))

    @Test fun newControllersInheritTheAppChoiceButNewAppsStartCollapsed() {
        val published = mutableListOf<Boolean>()
        val send: (String, Any?) -> Unit = { command, payload ->
            assertEquals("shell.runningCommandsExpanded", command)
            published += toJson(payload)["expanded"].flag()
        }
        val ui = RunningCommandsDisclosure(send)
        val otherUi = RunningCommandsDisclosure { _, _ -> error("a different UI was notified") }

        ui.sync(send)
        ui.toggle("a", live, live, composer("a"))
        ui.sync(send) // A controller created or retried after the toggle.
        val reconnect = FrameJson.parseToJsonElement(ui.initialCommand())
        assertEquals("shell.runningCommandsExpanded", reconnect["command"].text)
        assertTrue(reconnect["payload"]["expanded"].flag())
        ui.toggle("b", live, live, composer("b")) // Collapsing in another chat applies to all.
        otherUi.sync(send)
        ui.toggle("a", live, live, composer("a"))
        ui.reset()
        ui.sync(send)

        assertEquals(listOf(false, true, true, false, false, true, false), published)
    }

    @Test fun staleClicksNeverChangeTheUiChoice() {
        val ui = RunningCommandsDisclosure { _, _ -> error("an expired click published a toggle") }
        ui.toggle("a", StartupFrame(true, 0), live, composer("a"))
        ui.toggle("a", StartupFrame(false, 0), live, composer("a"))
        ui.toggle("a", live, live, composer("b"))
        ui.toggle("a", live, live, jsonOf("key" to "a"))
        assertFalse(FrameJson.parseToJsonElement(ui.initialCommand())["payload"]["expanded"].flag())
    }
}
