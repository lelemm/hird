package dev.hird.android.core

import org.junit.Assert.*
import org.junit.Test

class LinkHistoryTest {
    private fun status(attached: Boolean = true, enabled: Boolean? = true, request: Long? = null,
                       batch: List<LinkEvent> = emptyList()) = jsonOf(
        "attached" to attached, "diagnosticTelemetry" to enabled, "diagnosticRequest" to request,
        "diagnosticEvents" to batch.map(LinkEvent::json),
    )

    @Test fun repeatedBatchesStayEvictedAndBounded() {
        val ring = LinkHistory()
        val probe = LinkEvent(1, "probe", 0)
        ring.update(status(batch = listOf(probe, probe)))
        assertEquals(listOf(probe), ring.events)
        ring.append((2L..150L).map { LinkEvent(it, "app", it % 2) })
        ring.update(status(batch = listOf(probe, LinkEvent(151, "answered", 150))))
        assertEquals((24L..151L).toList(), ring.events.map { it.atMs })
    }

    @Test fun uploadOnceOnReattachAndOncePerRequest() {
        val ring = LinkHistory()
        assertTrue(ring.update(status()).isEmpty())
        assertTrue(ring.update(status(attached = false, request = 4)).isEmpty())
        assertTrue(ring.update(status(enabled = null)).isEmpty())
        assertEquals(listOf(0L, 4L), ring.update(status(request = 4)))
        assertTrue(ring.update(status(request = 4)).isEmpty())
        assertEquals(listOf(5L), ring.update(status(request = 5)))
        val restart = LinkHistory(listOf(LinkEvent(1, "app", 3)))
        assertTrue(restart.update(status(enabled = false)).isEmpty())
        assertEquals(listOf(0L), restart.update(status()))
        assertTrue(restart.update(status()).isEmpty())
    }

    @Test fun coalescedReconnectAndRestartedHub() {
        val ring = LinkHistory()
        val initial = LinkEvent(1, "attached", 0)
        val reattach = LinkEvent(20, "attached", 15)
        assertEquals(listOf(7L), ring.update(status(request = 7)))
        assertTrue(ring.update(status(batch = listOf(initial))).isEmpty())
        assertEquals(listOf(0L), ring.update(status(batch = listOf(initial, reattach))))
        assertTrue(ring.update(status(batch = listOf(reattach))).isEmpty())
        assertTrue(ring.update(status(attached = false, enabled = null)).isEmpty())
        assertEquals(listOf(0L, 7L), ring.update(status(request = 7)))
    }

    @Test fun roundTripStripsUnknownDataAndRejectsMalformedFields() {
        val network = LinkEvent(1, "network", 53)
        val raw = jsonOf("atMs" to 1, "kind" to "network", "value" to 53, "detail" to 0, "extra" to "private")
        assertEquals(network, LinkEvent.read(raw))
        assertFalse(network.json().containsKey("extra"))
        assertTrue(network.description().contains("Tailscale unknown"))
        assertTrue(network.description().contains("Cellular"))
        assertNull(LinkEvent.read(network.copy(kind = "private").json()))
        assertNull(LinkEvent.read(network.copy(detail = 5).json()))
        assertNull(LinkEvent.read(jsonOf("atMs" to 1, "kind" to "probe", "value" to "1", "detail" to 0)))
    }

    @Test fun oneProbePerLongLockInEitherCallbackOrder() {
        val wake = ScreenWake()
        wake.off(100, shown = true)
        wake.hidden(150, screenOff = true)
        assertTrue(wake.consume(10_100))
        assertFalse(wake.consume(10_101))
        wake.hidden(20_000, screenOff = false)
        wake.off(20_100, shown = false)
        assertTrue(wake.consume(40_000))
        wake.hidden(50_000, screenOff = true)
        assertTrue(wake.consume(80_000)) // missed broadcast, onStart fallback
        for (event in listOf(LinkEvent(1, "app", 4), LinkEvent(2, "app", 5),
                LinkEvent(3, "app", 6), LinkEvent(4, "retry", 1400, 1))) {
            assertEquals(event, LinkEvent.read(event.json()))
            assertTrue(event.description().isNotBlank())
        }
    }

    @Test fun shortLocksAndOtherAppsDoNotWakeTheLink() {
        val wake = ScreenWake()
        wake.off(0, shown = true)
        assertFalse(wake.consume(9_999))
        assertFalse(wake.consume(30_000))
        wake.hidden(31_000, screenOff = false)
        wake.off(60_000, shown = false)
        assertFalse(wake.consume(120_000))
    }
}
