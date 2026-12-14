package dev.hird.android.ui

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.toggleable
import androidx.compose.ui.semantics.Role
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import dev.hird.android.core.*
import kotlinx.serialization.json.JsonElement

internal typealias SendDesktop = (String, Any?) -> Unit

@Composable
internal fun TeamsObservation(d: JsonElement, send: SendDesktop) {
    val m = LocalMetrics.current
    val on = d["entry"]["observeTeams"].flag()
    Row(Modifier.fillMaxWidth().heightIn(min = m.touch).toggleable(on, role = Role.Switch) { enabled ->
        send("desktop.observeTeams", mapOf("id" to d["selected"], "stream" to d["stream"], "enabled" to enabled))
    }, verticalAlignment = Alignment.CenterVertically) {
        T(d["teamsLabel"].str, modifier = Modifier.weight(1f).padding(end = m.s))
        Switch(on, enabled = true)
    }
    T(d["teamsHelp"].str, color = LocalHird.current.muted)
    d["teamsStatus"].text?.let { T(it) }
}

@Composable
internal fun DesktopList(d: JsonElement, enabled: Boolean, send: SendDesktop, modifier: Modifier) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    val rows = d["rows"].objects
    LazyColumn(modifier.fillMaxWidth()) {
        d["error"].text?.let { item { T(it, color = c.failure, modifier = Modifier.padding(m.m)) } }
        if (rows.isEmpty()) item {
            T("No desktops found. Use + to add an address.", color = c.muted, modifier = Modifier.padding(m.m))
        }
        rows.groupBy { it["id"]["target"].str }.forEach { (_, group) ->
            item { T(group.first()["machine"].str, LocalType.current.small, c.muted, Modifier.padding(m.m)) }
            items(group, key = { it["id"].toString() }) { row ->
                Row(Modifier.fillMaxWidth().background(if (row["id"] == d["selected"]) c.selected else c.panel)
                    .clickable(enabled) { send("desktop.select", mapOf("id" to row["id"])) }
                    .heightIn(min = m.twoLine).padding(m.s), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.width(m.desktopStateSlot), contentAlignment = Alignment.Center) { ListStateMark(row["tone"].text) }
                    Column(Modifier.weight(1f)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            T(row["title"].str, modifier = Modifier.weight(1f), maxLines = 1)
                            T(row["status"].str, LocalType.current.small, c.muted)
                        }
                        T(row["detail"].str, LocalType.current.small, c.muted, maxLines = 2)
                    }
                }
            }
        }
    }
}

@Composable
internal fun DesktopField(label: String, value: String, password: Boolean = false, change: (String) -> Unit) {
    val c = LocalHird.current
    val m = LocalMetrics.current
    T(label, LocalType.current.small, c.muted)
    CompositionLocalProvider(androidx.compose.runtime.saveable.LocalSaveableStateRegistry provides null) {
        BasicTextField(value, change, Modifier.fillMaxWidth().background(c.input, RoundedCornerShape(m.controlRadius))
            .padding(m.m), textStyle = LocalType.current.ui.copy(color = c.text), singleLine = true,
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = if (password) KeyboardType.Password else KeyboardType.Text),
            visualTransformation = if (password) PasswordVisualTransformation() else VisualTransformation.None,
            cursorBrush = SolidColor(c.text))
    }
}

@Composable
internal fun DesktopCertificate(entry: JsonElement?) {
    // What a session was shown is what is decided; else what the probe read.
    val presented = entry["presented"]["sha256"].text != null
    val cert = if (presented) entry["presented"] else entry["probe"]["certificate"]
    val c = LocalHird.current
    entry["pinned"].text?.let {
        T("Pinned SHA-256", color = c.muted)
        T(it)
    }
    cert["sha256"].text?.let {
        if (entry["pinned"].text != null && !it.equals(entry["pinned"].text, ignoreCase = true)) {
            T(if (presented) "The server presented another certificate when signing in." else "The certificate has changed.", color = c.failure)
        }
        T("Presented SHA-256", color = c.muted)
        T(it)
        cert["name"].text?.let { name -> T(name) }
        cert["notAfter"].text?.let { expiry -> T("Expires $expiry", color = c.muted) }
    }
}

@Composable
internal fun Methods(d: JsonElement, answer: (Map<String, Any?>) -> Unit) {
    for (method in d["methods"].objects) {
        TextAction(method["label"].str) { answer(mapOf("kind" to "method", "method" to method["id"])) }
    }
}

@Composable
internal fun DesktopSignIn(d: JsonElement, send: SendDesktop, answer: (Map<String, Any?>) -> Unit) {
    val c = LocalHird.current
    val e = d["entry"]
    val m = LocalMetrics.current
    val id = d["selected"]
    val state = e["state"].str
    val targets = d["targets"].objects
    Column(Modifier.fillMaxSize().background(c.canvas).imePadding()) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconButton(YIcon.Back, "Desktops") { send("desktop.hide", null) }
            T(if (d["new"].flag()) "New desktop" else e["name"].text ?: id["host"].str, LocalType.current.title)
        }
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = m.l, vertical = m.s),
            verticalArrangement = Arrangement.spacedBy(m.s)) {
            d["error"].text?.let { T(it, color = c.failure) }
            if (d["new"].flag()) {
                var target by remember(targets) { mutableStateOf(targets.firstOrNull()?.get("id").text) }
                var address by remember { mutableStateOf("") }
                T(if (targets.isEmpty()) "Connect a target with remote desktop support first." else "Connect from", color = c.muted)
                targets.forEach { t ->
                    Row(Modifier.fillMaxWidth().clickable { target = t["id"].str }.heightIn(min = m.touch), verticalAlignment = Alignment.CenterVertically) {
                        T(t["name"].str, modifier = Modifier.weight(1f))
                        if (t["id"].str == target) Icon(YIcon.Check, c.text)
                    }
                }
                DesktopField("Address (host or host:port)", address) { address = it }
                PrimaryButton("Add desktop", target != null && address.isNotBlank()) {
                    send("desktop.add", mapOf("target" to target, "address" to address))
                }
            } else {
                T(listOfNotNull(targets.firstOrNull { it["id"] == id["target"] }?.get("name").text,
                    id["host"].str + ":" + id["port"].scalar).joinToString(" · "), color = c.muted)
                d["failure"].text?.let { T(it, color = c.failure) }
                e["failure"]["seenCertificate"].text?.let { T("Presented SHA-256  $it") }
                when {
                    d["stream"].long == null && d["error"].text == null -> T("Opening desktop…")
                    state == "needsCertificate" -> {
                        T("Trust this server?", LocalType.current.title)
                        DesktopCertificate(e)
                        val sha = e["presented"]["sha256"].text ?: e["probe"]["certificate"]["sha256"].text
                        fun trust(accept: Boolean) = answer(mapOf("kind" to "certificate", "sha256" to sha, "accept" to accept))
                        Row {
                            PrimaryButton("Accept", sha != null) { trust(true) }
                            TextAction("Reject") { trust(false) }
                        }
                    }
                    state == "needsPassword" -> {
                        var user by remember(e["userName"]) { mutableStateOf(e["userName"].str) }
                        // The password is never saveable and never enters view state.
                        var password by remember { mutableStateOf("") }
                        DesktopField("User name", user) { user = it }
                        DesktopField("Password", password, true) { password = it }
                        T("Your password is used once. Signing in may disconnect this account elsewhere.", color = c.muted)
                        PrimaryButton("Sign in", user.isNotBlank() && password.isNotEmpty()) {
                            answer(mapOf("kind" to "password", "userName" to user, "password" to password))
                            password = ""
                        }
                    }
                    state == "needsMethod" -> T("Choose how to sign in")
                    state == "needsEntra" -> {
                        T("Waiting for Microsoft Entra ID sign-in…")
                        e["entraUrl"].text?.takeIf { it.startsWith("https://") }?.let { url ->
                            val uri = LocalUriHandler.current
                            var redirect by remember { mutableStateOf("") }
                            TextAction("Open sign-in page") { uri.openUri(url) }
                            DesktopField("Final redirect address", redirect, true) { redirect = it }
                            PrimaryButton("Continue", redirect.isNotBlank()) {
                                answer(mapOf("kind" to "entraRedirect", "url" to redirect))
                                redirect = ""
                            }
                        }
                    }
                    state == "connecting" -> T("Connecting…")
                    else -> {
                        // The reason is often the failure itself, already shown above.
                        e["probe"]["reason"].text?.takeIf { it != d["failure"].text }?.let { T(it) }
                        PrimaryButton("Reconnect") { send("desktop.select", mapOf("id" to id)) }
                        if (e["saved"].flag()) TextAction("Forget address and certificate") {
                            send("desktop.remove", mapOf("id" to id))
                        }
                    }
                }
                if (d["stream"].long != null) TeamsObservation(d, send)
                DesktopAudioPreference(d, send)
                if (state == "needsMethod" || d["methods"].objects.size > 1 && state != "needsCertificate") Methods(d, answer)
                if (state in listOf("needsMethod","needsEntra","needsPassword","connecting")) {
                    TextAction("Cancel") { answer(mapOf("kind" to "cancel")) }
                }
            }
        }
    }
}
