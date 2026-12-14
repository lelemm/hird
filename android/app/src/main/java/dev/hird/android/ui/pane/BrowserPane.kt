package dev.hird.android.ui.pane

import android.widget.FrameLayout
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Checkbox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.viewinterop.AndroidView
import dev.hird.android.core.BrowserHost
import dev.hird.android.core.BrowserPlacement
import dev.hird.android.core.BrowserRoute
import dev.hird.android.core.HirdRuntime
import dev.hird.android.core.flag
import dev.hird.android.core.get
import dev.hird.android.core.objects
import dev.hird.android.core.str
import dev.hird.android.core.text
import dev.hird.android.ui.LocalMetrics
import dev.hird.android.ui.LocalType
import dev.hird.android.ui.LocalHird
import dev.hird.android.ui.T
import dev.hird.android.ui.TextAction
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun BrowserPane(browser: JsonElement?, tab: JsonObject, thread: String, id: Long, send: (String, Any?) -> Unit) {
    val colors = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    val keyboard = LocalSoftwareKeyboardController.current
    val focus = LocalFocusManager.current
    val url = tab["url"].str
    val loading = tab["loading"].flag()
    val host = browser["host"]
    val placement = BrowserPlacement(host["device"].text, host["here"].flag(), host["phoneAvailable"].flag(), host["pcAvailable"].flag())
    val demo = HirdRuntime.connection?.mode == "demo"
    val target = tab["target"] as? JsonObject
    val here = target != null || placement.here || (demo && host["device"].text == null)
    var editing by remember(thread, id) { mutableStateOf(false) }
    var address by remember(thread, id) { mutableStateOf(url) }
    var submitted by remember(thread, id) { mutableStateOf(false) }
    LaunchedEffect(url) {
        if (!editing || submitted) address = url
        submitted = false
    }

    fun navigate(to: String) {
        if (here && to.isNotBlank()) {
            submitted = true
            keyboard?.hide()
            // A new target tab can report about:blank before the requested page. End
            // editing on Go so the final URL and subsequent redirects reach the field.
            if (target != null) focus.clearFocus()
            send(if (target != null) "browser.targetNavigate" else "browser.navigate", mapOf("thread" to thread, "tab" to id, "data" to mapOf("url" to to)))
        }
    }
    fun history(action: String) {
        send(if (target != null) "browser.targetHistory" else "browser.history", mapOf("thread" to thread, "tab" to id, "history" to action))
    }

    if (tab["localHtml"].flag()) {
        Column(Modifier.fillMaxSize()) {
            Row(Modifier.fillMaxWidth().padding(horizontal = metrics.s), verticalAlignment = Alignment.CenterVertically) {
                T(url, type.ui, modifier = Modifier.weight(1f))
                BrowserButton(PaneGlyph.Reload, "Reload", true) { history("reload") }
            }
            FlowRow(Modifier.fillMaxWidth().padding(horizontal = metrics.s),
                horizontalArrangement = Arrangement.spacedBy(metrics.s), itemVerticalAlignment = Alignment.CenterVertically) {
                for (toggle in tab["htmlToggles"].objects) {
                    val checked = toggle["enabled"].flag()
                    val label = toggle["label"].str
                    val set = { enabled: Boolean ->
                        send("browser.htmlPermission", mapOf("thread" to thread, "tab" to id,
                            "data" to mapOf("permission" to toggle["action"].str, "enabled" to enabled)))
                    }
                    // One interactive row supplies both checkbox semantics and the HIRD pressed fill.
                    Row(Modifier.heightIn(min = metrics.touch).clip(RoundedCornerShape(metrics.controlRadius))
                        .toggleable(value = checked, role = Role.Checkbox, onValueChange = set)
                        .padding(horizontal = metrics.s), verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(metrics.s)) {
                        Checkbox(checked, onCheckedChange = null)
                        T(label, type.ui)
                    }
                }
            }
            tab["error"].text?.let { T(it, type.small, colors.failure, modifier = Modifier.padding(metrics.s)) }
            AndroidView(
                factory = ::FrameLayout,
                modifier = Modifier.fillMaxSize(),
                onReset = BrowserHost::detach,
                onRelease = BrowserHost::detach,
                update = { BrowserHost.attach(id, it) },
            )
        }
        return
    }

    Column(Modifier.fillMaxSize()) {
        var keyboardRequest by remember(thread, id) { mutableStateOf(0) }
        if (target == null) Row(Modifier.fillMaxWidth().padding(horizontal = metrics.s), verticalAlignment = Alignment.CenterVertically) {
            T(if (demo) "Browser on phone" else placement.label, type.small, colors.muted, modifier = Modifier.weight(1f))
            placement.switchTo?.let { device ->
                TextAction(if (device == "pc") "Use PC" else "Use this phone",
                    modifier = dev.hird.android.ui.LocalBrowserInput.current?.switchRegion() ?: Modifier, style = type.small) {
                    send("browser.hostSelect", mapOf("thread" to thread, "device" to device))
                }
            }
        }
        if (!here) return@Column

        val servers = browser["serverList"]
        val showExternal = target == null && BrowserRoute.forUrl(url) == BrowserRoute.Direct
        val navigation: @Composable () -> Unit = {
            BrowserButton(PaneGlyph.Back, "Back", target?.get("ready").flag(tab["back"].flag())) { history("back") }
            BrowserButton(PaneGlyph.Forward, "Forward", target?.get("ready").flag(tab["forward"].flag())) { history("forward") }
            BrowserButton(if (loading) PaneGlyph.Close else PaneGlyph.Reload, if (loading) "Stop loading" else "Reload", target?.get("ready").flag(url.isNotEmpty())) {
                history(if (loading) "stop" else "reload")
            }
        }
        val external: @Composable () -> Unit = {
            if (target != null) TextAction("Keyboard", target["ready"].flag(), style = type.small) { keyboardRequest++ }
            if (showExternal) BrowserButton(PaneGlyph.External, "Open in browser", true) {
                send("browser.external", mapOf("thread" to thread, "tab" to id))
            }
        }
        val addressField: @Composable (Modifier) -> Unit = { modifier ->
            BasicTextField(address, {
                    // A target tab's field asks the machine for suggestions while the user types (P737).
                    if (target != null && editing && it != address) {
                        send("browser.targetAddressEdit", mapOf("thread" to thread, "tab" to id, "data" to mapOf("text" to it)))
                    }
                    address = it
                }, singleLine = true, textStyle = type.ui.copy(color = colors.text),
                cursorBrush = SolidColor(colors.text),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
                keyboardActions = KeyboardActions(onGo = { navigate(address) }),
                modifier = modifier.heightIn(min = metrics.control).clip(RoundedCornerShape(metrics.controlRadius))
                    .background(colors.input).semantics { contentDescription = "Browser address" }
                    .onFocusChanged {
                        if (editing && !it.isFocused && target != null) send("browser.targetAddressDone", mapOf("thread" to thread, "tab" to id))
                        editing = it.isFocused
                    }.onPreviewKeyEvent {
                        if (it.type == KeyEventType.KeyDown && it.key == Key.Enter) { navigate(address); true } else false
                    },
                decorationBox = { field ->
                    Box(Modifier.padding(horizontal = metrics.s), contentAlignment = Alignment.CenterStart) {
                        if (address.isEmpty()) T(if (target != null) "URL" else servers["addressHint"].text ?: "URL or port", type.ui, colors.muted, maxLines = 1)
                        field()
                    }
                })
        }
        BoxWithConstraints(Modifier.fillMaxWidth().padding(horizontal = metrics.xs)) {
            val addressMinimum = metrics.dp("pane", "addressMin", 80f)
            val buttons = if (target != null) 5 else if (showExternal) 4 else 3
            if (maxWidth >= metrics.touch * buttons + addressMinimum) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    navigation()
                    addressField(Modifier.weight(1f))
                    external()
                }
            } else Column {
                addressField(Modifier.fillMaxWidth())
                FlowRow {
                    navigation()
                    external()
                }
            }
        }
        tab["error"].text?.let { T(it, type.small, colors.failure, modifier = Modifier.padding(metrics.s)) }
        if (target != null) {
            // The suggestions lie over the cast, so the page keeps its size while the user types.
            Box(Modifier.fillMaxSize()) {
                androidx.compose.runtime.key(thread, id) { TargetPane(target, thread, id, keyboardRequest, send) }
                val suggestions = target["suggestions"].objects
                if (editing && suggestions.isNotEmpty()) AddressSuggestions(suggestions) { navigate(it) }
            }
        } else if (url.isNotEmpty()) {
            AndroidView(
                factory = ::FrameLayout,
                modifier = Modifier.fillMaxSize().padding(top = metrics.xs),
                onReset = BrowserHost::detach,
                onRelease = BrowserHost::detach,
                update = { BrowserHost.attach(id, it) },
            )
        } else {
            val ports = servers["ports"].objects
            LazyColumn(Modifier.fillMaxSize().padding(horizontal = metrics.s)) {
                item {
                    val heading = servers["heading"].text
                    val status = browser["reason"].text ?: servers["error"].text ?: when {
                        servers["discovering"].flag() -> "Looking for listening ports…"
                        ports.isEmpty() -> servers["empty"].text
                        else -> null
                    }
                    heading?.let { T(it, type.heading, modifier = Modifier.padding(top = metrics.m)) }
                    status?.let { T(it, type.small, colors.muted, modifier = Modifier.padding(top = metrics.xs)) }
                    if (ports.isEmpty()) servers["start"].text?.let { T(it, type.small, colors.muted) }
                }
                items(ports, key = { it["anchor"].text ?: it["url"].str }) { port ->
                    Column(Modifier.fillMaxWidth().heightIn(min = metrics.twoLine).clip(RoundedCornerShape(metrics.controlRadius))
                        .clickable { navigate(port["url"].str) }.padding(horizontal = metrics.s, vertical = metrics.xs),
                        verticalArrangement = Arrangement.Center) {
                        T(port["title"].text ?: port["url"].str, type.ui)
                        port["detail"].text?.let { T(it, type.small, colors.muted) }
                    }
                }
            }

        }
    }
}

/** The rows under a target tab's address field (P737): the page's title, then its address. */
@Composable
private fun AddressSuggestions(rows: List<JsonObject>, open: (String) -> Unit) {
    val colors = LocalHird.current
    val type = LocalType.current
    val metrics = LocalMetrics.current
    Column(Modifier.fillMaxWidth().padding(horizontal = metrics.xs).clip(RoundedCornerShape(metrics.controlRadius))
        .background(colors.raised).semantics { contentDescription = "Address suggestions" }) {
        for (row in rows) {
            val url = row["url"].str
            Column(Modifier.fillMaxWidth().heightIn(min = metrics.twoLine).clickable { open(url) }
                .padding(horizontal = metrics.s, vertical = metrics.xs), verticalArrangement = Arrangement.Center) {
                T(row["title"].text?.takeIf { it.isNotBlank() } ?: url, type.ui, maxLines = 1)
                T(url, type.small, colors.muted, maxLines = 1)
            }
        }
    }
}

@Composable
private fun BrowserButton(icon: PaneGlyph, label: String, enabled: Boolean, click: () -> Unit) {
    val colors = LocalHird.current
    val metrics = LocalMetrics.current
    Box(Modifier.size(metrics.touch).clip(RoundedCornerShape(metrics.controlRadius)).clickable(enabled = enabled, onClick = click)
        .semantics { contentDescription = label }, contentAlignment = Alignment.Center) {
        PaneIcon(icon, if (enabled) colors.text else colors.unavailable, size = metrics.actionIcon)
    }
}
