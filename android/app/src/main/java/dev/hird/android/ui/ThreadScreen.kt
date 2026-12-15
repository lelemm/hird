package dev.hird.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.verticalScroll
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
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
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
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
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
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import dev.hird.android.core.StartupFrame
import dev.hird.android.core.double
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.list
import dev.hird.android.core.int
import dev.hird.android.core.obj
import dev.hird.android.core.objects
import dev.hird.android.core.scalar
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.coroutines.launch
import dev.hird.android.ui.agents.pillEntries
import dev.hird.android.ui.agents.PillEntry
import dev.hird.android.ui.transcript.timelineGestures
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/** Keep the original row keys and actions. Only an open summary collects its turn's diffs. */
internal fun groupTurnDiffs(rows: List<JsonObject>): List<JsonObject> {
    val open = rows.filter { it["kind"].text == "changes" && it["groupOpen"].flag() }
        .mapNotNullTo(mutableSetOf()) { it["turnId"].text }
    if (open.isEmpty()) return rows
    val (files, others) = rows.partition {
        it["turnId"].text in open && it["activityToggle"]["id"].str.startsWith("toggleFile:")
    }
    // A moved diff belongs to its turn's changes, no longer to the turn's work or a fold run,
    // so a sticky Worked header ends before the turn's changes (sticky-group-headers).
    val byTurn = files.map { JsonObject(it - "workedGroup") }.groupBy { it["turnId"].text }
    return buildList(rows.size) {
        for (row in others) {
            add(row)
            if (row["kind"].text == "changes") addAll(byTurn[row["turnId"].text].orEmpty())
        }
    }
}

private data class PendingChanges(val summary: JsonObject, val turnSize: Int)

/** The thread (A05, A07, A12): header, transcript, request cards, composer, control row, pill. */
@Composable
fun ThreadScreen(
    shell: JsonElement?, transcript: JsonElement?, composer: JsonElement?, agents: JsonElement?, sidebar: JsonElement?, history: JsonElement?,
    states: TranscriptStates, send: (String, Any?) -> Unit, onBack: () -> Unit, onNeeds: () -> Unit, showBack: Boolean = true,
    browser: JsonElement? = null, side: SidePaneState? = null, expanded: Boolean = false, covered: Boolean = false,
    short: Boolean = false,
) {
    // Expanded and short (a phone held sideways, P626) put a side tab beside the chat.
    val split = expanded || short
    // Short with the keyboard open: only the header's own row, the editor's row, and what fits between.
    @OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
    val tight = foldsComposer(short, androidx.compose.foundation.layout.WindowInsets.isImeVisible, dictating(composer))
    var addingSide by remember { mutableStateOf(false) }
    val startup = StartupFrame.from(shell)
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    var agentsOpen by remember(startup) { mutableStateOf(false) }
    var agentsAtHidden by remember(startup) { mutableStateOf(false) }
    var agentsHiddenId by remember(startup) { mutableStateOf<String?>(null) }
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
        val projected = groupTurnDiffs(transcriptRows.objects)
        if (pinnedWakeId == null) projected else projected.filterNot {
            it["kind"].text == "wakeSchedule" && it["id"].text == pinnedWakeId
        }
    }
    val historyStatus = conversationHistory(transcript, rows.isNotEmpty())
    val historyDetail = transcript["history"]["detail"].text
    val retryHistory = { send("transcript.retryHistory", mapOf("threadId" to threadId)) }
    val listState = remember(threadId) { androidx.compose.foundation.lazy.LazyListState(firstVisibleItemIndex = maxOf(0, rows.size - 1)) }
    val rowsById = remember(rows) { rows.associateBy { it["id"].str } }
    val visibleRowsById by androidx.compose.runtime.rememberUpdatedState(rowsById)
    val timeline = transcript["timeline"]
    val prompts = (timeline["entries"] as? kotlinx.serialization.json.JsonArray)?.objects
        ?: transcript["prompts"].objects
    val timelineState = dev.hird.android.ui.transcript.rememberTimelineState(threadId)
    val resetTimelineCursorOnScroll = remember(timelineState) {
        object : NestedScrollConnection {
            override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
                if (source == NestedScrollSource.UserInput) timelineState.accessibilityCursor = null
                return Offset.Zero
            }
        }
    }
    val activePlanTab = browser["tabs"].objects.any {
        it["id"].scalar == browser["active"].scalar && it["kind"].text in setOf("plan", "btw", "markdown")
    }
    val sideVisible = browser != null && side != null && !showsChat(browser, side)
    val castVisible = sideVisible && browser["tabs"].objects.any {
        it["id"].scalar == browser["active"].scalar && it["kind"].text == "targetBrowser"
    }
    val leavePlan = {
        side?.chooseChat(browser)
        send("browser.chat", mapOf("thread" to threadId))
    }
    BackHandler(enabled = activePlanTab && sideVisible && !split && !covered, onBack = leavePlan)
    val sendInChat: (String, Any?) -> Unit = { command, payload ->
        if (command == "planning.open") side?.chatChosen = false
        send(command, payload)
    }
    val fullScreen = sideVisible && browser["fullScreen"].flag()
    val chatVisible = !sideVisible || split && !fullScreen
    // Short: a full-screen side tab takes the system bars too; a swipe from the edge shows them.
    if (short && fullScreen && !covered) ImmersiveSystemBars()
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
        val unread = dev.hird.android.ui.transcript.rememberUnread(transcript, rows, listState, { follow = false }, send)
        unreadClear[0] = unread::clear
        val historyAway = transcript["historyAway"].flag()
        val atEnd by remember(listState) { derivedStateOf { !listState.canScrollForward } }
        // Rows already seen: everything while the end is followed.
        var seenCount by remember(threadId) { mutableStateOf(rows.size) }
        if (follow && seenCount != rows.size) seenCount = rows.size
        // Show all can also expand earlier work. Position the heading after the
        // controller updates the rows and exclude the revealed work from new messages.
        var pendingChanges by remember(threadId) { mutableStateOf<PendingChanges?>(null) }
        LaunchedEffect(pendingChanges, rows) {
            val pending = pendingChanges ?: return@LaunchedEffect
            val tapped = pending.summary
            val index = rows.indexOfFirst { it["id"] == tapped["id"] }
            if (index < 0) pendingChanges = null
            else if (rows[index]["groupOpen"].flag() != tapped["groupOpen"].flag()) {
                listState.scrollToItem(index)
                seenCount += rows.count { it["turnId"] == tapped["turnId"] } - pending.turnSize
                follow = !listState.canScrollForward && !historyAway
                pendingChanges = null
            }
        }
        val page = transcript["page"]
        val showJump = rows.isNotEmpty() && (historyAway || !atEnd && !follow)
        val density = LocalDensity.current
        var jumpHeight by remember(threadId) { mutableStateOf(metrics.touch + metrics.xs) }
        val openGroups = remember(rows) { dev.hird.android.ui.transcript.openTranscriptGroups(rows) }
        // Measured sticky header heights by row id: stable across streaming updates and history
        // prepended above.
        val stickyHeights = remember(threadId) { mutableStateMapOf<String, Int>() }
        var pendingStickyCollapse by remember(threadId) { mutableStateOf<Pair<String, Int>?>(null) }
        LaunchedEffect(pendingStickyCollapse, rows) {
            val (id, offsetPx) = pendingStickyCollapse ?: return@LaunchedEffect
            val index = rows.indexOfFirst { it["id"].str == id }
            if (index < 0) pendingStickyCollapse = null
            else if (!rows[index]["groupOpen"].flag()) {
                // After KeepAnchor (T02) has moved off the folded-away top row in this frame:
                // the closed header goes back where it was pinned.
                androidx.compose.runtime.withFrameNanos { }
                listState.scrollToItem(index, scrollOffset = listState.layoutInfo.beforeContentPadding - offsetPx)
                follow = !listState.canScrollForward && !historyAway
                pendingStickyCollapse = null
            }
        }
        val defaultStickyHeightPx = with(density) { metrics.activityTouch.roundToPx() }
        val stickySlots by remember(listState, openGroups, defaultStickyHeightPx) {
            derivedStateOf {
                val info = listState.layoutInfo
                val spans = info.visibleItemsInfo.map {
                    dev.hird.android.ui.transcript.VisibleItemSpan(it.index, it.offset, it.size)
                }
                dev.hird.android.ui.transcript.stickyOverlaySlots(
                    groups = openGroups,
                    firstVisibleIndex = listState.firstVisibleItemIndex,
                    visibleItems = spans,
                    beforeContentPadding = info.beforeContentPadding,
                    measuredHeightPx = { index -> rows.getOrNull(index)?.get("id").text?.let { stickyHeights[it] } },
                    defaultHeightPx = defaultStickyHeightPx,
                )
            }
        }
        val listEndPad = if (agents["visible"].flag()) agentPillWidth + metrics.m else metrics.gutter
        BoxWithConstraints(Modifier.weight(1f).fillMaxWidth().timelineGestures(timelineState, { prompts }, jumpToPrompt) { strong ->
            haptics.performHapticFeedback(if (strong) androidx.compose.ui.hapticfeedback.HapticFeedbackType.LongPress else androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
        }) {
            val height = maxHeight
            if (rows.isEmpty()) {
                // A new thread: "Create a thread for ‹project› in the worktree ‹worktree›" (P608).
                val draft = composer as? JsonObject
                if (draft?.get("sentence") is JsonObject && draft["showEditor"].flag(true) && draft["schedule"] is JsonObject) {
                    // A schedule draft (P627): the *when* in front of the sentence, its details under it.
                    Column(Modifier.align(Alignment.Center).fillMaxWidth().verticalScroll(rememberScrollState()),
                        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(metrics.m)) {
                        ScheduleWhen(draft, sendInChat)
                        DraftSentence(draft, sendInChat)
                        ScheduleDetails(draft, sendInChat)
                    }
                } else if (draft?.get("sentence") is JsonObject && draft["showEditor"].flag(true)) {
                    DraftSentence(draft, sendInChat, Modifier.align(Alignment.Center))
                } else {
                    ConversationStatus(historyStatus, historyDetail, transcript["emptyText"].str, retryHistory,
                        Modifier.align(Alignment.Center), threadId)
                }
            }
            // One selection over the whole transcript, so it runs across rows (T05).
            if (rows.isNotEmpty()) androidx.compose.foundation.text.selection.SelectionContainer { LazyColumn(Modifier.fillMaxSize().nestedScroll(resetTimelineCursorOnScroll), state = listState, contentPadding = PaddingValues(
                start = metrics.gutter,
                end = listEndPad,
                top = metrics.xs, bottom = if (showJump) jumpHeight + metrics.xs else metrics.m,
            )) {
                itemsIndexed(rows, key = { index, row -> row["id"].text ?: "~row:$index" }, contentType = { _, row -> row["kind"].str }) { _, row ->
                    // "Unread from here": drawn inside the row's item, so row indices stay the list's.
                    Column {
                        if (unread.dividerBefore == row["id"].str) dev.hird.android.ui.transcript.UnreadDivider(unread.count)
                        ThreadTranscriptRow(row, threadId, states, send) {
                            follow = false
                            pendingChanges = PendingChanges(row, rows.count { it["turnId"] == row["turnId"] })
                        }
                    }
                }
            } }
            // Sticky headers for open message groupers (Worked turns, activity runs, script groups):
            // inner (depth 1) first clipped below outer (depth 0), then outer on top.
            for (slot in stickySlots.asReversed()) {
                val source = rows.getOrNull(slot.header) ?: continue
                // Only the header line is pinned: a failed turn's error scrolls with the content.
                val row = dev.hird.android.ui.transcript.stickyHeaderRow(source)
                val rowId = source["id"].str
                Box(Modifier.align(Alignment.TopStart).fillMaxWidth()
                    .padding(top = with(density) { slot.clipTopPx.toDp() }).clipToBounds()) {
                    Column(Modifier.fillMaxWidth()
                        .offset { IntOffset(0, slot.topPx - slot.clipTopPx) }
                        .background(c.canvas)
                        .onSizeChanged { stickyHeights[rowId] = it.height }) {
                        Box(Modifier.fillMaxWidth().padding(start = metrics.gutter, end = listEndPad)) {
                            ThreadTranscriptRow(row, threadId, states, { cmd, payload ->
                                // Closing the group from its pinned header keeps the closed row there.
                                if (cmd == "transcript.action" && (payload as? Map<*, *>)?.get("action") == row["groupToggle"]["id"].text) {
                                    follow = false
                                    pendingStickyCollapse = rowId to maxOf(0, slot.topPx)
                                }
                                send(cmd, payload)
                            }) {
                                follow = false
                                pendingChanges = PendingChanges(row, rows.count { it["turnId"] == row["turnId"] })
                            }
                        }
                        Box(Modifier.fillMaxWidth().padding(start = metrics.gutter, end = listEndPad)
                            .height(metrics.hairline).background(c.rule))
                    }
                }
            }
            if (showJump) {
                val jumpEnabled = !historyAway || !page["loading"].flag()
                val jumpShape = RoundedCornerShape(metrics.touch / 2)
                Row(Modifier.align(Alignment.BottomCenter)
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
            dev.hird.android.ui.transcript.TimelineOverlay(timelineState, prompts, timeline, listState,
                hasOlderPage = transcript["page"]["older"].text != null, historyAway = transcript["historyAway"].flag(),
                onPick = jumpToPrompt)
            // Follow the end while it is in view; page older and newer history at the edges.
            // Only the user's own scrolling changes whether the end is followed; new rows do not.
            val currentRows by androidx.compose.runtime.rememberUpdatedState(rows)
            var dragged by remember(listState) { mutableStateOf(false) }
            LaunchedEffect(listState) {
                listState.interactionSource.interactions.collect {
                    if (it is androidx.compose.foundation.interaction.DragInteraction.Start) {
                        pendingChanges = null
                        dragged = true
                        follow = false
                    }
                }
            }
            LaunchedEffect(listState) {
                snapshotFlow { listState.isScrollInProgress }.collect { scrolling ->
                    if (scrolling || !dragged) return@collect
                    dragged = false
                    // Initial layout and programmatic scrolling do not change the user's intent.
                    // In particular the last message may be taller than the viewport on open.
                    follow = !listState.canScrollForward
                    val before = unread.dividerBefore
                    if (follow && before != null && currentRows.indexOfFirst { it["id"].str == before } < listState.firstVisibleItemIndex) unread.clear()
                }
            }
            dev.hird.android.ui.transcript.KeepAnchor(transcript, rows, listState, follow, { follow = false }, send, hold = unread.busy, discard = unread.tookPlace) // T02
            val lastKey = rows.lastOrNull()?.hashCode()
            LaunchedEffect(threadId, rows.size, lastKey, unread.busy, historyAway, follow) {
                if (!follow || historyAway || unread.busy || rows.isEmpty()) return@LaunchedEffect
                // Follow layout changes too. The same last row can grow when its content
                // finishes rendering, or when the composer changes the available height.
                snapshotFlow {
                    follow && !dragged && !listState.isScrollInProgress &&
                        listState.layoutInfo.totalItemsCount == rows.size && listState.canScrollForward
                }.collect { shouldScroll ->
                    if (shouldScroll) listState.scrollToItem(rows.lastIndex, Int.MAX_VALUE / 2)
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
            // The request cards on screen, so the hub does not notify them.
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
                val i = rows.indexOfFirst { it["id"].str == id || (it["kind"].text != "changes" && it["actionId"].str == id) }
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
            val plan = composer["planning"]
            if (agents["visible"].flag() || plan["latest"].int != null) {
                val fraction = (agents["pillPosition"].double ?: 0.5).toFloat().coerceIn(0.05f, 0.95f)
                val availableCap = 3 + ((height.value - metrics.shortRailHeight.value) / metrics.touch.value).toInt().coerceAtLeast(0)
                val variant = agents["activityPills"].objects.lastOrNull { (it["cap"].int ?: 0) <= availableCap }
                val adaptiveEntries = if (variant != null) pillEntries(agents, variant) else agentEntries
                val extraWorkers = (adaptiveEntries.filterIsInstance<PillEntry.Agent>().size - 3).coerceAtLeast(0)
                val railHeight = 350.dp + metrics.touch * extraWorkers.toFloat()
                val short = height < metrics.shortRailHeight
                val railTop = if (short) metrics.xs else minOf(height * fraction * 0.6f, maxOf(metrics.xs, height - railHeight))
                val entries = if (!short) adaptiveEntries else {
                    val visible = adaptiveEntries.filterIsInstance<PillEntry.Agent>()
                    val more = adaptiveEntries.filterIsInstance<PillEntry.More>().firstOrNull()
                    val hidden = visible.size + (more?.hidden ?: 0)
                    if (hidden == 0) emptyList() else listOf(PillEntry.More(agents["railTotal"].int ?: hidden, agents["aliveTotal"].int ?: 0,
                        visible.any { it.marks.needsYou } || more?.needsYou == true,
                        visible.firstOrNull()?.id ?: more?.firstHiddenId,
                        visible.any { it.marks.unseen } || more?.unseen == true,
                        (agents["runningTotal"].int ?: 0) > 0, agents["condensedSummary"].text))
                }
                AgentsPill(agents, entries, agentPillWidth,
                    { hidden -> agentsAtHidden = hidden; agentsHiddenId = entries.filterIsInstance<PillEntry.More>().firstOrNull()?.firstHiddenId.takeIf { hidden }; agentsOpen = true },
                    Modifier.align(Alignment.TopEnd).padding(end = metrics.s, top = railTop),
                    plan = plan, onPlan = { sendInChat("planning.open", null) },
                    condensed = short, compactMetrics = short,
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
        val resumable = composer["call"]["resumable"].flag()
        if (resumable) {
            T(composer["call"]["status"].text ?: "Call again to resume", LocalType.current.ui, c.muted,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
        }
        Box(Modifier.navigationBarsPadding()) {
            // The thread's harness logo for the model control (a started thread never changes provider).
            val logo = remember(sidebar, threadId) { threadLogo(sidebar, threadId) }
            androidx.compose.runtime.CompositionLocalProvider(LocalThreadTitle provides shell["title"].str) {
                // Sending a message ends the visit's "Unread from here" divider.
                Composer(composer, { cmd, payload -> if (cmd == "composer.send" || cmd == "composer.sendNow") unreadClear[0](); sendInChat(cmd, payload) }, history, logo, short = short)
            }
        }
    }

    Column(Modifier.fillMaxSize().background(c.canvas).statusBarsPadding().then(if (castVisible) Modifier else Modifier.imePadding())) {
        // Short: the thread header and the tab strip share one row (P626).
        val tabsInHeader = short && browser != null && browser["tabs"].objects.isNotEmpty()
        Header(shell, (if (activePlanTab && sideVisible && !split) leavePlan else if (backToAgents != null && !short) returnToAgents else onBack).takeIf { showBack }, onNeeds, send, { headerSheet = true },
            onAddSide = { addingSide = true }.takeIf { canAddSide && split },
            listDrawer = short, extras = !tight,
            tabs = if (tabsInHeader) { m -> SideTabs(browser, shell["threadId"].str, send, addingSide, side, m) { addingSide = it } } else null,
        ) { threadMenu = true }
        if (rows.isNotEmpty() && chatVisible && !tight) when (historyStatus) {
            ConversationHistory.Syncing, ConversationHistory.Opening ->
                T("Syncing…", type.small, c.muted, modifier = Modifier.padding(horizontal = metrics.gutter))
            ConversationHistory.Offline, ConversationHistory.Failed -> Row(
                Modifier.fillMaxWidth().padding(horizontal = metrics.gutter), verticalAlignment = Alignment.CenterVertically
            ) {
                T(listOfNotNull("Showing saved messages.", historyDetail).joinToString(" "), type.small, c.muted,
                    modifier = Modifier.weight(1f), maxLines = 3)
                TextAction("Try again", onClick = retryHistory)
            }
            ConversationHistory.Ready -> Unit
        }
        // The side pane's tabs (Files, Terminal, Browser) beside the chat, at compact width.
        if (browser != null && !tabsInHeader) SideTabs(browser, shell["threadId"].str, send, addingSide, side) { addingSide = it }
        Spacer(Modifier.height(4.dp))
        when {
            sideVisible && split && !fullScreen ->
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
    if (agentsOpen) AgentsSheet(agents, sendInChat, { agentsOpen = false }, atHidden = agentsAtHidden, hiddenIdOverride = agentsHiddenId) { id, parent ->
        openAgent(id, parent, agentsAtHidden)
    }
    if (threadMenu) {
        val selected = sidebar["sections"].objects.flatMap { it["rows"].objects }.firstOrNull { it["id"].str == shell["threadId"].str }
        val threadCommands = ActionItem.list(shell["touchCommands"]).filter { action ->
            action.id != "next-unseen" && action.id != "new-in-project"
                && (chatVisible || action.id !in listOf("expand-all", "collapse-all"))
        }
        val related = ActionItem("nav.agents", agents["title"].text ?: "Related agents", true, null, false, null, emptyList(), false)
            .takeIf { agents["visible"].flag() && (!chatVisible || agentEntries.isEmpty()) }
        val addSide = ActionItem("nav.addSide", "Files, Terminal or Browser", true, null, false, null, emptyList(), false)
            .takeIf { canAddSide && !split }
        val actions = ActionItem.list(selected?.get("actions")) + threadCommands + listOfNotNull(addSide, related)
        ActionSheet(shell["title"].str, actions, { threadMenu = false }) { a ->
            when {
                a.id == "nav.addSide" -> addingSide = true
                a.id == "nav.agents" -> { agentsAtHidden = false; agentsHiddenId = null; agentsOpen = true }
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
    onToggleChanges: () -> Unit,
) {
    val kind = row["kind"].str
    val action: (Map<String, Any?>) -> Unit = {
        if (it["action"] == "toggleTurnChanges") onToggleChanges()
        send("transcript.action", it)
    }
    when (kind) {
        "wakeDelivery", "wakeOutcome" -> WakeHistoryRow(row, kind == "wakeDelivery", threadId, action)
        else -> TranscriptRow(row, threadId, states.of(threadId, row["id"].str), action)
    }
}

@Composable
private fun Header(
    shell: JsonElement?, onBack: (() -> Unit)?, onNeeds: () -> Unit, send: (String, Any?) -> Unit, onTitle: () -> Unit, onAddSide: (() -> Unit)? = null,
    listDrawer: Boolean = false, tabs: (@Composable (Modifier) -> Unit)? = null, extras: Boolean = true, onMenu: () -> Unit,
) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val leadingSpace = if (onBack == null) metrics.m else metrics.touch
    // With the tab strip on the same row the title keeps to one line and gives the tabs the rest.
    val oneRow = tabs != null
    Row(Modifier.fillMaxWidth().padding(horizontal = metrics.xs), verticalAlignment = if (oneRow) Alignment.CenterVertically else Alignment.Top) {
        if (onBack != null) {
            if (listDrawer) IconButton(YIcon.Menu, "Threads", size = metrics.actionIcon, onClick = onBack)
            else IconButton(YIcon.Back, "Back to the list", size = metrics.actionIcon, onClick = onBack)
        } else Spacer(Modifier.width(leadingSpace))
        Column(Modifier.weight(if (oneRow) 0.4f else 1f).heightIn(min = metrics.touch)
            .clip(RoundedCornerShape(metrics.controlRadius)).clickable(onClickLabel = "Thread details", onClick = onTitle)
            .padding(vertical = metrics.xs), verticalArrangement = androidx.compose.foundation.layout.Arrangement.Center) {
            T(shell["title"].str, type.title, maxLines = if (oneRow) 1 else 2)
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
                    tag?.let { T(it, type.ui, toneColor(shell["tagTone"].text, c), modifier = Modifier.weight(1f), maxLines = if (oneRow) 1 else Int.MAX_VALUE) }
                }
            }
            if (!oneRow && (location != null || onBack != null && dev.hird.android.core.HirdRuntime.running.size > 1)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (onBack != null && dev.hird.android.core.HirdRuntime.running.size > 1) {
                        HubBadge(subtle = true)
                        if (location != null) Spacer(Modifier.width(metrics.xs))
                    }
                    val parts = shell["locationParts"].list.mapNotNull { it.text }
                    if (shell["projectIcon"]["name"].text != null && parts.size >= 2) {
                        T(parts.first() + " · ", type.small, c.muted, maxLines = 1, modifier = Modifier.widthIn(max = 112.dp))
                        ProjectIcon(shell["projectIcon"], 12.dp, send)
                        Spacer(Modifier.width(4.dp))
                        T(parts.drop(1).joinToString(" · "), type.small, c.muted, maxLines = 2)
                    } else {
                        location?.let { T(it, type.small, c.muted, maxLines = 2) }
                    }
                }
            }
        }
        tabs?.invoke(Modifier.weight(0.6f))
        NeedsButton(shell["needs"].int ?: 0, onNeeds)
        if (onAddSide != null) IconButton(YIcon.CirclePlus, "Open beside the chat", size = metrics.actionIcon, strokeWidth = 1.7f, onClick = onAddSide)
        IconButton(YIcon.More, "Thread menu", size = metrics.actionIcon, strokeWidth = 3f, onClick = onMenu)
    }
    // `extras`: the budget and the link rows, which give way to the keyboard in the short layout.
    if (extras) dev.hird.android.ui.transcript.HeaderBudget(shell, send, Modifier.padding(start = leadingSpace + metrics.xs, end = metrics.s))
    if (extras) for (links in listOf(shell["links"].objects, shell["related"].objects)) if (links.isNotEmpty()) {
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

private fun toneColor(tone: String?, c: HirdColors) = when (tone) {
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

/**
 * Hides the status and navigation bars while it is in the composition, and shows them again when
 * it leaves; a swipe from the edge shows them for a moment (P626, a full-screen side tab).
 */
@Composable
internal fun ImmersiveSystemBars() {
    val view = androidx.compose.ui.platform.LocalView.current
    androidx.compose.runtime.DisposableEffect(view) {
        val window = (view.context as? android.app.Activity)?.window
        val controller = window?.let { androidx.core.view.WindowCompat.getInsetsController(it, view) }
        controller?.systemBarsBehavior = androidx.core.view.WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        controller?.hide(androidx.core.view.WindowInsetsCompat.Type.systemBars())
        onDispose { controller?.show(androidx.core.view.WindowInsetsCompat.Type.systemBars()) }
    }
}
