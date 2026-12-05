package dev.hird.android.core

internal data class WebHandler(val packageName: String, val className: String, val anySite: Boolean)

/** Explicit activities only. A site-specific App Link can never be a launch target. */
internal fun browserTargets(preferredPackage: String?, matches: List<WebHandler>): List<WebHandler> {
    val browsers = matches.filter { it.anySite }.distinctBy { it.packageName }
    return browsers.firstOrNull { it.packageName == preferredPackage }?.let(::listOf) ?: browsers
}
