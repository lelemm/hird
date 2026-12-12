package dev.hird.android.ui

/**
 * The window's layout class (docs/design/android-screens.md#form-factors). Width picks Compact,
 * Medium or Expanded; a wide window that is also **short** (a phone held sideways, P626) gets
 * its own layout instead of the tablet's. The bounds come from the shared design metrics
 * (`phone.mediumWidth`, `phone.expandedWidth`, `phone.shortHeight`), never from constants here.
 */
enum class FormFactor {
    /** One pane at a time: the list, a thread, or Settings. */
    Compact,
    /** The list strip and the thread side by side. */
    Medium,
    /** The desktop layout: sidebar, thread, docked side pane. */
    Expanded,
    /** Wide and short: the thread full width, the list in a drawer, the header and tabs on one row. */
    Short;

    /** The list and the thread side by side (Medium, Expanded). */
    val listBeside: Boolean get() = this == Medium || this == Expanded

    /** A side tab sits beside the chat instead of replacing it. */
    val splitsSide: Boolean get() = this == Expanded || this == Short

    companion object {
        fun of(widthDp: Float, heightDp: Float, mediumWidth: Float, expandedWidth: Float, shortHeight: Float): FormFactor = when {
            widthDp < mediumWidth -> Compact
            heightDp < shortHeight -> Short
            widthDp < expandedWidth -> Medium
            else -> Expanded
        }

        fun of(widthDp: Float, heightDp: Float, metrics: HirdMetrics): FormFactor =
            of(widthDp, heightDp, metrics.mediumWidth.value, metrics.expandedWidth.value, metrics.shortHeight.value)
    }
}

/**
 * In the short layout, with the keyboard open, the composer keeps one line and folds its controls
 * (P626). Not while dictation runs: folding takes the microphone button away, and with it the
 * recording, so the composer waits until dictation ends.
 */
fun foldsComposer(short: Boolean, keyboardOpen: Boolean, dictating: Boolean = false): Boolean =
    short && keyboardOpen && !dictating

/** Whether the composer's dictation is under way (the controller's `voice.state`). */
fun dictating(composer: kotlinx.serialization.json.JsonElement?): Boolean =
    (((composer as? kotlinx.serialization.json.JsonObject)?.get("voice") as? kotlinx.serialization.json.JsonObject)
        ?.get("state") as? kotlinx.serialization.json.JsonPrimitive)?.content in setOf("starting", "listening", "stopping")
