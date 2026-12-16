package dev.hird.android.ui

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.hird.android.core.Connection
import dev.hird.android.core.HubAddressBackup
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * The first launch, and Add a hub (P404): the hub to attach to over Tailscale, with an optional
 * label, or (first launch only) the demo. The Android equivalent of choosing the window's attach
 * target; no pairing (P373). [onHubs] goes back to the saved hubs after leaving the demo.
 */
@Composable
fun ConnectScreen(prefill: String?, adding: Boolean, onConnect: (address: String, label: String?) -> Unit,
                  onDemo: (() -> Unit)? = null, onHubs: (() -> Unit)? = null, onCancel: (() -> Unit)? = null,
                  onImport: ((HubAddressBackup.Preview) -> Boolean)? = null) {
    val c = LocalHird.current
    val type = LocalType.current
    var host by rememberSaveable { mutableStateOf(prefill?.removeSuffix(":${Connection.DEFAULT_PORT}") ?: "") }
    var label by rememberSaveable { mutableStateOf("") }
    val address = Connection.normalize(host)
    val connect = { address?.let { onConnect(it, label.trim().ifEmpty { null }) }; Unit }
    if (onCancel != null) androidx.activity.compose.BackHandler(onBack = onCancel)
    Column(Modifier.fillMaxSize().background(c.canvas).statusBarsPadding().navigationBarsPadding().imePadding().verticalScroll(rememberScrollState()).padding(24.dp),
        horizontalAlignment = Alignment.Start) {
        Spacer(Modifier.height(32.dp))
        T("HIRD", type.title.copy(fontSize = 28.sp), weight = FontWeight.Bold)
        Spacer(Modifier.height(24.dp))
        T(if (adding) "Add a hub" else "Connect to your HIRD hub", type.title.copy(fontSize = 20.sp))
        Spacer(Modifier.height(8.dp))
        T("Turn on Settings → Android on the PC first. The phone must be on the same Tailscale account." +
            if (adding) " Every hub you add stays attached; the badge beside HIRD switches between them." else "",
            type.ui.copy(fontSize = 15.sp), c.muted)
        if (onImport != null) {
            Spacer(Modifier.height(16.dp))
            T("Coming from YAAC?", type.heading)
            T("HIRD is a separate app. Your old phone settings and drafts are not copied. Set up or restore your HIRD hub on its computer first, then enter that hub's Tailscale address below. Conversations are stored on the hub and targets, not moved by this phone.", type.ui, c.muted)
        }
        Spacer(Modifier.height(20.dp))
        T("Hub", type.small, c.muted)
        Spacer(Modifier.height(4.dp))
        Field(host, { host = it }, "my-pc or 100.x.y.z", mono = true, uri = true, onGo = connect)
        Spacer(Modifier.height(4.dp))
        T(when {
            host.isBlank() -> "The Tailscale name (MagicDNS) or 100.x address of the PC. Port ${Connection.DEFAULT_PORT} unless you add :port."
            address == null -> "That is not a host or host:port."
            else -> "Connects to $address"
        }, type.small, if (host.isNotBlank() && address == null) c.failure else c.muted)
        if (adding) {
            Spacer(Modifier.height(16.dp))
            T("Label (optional)", type.small, c.muted)
            Spacer(Modifier.height(4.dp))
            Field(label, { label = it }, "Shown instead of the PC's name", mono = false, uri = false, onGo = connect)
        }
        Spacer(Modifier.height(20.dp))
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            PrimaryButton(if (adding) "Add" else "Connect", enabled = address != null, onClick = connect)
            onDemo?.let { TextAction("Try the demo", onClick = it) }
            onHubs?.let { TextAction("Use my hubs", onClick = it) }
            onCancel?.let { TextAction("Cancel", onClick = it) }
        }
        if (onImport != null) {
            Spacer(Modifier.height(20.dp))
            ImportHubAddresses(onImport)
        }
        BatteryGuidance(inset = LocalMetrics.current.zero)
    }
}

@Composable
private fun ImportHubAddresses(onImport: (HubAddressBackup.Preview) -> Boolean) {
    val c = LocalHird.current
    val type = LocalType.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var preview by remember { mutableStateOf<HubAddressBackup.Preview?>(null) }
    var error by rememberSaveable { mutableStateOf<String?>(null) }
    var reading by remember { mutableStateOf(false) }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            preview = null
            error = null
            reading = true
            scope.launch {
                val result = withContext(Dispatchers.IO) {
                    runCatching {
                        context.contentResolver.openInputStream(uri)?.use(HubAddressBackup::read)
                            ?: throw IllegalArgumentException("Could not open the backup.")
                    }
                }
                reading = false
                result.onSuccess { preview = it }
                    .onFailure { error = "Could not import hub addresses. " +
                        (if (it is IllegalArgumentException && it !is kotlinx.serialization.SerializationException)
                            it.message.orEmpty() else "Choose a readable YAAC or HIRD hubs.json file.") }
            }
        }
    }
    T("Have a saved hubs.json file?", type.heading)
    T("Import only saved addresses and labels from a YAAC or HIRD backup you trust. No passwords, hub data or phone drafts are imported. Addresses must point to your HIRD hub(s).", type.ui, c.muted)
    if (reading) T("Reading backup…", type.small, c.muted)
    else if (preview == null) TextAction("Choose hubs.json…") { picker.launch(arrayOf("application/json", "text/plain", "application/octet-stream")) }
    error?.let { T(it, type.small, c.failure) }
    preview?.let { pending ->
        Spacer(Modifier.height(8.dp))
        T("Review addresses before connecting", type.heading)
        pending.list.hubs.forEach { h ->
            T(h.label?.let { "$it · ${h.address}" } ?: h.address, type.ui)
        }
        if (pending.skipped > 0) T("${pending.skipped} entries without usable addresses or duplicates were skipped.", type.small, c.muted)
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            PrimaryButton("Import and connect") {
                if (!onImport(pending)) {
                    preview = null
                    error = "Setup has already changed. Use your saved hubs instead."
                }
            }
            TextAction("Cancel") { preview = null }
        }
    }
}

@Composable
private fun Field(value: String, onChange: (String) -> Unit, hint: String, mono: Boolean, uri: Boolean, onGo: () -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(6.dp)
    Column(Modifier.fillMaxWidth().widthIn(max = 520.dp).clip(shape).background(c.input).then(if (focused) Modifier.border(2.dp, c.focus, shape) else Modifier).padding(14.dp)) {
        if (value.isEmpty()) T(hint, type.ui.copy(fontSize = 16.sp), c.muted)
        BasicTextField(value, onChange, singleLine = true, interactionSource = interaction,
            textStyle = (if (mono) type.mono else type.ui).copy(fontSize = 16.sp, color = c.text), cursorBrush = SolidColor(c.text),
            keyboardOptions = KeyboardOptions(keyboardType = if (uri) KeyboardType.Uri else KeyboardType.Text, imeAction = ImeAction.Go, autoCorrectEnabled = false),
            keyboardActions = KeyboardActions(onGo = { onGo() }), modifier = Modifier.fillMaxWidth())
    }
}

/** The attach ended: the controller's reason, Retry, and Hubs… (P404). */
@Composable
fun ConnectionFailed(connection: Connection?, error: String, onRetry: () -> Unit, onChange: () -> Unit) {
    val c = LocalHird.current
    val type = LocalType.current
    Column(Modifier.fillMaxSize().background(c.canvas).statusBarsPadding().navigationBarsPadding().verticalScroll(rememberScrollState()).padding(24.dp)) {
        Spacer(Modifier.height(32.dp))
        T("HIRD", type.title.copy(fontSize = 28.sp), weight = FontWeight.Bold)
        Spacer(Modifier.height(24.dp))
        T(if (connection?.mode == "hub") "Could not stay connected to ${connection.hub}" else "The demo stopped", type.title.copy(fontSize = 20.sp))
        Spacer(Modifier.height(8.dp))
        T(error.ifEmpty { "The connection ended." }, type.ui.copy(fontSize = 15.sp), c.failure)
        Spacer(Modifier.height(20.dp))
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            PrimaryButton("Retry", onClick = onRetry)
            TextAction("Hubs…", onClick = onChange)
        }
    }
}
