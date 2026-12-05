package dev.yaac.android.ui

import dev.yaac.android.core.FrameJson
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ActionSheetTest {
    @Test
    fun nestedMenusKeepContextOrderChecksAndLeafAvailability() {
        val items = ActionItem.list(FrameJson.parseToJsonElement("""
            [
              {"id":"open","label":"Open","enabled":true},
              {"id":"machines","label":"Machines","enabled":false,"detail":"Choose a target","checked":true,
               "children":[
                 {"id":"local","label":"Local","enabled":true,"children":[
                   {"id":"local.default","label":"Default","enabled":true,"checked":false},
                   {"id":"local.unavailable","label":"Unavailable","enabled":false,"detail":"Target is offline"}
                 ]},
                 {"id":"remote","label":"Remote","enabled":true,"checked":true}
               ]},
              {"id":"","label":"","enabled":false},
              {"id":"copy","label":"Copy","enabled":true}
            ]
        """.trimIndent()))

        val rows = groupedActions(items)
        assertEquals(listOf("open", "machines", "local", "local.default", "local.unavailable", "remote", "", "copy"),
            rows.map { it.item.id })
        assertEquals(listOf(0, 0, 1, 2, 2, 1, 0, 0), rows.map { it.depth })
        assertEquals("Choose a target", rows[1].item.detail)
        assertEquals(true, rows[1].item.checked)
        assertTrue(rows[3].item.enabled)
        assertEquals(false, rows[3].item.checked)
        assertFalse(rows[4].item.enabled)
        assertEquals("Target is offline", rows[4].item.detail)
        assertEquals(true, rows[5].item.checked)
        assertTrue(rows[6].item.separator)
    }
    @Test
    fun duplicateActionsHaveStableSectionKeys() {
        val open = localNoticeAction("open", "Open")
        val separator = ActionItem("", "", false, null, false, null, emptyList(), false)
        val first = localNoticeAction("first", "First").copy(children = listOf(open))
        val second = localNoticeAction("second", "Second").copy(children = listOf(open))
        val rows = groupedActions(listOf(first, separator, second, separator))
        val keys = rows.map { it.key }

        assertEquals(keys.size, keys.distinct().size)
        assertEquals(keys, groupedActions(listOf(localNoticeAction("new", "New"), first, separator, second, separator)).drop(1).map { it.key })
        assertEquals(listOf(first, second), groupedActions(listOf(first, second), flatten = false).map { it.item })
    }
}
