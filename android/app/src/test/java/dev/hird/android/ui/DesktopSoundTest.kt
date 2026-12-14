package dev.hird.android.ui

import dev.hird.android.core.jsonOf
import org.junit.Assert.*
import org.junit.Test

class DesktopSoundTest {
    @Test fun olderOrIncompleteFramesNeverStartPlayback() {
        assertNull(DesktopSound.from(jsonOf("stream" to 1)))
        assertFalse(DesktopSound.from(jsonOf("audio" to jsonOf("remote" to false)))!!.playHere)
    }

    @Test fun nextConnectionChoiceDoesNotChangeCurrentOutput() {
        for (remote in listOf(false, true)) {
            for (activeRemote in listOf(false, true)) {
                for (muted in listOf(false, true)) {
                    val audio = jsonOf("remote" to remote, "activeRemote" to activeRemote, "muted" to muted)
                    val sound = DesktopSound.from(jsonOf("audio" to audio))!!
                    assertEquals(remote, sound.remote)
                    assertEquals(!activeRemote && !muted, sound.playHere)
                }
            }
        }
    }
}
