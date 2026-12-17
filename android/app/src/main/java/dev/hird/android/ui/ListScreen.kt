package dev.hird.android.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.hoverable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsHoveredAsState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import dev.hird.android.core.StartupFrame
import dev.hird.android.core.double
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.int
import dev.hird.android.core.list
import dev.hird.android.core.objects
import dev.hird.android.core.scalar
import dev.hird.android.core.str
import dev.hird.android.core.text
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** A01: the list (the desktop sidebar), the home screen at compact width. */
@OptIn(ExperimentalFoundationApi::class, ExperimentalLayoutApi::class, FlowPreview::class)
@Composable
fun ListScreen(sidebar: JsonElement?, shell: JsonElement?, send: (String, Any?) -> Unit, openThread: (String) -> Unit, onNeeds: () -> Unit, onClose: (() -> Unit)? = null) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val startup = StartupFrame.from(shell)
    var sortSheet by remember(startup) { mutableStateOf(false) }
    var newSheet by remember(startup) { mutableStateOf(false) }
    var rowMenu by remember(startup) { mutableStateOf<JsonObject?>(null) }
    // The section of the row held for `rowMenu`, kept apart: a sidebar update while the sheet is
    // open makes new row objects, and grouped by tag a thread is listed in several sections.
    var rowMenuSection by remember(startup) { mutableStateOf<String?>(null) }
    var headerMenu by remember(startup) { mutableStateOf<JsonObject?>(null) }
    var prOthers by remember(startup) { mutableStateOf<JsonObject?>(null) }
    var prMenu by remember(startup) { mutableStateOf<JsonObject?>(null) }
    val clipboard = LocalClipboardManager.current
    val listState = rememberLazyListState()
    val sections = sidebar["sections"].objects
    val desktops = sidebar["desktops"]
    val schedulesTab = sidebar["schedulesTab"].flag()

    // Selection (A03): touch and hold a row, then choose Select thread; once there is
    // a selection, a tap anywhere on a row does. The controller learns it through sidebar.selection.
    var selection by remember { mutableStateOf(listOf<String>()) }
    var rangeMode by remember { mutableStateOf(false) }
    var moveSheet by remember(startup) { mutableStateOf(false) }
    var selectionMenu by remember(startup) { mutableStateOf(false) }
    val visibleIds = sections.flatMap { it["rows"].objects }.map { it["id"].str }.distinct()
    fun sectionAction(sectionId: String, action: ActionItem) {
        if (startup.readOnly || !action.enabled) return
        send("sidebar.action", mapOf("action" to action.id, "ids" to emptyList<String>(), "sectionId" to sectionId))
        when {
            action.id == "section.newThread" -> openThread("")
            action.id.startsWith("section.olderOpen:") -> openThread(action.id.substringAfter(':'))
        }
    }
    fun select(next: List<String>) {
        val clean = next.distinct().filter { it in visibleIds }
        if (clean != selection) { selection = clean; send("sidebar.selection", mapOf("ids" to clean)) }
    }
    val reset = sidebar["selectionReset"].text
    LaunchedEffect(reset) { if (selection.isNotEmpty()) { selection = emptyList(); rangeMode = false } }
    LaunchedEffect(visibleIds) { if (selection.any { it !in visibleIds }) select(selection) }
    androidx.activity.compose.BackHandler(enabled = selection.isNotEmpty()) { rangeMode = false; select(emptyList()) }
    var dragAt by remember { mutableStateOf<androidx.compose.ui.geometry.Offset?>(null) }
    var listOrigin by remember { mutableStateOf(androidx.compose.ui.geometry.Offset.Zero) }
    val sectionOfKey = remember(sections) {
        HashMap<String, String>().apply {
            for (sec in sections) {
                val sid = sec["id"].str
                put("section:$sid", sid)
                for (r in sec["rows"].objects) put(rowKey(sid, r["id"].str), sid)
            }
        }
    }
    // The group under the finger, from the list's laid-out items.
    val hoverSection = dragAt?.let { at ->
        val y = at.y - listOrigin.y
        listState.layoutInfo.visibleItemsInfo.firstOrNull { y >= it.offset && y < it.offset + it.size }?.let { sectionOfKey[it.key as? String] }
    }
    val hoverDrop = sections.firstOrNull { it["id"].str == hoverSection }?.get("drop").obj()
    val dragHandler = DragHandler(
        move = { dragAt = it },
        drop = {
            val action = ActionItem.of(hoverDrop?.get("action"))
            if (hoverSection != null && action?.enabled == true)
                send("sidebar.action", mapOf("action" to action.id, "ids" to selection, "sectionId" to hoverSection))
            dragAt = null
        },
        cancel = { dragAt = null },
    )
    // Grouped by tag a thread is listed under each of its tags: a range runs over the rows as
    // shown, from the very row last tapped (section and thread), not from a thread's first copy.
    val visibleRows = sections.flatMap { sec -> sec["rows"].objects.map { rowKey(sec["id"].str, it["id"].str) } }
    var anchorRow by remember { mutableStateOf<String?>(null) }
    val toggle: (String, String) -> Unit = { sid, id ->
        val here = rowKey(sid, id)
        if (rangeMode && selection.isNotEmpty()) {
            val a = anchorRow?.let { visibleRows.indexOf(it) }?.takeIf { it >= 0 }
                ?: visibleRows.indexOfFirst { rowKeyId(it) == selection.last() }
            val b = visibleRows.indexOf(here)
            if (a >= 0 && b >= 0) select(selection + visibleRows.subList(minOf(a, b), maxOf(a, b) + 1).map(::rowKeyId))
            rangeMode = false
        } else select(if (id in selection) selection - id else selection + id)
        anchorRow = here
    }

    // The controller refreshes pull requests for the rows on screen (`shell.prVisible`).
    val currentSend by rememberUpdatedState(send)
    LaunchedEffect(listState, startup) {
        if (startup.readOnly) return@LaunchedEffect
        snapshotFlow { listState.layoutInfo.visibleItemsInfo.mapNotNull { (it.key as? String)?.takeIf { k -> k.startsWith("row:") }?.let(::rowKeyId) }.distinct() }
            .distinctUntilChanged().debounce(250).collect { ids -> currentSend("shell.prVisible", mapOf("ids" to ids, "agentsVisible" to false)) }
    }

    Column(Modifier.fillMaxSize().background(c.panel).statusBarsPadding()) {
        if (!startup.readOnly && selection.isNotEmpty()) SelectionBar(selection.size, rangeMode, ActionItem.list(sidebar["bulkActions"]),
            onClear = { rangeMode = false; select(emptyList()) },
            onBulk = { a -> send("sidebar.action", mapOf("action" to a.id, "ids" to selection)) },
            onMove = { moveSheet = true }, onMore = { selectionMenu = true })
        // Top bar: hub badge · mark · Needs you · search · grouping and order · New.
        else Row(Modifier.fillMaxWidth().heightIn(min = metrics.twoLine.coerceAtLeast(metrics.touch)).padding(start = metrics.m, end = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
            if (onClose != null) IconButton(YIcon.Back, "Close thread list", size = metrics.actionIcon, onClick = onClose)
            // In the demo, touch and hold the mark for the scenes.
            var scenes by remember { mutableStateOf(false) }
            val sceneList = shell["scenes"].objects
            // The selected hub's mark, attached to the HIRD mark, when there are several (P404).
            if (dev.hird.android.core.HirdRuntime.running.size > 1) { HubBadge(); Spacer(Modifier.width(metrics.xs)) }
            T("HIRD", type.title,
                modifier = if (sceneList.isEmpty()) Modifier else Modifier.tapAndHold({}, { scenes = true }))
            if (scenes) ActionSheet("Demo scenes", sceneList.map { ActionItem("scene:" + it["id"].int, it["label"].str, true, null, false, null, emptyList(), false) }, { scenes = false }) { a ->
                send("shell.scene", mapOf("id" to a.id.removePrefix("scene:").toInt()))
            }
            Spacer(Modifier.width(metrics.xs))
            NeedsButton(shell["needs"].int ?: 0, onNeeds)
            Spacer(Modifier.width(metrics.xs))
            SearchField(sidebar, send, Modifier.weight(1f), shell["focusSearch"].flag() && !startup.readOnly, startup.readOnly)
            if (desktops == null) IconButton(YIcon.Sort, "Grouping and order", enabled = !startup.readOnly) { sortSheet = true }
            val markAllRead = ActionItem.of(sidebar["markAllRead"])
            if (desktops == null && !startup.readOnly && markAllRead?.enabled == true) {
                IconButton(YIcon.MailRead, markAllRead.label, enabled = true) {
                    send("sidebar.action", mapOf("action" to markAllRead.id, "ids" to emptyList<String>()))
                }
            }
            val newThread = ActionItem.of(sidebar["newThread"])
            // New opens Thread and Project ▸ <target> (P607).
            if (desktops != null) IconButton(YIcon.Plus, "New desktop", enabled = !startup.readOnly) {
                send("desktop.new", null)
            } else IconButton(YIcon.Plus, newThread?.label ?: "New", enabled = !startup.readOnly && newThread?.enabled == true) {
                // In the Schedules tab New starts a schedule (P627).
                if (schedulesTab || ActionItem.list(sidebar["newMenu"]).isEmpty()) { send("sidebar.new", null); openThread("") } else newSheet = true
            }
        }
        // Threads | Schedules (P627).
        // Updates (updates-gist) sits at the end of the Threads | Schedules row.
        if (selection.isEmpty()) ScheduleTabs(sidebar, !startup.readOnly, send, trailing = if (desktops == null) ({ UpdatesButton(!startup.readOnly) }) else null)
        Box(Modifier.fillMaxWidth().height(1.dp).background(c.rule))
        if (desktops != null) {
            DesktopList(desktops, !startup.readOnly, send, Modifier.weight(1f))
            Footer(sidebar["footer"], send, !startup.readOnly)
            return@Column
        }
        if (schedulesTab) {
            ScheduleList(sidebar, !startup.readOnly, send, openThread, Modifier.weight(1f))
            Footer(sidebar["footer"], send, !startup.readOnly)
            return@Column
        }

        val searching = sidebar["searchResults"].flag()
        // Pinned always visible (P610): the Pinned section is a band above the list, which
        // scrolls beneath it; at most 40% of the room, its rows scrolling inside past that.
        val pinnedBand = if (!searching && sidebar["pinnedSticky"].flag()) sections.firstOrNull()?.takeIf { it["id"].str == "pinned" } else null
        val listSections = if (pinnedBand != null) sections.drop(1) else sections
        var boxOrigin by remember { mutableStateOf(androidx.compose.ui.geometry.Offset.Zero) }
        androidx.compose.foundation.layout.BoxWithConstraints(Modifier.weight(1f).fillMaxWidth().onGloballyPositioned { boxOrigin = it.positionInRoot() }) {
        val room = maxHeight
        Column(Modifier.fillMaxSize()) {
        if (pinnedBand != null) {
            val sid = pinnedBand["id"].str
            pinnedBand["header"].obj()?.let { header ->
                androidx.compose.runtime.key(startup) {
                    SectionHeader(header, pinnedBand["collapsed"].flag(), outlined = false,
                        enabled = !startup.readOnly, send = send,
                        onToggle = { ActionItem.of(header["toggle"])?.let { sectionAction(sid, it) } },
                        onPrimary = { sectionAction(sid, it) },
                        onHold = { if (!startup.readOnly) headerMenu = JsonObject(mapOf("sectionId" to JsonPrimitive(sid), "header" to header)) },
                    )
                }
            }
            Column(Modifier.fillMaxWidth().heightIn(max = room * 0.4f).verticalScroll(rememberScrollState())) {
                for (row in pinnedBand["rows"].objects) {
                    val rid = row["id"].str
                    androidx.compose.runtime.key(startup, rid) {
                        ThreadRow(row,
                            selected = rid in selection,
                            drag = dragHandler.takeUnless { startup.readOnly },
                            onOpen = { if (!startup.readOnly && selection.isNotEmpty()) toggle(sid, rid) else { send("sidebar.open", mapOf("id" to rid)); openThread(rid) } },
                            onHold = if (startup.readOnly) null else { { rowMenu = row; rowMenuSection = sid } },
                            prAction = { action, number -> send("pr.action", mapOf("id" to rid, "action" to action, "number" to number)) },
                            prOthers = { if (!startup.readOnly) prOthers = row }, prMenu = { if (!startup.readOnly) prMenu = row },
                            settleAction = if (startup.readOnly) null else { a -> send("sidebar.action", mapOf("action" to a.id, "ids" to listOf(rid))) })
                    }
                }
            }
            Box(Modifier.fillMaxWidth().height(1.dp).background(c.rule))
        }
        LazyColumn(Modifier.weight(1f).fillMaxWidth().onGloballyPositioned { listOrigin = it.positionInRoot() }, state = listState, contentPadding = androidx.compose.foundation.layout.PaddingValues(bottom = 12.dp)) {
            if (searching) {
                sidebar["searchStatus"].text?.let { s -> item("searchStatus") { T(s, type.small, c.muted, modifier = Modifier.padding(16.dp, 10.dp)) } }
                sidebar["searchError"].text?.let { s -> item("searchError") { T(s, type.small, c.failure, modifier = Modifier.padding(16.dp, 4.dp)) } }
                items(sidebar["searchRows"].objects, key = { "row:" + it["id"].str }) { row ->
                    androidx.compose.runtime.key(startup) {
                        ThreadRow(row, onOpen = { send("sidebar.open", mapOf("id" to row["id"].str)); openThread(row["id"].str) },
                            onHold = if (startup.readOnly) null else { { rowMenu = row; rowMenuSection = null } },
                            prAction = { action, number -> send("pr.action", mapOf("id" to row["id"].str, "action" to action, "number" to number)) },
                            prOthers = { if (!startup.readOnly) prOthers = row }, prMenu = { if (!startup.readOnly) prMenu = row },
                            settleAction = if (startup.readOnly) null else { a -> send("sidebar.action", mapOf("action" to a.id, "ids" to listOf(row["id"].str))) })
                    }
                }
                ActionItem.of(sidebar["searchMore"])?.let { more ->
                    item("searchMore") { TextAction(more.label, more.enabled, modifier = Modifier.padding(horizontal = 6.dp)) { send("sidebar.searchMore", mapOf("query" to sidebar["search"].str)) } }
                }
                val conversations = sidebar["conversations"]
                conversations["heading"].text?.let { heading ->
                    item("conversationHeading") {
                        T(heading, type.small, c.muted, Modifier.padding(metrics.l, metrics.s).semantics { heading() })
                    }
                }
                items(conversations["rows"].objects, key = { "conversation:" + it["id"].str }) { row ->
                    ConversationMatch(row) {
                        val id = row["id"].str
                        send("sidebar.open", mapOf("id" to id))
                        openThread(id)
                    }
                }
                conversations["more"].text?.let { label ->
                    item("conversationMore") {
                        TextAction(label, !startup.readOnly, modifier = Modifier.padding(horizontal = metrics.s)) {
                            send("sidebar.conversationsMore", mapOf("query" to sidebar["search"].str))
                        }
                    }
                }
                items(conversations["notes"].list) { note ->
                    T(note.str, type.small, c.muted, Modifier.padding(metrics.l, metrics.xs))
                }
            } else {
                // Dialogs integrators raised without a thread (P418), above every thread.
                if (shell["inbox"].list.isNotEmpty()) item("inbox") { InboxRows(shell["inbox"], send) }
                if (dev.hird.android.core.HirdRuntime.selected?.hub != null) item("phone-battery") {
                    BatteryGuidance()
                }
                for ((index, section) in listSections.withIndex()) {
                    val sid = section["id"].str
                    if (selection.isEmpty() && section["emptyGroup"].flag()) {
                        if (listSections.getOrNull(index - 1)?.get("emptyGroup").flag()) continue
                        val run = listSections.drop(index).takeWhile { it["emptyGroup"].flag() }
                        item("empty-groups:$sid") {
                            androidx.compose.runtime.key(startup) {
                                FlowRow(Modifier.fillMaxWidth().padding(horizontal = metrics.panelInset),
                                    horizontalArrangement = Arrangement.spacedBy(metrics.s)) {
                                    for (empty in run) {
                                        val heading = empty["header"].obj() ?: continue
                                        val title = groupMenuTitle(heading)
                                        val actions = heading["actions"].objects
                                        val action = if (startup.readOnly || actions.isEmpty()) Modifier else
                                            Modifier.clickable(onClickLabel = "Group actions", role = Role.Button) {
                                                headerMenu = JsonObject(mapOf("sectionId" to JsonPrimitive(empty["id"].str), "header" to heading))
                                            }
                                        Box(Modifier.then(action).widthIn(min = metrics.touch).heightIn(min = metrics.touch)
                                            .padding(horizontal = metrics.xs), contentAlignment = Alignment.CenterStart) {
                                            T(title, type.small, c.muted)
                                        }
                                    }
                                }
                            }
                        }
                        continue
                    }
                    val header = section["header"].obj()
                    if (header != null) stickyHeader(key = "section:$sid") {
                        androidx.compose.runtime.key(startup) {
                            SectionHeader(header, section["collapsed"].flag(), outlined = dragAt != null && hoverSection == sid,
                                enabled = !startup.readOnly, send = send,
                                onToggle = { ActionItem.of(header["toggle"])?.let { sectionAction(sid, it) } },
                                onPrimary = { sectionAction(sid, it) },
                                onHold = { if (!startup.readOnly) headerMenu = JsonObject(mapOf("sectionId" to JsonPrimitive(sid), "header" to header)) },
                            )
                        }
                    }
                    val rows = section["rows"].objects
                    val sessions = section["sessions"]
                    val captionAt = sessions["captionAt"].int
                    val settled = section["settled"].obj()
                    val settledAt = settled?.get("captionAt").int ?: rows.size
                    // A nested, counted disclosure, not another sticky group.
                    if (settled != null && settledAt == 0) item("settled:$sid") {
                        SettledHeader(settled, !startup.readOnly,
                            onToggle = { ActionItem.of(settled["toggle"])?.let { sectionAction(sid, it) } },
                            onHold = { headerMenu = JsonObject(mapOf("sectionId" to JsonPrimitive(sid), "header" to settled)) })
                    }
                    items(rows.size, key = { rowKey(sid, rows[it]["id"].str) }) { index ->
                        if (settled != null && index == settledAt && index > 0) {
                            SettledHeader(settled, !startup.readOnly,
                                onToggle = { ActionItem.of(settled["toggle"])?.let { sectionAction(sid, it) } },
                                onHold = { headerMenu = JsonObject(mapOf("sectionId" to JsonPrimitive(sid), "header" to settled)) })
                        }
                        val row = rows[index]
                        val rid = row["id"].str
                        if (index == captionAt) sessions["caption"].text?.let {
                            T(it, type.small, c.muted, modifier = Modifier.padding(horizontal = metrics.panelInset, vertical = metrics.xs))
                        }
                        androidx.compose.runtime.key(startup) {
                            ThreadRow(row,
                                selected = rid in selection,
                                drag = dragHandler.takeUnless { startup.readOnly },
                                onOpen = { if (!startup.readOnly && selection.isNotEmpty()) toggle(sid, rid) else { send("sidebar.open", mapOf("id" to rid)); openThread(rid) } },
                                onHold = if (startup.readOnly) null else { { rowMenu = row; rowMenuSection = sid } },
                                prAction = { action, number -> send("pr.action", mapOf("id" to rid, "action" to action, "number" to number)) },
                                prOthers = { if (!startup.readOnly) prOthers = row }, prMenu = { if (!startup.readOnly) prMenu = row },
                            settleAction = if (startup.readOnly) null else { a -> send("sidebar.action", mapOf("action" to a.id, "ids" to listOf(row["id"].str))) })
                        }
                    }
                    if (settled != null && settledAt == rows.size && rows.isNotEmpty()) item("settled:$sid") {
                        SettledHeader(settled, !startup.readOnly,
                            onToggle = { ActionItem.of(settled["toggle"])?.let { sectionAction(sid, it) } },
                            onHold = { headerMenu = JsonObject(mapOf("sectionId" to JsonPrimitive(sid), "header" to settled)) })
                    }
                    items(section["older"].objects, key = { "older:$sid:" + it["id"].str }) { older ->
                        androidx.compose.runtime.key(startup) {
                            OlderSessionLine(older) { sectionAction(sid, it) }
                        }
                    }
                }
            }
        }
        }

        // The card that follows the finger: "Move to api", or why the drop is refused.
        dragAt?.let { at ->
            val action = ActionItem.of(hoverDrop?.get("action"))
            val label = sections.firstOrNull { it["id"].str == hoverSection }?.get("header")?.obj()?.get("label").text
            val text = when {
                hoverSection == null -> "Move ${selection.size} to…"
                action?.enabled == true -> "Move to $label"
                else -> hoverDrop?.get("detail").text ?: "Cannot move here"
            }
            val y = with(androidx.compose.ui.platform.LocalDensity.current) { (at.y - boxOrigin.y).toDp() }
            Box(Modifier.padding(start = 56.dp, top = (y - 52.dp).coerceAtLeast(0.dp)).clip(RoundedCornerShape(6.dp)).background(c.raised).padding(horizontal = 12.dp, vertical = 8.dp)) {
                T(text, type.ui, if (action?.enabled == true || hoverSection == null) c.text else c.failure, maxLines = 2)
            }
        }
        }
        androidx.compose.runtime.key(startup) {
            SidebarNotice(sidebar, send)
            Footer(sidebar["footer"], send, enabled = !startup.readOnly)
        }
    }

    if (newSheet) {
        // Project's children are its targets, shown as a group under the Project header.
        ActionSheet(ActionItem.of(sidebar["newThread"])?.label ?: "New", ActionItem.list(sidebar["newMenu"]), { newSheet = false }) { a ->
            if (a.id == "new.thread") { send("sidebar.new", null); openThread("") }
            else send("sidebar.action", mapOf("action" to a.id, "ids" to emptyList<String>()))
        }
    }
    if (sortSheet) {
        val itemSeparator = ActionItem("", "", false, null, false, null, emptyList(), false)
        val nextUnseen = ActionItem.list(shell["touchCommands"]).firstOrNull { it.id == "next-unseen" }
        val items = ActionItem.list(sidebar["grouping"]) + itemSeparator + ActionItem.list(sidebar["ordering"]) +
            if (nextUnseen == null) emptyList() else listOf(itemSeparator, nextUnseen)
        ActionSheet("Grouping and order", items, { sortSheet = false }, keepOpenOnCheck = true) { a ->
            if (a.id == nextUnseen?.id) {
                send("shell.touchCommand", mapOf("id" to a.id, "threadId" to shell["threadId"].text))
                onClose?.invoke()
            } else send("sidebar.action", mapOf("action" to a.id, "ids" to emptyList<String>()))
        }
    }
    if (moveSheet) {
        val targets = sections.mapNotNull { sec ->
            val drop = sec["drop"].obj() ?: return@mapNotNull null
            val a = ActionItem.of(drop["action"]) ?: return@mapNotNull null
            val h = sec["header"].obj()
            ActionItem(sec["id"].str, listOfNotNull(h?.get("label").text, h?.get("machine").text).joinToString(" · "), a.enabled, drop["detail"].text, false, null, emptyList(), false) to a.id
        }
        ActionSheet("Move ${selection.size} to", targets.map { it.first }, { moveSheet = false }) { item ->
            val action = targets.first { it.first.id == item.id }.second
            send("sidebar.action", mapOf("action" to action, "ids" to selection, "sectionId" to item.id))
        }
    }
    if (selectionMenu) {
        val bulk = ActionItem.list(sidebar["bulkActions"]).filter { it.id !in setOf("bulk.archive", "bulk.mute") }
        val local = listOf(
            ActionItem("local.range", "Select range", true, "Selects every row up to the next one you tap", false, null, emptyList(), false),
            ActionItem("local.all", "Select all", true, null, false, null, emptyList(), false),
            ActionItem("local.clear", "Clear selection", true, null, false, null, emptyList(), false),
        )
        ActionSheet("${selection.size} selected", bulk + local, { selectionMenu = false }) { a ->
            when (a.id) {
                "local.range" -> rangeMode = true
                "local.all" -> select(visibleIds)
                "local.clear" -> { rangeMode = false; select(emptyList()) }
                // A new-thread draft with the brief: go to it, as New does.
                "bulk.orchestrate" -> {
                    send("sidebar.action", mapOf("action" to a.id, "ids" to selection))
                    rangeMode = false
                    select(emptyList())
                    openThread("")
                }
                else -> send("sidebar.action", mapOf("action" to a.id, "ids" to selection))
            }
        }
    }
    rowMenu?.let { row ->
        val title = listOfNotNull(row["title"].text, row["detail"].text).joinToString("\n")
        val selectThread = ActionItem("local.selectThread", "Select thread", true, null, false, null, emptyList(), false)
            .takeIf { row["id"].str in visibleIds }
        ActionSheet(title, ActionItem.list(row["actions"]) + listOfNotNull(selectThread), { rowMenu = null }) { a ->
            when (a.id) {
                "local.selectThread" -> {
                    val id = row["id"].str
                    // The section of the row held (kept at the hold), else the thread's first.
                    val sid = rowMenuSection?.takeIf { held -> sections.any { it["id"].str == held } }
                        ?: sections.firstOrNull { sec -> sec["rows"].objects.any { it["id"].str == id } }?.get("id").text.orEmpty()
                    toggle(sid, id)
                }
                "copyId" -> clipboard.setText(AnnotatedString(row["copyId"].text ?: row["id"].str))
                else -> send("sidebar.action", mapOf("action" to a.id, "ids" to listOf(row["id"].str)))
            }
        }
    }
    headerMenu?.let { m ->
        val header = m["header"].obj()
        ActionSheet(groupMenuTitle(header), ActionItem.list(header?.get("actions")), { headerMenu = null }) { a ->
            sectionAction(m["sectionId"].str, a)
        }
    }
    prOthers?.let { row -> ThreadPrSheet(row, showOthers = true, send) { prOthers = null } }
    prMenu?.let { row -> ThreadPrSheet(row, showOthers = false, send) { prMenu = null } }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SettledHeader(header: JsonObject, enabled: Boolean, onToggle: () -> Unit, onHold: () -> Unit) {
    val metrics = LocalMetrics.current
    val type = LocalType.current
    val c = LocalHird.current
    Row(Modifier.fillMaxWidth().heightIn(min = metrics.touch).padding(start = metrics.panelInset),
        verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.weight(1f).heightIn(min = metrics.touch).combinedClickable(enabled = enabled, role = Role.Button,
            onClick = { if (header["toggle"]["enabled"].flag()) onToggle() }, onLongClickLabel = "Settled actions", onLongClick = onHold).semantics { stateDescription = if (header["open"].flag()) "Expanded" else "Collapsed" }, contentAlignment = Alignment.CenterStart) {
            T(header["label"].str, type.small, c.muted)
        }
        Box(Modifier.widthIn(min = metrics.touch).heightIn(min = metrics.touch).clickable(enabled = enabled,
            onClickLabel = "Settled actions", role = Role.Button, onClick = onHold), contentAlignment = Alignment.Center) {
            T("⋯", type.ui, c.muted)
        }
    }
}

private fun groupMenuTitle(header: JsonObject?): String =
    listOfNotNull(header["label"].text, header["machine"].text).distinct().joinToString(" · ")

@Composable
private fun OlderSessionLine(line: JsonObject, onAction: (ActionItem) -> Unit) {
    val metrics = LocalMetrics.current
    val c = LocalHird.current
    val caption = LocalType.current.small
    if (line["id"].str == "status") {
        T(line["title"].str, caption, if (line["tone"].str == "failed") c.failure else c.muted,
            modifier = Modifier.padding(horizontal = metrics.panelInset, vertical = metrics.xs))
        return
    }
    val action = ActionItem.of(line) ?: return
    val secondary = ActionItem.of(line["secondary"])
    Row(Modifier.fillMaxWidth().padding(start = metrics.panelInset, end = metrics.s),
        verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f).clip(RoundedCornerShape(metrics.controlRadius))
            .clickable(enabled = action.enabled, role = Role.Button) { onAction(action) }
            .heightIn(min = metrics.touch).padding(vertical = metrics.xs),
            verticalArrangement = Arrangement.Center) {
            T(action.label, caption, if (action.enabled) c.muted else c.unavailable)
            action.detail?.takeIf { it != action.label }?.let { T(it, caption, c.muted) }
        }
        if (secondary != null) {
            TextAction(secondary.label, secondary.enabled, style = caption) { onAction(secondary) }
        }
    }
}

fun JsonElement?.obj(): JsonObject? = this as? JsonObject

@Composable
private fun SearchField(sidebar: JsonElement?, send: (String, Any?) -> Unit, modifier: Modifier, focusSearch: Boolean = false, readOnly: Boolean = false) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val enabled = !readOnly && sidebar["searchEnabled"].flag(true)
    var text by remember { mutableStateOf(sidebar["search"].str) }
    // Search threads (Commander, Ctrl+K): the controller asks for focus once, then hears it is done.
    val focus = remember { androidx.compose.ui.focus.FocusRequester() }
    LaunchedEffect(focusSearch) { if (focusSearch) { runCatching { focus.requestFocus() }; send("shell.focusSearchDone", null) } }
    Row(modifier.height(metrics.control).clip(RoundedCornerShape(metrics.controlRadius)).background(c.input).padding(start = metrics.s).alpha(if (enabled) 1f else 0.5f), verticalAlignment = Alignment.CenterVertically) {
        DesignIcon("search", c.muted)
        Spacer(Modifier.width(metrics.xs))
        Box(Modifier.weight(1f)) {
            if (text.isEmpty()) T("Search", LocalType.current.ui, c.muted, maxLines = 1)
            BasicTextField(text, { v -> text = v; send("sidebar.search", mapOf("text" to v)) }, enabled = enabled, singleLine = true,
                textStyle = LocalType.current.ui.copy(color = c.text), cursorBrush = SolidColor(c.text), modifier = Modifier.fillMaxWidth().focusRequester(focus))
        }
        if (text.isNotEmpty()) Box(Modifier.size(28.dp).clickable { text = ""; send("sidebar.search", mapOf("text" to "")) }, contentAlignment = Alignment.Center) { Icon(YIcon.Close, c.muted, size = 15.dp) }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun SectionHeader(header: JsonObject?, collapsed: Boolean, outlined: Boolean = false, enabled: Boolean = true, send: (String, Any?) -> Unit, onToggle: () -> Unit, onPrimary: (ActionItem) -> Unit, onHold: () -> Unit) {
    if (header == null) return
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val toggle = ActionItem.of(header["toggle"])?.takeIf { it.enabled }
    val hasMenu = header["actions"].list.isNotEmpty()
    val headerTap = when {
        !enabled -> Modifier
        toggle != null -> Modifier.combinedClickable(
            onClickLabel = toggle.label, onLongClickLabel = "Group actions",
            onClick = onToggle, onLongClick = onHold.takeIf { hasMenu },
        ).semantics { stateDescription = if (collapsed) "Collapsed" else "Expanded" }
        hasMenu -> Modifier.clickable(onClickLabel = "Group actions", onClick = onHold)
        else -> Modifier
    }
    Row(
        Modifier.fillMaxWidth().background(c.panel)
            .then(if (outlined) Modifier.border(metrics.hair, c.focus, RoundedCornerShape(metrics.controlRadius)) else Modifier),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            Modifier.weight(1f).then(headerTap).semantics { heading() }
                .heightIn(min = metrics.touch).padding(start = metrics.panelInset, end = metrics.xs),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(metrics.xs),
        ) {
            ProjectIcon(header["projectIcon"], 20.dp, send)
            // Grouped by tag: the tag's colour, its description read out with the heading.
            parseColor(header["tag"]["color"].text)?.let { tint ->
                val description = header["tag"]["description"].text.orEmpty()
                Spacer(Modifier.size(metrics.s).background(tint, CircleShape)
                    .semantics { if (description.isNotEmpty()) contentDescription = description })
            }
            T(header["label"].str, type.ui.copy(fontStyle = if (header["temporary"].flag()) FontStyle.Italic else FontStyle.Normal),
                c.muted, maxLines = 1, modifier = Modifier.weight(1f))
            val machine = listOfNotNull(header["machine"].text, header["connection"].text).joinToString(" · ")
            if (machine.isNotEmpty()) {
                T(machine, type.small, c.muted, maxLines = 1, modifier = Modifier.widthIn(max = metrics.xxl * 4), align = TextAlign.End)
            }
            if (header["olderDaemon"].flag()) {
                DesignIcon("warning", c.warning, Modifier.semantics { contentDescription = "Older daemon" })
            }
        }
        ActionItem.of(header["primary"])?.let { a -> TextAction(a.label, a.enabled, style = type.small) { onPrimary(a) } }
    }
}

@Composable
internal fun ListIconAction(icon: String, label: String, tint: Color = LocalHird.current.muted, enabled: Boolean = true, onClick: () -> Unit) {
    val metrics = LocalMetrics.current
    Box(
        Modifier.size(metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
            .clickable(enabled = enabled, role = Role.Button, onClickLabel = label, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) {
        DesignIcon(icon, tint, size = metrics.actionIcon)
    }
}

@Composable
internal fun UnseenSlot(unseen: Boolean) {
    val metrics = LocalMetrics.current
    Box(Modifier.width(metrics.unreadDot + metrics.xs)) {
        if (unseen) Spacer(Modifier.size(metrics.unreadDot).background(LocalHird.current.unread, CircleShape)
            .semantics { contentDescription = "Unseen activity" })
    }
}

/** Semantic state marks use the common icon table. Running keeps its speed-aware spinner. */
@Composable
internal fun ListStateMark(tone: String?, fast: Boolean = false, ultrafast: Boolean = false) {
    val c = LocalHird.current
    val size = LocalMetrics.current.icon
    val icon = when (tone) {
        "needs", "needsYou" -> "needs-you"
        "waiting", "background", "paused", "done", "failed" -> tone
        "offline", "off" -> "disconnected"
        else -> null
    }
    when {
        tone == "running" -> StateMark(tone, size = size, fast = fast, ultrafast = ultrafast)
        icon != null -> DesignIcon(icon, when (icon) {
            "needs-you", "failed" -> c.failure
            "done" -> c.success
            else -> c.muted
        }, size = size)
        else -> Spacer(Modifier.size(size))
    }
}

@Composable
private fun ThreadRow(row: JsonObject, selected: Boolean = false, drag: DragHandler? = null, onOpen: () -> Unit, onHold: (() -> Unit)?, prAction: (String, Int?) -> Unit, prOthers: () -> Unit, prMenu: () -> Unit, settleAction: ((ActionItem) -> Unit)? = null) {
    val c = LocalHird.current
    val type = LocalType.current
    val open = row["selected"].flag()
    val unseen = row["unseen"].flag()
    val tone = row["tone"].text
    val dim = row["muted"].flag() || tone == "offline" || tone == "off"
    val line2 = row["line2"].obj()
    val metrics = LocalMetrics.current
    val shape = RoundedCornerShape(metrics.controlRadius)
    val hover = remember { MutableInteractionSource() }
    val hovered by hover.collectIsHoveredAsState()
    val settle = ActionItem.list(row["actions"]).firstOrNull { it.enabled && it.id in setOf("settle", "unsettle") }
    var m = Modifier.fillMaxWidth().hoverable(hover).padding(horizontal = metrics.xs).clip(shape)
    if (selected) m = m.background(c.selection) else if (open) m = m.background(c.selected)
    val hasMark = selected || tone in setOf("running", "needs", "needsYou", "waiting", "background", "paused", "done", "failed", "offline", "off")

    val detail = row["detail"].text
    val schedule = row["schedule"].text
    val hasMeta = line2 != null || detail != null || schedule != null || row["badge"].obj() != null || hasMark || unseen || row["readOnly"].flag() || row["tags"].list.isNotEmpty()
    val rowHeight = if (hasMeta) metrics.twoLine else metrics.oneLine
    Row(
        m.tapAndHold(onOpen, onHold)
            .semantics {
                val status = listOfNotNull(row["status"].text, detail, line2?.get("location").text, "Settled".takeIf { row["settled"].flag() }, "Unseen activity".takeIf { unseen }, "Selected".takeIf { selected }).distinct()
                if (status.isNotEmpty()) stateDescription = status.joinToString(" · ")
            }
            .height(IntrinsicSize.Min).heightIn(min = rowHeight.coerceAtLeast(metrics.touch)).padding(end = metrics.s),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // One inset for every title, including running and selected threads.
        Box(Modifier.width(metrics.panelInset - metrics.xs).fillMaxHeight(), contentAlignment = Alignment.CenterStart) {
            if (selected) Box(Modifier.width(metrics.dp("line", "multi", 3f)).fillMaxHeight().background(c.focus))
        }
        Column(Modifier.weight(1f).padding(vertical = metrics.xs)) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(metrics.xs), verticalAlignment = Alignment.CenterVertically) {
                T(row["title"].str, if (unseen) type.rowTitle else type.ui, if (dim) c.muted else c.text,
                    maxLines = 1, modifier = Modifier.weight(1f))
                // "Tell me when it finishes" is on (P629): a quiet bell.
                if (row["finishNotice"].text != null) {
                    DesignIcon("bell", c.muted, Modifier.semantics { contentDescription = "Tells you when it finishes" })
                }
                row["right"].text?.takeIf { it.isNotBlank() }?.let {
                    T(it, type.small, c.muted, maxLines = 1, modifier = Modifier.widthIn(max = metrics.xxl * 3), align = TextAlign.End)
                }
            }
            val badge = row["badge"].obj()
            if (hasMeta) {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(metrics.s), verticalAlignment = Alignment.CenterVertically) {
                    Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                        // The row owns its touch target; its compact state glyph is decorative.
                        if (hasMark || unseen) {
                            Row(Modifier.heightIn(min = metrics.icon), verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(metrics.xs)) {
                                if (selected) DesignIcon("check", c.text)
                                else if (hasMark) ListStateMark(tone, fast = row["fast"].flag(), ultrafast = row["ultrafast"].flag())
                                if (unseen) UnseenSlot(true)
                            }
                            Spacer(Modifier.width(metrics.xs))
                        }
                        // A schedule's run (P627): the clock and the schedule's name, git line or not.
                        schedule?.let {
                            DesignIcon("clock", c.muted)
                            Spacer(Modifier.width(metrics.xs))
                            T(it, type.small, c.muted, maxLines = 1, modifier = Modifier.weight(1f, fill = false))
                            Spacer(Modifier.width(metrics.s))
                        }
                        if (line2 != null) {
                            val branch = line2["branch"].text?.takeIf(String::isNotBlank)
                            line2["logo"].text?.let { Logo(it, parseColor(line2["logoColor"].text) ?: c.muted, size = metrics.icon); Spacer(Modifier.width(metrics.xs)) }
                            // The machine it runs on (cross-machine-projects): always named.
                            line2["machine"].text?.takeIf(String::isNotBlank)?.let {
                                T(it, type.small, c.muted, maxLines = 1)
                                Spacer(Modifier.width(metrics.s))
                            }
                            // A schedule's run (P627): the clock and the schedule's name.
                            line2["schedule"].text?.let {
                                DesignIcon("clock", c.muted)
                                Spacer(Modifier.width(metrics.xs))
                                T(it, type.small, c.muted, maxLines = 1, modifier = Modifier.weight(1f, fill = false))
                                Spacer(Modifier.width(metrics.s))
                            }
                            val location = line2["location"].text
                            if (location != null) {
                                T(location, type.small, c.muted, maxLines = 1, modifier = Modifier.weight(1f, fill = false))
                            } else if (branch != null) {
                                DesignIcon("branch", c.muted)
                                Spacer(Modifier.width(metrics.xs))
                                T(branch, type.small, c.muted, maxLines = 1, modifier = Modifier.weight(1f, fill = false))
                            }
                            GitCounts(line2)
                            if (location == null && branch == null && detail != null) T(detail, type.small, c.muted, maxLines = 1, modifier = Modifier.weight(1f, fill = false))
                        } else {
                            row["logo"].text?.let { Logo(it, parseColor(row["logoColor"].text) ?: c.muted, size = metrics.icon); Spacer(Modifier.width(metrics.xs)) }
                            detail?.let { T(it, type.small, c.muted, maxLines = 1, modifier = Modifier.weight(1f, fill = false)) }
                        }
                        if (row["readOnly"].flag()) {
                            DesignIcon("lock", c.muted, Modifier.padding(start = metrics.xs).semantics { contentDescription = "Read-only" })
                        }
                        badge?.let { Spacer(Modifier.width(metrics.xs)); PrBadge(it, prAction, prOthers, prMenu) }
                    }
                    // The thread's tags: dots of their colours, named for the screen reader.
                    val tags = row["tags"].objects
                    if (tags.isNotEmpty()) Row(
                        Modifier.semantics { contentDescription = "Tags: " + tags.joinToString(", ") { it["name"].str } },
                        horizontalArrangement = Arrangement.spacedBy(metrics.hair), verticalAlignment = Alignment.CenterVertically,
                    ) {
                        for (t in tags.take(6)) parseColor(t["color"].text)?.let { Spacer(Modifier.size(metrics.unreadDot).background(it, CircleShape)) }
                    }
                    val workers = line2?.get("workers").int ?: 0
                    if (workers > 0) Row(horizontalArrangement = Arrangement.spacedBy(metrics.xs), verticalAlignment = Alignment.CenterVertically) {
                        DesignIcon("people", c.muted, Modifier.semantics { contentDescription = "Workers" })
                        T(workers.toString(), type.small, c.muted)
                    }
                }
            }
        }
        if (!selected && hovered && settle != null && settleAction != null) {
            ListIconAction(if (settle.id == "settle") "check" else "return", settle.label) { settleAction(settle) }
        }
        // Selected rows carry a drag handle at the right edge (A03): drag onto a group to move.
        if (selected && drag != null && row["draggable"].flag(true)) {
            var origin by remember { mutableStateOf(androidx.compose.ui.geometry.Offset.Zero) }
            val current by rememberUpdatedState(drag)
            Box(Modifier.width(metrics.touch).fillMaxHeight()
                .onGloballyPositioned { origin = it.positionInRoot() }
                .pointerInput(Unit) {
                    // The handle owns its touch from the first contact, so the row underneath
                    // sees neither a tap nor a touch and hold.
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        down.consume()
                        current.move(origin + down.position)
                        while (true) {
                            val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: run { current.cancel(); break }
                            if (!change.pressed) { current.drop(); break }
                            change.consume()
                            current.move(origin + change.position)
                        }
                    }
                }, contentAlignment = Alignment.Center) { DesignIcon("grip", c.muted, size = metrics.actionIcon) }
        }
    }
}

/** A drag of the selected rows: the pointer in root coordinates, then a drop or a cancel. */
class DragHandler(val move: (androidx.compose.ui.geometry.Offset) -> Unit, val drop: () -> Unit, val cancel: () -> Unit)


@Composable
internal fun GitCounts(git: JsonObject) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val caption = LocalType.current.small
    for ((key, symbol, tint) in listOf(
        Triple("added", "+", c.gitAdded),
        Triple("modified", "~", c.gitModified),
        Triple("deleted", "−", c.gitDeleted),
        Triple("ahead", "↑", c.muted),
        Triple("behind", "↓", c.muted),
    )) {
        val count = git[key].int ?: 0
        if (count > 0) {
            Spacer(Modifier.width(metrics.xs))
            T("$symbol$count", caption, tint, maxLines = 1, modifier = Modifier.semantics {
                contentDescription = "$count $key"
            })
        }
    }
}

@Composable
internal fun ThreadPrSheet(row: JsonObject, showOthers: Boolean, send: (String, Any?) -> Unit, onDismiss: () -> Unit) {
    val badge = row["badge"].obj() ?: return
    if (showOthers) {
        val others = badge["others"].objects.map {
            ActionItem(it["number"].scalar.orEmpty(), it["label"].str, it["enabled"].flag(), null, false, null, emptyList(), false)
        }
        ActionSheet("Pull requests", others, onDismiss) { action ->
            send("pr.action", mapOf("id" to row["id"].str, "action" to "openOther", "number" to action.id.toLongOrNull()))
        }
    } else {
        ActionSheet(badge["detail"].text, ActionItem.list(badge["actions"]), onDismiss) { action ->
            send("pr.action", mapOf("id" to row["id"].str, "action" to action.id, "number" to badge["number"].int))
        }
    }
}

/** The PR badge (`PullRequestBadge`): tap opens, `+N` lists the others, hold gives its menu. */
@Composable
fun PrBadge(badge: JsonObject, prAction: (String, Int?) -> Unit, prOthers: () -> Unit, prMenu: () -> Unit) {
    val c = LocalHird.current
    val number = badge["number"].int
    val color = when { badge["checks"].text == "failing" -> c.failure; badge["hint"].text == "merged" -> c.success; else -> c.text }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.clip(RoundedCornerShape(5.dp)).border(1.dp, color, RoundedCornerShape(5.dp))
            .tapAndHold({ if (badge["enabled"].flag()) prAction("open", number) }, prMenu).padding(horizontal = 5.dp, vertical = 1.dp)) {
            T("PR# $number", LocalType.current.monoSmall, color, maxLines = 1)
        }
        badge["more"].text?.let { more -> Spacer(Modifier.width(4.dp)); T(more, LocalType.current.small, c.muted, modifier = Modifier.clickable(onClick = prOthers).padding(4.dp)) }
    }
}

@Composable
private fun Footer(footer: JsonElement?, send: (String, Any?) -> Unit, enabled: Boolean) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    var info by remember { mutableStateOf(false) }
    var story by remember { mutableStateOf(false) }
    var accountTip by remember { mutableStateOf<String?>(null) }
    val accounts = footer["accounts"].objects
    val settings = footer["settings"].text ?: "Settings"
    val hubLabel = footer["hubLabel"].text
    val statusLabel = footer["railHelp"].text ?: footer["label"].str
    val actions = footer["actions"].objects
    val storyItems = footer["story"].objects
    Column(Modifier.fillMaxWidth().navigationBarsPadding()) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = metrics.xs),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            ListIconAction("gear", settings, enabled = enabled) { send("shell.settings", null) }
            if (hubLabel != null) {
                val reachable = footer["reachable"].flag()
                val openInfo = { info = true }
                Row(
                    Modifier.heightIn(min = metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
                        .then(if (enabled) Modifier.tapAndHold(openInfo, openInfo) else Modifier).semantics { contentDescription = statusLabel }
                        .padding(horizontal = metrics.xs),
                    horizontalArrangement = Arrangement.spacedBy(metrics.xs),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    DesignIcon(if (reachable) "connected" else "disconnected", if (reachable) c.muted else c.failure)
                    T(footer["compactCounts"].list.joinToString(" ") { it.str }, type.small, c.muted, maxLines = 1)
                }
            }
            Row(
                Modifier.weight(1f).horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(metrics.xs),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                for (account in accounts) {
                    val bar = account["tightest"].obj() ?: continue
                    val label = account["label"].str.replaceFirstChar { it.titlecase() }
                    val logo = account["logo"].text
                    val openAccount = { accountTip = account["key"].text ?: label }
                    Row(
                        Modifier.heightIn(min = metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
                            .then(if (enabled) Modifier.tapAndHold(openAccount, openAccount) else Modifier).semantics { contentDescription = label }
                            .padding(horizontal = metrics.s),
                        horizontalArrangement = Arrangement.spacedBy(metrics.xs),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (logo != null) Logo(logo, parseColor(account["logoColor"].text) ?: c.muted, size = metrics.icon)
                        else T(label, type.small, c.muted, maxLines = 1)
                        val ink = if (bar["near"].flag()) c.failure else parseColor(account["color"].text) ?: c.muted
                        val opacity = account["opacity"].double?.toFloat() ?: 1f
                        FooterUsageBar(bar["segments"].list, ink, opacity)
                        T(bar["text"].str, type.small, if (bar["near"].flag()) c.failure else c.muted,
                            maxLines = 1, modifier = Modifier.alpha(opacity))
                    }
                }
            }
        }
    }
    if (info) {
        val targets = footer["targets"].list.joinToString("\n") { it.str }
        val entries = actions.mapNotNull { item -> ActionItem.of(item)?.copy(enabled = item["enabled"].flag(true)) }
        ActionSheet(listOfNotNull(hubLabel, targets.takeIf { it.isNotBlank() }).joinToString("\n"), entries, { info = false }) {
            if (actions.firstOrNull { item -> item["id"].str == it.id }?.get("opensStory").flag()) story = true
            else send("sidebar.footerAction", mapOf("id" to it.id))
        }
    }
    if (story) {
        val entries = storyItems.filter { it["command"].text != null }.mapNotNull { item -> ActionItem.of(item)?.copy(enabled = true) }
        val title = storyItems.firstOrNull { it["type"].str == "header" }?.get("label").text
        ActionSheet(title, entries, { story = false }) { action ->
            val entry = storyItems.firstOrNull { it["id"].str == action.id }
            entry?.get("command").text?.let { send(it, entry?.get("payload")) }
        }
    }
    accounts.firstOrNull { accountTip != null && it["key"].text == accountTip }?.let { account ->
        HirdSheet({ accountTip = null }) {
            LazyColumn(Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = metrics.panelInset, vertical = metrics.s),
                verticalArrangement = Arrangement.spacedBy(metrics.s)) {
                item {
                    Row(horizontalArrangement = Arrangement.spacedBy(metrics.s), verticalAlignment = Alignment.CenterVertically) {
                        account["logo"].text?.let { Logo(it, parseColor(account["logoColor"].text) ?: c.muted) }
                        T(account["account"].text?.takeIf { it.isNotBlank() } ?: account["label"].str, type.ui, weight = FontWeight.Bold)
                    }
                }
                items(account["windows"].objects) { bar ->
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(metrics.s)) {
                        T(bar["label"].str, type.ui, modifier = Modifier.weight(1f))
                        FooterUsageBar(bar["segments"].list, parseColor(account["color"].text) ?: c.muted, account["opacity"].double?.toFloat() ?: 1f)
                        T("${bar["percent"].int}%", type.ui, if (bar["near"].flag()) c.failure else c.text)
                    }
                    T(bar["reset"].str, type.small, c.muted)
                }
                items(account["sources"].list) { T(it.str, type.small, c.muted) }
            }
        }
    }
}

@Composable
private fun FooterUsageBar(segments: List<JsonElement>, ink: Color, opacity: Float) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val segment = metrics.dp("usage", "segment", 4f)
    val gap = metrics.dp("usage", "segmentGap", 1f)
    val shape = RoundedCornerShape(metrics.dp("usage", "segmentRadius", 1f))
    Row(Modifier.alpha(opacity), horizontalArrangement = Arrangement.spacedBy(gap)) {
        for (value in segments) {
            val fraction = (value.double?.toFloat() ?: 0f).coerceIn(0f, 1f)
            Box(Modifier.size(segment).clip(shape).background(c.rule)) {
                Box(Modifier.fillMaxWidth(fraction).fillMaxHeight().background(ink))
            }
        }
    }
}

/** The selection bar that replaces the top bar (A03): count · Archive · Mute · Move · ⋮ · ×. */
@Composable
private fun SelectionBar(count: Int, rangeMode: Boolean, bulk: List<ActionItem>, onClear: () -> Unit, onBulk: (ActionItem) -> Unit, onMove: () -> Unit, onMore: () -> Unit) {
    val type = LocalType.current
    val metrics = LocalMetrics.current
    Row(Modifier.fillMaxWidth().heightIn(min = metrics.twoLine.coerceAtLeast(metrics.touch)), verticalAlignment = Alignment.CenterVertically) {
        ListIconAction("close", "Clear selection", onClick = onClear)
        T(if (rangeMode) "Tap the range end" else "$count selected", type.ui,
            weight = FontWeight.Bold, maxLines = 1, modifier = Modifier.weight(1f))
        for (id in listOf("bulk.archive", "bulk.mute")) bulk.firstOrNull { it.id == id }?.let { a ->
            TextAction(a.label.removeSuffix("…"), a.enabled, style = type.ui) { onBulk(a) }
        }
        TextAction("Move", style = type.ui, onClick = onMove)
        ListIconAction("more-vertical", "More selection actions", onClick = onMore)
    }
}

/** The controller already split UTF-8 ranges into text runs. Compose counts UTF-16 units. */
internal fun conversationSnippet(parts: JsonElement?, highlight: SpanStyle): AnnotatedString =
    buildAnnotatedString {
        for (part in parts.objects) {
            val text = part["text"].str
            if (part["matched"].flag()) withStyle(highlight) { append(text) } else append(text)
        }
    }

@Composable
private fun ConversationMatch(row: JsonObject, open: () -> Unit) {
    val c = LocalHird.current
    val metrics = LocalMetrics.current
    val type = LocalType.current
    Column(Modifier.fillMaxWidth().background(if (row["selected"].flag()) c.selected else Color.Transparent)
        .clickable(role = Role.Button, onClick = open).padding(metrics.l, metrics.s)) {
        T(row["title"].str, type.ui, c.text, maxLines = 1)
        BasicText(
            conversationSnippet(row["snippet"], SpanStyle(color = c.text, background = c.selection)),
            style = type.small.copy(color = c.muted),
            minLines = 2, maxLines = 3, overflow = TextOverflow.Ellipsis,
        )
        T(row["machine"].str + " · " + row["date"].str, type.small, c.muted, maxLines = 1)
    }
}

@Composable
internal fun DesktopThreadRow(row: JsonObject, pick: () -> Unit) {
    ThreadRow(row, onOpen = pick, onHold = null, prAction = { _, _ -> pick() }, prOthers = pick, prMenu = pick)
}

/**
 * A sidebar row's lazy-list key. Grouped by tag, one thread is listed under each of its tags, so
 * a row is keyed by its section as well as its thread (Compose refuses a key used twice).
 */
internal fun rowKey(section: String, id: String): String = "row:$section\u001f$id"

/** The thread id in a row key ([rowKey], or a search row's `row:<id>`). */
internal fun rowKeyId(key: String): String = key.removePrefix("row:").substringAfter('\u001f')
