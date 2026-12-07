package dev.hird.android.core

import dev.hird.android.core.UpdateCards.Card
import dev.hird.android.core.UpdateCards.HubShell
import dev.hird.android.core.UpdateCards.Source
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The phone's update cards for each case of docs/17-updates.md, with one hub and several. */
class UpdateCardsTest {
    private fun json(s: String) = FrameJson.parseToJsonElement(s)
    private fun b(s: String) = BuildLabel.parse(s)!!

    private fun shell(build: String?, extra: String = "") =
        json("""{"build":"0.1.0+1095","hub":{"build":${build?.let { "\"$it\"" } ?: "null"}$extra}}""")

    private val pcRow = ""","pcUpdate":{"id":"pc","label":"HIRD on work","detail":"work runs HIRD 0.1.0+1090; this phone runs 0.1.0+1095.",
        "actions":[{"id":"pc.update","label":"Update HIRD on work to build 1095","kind":"primary",
        "confirm":{"title":"Update HIRD on work?","text":"…","ok":"Update"}}]}"""

    /**
     * The owner's bug. The PC's hub updated to 1100 and refused this older phone's hello. The
     * phone only said the builds differ: its refused controller had dropped the hub's build
     * (crates/hird-app/src/app.rs, `refused_client`), so nothing could name the build to install.
     * Now the refused shell keeps `hub.build`, the coordinator gets it, and the card asks to
     * update this phone to exactly that build.
     */
    @Test
    fun an_older_phone_refused_by_its_hub_is_offered_the_hubs_exact_build() {
        val refused = json("""{"build":"0.1.0+1095","firstRun":true,"hub":{"build":"0.1.0+1100","mismatch":true,"reachable":true}}""")
        val hubs = listOf(HubShell("h1", "home", refused))
        assertEquals("""[{"id":"h1","name":"home","build":"0.1.0+1100"}]""", UpdateCards.observations(hubs))

        val offers = json("""{"ui":{"build":"0.1.0+1100","source":"hub"},
            "hubs":[{"id":"h1","name":"home","build":"0.1.0+1100","relation":"uiBehind","offer":null}]}""")
        val cards = UpdateCards.cards(offers, hubs)
        assertEquals(listOf(Card.Phone(b("0.1.0+1100"), Source.Hub, "home")), cards)
        assertEquals("Update HIRD on this phone to build 1100", UpdateCards.phoneTitle(cards[0] as Card.Phone))
    }

    @Test
    fun before_the_fix_a_refused_shell_without_the_build_gave_the_coordinator_nothing() {
        // What the phone saw before: mismatch, but no build. The coordinator cannot offer
        // anything from that, which is why the card stopped at "the hub is ahead".
        val hubs = listOf(HubShell("h1", "home", json("""{"hub":{"build":null,"mismatch":true}}""")))
        assertEquals("""[{"id":"h1","name":"home","build":null}]""", UpdateCards.observations(hubs))
    }

    @Test
    fun a_phone_newer_than_its_hub_offers_update_hird_on_that_pc_through_the_hubs_own_row() {
        val hubs = listOf(HubShell("h1", "work", shell("0.1.0+1090", pcRow)))
        val offers = json("""{"ui":null,"hubs":[{"id":"h1","name":"work","build":"0.1.0+1090","relation":"hubBehind","offer":"0.1.0+1095"}]}""")
        val card = UpdateCards.cards(offers, hubs).single() as Card.Hub
        assertEquals("work", card.name)
        assertEquals("0.1.0+1095", card.build)
        // The hub's own row carries the button and its confirmation: never sent without asking.
        assertEquals(ActionConfirm("Update HIRD on work?", "…", "Update"), ActionConfirm.parse(card.row!!["actions"].objects.single()))
    }

    @Test
    fun an_offered_hub_that_has_not_answered_yet_has_a_card_without_a_button() {
        val hubs = listOf(HubShell("h1", "work", shell("0.1.0+1090")))
        val offers = json("""{"ui":null,"hubs":[{"id":"h1","build":"0.1.0+1090","relation":"hubBehind","offer":"0.1.0+1095"}]}""")
        assertNull((UpdateCards.cards(offers, hubs).single() as Card.Hub).row)
    }

    @Test
    fun the_hubs_answer_and_each_step_stay_shown_and_nothing_is_retried() {
        // The hub refused (an unsupported host says why): the row carries the reason; the card
        // stays even once the coordinator no longer offers that hub.
        val failed = ""","pcUpdate":{"id":"pc","label":"HIRD on work","status":"This hub cannot update itself: it is not run by a service.","tone":"error"}"""
        val hubs = listOf(HubShell("h1", "work", shell("0.1.0+1090", failed)))
        val offers = json("""{"ui":null,"hubs":[{"id":"h1","build":"0.1.0+1090","relation":"equal","offer":null}]}""")
        val card = UpdateCards.cards(offers, hubs).single() as Card.Hub
        assertEquals("error", card.row!!["tone"].text)
        assertTrue(card.row!!["actions"].objects.isEmpty())
        assertEquals(listOf(card), UpdateCards.overlayCards(listOf(card)))
    }

    @Test
    fun a_completed_hub_update_is_history_not_an_update_prompt() {
        val succeeded = ""","pcUpdate":{"id":"pc","label":"HIRD on work","status":"Windows and the WSL hub are up to date.","updateOutcome":"succeeded"}"""
        val hubs = listOf(HubShell("h1", "work", shell("0.1.0+1017", succeeded)))
        val offers = json("""{"ui":null,"hubs":[{"id":"h1","build":"0.1.0+1017","relation":"equal","offer":null}]}""")
        val cards = UpdateCards.cards(offers, hubs)
        val history = cards.single() as Card.Hub
        assertEquals(false, history.offered)
        assertTrue(UpdateCards.overlayCards(cards).isEmpty())
        assertEquals("Windows and the WSL hub are up to date.", history.row!!["status"].text)

        // A late coordinator offer must not resurrect an update to the build already installed.
        val stale = json("""{"ui":null,"hubs":[{"id":"h1","build":"0.1.0+1016","relation":"hubBehind","offer":"0.1.0+1017"}]}""")
        assertTrue(UpdateCards.overlayCards(UpdateCards.cards(stale, hubs)).isEmpty())
    }

    @Test
    fun all_equal_and_github_newer_offers_this_phone_first() {
        val hubs = listOf(HubShell("h1", "home", shell("0.1.0+1095")), HubShell("h2", "work", shell("0.1.0+1095")))
        val offers = json("""{"ui":{"build":"0.1.0+1110","source":"github"},
            "hubs":[{"id":"h1","build":"0.1.0+1095","relation":"equal","offer":null},{"id":"h2","build":"0.1.0+1095","relation":"equal","offer":null}]}""")
        val cards = UpdateCards.cards(offers, hubs)
        assertEquals(listOf(Card.Phone(b("0.1.0+1110"), Source.Github, null)), cards)
        assertTrue(UpdateCards.phoneDetail(cards[0] as Card.Phone, b("0.1.0+1095"), 2).contains("each hub is offered the same build"))
    }

    @Test
    fun after_the_phone_updates_from_github_each_hub_is_offered_one_by_one() {
        val hubs = listOf(HubShell("h1", "home", shell("0.1.0+1095", pcRow)), HubShell("h2", "work", shell("0.1.0+1095", pcRow)))
        val offers = json("""{"ui":null,"hubs":[
            {"id":"h1","build":"0.1.0+1095","relation":"hubBehind","offer":"0.1.0+1110"},
            {"id":"h2","build":"0.1.0+1095","relation":"hubBehind","offer":"0.1.0+1110"}]}""")
        assertEquals(listOf("home", "work"), UpdateCards.cards(offers, hubs).map { (it as Card.Hub).name })
    }

    @Test
    fun with_hubs_on_different_builds_the_phone_goes_to_the_newest_and_older_hubs_get_their_card() {
        // Home 1100, work 1090, this phone 1095: the phone goes to 1100 (never older than any
        // hub), and work, older than the phone, is offered the phone's build (rule 1).
        val hubs = listOf(HubShell("h1", "home", shell("0.1.0+1100")), HubShell("h2", "work", shell("0.1.0+1090", pcRow)))
        val offers = json("""{"ui":{"build":"0.1.0+1100","source":"hub"},"hubs":[
            {"id":"h1","build":"0.1.0+1100","relation":"uiBehind","offer":null},
            {"id":"h2","build":"0.1.0+1090","relation":"hubBehind","offer":"0.1.0+1095"}]}""")
        val cards = UpdateCards.cards(offers, hubs)
        assertEquals(Card.Phone(b("0.1.0+1100"), Source.Hub, "home"), cards[0])
        assertEquals("work", (cards[1] as Card.Hub).name)
        assertEquals(2, cards.size)
        assertTrue(UpdateCards.phoneDetail(cards[0] as Card.Phone, b("0.1.0+1095"), 2).startsWith("home runs HIRD 0.1.0+1100"))
    }

    @Test
    fun hirdd_waiting_for_idle_is_listed_per_hub_with_update_now() {
        val daemons = ""","updates":{"daemons":[{"id":"t1","name":"devbox","status":"hirdd on devbox will update when idle.","canUpdateNow":true,"requiresConfirmation":true}]}"""
        val hubs = listOf(HubShell("h1", "home", json("""{"hub":{"build":"0.1.0+1100"}$daemons}""")))
        val offers = json("""{"ui":null,"hubs":[{"id":"h1","build":"0.1.0+1100","relation":"equal","offer":null}]}""")
        assertEquals(listOf(Card.Daemon("h1", "home", "t1", "devbox", "hirdd on devbox will update when idle.", true, true)),
            UpdateCards.cards(offers, hubs))
    }

    @Test
    fun update_now_asks_with_the_controllers_words_while_turns_run() {
        val daemons = ""","updates":{"daemons":[{"id":"t1","name":"devbox","status":"hirdd on devbox will update when idle.","canUpdateNow":true,
            "requiresConfirmation":true,"confirm":{"title":"Update hirdd on devbox now?","text":"1 turn is in progress on devbox."}}]}"""
        val hubs = listOf(HubShell("h1", "home", json("""{"hub":{"build":"0.1.0+1100"}$daemons}""")))
        val d = UpdateCards.cards(null, hubs).single() as Card.Daemon
        assertEquals(ActionConfirm("Update hirdd on devbox now?", "1 turn is in progress on devbox.", "Update now"), d.confirm)
    }

    @Test
    fun without_the_coordinator_only_what_each_hub_reports_is_shown() {
        val hubs = listOf(HubShell("h1", "home", shell("0.1.0+1100", pcRow)))
        assertTrue("no offers, no phone or hub card from a guess", UpdateCards.cards(null, hubs).isEmpty())
    }

    @Test
    fun later_hides_the_cards_until_what_is_offered_changes() {
        val a = listOf(Card.Phone(b("0.1.0+1100"), Source.Hub, "home"))
        val b2 = listOf(Card.Phone(b("0.1.0+1101"), Source.Hub, "home"))
        assertEquals(UpdateCards.signature(a), UpdateCards.signature(a.toList()))
        assertNotEquals(UpdateCards.signature(a), UpdateCards.signature(b2))
    }
}
