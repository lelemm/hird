package dev.hird.android.core

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.AtomicFile
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.Executors

/** One runtime, one saved hub. The serial worker orders old writes, removal, and a later
 * reuse of the same slot. Only a fresh opted-in hello can authorize a report. */
internal class LinkDiagnostics(
    private val context: Context,
    private val hub: Hub,
    private val controller: Controller,
) {
    var timeline by mutableStateOf<List<LinkEvent>?>(null)
        private set
    private var closed = false

    // Worker only. An existing ring permits recording across a cold start while reconnecting.
    private var identity = hub.hubId
    private var history: LinkHistory? = null
    private var cleared = false

    private fun file(id: String): AtomicFile {
        val digest = MessageDigest.getInstance("SHA-256").digest(id.toByteArray())
        val name = android.util.Base64.encodeToString(digest, android.util.Base64.URL_SAFE or android.util.Base64.NO_WRAP)
        return AtomicFile(File(directory(context, hub), name))
    }

    fun start(snapshot: List<LinkEvent>) = worker.execute {
        val id = identity ?: return@execute
        val previous = runCatching {
            val bytes = file(id).readFully()
            FrameJson.parseToJsonElement(bytes.decodeToString()).list.takeLast(LinkHistory.LIMIT).mapNotNull(LinkEvent::read)
        }.getOrNull() ?: return@execute
        if (previous.isNotEmpty()) {
            history = LinkHistory(previous)
            record(snapshot)
        }
    }

    fun event(event: LinkEvent) = worker.execute { record(listOf(event)) }

    fun status(status: JsonElement, snapshot: List<LinkEvent>) = worker.execute {
        val enabled = status["diagnosticTelemetry"]
        val id = status["id"].text
        if (id != null && identity != null && id != identity) return@execute
        if (enabled == JsonPrimitive(false)) {
            if (!cleared) {
                history = null
                main.post { timeline = null }
                cleared = directory(context, hub).deleteRecursively()
            }
            return@execute
        }
        if (history == null && enabled.flag() && status["attached"].flag() && !status["unreachable"].flag() && id != null) {
            identity = id
            cleared = false
            history = LinkHistory()
        }
        val ring = history ?: return@execute
        val before = ring.events
        if (before.isEmpty()) ring.append(snapshot)
        val requests = ring.update(status)
        if (ring.events != before) persist()
        if (requests.isEmpty() || id == null) return@execute
        val events = encode(ring.events)
        main.post {
            val store = controller.store
            val now = store.view("shell")["hub"]
            if (closed || store.stopped != null || store.startupFrame.readOnly || now["id"].text != id ||
                !now["diagnosticTelemetry"].flag() || !now["attached"].flag() || now["unreachable"].flag()) return@post
            for (request in requests) {
                if (request == 0L || request == now["diagnosticRequest"].long)
                    controller.send("shell.diagnostics", mapOf("requestId" to request, "events" to events))
            }
        }
    }

    fun close() {
        closed = true
        event(LinkEvent(System.currentTimeMillis(), "app", 2))
    }

    private fun record(items: List<LinkEvent>) {
        val ring = history ?: return
        ring.append(items)
        persist()
    }

    private fun encode(events: List<LinkEvent>) = JsonArray(events.map(LinkEvent::json))

    private fun persist() {
        val events = history?.events ?: return
        main.post { if (!closed) timeline = events }
        runCatching {
            val target = file(requireNotNull(identity))
            val stream = target.startWrite()
            try {
                stream.write(encode(events).toString().toByteArray())
                target.finishWrite(stream)
            } catch (e: Exception) {
                target.failWrite(stream)
            }
        }
    }

    companion object {
        private val main = Handler(Looper.getMainLooper())
        private val worker = Executors.newSingleThreadExecutor { Thread(it, "hird-diagnostics").apply { isDaemon = true } }
        private fun directory(context: Context, hub: Hub) = File(context.noBackupFilesDir, "diagnostics/${hub.slot}")
        fun forget(context: Context, hub: Hub) = worker.execute { directory(context, hub).deleteRecursively() }
    }
}
