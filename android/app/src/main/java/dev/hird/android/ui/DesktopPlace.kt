package dev.hird.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.changedToDownIgnoreConsumed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import dev.hird.android.core.*
import dev.hird.android.ui.agents.PillEntry
import dev.hird.android.ui.agents.marksOf
import kotlinx.serialization.json.JsonElement
import kotlin.math.roundToInt

@Composable
internal fun DesktopPlace(
    form: FormFactor, store: ViewStore, d: JsonElement, send: SendDesktop,
    chatVisible: (Boolean) -> Unit, list: @Composable ((() -> Unit)?) -> Unit, chat: @Composable () -> Unit,
    media: DesktopOverlay? = null, initiallyDocked: Boolean = false,
) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val id = d["selected"].obj
    val stream = d["stream"].long
    val connected = stream != null && d["entry"]["state"].str == "connected"
    val short = form == FormFactor.Short
    val expanded = form == FormFactor.Expanded
    val below = !expanded && !short && LocalConfiguration.current.orientation == android.content.res.Configuration.ORIENTATION_PORTRAIT
    var full by rememberSaveable(short) { mutableStateOf(short) }
    val immersive = full && connected
    var drawer by remember(id, d["new"], stream) { mutableStateOf(false) }
    var panel by rememberSaveable(id) { mutableStateOf(initiallyDocked) }
    var over by rememberSaveable { mutableStateOf(false) }
    var open by remember(connected, id) { mutableStateOf(false) }
    var height by rememberSaveable { mutableFloatStateOf(.4f) }
    var width by rememberSaveable { mutableFloatStateOf(.4f) }
    var bubbleX by rememberSaveable { mutableFloatStateOf(1f) }
    var bubbleY by rememberSaveable { mutableFloatStateOf(.95f) }
    var sheet by rememberSaveable { mutableFloatStateOf(.5f) }
    val thread = d["thread"]["id"].text
    var picking by remember(thread, id) { mutableStateOf(thread == null) }
    val density = LocalDensity.current
    val ime = WindowInsets.ime.getBottom(density)
    val nav = WindowInsets.navigationBars.getBottom(density)
    var focused by remember(stream) { mutableStateOf(false) }
    val keyboard = ime > nav && focused
    val dock = panel && !over && connected
    val collapsed = dock && below && keyboard
    val showing = connected && panel && (if (over) open else !collapsed)
    val visible = showing && !picking && thread != null
    val session = mapOf("id" to id, "stream" to stream)
    fun answer(body: Map<String, Any?>) = send("desktop.answer", session + ("answer" to body))
    val view = remember(stream) { arrayOfNulls<DesktopView>(1) }
    fun leavePicture() {
        view[0]?.clearFocus()
        focused = false
    }
    LaunchedEffect(visible, id, stream) {
        chatVisible(visible)
        if (id != null) send("desktop.chat", session + ("shown" to visible))
    }
    if (immersive) ImmersiveSystemBars()
    LaunchedEffect(drawer) { if (drawer) send("desktop.refresh", null) }
    if (id == null && !d["new"].flag() && !expanded) {
        BackHandler { send("sidebar.action", mapOf("action" to "tab.threads")) }
        list(null)
        return
    }
    BackHandler {
        when {
            drawer -> drawer = false
            over && open -> open = false
            else -> send("desktop.hide", null)
        }
    }
    Row(Modifier.fillMaxSize().background(c.canvas)) {
        if (expanded && !immersive) Box(Modifier.width(m.expandedListWidth)) { list(null) }
        if (id == null && !d["new"].flag()) {
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                TextAction("New desktop") { send("desktop.new", null) }
            }
            return@Row
        }
        val bars = if (immersive) Modifier else Modifier.statusBarsPadding().navigationBarsPadding()
        BoxWithConstraints(Modifier.weight(1f).fillMaxHeight().then(bars)) {
            val w = constraints.maxWidth
            val h = constraints.maxHeight
            val panelWidth = (maxWidth * width).coerceAtLeast(m.desktopPanelMin).coerceAtMost(maxWidth * .7f)
            val panelHeight = maxHeight * (if (over) sheet else height)
            val dockWidth = if (dock && !below) panelWidth else m.zero
            val dockHeight = if (dock && below) panelHeight else m.zero
            val rowHeight = if (short && !keyboard) m.zero else m.desktopKeyRow
            // IME and key row cover the existing viewport. A collapsed portrait dock
            // keeps its old reservation until the keyboard closes.
            val areaWidth = with(density) { (maxWidth - dockWidth).roundToPx() }
            val areaHeight = with(density) { (maxHeight - dockHeight - if (short) m.zero else m.desktopKeyRow).roundToPx() }
            val scale = (density.density * 100).roundToInt()
            LaunchedEffect(id, stream, areaWidth, areaHeight, scale) {
                if (id != null) send("desktop.area", session + mapOf("width" to areaWidth, "height" to areaHeight, "scale" to scale))
            }
            if (!connected || stream == null) {
                key(id,stream) { DesktopSignIn(d, send, ::answer) }
                return@BoxWithConstraints
            }
            val sound = DesktopSound.from(d)
            var retry by remember(stream) { mutableStateOf(0) }
            val audioStatus = key(retry) { desktopSoundStatus(store, stream, sound, d["teamsAudioActive"].flag()) }
            val stopped = d["audioStopped"].flag() || audioStatus == DesktopSound.STOPPED
            fun toggleMute() {
                if (sound != null) send("desktop.mute", session + ("muted" to !sound.muted))
            }
            @Composable fun soundControl() {
                if (stopped) TextAction("Audio stopped · Retry") {
                    retry++
                    send("desktop.retryAudio", session)
                } else DesktopMute(sound, ::toggleMute)
            }
            val keys = remember(stream) { DesktopKeys() }
            val touch = d["entry"]["touch"].flag()
            var direct by remember(stream, touch) { mutableStateOf(false) }
            var menu by remember { mutableStateOf(false) }
            val cover = if (keyboard) (ime - if (immersive) 0 else nav).coerceAtLeast(0) else 0
            val bottom = maxOf(with(density) { cover.toDp() }, if (collapsed) m.zero else dockHeight)
            keys.input = { events -> send("desktop.input", session + ("inputs" to events)) }
            key(stream) {
                AndroidView(factory = { context ->
                    DesktopView(context, keys).also { v ->
                        view[0] = v
                        v.post { v.requestFocus() }
                    }
                }, modifier = Modifier.width(maxWidth - dockWidth).height(with(density) { areaHeight.toDp() }),
                    onRelease = { it.releaseAll() }, update = { v ->
                        v.media = media
                        v.focusChanged = { focused = it }
                        v.release = { send("desktop.release", session) }
                        v.acknowledge = { send("desktop.ack", session) }
                        v.fullScreen = { full = !full }
                        v.direct = direct
                        v.covered = with(density) { (bottom + rowHeight).roundToPx() - (h - areaHeight) }.coerceAtLeast(0)
                        store.desktopTile?.takeIf { it.stream == stream }?.let(v::present)
                        store.desktopPointer?.takeIf { it.stream == stream }?.let(v::updatePointer)
                    })
            }
            TeamsCallBar(d, send, Modifier.align(Alignment.TopStart).padding(start = m.s, top = m.s))
            val bar = Modifier.align(Alignment.BottomStart).padding(bottom = bottom).width(maxWidth - dockWidth)
            if (short && !keyboard) {
                Row(Modifier.align(Alignment.TopEnd).padding(end = dockWidth + m.s, top = m.s)
                    .background(c.panel.copy(alpha = .9f), CircleShape), verticalAlignment = Alignment.CenterVertically) {
                    TextAction("Keys") { view[0]?.keyboard(true) }
                    soundControl()
                    IconButton(YIcon.More, "Desktop menu") { menu = true }
                }
            } else Row(bar.height(rowHeight).background(c.panel), verticalAlignment = Alignment.CenterVertically) {
                TextAction("Keys") { view[0]?.keyboard(!keyboard) }
                KeyRow(keys, Modifier.weight(1f))
                soundControl()
                IconButton(YIcon.More, "Desktop menu") { menu = true }
            }
            if (menu) HirdSheet({ menu = false }) {
                Column(Modifier.verticalScroll(rememberScrollState()).padding(horizontal = m.l, vertical = m.s)) {
                    val e = d["entry"]
                    T(e["name"].text ?: id["host"].str, LocalType.current.title)
                    T(listOfNotNull(e["width"].scalar, e["height"].scalar).joinToString(" × ") +
                        if (e["resizable"].flag()) "" else " · Server resize unavailable, fitting picture", color = c.muted)
                    d["error"].text?.let { T(it, color = c.failure) }
                    fun act(block: () -> Unit) {
                        menu = false
                        block()
                    }
                    TextAction("Desktops") { act { if (short) drawer = true else send("desktop.hide", null) } }
                    TextAction("Thread") { act {
                        leavePicture()
                        panel = true
                        open = true
                    } }
                    TextAction(if (full) "Exit full screen" else "Full screen") { act { full = !full } }
                    if (touch) TextAction(if (direct) "Pointer mode" else "Touch mode") {
                        act { view[0]?.releaseAll(); direct = !direct }
                    } else T("Touch mode is unavailable on this server.", color = c.muted)
                    TextAction("Ctrl+Alt+Del") { act { keys.secureAttention() } }
                    TextAction("Fit") { act { view[0]?.zoom = 1f } }
                    TextAction("100%") { act { view[0]?.actualSize() } }
                    if (sound != null) {
                        if (sound.activeRemote) T("Audio stays on the remote desktop for this session.", color = c.muted)
                        else TextAction(if (sound.muted) "Unmute on this device" else "Mute on this device") { toggleMute() }
                        audioStatus?.let { T(it, color = c.muted) }
                        DesktopAudioPreference(d, send)
                    }
                    TextAction("Disconnect") { act { send("desktop.disconnect", session) } }
                    T("Sign-in options", LocalType.current.title)
                    T("Changing method disconnects everyone on this desktop.", color = c.muted)
                    Methods(d) { act { answer(it) } }
                    TeamsOptions(d, send)
                    DesktopCertificate(e)
                }
            }
            if (panel && !showing) {
                DesktopBubble(d["thread"], w, h - with(density) { (bottom + rowHeight).roundToPx() },
                    bubbleX, bubbleY, { x, y -> bubbleX = x; bubbleY = y }) {
                    leavePicture()
                    over = true
                    open = true
                }
            }
            if (showing) {
                if (over) Box(Modifier.fillMaxSize().clickable { open = false })
                val shape = if (below) Modifier.fillMaxWidth().height(panelHeight) else Modifier.width(panelWidth).fillMaxHeight()
                Box(Modifier.align(Alignment.BottomEnd).then(shape).background(c.canvas)
                    .pointerInput(Unit) {
                        awaitPointerEventScope {
                            while (true) if (awaitPointerEvent(PointerEventPass.Initial).changes.any { it.changedToDownIgnoreConsumed() }) leavePicture()
                        }
                    }) {
                    val handle = if (below) Modifier.fillMaxWidth().height(m.desktopDividerHit) else Modifier.fillMaxHeight().width(m.desktopDividerHit)
                    Box(handle.pointerInput(below, over, w, h) {
                        detectDragGestures { change, delta ->
                            change.consume()
                            when {
                                !below -> width = (width - delta.x / w).coerceIn(.25f, .7f)
                                over -> sheet = (sheet - delta.y / h).coerceIn(.35f, 1f)
                                else -> height = (height - delta.y / h).coerceIn(.25f, .7f)
                            }
                        }
                    }, contentAlignment = Alignment.Center) {
                        Box((if (below) Modifier.fillMaxWidth().height(m.desktopDividerLine) else Modifier.fillMaxHeight().width(m.desktopDividerLine)).background(c.rule))
                    }
                    Column(Modifier.padding(start = if (below) m.zero else m.desktopDividerHit, top = if (below) m.desktopDividerHit else m.zero)) {
                        Row(Modifier.fillMaxWidth().height(m.desktopPanelHeader).background(c.panel), verticalAlignment = Alignment.CenterVertically) {
                            T(d["thread"]["title"].text ?: "Choose thread", modifier = Modifier.weight(1f)
                                .clickable { picking = !picking || thread == null }.padding(m.s), maxLines = 1)
                            TextAction(if (over) "Dock" else "Float") { over = !over; open = false }
                            IconButton(YIcon.Close, "Close chat") { if (over) open = false else panel = false }
                        }
                        if (picking || thread == null) {
                            ThreadPicker(store.view("sidebar")) { choice ->
                                send("desktop.chat", session + mapOf("thread" to choice, "shown" to true))
                                picking = false
                            }
                        } else if (store.view("shell")["threadId"].text == thread) chat()
                    }
                }
            }
        }
    }
    if (drawer) {
        Box(Modifier.fillMaxSize().background(c.scrim).clickable { drawer = false }) {
            Box(Modifier.width(m.expandedListWidth).background(c.canvas)) { list { drawer = false } }
        }
    }
}

@Composable
private fun ThreadPicker(sidebar: JsonElement?, pick: (String) -> Unit) {
    var query by remember { mutableStateOf("") }
    Column(Modifier.fillMaxSize().imePadding()) {
        DesktopField("Search threads", query) { query = it }
        val rows = sidebar["sections"].objects.flatMap { it["rows"].objects }
        LazyColumn {
            items(rows.filter { it["title"].str.contains(query.trim(), true) }) { row ->
                DesktopThreadRow(row) { pick(row["id"].str) }
            }
        }
    }
}

@Composable
private fun DesktopBubble(thread: JsonElement?, width: Int, height: Int, initialX: Float, initialY: Float,
    rememberPosition: (Float, Float) -> Unit, expand: () -> Unit) {
    val m = LocalMetrics.current
    val size = with(LocalDensity.current) { m.desktopBubble.roundToPx() }
    val w = (width - size).coerceAtLeast(1)
    val h = (height - size).coerceAtLeast(1)
    var x by remember { mutableFloatStateOf(initialX) }
    var y by remember { mutableFloatStateOf(initialY) }
    Box(Modifier.offset { IntOffset((x * w).roundToInt(), (y * h).roundToInt()) }.size(m.desktopBubble)
        .clip(CircleShape).background(LocalHird.current.raised).clickable(onClick = expand)
        .pointerInput(w, h) {
            detectDragGestures(onDragEnd = {
                if (minOf(x, 1 - x) * w < minOf(y, 1 - y) * h) x = x.roundToInt().toFloat()
                else y = y.roundToInt().toFloat()
                rememberPosition(x, y)
            }) { change, delta ->
                change.consume()
                x = (x + delta.x / w).coerceIn(0f, 1f)
                y = (y + delta.y / h).coerceIn(0f, 1f)
            }
        }, contentAlignment = Alignment.Center) {
        val row = thread.obj
        if (row == null) T("Chat", LocalType.current.small)
        else PillAgent(PillEntry.Agent(row["id"].str, row, marksOf(row)))
    }
}

@Composable
private fun KeyRow(keys: DesktopKeys, modifier: Modifier) {
    val m = LocalMetrics.current
    var functions by remember { mutableStateOf(false) }
    val c = LocalHird.current
    key(functions) {
        Row(modifier.horizontalScroll(rememberScrollState())) {
            @Composable fun cap(label: String, scan: Int, modifierKey: Boolean = false) {
                val state = keys.modifiers[scan]
                Box(Modifier.height(m.desktopKeyRow).widthIn(min = m.desktopKeyMin).background(if (state == null) c.panel else c.selected)
                    .clickable { if (modifierKey) keys.toggle(scan) else keys.press(scan) }.padding(horizontal = m.desktopKeyPadX),
                    contentAlignment = Alignment.Center) {
                    T(if (state == 2) "$label •" else label, LocalType.current.small)
                }
            }
            TextAction(if (functions) "ABC" else "Fn") { functions = !functions }
            if (functions) {
                for (n in 1..12) cap("F$n", if (n <= 10) 58 + n else 76 + n)
                cap("Home", 0xe047)
                cap("End", 0xe04f)
                cap("PgUp", 0xe049)
                cap("PgDn", 0xe051)
                cap("Del", 0xe053)
                TextAction("Ctrl+Alt+Del") { keys.secureAttention() }
            } else {
                cap("Ctrl", 29, true)
                cap("Alt", 56, true)
                cap("Win", 0xe05b, true)
                cap("Esc", 1)
                cap("Tab", 15)
                cap("←", 0xe04b)
                cap("↑", 0xe048)
                cap("↓", 0xe050)
                cap("→", 0xe04d)
            }
        }
    }
}
