package dev.hird.android.core

import android.util.Log

/**
 * The HIRD window controller compiled into the app (`crates/hird-android`, `libhird_android.so`).
 * The same controller the Windows renderer drives through pipes; here frames and commands cross
 * JNI. The library is optional while it is being built: [available] says whether it loaded.
 */
object NativeController {
    /**
     * Whether the library is packaged, without loading it: loading 28 MB of native code is for
     * the frame thread, not the UI thread (invariant 7).
     */
    fun packaged(): Boolean =
        (NativeController::class.java.classLoader as? dalvik.system.BaseDexClassLoader)?.findLibrary("hird_android") != null

    val available: Boolean = try {
        System.loadLibrary("hird_android")
        true
    } catch (e: UnsatisfiedLinkError) {
        Log.i("hird", "libhird_android is not packaged; using the dev transport")
        false
    }

    /** Starts a controller with a JSON config; returns its handle. */
    external fun start(configJson: String): Long

    /** Queues one JSON command (`{"command": …, "payload": …}`). Never blocks on the controller. */
    external fun command(handle: Long, json: String)

    /** The next view frame, or null when none is ready. */
    external fun pollFrame(handle: Long): String?

    /** Waits up to [timeoutMs] for the next view frame. Called on a background thread only. */
    external fun waitFrame(handle: Long, timeoutMs: Long): String?
    external fun desktopTile(handle: Long): java.nio.ByteBuffer?

    // All four run on the same playback worker. The AAudio callback stays native.
    external fun desktopAudioStart(handle: Long, tryNative: Boolean): Int
    external fun desktopAudioStop()
    external fun desktopAudioHealthy(): Boolean
    external fun desktopAudioRead(block: ShortArray): Boolean

    /** Resolves the manifest entry on the update worker. A null build checks the latest release. */
    external fun resolveUpdate(build: String?): String

    /** Computes update offers across this phone's saved hub controllers. */
    external fun updateOffers(ownBuild: String, hubsJson: String, latestBuild: String?): String

    /** Formats the ongoing notification across this phone's saved hub controllers. */
    external fun ongoing(hubsJson: String): String

    /** On-demand synthetic codec and disabled device gate check. Available in debug JNI builds. */
    external fun teamsMediaSynthetic(host: org.slimcore.media.MediaHost, codec: Class<*>)

    external fun stop(handle: Long)
}
