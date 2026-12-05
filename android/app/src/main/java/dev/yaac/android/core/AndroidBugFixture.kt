package dev.yaac.android.core

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** Synthetic views for the update-row and inactive-rail screenshot regression. Demo only. */
internal fun androidBugFixture(scenario: String, name: String, value: JsonElement?): JsonElement? {
    if (scenario == "update-row-fixture") {
        if (name == "shell" && value is JsonObject) return JsonObject(value + ("settings" to JsonPrimitive(true)))
        if (name == "settings") return FrameJson.parseToJsonElement("""
            {"mode":"updateNeeded","title":"Update YAAC","sections":[{"id":"versions","title":"Installed builds","rows":[
                {"id":"build","label":"0.1.0+1093","detail":"This phone · installed build","actions":[{"id":"fixture","label":"Update YAAC on this phone to build 1094"}]},
                {"id":"hub","label":"YAAC on 100.68.99.0","detail":"Installed build 1092 · update available","actions":[{"id":"fixture","label":"Update YAAC on 100.68.99.0 to build 1093"}]},
                {"id":"pc","label":"YAAC on Pessoal","detail":"Installed build 1092 · update available","actions":[{"id":"fixture","label":"Update YAAC on Pessoal to build 1093"}]}
            ]}]}
        """.trimIndent())
    }
    if (scenario == "inactive-rail-fixture" && name == "agents" && value["visible"].flag()) {
        // Match the controller's empty activity projection and desktop compact trigger.
        val rows = (1..12).map { n -> mapOf("id" to "fixture-$n", "title" to "Worker $n", "mark" to "done", "finished" to true, "unseen" to false) }
        return jsonOf(
            "visible" to true, "title" to "Related agents",
            "threadId" to value["threadId"].text,
            "groups" to listOf(mapOf("id" to "workers", "count" to 12, "rows" to rows)),
            "pill" to mapOf("rowIds" to emptyList<String>(), "hidden" to 0, "alive" to 0, "needsYou" to 0),
            "compact" to mapOf("count" to 12, "label" to "Related agents (12)"),
        )
    }
    return value
}
