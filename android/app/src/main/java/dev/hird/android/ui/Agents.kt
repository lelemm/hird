package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.ui.platform.LocalContext
import android.widget.Toast
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.PressInteraction
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.SheetValue
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.ui.unit.Dp
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.int
import dev.hird.android.core.objects
import dev.hird.android.core.list
import dev.hird.android.core.str
import dev.hird.android.core.text
import dev.hird.android.ui.agents.Budget
import dev.hird.android.ui.agents.PillEntry
import dev.hird.android.ui.agents.RowBounds
import dev.hird.android.ui.agents.SheetEntry
import dev.hird.android.ui.agents.TimeMenu
import dev.hird.android.ui.agents.foldedGroupOf
import dev.hird.android.ui.agents.marksOf
import dev.hird.android.ui.agents.pillEntries
import dev.hird.android.ui.agents.rowActivity
import dev.hird.android.ui.agents.rowAt
import dev.hird.android.ui.agents.rowMeta
import dev.hird.android.ui.agents.sheetEntries
import dev.hird.android.ui.agents.timeLimitChoice
import dev.hird.android.ui.agents.timeLimitHours
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

/**
 * The agents pill on the right edge (A07): the clusters with their direction glyphs (↑ spawned by,
 * ⑂ workers, ⇄ in contact), each agent's logo with the in-flight arrow, the red "!" on the one
 * that needs you, the unseen ring, finished agents dimmed, and "more (23) · 4 alive".
 * [onOpen] gets true when "more" was tapped: the sheet then opens at the first hidden agent.
 */
@Composable
internal fun AgentsPill(view: JsonElement?, entries: List<PillEntry>, width: Dp, onOpen: (atHidden: Boolean) -> Unit, modifier: Modifier = Modifier, plan: JsonElement? = null, onPlan: () -> Unit = {}, condensed: Boolean = false, compactMetrics: Boolean = false, onParent: ((String) -> Unit)? = null) {
    val c = LocalHird.current
    val small = LocalType.current.small
    val metrics = LocalMetrics.current
    val countSize = metrics.number("agentsPill", "count", 14f).sp
    val denominatorSize = metrics.number("agentsPill", "denominator", 11f).sp
    val context = LocalContext.current
    val telemetry = view["telemetry"]
    val showMetrics = telemetry != null && (!compactMetrics || hasResourceAlert(telemetry))
    if (condensed && entries.isEmpty() && plan["latest"].int == null && !showMetrics) return
    Column(
        modifier.width(width).clip(RoundedCornerShape(metrics.controlRadius)).background(c.raised)
            .clickable(onClickLabel = "Open Related agents") { onOpen(false) }
            .semantics { contentDescription = "Related agents" }
            .verticalScroll(rememberScrollState()).heightIn(min = metrics.touch).padding(vertical = metrics.xs),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        // Back to the parent, when there is one (the phone's quick way up the orchestration).
        val parent = remember(view) { dev.hird.android.ui.agents.parentOf(view) }
        if (!condensed && parent != null && onParent != null) {
            Box(Modifier.size(metrics.touch).clip(RoundedCornerShape(metrics.controlRadius)).clickable { onParent(parent) }
                .semantics { contentDescription = "Open the parent agent" }, contentAlignment = Alignment.Center) {
                Icon(YIcon.ArrowUp, c.text, size = 18.dp)
            }
            Box(Modifier.padding(vertical = 4.dp).width(22.dp).height(1.dp).background(c.rule))
        }
        for (e in entries) when (e) {
            PillEntry.Paused -> T("Ⅱ", small, c.failure, weight = FontWeight.Bold, modifier = Modifier.padding(vertical = 2.dp))
            is PillEntry.Summary -> Column(
                Modifier.fillMaxWidth().semantics { contentDescription = e.label },
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                DesignIcon("people", c.muted)
                T(e.count.toString(), small, c.muted)
            }
            PillEntry.Related -> T("⇄", small, c.muted, modifier = Modifier.padding(vertical = 2.dp))
            PillEntry.Rule -> Box(Modifier.padding(vertical = 4.dp).width(22.dp).height(1.dp).background(c.rule))
            is PillEntry.Cluster -> if (e.alive != null && e.summary != null) {
                Row(Modifier.fillMaxWidth().heightIn(min = metrics.touch)
                    .combinedClickable(onClick = { onOpen(false) }, onLongClick = {
                        Toast.makeText(context, e.summary, Toast.LENGTH_LONG).show()
                    }).semantics { contentDescription = "${e.label}, ${e.summary}" },
                    horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
                    if (e.id == "workers") DesignIcon("branch", c.muted, size = metrics.icon)
                    else T(e.glyph, small.copy(fontSize = denominatorSize), c.muted)
                    T(e.alive.toString(), small.copy(fontSize = countSize), c.text, weight = FontWeight.Bold, maxLines = 1)
                }
            } else T(e.glyph, small.copy(fontSize = denominatorSize), c.muted)
            is PillEntry.Agent -> PillAgent(e)
            is PillEntry.More -> Box(Modifier.fillMaxWidth().heightIn(min = metrics.touch)
                .combinedClickable(onClickLabel = "Show hidden agents", onClick = { onOpen(true) }, onLongClick = {
                    Toast.makeText(context, e.summary ?: "${e.hidden} hidden agents", Toast.LENGTH_LONG).show()
                })
                .semantics { contentDescription = listOfNotNull("${e.hidden} hidden agents", e.summary,
                    "Needs you".takeIf { e.needsYou }, "Unread activity".takeIf { e.unseen }).joinToString(", ") },
                contentAlignment = Alignment.Center) {
                Box(Modifier.size(metrics.xxl), contentAlignment = Alignment.Center) {
                    if (e.running) RunningSpinner(if (e.unseen) c.unread else c.text, size = metrics.xxl)
                    val ring = if (e.unseen) Modifier.border(metrics.hairline, c.unread, CircleShape) else Modifier
                    Box(Modifier.size(metrics.xl + metrics.xs).then(ring), contentAlignment = Alignment.Center) {
                        DesignIcon("bot", c.muted, size = metrics.xl)
                        if (e.needsYou) Box(Modifier.size(metrics.m).background(c.raised, CircleShape), contentAlignment = Alignment.Center) {
                            DesignIcon("needs-you", c.failure, size = metrics.m)
                        }
                    }
                }
                Row(Modifier.align(Alignment.BottomCenter).background(c.raised), verticalAlignment = Alignment.CenterVertically) {
                    if (e.alive > 0) {
                        T(e.alive.toString(), small.copy(fontSize = countSize), c.text, weight = FontWeight.Bold, maxLines = 1)
                    }
                    T(if (e.alive > 0) "/${e.hidden}" else e.hidden.toString(),
                        small.copy(fontSize = if (e.alive > 0) denominatorSize else countSize), c.muted, maxLines = 1)
                }
            }
        }
        plan["latest"].int?.let { revision ->
            if (entries.isNotEmpty()) Box(Modifier.padding(vertical = 4.dp).width(22.dp).height(1.dp).background(c.rule))
            Column(Modifier.fillMaxWidth().heightIn(min = metrics.touch).clickable(onClickLabel = "Open plan v$revision", onClick = onPlan),
                horizontalAlignment = Alignment.CenterHorizontally) {
                DesignIcon("file", if (plan["unread"].flag()) c.unread else c.muted, size = metrics.actionIcon)
                if (plan["unread"].flag()) T("•", small, c.unread)
                T("v$revision", small, c.muted)
            }
        }
        if (telemetry != null && showMetrics) {
            if (entries.isNotEmpty() || plan["latest"].int != null) Box(Modifier.padding(vertical = metrics.xs).width(metrics.xl).height(metrics.hairline).background(c.rule))
            TargetRailMetrics(telemetry, compactMetrics)
        }
    }
}

@Composable
internal fun PillAgent(e: PillEntry.Agent) {
    val c = LocalHird.current
    val small = LocalType.current.small
    val metrics = LocalMetrics.current
    val r = e.row
    val m = e.marks
    val mark = r["mark"].str
    val status = when {
        m.needsYou -> "needs-you"
        mark == "waiting" || mark == "background" || mark == "failed" || mark == "done" -> mark
        else -> null
    }
    Box(Modifier.padding(vertical = metrics.xs).size(metrics.xxl).semantics {
        contentDescription = r["title"].text ?: e.id
        stateDescription = listOfNotNull(
            r["attention"].text ?: r["markLabel"].text,
            "Unseen activity".takeIf { m.unseen },
            m.transfer.takeIf(String::isNotBlank),
        ).joinToString(" · ")
    }, contentAlignment = Alignment.Center) {
        if (mark == "running") {
            val fast = r["fast"].flag()
            val ultrafast = r["ultrafast"].flag()
            val ink = if (ultrafast) c["HirdUltrafast"] else if (fast) c["HirdFast"] else c.text
            RunningSpinner(ink, size = metrics.xxl, fast = fast, ultrafast = ultrafast)
        }
        if (m.unseen) Box(Modifier.size(metrics.xxl).border(metrics.hair / 2, c.unread, CircleShape))
        Box(Modifier.alpha(if (m.finished && !m.unseen && status != "failed") 0.45f else 1f)) {
            r["logo"].text?.let { Logo(it, parseColor(r["logoColor"].text) ?: c.text, size = metrics.pillHarness) }
                ?: T(r["provider"].text?.take(1)?.uppercase() ?: "?", small, c.text)
        }
        status?.let {
            val ink = when (it) {
                "needs-you", "failed" -> c.failure
                "done" -> c.success
                else -> c.muted
            }
            DesignIcon(it, ink, Modifier.align(Alignment.BottomEnd).background(c.raised, CircleShape), size = metrics.icon)
        }
        if (m.flow.isNotEmpty()) T(m.flow, small, c.accent, weight = FontWeight.Bold, modifier = Modifier.align(Alignment.TopEnd))
    }
}

/**
 * Related agents as a sheet (A08): Mark all as read, the budget line with its time-limit menu,
 * the docked rows, inactive-agent disclosure and *Spawned by* at the foot. Touch and hold a row previews
 * it (the sheet drops to half height and the transcript above shows it); ⋮ opens its menu.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AgentsSheet(view: JsonElement?, send: (String, Any?) -> Unit, onDismiss: () -> Unit, atHidden: Boolean = false, hiddenIdOverride: String? = null, onOpenThread: (id: String, parent: Boolean) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    var menu by remember { mutableStateOf<JsonObject?>(null) }
    var prMenu by remember { mutableStateOf<JsonObject?>(null) }
    var prOthers by remember { mutableStateOf<JsonObject?>(null) }
    var timeMenu by remember { mutableStateOf(false) }
    val clipboard = LocalClipboardManager.current
    val scope = rememberCoroutineScope()
    val sheet = rememberModalBottomSheetState()
    val scroll = rememberScrollState()
    val firstHidden = remember(view, hiddenIdOverride) { hiddenIdOverride ?: (pillEntries(view).lastOrNull() as? PillEntry.More)?.firstHiddenId }
    val unfolded = remember { mutableStateMapOf<String, Boolean>().apply { if (atHidden) foldedGroupOf(view, firstHidden)?.let { put(it, true) } } }
    val entries = remember(view, unfolded.toMap()) { sheetEntries(view, unfolded.filterValues { it }.keys) }
    val rowTops = remember { mutableStateMapOf<String, Int>() }
    val rowBounds = remember { HashMap<String, RowBounds>() }
    val owner = view["threadId"].str

    // The preview (A08c): which row the finger is on, and the hover the controller is told about.
    var previewing by remember { mutableStateOf<String?>(null) }
    fun hover(id: String?) {
        if (id == previewing) return
        previewing = id
        // A hold is the intent itself: `now` arms the preview without the pointer's 2 s delay.
        send("agents.hover", mapOf("owner" to owner, "inside" to (id != null), "id" to (id ?: ""), "now" to (id != null)))
    }
    val endPreview = { if (previewing != null) hover(null) }

    // Open fully, so *Spawned by* at the foot is on screen without scrolling; only the middle scrolls.
    // (A hold still drops the sheet to half for the preview.)
    LaunchedEffect(sheet) {
        // ModalBottomSheet performs its initial show after measuring the anchors.
        snapshotFlow { sheet.currentValue }.first { it != SheetValue.Hidden }
        sheet.expand()
    }
    // Open at the first hidden agent when "more" was tapped.
    var scrolledToHidden by remember { mutableStateOf(!atHidden) }
    val hiddenTop = firstHidden?.let { rowTops[it] }
    LaunchedEffect(hiddenTop) {
        if (!scrolledToHidden && hiddenTop != null) {
            scrolledToHidden = true
            sheet.expand()
            scroll.animateScrollTo(hiddenTop)
        }
    }

    ModalBottomSheet(
        onDismissRequest = { endPreview(); onDismiss() }, sheetState = sheet, containerColor = c.raised, contentColor = c.text, tonalElevation = 0.dp,
        scrimColor = if (previewing != null) Color.Transparent else c.scrim,
        shape = RoundedCornerShape(topStart = metrics.sheetRadius, topEnd = metrics.sheetRadius),
    ) {
        // *Spawned by* stays at the foot while the rest scrolls above it, as in the docked panel.
        val footAt = entries.indexOfFirst { it is SheetEntry.Heading && it.key == "spawnedBy" }
        val body = if (footAt >= 0) entries.subList(0, footAt) else entries
        val foot = if (footAt >= 0) entries.subList(footAt, entries.size) else emptyList()
        @Composable fun Entry(e: SheetEntry) {
            when (e) {
                is SheetEntry.Heading -> T(e.label, type.ui, c.muted, modifier = Modifier
                    .padding(start = metrics.panelInset, top = metrics.m, bottom = metrics.xs).semantics { heading() })
                is SheetEntry.Fold -> TextAction(e.label, color = c.muted, style = type.ui, modifier = Modifier
                    .padding(start = metrics.xs).heightIn(min = metrics.touch)
                    .semantics { stateDescription = if (e.open) "Expanded" else "Collapsed" }) {
                    unfolded[e.group] = !e.open
                }
                is SheetEntry.Info -> T(e.text, type.ui, c.muted, modifier = Modifier.padding(horizontal = metrics.panelInset, vertical = metrics.xs))
                is SheetEntry.Root -> TextAction(e.title, enabled = e.canOpen, style = type.ui, modifier = Modifier.padding(start = metrics.xs).heightIn(min = metrics.touch)) {
                    e.id?.let { endPreview(); onOpenThread(it, true) }
                }
                is SheetEntry.Agent -> key(e.group, e.id) {
                    val r = e.row
                    val id = e.id
                    val canOpen = r["canOpen"].flag(true)
                    val canPreview = canOpen && !r["self"].flag()
                    DisposableEffect(e.group, id, canPreview) {
                        onDispose { rowTops.remove(id); rowBounds.remove(id) }
                    }
                    AgentRow(
                        r, previewing == id,
                        Modifier.onGloballyPositioned { co ->
                            rowTops[id] = co.positionInParent().y.toInt()
                            if (canPreview) co.boundsInRoot().let { b -> rowBounds[id] = RowBounds(id, b.top, b.bottom) }
                        },
                        onOpen = { if (canOpen) { endPreview(); onOpenThread(id, e.group == "spawnedBy") } },
                        onMenu = { menu = r },
                        onHold = { if (canPreview) { scope.launch { sheet.partialExpand() }; hover(id) } },
                        onSlide = { y -> hover(rowAt(y, rowBounds.values)?.takeIf { it != owner }) },
                        onRelease = endPreview,
                        onPrOpen = { action, number -> send("pr.action", mapOf("id" to id, "action" to action, "number" to number)) },
                        onPrMenu = { prMenu = r },
                        onPrOthers = { prOthers = r },
                    )
                }
            }
        }
        BoxWithConstraints(Modifier.fillMaxWidth().navigationBarsPadding().padding(bottom = metrics.panelInset)) {
            val footerMaxHeight = maxHeight * 0.40f
            val shortFooter = maxHeight < metrics.shortRailHeight
            Column(Modifier.fillMaxWidth()) {
                Column(Modifier.fillMaxWidth().weight(1f, fill = false).verticalScroll(scroll, enabled = previewing == null)) {
                    Row(Modifier.fillMaxWidth().padding(horizontal = metrics.panelInset), verticalAlignment = Alignment.CenterVertically) {
                        T(view["title"].text ?: "Related agents", type.title, modifier = Modifier.weight(1f).semantics { heading() })
                        // Every unseen agent, hidden ones included (A05): the docked set, not the card's.
                        if (view["canMarkRead"].flag()) TextAction(
                            view["labels"]["markRead"].text ?: "Mark all as read",
                            color = c.muted, style = type.ui, modifier = Modifier.heightIn(min = metrics.touch),
                        ) { send("agents.markRead", mapOf("floating" to false)) }
                    }
                    Budget.of(view["budget"])?.let { b -> BudgetLine(b, send) { timeMenu = true } }
                    view["planning"]["latest"].int?.let { revision ->
                        TextAction("Open plan v$revision" + if (view["planning"]["unread"].flag()) " •" else "") {
                            onDismiss()
                            send("planning.open", null)
                        }
                    }
                    for (e in body) Entry(e)
                }
                if (foot.isNotEmpty()) {
                    Box(Modifier.fillMaxWidth().height(metrics.hairline).background(c.rule))
                    for (e in foot) Entry(e)
                }
                val telemetry = view["telemetry"]
                if (telemetry != null) {
                    Box(Modifier.fillMaxWidth().height(metrics.hairline).background(c.rule))
                    TargetResourceFooter(telemetry, Modifier.heightIn(max = footerMaxHeight), short = shortFooter)
                }
            }
        }
    }
    menu?.let { r ->
        ActionSheet(r["title"].str, ActionItem.list(r["actions"]), { menu = null }) { a ->
            if (a.id == "copyId") clipboard.setText(AnnotatedString(r["copyId"].text ?: r["id"].str)) else send("agents.action", mapOf("id" to r["id"].str, "action" to a.id))
        }
    }
    prMenu?.let { ThreadPrSheet(it, showOthers = false, send) { prMenu = null } }
    prOthers?.let { ThreadPrSheet(it, showOthers = true, send) { prOthers = null } }
    if (timeMenu) Budget.of(view["budget"])?.let { b -> b.timeMenu?.let { TimeLimitSheet(b.root, it, send) { timeMenu = false } } }
}

/** "41 of 100 agent turns", "14 h since you acted (limit 12 h)"; the one that ran out in red; Paused · Continue. */
@Composable
private fun BudgetLine(b: Budget, send: (String, Any?) -> Unit, onTimeMenu: () -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    Column(Modifier.padding(horizontal = metrics.panelInset, vertical = metrics.xs)) {
        b.turns?.let { T(it, type.ui, if (b.failing("turns")) c.failure else c.muted) }
        b.time?.let {
            // Touch and hold opens Set / Extend time limit (the desktop's right-click).
            T(it, type.ui, if (b.failing("time")) c.failure else c.muted,
                modifier = Modifier.fillMaxWidth().tapAndHold({}, if (b.timeMenu != null && b.root.isNotEmpty()) onTimeMenu else null).padding(vertical = metrics.hair))
        }
        if (b.exhausted) Row(verticalAlignment = Alignment.CenterVertically) {
            b.reached?.let { T("$it ·", type.ui, c.failure); Spacer(Modifier.width(metrics.s)) }
            PrimaryButton("Continue", b.root.isNotEmpty()) { send("agents.continue", mapOf("id" to b.root)) }
        }
    }
}

/** Set / Extend time limit (A08d): +1/+4/+12/+24 h, your own hours with Add, Remove, or why not. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TimeLimitSheet(root: String, m: TimeMenu, send: (String, Any?) -> Unit, onDismiss: () -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    ModalBottomSheet(onDismissRequest = onDismiss, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true), containerColor = c.raised, contentColor = c.text, tonalElevation = 0.dp) {
        Column(Modifier.fillMaxWidth().navigationBarsPadding().imePadding().padding(bottom = 12.dp)) {
            T(m.title, type.heading, modifier = Modifier.padding(horizontal = 20.dp, vertical = 10.dp))
            if (m.unavailable != null) {
                T(m.unavailable, type.ui, c.muted, modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp))
                return@Column
            }
            for (ch in m.choices) MenuRow(ActionItem("choice:${ch.index}", ch.label, true, ch.detail, false, null, emptyList(), false)) {
                send("agents.timeLimit", timeLimitChoice(root, ch)); onDismiss()
            }
            var hours by remember { mutableStateOf(m.customDefault.toString()) }
            val valid = TimeMenu.hours(hours) != null
            val submit = { timeLimitHours(root, hours)?.let { send("agents.timeLimit", it); onDismiss() } }
            Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(start = 48.dp, end = 20.dp), verticalAlignment = Alignment.CenterVertically) {
                T("+", type.ui.copy(fontSize = 15.sp)); Spacer(Modifier.width(6.dp))
                BasicTextField(
                    hours, { hours = it.filter(Char::isDigit).take(5) }, singleLine = true,
                    textStyle = type.ui.copy(fontSize = 15.sp, color = c.text), cursorBrush = SolidColor(c.text),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
                    keyboardActions = KeyboardActions(onDone = { submit() }),
                    modifier = Modifier.width(64.dp).clip(RoundedCornerShape(6.dp)).background(c.input).padding(horizontal = 8.dp, vertical = 8.dp),
                )
                Spacer(Modifier.width(6.dp)); T("h", type.ui.copy(fontSize = 15.sp)); Spacer(Modifier.width(12.dp))
                PrimaryButton("Add", valid) { submit() }
            }
            m.remove?.let { rm ->
                Spacer(Modifier.height(6.dp)); Box(Modifier.fillMaxWidth().padding(horizontal = 20.dp).height(1.dp).background(c.rule)); Spacer(Modifier.height(6.dp))
                MenuRow(ActionItem("choice:${rm.index}", rm.label, true, rm.detail, false, null, emptyList(), false)) {
                    send("agents.timeLimit", timeLimitChoice(root, rm)); onDismiss()
                }
            }
        }
    }
}

/**
 * A tap opens; a touch and hold starts the preview, the finger may then slide onto other rows
 * ([onSlide] gets the y in root coordinates), and lifting it ends the preview.
 */
private fun Modifier.holdToPreview(
    interactions: MutableInteractionSource,
    canPreview: Boolean,
    onTap: () -> Unit,
    onHold: () -> Unit,
    onSlide: (Float) -> Unit,
    onRelease: () -> Unit,
    origin: () -> Float,
): Modifier = pointerInput(interactions, canPreview) {
    val timeout = viewConfiguration.longPressTimeoutMillis
    awaitEachGesture {
        val down = awaitFirstDown()
        val press = PressInteraction.Press(down.position)
        interactions.tryEmit(press)
        var released = false
        var holding = false
        try {
            var cancelled = false
            val up = withTimeoutOrNull(timeout) {
                waitForUpOrCancellation().also { if (it == null) cancelled = true }
            }
            when {
                up != null -> {
                    up.consume()
                    released = true
                    onTap()
                }
                cancelled -> Unit
                canPreview -> {
                    down.consume()
                    holding = true
                    onHold()
                    while (true) {
                        val event = awaitPointerEvent()
                        val change = event.changes.firstOrNull { it.id == down.id } ?: break
                        change.consume()
                        if (!change.pressed) {
                            released = true
                            break
                        }
                        onSlide(origin() + change.position.y)
                    }
                }
            }
        } finally {
            if (holding) onRelease()
            interactions.tryEmit(if (released) PressInteraction.Release(press) else PressInteraction.Cancel(press))
        }
    }
}

@Composable
private fun AgentRow(
    r: JsonObject, previewed: Boolean, modifier: Modifier,
    onOpen: () -> Unit, onMenu: () -> Unit, onHold: () -> Unit, onSlide: (Float) -> Unit, onRelease: () -> Unit,
    onPrOpen: (String, Int?) -> Unit, onPrMenu: () -> Unit, onPrOthers: () -> Unit,
) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val self = r["self"].flag()
    val canOpen = r["canOpen"].flag(true)
    val marks = marksOf(r)
    val mark = r["mark"].text
    val markLabel = r["markLabel"].text
    val markInk = if (marks.needsYou || mark == "failed") c.failure else c.muted
    val git = r["git"].obj()
    val badge = r["badge"].obj()
    val meta = rowMeta(r)
    val flow = when (r["flow"].text) {
        "sending" -> "up"
        "receiving" -> "down"
        else -> null
    }
    var top by remember { mutableStateOf(0f) }
    val tap by rememberUpdatedState(onOpen)
    val hold by rememberUpdatedState(onHold)
    val slide by rememberUpdatedState(onSlide)
    val release by rememberUpdatedState(onRelease)
    val interactions = remember { MutableInteractionSource() }
    val pressed = remember(c.pressed) { PressedFill(c.pressed) }
    Row(
        modifier.fillMaxWidth().padding(horizontal = metrics.xs)
            .heightIn(min = metrics.threeLine.coerceAtLeast(metrics.touch))
            .clip(RoundedCornerShape(metrics.controlRadius))
            .background(if (self || previewed) c.selected else Color.Transparent)
            .padding(start = metrics.s),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(
            Modifier.weight(1f).heightIn(min = metrics.threeLine)
                .onGloballyPositioned { top = it.positionInRoot().y }
                .semantics(mergeDescendants = true) {
                    if (canOpen) onClick(label = "Open thread") { tap(); true }
                }
                .then(if (canOpen) Modifier.indication(interactions, pressed)
                    .holdToPreview(interactions, !self, { tap() }, { hold() }, { slide(it) }, { release() }) { top }
                    else Modifier)
                .padding(vertical = metrics.xs),
            verticalArrangement = Arrangement.Center,
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                UnseenSlot(marks.unseen)
                T(r["title"].str, if (marks.unseen) type.rowTitle else type.ui,
                    maxLines = 1, modifier = Modifier.weight(1f))
                if (self) {
                    Spacer(Modifier.width(metrics.xs))
                    T("self", type.small, c.muted, maxLines = 1)
                }
                if (r["readOnly"].flag()) {
                    Spacer(Modifier.width(metrics.xs))
                    DesignIcon("lock", c.muted, Modifier.semantics { contentDescription = "Read-only" })
                }
                if (flow != null) {
                    Spacer(Modifier.width(metrics.xs))
                    DesignIcon(flow, c.muted, Modifier.semantics { contentDescription = marks.transfer })
                }
                if (r["ultrafast"].flag() || r["fast"].flag()) {
                    val speed = if (r["ultrafast"].flag()) "Ultrafast" else "Fast"
                    Spacer(Modifier.width(metrics.xs))
                    DesignIcon("bolt", c["Hird$speed"], Modifier.semantics { contentDescription = speed })
                }
                if (markLabel != null) {
                    Spacer(Modifier.width(metrics.xs))
                    ListStateMark(mark, fast = r["fast"].flag(), ultrafast = r["ultrafast"].flag())
                    Spacer(Modifier.width(metrics.hair))
                    T(markLabel, type.small, markInk, maxLines = 1)
                }
                r["age"].text?.let {
                    Spacer(Modifier.width(metrics.xs))
                    T(it, type.small, c.muted, maxLines = 1)
                }
            }
            rowActivity(r).takeIf { it.isNotEmpty() }?.let {
                T(it, type.ui, c.muted, maxLines = 1, modifier = Modifier.padding(start = metrics.unreadDot + metrics.xs))
            }
            // Keep git, PR, provider, model and target reachable at the narrowest widths.
            if (git != null || badge != null || meta.isNotEmpty() || r["logo"].text != null) {
                Row(
                    Modifier.fillMaxWidth().padding(start = metrics.unreadDot + metrics.xs)
                        .horizontalScroll(rememberScrollState()),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    r["logo"].text?.let {
                        Logo(it, parseColor(r["logoColor"].text) ?: c.muted, size = metrics.icon)
                        Spacer(Modifier.width(metrics.xs))
                    }
                    git?.let {
                        it["branch"].text?.let { branch ->
                            DesignIcon("branch", c.muted)
                            Spacer(Modifier.width(metrics.xs))
                            T(branch, type.small, c.muted, maxLines = 1)
                        }
                        GitCounts(it)
                        if (it["added"] == null) it["changes"].text?.let { changes ->
                            Spacer(Modifier.width(metrics.xs))
                            T(changes, type.small, c.muted, maxLines = 1)
                        }
                        Spacer(Modifier.width(metrics.s))
                    }
                    badge?.let {
                        PrBadge(it, onPrOpen, onPrOthers, onPrMenu)
                        Spacer(Modifier.width(metrics.s))
                    }
                    if (meta.isNotEmpty()) T(meta, type.small, c.muted, maxLines = 1)
                }
            }
        }
        if (r["actions"].list.isNotEmpty()) ListIconAction("more-vertical", "Thread actions", onClick = onMenu)
        else Spacer(Modifier.width(metrics.touch))
    }
}
