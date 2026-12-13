package dev.hird.android.ui

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class FormFactorTest {
    // The shared phone metrics (crates/hird-core/src/design.rs, `phone`).
    private fun form(width: Float, height: Float) = FormFactor.of(width, height, 600f, 840f, 480f)

    @Test
    fun a_phone_held_sideways_is_short_not_the_tablet_layout() {
        // P626: 412 × 915 dp turned sideways is 915 dp wide, which alone would be Expanded.
        assertEquals(FormFactor.Short, form(915f, 412f))
        assertEquals(FormFactor.Short, form(800f, 412f))
        assertFalse(FormFactor.Short.listBeside)
        assertTrue(FormFactor.Short.splitsSide)
    }

    @Test
    fun width_still_picks_the_class_when_the_window_is_tall() {
        assertEquals(FormFactor.Compact, form(412f, 915f))
        assertEquals(FormFactor.Medium, form(700f, 900f))
        assertEquals(FormFactor.Expanded, form(1280f, 800f))
        assertEquals(FormFactor.Expanded, form(840f, 480f))
        assertTrue(FormFactor.Medium.listBeside && !FormFactor.Medium.splitsSide)
        assertTrue(FormFactor.Expanded.listBeside && FormFactor.Expanded.splitsSide)
    }

    @Test
    fun a_narrow_short_window_stays_compact() {
        // Split screen on a phone in portrait: narrow and short is still one pane at a time.
        assertEquals(FormFactor.Compact, form(412f, 400f))
    }

    @Test
    fun the_composer_folds_only_short_with_the_keyboard_open() {
        assertTrue(foldsComposer(short = true, keyboardOpen = true))
        assertFalse(foldsComposer(short = true, keyboardOpen = false))
        assertFalse(foldsComposer(short = false, keyboardOpen = true))
        // Folding would take the microphone, and the recording with it.
        assertFalse(foldsComposer(short = true, keyboardOpen = true, dictating = true))
    }

    @Test
    fun dictation_is_under_way_while_starting_listening_or_stopping() {
        for (state in listOf("starting", "listening", "stopping"))
            assertTrue(state, dictating(Json.parseToJsonElement("""{"voice":{"state":"$state"}}""")))
        assertFalse(dictating(Json.parseToJsonElement("""{"voice":{"state":"idle"}}""")))
        assertFalse(dictating(Json.parseToJsonElement("""{}""")))
        assertFalse(dictating(null))
    }

    private fun composer(json: String): JsonObject = Json.parseToJsonElement(json).jsonObject

    @Test
    fun folded_controls_keep_the_row_order_with_plan_after_effort() {
        val c = composer("""{"controls":[
            {"id":"fork","label":"Fork","enabled":true},
            {"id":"mode","label":"Ask","detail":"Approvals","enabled":true,"children":[
                {"id":"mode:ask","label":"Ask","enabled":true,"checked":true},{"id":"mode:auto","label":"Auto","enabled":true,"checked":false}]},
            {"id":"effort","label":"High","detail":"Effort","enabled":true,"children":[{"id":"effort:high","label":"High","enabled":true,"checked":true}]},
            {"id":"model","label":"Model A","detail":"Model","enabled":true}],
            "planning":{"available":true,"enabled":false,"canToggle":true}}""")
        val items = foldedControls(c)
        assertEquals(listOf("model", "effort", FOLDED_PLAN, "mode", "fork"), items.map { it.id })
        // Named in words, with the current choice beside it.
        assertEquals("Approvals", items[3].label)
        assertEquals("Ask", items[3].detail)
        assertEquals(2, items[3].children.size)
        assertEquals("Turn Plan on", items[2].label)
        // "High" is already in the effort's name; it is not repeated under it.
        assertEquals("Effort", items[1].label)
        assertEquals("High", items[1].detail)
        val named = foldedControls(composer("""{"controls":[{"id":"effort","label":"High","detail":"effort: high","enabled":true,
            "children":[{"id":"effort:high","label":"high","enabled":true,"checked":true}]}]}"""))
        assertEquals("effort: high", named[0].label)
        assertEquals(null, named[0].detail)
    }

    @Test
    fun folded_controls_without_plan_or_effort() {
        val c = composer("""{"controls":[{"id":"model","label":"Model A","enabled":true}],"planning":{"available":false}}""")
        assertEquals(listOf("model"), foldedControls(c).map { it.id })
        val p = composer("""{"controls":[{"id":"model","label":"Model A","enabled":true}],"planning":{"available":true,"enabled":true,"canToggle":false}}""")
        val items = foldedControls(p)
        assertEquals(listOf(FOLDED_PLAN, "model"), items.map { it.id })
        assertEquals("Turn Plan off", items[0].label)
        assertFalse(items[0].enabled)
    }
}
