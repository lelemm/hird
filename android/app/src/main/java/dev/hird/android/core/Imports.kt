package dev.hird.android.core

/**
 * What the system pickers are asked for when the controller imports a theme, a font or a skill
 * folder from the phone's storage (P445). The bytes then go to the hub over the attach link,
 * and the hub validates them as the desktop does; these only keep the pickers useful.
 */
object ImportPickers {
    /** A JSON export is always a JSON document, regardless of the device MIME table. */
    fun exportMime(name: String, lookup: (String) -> String?): String {
        val extension = name.substringAfterLast('.', "").lowercase()
        return if (extension == "json") "application/json" else lookup(extension) ?: "application/octet-stream"
    }

    /**
     * Types a document provider may report for a font or a JSON file. Providers disagree
     * (`font/ttf`, `application/x-font-ttf`, `application/octet-stream`…), and a picker filtered
     * on one exact type hides the user's file.
     */
    private val alike = mapOf(
        "font" to listOf("font/*", "application/x-font-ttf", "application/x-font-otf", "application/x-font-opentype",
            "application/font-sfnt", "application/vnd.ms-opentype", "application/octet-stream"),
        "json" to listOf("application/json", "text/json", "text/plain", "application/octet-stream"),
    )

    private fun family(extension: String): String? = when (extension) {
        "ttf", "otf", "ttc", "otc" -> "font"
        "json" -> "json"
        else -> null
    }

    /**
     * The document picker's MIME types for files with these extensions: the ones `lookup`
     * knows (Android's `MimeTypeMap`) and their usual aliases, or everything when an extension
     * is unknown.
     */
    fun mimeTypes(extensions: List<String>, lookup: (String) -> String?): Array<String> {
        if (extensions.isEmpty()) return arrayOf("*/*")
        val types = mutableListOf<String>()
        for (extension in extensions.map { it.lowercase() }) {
            val known = lookup(extension)
            val aliases = family(extension)?.let { alike[it] }.orEmpty()
            if (known == null && aliases.isEmpty()) return arrayOf("*/*")
            known?.let(types::add)
            types += aliases
        }
        return types.distinct().toTypedArray()
    }
}

/**
 * How much of a picked skill folder is copied into the app's cache for the controller to read.
 * The copy skips `.git` (the desktop's import skips it too) and stops once it holds more than a
 * skill may have, so the controller refuses the folder with the desktop's message instead of
 * the copy failing silently on a large tree. Limits: docs/07-ui.md#skill-catalog.
 */
class FolderBudget(private val maxFiles: Int = 64, private val maxBytes: Long = 512L * 1024) {
    private var files = 0
    private var bytes = 0L

    /** Whether the copy has gone past a limit: nothing more is copied. */
    val over: Boolean get() = files > maxFiles || bytes > maxBytes

    /** Whether to descend into a folder of this name. */
    fun enter(name: String): Boolean = name != ".git" && !over

    /**
     * Room for the next file's bytes (one past the limit, so a larger folder is seen as one),
     * or null when nothing more is copied.
     */
    fun nextFile(): Long? {
        if (over) return null
        files++
        return maxBytes + 1 - bytes
    }

    /** `n` bytes of the current file were copied. */
    fun copied(n: Long) {
        bytes += n
    }
}
