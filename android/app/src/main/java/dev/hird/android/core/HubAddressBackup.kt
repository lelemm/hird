package dev.hird.android.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import java.io.InputStream

/** Import only routes and optional labels, never desktop transports, identities or phone data slots. */
object HubAddressBackup {
    const val MAX_BYTES = 256 * 1024
    private const val MAX_HUBS = 32

    data class Preview(val list: HubList, val skipped: Int)

    fun read(stream: InputStream): Preview {
        val out = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(8192)
        while (true) {
            val count = stream.read(buffer)
            if (count < 0) break
            require(out.size() + count <= MAX_BYTES) { "The backup is too large." }
            out.write(buffer, 0, count)
        }
        return parse(out.toByteArray().toString(Charsets.UTF_8))
    }

    fun parse(text: String): Preview {
        val root = FrameJson.parseToJsonElement(text) as? JsonObject
        val entries = root?.get("hubs") as? JsonArray
            ?: throw IllegalArgumentException("Choose a YAAC or HIRD hubs.json file.")
        var list = HubList()
        var skipped = 0
        for (entry in entries) {
            val hub = entry as? JsonObject
            val address = string(hub?.get("address"))?.let(::route)
            if (address == null || list.byAddress(address) != null) {
                skipped++
                continue
            }
            require(list.hubs.size < MAX_HUBS) { "The backup contains too many hub addresses. Add the hubs you need manually." }
            list = list.add(address, string(hub?.get("label"))?.takeIf { it.length <= 120 && it.none(Char::isISOControl) })!!
        }
        require(list.hubs.isNotEmpty()) { "No usable hub addresses in this backup. Add your hub's Tailscale address manually." }
        // Selection keys are not portable (desktop can select local/SSH/WSL; phone slots are local).
        return Preview(list.select(list.hubs.first().id), skipped)
    }

    private fun string(value: kotlinx.serialization.json.JsonElement?): String? =
        (value as? JsonPrimitive)?.takeIf { it != JsonNull && it.isString }?.content

    private fun route(input: String): String? {
        if (input.length > 300 || input.any(Char::isISOControl)) return null
        val address = Connection.normalize(input) ?: return null
        val host = address.substringBeforeLast(':')
        val port = address.substringAfterLast(':').toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
        val normalizedHost = if (host.startsWith("[") && host.endsWith("]")) {
            val ip = host.substring(1, host.length - 1)
            if (!ip.contains(':') || !ip.matches(Regex("[0-9a-fA-F:.]+"))) return null
            // A colon-containing numeric IPv6 literal cannot trigger a DNS lookup.
            if (runCatching { java.net.InetAddress.getByName(ip) }.isFailure) return null
            "[${ip.lowercase()}]"
        } else {
            if (!host.matches(Regex("[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?\\.?"))) return null
            host.lowercase()
        }
        return "$normalizedHost:$port"
    }
}
