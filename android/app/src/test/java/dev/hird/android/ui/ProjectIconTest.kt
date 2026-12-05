package dev.hird.android.ui

import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.Assert.assertNull
import kotlinx.serialization.json.Json
import dev.hird.android.core.get
import dev.hird.android.core.text

class ProjectIconTest {
    @Test fun projectsBrowserUsesExplicitModalAndSeparateEntries() {
        assertNull(projectIconDialog(Json.parseToJsonElement("""{"sections":[{"rows":[{"id":"flow:1"}]}]}""")))
        val view = Json.parseToJsonElement("""{"projectIconDialog":{"id":"flow:2","browserEntries":[{"id":"projects.targetEntry:logo.png","label":"logo.png · 42 bytes"}]}}""")
        val dialog = projectIconDialog(view)
        assertEquals("flow:2", dialog["id"].text)
        assertEquals("logo.png · 42 bytes", projectIconBrowserEntries(dialog).single()["label"].text)
    }
    @Test fun selectsSmallestAdequateVariantAtDeviceDensity() {
        assertEquals(12, projectIconEdge(12f, 1f))
        assertEquals(24, projectIconEdge(12f, 2f))
        assertEquals(40, projectIconEdge(20f, 2f))
        assertEquals(48, projectIconEdge(20f, 2.25f))
        assertEquals(64, projectIconEdge(20f, 3f))
        assertEquals(128, projectIconEdge(32f, 3f))
        assertEquals(128, projectIconEdge(32f, 6f))
    }
}
