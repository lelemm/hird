package dev.hird.android.core

import kotlinx.serialization.json.JsonNull
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StartupSnapshotTest {
    @Test fun aCachedShellOpensItsChatAndAcceptsTheFreshTailAsADelta() {
        val merger = FrameMerger()
        val first = merger.merge("""{"views":{
            "shell":{"startupStale":true,"startupChat":true,"threadId":"desk/chat"},
            "sidebar":{"sections":[{"id":"project","rows":[{"id":"desk/chat"}]}]},
            "transcript":{"threadId":"desk/chat","rows":[{"id":"item","text":"Saved"}]}
        }}""")!!.views.toMap()
        assertTrue(startupChat(first["shell"]))
        assertTrue(first["shell"]["startupStale"].flag())

        val refresh = merger.merge("""{"views":{
            "shell":{"startupStale":false,"startupChat":true,"threadId":"desk/chat"},
            "transcript":{"threadId":"desk/chat","rowChanges":{"rows":[{"id":"item","text":"Current"}]}}
        }}""")!!.views.toMap()
        assertTrue(startupChat(refresh["shell"]))
        assertFalse(refresh.containsKey("sidebar"))
        assertEquals("Current", refresh["transcript"]["rows"].list.single()["text"].text)
        assertFalse(startupChat(FrameJson.parseToJsonElement("""{"startupChat":true}""")))
    }

    @Test fun sidebarHandoffKeepsUnchangedSectionsAndAppliesExplicitOrder() {
        val merger = FrameMerger()
        val saved = merger.merge("""{"views":{"sidebar":{"sections":[
            {"id":"pinned","rows":[{"id":"desk/a"}]},
            {"id":"obsolete","rows":[]},
            {"id":"project","rows":[{"id":"desk/b"}]}
        ]}}}""")!!.views.toMap()["sidebar"]
        val current = merger.merge("""{"views":{"sidebar":{"sectionChanges":{"sections":{
            "changed":[{"id":"project","rows":[{"id":"desk/c"}]}],"order":["pinned","project"]
        }}}}}""")!!.views.toMap()["sidebar"]

        assertTrue(saved["sections"].list.first() === current["sections"].list.first())
        assertEquals(listOf("pinned", "project"), current["sections"].list.map { it["id"].text })
        assertEquals("desk/c", current["sections"].list.last()["rows"].list.single()["id"].text)
    }

    @Test fun cachedFullListAndRailReuseTheSameLogoSource() {
        val sidebar = FrameMerger().merge("""{"views":{"sidebar":{"startupLogos":["provider-logo"],
            "sections":[{"rows":[{"id":"a","line2":{"logo":0}}]}],
            "railSections":[{"rows":[{"id":"a","logo":0}]}]
        }}}""")!!.views.toMap()["sidebar"]
        assertEquals("provider-logo", sidebar["sections"].list.single()["rows"].list.single()["line2"]["logo"].text)
        assertEquals("provider-logo", sidebar["railSections"].list.single()["rows"].list.single()["logo"].text)
        assertFalse(sidebar["startupLogos"] != null)
    }

    @Test fun aClickFromTheCachedFrameCarriesItsOriginAfterTheFreshFrame() {
        val stale = controllerCommand("sidebar.rowAction", JsonNull, staleFrame = true)
        val fresh = controllerCommand("sidebar.rowAction", JsonNull, staleFrame = false)
        assertTrue(FrameJson.parseToJsonElement(stale)["startupStale"].flag())
        assertFalse(FrameJson.parseToJsonElement(fresh)["startupStale"].flag())
    }

    @Test fun cachedThreadsUseOnlyTheReadOnlyPreviewCommand() {
        assertEquals("sidebar.preview", startupPreviewCommand(true, "sidebar.open"))
        assertEquals(null, startupPreviewCommand(true, "sidebar.action"))
        assertEquals(null, startupPreviewCommand(false, "sidebar.open"))
        val command = controllerCommand(startupPreviewCommand(true, "sidebar.open")!!, JsonNull, true, 0)
        val frame = FrameJson.parseToJsonElement(command)
        assertEquals("sidebar.preview", frame["command"].text)
        assertTrue(frame["startupStale"].flag())
        assertEquals(0L, frame["startupRevision"].long)
    }

    @Test fun sharesWaitForFreshChoicesAndKeepArrivalOrder() {
        val first = PendingShare(Share("first", listOf("/cache/shared/one")))
        val second = PendingShare(Share("second", emptyList()))
        val pending = mutableListOf(first, second)
        fun shell(json: String) = FrameJson.parseToJsonElement(json)
        assertEquals(null, nextShare(pending, null))
        assertEquals(null, nextShare(pending, shell("""{"startupStale":true,"startupReady":false}""")))
        assertEquals(null, nextShare(pending, shell("""{"startupReady":false}""")))
        val fresh = shell("""{"startupStale":false,"startupReady":true,"startupRevision":1}""")
        assertEquals(first, nextShare(pending, fresh))
        pending.remove(first)
        assertEquals(second, nextShare(pending, fresh))
    }

    @Test fun liveObserversRebindAtHandoffEvenWhenTheSelectedThreadSurvives() {
        fun shell(json: String) = FrameJson.parseToJsonElement(json)
        val saved = StartupFrame.from(shell("""{"threadId":"box/thread","startupStale":true,"startupRevision":0}"""))
        val current = StartupFrame.from(shell("""{"threadId":"box/thread","startupRevision":1}"""))
        val updated = StartupFrame.from(shell("""{"threadId":"box/thread","startupRevision":1,"needs":2}"""))
        assertTrue(saved.readOnly)
        assertFalse(current.readOnly)
        assertFalse(saved == current)
        assertEquals(current, updated)
        val late = FrameJson.parseToJsonElement(controllerCommand("sidebar.action", JsonNull, false, saved.revision))
        assertEquals(0L, late["startupRevision"].long)
    }

    @Test fun aHeldCachedEnterExpiresAcrossTheHandoff() {
        val keys = StartupKeys<String>()
        assertTrue(keys.consume("Enter", down = true, readOnly = true))
        assertTrue(keys.consume("Enter", down = true, readOnly = false))
        assertTrue(keys.consume("Enter", down = false, readOnly = false))
        assertFalse(keys.consume("Enter", down = true, readOnly = false))
        assertFalse(keys.consume("Enter", down = false, readOnly = false))
    }

    @Test fun mergeRealStartupTraceWhenRequested() {
        // Optional timings from the Rust controller fixture, with no wall-clock assertions.
        val path = System.getenv("HIRD_STARTUP_TRACE") ?: return
        val traces = FrameJson.parseToJsonElement(java.io.File(path).readText())
        for (kind in listOf("empty", "saved")) {
            val merger = FrameMerger()
            var previous = emptyList<List<String?>>()
            val changes = mutableListOf<Long>()
            for (entry in traces[kind].list) {
                val started = System.nanoTime()
                val update = merger.merge(entry["frame"].toString())
                val sidebar = update?.views?.toMap()?.get("sidebar") ?: continue
                val layout = sidebar["sections"].list.mapNotNull { section ->
                    val rows = section["rows"].list.map { it["id"].text }
                    if (rows.isEmpty()) null else listOf(section["id"].text) + rows
                }
                if (layout != previous && layout.isNotEmpty()) {
                    changes += entry["micros"].long!! + (System.nanoTime() - started) / 1000
                    previous = layout
                }
            }
            assertTrue(changes.isNotEmpty())
            println("Android startup $kind merged sidebar changes in µs $changes")
        }
    }

    @Test fun hubModeKeepsItsLocalCachePathSeparateFromDrafts() {
        val config = FrameJson.parseToJsonElement(controllerConfig(
            Connection("hub", hub = "127.0.0.1:17801"),
            "/files/hubs/one", "hub-one", startupDir = "/cache/startup/one",
        ))
        assertEquals("/files/hubs/one", config["dataDir"].text)
        assertEquals("/cache/startup/one", config["startupDir"].text)
        assertEquals("hub-one", config["expectedHubId"].text)
    }
}
