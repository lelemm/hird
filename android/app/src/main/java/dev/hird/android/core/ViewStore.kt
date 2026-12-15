package dev.hird.android.core

import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * One-shot effects a frame carries beside its views.
 */
sealed interface FrameEffect {
    data class Copy(val text: String) : FrameEffect
    data class Error(val text: String) : FrameEffect
    data class Window(val command: String) : FrameEffect
    data class FilesDocument(val frame: JsonObject) : FrameEffect
    data class Terminal(val frame: JsonObject) : FrameEffect
    data class ImageViewer(val frame: JsonObject) : FrameEffect
    data class FilesChange(val frame: JsonObject) : FrameEffect
    data class PasteConfirm(val frame: JsonObject) : FrameEffect
    /** `terminalReadPaste` {tab, panel}: the shell's paste key; read the clipboard and send `terminal.paste`. */
    data class ReadPaste(val frame: JsonObject) : FrameEffect
    /** `terminalNotice`: a quiet notice ("Copied by the terminal"). */
    data class TerminalNotice(val text: String) : FrameEffect
}

/**
 * The views the controller has sent, after applying frame updates:
 *
 * - each key under `views` replaces that whole view (`shell`, `sidebar`, `composer`, …);
 * - except `transcript` and `transcriptPreview`, whose rows may come as `rowChanges` (`{rows: changed, order?}`): the
 *   changed rows replace those with the same id, and `order`, when present, is the new order
 *   (rows not in it are dropped). A transcript without `prompts` keeps the previous index.
 *
 * Parsing and merging run on the transport's thread; the result is published to the main thread,
 * and only views that actually changed are replaced, so Compose recomposes only on change.
 */
/** What one frame changes: whole views to replace, and one-shot effects. */
class FrameUpdate(val views: List<Pair<String, JsonElement?>>, val effects: List<FrameEffect>, val stopped: String?)

/**
 * Merges controller frames (pure, so it can be tested off-device):
 *
 * - each key under `views` replaces that whole view (`shell`, `sidebar`, `composer`, …);
 * - except `transcript` and `transcriptPreview`, whose rows may come as `rowChanges` (`{rows: changed, order?}`): the
 *   changed rows replace those with the same id, and `order`, when present, is the new order
 *   (rows not in it are dropped). A transcript without `prompts` keeps the previous index.
 *   The merged transcript always carries the full `rows`.
 */
class FrameMerger {
    private val transcriptViews = mapOf("transcript" to TranscriptFrame(), "transcriptPreview" to TranscriptFrame())
    private val last = HashMap<String, JsonElement?>()

    fun merge(line: String): FrameUpdate? {
        val frame = try { FrameJson.parseToJsonElement(line) as? JsonObject } catch (_: Exception) { null } ?: return null
        val updates = ArrayList<Pair<String, JsonElement?>>()
        val fx = ArrayList<FrameEffect>()
        frame["copy"].text?.let { fx += FrameEffect.Copy(it) }
        frame["error"].text?.let { fx += FrameEffect.Error(it) }
        frame["window"].text?.let { fx += FrameEffect.Window(it) }
        (frame["filesDocument"] as? JsonObject)?.let { fx += FrameEffect.FilesDocument(it) }
        (frame["terminalFrame"] as? JsonObject)?.let { fx += FrameEffect.Terminal(it) }
        (frame["imageViewer"] as? JsonObject)?.let { fx += FrameEffect.ImageViewer(it) }
        (frame["filesChange"] as? JsonObject)?.let { fx += FrameEffect.FilesChange(it) }
        (frame["terminalPasteConfirm"] as? JsonObject)?.let { fx += FrameEffect.PasteConfirm(it) }
        // A terminal's Copy or a program's OSC 52 write: the same clipboard write as `copy`.
        frame["terminalCopy"].text?.let { fx += FrameEffect.Copy(it) }
        frame["terminalNotice"].text?.let { fx += FrameEffect.TerminalNotice(it) }
        (frame["terminalReadPaste"] as? JsonObject)?.let { fx += FrameEffect.ReadPaste(it) }
        // The native controller's last frame: `{"stopped": {"error": …}}`.
        val stopped = (frame["stopped"] as? JsonObject)?.let { it["error"].text ?: "" }
        frame["designMetrics"].obj?.let { design ->
            if (last.put("designMetrics", design) != design) updates += "designMetrics" to design
        }
        (frame["views"] as? JsonObject)?.forEach { (name, value) ->
            val transcriptView = transcriptViews[name]
            val next = when {
                name == "sidebar" -> sidebar(value)
                transcriptView != null -> transcriptView.merge(value)
                else -> value.takeUnless { it is JsonNull }
            }
            // Unchanged views are dropped here, on the transport's thread, so the UI thread
            // never compares large trees (invariant 7).
            if (!last.containsKey(name) || last[name] != next) { last[name] = next; updates += name to next }
        }
        if (updates.isEmpty() && fx.isEmpty() && stopped == null) return null
        return FrameUpdate(updates, fx, stopped)
    }

    private fun sidebar(view: JsonElement): JsonElement? {
        val value = view as? JsonObject ?: return null
        (value["startupLogos"] as? JsonArray)?.let { return expandStartupLogos(value, it) }
        val patches = value["sectionChanges"] as? JsonObject ?: return value
        val previous = last["sidebar"]
        val merged = LinkedHashMap(value)
        merged.remove("sectionChanges")
        for ((field, patch) in patches) {
            val sections = previous[field].list.associateByTo(LinkedHashMap()) { it["id"].text }
            for (section in patch["changed"].list) section["id"].text?.let { sections[it] = section }
            val order = (patch["order"] as? JsonArray)?.mapNotNull { it.text } ?: sections.keys
            merged[field] = JsonArray(order.mapNotNull(sections::get))
        }
        return JsonObject(merged)
    }

    private fun expandStartupLogos(sidebar: JsonObject, sources: JsonArray): JsonObject {
        fun expand(row: JsonObject): JsonObject {
            val index = row["logo"].int ?: return row
            val source = sources.getOrNull(index) ?: return row
            return JsonObject(row + ("logo" to source))
        }
        val expanded = LinkedHashMap(sidebar)
        expanded.remove("startupLogos")
        for (field in listOf("sections", "railSections")) {
            val sections = sidebar[field] as? JsonArray ?: continue
            expanded[field] = JsonArray(sections.map { section ->
                val group = section as? JsonObject ?: return@map section
                val rows = group["rows"] as? JsonArray ?: return@map group
                val restored = JsonArray(rows.map row@{ row ->
                    val item = row as? JsonObject ?: return@row row
                    val line = item["line2"] as? JsonObject
                    val full = expand(item)
                    if (line != null) JsonObject(full + ("line2" to expand(line))) else full
                })
                JsonObject(group + ("rows" to restored))
            })
        }
        return JsonObject(expanded)
    }

}

private class TranscriptFrame {
    private var rows = LinkedHashMap<String, JsonElement>()
    private var order: List<String> = emptyList()
    private var prompts: JsonElement? = null
    private var timeline: JsonElement? = null
    private var transcriptThread: String? = null

    fun merge(view: JsonElement): JsonElement? {
        val v = view as? JsonObject ?: run {
            rows.clear()
            order = emptyList()
            prompts = null
            timeline = null
            transcriptThread = null
            return null
        }
        val thread = v["threadId"].text
        val changes = v["rowChanges"] as? JsonObject
        if (changes == null || thread != transcriptThread) {
            rows = LinkedHashMap()
            v["rows"].list.forEachIndexed { i, row ->
                val id = row["id"].text ?: "~row:$i"
                rows.putIfAbsent(id, row)
            }
            order = rows.keys.toList()
        } else {
            changes["rows"].list.forEach { row -> row["id"].text?.let { rows[it] = row } }
            val next = changes["order"]
            if (next is JsonArray) {
                order = next.mapNotNull { it.text }
                rows.keys.retainAll(order.toHashSet())
            }
        }
        if (v.containsKey("prompts") || thread != transcriptThread) prompts = v["prompts"]
        if (v.containsKey("timeline") || thread != transcriptThread) timeline = v["timeline"]
        transcriptThread = thread
        val merged = LinkedHashMap<String, JsonElement>(v)
        merged.remove("rowChanges")
        merged["rows"] = JsonArray(order.mapNotNull { rows[it] })
        merged["prompts"] = prompts ?: JsonNull
        merged["timeline"] = timeline ?: JsonNull
        return JsonObject(merged)
    }
}

/**
 * The views the controller has sent, as Compose state. Frames are merged on the transport's
 * thread ([FrameMerger]) and published to the main thread; only views that actually changed are
 * replaced, so Compose recomposes only on change (invariant 7).
 */
@Stable
class ViewStore {
    internal var desktopPointer by mutableStateOf<DesktopPointer?>(null)
    internal var desktopTile by mutableStateOf<DesktopTile?>(null)
    /** The browser cast's newest tile picture (P748), drawn by its pane like a desktop's. */
    internal var castTile by mutableStateOf<DesktopTile?>(null)
    private val views = HashMap<String, androidx.compose.runtime.MutableState<JsonElement?>>()
    private val main = Handler(Looper.getMainLooper())
    private val merger = FrameMerger()
    // The audio thread sends commands too. Publish the immutable origin with the shell.
    @Volatile internal var startupFrame = StartupFrame.from(null)
        private set
    private data class LocalEdit(val key: String?, val textKey: String?, val revision: Long, val text: String) {
        fun matches(view: JsonElement?) = key == view["key"].text && textKey == view["textKey"].text
            && revision == view["textRevision"].long
    }
    private var localEdit: LocalEdit? = null

    var status by mutableStateOf<String?>("Starting…")
    /** Set when the controller ended (`{"stopped": {"error"}}`): the error, or "" for none. */
    var stopped by mutableStateOf<String?>(null)
    var effects: (FrameEffect) -> Unit = {}
    /**
     * Called on the main thread after each update is published, whether or not an activity is
     * open: the voice call ([CallManager]) follows its frames with the screen off.
     */
    val listeners = java.util.concurrent.CopyOnWriteArrayList<(FrameUpdate) -> Unit>()

    private fun slot(name: String) = views.getOrPut(name) { mutableStateOf(null) }

    /** The latest value of one view, observed by Compose. Main thread only. */
    fun view(name: String): JsonElement? {
        val value = slot(name).value
        if (name != "composer" || value !is JsonObject) return value
        val edit = localEdit ?: return value
        if (!edit.matches(value)) return value
        // The editor can be recreated while the controller is omitting its text. Seed the
        // new field with the latest local edit. Keep the original frame's "text" for echoes.
        return JsonObject(value + ("localText" to JsonPrimitive(edit.text)))
    }

    internal fun rememberComposerEdit(payload: JsonElement) {
        if (!payload["local"].flag()) return
        val revision = payload["textRevision"].long ?: return
        val text = payload["text"]?.str ?: return
        localEdit = LocalEdit(payload["key"].text, payload["textKey"].text, revision, text)
    }

    /** Development: every frame line is appended here when `log.tag.hird-dump` is DEBUG. */
    @Volatile var dump: java.io.File? = null

    // Offline debug-demo screenshot fixture; never set for a hub or release APK.
    internal var debugFixture: String? = null

    /** Called on the transport's thread for every frame line. */
    fun ingest(line: String) {
        if (line.startsWith("{\"desktopPointer\"")) {
            val update = DesktopPointer.decode(FrameJson.parseToJsonElement(line)["desktopPointer"]) ?: return
            main.post { desktopPointer = update.mergedWith(desktopPointer) }
            return
        }
        dump?.runCatching {
            val views = FrameJson.parseToJsonElement(line)["views"]
            if (views["sidebar"]["desktops"].obj != null || views["composer"]["btwPrivate"].flag() || views["browser"]["btw"].obj != null) return@runCatching
            appendText(line + "\n")
        }
        val update = merger.merge(line) ?: return
        if (android.util.Log.isLoggable("hird-frames", android.util.Log.DEBUG))
            android.util.Log.d("hird-frames", update.views.joinToString(",") { it.first } + " " + line.length)
        main.post {
            for ((name, value) in update.views) {
                if (name == "composer" && localEdit?.matches(value) == false) localEdit = null
                if (name == "sidebar" && value["desktops"]["stream"].long != desktopPointer?.stream) desktopPointer = null
                if (name == "sidebar" && value["desktops"]["stream"].long != desktopTile?.stream) desktopTile = null
                slot(name).value = debugFixture?.let { androidBugFixture(it, name, value) } ?: value
                if (name == "shell") startupFrame = StartupFrame.from(value)
            }
            update.stopped?.let { stopped = it; status = null }
            update.effects.forEach(effects)
            listeners.forEach { it(update) }
        }
    }
}

internal fun controllerCommand(command: String, payload: JsonElement, staleFrame: Boolean, revision: Long? = null): String {
    val fields = linkedMapOf("command" to JsonPrimitive(command), "payload" to payload)
    if (staleFrame) fields["startupStale"] = JsonPrimitive(true)
    if (revision != null) fields["startupRevision"] = JsonPrimitive(revision)
    return JsonObject(fields).toString()
}

internal data class StartupFrame(val readOnly: Boolean, val revision: Long?) {
    companion object {
        fun from(shell: JsonElement?) = StartupFrame(
            shell == null || shell["startupLoading"].flag() || shell["startupStale"].flag(),
            shell["startupRevision"].long,
        )
    }
}

/** A key first pressed over a saved frame expires with its repeats and release. */
internal class StartupKeys<K> {
    private val blocked = mutableSetOf<K>()

    fun consume(key: K, down: Boolean, readOnly: Boolean): Boolean =
        if (down) {
            if (readOnly) blocked.add(key)
            key in blocked
        } else {
            blocked.remove(key) || readOnly
        }
}

internal fun startupPreviewCommand(stale: Boolean, command: String): String? =
    "sidebar.preview".takeIf { stale && command == "sidebar.open" }

internal fun startupChat(shell: JsonElement?): Boolean =
    shell["startupChat"].flag() && shell["threadId"].text != null

/** Sends controller commands: `{"command": name, "payload": …}`. */
class Controller(private val transport: FrameTransport, val store: ViewStore) {
    init {
        if (transport is NativeTransport) {
            transport.onDesktopTile = { tile -> main.post { if (!stopped) store.desktopTile = tile } }
            transport.onCastTile = { tile -> main.post { if (!stopped) store.castTile = tile } }
        }
    }
    private val main = Handler(Looper.getMainLooper())
    private var stopped = false
    internal val allowsLocalSnapshots get() = transport is NativeTransport
    internal var browserFrame: org.json.JSONObject? = null

    fun start() = transport.start({ line ->
        if (line.startsWith("{\"browserHost")) {
            val frame = runCatching { org.json.JSONObject(line) }.getOrNull()
            if (frame != null) main.post { if (!stopped) BrowserHost.onFrame(this, frame) }
        } else {
            if (line.startsWith("{\"stopped\"")) main.post { BrowserHost.controllerStopped(this) }
            store.ingest(line)
        }
    }) { s -> main.post { store.status = s } }

    fun stop() {
        stopped = true
        browserFrame = null
        transport.stop()
    }

    internal fun sendBrowser(command: String, payload: org.json.JSONObject) {
        if (!stopped) {
            val frame = store.startupFrame
            val body = FrameJson.parseToJsonElement(payload.toString())
            transport.send(controllerCommand(command, body, frame.readOnly, frame.revision))
        }
    }

    internal fun send(command: String, payload: Any? = null, origin: StartupFrame? = null) {
        if (android.util.Log.isLoggable("hird-cmd", android.util.Log.DEBUG)) android.util.Log.d("hird-cmd", command)
        val body = toJson(payload)
        val current = store.startupFrame
        val frame = origin ?: current
        val stale = frame.readOnly || current.readOnly
        if (command == "composer.edit" && !stale) store.rememberComposerEdit(body)
        transport.send(controllerCommand(command, body, stale, frame.revision))
    }
}
