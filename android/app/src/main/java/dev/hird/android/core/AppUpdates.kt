package dev.hird.android.core

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.FileProvider
import dev.hird.android.BuildConfig
import java.io.File
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.Executors

/** The Android artifact selected from the exact release manifest by the native resolver. */
class VerifiedApk private constructor(val build: BuildLabel, val name: String, val url: String, val size: Long, val sha256: String) {
    companion object {
        fun parse(json: String, expected: BuildLabel?): VerifiedApk {
            val value = FrameJson.parseToJsonElement(json)
            val build = BuildLabel.parse(value["build"].text)
            require(build?.number?.let { it > 0 } == true && (expected == null || build == expected)) {
                "The Android APK does not match the requested build."
            }
            val name = value["name"].text.orEmpty()
            require(name.endsWith(".apk") && '/' !in name && '\\' !in name && !name.startsWith('.')) {
                "The manifest has no valid Android APK."
            }
            val url = value["url"].text.orEmpty()
            val address = URI(url)
            require(address.scheme == "https" && address.host != null) { "The APK URL must use HTTPS." }
            val size = value["size"].long ?: 0
            require(size > 0) { "The manifest has no APK size." }
            val sha = value["sha256"].text.orEmpty()
            require(sha.length == 64 && sha.all { it in '0'..'9' || it in 'a'..'f' }) {
                "The manifest has no valid APK SHA-256."
            }
            return VerifiedApk(requireNotNull(build), name, url, size, sha)
        }
    }

    fun verify(file: File) {
        require(file.length() == size) { "The APK size does not match the manifest." }
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buf = ByteArray(64 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                digest.update(buf, 0, n)
            }
        }
        require(digest.hex() == sha256) { "The APK SHA-256 does not match the manifest." }
    }
}

private fun MessageDigest.hex(): String = digest().joinToString("") { "%02x".format(it) }

/**
 * Finding, downloading and installing another build of this app (docs/14-android.md, Updates).
 * Network work runs on one worker thread; state changes are posted to the main thread, so
 * Compose reads [state] without locks (invariant 7). Nothing is downloaded or installed without
 * a tap. The APK goes to the cache (`cache/updates/`, covered by `hird_bridge_paths.xml`) and is
 * handed to the system installer through the app's FileProvider.
 */
object AppUpdates {
    sealed interface State {
        data object Idle : State
        data class Checking(val what: String) : State
        /** [release]'s APK for [build]; [forHub] when it is the hub's build. */
        data class Found(val build: BuildLabel, val release: Release, val apk: ReleaseAsset, val forHub: Boolean, val verified: VerifiedApk? = null) : State
        data class None(val message: String) : State
        data class Downloading(val build: BuildLabel, val done: Long, val total: Long) : State
        data class Ready(val build: BuildLabel, val file: File, val apk: VerifiedApk) : State
        data class Failed(val message: String) : State
    }

    var state: State by mutableStateOf(State.Idle)
        private set
    /** The hub's build and this controller's, from the shell frame (`hub.build`, `build`). */
    var hubBuild: BuildLabel? by mutableStateOf(null)
        private set
    var ownBuild: BuildLabel? by mutableStateOf(BuildLabel.parse(BuildConfig.VERSION_NAME))
        private set
    var hubMismatch: Boolean by mutableStateOf(false)
        private set
    /** The newest release seen by Check for updates, shown beside the hub's. */
    var latest: Release? by mutableStateOf(null)
        private set
    var latestBuild: BuildLabel? by mutableStateOf(null)
        private set

    var latestCheck: LatestCheck by mutableStateOf(LatestCheck.Idle)
        private set

    private val worker = Executors.newSingleThreadExecutor { r -> Thread(r, "hird-updates").apply { isDaemon = true } }
    private val main = Handler(Looper.getMainLooper())
    private fun post(s: State) = main.post { state = s }

    /** From each shell frame: what this phone and the hub run. */
    fun observe(shell: kotlinx.serialization.json.JsonElement?, fallbackOwn: String) {
        val own = BuildLabel.parse(shell["build"].text) ?: BuildLabel.parse(fallbackOwn)
        val hub = BuildLabel.parse(shell["hub"]["build"].text)
        val mismatch = shell["hub"]["mismatch"].flag() || (hub != null && own != null && hub != own)
        if (own != ownBuild) ownBuild = own
        if (hub != hubBuild) hubBuild = hub
        if (mismatch != hubMismatch) hubMismatch = mismatch
    }

    private fun resolve(build: BuildLabel?): VerifiedApk {
        check(NativeController.available) { "The native updater is unavailable." }
        return VerifiedApk.parse(NativeController.resolveUpdate(build?.toString()), build)
    }

    /** Checks GitHub off the UI thread. Settings shows the result even when there is no offer. */
    fun checkLatest() {
        if (latestCheck == LatestCheck.Checking) return
        latestCheck = LatestCheck.Checking
        worker.execute {
            val result = runCatching { resolve(null).build }
            main.post {
                result.fold(
                    onSuccess = {
                        latestBuild = it
                        latestCheck = LatestCheck.Found(it)
                    },
                    // A failed refresh does not erase the last verified build or an existing offer.
                    onFailure = { latestCheck = LatestCheck.Failed(it.message ?: "Unknown error.") },
                )
            }
        }
    }

    private fun found(apk: VerifiedApk, forHub: Boolean): State.Found {
        val asset = ReleaseAsset(apk.name, apk.url, apk.size)
        val release = Release("", "HIRD ${apk.build}", listOf(asset))
        return State.Found(apk.build, release, asset, forHub, apk)
    }

    fun check(forHub: Boolean) {
        if (state is State.Checking || state is State.Downloading) return
        val wanted = hubBuild.takeIf { forHub }
        state = State.Checking(if (wanted != null) "Looking for HIRD $wanted…" else "Checking for updates…")
        worker.execute {
            post(runCatching {
                val apk = resolve(wanted)
                val f = found(apk, wanted != null)
                if (wanted == null) main.post {
                    latest = f.release
                    latestBuild = apk.build
                }
                f
            }.getOrElse { State.Failed(it.message ?: "The release could not be checked.") })
        }
    }

    /** Resolve and download the offered exact build with one tap. */
    fun downloadUpdate(context: Context, build: String) {
        if (state is State.Checking || state is State.Downloading) return
        val wanted = BuildLabel.parse(build) ?: return
        val dir = File(context.cacheDir, "updates")
        state = State.Checking("Looking for HIRD $wanted…")
        worker.execute {
            post(runCatching { fetch(dir, resolve(wanted)) }.getOrElse {
                State.Failed(it.message ?: "The APK download failed.")
            })
        }
    }

    /** Downloads only the manifest entry for the requested build. */
    fun download(context: Context, found: State.Found) {
        if (state is State.Checking || state is State.Downloading) return
        val dir = File(context.cacheDir, "updates")
        state = State.Checking("Looking for HIRD ${found.build}…")
        worker.execute {
            post(runCatching { fetch(dir, found.verified ?: resolve(found.build)) }.getOrElse {
                State.Failed(it.message ?: "The APK download failed.")
            })
        }
    }

    private fun fetch(dir: File, apk: VerifiedApk): State {
        dir.mkdirs()
        val file = File(dir, apk.name)
        val part = File.createTempFile("download-", ".part", dir)
        val digest = MessageDigest.getInstance("SHA-256")
        val conn = open(apk.url)
        try {
            if (conn.responseCode != 200) error("HTTP ${conn.responseCode}")
            require(conn.url.protocol == "https") { "The APK redirect must use HTTPS." }
            var done = 0L
            var shown = -1L
            conn.inputStream.use { input ->
                part.outputStream().use { out ->
                    val buf = ByteArray(64 * 1024)
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        done += n
                        require(done <= apk.size) { "The APK exceeds the manifest size." }
                        out.write(buf, 0, n)
                        digest.update(buf, 0, n)
                        val step = (100.0 * done / apk.size).toLong()
                        if (step != shown) {
                            shown = step
                            post(State.Downloading(apk.build, done, apk.size))
                        }
                    }
                }
            }
            require(done == apk.size) { "The APK size does not match the manifest." }
            require(digest.hex() == apk.sha256) { "The APK SHA-256 does not match the manifest." }
            if (!part.renameTo(file)) error("Could not save the APK.")
            return State.Ready(apk.build, file, apk)
        } finally {
            part.delete()
            conn.disconnect()
        }
    }

    /**
     * Hands the APK to the system installer. Without "Install unknown apps" for HIRD, opens that
     * setting first; the user comes back and taps Install again.
     */
    fun install(activity: Activity, ready: State.Ready) {
        if (state != ready) return
        val pm = activity.packageManager
        if (!pm.canRequestPackageInstalls()) {
            activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${activity.packageName}")))
            return
        }
        state = State.Checking("Verifying the APK…")
        worker.execute {
            val verified = runCatching { ready.apk.verify(ready.file) }
            main.post {
                verified.fold(
                    onSuccess = {
                        runCatching {
                            val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.hird.files", ready.file)
                            val intent = Intent(Intent.ACTION_VIEW).setDataAndType(uri, "application/vnd.android.package-archive")
                                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
                            activity.startActivity(intent)
                        }.fold(
                            onSuccess = { state = ready },
                            onFailure = { state = State.Failed("No installer opened the app: ${it.message}") }
                        )
                    },
                    onFailure = { state = State.Failed(it.message ?: "APK verification failed.") }
                )
            }
        }
    }

    /** Whether "Install unknown apps" is allowed for HIRD. */
    fun canInstall(context: Context): Boolean = context.packageManager.canRequestPackageInstalls()

    fun dismiss() {
        if (state !is State.Checking && state !is State.Downloading) state = State.Idle
    }

    private fun open(url: String): HttpURLConnection = (URL(url).openConnection() as HttpURLConnection).apply {
        connectTimeout = 10_000
        readTimeout = 30_000
        instanceFollowRedirects = true
        // The generic agent the desktop updater uses (docs/install.md#updating); no token.
        setRequestProperty("User-Agent", "hird-updater")
        setRequestProperty("Accept", "application/octet-stream")
    }

}
