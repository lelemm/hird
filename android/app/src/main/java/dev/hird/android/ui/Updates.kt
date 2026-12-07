package dev.hird.android.ui

import android.app.Activity
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import dev.hird.android.core.AppUpdates
import dev.hird.android.core.AppUpdates.State
import dev.hird.android.core.FrameJson
import dev.hird.android.core.NativeController
import dev.hird.android.core.UpdateCards
import dev.hird.android.core.UpdateCards.Card
import dev.hird.android.core.HirdRuntime
import dev.hird.android.core.BuildLabel
import dev.hird.android.core.LatestCheck
import dev.hird.android.core.Updates
import dev.hird.android.core.get
import dev.hird.android.core.text

/**
 * The update cards (docs/17-updates.md; the model is `core/UpdateCards.kt`): this phone to the
 * newest hub's build or a newer release, **Update HIRD on <pc>** for each older hub, and each
 * hub's `hirdd`s waiting for idle. They come from every saved hub, not only the one shown.
 */
@Composable
fun rememberUpdateCards(): List<Card> {
    val hubs = HirdRuntime.ordered.filter { it.hub != null }.map { UpdateCards.HubShell(it.key, it.name, it.store.view("shell")) }
    val own = AppUpdates.ownBuild?.toString()
    val latest = AppUpdates.latestBuild?.toString()
    val observed = UpdateCards.observations(hubs)
    // A frame from a hub means the controller library is loaded (on the frame thread): asking
    // the coordinator is then a pure, quick call (invariant 7), made only when its input changes.
    val loaded = latest != null || (hubs.any { it.shell != null } && NativeController.packaged())
    val offers = remember(own, observed, latest, loaded) {
        if (own == null || !loaded || !NativeController.available) null
        else runCatching { FrameJson.parseToJsonElement(NativeController.updateOffers(own, observed, latest)) }.getOrNull()
    }
    return UpdateCards.cards(offers, hubs)
}

/** Looks for a newer release once per process, when the first hub has answered (rule 4). */
@Composable
fun CheckLatestOnce() {
    val attached = HirdRuntime.ordered.any { it.hub != null && it.store.view("shell") != null }
    LaunchedEffect(attached) {
        if (attached && !latestAsked) { latestAsked = true; AppUpdates.checkLatest() }
    }
}

private var latestAsked = false
private var installWhenReady by mutableStateOf(false)

/**
 * The cards over the list and the update page, at the bottom. **Later** hides them until what
 * is offered changes; a download in progress or ready is never hidden.
 */
@Composable
fun UpdateCardsOverlay(modifier: Modifier = Modifier, visible: Boolean = true) {
    CheckLatestOnce()
    PhoneInstallOnReady()
    val cards = UpdateCards.overlayCards(rememberUpdateCards())
    val busy = AppUpdates.state !is State.Idle
    val signature = UpdateCards.signature(cards)
    var hidden by rememberSaveable { mutableStateOf<String?>(null) }
    if (!visible || cards.isEmpty() && !busy) return
    if (hidden == signature && !busy) return
    SettingsTypography {
        val c = LocalHird.current
        val metrics = LocalMetrics.current
        Column(modifier.fillMaxWidth().navigationBarsPadding().padding(metrics.m).heightIn(max = metrics.dp("settings", "updateOverlayMax", 460f))
            .clip(RoundedCornerShape(metrics.cardRadius)).background(c.raised)
            .verticalScroll(rememberScrollState()).padding(metrics.panelInset)) {
            UpdateCardList(cards, phoneCardAlways = busy)
            if (!busy) TextAction("Later", modifier = Modifier.padding(top = metrics.xs)) { hidden = signature }
        }
    }
}

/** Settings: Check for updates, then the same cards. */
@Composable
fun UpdatesRow(required: Boolean = false, inset: Dp = LocalMetrics.current.dp("settings", "navContentEdge", 20f)) {
    val c = LocalHird.current
    val type = LocalType.current
    val cards = rememberUpdateCards()
    val hasPhoneOffer = cards.any { it is Card.Phone } || AppUpdates.state is State.Found
    val hubs = HirdRuntime.ordered.filter { it.hub != null }
    val unknownHub = hubs.any { BuildLabel.parse(it.store.view("shell")["hub"]["build"].text)?.number == null }
    val latestCheck = AppUpdates.latestCheck
    val uri = LocalUriHandler.current
    val metrics = LocalMetrics.current
    Column(Modifier.fillMaxWidth().padding(horizontal = inset)) {
        Row(Modifier.fillMaxWidth().clickable {
            val ownBuild = AppUpdates.ownBuild?.number
            val hubBuild = AppUpdates.hubBuild?.number
            if (required && ownBuild != null && hubBuild != null && hubBuild > ownBuild && cards.none { it is Card.Phone }) {
                AppUpdates.check(forHub = true)
            } else AppUpdates.checkLatest()
        }.heightIn(min = metrics.twoLine)
            .padding(vertical = metrics.xs), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                T("Check for updates", type.ui)
                val builds = hubs.mapNotNull { rt -> rt.store.view("shell")["hub"]["build"].text?.let { if (hubs.size > 1) "${rt.name} $it" else "hub $it" } }
                T((listOf("This app ${AppUpdates.ownBuild ?: "?"}") + builds).joinToString(" · ")
                    + (AppUpdates.latestBuild?.let { " · latest $it" } ?: ""), type.small, c.muted)
            }
        }
        latestCheck.feedback(AppUpdates.ownBuild, hasPhoneOffer, unknownHub)?.let {
            T(it, type.small, if (latestCheck is LatestCheck.Failed) c.failure else c.muted)
        }
        if (latestCheck.showReleases(AppUpdates.ownBuild, hasPhoneOffer)) {
            TextAction("Open HIRD releases") {
                runCatching { uri.openUri("https://github.com/${Updates.REPO}/releases/latest") }
            }
        }
        if (cards.isNotEmpty() || AppUpdates.state !is State.Idle) {
            UpdateCardList(cards, phoneCardAlways = AppUpdates.state !is State.Idle)
        }
        Box(Modifier.height(12.dp))
    }
}

@Composable
private fun UpdateCardList(cards: List<Card>, phoneCardAlways: Boolean) {
    val type = LocalType.current
    val c = LocalHird.current
    val hubCount = HirdRuntime.ordered.count { it.hub != null }
    val phone = cards.filterIsInstance<Card.Phone>().firstOrNull()
    if (phone != null) PhoneCard(phone, hubCount)
    else if (phoneCardAlways) PhoneProgress(null)
    for (card in cards.filterIsInstance<Card.Hub>()) {
        val rt = HirdRuntime.running[card.key] ?: continue
        val drafts = remember(card.key) { mutableStateMapOf<String, String>() }
        Column(Modifier.fillMaxWidth().padding(top = 12.dp)) {
            if (card.offered) T("Update HIRD on ${card.name}", type.ui)
            val row = card.row
            // The hub controller's own row: the button with its confirmation, then each step
            // the hub reports, or the reason it refused (an unsupported host says why).
            if (row != null) SettingsRow(row, "pc.${card.key}.", drafts) { cmd, payload -> rt.controller.send(cmd, payload) }
            else T("${card.name} runs HIRD ${card.hubBuild ?: "?"}. The button appears once it has answered.", type.small, c.muted)
        }
    }
    val daemons = cards.filterIsInstance<Card.Daemon>()
    if (daemons.isNotEmpty()) Column(Modifier.fillMaxWidth().padding(top = 12.dp)) {
        for (d in daemons) DaemonRow(d, hubCount)
    }
}

@Composable
private fun PhoneCard(card: Card.Phone, hubCount: Int) {
    val type = LocalType.current
    val c = LocalHird.current
    Column(Modifier.fillMaxWidth()) {
        T(UpdateCards.phoneTitle(card), type.ui)
        T(UpdateCards.phoneDetail(card, AppUpdates.ownBuild, hubCount), type.small, c.muted, modifier = Modifier.padding(top = 2.dp))
        Box(Modifier.padding(top = 8.dp)) { PhoneProgress(card) }
    }
}

/** Keep the user's install request alive when Settings replaces the floating card. */
@Composable
private fun PhoneInstallOnReady() {
    val context = LocalContext.current
    val canInstall = rememberCanInstall()
    val state = AppUpdates.state
    LaunchedEffect(state, canInstall, installWhenReady) {
        if (installWhenReady && canInstall && state is State.Ready && context is Activity) {
            installWhenReady = false
            AppUpdates.install(context, state)
        }
    }
}

@Composable
private fun rememberCanInstall(): Boolean {
    val context = LocalContext.current
    val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
    var canInstall by remember(context) { mutableStateOf(AppUpdates.canInstall(context)) }
    DisposableEffect(context, lifecycle) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) canInstall = AppUpdates.canInstall(context)
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    return canInstall
}

/**
 * Downloading and installing this phone's build: one tap starts it. The installer opens by
 * itself when the APK is checked. The first time, Android's "Install unknown apps" setting
 * comes first: HIRD opens it, and once the user allows it and comes back, the installer opens.
 */
@Composable
private fun PhoneProgress(card: Card.Phone?) {
    val c = LocalHird.current
    val type = LocalType.current
    val context = LocalContext.current
    val canInstall = rememberCanInstall()
    val s = AppUpdates.state
    val start = { b: String -> installWhenReady = true; AppUpdates.downloadUpdate(context.applicationContext, b) }
    when (s) {
        State.Idle -> card?.let { PrimaryButton("Update") { start(it.build.toString()) } }
        is State.Checking -> T(s.what, type.ui, c.muted)
        is State.Found -> PrimaryButton("Download HIRD ${s.build} (${mb(s.apk.size)})") {
            installWhenReady = true; AppUpdates.download(context.applicationContext, s)
        }
        is State.None -> Column {
            T(s.message, type.ui, c.muted)
            card?.let { TextAction("Try again") { start(it.build.toString()) } }
        }
        is State.Downloading -> Column {
            T("Downloading HIRD ${s.build}… ${mb(s.done)}" + if (s.total > 0) " of ${mb(s.total)}" else "", type.ui)
            if (s.total > 0) Box(Modifier.fillMaxWidth().padding(top = 6.dp).height(6.dp).clip(RoundedCornerShape(3.dp)).background(c.rule)) {
                Box(Modifier.fillMaxWidth((s.done.toFloat() / s.total).coerceIn(0f, 1f)).height(6.dp).background(c.accent))
            }
        }
        is State.Ready -> Column {
            T("HIRD ${s.build} is downloaded and checked.", type.ui)
            if (!canInstall) {
                T("Android needs your permission once: allow HIRD under \"Install unknown apps\", then come back. The installer opens by itself.",
                    type.small, c.muted, modifier = Modifier.padding(top = 2.dp))
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(top = 6.dp)) {
                    PrimaryButton("Allow installing") { installWhenReady = true; (context as? Activity)?.let { AppUpdates.install(it, s) } }
                    TextAction("Later") { installWhenReady = false; AppUpdates.dismiss() }
                }
            } else Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(top = 6.dp)) {
                PrimaryButton("Install") { (context as? Activity)?.let { AppUpdates.install(it, s) } }
                TextAction("Later") { installWhenReady = false; AppUpdates.dismiss() }
            }
        }
        // Never retried by itself (invariant 10): the user decides.
        is State.Failed -> Column {
            T(s.message, type.ui, c.failure)
            Row(verticalAlignment = Alignment.CenterVertically) {
                card?.let { TextAction("Try again") { start(it.build.toString()) } }
                TextAction("Dismiss") { installWhenReady = false; AppUpdates.dismiss() }
            }
        }
    }
}

/** hirdd on a target waits for idle (rule 2); **Update now** asks first when agents are running. */
@Composable
private fun DaemonRow(d: Card.Daemon, hubCount: Int) {
    val c = LocalHird.current
    val type = LocalType.current
    var confirming by remember { mutableStateOf(false) }
    val send = { HirdRuntime.running[d.key]?.controller?.send("updates.daemonNow", mapOf("id" to d.id)); Unit }
    Row(Modifier.fillMaxWidth().padding(top = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        T((if (hubCount > 1) "${d.name}: " else "") + d.status.ifEmpty { "hirdd on ${d.target} will update when idle." },
            type.small, c.muted, modifier = Modifier.weight(1f))
        if (d.canUpdateNow) TextAction("Update now") { if (d.requiresConfirmation) confirming = true else send() }
    }
    // The controller's words (how many turns it interrupts); a fallback only for an older one.
    if (confirming) androidx.compose.material3.AlertDialog(onDismissRequest = { confirming = false }, containerColor = c.raised, tonalElevation = 0.dp,
        title = { T(d.confirm?.title ?: "Update hirdd on ${d.target} now?", type.heading) },
        text = { T(d.confirm?.text ?: "Turns running on ${d.target} are interrupted. Waiting updates it as soon as it is idle.", type.ui, c.muted) },
        confirmButton = { TextAction("Update now", color = c.failure) { confirming = false; send() } },
        dismissButton = { TextAction("Cancel") { confirming = false } })
}

private fun mb(bytes: Long): String = "%.1f MB".format(bytes / 1_048_576.0)
