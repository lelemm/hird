package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import dev.hird.android.core.HirdRuntime
import dev.hird.android.core.HubRuntime
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.list
import dev.hird.android.core.long
import dev.hird.android.core.obj
import dev.hird.android.core.objects
import dev.hird.android.core.str
import dev.hird.android.core.text
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.LocalContentColor
import kotlinx.serialization.json.JsonObject

/** Opens Updates (updates-gist); provided by the activity. */
val LocalOpenUpdates = staticCompositionLocalOf<() -> Unit> { {} }

/** One card of Updates: a thread of one hub, as that hub's `threadUpdates` view lists it. */
class UpdateCard(val hub: HubRuntime, val item: JsonObject) {
    val id: String get() = key(hub, item["id"].str)
    val threadId: String get() = item["id"].str
    val waiting: Boolean get() = item["requests"].list.isNotEmpty()
    val updatedAt: Long get() = item["updatedAt"].long ?: 0L

    companion object {
        fun key(hub: HubRuntime, threadId: String) = hub.key + "\u0000" + threadId
    }
}

/**
 * Every hub's cards in one queue (updates-gist): those waiting for the user first, then the most
 * recent, whatever hub they come from. Reads each hub's live view, so it recomposes with them.
 */
fun updateCards(): List<UpdateCard> = HirdRuntime.ordered
    .filter { it.store.stopped == null }
    .flatMap { hub -> hub.store.view("threadUpdates")["items"].objects.map { UpdateCard(hub, it) } }
    .sortedWith(compareByDescending<UpdateCard> { it.waiting }.thenByDescending { it.updatedAt })

/** The thread-list control that opens Updates, with how many cards wait in every hub. */
@Composable
fun UpdatesButton(enabled: Boolean) {
    val count = updateCards().size
    val open = LocalOpenUpdates.current
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val label = if (count > 0) "Updates · $count" else "Updates"
    Row(
        Modifier.heightIn(min = metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
            .clickable(enabled = enabled, onClickLabel = "Open Updates") { open() }
            .semantics { contentDescription = label }
            .padding(horizontal = metrics.s),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(YIcon.Updates, if (count > 0) c.text else c.muted, size = metrics.actionIcon)
        Spacer(Modifier.width(metrics.xs))
        T("Updates", type.ui, if (count > 0) c.text else c.muted, maxLines = 1)
        if (count > 0) {
            Spacer(Modifier.width(metrics.xs))
            Box(Modifier.clip(RoundedCornerShape(50)).background(c.unread).padding(horizontal = metrics.badgePadX, vertical = metrics.badgePadY)) {
                T(count.toString(), type.small, c.onAccent, maxLines = 1, weight = FontWeight.Bold)
            }
        }
    }
}

/**
 * Updates (updates-gist): one thread at a time from every hub, like a feed of cards. The top bar
 * closes it, steps back to the previous card and says how many are left; the card is drawn in
 * its own hub's theme; **Keep unread** moves on, **Mark as read** clears the thread's unread mark
 * and moves on.
 */
@Composable
fun ThreadUpdatesScreen(onClose: () -> Unit, onOpen: (HubRuntime, String, String?) -> Unit) {
    DisposableEffect(Unit) {
        HirdRuntime.watchUpdates(true)
        onDispose { HirdRuntime.watchUpdates(false) }
    }
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val live = updateCards()
    // The session's queue: the cards when Updates opened, then any that arrive. A card read or
    // answered elsewhere keeps its place (its last copy) so Previous still finds it.
    val queue = remember { mutableStateListOf<String>() }
    val last = remember { mutableStateMapOf<String, UpdateCard>() }
    var index by remember { mutableIntStateOf(0) }
    LaunchedEffect(live.map { it.id }) {
        for (card in live) {
            last[card.id] = card
            if (card.id !in queue) queue += card.id
        }
    }
    val liveById = live.associateBy { it.id }
    val currentId = queue.getOrNull(index)
    val card = currentId?.let { liveById[it] ?: last[it] }
    val remaining = (queue.size - index).coerceAtLeast(0)

    Column(Modifier.fillMaxSize().background(c.canvas).statusBarsPadding().navigationBarsPadding()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
            IconButton(YIcon.Close, "Close Updates", onClick = onClose)
            T("Updates", type.title, c.text, maxLines = 1, modifier = Modifier.padding(start = metrics.xs))
            Spacer(Modifier.weight(1f))
            T(if (remaining == 1) "1 left" else "$remaining left", type.ui, c.muted, maxLines = 1,
                modifier = Modifier.semantics { contentDescription = "$remaining updates left" })
            IconButton(YIcon.Back, "Previous update", enabled = index > 0) { index = (index - 1).coerceAtLeast(0) }
        }
        Box(Modifier.fillMaxWidth().height(metrics.rule).background(c.rule))
        if (card == null) {
            Column(Modifier.fillMaxWidth().weight(1f).padding(metrics.panelInset), verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
                Icon(YIcon.Check, c.success, size = metrics.xxl)
                Spacer(Modifier.height(metrics.m))
                T("You're all caught up", type.title, c.text)
                Spacer(Modifier.height(metrics.xs))
                T("No unread threads and nothing waiting for you, on any hub.", type.ui, c.muted)
                Spacer(Modifier.height(metrics.l))
                if (index > 0) TextAction("Previous", onClick = { index -= 1 })
                PrimaryButton("Close", onClick = onClose)
            }
            return@Column
        }
        Box(Modifier.fillMaxWidth().weight(1f)) {
            HubColors(card.hub) {
                // A card that left every hub's list (read here or elsewhere) is shown as read.
                UpdateCardView(card, liveById[card.id]?.item?.get("unseen").flag(), Modifier.fillMaxSize(), onOpen)
            }
        }
        Box(Modifier.fillMaxWidth().height(metrics.rule).background(c.rule))
        Row(Modifier.fillMaxWidth().padding(horizontal = metrics.panelInset, vertical = metrics.s), verticalAlignment = Alignment.CenterVertically) {
            TextAction("Keep unread", onClick = { index += 1 })
            Spacer(Modifier.weight(1f))
            // A thread that is only waiting (already read) has nothing to mark: Next moves on.
            val unread = liveById[card.id]?.item?.get("unseen").flag()
            PrimaryButton(if (unread) "Mark as read" else "Next") {
                if (unread) card.hub.controller.send("threadUpdates.markRead", mapOf("threadId" to card.threadId))
                index += 1
            }
        }
    }
}

/** Draws [content] in [hub]'s own theme: each hub has its own (P405). */
@Composable
private fun HubColors(hub: HubRuntime, content: @Composable () -> Unit) {
    val shell = hub.store.view("shell")
    val theme = shell["theme"].text
    val palette = shell["palette"].obj ?: shell["customPalette"].obj.takeIf { theme == "custom" }
    val dark = isSystemInDarkTheme()
    val colors = remember(theme, palette, dark) { HirdColors.of(theme, palette, dark) }
    CompositionLocalProvider(LocalHird provides colors, LocalContentColor provides colors.text, content = content)
}

@Composable
private fun UpdateCardView(card: UpdateCard, unread: Boolean, modifier: Modifier, onOpen: (HubRuntime, String, String?) -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val item = card.item
    val gist = item["gist"].obj
    val skew = card.hub.store.view("threadUpdates")["clockSkew"].long ?: 0L
    Column(modifier.background(c.canvas).verticalScroll(rememberScrollState()).padding(metrics.panelInset)) {
        Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(metrics.cardRadius)).background(c.card)
            .border(metrics.rule, c.rule, RoundedCornerShape(metrics.cardRadius)).padding(metrics.l)) {
            // The thread: its state, title, and where it is.
            Row(verticalAlignment = Alignment.CenterVertically) {
                StateMark(item["tone"].text)
                Spacer(Modifier.width(metrics.s))
                T(item["status"].str, type.small, c.tone(item["tone"].text, c.muted), maxLines = 1)
                if (unread) {
                    Spacer(Modifier.width(metrics.s))
                    Box(Modifier.clip(RoundedCornerShape(50)).background(c.unread).padding(horizontal = metrics.badgePadX, vertical = metrics.badgePadY)) {
                        T("Unread", type.small, c.onAccent, maxLines = 1)
                    }
                }
                Spacer(Modifier.weight(1f))
                T(age(item["updatedAt"].long, skew), type.small, c.muted, maxLines = 1)
            }
            Spacer(Modifier.height(metrics.s))
            T(item["title"].str, type.title, c.text, maxLines = 3)
            Spacer(Modifier.height(metrics.xs))
            val place = listOfNotNull(
                card.hub.name.takeIf { HirdRuntime.ordered.size > 1 }, item["target"].text, item["project"].text, item["branch"].text,
            ).joinToString(" · ")
            if (place.isNotEmpty()) T(place, type.small, c.muted, maxLines = 2)
            val who = listOfNotNull(item["providerName"].text, item["model"].text, item["detail"].text).joinToString(" · ")
            if (who.isNotEmpty()) T(who, type.small, c.muted, maxLines = 2)

            Spacer(Modifier.height(metrics.m))
            Box(Modifier.fillMaxWidth().height(metrics.rule).background(c.rule))
            Spacer(Modifier.height(metrics.m))
            // The agent's gist of its turn: the five W's it gave, in order.
            if (gist != null) {
                for ((key, label) in W_LABELS) {
                    val value = gist[key].text ?: continue
                    GistLine(label, value)
                }
                gist["at"].long?.let { T("Gist from the agent · ${age(it, skew)}", type.small, c.muted, modifier = Modifier.padding(top = metrics.xs)) }
            } else {
                T("The agent left no gist for its last turn.", type.small, c.muted)
                item["preview"].text?.takeIf { it.isNotBlank() }?.let {
                    Spacer(Modifier.height(metrics.xs))
                    T(it, type.ui, c.text, maxLines = 6)
                }
            }
        }

        // Questions: the ones asked in plain text, then the pending requests (question tools,
        // approvals, forms) as cards of their own.
        val asked = gist?.get("questions").list.mapNotNull { it.text }
        val requests = item["requests"].objects
        if (asked.isNotEmpty() || requests.isNotEmpty()) {
            Spacer(Modifier.height(metrics.l))
            T("Needs your answer", type.ui, c.text, weight = FontWeight.SemiBold)
        }
        for (q in asked) {
            Spacer(Modifier.height(metrics.s))
            QuestionCard("Question", q) {
                TextAction("Reply", color = c.accent) { onOpen(card.hub, card.threadId, null) }
            }
        }
        val revision = card.hub.store.view("threadUpdates")["revision"].long
        for (r in requests) {
            Spacer(Modifier.height(metrics.s))
            QuestionCard(r["kind"].str, r["title"].str) {
                if (r["decisions"].flag() && revision != null) {
                    TextAction("Deny", color = c.failure) {
                        card.hub.controller.send("shell.requestAction", mapOf("threadId" to card.threadId, "requestId" to r["requestId"].str, "decision" to "deny", "revision" to revision))
                    }
                    PrimaryButton("Allow once") {
                        card.hub.controller.send("shell.requestAction", mapOf("threadId" to card.threadId, "requestId" to r["requestId"].str, "decision" to "allow", "revision" to revision))
                    }
                } else {
                    PrimaryButton("Answer") { onOpen(card.hub, card.threadId, r["requestId"].str) }
                }
            }
        }
        Spacer(Modifier.height(metrics.m))
        TextAction("Open thread", color = c.accent) { onOpen(card.hub, card.threadId, null) }
    }
}

private val W_LABELS = listOf("what" to "WHAT", "why" to "WHY", "who" to "WHO", "when" to "WHEN", "where" to "WHERE")

@Composable
private fun GistLine(label: String, value: String) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    Row(Modifier.fillMaxWidth().padding(vertical = metrics.xs)) {
        T(label, type.small, c.muted, weight = FontWeight.Bold, maxLines = 1, modifier = Modifier.width(metrics.updatesLabel))
        T(value, type.ui, c.text, modifier = Modifier.weight(1f))
    }
}

@Composable
private fun QuestionCard(kind: String, text: String, actions: @Composable () -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(metrics.cardRadius)).background(c.raised)
        .border(metrics.rule, c.rule, RoundedCornerShape(metrics.cardRadius)).padding(metrics.m)) {
        T(kind, type.small, c.muted, weight = FontWeight.Bold, maxLines = 1)
        Spacer(Modifier.height(metrics.xs))
        T(text, type.ui, c.text)
        Spacer(Modifier.height(metrics.s))
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(metrics.s, Alignment.End), verticalAlignment = Alignment.CenterVertically) {
            actions()
        }
    }
}

/** "now", "5m", "3h", "2d" since [seconds] (Unix, on the hub's clock: [skew] from the phone's). */
private fun age(seconds: Long?, skew: Long): String {
    seconds ?: return ""
    val d = (System.currentTimeMillis() / 1000 + skew - seconds).coerceAtLeast(0)
    return when {
        d < 60 -> "now"
        d < 3600 -> "${d / 60}m"
        d < 86_400 -> "${d / 3600}h"
        else -> "${d / 86_400}d"
    }
}
