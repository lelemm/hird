package dev.hird.android.core

import org.junit.Assert.*
import org.junit.Test

class CallOfferGatheringTest {
    private val base = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:0\r\na=end-of-candidates\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:1\r\n"
    private val candidate = "candidate:1 1 udp 123 192.0.2.1 43210 typ host"

    @Test fun waitsForDescriptionAndGathering() {
        val g = CallOfferGathering()
        g.add("0", 0, candidate)
        g.complete = true
        assertNull(g.offer(base, false))
        g.descriptionSet = true
        g.complete = false
        assertNull(g.offer(base, false))
        assertEquals(1, CallSdp.candidates(g.offer(base, true)!!))
    }

    @Test fun completeBeforeCandidateDoesNotFailPrematurely() {
        val g = CallOfferGathering().apply { complete = true; descriptionSet = true }
        assertNull(g.offer(base, false))
        g.add("0", 0, candidate)
        val offer = g.offer(base, false)!!
        assertTrue(offer.contains("a=$candidate\r\na=end-of-candidates"))
        assertNull(CallSdp.checkOffer(offer))
    }

    @Test fun preservesExistingCandidateAndDoesNotDuplicate() {
        val g = CallOfferGathering().apply { complete = true; descriptionSet = true }
        g.add("0", 0, candidate)
        val snapshot = base.replace("a=end-of-candidates", "a=$candidate\r\na=end-of-candidates")
        assertEquals(1, CallSdp.candidates(g.offer(snapshot, false)!!))
    }

    @Test fun doesNotInventOrMisplaceCandidates() {
        val g = CallOfferGathering().apply { complete = true; descriptionSet = true }
        g.add("wrong", 0, candidate)
        assertNull(g.offer(base, false))
        g.add("0", 0, candidate)
        g.remove("0", 0, candidate)
        assertEquals(0, CallSdp.candidates(g.offer(base, true)!!))
    }
}
