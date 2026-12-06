package dev.hird.android.core

import org.junit.Assert.*
import org.junit.Test

class HubAddressBackupTest {
    @Test
    fun desktopBackupImportsOnlyRoutesAndLabels() {
        val preview = HubAddressBackup.parse("""{"selected":"local","hubs":[
            {"label":"This PC"},
            {"address":"Desk.Tailnet.ts.net","label":"Home","hubId":"old","slot":99,"legacy":true},
            {"address":"[fd7a::12]:47380","via":{"kind":"ssh"},"key":"old"},
            {"address":"desk.tailnet.ts.net:47380","label":"duplicate"},
            {"address":"https://wrong.example"},
            {"address":3}
        ]}""")
        assertEquals(4, preview.skipped)
        assertEquals(listOf("desk.tailnet.ts.net:47380", "[fd7a::12]:47380"), preview.list.hubs.map { it.address })
        assertEquals("Home", preview.list.current?.label)
        assertEquals(listOf(0, 1), preview.list.hubs.map { it.slot })
        assertTrue(preview.list.hubs.all { !it.legacy && it.hubId == null && it.hostName == null && it.id == it.address })
    }

    @Test
    fun androidBackupUsesMovedAddressNotOldKey() {
        val source = HubList().add("desk", "Home")!!.applyMoved("desk:47380", HubMove("hub-id", "lab", "lab"))!!.list
        val imported = HubAddressBackup.parse(source.encode()).list
        assertEquals("lab:47380", imported.current?.id)
        assertEquals("Home", imported.current?.label)
        assertNull(imported.current?.hubId)
    }

    @Test
    fun rejectsUnusableOrOversizedBackupsWithoutReturningPartialList() {
        for (input in listOf("{", "{}", """{"hubs":[{"address":"[bad::zzz]"},{"address":":123"},{"address":"a:0"}]}""",
            """{"hubs":[{"label":"This PC"}]}""")) {
            assertTrue(runCatching { HubAddressBackup.parse(input) }.isFailure)
        }
        assertTrue(runCatching { HubAddressBackup.read(ByteArray(HubAddressBackup.MAX_BYTES + 1).inputStream()) }.isFailure)
        val many = (1..33).joinToString(",") { """{"address":"host$it"}""" }
        assertTrue(runCatching { HubAddressBackup.parse("""{"hubs":[$many]}""") }.isFailure)
    }
}
