package dev.hird.android.core

import kotlinx.serialization.json.JsonElement

/** The complete phone report vocabulary (hird-protocol DiagnosticEvent). Never copy a frame
 * or a platform string into the file or report, including on read after a process restart. */
internal data class LinkEvent(val atMs: Long, val kind: String, val value: Long, val detail: Long = 0) {
    fun json() = jsonOf("atMs" to atMs, "kind" to kind, "value" to value, "detail" to detail)

    private fun reason(code: Long) = when (code) {
        0L -> "send"
        1L -> "foreground"
        2L -> "network change"
        else -> "screen wake"
    }

    fun description() = when (kind) {
        "attached" -> "Connected after $value ms"
        "retry" -> if (detail == 1L) "Replacement link answered after $value ms" else "Retry in $value ms"
        "probe" -> "Probe on ${reason(value)}"
        "answered" -> "First byte after $value ms"
        "roundTrip" -> "Round trip $value ms"
        "timeout" -> "Probe timed out after $value ms (${reason(detail)})"
        "app" -> listOf("App in background", "App in foreground", "Client stopped", "Client started",
            "Screen off", "Screen on", "User present")[value.toInt()]
        "service" -> if (value == 1L) "Background service running" else "Background service stopped"
        "power" -> "Doze ${if (value and 1L != 0L) "on" else "off"} · Battery Saver ${if (value and 2L != 0L) "on" else "off"}"
        "network" -> if (value == 0L) "No default network" else buildList {
            if (value and WIFI != 0L) add("Wi-Fi")
            if (value and CELLULAR != 0L) add("Cellular")
            if (value and ETHERNET != 0L) add("Ethernet")
            if (value and VPN != 0L) add(when (detail) {
                1L -> "Tailscale VPN"
                2L -> "Other VPN"
                else -> "VPN (Tailscale unknown)"
            }) else add("No VPN reported")
            add(if (value and VALIDATED != 0L) "Validated" else "Unvalidated")
        }.joinToString(" · ")
        else -> {
            val cause = when (kind) {
                "eof" -> "Stream closed"
                "readError" -> "Read failed"
                "writeError" -> "Write failed"
                "decodeError" -> "Decode failed"
                else -> "Encode failed"
            }
            "$cause after $value ms of silence"
        }
    }

    companion object {
        const val DEFAULT = 1L
        const val WIFI = 2L
        const val CELLULAR = 4L
        const val ETHERNET = 8L
        const val VPN = 16L
        const val VALIDATED = 32L

        fun read(item: JsonElement): LinkEvent? {
            val time = item["atMs"].long ?: return null
            val kind = item["kind"].text ?: return null
            val value = item["value"].long ?: return null
            val detail = item["detail"].long ?: return null
            val valid = when (kind) {
                "app" -> value in 0L..6L && detail == 0L
                "power" -> value in 0L..3L && detail == 0L
                "service" -> value in 0L..1L && detail == 0L
                "network" -> value in 0L..63L && detail in 0L..2L
                "probe" -> value in 0L..3L && detail == 0L
                "timeout" -> value >= 0 && detail in 0L..3L
                "retry" -> value >= 0 && detail in 0L..1L
                "attached", "answered", "roundTrip", "eof", "readError", "writeError",
                "decodeError", "encodeError" -> value >= 0 && detail == 0L
                else -> false
            }
            return if (valid && time >= 0) LinkEvent(time, kind, value, detail) else null
        }
    }
}

/** A rolling Rust batch can stay on shell.hub long after phone events evict it from the
 * ring. Remember the last batch separately so a repaint cannot bring it back. */
internal class LinkHistory(previous: List<LinkEvent> = emptyList()) {
    var events = previous.distinct().takeLast(LIMIT)
        private set
    private var batch = emptySet<LinkEvent>()
    private var reconnect = events.isNotEmpty()
    private var connected = false
    private var lastRequest: Long? = null

    fun append(items: List<LinkEvent>) {
        if (items.isNotEmpty()) events = (events + items).distinct().takeLast(LIMIT)
    }

    fun update(status: JsonElement): List<Long> {
        val current = status["diagnosticEvents"].list.takeLast(LIMIT).mapNotNull(LinkEvent::read).toSet()
        val added = current - batch
        batch = current
        append(added.toList())
        val attached = status["attached"].flag() && !status["unreachable"].flag()
        if (!attached) lastRequest = null // A restarted hub can reuse request IDs.
        if (connected && (!attached || added.any { it.kind == "attached" && it.value > 0 })) reconnect = true
        connected = attached
        if (!attached || !status["diagnosticTelemetry"].flag()) return emptyList()
        return buildList {
            if (reconnect) {
                add(0L)
                reconnect = false
            }
            val request = status["diagnosticRequest"].long
            if (request != null && request > 0 && request != lastRequest) {
                add(request)
                lastRequest = request
            }
        }
    }

    companion object { const val LIMIT = 128 }
}
