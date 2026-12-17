package dev.hird.android.core

import android.content.Context
import android.content.Intent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.hird.android.BuildConfig

/**
 * What the app attaches to: a hub over Tailscale, the demo, or (development) a controller over
 * TCP. Saved once chosen; intent extras override the saved choice.
 */
data class Connection(val mode: String, val hub: String? = null, val scenario: String = "fleet", val theme: String? = null,
                      val tcpHost: String? = null, val tcpPort: Int = BuildConfig.DEV_PORT) {
    companion object {
        const val DEFAULT_PORT = 47380
        private const val PREFS = "hird.connection"

        /** `host` or `host:port` (IPv6 in brackets); the hub's attach port when none is given. */
        fun normalize(input: String): String? {
            val s = input.trim()
            if (s.isEmpty() || s.any { it.isWhitespace() }) return null
            val hasPort = if (s.startsWith("[")) s.contains("]:") else s.count { it == ':' } == 1
            if (!hasPort) return if (s.count { it == ':' } > 1 && !s.startsWith("[")) "[$s]:$DEFAULT_PORT" else "$s:$DEFAULT_PORT"
            val port = s.substringAfterLast(':').toIntOrNull() ?: return null
            return if (port in 1..65535) s else null
        }

        fun fromIntent(intent: Intent?): Connection? {
            intent ?: return null
            val theme = intent.getStringExtra("theme")
            if (intent.getStringExtra("transport") == "tcp")
                return Connection("tcp", theme = theme, tcpHost = intent.getStringExtra("host") ?: BuildConfig.DEV_HOST, tcpPort = intent.getIntExtra("port", BuildConfig.DEV_PORT))
            intent.getStringExtra("hubAddress")?.let { return Connection("hub", hub = it, theme = theme) }
            intent.getStringExtra("scenario")?.let { return Connection("demo", scenario = it, theme = theme) }
            return null
        }

        /** The saved mode: "hub" (the hubs list, P404), "demo", or null (the connection screen). */
        fun savedMode(context: Context): String? = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString("mode", null)

        /** The one hub an install from before P404 saved (migrated into the hubs list once). */
        fun lastHub(context: Context): String? = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString("hub", null)

        fun saveMode(context: Context, mode: String?) {
            val e = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            if (mode == null) e.remove("mode") else e.putString("mode", mode)
            e.apply()
        }
    }
}

/**
 * One attached hub (or the demo, or the development TCP controller): its controller and store.
 * [key] is the hub's id ([Hub.id]), or "demo" / "tcp".
 */
class HubRuntime(val key: String, val hub: Hub?, val connection: Connection, val controller: Controller) {
    internal var diagnostics: LinkDiagnostics? = null
    val store: ViewStore get() = controller.store
    /** The hub as saved now: a rename (or a move) updates the list, not this runtime. */
    val saved: Hub? get() = hub?.let { HirdRuntime.hubs.byId(key) ?: it }
    private val reported: String? get() = store.view("shell")["hub"]["name"].text ?: saved?.hostName
    /** The hub's name: its label when it has one, else `shell.hub.name` from its hello, else its host. */
    val name: String get() = saved?.let { HubNames.display(it, reported) } ?: "Demo"
    /** Under the name: the hub's own name when the label is shown instead, then its address. */
    val detail: String? get() = saved?.let { HubNames.detail(it, reported) }
    /** The name with the detail, on one line ("Not connected to …"). */
    val fullName: String get() = saved?.let { HubNames.full(it, reported) } ?: name
    /** The prefix of this hub's phone-local keys (left-off marks); "" for the pre-P404 hub. */
    val localKey: String get() = if (hub == null || hub.legacy) "" else hub.id + "|"
    val state: HubState get() {
        val shell = store.view("shell")
        return HubState.of(store.stopped, store.status, shell != null, shell["hub"]["reachable"].flag(true))
    }
}

/**
 * The controllers of the process (P404): one per saved hub, all attached at once, or the demo
 * alone. They outlive the activity, so the foreground service keeps every attach (and every
 * request notification) alive while no window is open (A21). The UI shows the [selected] one;
 * the others run hidden (`shell.visible` hidden), so their hubs stream no open thread to them.
 * Main thread only.
 */
object HirdRuntime {
    private const val PREFS = "hird.hubs"

    // Unlike the hub controllers, this disclosure belongs to the whole Android UI.
    private val runningCommands = RunningCommandsDisclosure(::broadcast)

    internal fun toggleRunningCommands(controller: Controller, key: String?, origin: StartupFrame) {
        if (this.controller !== controller || controller.store.stopped != null) return
        val store = controller.store
        runningCommands.toggle(key, origin, store.startupFrame, store.view("composer"))
    }

    /** The saved hubs and the selected one (empty in the demo). */
    var hubs by mutableStateOf(HubList()); private set
    /** The running controllers by key, in the hubs list's order. */
    val running = mutableStateMapOf<String, HubRuntime>()
    var selectedKey by mutableStateOf<String?>(null); private set
    /** Whether the activity is in front (the selected hub is then `shell.visible` shown). */
    var shown = false; private set
    var teamsPermissionEpoch = 0L; private set

    val selected: HubRuntime? get() = selectedKey?.let { running[it] } ?: running.values.firstOrNull()
    /** The selected hub's controller (calls, the browser host and settings use this). */
    val controller: Controller? get() = selected?.controller
    val connection: Connection? get() = selected?.connection
    /** The running hubs in list order. */
    val ordered: List<HubRuntime> get() = hubs.hubs.mapNotNull { running[it.id] }.ifEmpty { running.values.toList() }

    /**
     * The hubs list from SharedPreferences. An install from before P404 that was attached to a
     * hub ([migrate]) brings that hub in once, as the first of the list.
     */
    fun load(context: Context, migrate: Boolean): HubList {
        val p = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val stored = p.getString("list", null)
        hubs = when {
            stored != null -> HubList.decode(stored)
            migrate -> HubList.migrate(Connection.lastHub(context)).also { save(context, it) }
            else -> HubList()
        }
        return hubs
    }

    private fun save(context: Context, list: HubList) {
        hubs = list
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString("list", list.encode()).apply()
    }

    private var networkWatch: android.net.ConnectivityManager.NetworkCallback? = null

    /** The transports that say which physical network carries the default one. */
    private val UNDERLYING = listOf(
        android.net.NetworkCapabilities.TRANSPORT_WIFI,
        android.net.NetworkCapabilities.TRANSPORT_CELLULAR,
        android.net.NetworkCapabilities.TRANSPORT_ETHERNET,
    )

    /**
     * Tells every controller when the phone's network comes up or changes (P618): a link
     * that went quiet is probed at once, and a hub waiting to be attached again is tried now
     * instead of after its backoff. Registered once for the process.
     */
    private fun watchNetwork(context: Context) {
        if (networkWatch != null) return
        val app = context.applicationContext
        val cm = app.getSystemService(android.net.ConnectivityManager::class.java) ?: return
        val main = android.os.Handler(android.os.Looper.getMainLooper())
        val callback = object : android.net.ConnectivityManager.NetworkCallback() {
            // Read and written on the callback's own thread only.
            private var transports: Set<Int>? = null

            override fun onAvailable(network: android.net.Network) {
                // The first capabilities for this replacement describe the same handover.
                transports = null
                main.post {
                    PhoneState.networkAvailable()
                    broadcast("shell.network", emptyMap<String, Any?>())
                }
            }

            // Under a VPN (Tailscale) the default network is the VPN's, and it stays the same
            // network when Wi-Fi gives way to mobile data or back: onAvailable is not called.
            // What changes is the transports it reports (the underlying network's), so a change
            // of those is a network change too. Signal strength and the like change the
            // capabilities often; they are not.
            override fun onCapabilitiesChanged(network: android.net.Network, caps: android.net.NetworkCapabilities) {
                val now = UNDERLYING.filterTo(mutableSetOf()) { caps.hasTransport(it) }
                val before = transports
                transports = now
                val event = PhoneState.capabilities(app, caps)
                main.post {
                    PhoneState.networkChanged(event, replacement = before == null)
                    if (before != null && before != now) broadcast("shell.network", emptyMap<String, Any?>())
                }
            }

            override fun onLost(network: android.net.Network) {
                transports = null
                val event = LinkEvent(System.currentTimeMillis(), "network", 0)
                main.post { PhoneState.networkChanged(event) }
            }
        }
        if (runCatching { cm.registerDefaultNetworkCallback(callback) }.isSuccess) networkWatch = callback
    }

    /** Starts every saved hub that is not running yet, and selects the saved selection. */
    fun startHubs(context: Context) {
        watchNetwork(context)
        PhoneState.watchPower(context.applicationContext)
        if (running.values.any { it.hub == null }) stopAll(context)
        for (h in hubs.hubs) if (h.id !in running) startOne(context, h.id, h, Connection("hub", hub = h.address))
        select(context, hubs.current?.id ?: return)
    }

    /** The demo or the development controller, alone: every hub's attach ends first. */
    fun startSingle(context: Context, c: Connection): Controller {
        running[c.mode]?.let { if (it.connection == c) { select(context, c.mode); return it.controller } }
        stopAll(context)
        val rt = startOne(context, c.mode, null, c)
        select(context, c.mode)
        return rt.controller
    }

    /** Adds (or selects) a hub, saves the list, attaches to it and selects it. */
    fun addHub(context: Context, address: String, label: String?): Hub? {
        val next = hubs.add(address, label) ?: return null
        save(context, next)
        Connection.saveMode(context, "hub")
        startHubs(context)
        return next.current
    }

    /** First-run address import; never replaces a running or previously saved configuration. */
    fun importHubAddresses(context: Context, preview: HubAddressBackup.Preview): Boolean {
        if (hubs.hubs.isNotEmpty() || running.isNotEmpty() || preview.list.hubs.isEmpty()) return false
        save(context, preview.list)
        Connection.saveMode(context, "hub")
        startHubs(context)
        return true
    }

    /**
     * Renames a saved hub ([label] empty: the hub's own name). Saved with the list; the name
     * follows everywhere it is shown (badge, lists, notifications), the attach is not touched.
     */
    fun renameHub(context: Context, id: String, label: String?) {
        val next = hubs.rename(id, label)
        if (next === hubs) return
        save(context, next)
    }

    /** Removes a hub: its attach ends (never the hub), its notifications and data go. */
    fun removeHub(context: Context, id: String) {
        val hub = hubs.byId(id) ?: return
        stopOne(context, id)
        save(context, hubs.remove(id))
        LinkDiagnostics.forget(context.applicationContext, hub)
        if (!hub.legacy) runCatching { java.io.File(dataDir(hub)).deleteRecursively() }
        runCatching { startupDir(context, hub).deleteRecursively() }
        hubs.current?.let { select(context, it.id) } ?: run { selectedKey = null }
    }

    /**
     * The hub saved as [key] said it moved to another machine (`hub/moved`, P412; its controller
     * shows it as `shell.hub.movedTo`). The saved entry keeps its key, slot, label and data
     * directory and takes the new address; another saved entry that is the same hub (same address
     * or same `hubId`) is merged into it and stops. Then the hub's controller is started again on
     * the new address; it attaches with the normal reattach backoff once the new hub is up. Its
     * notifications keep their ids and routing (both by key and slot).
     */
    fun hubMoved(context: Context, key: String, move: HubMove) {
        val rt = running[key] ?: return
        val result = hubs.applyMoved(key, move) { h -> currentAnswer(h)?.hubId } ?: return
        val old = rt.name
        val wasSelected = selectedKey == key || result.merged.any { it.id == selectedKey }
        save(context, result.list)
        for (gone in result.merged) {
            stopOne(context, gone.id)
            LinkDiagnostics.forget(context.applicationContext, gone)
            if (!gone.legacy) runCatching { java.io.File(dataDir(gone)).deleteRecursively() }
            runCatching { startupDir(context, gone).deleteRecursively() }
        }
        val hub = hubs.byId(key) ?: return
        stopOne(context, key)
        startOne(context, key, hub, rt.connection.copy(hub = hub.address))
        if (wasSelected) select(context, key)
        val destination = move.hostName?.takeIf { it.isNotBlank() } ?: HubNames.host(hub.address)
        android.widget.Toast.makeText(context, "$old moved to $destination; switched", android.widget.Toast.LENGTH_LONG).show()
    }

    private fun currentAnswer(hub: Hub): HubList.Answer? {
        val store = running[hub.id]?.store ?: return null
        val status = store.view("shell")["hub"]
        if (store.stopped != null || !status["attached"].flag() || status["unreachable"].flag()) return null
        return HubList.Answer(status["id"].text, status["name"].text, status["movedFrom"].list.mapNotNull { it.text })
    }

    private fun checkHubs(context: Context) {
        for (hub in hubs.hubs) {
            val store = running[hub.id]?.store ?: continue
            val status = store.view("shell")["hub"]
            val answer = currentAnswer(hub)
            if (answer != null) {
                val updated = hubs.hello(hub.id, answer.hubId, answer.hostName)
                if (updated !== hubs) save(context, updated)
            }
            val move = HubMove.parse(status["movedTo"])
                ?: if (store.stopped != null || status["unreachable"].flag()) hubs.findMove(hub.id, ::currentAnswer) else null
            if (move != null) hubMoved(context, hub.id, move)
        }
    }

    private var followQueued = false

    private fun scheduleFollow(context: Context) {
        if (followQueued) return
        followQueued = true
        android.os.Handler(android.os.Looper.getMainLooper()).post {
            followQueued = false
            checkHubs(context)
        }
    }

    /** Shows [key]'s hub; the one shown before runs on hidden. Remembered. */
    fun select(context: Context, key: String) {
        val rt = running[key] ?: return
        val previous = selected
        selectedKey = key
        BrowserHost.select(rt.controller, key)
        if (rt.hub != null && hubs.selected != key) save(context, hubs.select(key))
        if (previous != null && previous !== rt) {
            teamsPermissionEpoch++
            previous.controller.send("shell.visibleRequests", mapOf("cards" to emptyList<Any>()))
            previous.controller.send("shell.visible", mapOf("shown" to false, "hidden" to !updatesOpen))
        }
        if (shown) rt.controller.send("shell.visible", mapOf("shown" to true, "hidden" to false))
    }

    /**
     * Whether Updates is open (updates-gist). It merges every hub's cards, so while it is open
     * the hubs that are not shown leave the background mode and send their whole thread index
     * (unread marks and gists), not only what their notifications need.
     */
    var updatesOpen = false; private set

    fun watchUpdates(on: Boolean) {
        if (updatesOpen == on) return
        updatesOpen = on
        val shownRt = selected
        for (rt in running.values) if (rt !== shownRt) rt.controller.send("shell.visible", mapOf("shown" to false, "hidden" to !on))
    }

    /** The activity came to the front or left it: only the selected hub is ever shown. */
    fun visible(on: Boolean) {
        if (!on && shown) teamsPermissionEpoch++
        if (shown != on) PhoneState.visible(on)
        shown = on
        BrowserHost.setForeground(on)
        selected?.controller?.send("shell.visible", mapOf("shown" to on, "hidden" to !on))
    }

    /** Sends to every running controller (the system theme, for one). */
    fun broadcast(command: String, payload: Any?) = running.values.forEach { it.controller.send(command, payload) }

    /** Retry: a fresh attach to the same hub (a new controller; nothing is re-sent). */
    fun retry(context: Context, key: String) {
        val rt = running[key] ?: return
        val wasSelected = selectedKey == key
        stopOne(context, key, keepCall = true)
        startOne(context, key, rt.saved, rt.connection)
        if (wasSelected) select(context, key)
    }

    /** Leaves the demo (or every hub) for the connection screen; the hubs list stays saved. */
    fun disconnect(context: Context) {
        stopAll(context)
        Connection.saveMode(context, null)
    }

    /** Quit: ends this client (never a hub). The activity and the service close themselves. */
    fun quit(context: Context) {
        runningCommands.reset()
        if (running.isEmpty()) return
        stopAll(context)
        quitListeners.forEach { it() }
    }

    val quitListeners = java.util.concurrent.CopyOnWriteArrayList<() -> Unit>()

    /** A hub's own data directory: distinct per live controller (the controller refuses a shared one). */
    fun dataDir(hub: Hub): String =
        if (hub.legacy) PlatformBridge.dataDir else java.io.File(PlatformBridge.dataDir, "hubs/${hub.slot}").apply { mkdirs() }.absolutePath

    private fun startupDir(context: Context, hub: Hub) = java.io.File(context.cacheDir, "startup/${hub.slot}")

    private fun startOne(context: Context, key: String, hub: Hub?, c: Connection): HubRuntime {
        val store = ViewStore()
        if (BuildConfig.DEBUG && c.mode == "demo") {
            store.debugFixture = when (c.scenario) {
                "update-row-fixture", "inactive-rail-fixture" -> c.scenario
                else -> null
            }
        }
        val native = c.mode != "tcp" && NativeController.packaged()
        val transport = when {
            !native -> TcpTransport(c.tcpHost ?: BuildConfig.DEV_HOST, c.tcpPort, runningCommands::initialCommand)
            c.mode == "hub" -> NativeTransport(controllerConfig(c, dataDir(hub!!), hub.hubId, PlatformBridge.deviceName, startupDir(context, hub).absolutePath))
            // `crates/hird-android`: demo runs a scenario without a hub.
            else -> NativeTransport(controllerConfig(c, null))
        }
        if (android.util.Log.isLoggable("hird-dump", android.util.Log.DEBUG))
            store.dump = java.io.File(context.cacheDir, "frames-${hub?.slot ?: key}.ndjson").apply { delete() }
        val ctl = Controller(transport, store)
        val rt = HubRuntime(key, hub, c, ctl)
        running[key] = rt
        if (hub != null) {
            if (native) rt.diagnostics = LinkDiagnostics(context.applicationContext, hub, ctl).also { it.start(PhoneState.snapshot()) }
            var previous: kotlinx.serialization.json.JsonElement? = null
            var wasReadOnly = true
            store.listeners += { update ->
                val status = update.views.firstOrNull { it.first == "shell" }?.second["hub"]
                if (running[key] === rt && (update.stopped != null ||
                        (status != null && (status != previous || wasReadOnly != store.startupFrame.readOnly)))) {
                    previous = status
                    wasReadOnly = store.startupFrame.readOnly
                    // A cached shell is never consent, even if its hub fields match the first live frame.
                    if (!wasReadOnly && status != null) rt.diagnostics?.status(status, PhoneState.snapshot())
                    scheduleFollow(context.applicationContext)
                }
            }
        }
        ctl.start()
        if (hub != null) PhoneState.sendNetworkState(ctl)
        if (native) {
            BrowserHost.enable(ctl)
            runningCommands.sync { name, payload -> ctl.send(name, payload) }
        }
        // Opt-in synthetic Fleet icon evidence. Never send the fixture command to a hub,
        // even in a debug APK. The scenario alias uses the ordinary in-memory Fleet demo.
        if (BuildConfig.DEBUG && native && c.mode == "demo" && c.scenario in listOf("project-icons", "project-icons-browser")) {
            ctl.send(if (c.scenario == "project-icons-browser") "projectIcon.demoBrowser" else "projectIcon.demoFixture", null)
        }
        // The foreground service is this client's tray (P375), so "Keep running in the
        // background" (trayOnClose) applies. Every hub starts hidden until it is selected.
        ctl.send("shell.ready", mapOf("tray" to true))
        ctl.send("shell.visible", mapOf("shown" to false, "hidden" to !updatesOpen))
        systemLight?.let { ctl.send("shell.systemTheme", mapOf("light" to it)) }
        dev.hird.android.notify.Notifier.attach(context.applicationContext, rt)
        return rt
    }

    /** The system theme as the activity last reported it, for controllers started later. */
    var systemLight: Boolean? = null

    private fun stopOne(context: Context, key: String, keepCall: Boolean = false) {
        val rt = running.remove(key) ?: return
        rt.diagnostics?.close()
        // Retry preserves an active call for the hub grace period; Quit and Remove hang up.
        CallManager.controllerStopping(rt.controller, keepCall)
        dev.hird.android.notify.Notifier.detach(context.applicationContext, rt)
        if (selectedKey == key) {
            selectedKey = null
            BrowserHost.select(null)
        }
        rt.controller.stop()
    }

    private fun stopAll(context: Context) {
        PhoneState.service(false)
        running.keys.toList().forEach { stopOne(context, it) }
        selectedKey = null
        context.stopService(Intent(context, dev.hird.android.notify.HirdService::class.java))
    }
}

/** The selected hub's prefix for phone-local keys (left-off marks), provided by the activity. */
val LocalHubKey = androidx.compose.runtime.staticCompositionLocalOf { "" }

/**
 * The native controller's start config (`crates/hird-android`): a hub's address and data
 * directory, or a demo scenario. The app draws text only with its bundled fonts, so it says
 * `customFonts: false`: the controller lists the hub's imported fonts and never copies their
 * files to the phone (P445).
 */
internal fun controllerConfig(c: Connection, dataDir: String?, hubId: String? = null, clientHostname: String? = null, startupDir: String? = null): String = when (c.mode) {
    "hub" -> jsonOf("mode" to "hub", "hubAddress" to c.hub, "dataDir" to dataDir, "expectedHubId" to hubId, "clientHostname" to clientHostname, "startupDir" to startupDir, "theme" to (c.theme ?: "system"), "customFonts" to false)
    else -> jsonOf("mode" to "demo", "scenario" to (if (BuildConfig.DEBUG && c.scenario in listOf("project-icons", "project-icons-browser", "update-row-fixture", "inactive-rail-fixture")) "fleet" else c.scenario), "theme" to (c.theme ?: "dark"), "customFonts" to false)
}.toString()
