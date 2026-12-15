package org.slimcore.media

internal enum class MediaUse { Playback, Microphone, Camera }

/** Main UI consent and audio focus are both required before opening capture. */
internal class MediaLease {
    private var foreground = false
    private var ended = false
    private var mic = false
    private var camera = false
    private var focus = false

    fun begin(microphoneOptIn: Boolean) {
        check(!foreground && !ended)
        foreground = true
        mic = microphoneOptIn
    }

    fun focusGranted() {
        check(foreground)
        focus = true
    }

    fun camera(enabled: Boolean) {
        check(!enabled || foreground && focus)
        camera = enabled
    }

    fun allows(use: MediaUse): Boolean = foreground && when (use) {
        MediaUse.Playback -> true
        MediaUse.Microphone -> mic && focus
        MediaUse.Camera -> camera && focus
    }

    fun close() {
        foreground = false
        ended = true
        mic = false
        camera = false
        focus = false
    }
}
