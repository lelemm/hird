package dev.hird.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.unit.Dp
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.DisableSelection
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.list
import dev.hird.android.core.long
import dev.hird.android.core.obj
import dev.hird.android.core.objects
import dev.hird.android.core.str
import dev.hird.android.core.text
import dev.hird.android.ui.transcript.PublicRow
import kotlinx.serialization.json.JsonElement

private fun noticeIcon(tone: String?): String = when (tone) {
    "warning" -> "warning"
    "error", "failed", "failure" -> "error"
    "success", "done" -> "check"
    else -> "info"
}

/** An unboxed transcript notice using the same semantic marks as window banners. */
@Composable
internal fun NoticeLine(
    text: String,
    tone: String?,
    modifier: Modifier = Modifier,
    icon: String? = null,
) {
    val c = LocalHird.current
    Row(modifier, horizontalArrangement = Arrangement.spacedBy(LocalMetrics.current.s)) {
        DesignIcon(icon ?: noticeIcon(tone), c.tone(tone, c.muted))
        T(text, LocalType.current.small, c.muted)
    }
}

/** Persistent notices have the same layout regardless of which controller view owns them. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun NoticeBanner(
    text: String,
    modifier: Modifier = Modifier,
    tone: String? = null,
    icon: String? = null,
    caption: String? = null,
    actions: List<ActionItem> = emptyList(),
    onAction: (ActionItem) -> Unit = {},
) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val type = LocalType.current
    var menu by remember { mutableStateOf<ActionItem?>(null) }
    Column(
        modifier.fillMaxWidth().clip(RoundedCornerShape(m.cardRadius)).background(c.raised)
            .padding(horizontal = m.m, vertical = m.s),
        verticalArrangement = Arrangement.spacedBy(m.xs),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(m.s)) {
            DesignIcon(icon ?: noticeIcon(tone), c.tone(tone, c.muted))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(m.xs)) {
                T(text, type.ui)
                caption?.takeIf(String::isNotBlank)?.let { T(it, type.small, c.muted) }
            }
        }
        if (actions.isNotEmpty()) DisableSelection {
            val primary = actions.indexOfFirst { it.primary }
            FlowRow(horizontalArrangement = Arrangement.spacedBy(m.xs)) {
                for ((index, action) in actions.withIndex()) {
                    Column {
                        CardAction(action.label, action.enabled, primary = index == primary) {
                            if (action.children.isNotEmpty()) menu = action else onAction(action)
                        }
                        action.detail?.takeUnless { it == caption }?.let { T(it, type.small, c.muted) }
                    }
                }
            }
        }
    }
    menu?.let { ActionSheet(it.label, it.children, { menu = null }, onPick = onAction) }
}

/** The drawn control stays compact while the enclosing button provides the full touch target. */
@Composable
internal fun CardAction(
    label: String,
    enabled: Boolean,
    modifier: Modifier = Modifier,
    primary: Boolean = false,
    fullWidth: Boolean = false,
    onClick: () -> Unit,
) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val shape = RoundedCornerShape(m.controlRadius)
    val interaction = remember { MutableInteractionSource() }
    val ink = if (primary) c.onAccent else if (enabled) c.text else c.unavailable
    val width = if (fullWidth) Modifier.fillMaxWidth() else Modifier
    Box(
        modifier.then(width).heightIn(min = m.touch).clickable(
            interactionSource = interaction, indication = null, enabled = enabled, role = Role.Button, onClick = onClick,
        ),
        contentAlignment = Alignment.Center,
    ) {
        Box(width.heightIn(min = m.control).clip(shape)
            .then(if (primary) Modifier.background(c.accent.copy(alpha = if (enabled) 1f else 0.55f)) else Modifier)
            .indication(interaction, PressedFill(if (primary) c.accentPressed else c.pressed))
            .padding(horizontal = m.m, vertical = m.xs),
            contentAlignment = Alignment.Center,
        ) {
            T(label, LocalType.current.ui, ink)
        }
    }
}

@Composable
internal fun ThreadConditionNotices(shell: JsonElement?, send: (String, Any?) -> Unit) {
    for (notice in shell["banners"].objects) {
        NoticeBanner(notice["label"].str, Modifier.noticeSpacing(), tone = notice["tone"].text
            ?: "error".takeIf { notice["failed"].flag() }, icon = notice["icon"].text,
            caption = notice["detail"].text, actions = ActionItem.list(notice["actions"])) { action ->
            send("header.action", mapOf("id" to action.id, "threadId" to shell["threadId"].str))
        }
    }
}

@Composable
internal fun WindowNotices(shell: JsonElement?, send: (String, Any?) -> Unit, includeComposerTarget: Boolean = true) {
    val startup = dev.hird.android.core.StartupFrame.from(shell)
    fun offered(actions: List<ActionItem>) = if (startup.readOnly) actions.map { it.copy(enabled = false) } else actions
    androidx.compose.runtime.key(startup) {
        for (notice in shell["stoppedWsl"].objects) {
            if (!includeComposerTarget && notice["inComposer"].flag()) continue
            val id = notice["id"].text ?: continue
            val start = notice["start"].text ?: "Start it"
            NoticeBanner(notice["label"].str, Modifier.noticeSpacing(), tone = "warning",
                actions = offered(listOf(localNoticeAction(id, start, primary = true)))) {
                send("shell.startWsl", mapOf("id" to id))
            }
        }
        if (shell["publicNotices"] != null) {
            for (notice in shell["publicNotices"].list) {
                val model = PublicRow.read(notice)
                val caption = listOfNotNull(model.state?.takeIf(String::isNotBlank),
                    "This item needs a newer HIRD.".takeIf { model.incompatible && it != model.summary },
                    model.limitation).joinToString("\n")
                NoticeBanner(model.summary, Modifier.noticeSpacing(), model.tone, notice["icon"].text, caption, offered(model.actions)) { action ->
                    send("shell.noticeAction", mapOf("id" to model.id, "action" to action.id))
                }
            }
        } else {
            shell["status"]["text"].text?.let { message ->
                val id = shell["status"]["id"].long
                NoticeBanner(message, Modifier.noticeSpacing(), shell["status"]["tone"].text,
                    actions = offered(id?.let { listOf(localNoticeAction(it.toString(), dismissNoticeLabel(shell))) }.orEmpty())) {
                    send("shell.dismissStatus", mapOf("id" to id))
                }
            }
        }
    }
}

@Composable
internal fun ComposerNotices(composer: JsonElement?, send: (String, Any?) -> Unit) {
    for (notice in composer["notices"].objects) ComposerNotice(composer, notice, send)
}

@Composable
internal fun ComposerStatusNotice(composer: JsonElement?, send: (String, Any?) -> Unit) {
    composer["status"].obj?.let { ComposerNotice(composer, it, send) }
}

@Composable
private fun ComposerNotice(composer: JsonElement?, notice: JsonElement, send: (String, Any?) -> Unit) {
    NoticeBanner(notice["text"].str, Modifier.padding(vertical = LocalMetrics.current.hair),
        tone = notice["tone"].text ?: "error".takeIf { notice["error"].flag() }, icon = notice["icon"].text,
        caption = notice["detail"].text, actions = ActionItem.list(notice["actions"])) { action ->
        send("composer.action", mapOf("key" to composer["key"].str, "id" to action.id))
    }
}

@Composable
internal fun SidebarNotice(sidebar: JsonElement?, send: (String, Any?) -> Unit) {
    val notice = sidebar["notice"].obj ?: return
    NoticeBanner(notice["label"].str, Modifier.noticeSpacing(), tone = notice["tone"].text,
        icon = notice["icon"].text, caption = notice["detail"].text, actions = ActionItem.list(notice["actions"])) { action ->
        send("sidebar.action", mapOf("action" to action.id, "ids" to emptyList<String>()))
    }
}

@Composable
internal fun ScrollableNotices(maxHeight: Dp, content: @Composable () -> Unit) {
    Column(Modifier.fillMaxWidth().heightIn(max = maxHeight).verticalScroll(rememberScrollState())) {
        content()
    }
}

@Composable
internal fun Modifier.noticeSpacing(): Modifier {
    val m = LocalMetrics.current
    return padding(horizontal = m.m, vertical = m.xs)
}

internal fun dismissNoticeLabel(shell: JsonElement?): String = shell["dismissStatusLabel"].text ?: "Dismiss notice"

internal fun localNoticeAction(id: String, label: String, primary: Boolean = false): ActionItem =
    ActionItem(id, label, true, null, false, null, emptyList(), primary)
