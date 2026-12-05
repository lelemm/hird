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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.foundation.border
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.IntOffset
import dev.yaac.android.core.StartupFrame
import dev.yaac.android.core.double
import dev.yaac.android.core.flag
import dev.yaac.android.core.get
import dev.yaac.android.core.int
import dev.yaac.android.core.obj
import dev.yaac.android.core.objects
import dev.yaac.android.core.scalar
import dev.yaac.android.core.str
import dev.yaac.android.core.text
import kotlinx.coroutines.launch
import dev.yaac.android.ui.agents.pillEntries
import dev.yaac.android.ui.transcript.timelineGestures
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** The thread (A05, A07, A12): header, transcript, request cards, composer, control row, pill. */
@Composable
fun ThreadScreen(
    shell: JsonElement?, transcript: JsonElement?, composer: JsonElement?, agents: JsonElement?, sidebar: JsonElement?, history: JsonElement?,
    states: TranscriptStates, send: (String, Any?) -> Unit, onBack: () -> Unit, onNeeds: () -> Unit, showBack: Boolean = true,
    browser: JsonElement? = null, side: SidePaneState? = null, expanded: Boolean = false, covered: Boolean = false,
) {
    var addingSide by remember { mutableStateOf(false) }
    val startup = StartupFrame.from(shell)
    val c = LocalYaac.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    var agentsOpen by remember(startup) { mutableStateOf(false) }
    var agentsAtHidden by remember(startup) { mutableStateOf(false) }
    var threadMenu by remember(startup) { mutableStateOf(false) }
    var headerSheet by remember(startup) { mutableStateOf(false) }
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
    val resetTimelineCursorOnScroll = remember(timelineState) {
        object : NestedScrollConnection {
            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (source == NestedScrollSource.UserInput) timelineState.accessibilityCursor = null
                return Offset.Zero
            }
        }
    }
    val sideVisible = browser != null && side != null && !showsChat(browser, side)
    val chatVisible = !sideVisible || expanded && !browser["fullScreen"].flag()
    val canAddSide = browser != null && browser["tabs"].objects.isEmpty()
    val agentEntries = remember(agents) { if (agents["visible"].flag()) pillEntries(agents) else emptyList() }
    val agentPillWidth = maxOf(metrics.touch, metrics.dp("agentsPill", "width", 44f))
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
            timelineState.accessibilityCursor = id
            send("transcript.prompt", mapOf("id" to id, "threadId" to threadId))
        }
        var follow by remember(threadId) { mutableStateOf(true) }
        // Where the user left off (docs/07-ui.md#unread-from-here-on-android): placed once on return.
        val unread = dev.yaac.android.ui.transcript.rememberUnread(transcript, rows, listState, { follow = false }, send)
        unreadClear[0] = unread::clear
        val historyAway = transcript["historyAway"].flag()
        val atEnd by remember(listState) { derivedStateOf { !listState.canScrollForward } }
        // Rows already seen: everything while the end is followed.
        var seenCount by remember(threadId) { mutableStateOf(rows.size) }
        if (follow && seenCount != rows.size) seenCount = rows.size
        val page = transcript["page"]
        val showJump = rows.isNotEmpty() && (historyAway || !atEnd && !follow)
        val density = LocalDensity.current
        var jumpHeight by remember(threadId) { mutableStateOf(metrics.touch + metrics.xs) }
        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth().timelineGestures(timelineState, { prompts }, jumpToPrompt) { strong ->
            haptics.performHapticFeedback(if (strong) androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress else androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
        }) {
            val height = maxHeight
            if (rows.isEmpty()) {
                T(if (transcript["loading"].flag()) "Loading…" else transcript["emptyText"].str, type.ui, c.muted, modifier = Modifier.align(Alignment.Center))
            }
            // One selection over the whole transcript, so it runs across rows (T05).
            androidx.compose.foundation.text.selection.SelectionContainer { LazyColumn(Modifier.fillMaxSize().nestedScroll(resetTimelineCursorOnScroll), state = listState, contentPadding = PaddingValues(
                start = metrics.gutter,
                end = if (agentEntries.isNotEmpty()) agentPillWidth + metrics.m else metrics.gutter,
                top = metrics.xs, bottom = if (showJump) jumpHeight + metrics.xs else metrics.m,
            )) {
                itemsIndexed(rows, key = { index, row -> row["id"].text ?: "~row:$index" }, contentType = { _, row -> row["kind"].str }) { _, row ->
                    // "Unread from here": drawn inside the row's item, so row indices stay the list's.
                    if (unread.dividerBefore == row["id"].str) Column {
                        dev.yaac.android.ui.transcript.UnreadDivider(unread.count)
                        ThreadTranscriptRow(row, threadId, states, send)
                    } else ThreadTranscriptRow(row, threadId, states, send)
                }
            } }
            if (showJump) {
                val jumpEnabled = !historyAway || !page["loading"].flag()
                val jumpShape = RoundedCornerShape(metrics.touch / 2)
                // Keep the transcript visible on either side of the floating surface. Protect
                // any request card underneath it when a clear slot higher up is available.
                val jumpShift by remember(listState, density, metrics) {
                    derivedStateOf {
                        val layout = listState.layoutInfo
                        val heightPx = with(density) { jumpHeight.roundToPx() }
                        val protected = layout.visibleItemsInfo.mapNotNull { item ->
                            val kind = visibleRowsById[item.key]?.get("kind").text ?: return@mapNotNull null
                            if (!isTranscriptCard(kind) && kind != "request") return@mapNotNull null
                            val top = item.offset - layout.viewportStartOffset
                            top until top + item.size
                        }
                        val desired = (layout.viewportSize.height - heightPx).coerceAtLeast(0)
                        val safe = dev.yaac.android.ui.transcript.jumpPillTop(layout.viewportSize.height, heightPx,
                            protected, with(density) { metrics.xs.roundToPx() })
                        safe - desired
                    }
                }
                Row(Modifier.align(Alignment.BottomCenter).offset { IntOffset(0, jumpShift) }
                    .onSizeChanged { jumpHeight = with(density) { it.height.toDp() } }.padding(bottom = metrics.xs)
                    .shadow(metrics.xs, jumpShape, clip = false)
                    .clip(jumpShape).background(c.raised)
                    .border(metrics.hairline, c.muted.copy(alpha = 0.55f), jumpShape)
                    .clickable(enabled = jumpEnabled) {
                        scope.launch {
                            unread.clear()
                            timelineState.accessibilityCursor = null
                            follow = true
                            if (historyAway) {
                                send("transcript.page", mapOf("id" to "latest", "threadId" to threadId))
                            } else listState.scrollToItem(rows.size - 1, Int.MAX_VALUE / 2)
                        }
                    }.heightIn(min = metrics.touch).padding(horizontal = metrics.m, vertical = metrics.xs),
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
            dev.yaac.android.ui.transcript.TimelineOverlay(timelineState, prompts, timeline, listState,
                hasOlderPage = transcript["page"]["older"].text != null, historyAway = transcript["historyAway"].flag(),
                onPick = jumpToPrompt)
            // Follow the end while it is in view; page older and newer history at the edges.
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
            LaunchedEffect(threadId, rows.size, lastKey, unread.busy, historyAway) {
                if (follow && !historyAway && !unread.busy && rows.isNotEmpty()) {
                    listState.scrollToItem(rows.size - 1, Int.MAX_VALUE / 2)
                }
            }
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
            val currentSend by androidx.compose.runtime.rememberUpdatedState(send)
            if (!covered && !startup.readOnly) {
                LaunchedEffect(listState, threadId, startup) {
                    snapshotFlow {
                        listState.layoutInfo.visibleItemsInfo.mapNotNull { info -> visibleRowsById[info.key]?.get("requestLocation").obj() }
                            .map { mapOf("target" to it["target"].str, "threadId" to it["threadId"].str, "requestId" to it["requestId"].str) }
                    }.distinctUntilChanged().collect { cards -> currentSend("shell.visibleRequests", mapOf("cards" to cards)) }
                }
                androidx.compose.runtime.DisposableEffect(threadId, startup) { onDispose { send("shell.visibleRequests", mapOf("cards" to emptyList<Any>())) } }
            }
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
                    } else {
                        timelineState.accessibilityCursor = null
                        listState.animateScrollToItem(i)
                    }
                }
            }
            if (agentEntries.isNotEmpty()) {
                val fraction = (agents["pillPosition"].double ?: 0.5).toFloat().coerceIn(0.05f, 0.95f)
                AgentsPill(agents, agentEntries, agentPillWidth,
                    { hidden -> agentsAtHidden = hidden; agentsOpen = true },
                    Modifier.align(Alignment.TopEnd).padding(end = metrics.s, top = height * fraction * 0.6f),
                ) { parent -> openAgent(parent, parent = true, atHidden = false) }
            }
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
            onAddSide = { addingSide = true }.takeIf { canAddSide && expanded }) { threadMenu = true }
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
        val threadCommands = ActionItem.list(shell["touchCommands"]).filter { action ->
            action.id != "next-unseen" && action.id != "new-in-project"
                && (chatVisible || action.id !in listOf("expand-all", "collapse-all"))
        }
        val related = ActionItem("nav.agents", agents["title"].text ?: "Related agents", true, null, false, null, emptyList(), false)
            .takeIf { agents["visible"].flag() && agentEntries.isEmpty() }
        val addSide = ActionItem("nav.addSide", "Files, Terminal or Browser", true, null, false, null, emptyList(), false)
            .takeIf { canAddSide && !expanded }
        val actions = ActionItem.list(selected?.get("actions")) + threadCommands + listOfNotNull(addSide, related)
        ActionSheet(shell["title"].str, actions, { threadMenu = false }) { a ->
            when {
                a.id == "nav.addSide" -> addingSide = true
                a.id == "nav.agents" -> { agentsAtHidden = false; agentsOpen = true }
                a.id == "copyId" -> clipboard.setText(AnnotatedString(selected?.get("copyId").text ?: shell["threadId"].str))
                a in threadCommands -> send("shell.touchCommand", mapOf("id" to a.id, "threadId" to shell["threadId"].text))
                else -> send("sidebar.action", mapOf("action" to a.id, "ids" to listOf(shell["threadId"].str)))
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
private fun Header(shell: JsonElement?, onBack: (() -> Unit)?, onNeeds: () -> Unit, send: (String, Any?) -> Unit, onTitle: () -> Unit, onAddSide: (() -> Unit)? = null, onMenu: () -> Unit) {
    val c = LocalYaac.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val leadingSpace = if (onBack == null) metrics.m else metrics.touch
    Row(Modifier.fillMaxWidth().padding(horizontal = metrics.xs), verticalAlignment = Alignment.Top) {
        if (onBack != null) IconButton(YIcon.Back, "Back to the list", size = metrics.actionIcon, onClick = onBack)
        else Spacer(Modifier.width(leadingSpace))
        Column(Modifier.weight(1f).heightIn(min = metrics.touch)
            .clip(RoundedCornerShape(metrics.controlRadius)).clickable(onClickLabel = "Thread details", onClick = onTitle)
            .padding(vertical = metrics.xs), verticalArrangement = androidx.compose.foundation.layout.Arrangement.Center) {
            T(shell["title"].str, type.title, maxLines = 2)
            val mark = shell["mark"].text
            val tag = shell["tag"].text
            val location = shell["location"].text
            val readOnly = shell["hasThread"].flag() && shell["readOnly"].flag()
            if (tag != null || mark != null || readOnly) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (mark != null) {
                        StateMark(mark, size = metrics.icon, fast = shell["fast"].flag(), ultrafast = shell["ultrafast"].flag())
                        Spacer(Modifier.width(metrics.xs))
                    } else if (readOnly) {
                        Icon(YIcon.Lock, c.muted, size = metrics.icon, strokeWidth = 1.8f)
                        Spacer(Modifier.width(metrics.xs))
                    }
                    tag?.let { T(it, type.ui, toneColor(shell["tagTone"].text, c), modifier = Modifier.weight(1f)) }
                }
            }
            if (location != null || onBack != null && dev.yaac.android.core.YaacRuntime.running.size > 1) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (onBack != null && dev.yaac.android.core.YaacRuntime.running.size > 1) {
                        HubBadge(subtle = true)
                        if (location != null) Spacer(Modifier.width(metrics.xs))
                    }
                    location?.let { T(it, type.small, c.muted, maxLines = 2) }
                }
            }
        }
        NeedsButton(shell["needs"].int ?: 0, onNeeds)
        if (onAddSide != null) IconButton(YIcon.CirclePlus, "Open beside the chat", size = metrics.actionIcon, strokeWidth = 1.7f, onClick = onAddSide)
        IconButton(YIcon.More, "Thread menu", size = metrics.actionIcon, strokeWidth = 3f, onClick = onMenu)
    }
    dev.yaac.android.ui.transcript.HeaderBudget(shell, send, Modifier.padding(start = leadingSpace + metrics.xs, end = metrics.s))
    shell["links"].objects.takeIf { it.isNotEmpty() }?.let { links ->
        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(start = leadingSpace + metrics.xs, bottom = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
            for (l in links) {
                val id = l["id"].text
                val label = l["label"].str
                if (id == null) T(label, type.small, c.muted, modifier = Modifier.padding(end = metrics.xs))
                else TextAction(label, modifier = Modifier.widthIn(min = metrics.touch), style = type.small) {
                    send("sidebar.open", mapOf("id" to id))
                }
            }
        }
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
