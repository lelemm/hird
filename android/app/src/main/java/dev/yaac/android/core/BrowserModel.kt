package dev.yaac.android.core

import java.net.InetAddress
import java.net.URI
import java.util.Locale

/** The hub chooses the host. A new-tab page can display and change that choice. */
internal data class BrowserPlacement(
    val device: String?,
    val here: Boolean,
    val phoneAvailable: Boolean,
    val pcAvailable: Boolean,
) {
    val label: String get() = when (device) {
        "phone" -> "Browser on phone"
        "pc" -> "Browser on PC"
        else -> "Browser host unavailable"
    }
    val switchTo: String? get() = when {
        here && pcAvailable -> "pc"
        !here && phoneAvailable -> "phone"
        else -> null
    }
}

internal val BrowserProxyRules = listOf(
    "localhost", "*.localhost", "localhost.", "*.localhost.",
    "127.0.0.0/8", "0.0.0.0", "[::]", "[::1]", "::ffff:127.0.0.0/104",
    "169.254.0.0/16", "fe80::/10",
)

/** The controller normalizes typed addresses. This also checks page-initiated navigations. */
internal enum class BrowserRoute {
    Tunnel, Direct, Blocked;

    companion object {
        fun forUrl(address: String): BrowserRoute {
            val uri = runCatching { URI(address) }.getOrNull() ?: return Blocked
            if (uri.scheme?.lowercase(Locale.ROOT) !in listOf("http", "https") || uri.rawUserInfo != null) return Blocked
            val host = uri.host?.lowercase(Locale.ROOT)?.trim('[', ']', '.') ?: return Blocked
            // Resolve only numeric literals here, without DNS on the UI thread.
            val numeric = if (':' in host || host.split('.').let { parts ->
                    parts.size == 4 && parts.all { it.toIntOrNull() in 0..255 }
                }) {
                runCatching { InetAddress.getByName(host) }.getOrNull()
            } else null
            val tunnel = host == "localhost" || host.endsWith(".localhost") ||
                (numeric != null && (numeric.isLoopbackAddress || numeric.isAnyLocalAddress || numeric.isLinkLocalAddress))
            return if (tunnel) Tunnel else Direct
        }
    }
}
