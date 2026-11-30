package dev.yaac.android.core

import android.content.Context
import android.webkit.URLUtil
import java.io.File
import java.net.HttpURLConnection
import java.net.InetSocketAddress
import java.net.Proxy
import java.net.URI
import java.util.UUID

internal object BrowserDownloads {
    private const val MAX_BYTES = 64L * 1024 * 1024

    /** The same proxy as the page for local addresses. Share only a complete download. */
    fun start(
        app: Context, route: BrowserRoute, endpoint: String?, url: String,
        agent: String, disposition: String?, mime: String?, cookie: String?,
    ): Result<File> = runCatching {
        val proxy = when (route) {
            BrowserRoute.Tunnel -> {
                val port = URI(requireNotNull(endpoint)).port
                Proxy(Proxy.Type.SOCKS, InetSocketAddress("127.0.0.1", port))
            }
            BrowserRoute.Direct -> Proxy.NO_PROXY
            BrowserRoute.Blocked -> error("This download address is blocked")
        }
        val folder = File(app.cacheDir, "picked/${UUID.randomUUID()}")
        val name = URLUtil.guessFileName(url, disposition, mime).substringAfterLast('/').substringAfterLast('\\')
            .take(160).takeUnless { it.isBlank() || it in listOf(".", "..") } ?: "download"
        val file = File(folder, name)
        val connection = URI(url).toURL().openConnection(proxy) as HttpURLConnection
        try {
            connection.instanceFollowRedirects = false
            connection.connectTimeout = 15_000
            connection.readTimeout = 15_000
            connection.setRequestProperty("User-Agent", agent)
            cookie?.let { connection.setRequestProperty("Cookie", it) }
            check(connection.responseCode in 200..299) { "Download returned HTTP ${connection.responseCode}" }
            check(connection.contentLengthLong <= MAX_BYTES) { "The download exceeds 64 MB" }
            check(folder.mkdirs()) { "The download folder could not be created" }
            connection.inputStream.use { input ->
                file.outputStream().use { out ->
                    val buffer = ByteArray(32 * 1024)
                    var total = 0L
                    while (true) {
                        val n = input.read(buffer)
                        if (n == -1) break
                        total += n
                        check(total <= MAX_BYTES) { "The download exceeds 64 MB" }
                        out.write(buffer, 0, n)
                    }
                }
            }
            file
        } catch (e: Exception) {
            folder.deleteRecursively()
            throw e
        } finally {
            connection.disconnect()
        }
    }
}
