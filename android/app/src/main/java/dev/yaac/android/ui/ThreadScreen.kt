package dev.yaac.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.yaac.android.core.double
import dev.yaac.android.core.flag
import dev.yaac.android.core.get
import dev.yaac.android.core.int
import dev.yaac.android.core.obj
import dev.yaac.android.core.objects
import dev.yaac.android.core.list
import dev.yaac.android.core.scalar
import dev.yaac.android.core.str
import dev.yaac.android.core.text
import kotlinx.coroutines.launch
import dev.yaac.android.ui.transcript.timelineGestures
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** The thread (A05, A07, A12): header, transcript, request cards, composer, control row, pill. */
@Composable
fun ThreadScreen(
    shell: JsonElement?, transcript: JsonElement?, composer: JsonElement?, agents: JsonElement?, sidebar: JsonElement?, history: JsonElement?,
    states: TranscriptStates, send: (String, Any?) -> Unit, onBack: () -> Unit, onNeeds: () -> Unit, showBack: Boolean = true,
    browser: JsonElement? = null, side: SidePaneState? = null, expanded: Boolean = false,
) {
    var addingSide by remember { mutableStateOf(false) }
    val c = LocalYaac.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    var agentsOpen by remember { mutableStateOf(false) }
    var agentsAtHidden by remember { mutableStateOf(false) }
    var threadMenu by remember { mutableStateOf(false) }
    var headerSheet by remember { mutableStateOf(false) }
    val threadId = transcript["threadId"].str
    val selectedThread = shell["threadId"].text
    val agentsOwner = agents["threadId"].text
    var parentVisit by remember { mutableStateOf<AgentParentVisit?>(null) }

    fun openAgent(id: String, parent: Boolean, atHidden: Boolean) {
        parentVisit = selectedThread?.takeIf { parent && it != id }?.let { AgentParentVisit(it, id, atHidden) }
        agentsOpen = false
        send("agents.open", mapOf("id" to id))
    }

    LaunchedEffect(selectedThread, agentsOwner, parentVisit) {
        val visit = parentVisit ?: return@LaunchedEffect
        if (visit.restoreSelection(selectedThread, agentsOwner)) {
            parentVisit = null
            agentsAtHidden = visit.atHidden
            agentsOpen = true
        } else if (selectedThread != visit.source && selectedThread != visit.parent) {
            parentVisit = null
        }
    }
    val backToAgents = parentVisit?.takeIf { it.canReturnFrom(selectedThread) }
    val returnToAgents: () -> Unit = {
        backToAgents?.let {
            parentVisit = it.copy(returning = true)
            send("shell.back", null)
        }
    }
    BackHandler(enabled = backToAgents != null && !agentsOpen, onBack = returnToAgents)

    val pinnedWake = transcript["pinnedWake"].obj
    val pinnedWakeId = pinnedWake?.get("id").text
    val transcriptRows = transcript["rows"]
    val rows = remember(transcriptRows, pinnedWakeId) {
        val projected = transcriptRows.objects
        if (pinnedWakeId == null) projected else projected.filterNot {
            it["kind"].text == "wakeSchedule" && it["id"].text == pinnedWakeId
        }
    }
    val listState = remember(threadId) { androidx.compose.foundation.lazy.LazyListState(firstVisibleItemIndex = maxOf(0, rows.size - 1)) }
    val rowsById = remember(rows) { rows.associateBy { it["id"].str } }
    val visibleRowsById by androidx.compose.runtime.rememberUpdatedState(rowsById)
    val timeline = transcript["timeline"]
    val prompts = (timeline["entries"] as? kotlinx.serialization.json.JsonArray)?.objects
        ?: transcript["prompts"].objects
    val timelineState = dev.yaac.android.ui.transcript.rememberTimelineState(threadId)
    val sideVisible = browser != null && side != null && !showsChat(browser, side)
    val chatVisible = !sideVisible || expanded && !browser["fullScreen"].flag()
    val scope = rememberCoroutineScope()
    val clipboard = LocalClipboardManager.current
    // The open visit's "Unread from here" clear, for the composer below the transcript.
    val unreadClear = remember(threadId) { arrayOf<() -> Unit>({}) }

    val transcriptBody: @Composable ColumnScope.() -> Unit = {
        val haptics = androidx.compose.ui.platform.LocalHapticFeedback.current
        // A prompt picked on the timeline: jumped to as soon as its row is loaded (it may be on an older page).
        var pendingJump by remember(threadId) { mutableStateOf<String?>(null) }
        val jumpToPrompt: (String) -> Unit = { id ->
            pendingJump = id
            send("transcript.prompt", mapOf("id" to id, "threadId" to threadId))
        }
        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth().timelineGestures(timelineState, { prompts }, jumpToPrompt) { strong ->
            haptics.performHapticFeedback(if (strong) androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress else androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
        }) {
            val height = maxHeight
            var follow by remember(threadId) { mutableStateOf(true) }
            // Where the user left off (docs/07-ui.md#unread-from-here-on-android): placed once on return.
            val unread = dev.yaac.android.ui.transcript.rememberUnread(transcript, rows, listState, { follow = false }, send)
            unreadClear[0] = unread::clear
            if (rows.isEmpty()) {
                T(if (transcript["loading"].flag()) "Loading…" else transcript["emptyText"].str, type.ui, c.muted, modifier = Modifier.align(Alignment.Center))
            }
            // One selection over the whole transcript, so it runs across rows (T05).
            androidx.compose.foundation.text.selection.SelectionContainer { LazyColumn(Modifier.fillMaxSize(), state = listState, contentPadding = PaddingValues(
                start = metrics.gutter,
                end = if (agents["visible"].flag() && agents["pill"]["rowIds"].list.isNotEmpty())
                    metrics.dp("agentsPill", "width", 44f) + metrics.s else metrics.gutter,
                top = metrics.xs, bottom = metrics.m,
            )) {
                itemsIndexed(rows, key = { index, row -> row["id"].text ?: "~row:$index" }, contentType = { _, row -> row["kind"].str }) { _, row ->
                    // "Unread from here": drawn inside the row's item, so row indices stay the list's.
                    if (unread.dividerBefore == row["id"].str) Column {
                        dev.yaac.android.ui.transcript.UnreadDivider(unread.count)
                        ThreadTranscriptRow(row, threadId, states, send)
                    } else ThreadTranscriptRow(row, threadId, states, send)
                }
            } }
            dev.yaac.android.ui.transcript.TimelineOverlay(timelineState, prompts, timeline, listState,
                hasOlderPage = transcript["page"]["older"].text != null, historyAway = transcript["historyAway"].flag(),
                onPick = jumpToPrompt)
            // Follow the end while it is in view; page older and newer history at the edges.
            val historyAway = transcript["historyAway"].flag()
            val atEnd by remember(listState) { derivedStateOf { !listState.canScrollForward } }
            // Only the user's own scrolling changes whether the end is followed; new rows do not.
            val currentRows by androidx.compose.runtime.rememberUpdatedState(rows)
            val dragged = remember(listState) { booleanArrayOf(false) }
            LaunchedEffect(listState) {
                listState.interactionSource.interactions.collect { if (it is androidx.compose.foundation.interaction.DragInteraction.Start) dragged[0] = true }
            }
            LaunchedEffect(listState) {
                snapshotFlow { listState.isScrollInProgress }.collect { scrolling ->
                    if (scrolling) return@collect
                    follow = !listState.canScrollForward
                    // The user scrolled past the divider to the end: it has done its job for this
                    // visit. (Following the end as rows stream in does not count.)
                    val byUser = dragged[0]
                    dragged[0] = false
                    val before = unread.dividerBefore
                    if (byUser && follow && before != null && currentRows.indexOfFirst { it["id"].str == before } < listState.firstVisibleItemIndex) unread.clear()
                }
            }
            dev.yaac.android.ui.transcript.KeepAnchor(transcript, rows, listState, follow, { follow = false }, send, hold = unread.busy, discard = unread.tookPlace) // T02
            val lastKey = rows.lastOrNull()?.hashCode()
            // Rows already seen: everything while the end is followed.
            var seenCount by remember(threadId) { mutableStateOf(rows.size) }
            if (follow && seenCount != rows.size) seenCount = rows.size
            LaunchedEffect(threadId, rows.size, lastKey, unread.busy, historyAway) {
                if (follow && !historyAway && !unread.busy && rows.isNotEmpty()) {
                    listState.scrollToItem(rows.size - 1, Int.MAX_VALUE / 2)
                }
            }
            val page = transcript["page"]
            val first by remember(listState) { derivedStateOf { listState.firstVisibleItemIndex } }
            var requestedOlder by remember(threadId) { mutableStateOf<String?>(null) }
            var requestedNewer by remember(threadId) { mutableStateOf<String?>(null) }
            LaunchedEffect(first, atEnd, page) {
                if (page["loading"].flag()) return@LaunchedEffect
                val older = page["older"].text
                val newer = page["newer"].text
                when {
                    first < 2 && older != null && older != requestedOlder -> {
                        requestedOlder = older
                        send("transcript.page", mapOf("id" to "older", "threadId" to threadId))
                    }
                    atEnd && newer != null && newer != requestedNewer -> {
                        requestedNewer = newer
                        send("transcript.page", mapOf("id" to "newer", "threadId" to threadId))
                    }
                }
            }
            // The request cards on screen, so the hub does not notify them (as WPF reports them).
            LaunchedEffect(listState, threadId) {
                snapshotFlow {
                    listState.layoutInfo.visibleItemsInfo.mapNotNull { info -> visibleRowsById[info.key]?.get("requestLocation").obj() }
                        .map { mapOf("target" to it["target"].str, "threadId" to it["threadId"].str, "requestId" to it["requestId"].str) }
                }.distinctUntilChanged().collect { cards -> send("shell.visibleRequests", mapOf("cards" to cards)) }
            }
            androidx.compose.runtime.DisposableEffect(threadId) { onDispose { send("shell.visibleRequests", mapOf("cards" to emptyList<Any>())) } }
            val focusToken = transcript["focusToken"].scalar
            // Applied once per focus: retried only until its row has arrived (it may be on a page
            // that is still loading), never again afterwards, so later row changes leave the view alone.
            var appliedFocus by remember(threadId) { mutableStateOf<String?>(null) }
            LaunchedEffect(focusToken, rows) {
                val token = focusToken ?: return@LaunchedEffect
                if (token == appliedFocus) return@LaunchedEffect
                // The focus that the unread marker's own jump causes is the marker's to apply.
                if (unread.jumping) { appliedFocus = token; return@LaunchedEffect }
                val id = transcript["focusId"].text ?: return@LaunchedEffect
                val i = rows.indexOfFirst { it["id"].str == id || it["actionId"].str == id }
                if (i >= 0) {
                    appliedFocus = token
                    follow = false
                    if (pendingJump != null && (pendingJump == id || pendingJump == rows[i]["actionId"].text)) {
                        pendingJump = null
                        listState.scrollToItem(i)
                    } else listState.animateScrollToItem(i)
                }
            }
            if (rows.isNotEmpty() && (historyAway || !atEnd && !follow)) {
                val jumpEnabled = !historyAway || !page["loading"].flag()
                Row(Modifier.align(Alignment.BottomCenter).padding(bottom = metrics.s)
                    .clip(RoundedCornerShape(metrics.l)).background(c.raised)
                    .clickable(enabled = jumpEnabled) {
                        scope.launch {
                            unread.clear()
                            follow = true
                            if (historyAway) {
                                send("transcript.page", mapOf("id" to "latest", "threadId" to threadId))
                            } else listState.scrollToItem(rows.size - 1, Int.MAX_VALUE / 2)
                        }
                    }.padding(horizontal = metrics.m, vertical = metrics.s),
                    verticalAlignment = Alignment.CenterVertically) {
                    val fresh = rows.size - seenCount
                    val copy = transcript["latestCopy"]
                    val label = when {
                        historyAway -> copy["latest"].text ?: "Latest messages"
                        fresh == 1 -> copy["one"].text ?: "1 new message"
                        fresh > 1 -> "$fresh${copy["suffix"].text ?: " new messages"}"
                        else -> copy["bottom"].text ?: "Jump to bottom"
                    }
                    val ink = if (jumpEnabled) c.text else c.unavailable
                    T(label, type.ui, ink)
                    Spacer(Modifier.width(metrics.xs))
                    Icon(YIcon.ArrowDown, ink, size = metrics.icon)
                }
            }
            val fraction = (agents["pillPosition"].double ?: 0.5).toFloat().coerceIn(0.05f, 0.95f)
            AgentsPill(agents, { hidden -> agentsAtHidden = hidden; agentsOpen = true }, Modifier.align(Alignment.TopEnd).padding(end = 6.dp).offset(y = height * fraction * 0.6f)) { parent -> openAgent(parent, parent = true, atHidden = false) }
        }
    }

    val chat: @Composable ColumnScope.() -> Unit = {
        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
            val noticeLimit = maxHeight / 3
            Column(Modifier.fillMaxSize()) {
                ScrollableNotices(noticeLimit) { ThreadConditionNotices(shell, send) }
                transcriptBody()
                ScrollableNotices(noticeLimit) { WindowNotices(shell, send, includeComposerTarget = false) }
            }
        }
        pinnedWake?.let { wake ->
            PinnedWake(wake, threadId) { payload -> send("transcript.action", payload) }
        }
        // A voice call, whichever thread it is with (docs/07-ui.md#voice-calls-on-android).
        CallBar(composer["key"].text)
        Box(Modifier.navigationBarsPadding()) {
            // The thread's harness logo for the model control (a started thread never changes provider).
            val logo = remember(sidebar, threadId) { threadLogo(sidebar, threadId) }
            androidx.compose.runtime.CompositionLocalProvider(LocalThreadTitle provides shell["title"].str) {
                // Sending a message ends the visit's "Unread from here" divider.
                Composer(composer, { cmd, payload -> if (cmd == "composer.send" || cmd == "composer.sendNow") unreadClear[0](); send(cmd, payload) }, history, logo)
            }
        }
    }

    Column(Modifier.fillMaxSize().background(c.canvas).statusBarsPadding().imePadding()) {
        Header(shell, (if (backToAgents != null) returnToAgents else onBack).takeIf { showBack }, onNeeds, send, { headerSheet = true },
            onAddSide = { addingSide = true }.takeIf { browser != null && browser["tabs"].objects.isEmpty() },
            onCommander = {
                val approval = if (chatVisible && selectedThread == threadId) listState.layoutInfo.visibleItemsInfo.firstNotNullOfOrNull { item ->
                    rowsById[item.key]?.takeIf {
                        it["kind"].str == "approval" && it["pending"].flag() && it["actionable"].flag(true)
                    }?.get("actionId").text
                } else null
                send("commander.open", mapOf("card" to approval, "threadId" to approval?.let { threadId }))
            }) { threadMenu = true }
        // The side pane's tabs (Files, Terminal, Browser) beside the chat, at compact width.
        if (browser != null) SideTabs(browser, shell["threadId"].str, send, addingSide, side) { addingSide = it }
        Spacer(Modifier.height(4.dp))
        when {
            sideVisible && expanded && !browser["fullScreen"].flag() ->
                SideSplit(browser, shell["threadId"].str, side!!, send, Modifier.weight(1f)) {
                    Column(Modifier.fillMaxSize(), content = chat)
                }
            sideVisible -> BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
                val noticeLimit = maxHeight / 3
                Column(Modifier.fillMaxSize()) {
                    ScrollableNotices(noticeLimit) { ThreadConditionNotices(shell, send) }
                    SideContent(browser, shell["threadId"].str, side!!, send, Modifier.weight(1f))
                    ScrollableNotices(noticeLimit) { WindowNotices(shell, send) }
                }
            }
            else -> Column(Modifier.weight(1f).fillMaxWidth(), content = chat)
        }
    }

    if (headerSheet) HeaderSheet(shell, sidebar, send) { headerSheet = false }
    if (agentsOpen) AgentsSheet(agents, send, { agentsOpen = false }, atHidden = agentsAtHidden) { id, parent ->
        openAgent(id, parent, agentsAtHidden)
    }
    if (threadMenu) {
        val selected = sidebar["sections"].objects.flatMap { it["rows"].objects }.firstOrNull { it["id"].str == shell["threadId"].str }
        fun places(key: String) = shell[key].objects.map { ActionItem("history:" + (it["steps"].int ?: 0), it["label"].str, true, it["detail"].text, false, null, emptyList(), false) }
        val timelineAvailable = chatVisible && (prompts.size >= metrics.number("timeline", "minEntries", 2f).toInt() ||
            prompts.any { it["boundary"].flag() })
        val nav = listOfNotNull(
            ActionItem("nav.timeline", timeline["label"].text ?: "Message timeline", true, null, false, null, emptyList(), false)
                .takeIf { timelineAvailable },
            ActionItem("nav.forward", "Forward", shell["canForward"].flag(), null, false, null, emptyList(), false),
            ActionItem("nav.backList", "Back history", places("back").isNotEmpty(), null, false, null, places("back"), false),
            ActionItem("nav.forwardList", "Forward history", places("forward").isNotEmpty(), null, false, null, places("forward"), false),
            ActionItem("", "", false, null, false, null, emptyList(), false),
        )
        ActionSheet(shell["title"].str, nav + ActionItem.list(selected?.get("actions")), { threadMenu = false }) { a ->
            when (a.id) {
                "nav.timeline" -> {
                    threadMenu = false
                    timelineState.pickerOpen = true
                }
                "nav.forward" -> send("shell.forward", null)
                "copyId" -> clipboard.setText(AnnotatedString(selected?.get("copyId").text ?: shell["threadId"].str))
                else -> if (a.id.startsWith("history:")) send("shell.history", mapOf("steps" to a.id.removePrefix("history:").toInt()))
                    else send("sidebar.action", mapOf("action" to a.id, "ids" to listOf(shell["threadId"].str)))
            }
        }
    }
}

@Composable
private fun ThreadTranscriptRow(
    row: JsonObject,
    threadId: String,
    states: TranscriptStates,
    send: (String, Any?) -> Unit,
) {
    val kind = row["kind"].str
    val action: (Map<String, Any?>) -> Unit = { send("transcript.action", it) }
    when (kind) {
        "wakeDelivery", "wakeOutcome" -> WakeHistoryRow(row, kind == "wakeDelivery", threadId, action)
        else -> TranscriptRow(row, threadId, states.of(threadId, row["id"].str), action)
    }
}

@Composable
private fun Header(shell: JsonElement?, onBack: (() -> Unit)?, onNeeds: () -> Unit, send: (String, Any?) -> Unit, onTitle: () -> Unit, onAddSide: (() -> Unit)? = null, onCommander: () -> Unit, onMenu: () -> Unit) {
    val c = LocalYaac.current
    val type = LocalType.current
    Row(Modifier.fillMaxWidth().padding(start = 2.dp, end = 2.dp, top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        if (onBack != null) IconButton(YIcon.Back, "Back to the list", onClick = onBack) else Spacer(Modifier.width(12.dp))
        // Which hub this thread is on, quietly, when the phone has several (P404). The wide
        // layout shows it in the list beside.
        if (onBack != null && dev.yaac.android.core.YaacRuntime.running.size > 1) { HubBadge(subtle = true); Spacer(Modifier.width(8.dp)) }
        val mark = shell["mark"].text
        if (shell["hasThread"].flag() && mark == null && shell["readOnly"].flag()) { Icon(YIcon.Lock, c.muted, size = 15.dp, strokeWidth = 1.8f); Spacer(Modifier.width(8.dp)) }
        if (shell["hasThread"].flag() && mark != null) {
            StateMark(mark, size = 16.dp, fast = shell["fast"].flag(), ultrafast = shell["ultrafast"].flag())
            Spacer(Modifier.width(8.dp))
        }
        Column(Modifier.weight(1f).clip(RoundedCornerShape(6.dp)).clickable(onClickLabel = "Thread details", onClick = onTitle).padding(vertical = 2.dp)) {
            T(shell["title"].str, type.title.copy(fontSize = 19.sp), maxLines = 1)
            val tag = shell["tag"].text
            val location = shell["location"].text
            // State · breadcrumb on one line, the breadcrumb ellipsised first.
            Row(verticalAlignment = Alignment.CenterVertically) {
                tag?.let { T(it, type.ui, toneColor(shell["tagTone"].text, c), maxLines = 1) }
                if (tag != null && location != null) T(" · ", type.ui, c.muted)
                location?.let { T(it, type.ui, c.muted, maxLines = 1, modifier = Modifier.weight(1f, fill = false)) }
            }
        }
        NeedsButton(shell["needs"].int ?: 0, onNeeds)
        // The orchestration's budget is limiting it: the mark opens the agents sheet's budget line.
        dev.yaac.android.ui.transcript.HeaderBudget(shell, send) // T01: the reason and Continue
        if (onAddSide != null) IconButton(YIcon.CirclePlus, "Open beside the chat", strokeWidthIcon = 1.7f, onClick = onAddSide)
        IconButton(YIcon.Command, "Commander") { onCommander() }
        IconButton(YIcon.More, "Thread menu", strokeWidthIcon = 3f, onClick = onMenu)
    }
    shell["links"].objects.takeIf { it.isNotEmpty() }?.let { links ->
        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(start = 52.dp, bottom = 2.dp), verticalAlignment = Alignment.CenterVertically) {
            for (l in links) {
                val id = l["id"].text
                T(l["label"].str, type.small, if (id == null) c.muted else c.text, maxLines = 1,
                    modifier = if (id == null) Modifier.padding(end = 5.dp) else Modifier.clip(RoundedCornerShape(4.dp)).clickable { send("sidebar.open", mapOf("id" to id)) }.padding(horizontal = 4.dp, vertical = 2.dp))
            }
        }
    }
}

@Composable
private fun IconButton(icon: YIcon, description: String, strokeWidthIcon: Float, onClick: () -> Unit) {
    val c = LocalYaac.current
    Box(Modifier.padding(0.dp).clip(RoundedCornerShape(6.dp)).clickable(onClickLabel = description, onClick = onClick)
        .semantics { contentDescription = description }.padding(11.dp), contentAlignment = Alignment.Center) {
        Icon(icon, c.text, size = 22.dp, strokeWidth = strokeWidthIcon)
    }
}

private fun toneColor(tone: String?, c: YaacColors) = when (tone) {
    "needs", "needsYou", "needs you" -> c.warning
    "failed" -> c.failure
    "done" -> c.success
    else -> c.muted
}

/** The open thread's harness logo and colour, from its row in the list. */
private fun threadLogo(sidebar: JsonElement?, threadId: String): Pair<String, androidx.compose.ui.graphics.Color?>? {
    fun walk(e: JsonElement?): Pair<String, androidx.compose.ui.graphics.Color?>? {
        when (e) {
            is kotlinx.serialization.json.JsonObject -> {
                if (e["id"].str == threadId) {
                    val l2 = e["line2"].obj()
                    (l2?.get("logo").text ?: e["logo"].text)?.let { return it to parseColor(l2?.get("logoColor").text ?: e["logoColor"].text) }
                }
                for (v in e.values) walk(v)?.let { return it }
            }
            is kotlinx.serialization.json.JsonArray -> for (v in e) walk(v)?.let { return it }
            else -> {}
        }
        return null
    }
    return if (threadId.isEmpty()) null else walk(sidebar)
}
