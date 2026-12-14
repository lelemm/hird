package org.slimcore.media

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.assertThrows
import org.junit.Test

class MediaLeaseTest {
    @Test fun captureRequiresForegroundOptInAndAudioFocus() {
        val lease = MediaLease()
        MediaUse.entries.forEach { assertFalse(lease.allows(it)) }
        lease.begin(microphoneOptIn = true)
        assertTrue(lease.allows(MediaUse.Playback))
        assertFalse(lease.allows(MediaUse.Microphone))
        lease.focusGranted()
        assertTrue(lease.allows(MediaUse.Microphone))
        assertFalse(lease.allows(MediaUse.Camera))
        lease.camera(true)
        assertTrue(lease.allows(MediaUse.Camera))
        lease.camera(false)
        assertFalse(lease.allows(MediaUse.Camera))
    }

    @Test fun closingLeaseRevokesCaptureAndForbidsRestart() {
        val lease = MediaLease()
        lease.begin(microphoneOptIn = false)
        lease.focusGranted()
        assertFalse(lease.allows(MediaUse.Microphone))
        lease.camera(true)
        lease.close()
        MediaUse.entries.forEach { assertFalse(lease.allows(it)) }
        assertThrows(IllegalStateException::class.java) { lease.begin(microphoneOptIn = true) }
        assertThrows(IllegalStateException::class.java) { lease.camera(true) }
        val nextCall = MediaLease()
        nextCall.begin(microphoneOptIn = true)
        nextCall.focusGranted()
        assertFalse(nextCall.allows(MediaUse.Camera))
    }
}
