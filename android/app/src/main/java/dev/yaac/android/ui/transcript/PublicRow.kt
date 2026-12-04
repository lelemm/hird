package dev.yaac.android.ui.transcript

import dev.yaac.android.core.flag
import dev.yaac.android.core.get
import dev.yaac.android.core.text
import dev.yaac.android.ui.ActionItem
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/** Public fields common to transcript rows and notices, independent of their specialized layout. */
internal data class PublicRow(
    val id: String?,
    val summary: String,
    val state: String?,
    val tone: String?,
    val actions: List<ActionItem>,
    val limitation: String?,
    val incompatible: Boolean,
) {
    companion object {
        private const val INCOMPATIBLE = "This item needs a newer YAAC."
        private const val ELSEWHERE = "Answer this request in the harness or in a compatible YAAC client."
        private const val MISSING_INPUT = "This action needs input that this version of YAAC cannot provide."

        fun read(row: JsonElement?, supportedInputs: Set<String> = emptySet()): PublicRow {
            val id = row["id"].text
            val summary = row["fallback"]["summary"].text?.takeIf(String::isNotBlank)
            val state = row["fallback"]["state"] as? JsonPrimitive
            val descriptors = (row["fallback"]["actions"] ?: row["actions"]) as? JsonArray
            var incompatible = id == null || summary == null || state?.isString != true || descriptors == null
            fun action(value: JsonElement): ActionItem? {
                val original = ActionItem.of(value)
                if (original == null || original.id.isBlank() || original.label.isBlank()
                    || (value["enabled"] != JsonPrimitive(true)
                        && value["enabled"] != JsonPrimitive(false))) {
                    incompatible = true
                    return null
                }
                val children = (value["children"] as? JsonArray)?.mapNotNull(::action).orEmpty()
                val input = value["input"].text
                val available = value["input"] == null || input == "none" || input in supportedInputs
                if (!available) return original.copy(enabled = false, detail = MISSING_INPUT, children = children)
                val enabled = original.enabled && id != null
                return original.copy(enabled = enabled, children = children,
                    detail = original.detail ?: if (enabled) null else "This action is unavailable.")
            }
            val actions = descriptors?.mapNotNull(::action).orEmpty()
            val pending = row["pending"].flag() || row["requestLocation"]["requestId"].text != null
            val limitation = row["answerElsewhere"].text ?: ELSEWHERE.takeIf {
                pending && !row["canAnswerHere"].flag() && (actions.isEmpty() || actions.any { !it.enabled })
            }
            val legacyText = row["text"].text ?: row["title"].text ?: row["lead"].text
            return PublicRow(id, summary ?: legacyText ?: INCOMPATIBLE, state.text ?: row["status"].text,
                row["tone"].text, actions, limitation, incompatible)
        }
    }
}
