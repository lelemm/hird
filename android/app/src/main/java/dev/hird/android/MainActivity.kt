package dev.hird.android

import android.os.Bundle
import android.view.InputDevice
import android.view.KeyEvent
import android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.list
import dev.hird.android.core.objects
import dev.hird.android.core.PendingShare
import dev.hird.android.core.StartupFrame
import dev.hird.android.core.StartupKeys
import dev.hird.android.core.nextShare
import dev.hird.android.core.startupChat
import dev.hird.android.core.startupPreviewCommand
import dev.hird.android.core.str
import dev.hird.android.core.text
import dev.hird.android.ui.CommanderSheet
import dev.hird.android.ui.ShellDialog
import dev.hird.android.ui.obj
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.snapshots.SnapshotStateList
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.PointerId
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.pointer.changedToDownIgnoreConsumed
import androidx.compose.ui.input.pointer.changedToUpIgnoreConsumed
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.ClipboardManager
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.layout.navigationBarsPadding
import dev.hird.android.core.Controller
import dev.hird.android.core.FrameEffect
import dev.hird.android.core.ViewStore
import dev.hird.android.core.HirdRuntime
import dev.hird.android.core.Connection
import dev.hird.android.ui.ConnectScreen
import dev.hird.android.ui.ConnectionFailed
import dev.hird.android.ui.ListScreen
import dev.hird.android.ui.LocalType
import dev.hird.android.ui.LocalMetrics
import dev.hird.android.ui.NoticeBanner
import dev.hird.android.ui.WindowNotices
import dev.hird.android.ui.dismissNoticeLabel
import dev.hird.android.ui.localNoticeAction
import dev.hird.android.ui.noticeSpacing
import dev.hird.android.ui.LocalHird
import dev.hird.android.ui.T
import dev.hird.android.ui.ThreadScreen
import dev.hird.android.ui.TranscriptStates
import dev.hird.android.ui.HirdTheme
import dev.hird.android.ui.backGoesToAgentList
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    /** The selected hub's controller, or none while the connection screen is up (P404). */
    private val controller: Controller? get() = HirdRuntime.controller
    /** Something shared into HIRD, waiting for the user to choose its thread. */
    private val share = androidx.compose.runtime.mutableStateListOf<PendingShare>()
    /** A thread a notification asked to open; the UI shows it and clears this. */
    private val openRequest = mutableStateOf<String?>(null)
    /** Settings → Hubs… is open; Add a hub is open. */
    private val hubsOpen = mutableStateOf(false)
    /** Updates (updates-gist) is open. */
    private val updatesOpen = mutableStateOf(false)
    private val adding = mutableStateOf(false)
    private val quit: () -> Unit = { runOnUiThread { finishAndRemoveTask() } }
    private val displayPreferences by lazy { applicationContext.getSharedPreferences("hird.display", MODE_PRIVATE) }
    private var keepScreenOn by mutableStateOf(false)
    private var resumed = false
    private val commanderApprovalFocus = dev.hird.android.ui.CommanderApprovalFocus()

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (currentFocus is dev.hird.android.ui.DesktopView) return super.dispatchKeyEvent(event)
        val ctl = controller
        if (ctl != null && ctl.store.stopped == null && !adding.value && !hubsOpen.value &&
            event.keyCode == KeyEvent.KEYCODE_SPACE && event.hasModifiers(KeyEvent.META_CTRL_ON) &&
            event.isFromSource(InputDevice.SOURCE_KEYBOARD) && event.flags and KeyEvent.FLAG_SOFT_KEYBOARD == 0
        ) {
            if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0 && !ctl.store.startupFrame.readOnly) {
                val focused = commanderApprovalFocus.approval
                ctl.send("commander.open", mapOf("keyed" to true, "card" to focused?.cardId, "threadId" to focused?.threadId))
            }
            return true
        }
        return super.dispatchKeyEvent(event)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Before the controllers start: their directories, and the activity the pickers use (A2).
        dev.hird.android.core.PlatformBridge.init(this)
        HirdRuntime.systemLight = !isDark()
        // What to attach to: intent extras (`--es hubAddress` adds and selects a hub, `--es
        // scenario`, `--es transport tcp`) override the saved choice; with neither, the
        // connection screen asks. The controllers belong to the process (HirdRuntime), so they
        // survive this activity.
        if (HirdRuntime.running.isEmpty()) {
            val mode = Connection.savedMode(this)
            HirdRuntime.load(this, migrate = mode == "hub")
            val extra = Connection.fromIntent(intent)
            when {
                extra?.mode == "hub" -> HirdRuntime.addHub(applicationContext, extra.hub!!, null)
                extra != null -> HirdRuntime.startSingle(applicationContext, extra)
                mode == "demo" -> HirdRuntime.startSingle(applicationContext, Connection("demo"))
                mode == "hub" -> HirdRuntime.startHubs(applicationContext)
            }
        }
        HirdRuntime.quitListeners += quit
        enableEdgeToEdge(SystemBarStyle.dark(android.graphics.Color.TRANSPARENT), SystemBarStyle.dark(android.graphics.Color.TRANSPARENT))
        setContent {
            val sel = HirdRuntime.selected
            val failed = sel?.store?.stopped
            val plain = kotlinx.serialization.json.JsonObject(mapOf("theme" to kotlinx.serialization.json.JsonPrimitive("system")))
            val showCall = dev.hird.android.core.CallManager.run { phase.live || (error != null && !dismissed) }
            Column(Modifier.fillMaxSize().then(if (showCall) Modifier.statusBarsPadding() else Modifier)) {
                if (showCall) HirdTheme(sel?.store?.view("shell") ?: plain, sel?.store?.view("designMetrics")) {
                    dev.hird.android.ui.CallBanner()
                }
                Box(Modifier.fillMaxWidth().weight(1f)) {
                    when {
                        sel == null || adding.value -> HirdTheme(sel?.store?.view("shell") ?: plain, sel?.store?.view("designMetrics")) {
                            val first = sel == null
                            ConnectScreen(if (first) HirdRuntime.hubs.current?.address ?: Connection.lastHub(this@MainActivity) else null, adding = !first || HirdRuntime.hubs.hubs.isNotEmpty(),
                                onConnect = { address, label -> addHub(address, label) },
                                onImport = if (first && HirdRuntime.hubs.hubs.isEmpty()) ({ preview ->
                                    HirdRuntime.importHubAddresses(applicationContext, preview)
                                }) else null,
                                onDemo = if (first) ({ connectDemo() }) else null,
                                onHubs = if (first && HirdRuntime.hubs.hubs.isNotEmpty()) ({ Connection.saveMode(this@MainActivity, "hub"); HirdRuntime.startHubs(applicationContext) }) else null,
                                onCancel = if (!first) ({ adding.value = false }) else null)
                        }
                        hubsOpen.value -> HirdTheme(sel.store.view("shell"), sel.store.view("designMetrics")) {
                            dev.hird.android.ui.HubsScreen(onAdd = { adding.value = true }, onLeaveDemo = ::leaveDemo, onClose = { hubsOpen.value = false })
                        }
                        updatesOpen.value -> HirdTheme(sel.store.view("shell"), sel.store.view("designMetrics")) {
                            androidx.activity.compose.BackHandler { updatesOpen.value = false }
                            dev.hird.android.ui.ThreadUpdatesScreen(onClose = { updatesOpen.value = false }, onOpen = ::openFromUpdates)
                        }
                        failed != null -> HirdTheme(sel.store.view("shell"), sel.store.view("designMetrics")) {
                            ConnectionFailed(sel.connection.takeIf { sel.hub == null } ?: Connection("hub", hub = sel.fullName), failed,
                                onRetry = ::retry,
                                onChange = ::openHubs)
                        }
                        // Each hub has its own window state (screen, panes, scroll); switching hubs
                        // switches all of it, and its theme comes from its own shell.
                        else -> androidx.compose.runtime.key(sel.key) {
                            val ctl = sel.controller
                            androidx.compose.runtime.CompositionLocalProvider(
                                dev.hird.android.core.LocalHubKey provides sel.localKey,
                                dev.hird.android.ui.LocalOpenHubs provides ::openHubs,
                                dev.hird.android.ui.LocalOpenUpdates provides { updatesOpen.value = true },
                                dev.hird.android.ui.LocalCommanderApprovalFocus provides commanderApprovalFocus,
                            ) {
                                HirdApp(ctl.store, { name, payload, origin ->
                                    val action = payload as? Map<*, *>
                                    if (name == "composer.action" && action?.get("id") == "toggleCommands") {
                                        HirdRuntime.toggleRunningCommands(ctl, action["key"] as? String, origin)
                                    } else {
                                        if (!origin.readOnly) dev.hird.android.ui.pane.ComposerCaret.observe(name, payload)
                                        ctl.send(name, payload, origin)
                                    }
                                }, openRequest, onHubs = ::openHubs, onRetry = ::retry, share = share,
                                    keepScreenOn = keepScreenOn, onKeepScreenOnChange = ::changeKeepScreenOn)
                            }
                        }
                    }
                }
            }
        }
        handleOpen(intent)
        handleShare(intent)
        if (android.os.Build.VERSION.SDK_INT >= 33 && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != android.content.pm.PackageManager.PERMISSION_GRANTED)
            requestPermissions(arrayOf(android.Manifest.permission.POST_NOTIFICATIONS), 1)
    }

    private fun addHub(address: String, label: String?) {
        HirdRuntime.addHub(applicationContext, address, label)
        adding.value = false
        hubsOpen.value = false
    }

    private fun connectDemo() {
        Connection.saveMode(this, "demo")
        HirdRuntime.startSingle(applicationContext, Connection("demo"))
    }

    /** Leave the demo: its controller ends and the connection screen asks (the hubs stay saved). */
    private fun leaveDemo() {
        HirdRuntime.disconnect(applicationContext)
        hubsOpen.value = false
    }

    /** Retry: a fresh attach to the selected hub (a new controller; nothing is re-sent). */
    private fun retry() {
        val key = HirdRuntime.selected?.key ?: return
        HirdRuntime.retry(applicationContext, key)
    }

    private fun openHubs() { hubsOpen.value = true }

    /** Updates opens a card's thread (or its request) in that card's hub, which is then shown. */
    private fun openFromUpdates(hub: dev.hird.android.core.HubRuntime, threadId: String, requestId: String?) {
        if (HirdRuntime.running[hub.key] == null) return
        HirdRuntime.select(applicationContext, hub.key)
        updatesOpen.value = false
        val ctl = hub.controller
        if (requestId != null) ctl.send("shell.requestOpen", mapOf("threadId" to threadId, "requestId" to requestId))
        else ctl.send("sidebar.open", mapOf("id" to threadId))
        openRequest.value = threadId
    }

    override fun onNewIntent(intent: android.content.Intent) {
        super.onNewIntent(intent)
        handleOpen(intent)
        handleShare(intent)
    }

    /**
     * The share sheet (C09): text and files from another app. Files are copied into the app's
     * cache off the UI thread (a content URI cannot be read later), then the user picks a thread.
     */
    private fun handleShare(intent: android.content.Intent?) {
        val action = intent?.action ?: return
        if (action != android.content.Intent.ACTION_SEND && action != android.content.Intent.ACTION_SEND_MULTIPLE) return
        intent.action = null
        val text = intent.getStringExtra(android.content.Intent.EXTRA_TEXT)
        @Suppress("DEPRECATION")
        val uris: List<android.net.Uri> = if (action == android.content.Intent.ACTION_SEND_MULTIPLE)
            intent.getParcelableArrayListExtra<android.net.Uri>(android.content.Intent.EXTRA_STREAM).orEmpty()
        else listOfNotNull(intent.getParcelableExtra(android.content.Intent.EXTRA_STREAM))
        Thread({
            val dir = java.io.File(cacheDir, "shared/" + java.util.UUID.randomUUID()).apply { mkdirs() }
            val paths = uris.mapNotNull { uri ->
                runCatching {
                    val name = contentResolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                        if (c.moveToFirst()) c.getString(0) else null
                    }?.replace('/', '_')?.ifBlank { null } ?: "shared"
                    val file = java.io.File(dir, name)
                    contentResolver.openInputStream(uri)?.use { input -> file.outputStream().use { input.copyTo(it) } } ?: return@runCatching null
                    file.absolutePath
                }.getOrNull()
            }
            val s = dev.hird.android.core.Share(text, paths)
            if (!s.isEmpty) runOnUiThread { share.add(PendingShare(s)) }
        }, "hird-share").start()
    }

    private fun handleOpen(intent: android.content.Intent?) {
        val n = dev.hird.android.notify.Notifier
        // A notification names its hub (P404): show that hub, then its thread.
        intent?.getStringExtra(n.EXTRA_HUB)?.let { hub ->
            intent.removeExtra(n.EXTRA_HUB)
            if (HirdRuntime.running[hub] != null) {
                HirdRuntime.select(applicationContext, hub)
                hubsOpen.value = false; adding.value = false
            }
        }
        val ctl = controller ?: return
        // A request notification: open that request (the exact card, or its open ancestor's copy).
        val request = intent?.getStringExtra(n.EXTRA_REQUEST)
        val requestThread = intent?.getStringExtra(n.EXTRA_THREAD)
        if (request != null && requestThread != null) {
            intent.removeExtra(n.EXTRA_REQUEST)
            ctl.send("shell.requestOpen", mapOf("threadId" to requestThread, "requestId" to request))
            // A dialog without a thread (P418) opens as a sheet over the app, not a thread.
            if (!dev.hird.android.core.DialogValues.isInbox(requestThread)) openRequest.value = requestThread
            return
        }
        val id = intent?.getStringExtra(dev.hird.android.notify.Notifier.EXTRA_OPEN) ?: return
        intent.removeExtra(dev.hird.android.notify.Notifier.EXTRA_OPEN)
        ctl.send("sidebar.open", mapOf("id" to id))
        openRequest.value = id
    }

    // The activity handles uiMode itself (configChanges), so the system theme is reported here.
    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        HirdRuntime.systemLight = !isDark()
        HirdRuntime.broadcast("shell.systemTheme", mapOf("light" to !isDark()))
    }

    private fun isDark() = (resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK) == android.content.res.Configuration.UI_MODE_NIGHT_YES

    private fun changeKeepScreenOn(enabled: Boolean) {
        keepScreenOn = enabled
        updateKeepScreenOn()
        displayPreferences.edit().putBoolean(KEEP_SCREEN_ON, enabled).apply()
    }

    private fun updateKeepScreenOn() {
        if (resumed && keepScreenOn) window.addFlags(FLAG_KEEP_SCREEN_ON)
        else window.clearFlags(FLAG_KEEP_SCREEN_ON)
    }

    override fun onStart() { super.onStart(); HirdRuntime.visible(true) }
    override fun onResume() {
        super.onResume()
        keepScreenOn = displayPreferences.getBoolean(KEEP_SCREEN_ON, false)
        resumed = true
        updateKeepScreenOn()
        dev.hird.android.notify.Notifier.foreground = true
        dev.hird.android.notify.Notifier.refreshPermissions(applicationContext)
    }
    override fun onPause() {
        resumed = false
        updateKeepScreenOn()
        dev.hird.android.notify.Notifier.foreground = false
        // Not focused: no card is on screen, so every request may be notified.
        controller?.send("shell.visibleRequests", mapOf("cards" to emptyList<Any>()))
        super.onPause()
    }
    override fun onStop() { HirdRuntime.visible(false); super.onStop() }
    override fun onDestroy() {
        HirdRuntime.quitListeners -= quit
        // Without "Keep running in the background", closing the last window ends the client.
        val keep = HirdRuntime.running.values.any { it.store.view("shell")["trayOnClose"].flag(true) }
        // A Telecom call owns its own activity and foreground service. Closing the
        // chat must not end a live or ringing call, even with the general tray disabled.
        if (isFinishing && !keep && !dev.hird.android.core.CallManager.phase.live &&
            dev.hird.android.notify.TelecomCalls.incoming == null &&
            dev.hird.android.notify.TelecomCalls.activeId == null) HirdRuntime.quit(applicationContext)
        super.onDestroy()
    }
}

private const val KEEP_SCREEN_ON = "keepScreenOn"

private enum class Screen { List, Thread }

// The controller survives navigation and activity recreation. Keep its unread errors
// until acted on, with separate queues for separate hubs.
private class ControllerError(val text: String)
private val controllerErrors = java.util.WeakHashMap<ViewStore, SnapshotStateList<ControllerError>>()

@Composable
private fun HirdApp(
    store: ViewStore,
    dispatch: (String, Any?, StartupFrame) -> Unit,
    openRequest: androidx.compose.runtime.MutableState<String?>,
    onHubs: () -> Unit,
    onRetry: () -> Unit,
    share: androidx.compose.runtime.snapshots.SnapshotStateList<PendingShare>,
    keepScreenOn: Boolean,
    onKeepScreenOnChange: (Boolean) -> Unit,
) {
    val shell = store.view("shell")
    val stale = shell["startupStale"].flag()
    val waiting = shell["startupLoading"].flag()
    val origin = StartupFrame.from(shell)
    val startupKeys = remember(store) { StartupKeys<Key>() }
    val send: (String, Any?) -> Unit = { command, payload -> dispatch(command, payload, origin) }
    HirdTheme(shell, store.view("designMetrics")) {
        val clipboard: ClipboardManager = LocalClipboardManager.current
        val sendNow by rememberUpdatedState(send)
        val side = remember(store) { dev.hird.android.ui.SidePaneState { command, payload -> sendNow(command, payload) } }
        side.shortcuts(store.view("shortcuts"))
        side.composerKey = store.view("composer")["key"].text
        var viewer by remember { mutableStateOf<kotlinx.serialization.json.JsonObject?>(null) }
        val pendingErrors = remember(store) { controllerErrors.getOrPut(store) { mutableStateListOf() } }
        val appContext = androidx.compose.ui.platform.LocalContext.current.applicationContext
        store.effects = { fx ->
            when (fx) {
                is FrameEffect.Copy -> clipboard.setText(AnnotatedString(fx.text))
                is FrameEffect.Error -> pendingErrors.add(ControllerError(fx.text))
                // "Quit HIRD" (Commander, the quit dialog): the whole app, every hub.
                is FrameEffect.Window -> { if (fx.command == "quit") HirdRuntime.quit(appContext) }
                is FrameEffect.FilesDocument -> side.document(fx.frame)
                is FrameEffect.Terminal -> side.terminal(fx.frame)
                is FrameEffect.ImageViewer -> viewer = fx.frame
                is FrameEffect.FilesChange -> side.change(fx.frame)
                is FrameEffect.PasteConfirm -> side.pasteConfirm = fx.frame
                is FrameEffect.ReadPaste -> side.readPaste(fx.frame)
                is FrameEffect.TerminalNotice -> side.notice = fx.text
            }
        }
        var chosenScreen by rememberSaveable { mutableStateOf<Screen?>(null) }
        val screen = chosenScreen ?: if (startupChat(shell)) Screen.Thread else Screen.List
        LaunchedEffect(screen, stale, shell["startupLoading"], shell != null) {
            if (shell != null && !stale && !shell["startupLoading"].flag())
                send("shell.startupSurface", mapOf("chat" to (screen == Screen.Thread)))
        }
        var fullListOnMedium by rememberSaveable { mutableStateOf(false) }
        // The compact agent list is an Android destination, independent of controller history.
        var listEntryThread by rememberSaveable { mutableStateOf<String?>(null) }
        var pendingOpen by remember(store) { mutableStateOf<dev.hird.android.ui.ConversationOpening?>(null) }
        var openAttempt by remember(store) { mutableStateOf(0) }
        var openTimedOut by remember(store) { mutableStateOf(false) }
        val showList = {
            pendingOpen = null
            listEntryThread = null
            chosenScreen = Screen.List
        }
        // A command that navigates (Needs you, a Commander pick, a link) shows the thread it opens.
        var openOnChange by remember { mutableStateOf(false) }
        // What is open: a thread, or a draft (which has no thread id, only its composer key).
        val threadId = shell["threadId"].text
        val draftKey = store.view("composer")["key"].text
        val opened = threadId ?: draftKey
        val transcriptId = store.view("transcript")["threadId"].text
        val pending = pendingOpen
        val opening = pending?.takeUnless { it.arrived(threadId, transcriptId) }
        LaunchedEffect(pending, opening) {
            if (opening == null) {
                if (pendingOpen == pending) pendingOpen = null
            } else {
                kotlinx.coroutines.delay(12_000)
                if (pendingOpen == opening) openTimedOut = true
            }
        }
        var lastOpened by remember { mutableStateOf(opened) }
        LaunchedEffect(opened) {
            if (opened != lastOpened && openOnChange && opened != null) {
                if (screen == Screen.List) listEntryThread = threadId
                chosenScreen = Screen.Thread
                openOnChange = false
            }
            lastOpened = opened
        }
        // A navigating command opens what it opens soon, or not at all (Start a thread may first
        // ask for a project); the intent expires so a later, unrelated change never navigates.
        LaunchedEffect(openOnChange) { if (openOnChange) { kotlinx.coroutines.delay(20_000); openOnChange = false } }
        val navigate: (String, Any?) -> Unit = { cmd, payload ->
            val starts = cmd == "settings.action" && (payload as? Map<*, *>)?.get("id") == "first.start"
            val touchId = (payload as? Map<*, *>)?.get("id")
            val touchNavigates = cmd == "shell.touchCommand" && (touchId == "next-unseen" || touchId == "new-in-project")
            val previewCommand = startupPreviewCommand(stale, cmd)
            if (previewCommand != null) {
                val id = (payload as? Map<*, *>)?.get("id") as? String
                if (!id.isNullOrBlank()) {
                    listEntryThread = id
                    if (threadId == id) chosenScreen = Screen.Thread else openOnChange = true
                    send(previewCommand, payload)
                }
            } else if (!origin.readOnly) {
                if (cmd == "sidebar.open") {
                    val id = touchId as? String
                    if (!id.isNullOrBlank() && (threadId != id || transcriptId != id)) {
                        val sidebar = store.view("sidebar")
                        val row = (sidebar["searchRows"].objects.asSequence() +
                            sidebar["conversations"]["rows"].objects.asSequence() +
                            sidebar["sections"].objects.asSequence().flatMap { it["rows"].objects.asSequence() })
                            .firstOrNull { it["id"].text == id }
                        val title = row?.get("title").text ?: "Conversation"
                        openTimedOut = false
                        pendingOpen = dev.hird.android.ui.ConversationOpening(id, title, cmd, ++openAttempt)
                    } else pendingOpen = null
                } else if (cmd == "shell.back" || cmd == "shell.forward" || cmd == "sidebar.new" || cmd == "shell.new" ||
                    cmd == "commander.pick" || cmd == "shell.needs" || starts || touchNavigates) {
                    pendingOpen = null
                }
                if (cmd == "commander.pick" || cmd == "shell.needs" || starts || touchNavigates) openOnChange = true
                send(cmd, payload)
            }
        }
        LaunchedEffect(openRequest.value) {
            if (openRequest.value != null) {
                pendingOpen = null
                listEntryThread = null
                chosenScreen = Screen.Thread
                openRequest.value = null
            }
        }
        val states = remember { TranscriptStates() }
        val c = LocalHird.current
        val metrics = LocalMetrics.current
        val settingsView = store.view("settings")
        val settingsMode = settingsView["mode"].text
        val settingsCover = shell["settings"].flag() || settingsMode == "firstRun" || settingsMode == "updateNeeded"
        val focus = LocalFocusManager.current
        val input = remember(store) { dev.hird.android.ui.BrowserInput() }
        val inputModifier = input.observe(threadId.takeUnless { settingsCover || opening != null }, send)
        // Landscape puts the navigation bar (and a cutout) at the side: keep content clear of it.
        val sides = androidx.compose.foundation.layout.WindowInsetsSides.Horizontal
        val pendingError = pendingErrors.firstOrNull()
        Column(Modifier.fillMaxSize().background(c.canvas)
            .onPreviewKeyEvent { startupKeys.consume(it.key, it.type == KeyEventType.KeyDown, origin.readOnly) }
            .then(inputModifier)
            .then(if (pendingError != null) Modifier.imePadding().navigationBarsPadding() else Modifier)
            .windowInsetsPadding(androidx.compose.foundation.layout.WindowInsets.navigationBars.only(sides))
            .windowInsetsPadding(androidx.compose.foundation.layout.WindowInsets.displayCutout.only(sides))) {
            Box(Modifier.fillMaxWidth().weight(1f)) {
                // `onList`: the short layout's drawer (P626); null elsewhere.
                val thread: @Composable (Modifier, Boolean, Boolean, Boolean, (() -> Unit)?) -> Unit = { m, compact, expanded, covered, onList ->
                    val threadSemantics = if (origin.readOnly) Modifier.clearAndSetSemantics {} else Modifier
                    // The saved chat is read-only but still readable: the parent sees each press
                    // first (Initial pass) and consumes its down, and the up of one that did not
                    // move, so no tap, long press or button inside acts. Moves go through, so the
                    // saved messages scroll (and fling: a drag's up is left alone).
                    val savedOnly = if (origin.readOnly) Modifier.pointerInput(Unit) {
                        val slop = viewConfiguration.touchSlop
                        val downAt = mutableMapOf<PointerId, Offset>()
                        val dragged = mutableSetOf<PointerId>()
                        awaitPointerEventScope {
                            while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach {
                                if (it.changedToDownIgnoreConsumed()) {
                                    downAt[it.id] = it.position
                                    dragged.remove(it.id)
                                    it.consume()
                                } else if (it.changedToUpIgnoreConsumed()) {
                                    downAt.remove(it.id)
                                    if (!dragged.remove(it.id)) it.consume()
                                } else if (downAt[it.id]?.let { from -> (it.position - from).getDistance() > slop } == true) {
                                    dragged.add(it.id)
                                }
                            }
                        }
                    } else Modifier
                    Box(m.then(threadSemantics).then(savedOnly).then(input.threadRegion(threadId.takeUnless { covered || settingsCover || opening != null }, send))) {
                        if (opening != null) {
                            dev.hird.android.ui.ConversationPlaceholder(shell, opening, openTimedOut, onList ?: showList.takeIf { compact }, listDrawer = onList != null) {
                                if (shell["hub"]["unreachable"].flag()) onRetry() else navigate(opening.command, mapOf("id" to opening.id))
                            }
                        } else androidx.compose.runtime.CompositionLocalProvider(dev.hird.android.ui.LocalBrowserInput provides input,
                            dev.hird.android.ui.LocalLinkOpen provides dev.hird.android.ui.LinkOpenMenu.from(store.view("browser"), store.view("transcript")["threadId"].str, navigate)) {
                            ThreadScreen(shell, store.view("transcript"), store.view("composer"), store.view("agents"), store.view("sidebar"), store.view("composerMessageHistory"), states, navigate, browser = store.view("browser"), side = side,
                                onBack = onList ?: showList, onNeeds = { navigate("shell.needs", null) }, showBack = compact || onList != null, expanded = expanded,
                                covered = covered || settingsCover, short = onList != null)
                        }
                    }
                }
                val shellSemantics = if (waiting) Modifier.clearAndSetSemantics {} else Modifier
                androidx.compose.foundation.layout.BoxWithConstraints(Modifier.fillMaxSize().then(shellSemantics)) {
                    // Width picks the class; a wide window that is also short (a phone held
                    // sideways) gets its own layout, not the tablet's (P626).
                    val form = dev.hird.android.ui.FormFactor.of(maxWidth.value, maxHeight.value, metrics)
                    val wideLayout = form.listBeside
                    val expanded = form == dev.hird.android.ui.FormFactor.Expanded
                    val listCoversChat = wideLayout && !expanded && fullListOnMedium
                    val drawer = androidx.compose.material3.rememberDrawerState(androidx.compose.material3.DrawerValue.Closed)
                    val desktop = store.view("sidebar")["desktops"].takeUnless { origin.readOnly }
                    var desktopChat by androidx.compose.runtime.remember(desktop != null) { mutableStateOf(false) }
                    val isThreadPaneVisible = when {
                        desktop != null -> desktopChat && desktop["thread"]["id"].text == threadId
                        form == dev.hird.android.ui.FormFactor.Short -> true
                        wideLayout -> !listCoversChat
                        else -> screen == Screen.Thread
                    }
                    val visibleThread = threadId.takeIf {
                        !origin.readOnly && !settingsCover && isThreadPaneVisible && opening == null
                            && store.view("transcript")["threadId"].text == it
                            && store.view("transcript")["history"]["state"].text.let { history -> history == null || history == "ready" }
                            && !store.view("transcript")["page"]["loading"].flag()
                    }
                    LaunchedEffect(origin, visibleThread) {
                        if (origin.readOnly) return@LaunchedEffect
                        if (visibleThread != null) androidx.compose.runtime.withFrameNanos { }
                        send("shell.threadVisible", mapOf("id" to visibleThread))
                    }
                    if (desktop != null) {
                        dev.hird.android.ui.DesktopPlace(form, store, desktop, navigate,
                            chatVisible = { desktopChat = it },
                            list = { close -> ListScreen(store.view("sidebar"), shell, navigate, openThread = {},
                                onNeeds = { navigate("shell.needs", null) }, onClose = close) },
                            chat = { thread(Modifier.fillMaxSize(), false, false, false,
                                if (form == dev.hird.android.ui.FormFactor.Short) ({ navigate("desktop.hide", null) }) else null) })
                    } else if (form == dev.hird.android.ui.FormFactor.Short) {
                        // Wide and short (P626): the thread takes the whole width; the list is a drawer
                        // opened from the header, closed by Back, a pick, or a tap outside it.
                        val scope = androidx.compose.runtime.rememberCoroutineScope()
                        val closeDrawer: () -> Unit = { scope.launch { drawer.close() } }
                        val openDrawer: () -> Unit = { focus.clearFocus(force = true); scope.launch { drawer.open() } }
                        // Whatever opens another thread (a pick, Needs you, a scene, a link) closes the drawer.
                        LaunchedEffect(opened) { drawer.close() }
                        if (drawer.isOpen) BackHandler(onBack = closeDrawer)
                        else if (!origin.readOnly && shell["canBack"].flag()) BackHandler { navigate("shell.back", null) }
                        // Clipped: the closed drawer sits just off the left edge, which would otherwise
                        // show in the side inset a landscape cutout or navigation bar leaves.
                        androidx.compose.material3.ModalNavigationDrawer(
                            modifier = Modifier.clipToBounds(),
                            drawerState = drawer, gesturesEnabled = drawer.isOpen, scrimColor = c.scrim,
                            drawerContent = {
                                androidx.compose.material3.ModalDrawerSheet(
                                    drawerState = drawer, modifier = Modifier.width(metrics.expandedListWidth),
                                    drawerContainerColor = c.canvas, drawerContentColor = c.text,
                                    drawerShape = androidx.compose.foundation.shape.RoundedCornerShape(metrics.zero),
                                    drawerTonalElevation = metrics.zero,
                                ) {
                                    ListScreen(store.view("sidebar"), shell, navigate, openThread = { closeDrawer() },
                                        onNeeds = { navigate("shell.needs", null); closeDrawer() }, onClose = closeDrawer)
                                }
                            },
                        ) { thread(Modifier.fillMaxSize(), false, false, drawer.isOpen, openDrawer) }
                    } else if (wideLayout) {
                        // Medium and expanded width (A04): the list and the thread side by side, as the
                        // desktop does in a narrow window; one hairline between the regions.
                        if (!origin.readOnly && shell["canBack"].flag() && !listCoversChat) BackHandler { navigate("shell.back", null) }
                        // An unplaced chat retains its scroll state and leaves keyboard focus to the list.
                        Layout(modifier = Modifier.fillMaxSize(), content = {
                            androidx.compose.foundation.layout.Row(Modifier.fillMaxSize()) {
                                if (expanded) Box(Modifier.width(metrics.expandedListWidth).fillMaxHeight()) {
                                    ListScreen(store.view("sidebar"), shell, navigate, openThread = { }, onNeeds = { navigate("shell.needs", null) })
                                } else dev.hird.android.ui.StripScreen(store.view("sidebar"), shell, navigate) {
                                    focus.clearFocus(force = true)
                                    fullListOnMedium = true
                                }
                                Box(Modifier.width(metrics.hairline).fillMaxHeight().background(c.rule))
                                thread(Modifier.weight(1f).fillMaxHeight(), false, expanded, listCoversChat, null)
                            }
                        }) { measurables, constraints ->
                            val chat = measurables.single().measure(constraints)
                            layout(chat.width, chat.height) {
                                if (!listCoversChat) chat.placeRelative(0, 0)
                            }
                        }
                        if (listCoversChat) {
                            val closeList = { fullListOnMedium = false }
                            BackHandler(onBack = closeList)
                            ListScreen(store.view("sidebar"), shell, navigate, openThread = { closeList() },
                                onNeeds = { navigate("shell.needs", null); closeList() }, onClose = closeList)
                        }
                    } else when (screen) {
                        Screen.List -> {
                            val showNotices = !settingsCover && (
                                shell["stoppedWsl"].list.isNotEmpty() || shell["publicNotices"].list.isNotEmpty()
                                    || shell["publicNotices"] == null && shell["status"]["text"].text != null
                                )
                            val noticeMaxHeight = maxHeight / 2
                            Column(Modifier.fillMaxSize().then(if (showNotices) Modifier.navigationBarsPadding() else Modifier)) {
                                Box(Modifier.fillMaxWidth().weight(1f)) {
                                    ListScreen(store.view("sidebar"), shell, navigate, openThread = { id ->
                                        if (!origin.readOnly) {
                                            listEntryThread = id.takeIf { it.isNotEmpty() }
                                            chosenScreen = Screen.Thread
                                        }
                                    }, onNeeds = { navigate("shell.needs", null) })
                                }
                                if (showNotices) {
                                    Column(Modifier.heightIn(max = noticeMaxHeight).verticalScroll(rememberScrollState())) {
                                        WindowNotices(shell, send)
                                    }
                                }
                            }
                        }
                        Screen.Thread -> {
                            // Stop at this visit's entry from the agent list, even with older chats in history.
                            BackHandler {
                                if (opening != null || stale || backGoesToAgentList(threadId, listEntryThread, shell["canBack"].flag())) showList()
                                else navigate("shell.back", null)
                            }
                            thread(Modifier.fillMaxSize(), true, false, false, null)
                        }
                    }
                }
                // Settings covers the list and the thread while it is open (`shell.settings`), and
                // first run or a required update takes the whole window.
                if (settingsCover)
                    dev.hird.android.ui.SettingsScreen(settingsView, navigate, onHubs, keepScreenOn, onKeepScreenOnChange)
                if (waiting) Box(Modifier.matchParentSize().pointerInput(Unit) {
                    awaitPointerEventScope {
                        while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
                    }
                })
                // Attached to a hub that does not answer (or refused the hello, e.g. another build):
                // say which hub, why, and offer Retry and Hubs….
                val conn = HirdRuntime.connection
                // A build mismatch is not "not connected": the card at the bottom explains it.
                if (conn?.mode == "hub" && shell != null && shell["hub"]["offerRecovery"].flag() && !shell["hub"]["mismatch"].flag()
                    && !waiting && (!stale || shell["hub"]["unreachable"].flag()))
                    HubDown(HirdRuntime.selected?.let { if (HirdRuntime.running.size > 1 || it.saved?.label != null) it.fullName else conn.hub } ?: "", shell["hub"]["error"].text ?: shell["status"]["text"].text, onRetry, onHubs)
                // Builds that differ, across every saved hub (docs/17-updates.md): this phone to the
                // newest hub's build, each older hub to this phone's, hirdd waiting for idle.
                LaunchedEffect(shell) { dev.hird.android.core.AppUpdates.observe(shell, BuildConfig.VERSION_NAME) }
                if (conn?.mode == "hub") {
                    dev.hird.android.ui.UpdateCardsOverlay(Modifier.align(Alignment.BottomCenter), visible = !settingsCover)
                }
                (if (stale && !shell["hub"]["unreachable"].flag()) "Updating…" else store.status)?.let { s ->
                    Box(Modifier.fillMaxWidth().statusBarsPadding().padding(top = metrics.startupStatusInset).align(Alignment.TopCenter), contentAlignment = Alignment.Center) {
                        T(s, LocalType.current.small, c.muted)
                    }
                }
            }
            pendingError?.let { error ->
                NoticeBanner(error.text, Modifier.noticeSpacing(), tone = "error",
                    actions = listOf(localNoticeAction("dismiss", dismissNoticeLabel(shell)))) {
                    pendingErrors.remove(error)
                }
            }
        }
        shell["commander"].obj()?.let { CommanderSheet(it, navigate) }
        // Shared from another app: choose the thread (or a new one), then attach and append.
        nextShare(share, shell)?.let { pending ->
            val sh = pending.value
            var target by remember(pending) { mutableStateOf<String?>(null) }
            val composer = store.view("composer")
            val composerKey = composer["key"].text
            val draftText = composer["localText"]?.str ?: composer["text"].str
            if (target == null) dev.hird.android.ui.ShareTargetSheet(store.view("sidebar"), sh, onDismiss = { share.remove(pending) }) { id ->
                if (id == null) send("sidebar.new", null) else send("sidebar.open", mapOf("id" to id))
                target = id ?: "draft"
            } else LaunchedEffect(composerKey) {
                // Once the chosen composer is the open one, hand it the share.
                val ready = composerKey != null && (if (target == "draft") composerKey.startsWith("draft") else composerKey == "thread:$target")
                if (ready) {
                    dev.hird.android.core.shareCommands(composerKey!!, draftText, sh).forEach { (cmd, payload) -> send(cmd, payload) }
                    share.remove(pending)
                    listEntryThread = null
                    chosenScreen = Screen.Thread
                }
            }
        }
        viewer?.let { v -> dev.hird.android.ui.ImageViewer(v) { viewer = null; send("image.close", null) } }
        side.pasteConfirm?.let { p -> dev.hird.android.ui.PasteConfirm(p, send) { side.pasteConfirm = null } }
        shell["dialog"].obj()?.takeIf { it["id"].text != null }?.let { ShellDialog(it, navigate) }
        shell["inboxDialog"].obj()?.let { dev.hird.android.ui.InboxDialogSheet(it, send) }
    }
}

@Composable
private fun HubDown(hub: String, reason: String?, onRetry: () -> Unit, onChange: () -> Unit) {
    val m = LocalMetrics.current
    NoticeBanner(
        text = "Not connected to $hub",
        modifier = Modifier.statusBarsPadding().padding(start = m.m, end = m.m, top = m.touch + m.l),
        tone = "error",
        caption = reason ?: "The hub does not answer. Check that the PC is on, on the same Tailscale account, with Settings → Android turned on.",
        actions = listOf(localNoticeAction("retry", "Retry", primary = true), localNoticeAction("hubs", "Hubs…")),
    ) { action -> if (action.id == "retry") onRetry() else onChange() }
}
