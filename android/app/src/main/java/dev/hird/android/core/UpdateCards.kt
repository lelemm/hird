package dev.hird.android.core

import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/**
 * The phone's update cards (docs/17-updates.md, docs/14-android.md#updates), as plain values
 * (unit-tested in `UpdateCardsTest`). This file does not decide who is newer. The controller's
 * coordinator (`NativeController.updateOffers`) does, from every saved hub's build. This file
 * only turns that answer, plus each hub's own shell, into the cards to draw:
 * - **[Card.Phone]**: rule 3 (a hub is newer: this phone goes to the newest hub's exact build)
 *   or rule 4 (all equal, GitHub newer). One card, whatever the number of hubs.
 * - **[Card.Hub]**: rule 1 (this phone is newer than that hub). One per older hub. Its button,
 *   confirmation and per-step outcome are the hub controller's own `shell.hub.pcUpdate` row.
 * - **[Card.Daemon]**: rule 2 (`hirdd` on a target of that hub waits for idle, with
 *   **Update now**), from that hub's `shell.updates.daemons`.
 */
object UpdateCards {
    /** What one saved hub's controller says (its `shell`), keyed by the saved slot. */
    data class HubShell(val key: String, val name: String, val shell: JsonElement?) {
        val build: String? get() = shell["hub"]["build"].text
    }

    enum class Source { Hub, Github }

    sealed interface Card {
        /** Update HIRD on this phone to [build]. [from] names the hub that runs it (rule 3). */
        data class Phone(val build: BuildLabel, val source: Source, val from: String?) : Card
        /**
         * Update HIRD on <[name]> to [build]. [row] is the hub's own `pcUpdate` settings row:
         * its action (with its confirmation) or the step it is at. While it is null, the hub has
         * not attached yet and the card says so with no button.
         */
        data class Hub(val key: String, val name: String, val hubBuild: String?, val build: String, val row: JsonObject?, val offered: Boolean = true) : Card
        /**
         * hirdd on [target] (on hub [name]) will update when idle; **Update now** when
         * [canUpdateNow], asking first with [confirm] when it would interrupt turns.
         */
        data class Daemon(val key: String, val name: String, val id: String, val target: String, val status: String,
                          val canUpdateNow: Boolean, val requiresConfirmation: Boolean, val confirm: ActionConfirm? = null) : Card
    }

    /** The coordinator's input: `[{id, name, build}]` per saved hub (docs/17-updates.md, Coordinator contract). */
    fun observations(hubs: List<HubShell>): String = buildJsonArray {
        for (h in hubs) add(buildJsonObject {
            put("id", h.key)
            put("name", h.name)
            put("build", h.build)
        })
    }.toString()

    /**
     * The cards, phone first, then hubs in saved order, then daemons. [offers] is the
     * coordinator's answer (`{ui, hubs}`); null (no controller library, e.g. the dev
     * transport) gives only what each hub's own shell says.
     */
    fun cards(offers: JsonElement?, hubs: List<HubShell>): List<Card> {
        val out = mutableListOf<Card>()
        val byKey = hubs.associateBy { it.key }
        offers["ui"].obj?.let { ui ->
            val build = BuildLabel.parse(ui["build"].text)
            if (build != null) {
                val source = if (ui["source"].text == "github") Source.Github else Source.Hub
                // Rule 3: the newest hub's build, so name a hub that runs it.
                val from = if (source == Source.Hub) hubs.firstOrNull { BuildLabel.parse(it.build) == build }?.name else null
                out += Card.Phone(build, source, from)
            }
        }
        val offered = mutableSetOf<String>()
        for (h in offers["hubs"].objects) {
            val key = h["id"].text ?: continue
            val build = h["offer"].text ?: continue
            val hub = byKey[key] ?: continue
            val current = BuildLabel.parse(hub.build)
            val target = BuildLabel.parse(build)
            if (current?.number != null && target?.number != null && !Updates.isNewer(target, current)) continue
            offered += key
            out += Card.Hub(key, hub.name, h["build"].text ?: hub.build, build, hub.shell["hub"]["pcUpdate"].obj)
        }
        // A request in flight or its outcome stays visible after the builds match or the
        // coordinator's answer moves on: the user sees how it ended (invariant 10).
        for (hub in hubs) {
            if (hub.key in offered) continue
            val row = hub.shell["hub"]["pcUpdate"].obj ?: continue
            if (row["status"].text == null) continue
            out += Card.Hub(hub.key, hub.name, hub.build, row["label"].text ?: "", row, offered = false)
        }
        for (hub in hubs) for (d in hub.shell["updates"]["daemons"].objects) {
            val id = d["id"].text ?: continue
            out += Card.Daemon(hub.key, hub.name, id, d["name"].text ?: id, d["status"].text ?: "",
                d["canUpdateNow"].flag(), d["requiresConfirmation"].flag(true),
                d["confirm"].obj?.let { ActionConfirm(it["title"].str, it["text"].str, "Update now") })
        }
        return out
    }

    /** Successful operations remain visible in Settings, not as a new update prompt over the list. */
    fun overlayCards(cards: List<Card>): List<Card> = cards.filterNot {
        it is Card.Hub && !it.offered && it.row["updateOutcome"].text == "succeeded"
    }

    /** A stable key of what is offered, so **Later** hides these cards until something changes. */
    fun signature(cards: List<Card>): String = cards.joinToString("|") {
        when (it) {
            is Card.Phone -> "phone:${it.build}"
            is Card.Hub -> "hub:${it.key}:${it.build}"
            is Card.Daemon -> "daemon:${it.key}:${it.id}"
        }
    }

    /** The phone card's words (rule 3 and rule 4). */
    fun phoneTitle(card: Card.Phone): String = "Update HIRD on this phone to build ${card.build.id}"

    fun phoneDetail(card: Card.Phone, own: BuildLabel?, hubCount: Int): String = when (card.source) {
        Source.Hub -> (if (card.from != null && hubCount > 1) "${card.from} runs HIRD ${card.build}" else "The hub runs HIRD ${card.build}") +
            "; this phone runs ${own ?: "?"}. The app of exactly that build is downloaded, checked against the release's manifest, and installed."
        Source.Github -> "HIRD ${card.build} is out; this phone and its hubs run ${own ?: "?"}. " +
            "After this phone updates, each hub is offered the same build."
    }
}
