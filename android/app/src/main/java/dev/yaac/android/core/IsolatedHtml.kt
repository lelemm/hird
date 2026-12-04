package dev.yaac.android.core

import android.annotation.SuppressLint
import android.content.Context
import android.content.MutableContextWrapper
import android.graphics.Bitmap
import android.net.http.SslError
import android.os.Handler
import android.os.Message
import android.view.KeyEvent
import android.view.MotionEvent
import android.webkit.RenderProcessGoneDetail
import android.webkit.SslErrorHandler
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.webkit.ProfileStore
import androidx.webkit.WebViewCompat
import java.io.File
import java.util.UUID

internal data class HtmlPermissions(val javascript: Boolean, val network: Boolean) {
    /** Delivered in the intercepted snapshot response, where Chromium enforces sandbox. */
    val policy: String get() {
        val scriptGrant = if (javascript) " allow-scripts" else ""
        val remote = if (network) " http: https:" else ""
        val scripts = if (javascript) "'unsafe-inline' 'unsafe-eval' data: blob:$remote" else "'none'"
        val connections = if (network) "http: https: ws: wss:" else "'none'"
        val media = if (network) "data: http: https:" else "'none'"
        return "sandbox$scriptGrant; default-src 'none'; script-src $scripts; " +
            "style-src 'unsafe-inline'$remote; img-src data:$remote; font-src data:$remote; " +
            "media-src $media; connect-src $connections; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    }
}

internal class IsolatedHtml(
    app: Context,
    private val main: Handler,
    path: String,
    val permissions: HtmlPermissions,
    private val report: (String?) -> Unit,
    private val link: (String) -> Unit,
    private val renderGone: () -> Unit,
) {
    private val cache = app.cacheDir
    private val snapshot = File(path)
    private val profile = "yaac-html-${UUID.randomUUID()}"
    val view = WebView(MutableContextWrapper(app))
    private var destroyed = false

    @SuppressLint("SetJavaScriptEnabled", "ClickableViewAccessibility")
    fun load(scrollX: Int, scrollY: Int) {
        WebViewCompat.setProfile(view, profile)
        val storage = WebViewCompat.getProfile(view)
        storage.cookieManager.setAcceptCookie(false)
        storage.serviceWorkerController.serviceWorkerWebSettings.apply {
            allowFileAccess = false
            allowContentAccess = false
            blockNetworkLoads = true
        }
        view.settings.apply {
            javaScriptEnabled = permissions.javascript
            javaScriptCanOpenWindowsAutomatically = false
            domStorageEnabled = false
            allowFileAccess = false
            allowContentAccess = false
            blockNetworkLoads = !permissions.network
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            cacheMode = WebSettings.LOAD_NO_CACHE
            setSupportMultipleWindows(false)
            // Avoid sending an isolated document's destinations to a Safe Browsing service.
            if (!permissions.network) safeBrowsingEnabled = false
        }
        if (permissions.javascript) {
            // CSP controls resource types and frames. WebRTC is outside the URL loader.
            WebViewCompat.addDocumentStartJavaScript(view, DISABLE_REALTIME, setOf("*"))
        }
        view.webChromeClient = WebChromeClient()
        view.setDownloadListener { _, _, _, _, _ -> }
        view.webViewClient = object : WebViewClient() {
            override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
                val url = request.url.toString().substringBefore('#')
                if (request.isForMainFrame && request.method == "GET" && url == SOURCE_URL) {
                    val input = runCatching {
                        // This callback runs on WebView's loader thread. Only the controller's
                        // own snapshot in the application cache may be streamed into the page.
                        val file = snapshot.canonicalFile
                        check(file.parentFile == cache.canonicalFile && file.name.startsWith("YAAC-document-"))
                        check(file.extension == "html" || file.extension == "htm")
                        file.inputStream()
                    }.onFailure { main.post {
                        failed = true
                        report("The HTML snapshot could not be read.")
                    } }.getOrNull()
                    return if (input == null) blocked() else WebResourceResponse("text/html", "UTF-8", 200, "OK",
                        mapOf("Content-Type" to "text/html; charset=UTF-8",
                            "Content-Security-Policy" to permissions.policy, "Cache-Control" to "no-store",
                            "Referrer-Policy" to "no-referrer", "X-DNS-Prefetch-Control" to "off",
                            "Permissions-Policy" to "camera=(), microphone=(), geolocation=(), payment=(), usb=()"), input)
                }
                if (!request.isForMainFrame && permissions.network && request.url.host != "artifact.invalid"
                    && (request.url.scheme == "https" || request.url.scheme == "http")) return null
                return blocked()
            }

            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean =
                !request.isForMainFrame || request.url.toString().substringBefore('#') != SOURCE_URL

            override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
                if (url.substringBefore('#') != SOURCE_URL) {
                    view.stopLoading()
                }
            }

            private var failed = false
            override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
                if (request.isForMainFrame) {
                    failed = true
                    report(error.description.toString())
                }
            }

            override fun onPageFinished(view: WebView, url: String) {
                if (failed || url.substringBefore('#') != SOURCE_URL) return
                report(null)
                if (scrollX != 0 || scrollY != 0) view.postVisualStateCallback(0, object : WebView.VisualStateCallback() {
                    override fun onComplete(requestId: Long) {
                        if (!destroyed) view.scrollTo(scrollX, scrollY)
                    }
                })
            }

            override fun onReceivedSslError(view: WebView, handler: SslErrorHandler, error: SslError) {
                handler.cancel()
            }

            override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                renderGone()
                return true
            }
        }
        view.setOnLongClickListener { requestLink() }
        view.setOnTouchListener { _, event ->
            if (event.actionMasked == MotionEvent.ACTION_UP && event.metaState and KeyEvent.META_CTRL_ON != 0) {
                requestLink()
            } else false
        }
        view.loadUrl(SOURCE_URL)
    }

    private fun requestLink(): Boolean {
        val hit = view.hitTestResult
        if (hit.type != WebView.HitTestResult.SRC_ANCHOR_TYPE && hit.type != WebView.HitTestResult.SRC_IMAGE_ANCHOR_TYPE) return false
        val handler = Handler(main.looper) { message ->
            message.data.getString("url")?.let(link)
            true
        }
        view.requestFocusNodeHref(Message.obtain(handler))
        return true
    }

    fun destroy() {
        destroyed = true
        view.destroy()
        runCatching { ProfileStore.getInstance().deleteProfile(profile) }
    }

    companion object {
        private const val SOURCE_URL = "https://artifact.invalid/document"
        private fun blocked() = WebResourceResponse("text/plain", "UTF-8", 403, "Blocked", emptyMap(), "".byteInputStream())
        private const val DISABLE_REALTIME = """(() => {
          for (const key of ["RTCPeerConnection", "webkitRTCPeerConnection", "WebTransport", "RTCDataChannel"]) {
            Object.defineProperty(globalThis, key, {value: undefined, configurable: false, writable: false});
          }
        })();"""
    }
}
