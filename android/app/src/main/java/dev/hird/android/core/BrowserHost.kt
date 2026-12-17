package dev.hird.android.core

import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.content.MutableContextWrapper
import android.graphics.Bitmap
import android.graphics.Canvas
import android.net.Uri
import android.net.http.SslError
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Base64
import android.util.Log
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.webkit.ConsoleMessage
import android.webkit.CookieManager
import android.webkit.WebStorage
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import android.webkit.RenderProcessGoneDetail
import android.webkit.SslErrorHandler
import android.webkit.ServiceWorkerController
import android.webkit.ServiceWorkerWebSettings
import android.webkit.PermissionRequest
import android.webkit.ValueCallback
import android.webkit.WebResourceResponse
import android.widget.FrameLayout
import androidx.compose.runtime.mutableStateMapOf
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebMessageCompat
import androidx.webkit.WebStorageCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.util.UUID
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.concurrent.Executor

/** Runs the selected controller's WebViews on the main thread. The WebView proxy is process-wide. */
object BrowserHost {
    private const val LOAD_LIMIT_MS = 20_000L
    private const val LOAD_GRACE_MS = 1_500L
    private const val MAX_ENTRIES = 1000
    /** Off-screen size for a tab an agent drives while it is not shown. */
    private const val HIDDEN_W = 1080
    private const val HIDDEN_H = 1920

    private val main = Handler(Looper.getMainLooper())
    private val mainExecutor = Executor { main.post(it) }
    private val worker = Executors.newFixedThreadPool(2)
    private val encoder = Executors.newSingleThreadExecutor()
    private val tabs = HashMap<Long, Tab>()
    private val htmlTabs = HashMap<Long, Pair<Long, IsolatedHtml>>()
    private val views = mutableStateMapOf<Long, WebView>()
    private var source: Controller? = null
    private var profileKey = ""
    private var proxy: String? = null
    private var nextState: JSONObject? = null
    private var configuring = false
    private var isolatedStore: String? = null
    private var activeWorkers: ServiceWorkerWebSettings? = null
    private var rejectedProxy: String? = null
    private val calls = ArrayDeque<JSONObject>()
    private var foreground = false
    private val pausedViews = HashSet<WebView>()
    private var timersPaused = false
    private var activeCalls = 0

    private data class Reply(val generation: Long, val complete: (JSONObject) -> Unit)

    private class Tab(val id: Long, val view: WebView, val cookies: CookieManager) {
        var nav = 0L
        var generation = 0L
        var loading = false
        var error: String? = null
        var url = ""
        var lastActivity = SystemClock.uptimeMillis()
        val console = ArrayList<Pair<Long, JSONObject>>()
        val network = ArrayList<Pair<Long, JSONObject>>()
        var seq = 0L
        val replies = HashMap<String, Reply>()
    }

    private val features by lazy {
        listOf(WebViewFeature.PROXY_OVERRIDE, WebViewFeature.PROXY_OVERRIDE_REVERSE_BYPASS,
            WebViewFeature.MULTI_PROFILE, WebViewFeature.DELETE_BROWSING_DATA,
            WebViewFeature.DOCUMENT_START_SCRIPT, WebViewFeature.WEB_MESSAGE_LISTENER)
            .associateWith { runCatching { WebViewFeature.isFeatureSupported(it) }.getOrDefault(false) }
    }

    private val profiles: Boolean get() = features[WebViewFeature.MULTI_PROFILE] == true

    /** Querying the provider can load WebView's implementation. Keep it off Main. */
    fun enable(controller: Controller) {
        worker.execute {
            val proxy = features[WebViewFeature.PROXY_OVERRIDE] == true && features[WebViewFeature.PROXY_OVERRIDE_REVERSE_BYPASS] == true
            val bridge = features[WebViewFeature.DOCUMENT_START_SCRIPT] == true && features[WebViewFeature.WEB_MESSAGE_LISTENER] == true
            if (proxy && bridge && (profiles || features[WebViewFeature.DELETE_BROWSING_DATA] == true)) {
                main.post {
                    controller.sendBrowser("shell.browserHost",
                        JSONObject().put("isolatedHtml", profiles && controller.allowsLocalSnapshots))
                }
            } else {
                Log.w("hird-browser", "WebView is missing browser capabilities: ${features.filterValues { !it }.keys}")
            }
        }
    }

    /** Compose observes this map so a view created after the proxy becomes ready is mounted. */
    fun attach(tab: Long, box: FrameLayout) {
        val view = views[tab]
        if (view != null && view.parent === box) return
        box.removeAllViews()
        if (view != null) {
            (view.parent as? ViewGroup)?.removeView(view)
            (view.context as MutableContextWrapper).baseContext = box.context
            box.addView(view, FrameLayout.LayoutParams(-1, -1))
        }
    }

    fun detach(box: FrameLayout) {
        val view = box.getChildAt(0)
        box.removeAllViews()
        (view?.context as? MutableContextWrapper)?.baseContext = box.context.applicationContext
    }

    fun select(controller: Controller?, profile: String = "") {
        if (source === controller) return
        destroyTabs()
        val old = source
        while (calls.isNotEmpty()) fail(old, calls.removeFirst(), "The phone is showing another hub")
        source = controller
        profileKey = profile
        nextState = controller?.browserFrame
        reconcile()
    }

    fun controllerStopped(controller: Controller) {
        controller.browserFrame = null
        if (source === controller) select(null)
    }

    fun setForeground(on: Boolean) {
        if (foreground == on) return
        foreground = on
        syncPause()
    }

    private fun pauseViews() {
        for (view in views.values) {
            if (pausedViews.add(view)) view.onPause()
        }
        if (!timersPaused && views.isNotEmpty()) {
            views.values.first().pauseTimers()
            timersPaused = true
        }
    }

    private fun resumeViews() {
        if (timersPaused) {
            (pausedViews.firstOrNull() ?: views.values.firstOrNull())?.resumeTimers()
            timersPaused = false
        }
        if (pausedViews.isEmpty()) return
        for (view in pausedViews) view.onResume()
        pausedViews.clear()
    }

    private fun syncPause() {
        if (foreground || activeCalls > 0 || calls.isNotEmpty()) resumeViews()
        else if (views.isNotEmpty()) pauseViews()
    }

    /** Frames are already dispatched to Main in transport order by Controller. */
    fun onFrame(controller: Controller, frame: JSONObject) {
        frame.optJSONObject("browserHost")?.let {
            controller.browserFrame = it
            if (source === controller) {
                nextState = it
                reconcile()
            }
        }
        frame.optJSONObject("browserHostCall")?.let {
            if (source !== controller) fail(controller, it, "Open this hub on the phone to use its browser")
            else if (configuring) calls += it
            else onCall(it)
        }
        syncPause()
    }

    private fun fail(controller: Controller?, call: JSONObject, message: String) {
        controller?.sendBrowser("browser.hostResult", JSONObject().put("call", call.getLong("call")).put("error", message))
    }

    private fun sameTab(tab: Tab) = tabs[tab.id] === tab

    private fun event(tab: Tab, extra: JSONObject.() -> Unit) {
        if (!sameTab(tab)) return
        val payload = JSONObject().put("tab", tab.id).apply(extra)
        source?.sendBrowser("browser.hostEvent", payload)
    }

    private fun destroy(tab: Tab) {
        if (timersPaused && views.isEmpty()) {
            tab.view.resumeTimers()
            timersPaused = false
        }
        pausedViews.remove(tab.view)
        (tab.view.parent as? ViewGroup)?.removeView(tab.view)
        val replies = tab.replies.values.toList()
        tab.replies.clear()
        replies.forEach { it.complete(JSONObject().put("error", "The browser tab closed")) }
        tab.view.destroy()
    }

    private fun destroyHtml(id: Long) {
        val tab = htmlTabs.remove(id)?.second ?: return
        pausedViews.remove(tab.view)
        views.remove(id)
        if (timersPaused && views.isEmpty()) {
            tab.view.resumeTimers()
            timersPaused = false
        }
        (tab.view.parent as? ViewGroup)?.removeView(tab.view)
        tab.destroy()
    }

    private fun destroyTabs() {
        if (timersPaused) {
            (pausedViews.firstOrNull() ?: views.values.firstOrNull())?.resumeTimers()
            timersPaused = false
        }
        // A service worker can outlive its WebView. Suspend its network before changing the
        // process proxy, even when the old profile's cookies and caches are kept.
        activeWorkers?.blockNetworkLoads = true
        activeWorkers = null
        htmlTabs.keys.toList().forEach(::destroyHtml)
        views.clear()
        val old = tabs.values.toList()
        tabs.clear()
        old.forEach(::destroy)
        pausedViews.clear()
    }

    private fun reconcile() {
        if (configuring) return
        val state = nextState
        val wanted = state?.optString("proxy")?.takeIf { !state.isNull("proxy") }
        if (wanted != null && wanted == rejectedProxy) return
        if (state != null && wanted != null && !profiles) {
            val profile = profileName(state.getString("target"))
            if (isolatedStore != profile) {
                // Await full deletion before a different target can use a single-profile WebView.
                destroyTabs()
                ServiceWorkerController.getInstance().serviceWorkerWebSettings.blockNetworkLoads = true
                configuring = true
                WebStorageCompat.deleteBrowsingData(WebStorage.getInstance(), mainExecutor) {
                    isolatedStore = profile
                    configuring = false
                    reconcile()
                }
                return
            }
        }
        if (wanted != proxy) {
            destroyTabs()
            configuring = true
            val controller = ProxyController.getInstance()
            val done = Runnable {
                proxy = wanted
                configuring = false
                reconcile()
            }
            try {
                if (wanted == null) controller.clearProxyOverride(mainExecutor, done)
                else {
                    val config = ProxyConfig.Builder().addProxyRule(wanted).removeImplicitRules()
                        .setReverseBypassEnabled(true)
                    BrowserProxyRules.forEach(config::addBypassRule)
                    controller.setProxyOverride(config.build(), mainExecutor, done)
                }
                rejectedProxy = null
            } catch (e: RuntimeException) {
                configuring = false
                rejectedProxy = wanted
                while (calls.isNotEmpty()) fail(source, calls.removeFirst(), "WebView could not set its preview proxy")
                state?.optJSONArray("tabs")?.let { entries ->
                    for (i in 0 until entries.length()) {
                        val tab = entries.getJSONObject(i)
                        hostError(tab.getLong("tab"), "WebView could not set its preview proxy", tab.optLong("nav"))
                    }
                }
            }
            return
        }
        if (state != null && wanted != null) applyState(state)
        while (calls.isNotEmpty()) onCall(calls.removeFirst())
        syncPause()
    }

    private fun applyState(state: JSONObject) {
        val entries = state.optJSONArray("tabs") ?: JSONArray()
        val listed = HashSet<Long>()
        for (i in 0 until entries.length()) {
            val e = entries.getJSONObject(i)
            val id = e.getLong("tab")
            listed += id
            val nav = e.optLong("nav")
            if (e.optJSONObject("html") != null) {
                loadHtml(id, nav, e)
                continue
            }
            val existing = tabs[id]
            val tab = existing ?: runCatching { newTab(id, state.getString("target")) }.getOrElse {
                tabs.remove(id)?.let(::destroy)
                views.remove(id)
                hostError(id, "WebView could not start a browser tab")
                null
            } ?: continue
            if (existing == null || nav > tab.nav) {
                tab.nav = nav
                val history = e.optString("history").takeIf { existing != null && !e.isNull("history") }
                runCatching { load(tab, e.getString("url"), history) }.onFailure {
                    event(tab) { put("error", it.message ?: "Could not navigate").put("loading", false) }
                }
            }
        }
        (htmlTabs.keys - listed).forEach(::destroyHtml)
        (tabs.keys - listed).forEach {
            views.remove(it)
            tabs.remove(it)?.let(::destroy)
        }
    }

    private fun loadHtml(id: Long, nav: Long, entry: JSONObject) {
        val controller = source ?: return
        val old = htmlTabs[id]
        if (old?.first == nav) return
        val existing = old?.second
        val x = existing?.view?.scrollX ?: 0
        val y = existing?.view?.scrollY ?: 0
        destroyHtml(id)
        fun event(error: String?) {
            controller.sendBrowser("browser.hostEvent", JSONObject().put("tab", id).put("nav", nav)
                .put("loading", false).put("error", error ?: JSONObject.NULL))
        }
        if (!profiles || !controller.allowsLocalSnapshots) {
            event("This WebView cannot open an isolated HTML snapshot.")
            return
        }
        val app = PlatformBridge.context()?.applicationContext ?: return
        val options = entry.getJSONObject("html")
        val permissions = HtmlPermissions(options.getBoolean("javascript"), options.getBoolean("network"))
        fun live() = source === controller && htmlTabs[id]?.first == nav
        runCatching {
            val tab = IsolatedHtml(app, main, options.getString("path"), permissions,
                report = { error -> if (live()) event(error) },
                link = { url ->
                    if (live()) controller.sendBrowser("browser.htmlLink", JSONObject()
                        .put("thread", entry.getString("thread")).put("tab", id)
                        .put("data", JSONObject().put("nav", nav).put("url", url)))
                },
                renderGone = {
                    if (live()) {
                        destroyHtml(id)
                        event("The WebView renderer closed. Reload to try again.")
                    }
                })
            htmlTabs[id] = nav to tab
            views[id] = tab.view
            tab.load(x, y)
        }.onFailure {
            destroyHtml(id)
            event("WebView could not start an isolated HTML tab.")
        }
    }

    private fun hostError(id: Long, message: String, nav: Long? = null) {
        source?.sendBrowser("browser.hostEvent", JSONObject().put("tab", id).put("nav", nav)
            .put("error", message).put("loading", false))
    }

    private fun load(tab: Tab, url: String?, history: String?) {
        when (history) {
            "back" -> if (tab.view.canGoBack()) { tab.loading = true; tab.view.goBack() }
            "forward" -> if (tab.view.canGoForward()) { tab.loading = true; tab.view.goForward() }
            "reload" -> if (tab.view.url != null) { tab.loading = true; tab.view.reload() }
            "stop" -> {
                tab.view.stopLoading()
                tab.loading = false
                event(tab) { put("loading", false) }
            }
            null -> if (url != null) {
                require(BrowserRoute.forUrl(url) != BrowserRoute.Blocked) { "Enter an HTTP or HTTPS address" }
                tab.loading = true
                tab.error = null
                tab.url = url
                tab.view.loadUrl(url)
            }
        }
    }

    private fun profileName(target: String): String {
        val profile = MessageDigest.getInstance("SHA-256").digest("$profileKey\u0000$target".toByteArray())
        return "hird-" + Base64.encodeToString(profile, Base64.URL_SAFE or Base64.NO_WRAP or Base64.NO_PADDING)
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun newTab(id: Long, target: String): Tab? {
        val app = PlatformBridge.context()?.applicationContext ?: return null
        val view = WebView(MutableContextWrapper(app))
        val profile = if (profiles) {
            WebViewCompat.setProfile(view, profileName(target))
            WebViewCompat.getProfile(view)
        } else null
        val cookies = profile?.cookieManager ?: CookieManager.getInstance()
        if (activeWorkers == null) {
            val settings = (profile?.serviceWorkerController ?: ServiceWorkerController.getInstance()).serviceWorkerWebSettings
            settings.allowFileAccess = false
            settings.allowContentAccess = false
            settings.blockNetworkLoads = false
            activeWorkers = settings
        }
        val tab = Tab(id, view, cookies)
        tabs[id] = tab
        views[id] = view
        view.settings.javaScriptEnabled = true
        view.settings.domStorageEnabled = true
        view.settings.allowFileAccess = false
        view.settings.allowContentAccess = false
        view.settings.mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_NEVER_ALLOW
        view.settings.javaScriptCanOpenWindowsAutomatically = false
        // As on desktop, a user-opened link can stay in this tab.
        view.settings.setSupportMultipleWindows(false)
        cookies.setAcceptThirdPartyCookies(view, false)
        WebViewCompat.addDocumentStartJavaScript(view, START_SCRIPT, setOf("http://*", "https://*"))
        WebViewCompat.addWebMessageListener(view, "hirdHost", setOf("http://*", "https://*")) { _, message: WebMessageCompat, _, isMainFrame: Boolean, _ ->
            if (!sameTab(tab)) return@addWebMessageListener
            val data = message.data?.takeIf { it.length < 1_000_000 } ?: return@addWebMessageListener
            val m = runCatching { JSONObject(data) }.getOrNull() ?: return@addWebMessageListener
            when (m.optString("type")) {
                "result" -> if (isMainFrame) {
                    val token = m.optString("token")
                    tab.replies[token]?.takeIf { it.generation == tab.generation }?.let {
                        tab.replies.remove(token)
                        it.complete(m)
                    }
                }
                "net" -> m.optJSONObject("entry")?.let { record(tab.network, tab, it) }
            }
        }
        view.webViewClient = object : WebViewClient() {
            override fun onPageStarted(v: WebView, url: String, favicon: Bitmap?) {
                if (BrowserRoute.forUrl(url) == BrowserRoute.Blocked) return
                tab.generation += 1
                tab.loading = true
                tab.error = null
                tab.url = url
                tab.lastActivity = SystemClock.uptimeMillis()
                event(tab) { put("url", url).put("loading", true).put("error", JSONObject.NULL) }
            }
            override fun onPageFinished(v: WebView, url: String) {
                tab.loading = false
                tab.lastActivity = SystemClock.uptimeMillis()
                event(tab) {
                    if (BrowserRoute.forUrl(url) != BrowserRoute.Blocked) put("url", url)
                    put("title", v.title ?: "").put("loading", false).put("back", v.canGoBack()).put("forward", v.canGoForward())
                }
            }
            override fun onReceivedError(v: WebView, request: WebResourceRequest, error: WebResourceError) {
                val entry = JSONObject().put("url", request.url.toString()).put("method", request.method).put("error", error.description.toString())
                record(tab.network, tab, entry)
                if (request.isForMainFrame) {
                    tab.loading = false
                    tab.error = error.description.toString()
                    event(tab) { put("error", tab.error).put("loading", false) }
                }
            }
            override fun doUpdateVisitedHistory(v: WebView, url: String, isReload: Boolean) {
                if (BrowserRoute.forUrl(url) != BrowserRoute.Blocked) {
                    tab.url = url
                    event(tab) { put("url", url).put("back", v.canGoBack()).put("forward", v.canGoForward()) }
                }
            }

            override fun onReceivedSslError(v: WebView, handler: SslErrorHandler, error: SslError) {
                handler.cancel()
                if (error.url == tab.url) {
                    tab.error = "WebView could not verify the site's certificate"
                    tab.loading = false
                    event(tab) { put("error", tab.error).put("loading", false) }
                }
            }

            override fun onReceivedHttpError(v: WebView, request: WebResourceRequest, response: WebResourceResponse) {
                record(tab.network, tab, JSONObject().put("url", request.url.toString())
                    .put("method", request.method).put("status", response.statusCode))
            }

            override fun shouldOverrideUrlLoading(v: WebView, request: WebResourceRequest): Boolean {
                val url = request.url.toString()
                return when (request.url.scheme) {
                    "http", "https" -> BrowserRoute.forUrl(url) == BrowserRoute.Blocked
                    "about", "blob", "data" -> request.isForMainFrame
                    else -> true
                }
            }

            override fun shouldInterceptRequest(v: WebView, request: WebResourceRequest): WebResourceResponse? =
                if (request.url.scheme in listOf("file", "content")) {
                    WebResourceResponse("text/plain", "UTF-8", 403, "Forbidden", emptyMap(), null)
                } else null

            override fun onRenderProcessGone(v: WebView, detail: RenderProcessGoneDetail): Boolean {
                tab.error = "The browser renderer closed"
                event(tab) { put("error", tab.error).put("loading", false) }
                if (sameTab(tab)) {
                    views.remove(id)
                    tabs.remove(id)
                    destroy(tab)
                }
                return true
            }
        }
        view.webChromeClient = object : WebChromeClient() {
            override fun onPermissionRequest(request: PermissionRequest) = request.deny()

            override fun onShowFileChooser(v: WebView, callback: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
                worker.execute {
                    val uris = PlatformBridge.pickBrowserFiles(params.acceptTypes, params.mode == FileChooserParams.MODE_OPEN_MULTIPLE)
                    main.post { callback.onReceiveValue(uris.takeIf { sameTab(tab) }) }
                }
                return true
            }

            override fun onReceivedTitle(v: WebView, title: String) {
                event(tab) { put("title", title) }
            }
            override fun onConsoleMessage(m: ConsoleMessage): Boolean {
                val level = when (m.messageLevel()) {
                    ConsoleMessage.MessageLevel.ERROR -> "error"
                    ConsoleMessage.MessageLevel.WARNING -> "warning"
                    ConsoleMessage.MessageLevel.DEBUG -> "debug"
                    else -> "log"
                }
                record(tab.console, tab, JSONObject().put("level", level).put("text", m.message()))
                return true
            }
        }
        view.setDownloadListener { url, agent, disposition, mime, _ ->
            val route = BrowserRoute.forUrl(url)
            val activity = PlatformBridge.context() as? Activity
            if (route != BrowserRoute.Blocked && activity != null && HirdRuntime.shown) {
                AlertDialog.Builder(activity).setTitle("Download from browser?")
                    .setMessage(Uri.parse(url).host)
                    .setNegativeButton("Cancel", null)
                    .setPositiveButton("Download") { _, _ ->
                        if (sameTab(tab)) {
                            val cookie = tab.cookies.getCookie(url)
                            val endpoint = proxy
                            worker.execute {
                                val result = BrowserDownloads.start(app, route, endpoint, url, agent.orEmpty(), disposition, mime, cookie)
                                main.post {
                                    if (sameTab(tab)) result.fold(
                                        { PlatformBridge.shareBrowserDownload(it, mime) },
                                        { event(tab) { put("error", it.message ?: "Download failed") } },
                                    )
                                }
                            }
                        }
                    }.show()
            }
        }
        layOutHidden(tab)
        return tab
    }

    private fun record(list: ArrayList<Pair<Long, JSONObject>>, tab: Tab, entry: JSONObject) {
        if (entry.toString().length > 4096) return
        tab.lastActivity = SystemClock.uptimeMillis()
        tab.seq += 1
        list += tab.seq to entry
        if (list.size > MAX_ENTRIES) list.subList(0, list.size - MAX_ENTRIES).clear()
    }

    // ---- Agent calls ----------------------------------------------------------------------

    private fun onCall(c: JSONObject) {
        val controller = source
        val hasCall = c.has("call") && !c.isNull("call")
        val call = if (hasCall) runCatching { c.getLong("call") }.getOrNull() else null
        val action = c.optJSONObject("action")
        val kind = action?.optString("kind").orEmpty()
        if (call == null || action == null || kind.isEmpty() || !c.has("tab")) {
            if (call != null) fail(controller, c, "Invalid browser call payload")
            return
        }
        resumeViews()
        activeCalls += 1
        var finished = false
        fun finishCall() {
            if (finished) return
            finished = true
            activeCalls = (activeCalls - 1).coerceAtLeast(0)
            syncPause()
        }
        val tab = tabs[c.optLong("tab", -1L)]
        fun ok(result: JSONObject) {
            finishCall()
            if (source === controller && tab != null && sameTab(tab)) {
                result.put("kind", kind)
                if (result.toString().length > 900_000) {
                    fail(controller, c, "The browser result is too large")
                } else controller?.sendBrowser("browser.hostResult", JSONObject().put("call", call).put("result", result))
            } else fail(controller, c, "The browser tab closed")
        }
        fun fail(message: String) {
            finishCall()
            fail(controller, c, message)
        }
        if (tab == null) return fail("This tab is not running on the phone now")
        tab.lastActivity = SystemClock.uptimeMillis()
        val script = c.optString("script").takeIf { !c.isNull("script") && it.isNotEmpty() }
        fun loaded() {
            tab.error?.let { fail(it) } ?: ok(tabState(tab))
        }
        try {
            when (kind) {
                "open" -> afterLoad(tab, ::loaded)
                "navigate" -> {
                    val url = action.optString("url").takeIf { action.has("url") && !action.isNull("url") }
                    val history = if (url == null) action.optString("history", "reload") else null
                    load(tab, url, history)
                    afterLoad(tab, ::loaded)
                }
                "snapshot" -> run(tab, "($script)()", action, ::fail) { ok(JSONObject().put("tree", it.optString("value"))) }
                "eval" -> run(tab, action.getString("expression"), action, ::fail) { ok(JSONObject().put("value", it.opt("value") ?: JSONObject.NULL)) }
                "click" -> {
                    val at = { x: Double, y: Double -> tap(tab, x, y); ok(JSONObject()) }
                    if (script != null) run(tab, "($script)(A)", action, ::fail) { val p = it.getJSONObject("value"); at(p.getDouble("x"), p.getDouble("y")) }
                    else at(action.getDouble("x"), action.getDouble("y"))
                }
                "type" -> {
                    val focus = JSONObject(action.toString()).put("empty", action.optString("text").isEmpty())
                    run(tab, "($script)(A)", focus, ::fail) {
                        val value = action.optString("text")
                        if (value.isEmpty()) ok(JSONObject())
                        else run(tab, "document.execCommand('insertText', false, ${JSONObject.quote(value)})", action, ::fail) {
                            if (it.optBoolean("value")) ok(JSONObject()) else fail("The element did not accept text")
                        }
                    }
                }
                "press" -> {
                    val press = { if (key(tab, action.getString("key"))) ok(JSONObject()) else fail("Unknown key ${action.getString("key")}") }
                    if (script != null) run(tab, "($script)(A)", action, ::fail) { press() } else press()
                }
                "screenshot" -> {
                    val capture = { clip: JSONObject? ->
                        val bitmap = screenshot(tab, clip)
                        encoder.execute {
                            val data = runCatching {
                                val out = ByteArrayOutputStream()
                                check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)) { "Could not encode screenshot" }
                                check(out.size() < 675_000) { "The browser screenshot is too large" }
                                Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
                            }
                            bitmap.recycle()
                            main.post { data.fold({ ok(JSONObject().put("data", it)) }, { fail(it.message ?: "Screenshot failed") }) }
                        }
                    }
                    if (script != null) run(tab, "(function(a){const r=($script)(a);return {x:r.x-scrollX,y:r.y-scrollY,width:r.width,height:r.height}})(A)", action, ::fail) {
                        capture(it.getJSONObject("value"))
                    } else capture(null)
                }
                "console", "network" -> {
                    val cursor = action.optLong("cursor", 0)
                    val list = if (kind == "console") tab.console else tab.network
                    val entries = JSONArray()
                    var next = cursor
                    var length = 0
                    for ((seq, entry) in list) {
                        if (seq <= cursor) continue
                        length += entry.toString().length
                        if (length > 200_000) break
                        entries.put(entry)
                        next = seq
                    }
                    ok(JSONObject().put("entries", entries).put("cursor", next))
                }
                else -> fail("This browser cannot do $kind")
            }
        } catch (e: Exception) {
            fail(e.message ?: e.toString())
        }
    }

    private fun tabState(tab: Tab) = JSONObject()
        .put("tab", tab.id.toString()).put("url", tab.url).put("title", tab.view.title ?: "").put("loading", tab.loading)

    /** When the page has loaded and been idle a moment, or at the limit (then `loading` stays true). */
    private fun afterLoad(tab: Tab, done: () -> Unit) {
        val limit = SystemClock.uptimeMillis() + LOAD_LIMIT_MS
        fun check() {
            val now = SystemClock.uptimeMillis()
            if (!sameTab(tab) || now >= limit || (!tab.loading && now - tab.lastActivity >= LOAD_GRACE_MS)) done()
            else main.postDelayed({ check() }, minOf(150, limit - now))
        }
        check()
    }

    /**
     * Evaluates `expression` (a promise is awaited) with the action as `A`, and hands back
     * `{value}` or the page's error.
     */
    private fun run(tab: Tab, expression: String, args: JSONObject, fail: (String) -> Unit, then: (JSONObject) -> Unit) {
        val token = UUID.randomUUID().toString()
        tab.replies[token] = Reply(tab.generation) { result ->
            runCatching {
                if (result.has("error")) fail(result.getString("error")) else then(result)
            }.onFailure { fail(it.message ?: "The page returned an invalid result") }
        }
        main.postDelayed({ tab.replies.remove(token)?.let { fail("The page did not answer in time") } }, 24_000)
        val js = """(async () => { const A = ${args}; const post = (m) => hirdHost.postMessage(JSON.stringify(Object.assign({type: "result", token: ${JSONObject.quote(token)}}, m)));
            try { const v = await ($expression); post({ value: v === undefined ? null : v }); } catch (e) { post({ error: String(e && e.message || e) }); } })(); void 0;"""
        tab.view.evaluateJavascript(js, null)
    }

    private fun density(tab: Tab) = tab.view.resources.displayMetrics.density

    private fun tap(tab: Tab, x: Double, y: Double) {
        val d = density(tab)
        val now = SystemClock.uptimeMillis()
        val px = (x * d).toFloat()
        val py = (y * d).toFloat()
        val down = MotionEvent.obtain(now, now, MotionEvent.ACTION_DOWN, px, py, 0)
        val up = MotionEvent.obtain(now, now + 50, MotionEvent.ACTION_UP, px, py, 0)
        tab.view.dispatchTouchEvent(down)
        tab.view.dispatchTouchEvent(up)
        down.recycle()
        up.recycle()
    }

    /** `Enter`, `Tab`, `ArrowDown`, `F5`, `Control+a`, … as key down and up on the view. */
    private fun key(tab: Tab, spec: String): Boolean {
        val parts = if (spec.endsWith("++")) spec.dropLast(2).split('+').filter { it.isNotEmpty() } + "+" else spec.split('+')
        var meta = 0
        for (m in parts.dropLast(1)) {
            meta = meta or when (m) {
                "Control", "Ctrl" -> KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON
                "Shift" -> KeyEvent.META_SHIFT_ON or KeyEvent.META_SHIFT_LEFT_ON
                "Alt" -> KeyEvent.META_ALT_ON or KeyEvent.META_ALT_LEFT_ON
                "Meta" -> KeyEvent.META_META_ON or KeyEvent.META_META_LEFT_ON
                else -> return false
            }
        }
        val name = parts.last()
        val code = NAMED[name] ?: when {
            name.length == 1 && name[0].isLetter() -> KeyEvent.KEYCODE_A + (name[0].lowercaseChar() - 'a')
            name.length == 1 && name[0].isDigit() -> KeyEvent.KEYCODE_0 + (name[0] - '0')
            name.matches(Regex("F([1-9]|1[0-2])")) -> KeyEvent.KEYCODE_F1 + name.drop(1).toInt() - 1
            else -> return false
        }
        val now = SystemClock.uptimeMillis()
        tab.view.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, meta))
        tab.view.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, code, 0, meta))
        return true
    }

    private val NAMED = mapOf(
        "Enter" to KeyEvent.KEYCODE_ENTER, "Tab" to KeyEvent.KEYCODE_TAB, "Escape" to KeyEvent.KEYCODE_ESCAPE,
        "Backspace" to KeyEvent.KEYCODE_DEL, "Delete" to KeyEvent.KEYCODE_FORWARD_DEL, "Space" to KeyEvent.KEYCODE_SPACE, " " to KeyEvent.KEYCODE_SPACE,
        "ArrowUp" to KeyEvent.KEYCODE_DPAD_UP, "ArrowDown" to KeyEvent.KEYCODE_DPAD_DOWN,
        "ArrowLeft" to KeyEvent.KEYCODE_DPAD_LEFT, "ArrowRight" to KeyEvent.KEYCODE_DPAD_RIGHT,
        "Home" to KeyEvent.KEYCODE_MOVE_HOME, "End" to KeyEvent.KEYCODE_MOVE_END,
        "PageUp" to KeyEvent.KEYCODE_PAGE_UP, "PageDown" to KeyEvent.KEYCODE_PAGE_DOWN,
        "+" to KeyEvent.KEYCODE_PLUS, "-" to KeyEvent.KEYCODE_MINUS,
    )

    private fun layOutHidden(tab: Tab) {
        val view = tab.view
        view.measure(View.MeasureSpec.makeMeasureSpec(HIDDEN_W, View.MeasureSpec.EXACTLY),
            View.MeasureSpec.makeMeasureSpec(HIDDEN_H, View.MeasureSpec.EXACTLY))
        view.layout(0, 0, HIDDEN_W, HIDDEN_H)
    }

    /** The tab's pixels, or the visible part of the CSS rectangle named by the selector. */
    private fun screenshot(tab: Tab, clip: JSONObject?): Bitmap {
        val v = tab.view
        if (v.width <= 0 || v.height <= 0) layOutHidden(tab)
        require(v.width.toLong() * v.height <= 16_000_000L) { "The browser viewport is too large" }
        val full = Bitmap.createBitmap(v.width, v.height, Bitmap.Config.ARGB_8888)
        v.draw(Canvas(full))
        val shot = clip?.let {
            val d = density(tab)
            val left = (it.getDouble("x") * d).toInt().coerceAtLeast(0)
            val top = (it.getDouble("y") * d).toInt().coerceAtLeast(0)
            val right = ((it.getDouble("x") + it.getDouble("width")) * d).toInt().coerceAtMost(full.width)
            val bottom = ((it.getDouble("y") + it.getDouble("height")) * d).toInt().coerceAtMost(full.height)
            if (right <= left || bottom <= top) {
                full.recycle()
                error("The element is outside the browser viewport")
            }
            Bitmap.createBitmap(full, left, top, right - left, bottom - top)
        } ?: full
        if (shot !== full) full.recycle()
        return shot
    }

    /** Resolves `{ref, selector}` the way the snapshot hands out refs. */
    private const val RESOLVE = """function(a){const st=globalThis[Symbol.for("hird.refs")];if(a.ref){const el=st&&st.els.get(a.ref)&&st.els.get(a.ref).deref();if(!el||!el.isConnected)throw new Error("Reference "+a.ref+" is not on the page; take a new browser_snapshot.");return el}const el=document.querySelector(a.selector);if(!el)throw new Error("No element matches "+a.selector);return el}"""

    /**
     * Before any page script: WebRTC cannot be kept on the proxy, so it is removed; resource
     * timings go to the host for `browser_network`.
     */
    private const val START_SCRIPT = """(() => {
  for (const k of ["RTCPeerConnection", "webkitRTCPeerConnection", "RTCDataChannel", "WebTransport"]) { try { delete window[k]; Object.defineProperty(window, k, { value: undefined, configurable: false }); } catch (e) {} }
  if (typeof hirdHost === "undefined" || typeof PerformanceObserver === "undefined") return;
  try {
    const post = (entry) => hirdHost.postMessage(JSON.stringify({ type: "net", entry }));
    const send = (method, url, start, status, error) => {
      const entry = { method, url, durationMs: Math.round(performance.now() - start) };
      if (status) entry.status = status;
      if (error) entry.error = String(error);
      post(entry);
    };
    const fetch = window.fetch;
    window.fetch = function(input, init) {
      const start = performance.now();
      const result = Reflect.apply(fetch, this, arguments);
      try {
        const url = input instanceof Request ? input.url : new URL(input, document.baseURI).href;
        const method = String(init?.method ?? (input instanceof Request ? input.method : "GET")).toUpperCase();
        result.then(res => send(method, url, start, res.status), err => send(method, url, start, 0, err));
      } catch (e) {}
      return result;
    };
    const xhr = XMLHttpRequest.prototype;
    const open = xhr.open;
    xhr.open = function(method, url) {
      const start = performance.now();
      const result = Reflect.apply(open, this, arguments);
      try {
        const address = new URL(url, document.baseURI).href;
        this.addEventListener("loadend", () => send(String(method).toUpperCase(), address, start, this.status), { once: true });
      } catch (e) {}
      return result;
    };
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) {
        if (e.initiatorType === "fetch" || e.initiatorType === "xmlhttprequest") continue;
        const entry = { url: e.name, method: "GET", durationMs: Math.round(e.duration) };
        if (e.responseStatus) entry.status = e.responseStatus;
        post(entry);
      }
    }).observe({ type: "resource", buffered: true });
  } catch (e) {}
})();"""
}
