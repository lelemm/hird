//! The client's side of the browser on the target (P622, P638): the target's browsers and
//! pairings, a thread's profile and tabs there, and this window's casts (frames in, one in
//! flight; timed input out, flushed once per drawn frame). The model is
//! [`crate::target_browser::TargetBrowserModel`]; egui and Android draw from it.

use hird_protocol::attach;
use hird_protocol::methods::names as m;
use hird_protocol::rpc::ErrorObject;
use hird_protocol::{
    BrowserAction, BrowserHistory, BrowserNavigateParams, BrowserOpenParams, BrowserTabParams, TargetBrowserCastState,
    TargetBrowserFrame, TargetBrowserInput, TargetBrowserListResult, TargetBrowserPairResult, TargetBrowserThreadState,
    TargetBrowserViewport, TargetId,
};
use serde_json::{Value, json};

use super::{Call, Client};
use crate::key::ThreadKey;
use crate::target_browser::{AddressSuggest, Cast, CastFrame, SUGGEST_DEBOUNCE, decode_base64};
use std::time::Instant;

/// What a target-browser request was, for its answer.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum TbCall {
    List(TargetId),
    Thread(ThreadKey),
    Pair(TargetId),
    /// `unpair`, `setAgents`, `open`: the answer is the next `targetBrowser/changed`.
    Act(TargetId),
    /// `use` and `tab`: the answer is the thread's state.
    ThreadOp(ThreadKey),
    Cast(String),
    /// `uncast`, `frameAck`, `input`: nothing to do with the answer.
    Quiet(String),
    /// `hub/targetBrowser/pictures` for this cast (P748).
    Pictures(String),
    /// `suggest`: for this field and text.
    Suggest(ThreadKey, String, String, u64),
}

impl Client {
    /// The target's `hirdd` can reach its browsers.
    pub fn target_browser_supported(&self, target: &TargetId) -> bool {
        self.state.target(target).is_some_and(|t| t.connected() && t.entry.state.daemon.as_ref().is_some_and(|d| d.target_browser))
    }

    /// The target's `hirdd` suggests addresses for a target tab's field (`targetBrowserSuggest`).
    pub fn target_browser_suggest_supported(&self, target: &TargetId) -> bool {
        self.state.target(target).is_some_and(|t| t.connected() && t.entry.state.daemon.as_ref().is_some_and(|d| d.target_browser_suggest))
    }

    /// The user typed in the address field of a thread's target tab (`tab` empty: a new tab).
    /// The target is asked once typing pauses ([`SUGGEST_DEBOUNCE`]); see [`Self::target_suggest_poll`].
    /// An older `hirdd` has no suggestions, and nothing is asked.
    pub fn target_suggest_edit(&mut self, key: &ThreadKey, tab: &str, text: &str, now: Instant) {
        if !self.state.hub.attached || !self.target_browser_suggest_supported(&key.target) {
            self.state.target_browser.suggest = None;
            return;
        }
        let tb = &mut self.state.target_browser;
        let same_field = tb.suggest.as_ref().is_some_and(|s| &s.key == key && s.tab == tab);
        if same_field && tb.suggest.as_ref().is_some_and(|s| s.text == text) {
            return;
        }
        if !same_field {
            tb.suggest = Some(AddressSuggest {
                key: key.clone(), tab: tab.to_owned(), text: String::new(), answered: String::new(), items: Vec::new(), highlight: None, due: None, since: tb.suggest_seq, shown: tb.suggest_seq,
            });
        }
        let Some(s) = tb.suggest.as_mut() else { return };
        s.text = text.to_owned();
        s.highlight = None;
        s.due = (!text.trim().is_empty()).then(|| now + SUGGEST_DEBOUNCE);
    }

    /// Ask for suggestions once typing has paused. Returns when to call again, if a question
    /// is still waiting for the pause (the front end wakes then; nothing repaints otherwise).
    pub fn target_suggest_poll(&mut self, now: Instant) -> Option<Instant> {
        let tb = &mut self.state.target_browser;
        let s = tb.suggest.as_mut()?;
        let due = s.due?;
        if due > now {
            return Some(due);
        }
        s.due = None;
        tb.suggest_seq += 1;
        let (key, tab, text, seq) = (s.key.clone(), s.tab.clone(), s.text.clone(), tb.suggest_seq);
        let mut params = json!({ "threadId": key.thread, "text": text });
        if !tab.is_empty() {
            params["tab"] = json!(tab);
        }
        self.routed(&key.target, m::TARGET_BROWSER_SUGGEST, params, Call::TargetBrowser(TbCall::Suggest(key.clone(), tab, text, seq)));
        None
    }

    /// The field was left, submitted or dismissed: its suggestions are dropped.
    pub fn target_suggest_close(&mut self) {
        self.state.target_browser.suggest = None;
    }

    /// Whether the target can reach its browsers now. While it cannot, what this window knew of
    /// them is dropped, so it is asked again once the target is back.
    fn target_browser_live(&mut self, target: &TargetId) -> bool {
        if !self.state.hub.attached { return false; }
        if self.target_browser_supported(target) {
            return true;
        }
        let tb = &mut self.state.target_browser;
        if tb.lists.contains_key(target) || tb.asked_lists.contains(target) || tb.threads.keys().any(|k| &k.target == target) || tb.asked_threads.iter().any(|k| &k.target == target) {
            tb.lists.remove(target);
            tb.asked_lists.retain(|t| t != target);
            tb.threads.retain(|k, _| &k.target != target);
            tb.asked_threads.retain(|k| &k.target != target);
        }
        false
    }

    /// Ask for a target's browsers and profiles once; `targetBrowser/changed` keeps them current.
    pub fn target_browser_refresh(&mut self, target: &TargetId) {
        if !self.target_browser_live(target) {
            return;
        }
        let tb = &self.state.target_browser;
        if tb.asked_lists.contains(target) || tb.lists.contains_key(target) {
            return;
        }
        self.state.target_browser.asked_lists.push(target.clone());
        self.routed(target, m::TARGET_BROWSER_LIST, json!({}), Call::TargetBrowser(TbCall::List(target.clone())));
    }

    /// Ask for a thread's profile and tabs once; `targetBrowser/tabsChanged` keeps them current.
    pub fn target_browser_thread(&mut self, key: &ThreadKey) {
        if !self.target_browser_live(&key.target) {
            return;
        }
        let tb = &self.state.target_browser;
        // A snapshot may be from a previous attachment. Query once per attachment.
        if tb.asked_threads.contains(key) {
            return;
        }
        self.state.target_browser.asked_threads.push(key.clone());
        self.routed(&key.target, m::TARGET_BROWSER_TABS, json!({ "threadId": key.thread }), Call::TargetBrowser(TbCall::Thread(key.clone())));
    }

    /// A one-time pairing code for the target; it arrives in `state.target_browser.codes`.
    pub fn target_browser_pair(&mut self, target: &TargetId) {
        let op = self.op_id();
        self.routed(target, m::TARGET_BROWSER_PAIR, json!({ "opId": op }), Call::TargetBrowser(TbCall::Pair(target.clone())));
    }

    pub fn target_browser_unpair(&mut self, target: &TargetId, pairing: &str) {
        let op = self.op_id();
        self.routed(target, m::TARGET_BROWSER_UNPAIR, json!({ "opId": op, "pairing": pairing }), Call::TargetBrowser(TbCall::Act(target.clone())));
    }

    /// Take back a thread's permission to use a paired profile (P680).
    pub fn target_browser_revoke(&mut self, target: &TargetId, pairing: &str, thread: &hird_protocol::ThreadId) {
        let op = self.op_id();
        self.routed(target, m::TARGET_BROWSER_REVOKE, json!({ "opId": op, "pairing": pairing, "threadId": thread }),
            Call::TargetBrowser(TbCall::Act(target.clone())));
    }

    /// Start a profile that is not running (`--profile-directory`, no other switch).
    pub fn target_browser_open_profile(&mut self, target: &TargetId, browser: &str, dir: &str) {
        let op = self.op_id();
        self.routed(target, m::TARGET_BROWSER_OPEN, json!({ "opId": op, "browser": browser, "profileDir": dir }),
            Call::TargetBrowser(TbCall::Act(target.clone())));
    }

    /// The thread's browser uses this paired profile, or (`None`) stops using the target, which
    /// closes its tabs there.
    pub fn target_browser_use(&mut self, key: &ThreadKey, pairing: Option<&str>) {
        // Assumed until the answer, so a pass in between does not undo what the user just chose.
        if let Some(s) = self.state.target_browser.threads.get_mut(key) {
            s.pairing = pairing.map(str::to_owned);
        }
        let op = self.op_id();
        self.routed(&key.target, m::TARGET_BROWSER_USE, json!({ "opId": op, "threadId": key.thread, "pairing": pairing }),
            Call::TargetBrowser(TbCall::ThreadOp(key.clone())));
    }

    fn target_tab_action(&mut self, key: &ThreadKey, action: BrowserAction) {
        let op = self.op_id();
        self.routed(&key.target, m::TARGET_BROWSER_TAB, json!({ "opId": op, "threadId": key.thread, "action": action }),
            Call::TargetBrowser(TbCall::ThreadOp(key.clone())));
    }

    pub fn target_tab_open(&mut self, key: &ThreadKey, url: &str) {
        self.target_tab_action(key, BrowserAction::Open(BrowserOpenParams { url: url.to_owned() }));
    }

    pub fn target_tab_close(&mut self, key: &ThreadKey, tab: &str) {
        self.target_tab_action(key, BrowserAction::Close(BrowserTabParams { tab: tab.to_owned() }));
    }

    pub fn target_tab_navigate(&mut self, key: &ThreadKey, tab: &str, url: &str) {
        self.target_tab_action(key, BrowserAction::Navigate(BrowserNavigateParams { tab: tab.to_owned(), url: Some(url.to_owned()), history: None }));
    }

    pub fn target_tab_history(&mut self, key: &ThreadKey, tab: &str, history: BrowserHistory) {
        self.target_tab_action(key, BrowserAction::Navigate(BrowserNavigateParams { tab: tab.to_owned(), url: None, history: Some(history) }));
    }

    /// Show a thread's tab here: a cast with this window's view. Returns the cast id; an existing
    /// cast of the same tab is kept, with its view updated through the next input.
    pub fn target_cast(&mut self, key: &ThreadKey, tab: &str, viewport: TargetBrowserViewport) -> String {
        // An ended cast stays, with its reason, until the user shows the tab again (which
        // forgets it); it is never restarted by itself.
        if let Some((id, _)) = self.state.target_browser.cast_of(key, tab) {
            let id = id.clone();
            let cast = self.state.target_browser.casts.get_mut(&id).expect("found");
            if cast.ended.is_none() && cast.viewport != viewport {
                cast.viewport = viewport.clone();
                cast.new_viewport = Some(viewport);
            }
            return id;
        }
        self.state.target_browser.next_cast += 1;
        let id = format!("{}-{}-{}", self.state.client_id.clone().unwrap_or_default(), self.run, self.state.target_browser.next_cast);
        self.state.target_browser.casts.insert(id.clone(), Cast::new(key.clone(), tab.to_owned(), viewport.clone()));
        self.routed(&key.target, m::TARGET_BROWSER_CAST, json!({ "cast": id, "threadId": key.thread, "tab": tab, "viewport": viewport }),
            Call::TargetBrowser(TbCall::Cast(id.clone())));
        // Its pictures on the desktop picture path where the front end and the hub can (P748); a
        // hub that cannot answers method_not_found and the JPEG frames go on.
        if self.state.target_browser.tile_pictures {
            self.request(attach::names::TARGET_BROWSER_PICTURES, json!(attach::TargetBrowserPicturesParams {
            target: key.target.clone(), cast: id.clone(), paced_pictures: true,
        }), Call::TargetBrowser(TbCall::Pictures(id.clone())));
        }
        id
    }

    /// Stop showing a cast (the tab is hidden or closed here).
    pub fn target_uncast(&mut self, cast: &str) {
        let Some(c) = self.state.target_browser.casts.remove(cast) else { return };
        if let Some(stream) = c.pictures {
            self.link.pace_stream(stream, false);
            self.request(attach::names::DESKTOP_HIDE, json!(attach::DesktopStreamParams { stream }), Call::TargetBrowser(TbCall::Quiet(cast.to_owned())));
        }
        if c.ended.is_none() {
            self.routed(&c.key.target, m::TARGET_BROWSER_UNCAST, json!({ "cast": cast }), Call::TargetBrowser(TbCall::Quiet(cast.to_owned())));
        }
    }

    /// The newest frame of a cast, for the front end to draw; call [`Self::target_frame_drawn`]
    /// once it is on screen.
    pub fn target_take_frame(&mut self, cast: &str) -> Option<CastFrame> {
        let c = self.state.target_browser.casts.get_mut(cast)?;
        let f = c.frame.take()?;
        c.drawing = Some(f.seq);
        Some(f)
    }

    /// The frame is on screen: the next may come (one in flight).
    pub fn target_frame_drawn(&mut self, cast: &str, seq: u64) {
        let Some(c) = self.state.target_browser.casts.get_mut(cast) else { return };
        if c.drawing != Some(seq) {
            return;
        }
        c.drawing = None;
        let target = c.key.target.clone();
        self.routed(&target, m::TARGET_BROWSER_FRAME_ACK, json!({ "cast": cast, "seq": seq }), Call::TargetBrowser(TbCall::Quiet(cast.to_owned())));
    }

    /// The user takes the cast tab from its agent (`take`), or hands it back (P735).
    pub fn target_agent_control(&mut self, cast: &str, take: bool) {
        let Some(c) = self.state.target_browser.casts.get_mut(cast).filter(|c| c.ended.is_none()) else { return };
        if take {
            // What the user captured while the agent acted would not reach the page anyway.
            c.input.clear();
        }
        let target = c.key.target.clone();
        self.routed(&target, m::TARGET_BROWSER_AGENT_CONTROL, json!({ "cast": cast, "take": take }), Call::TargetBrowser(TbCall::Quiet(cast.to_owned())));
    }

    /// The pieces of the next whole desktop picture of a cast on the desktop picture path
    /// (P748), for the front end to decode; call [`Self::target_picture_drawn`] once it is
    /// on screen. `None` while one is being drawn or none is whole yet.
    pub fn target_take_picture(&mut self, cast: &str) -> Option<(hird_protocol::StreamId, Vec<Vec<u8>>)> {
        let c = self.state.target_browser.casts.get_mut(cast)?;
        let stream = c.pictures?;
        if c.picture_drawing {
            return None;
        }
        let end = c.picture_pieces.iter().position(|p| p.first() == Some(&attach::DesktopFrame::TILES_END))?;
        let pieces: Vec<Vec<u8>> = c.picture_pieces.drain(..=end).collect();
        c.picture_drawing = true;
        Some((stream, pieces))
    }

    /// The picture is on screen (or could not be decoded): the next may come.
    pub fn target_picture_drawn(&mut self, cast: &str) {
        let Some(c) = self.state.target_browser.casts.get_mut(cast) else { return };
        let Some(stream) = c.pictures.filter(|_| c.picture_drawing) else { return };
        c.picture_drawing = false;
        self.request(attach::names::DESKTOP_FRAME_ACK, json!(attach::DesktopStreamParams { stream }), Call::TargetBrowser(TbCall::Quiet(cast.to_owned())));
    }

    /// The front end could not decode a cast's picture: its pictures stop and its JPEG frames
    /// come again (the hub sends them once the stream is hidden).
    pub fn target_pictures_failed(&mut self, stream: hird_protocol::StreamId) {
        let Some((id, c)) = self.state.target_browser.casts.iter_mut().find(|(_, c)| c.pictures == Some(stream)) else { return };
        let id = id.clone();
        c.pictures = None;
        c.picture_pieces.clear();
        c.picture_drawing = false;
        self.link.pace_stream(stream, false);
        self.request(attach::names::DESKTOP_HIDE, json!(attach::DesktopStreamParams { stream }), Call::TargetBrowser(TbCall::Quiet(id)));
    }

    /// Data on a cast's picture stream.
    pub(super) fn target_picture_data(&mut self, stream: hird_protocol::StreamId, bytes: Vec<u8>) {
        let Some(c) = self.state.target_browser.casts.values_mut().find(|c| c.pictures == Some(stream)) else { return };
        // Pieces past a few whole pictures mean the front end stopped drawing: keep it bounded.
        if c.picture_pieces.len() < 4096 {
            c.picture_pieces.push_back(bytes);
        }
    }

    /// A sample the front end captured, with its capture time from [`Cast::clock_ms`].
    pub fn target_input(&mut self, cast: &str, sample: TargetBrowserInput) {
        if let Some(c) = self.state.target_browser.casts.get_mut(cast).filter(|c| c.ended.is_none()) {
            c.input.push(sample);
        }
    }

    /// Send the samples captured during this frame, one message per cast (P625: batched on the
    /// wire, replayed by `hirdd` at their captured spacing).
    pub fn target_flush_input(&mut self) {
        let mut out = Vec::new();
        for (id, c) in &mut self.state.target_browser.casts {
            if c.input.is_empty() && c.new_viewport.is_none() {
                continue;
            }
            let samples = std::mem::take(&mut c.input);
            let viewport = c.new_viewport.take();
            out.push((c.key.target.clone(), id.clone(), samples, viewport));
        }
        for (target, cast, samples, viewport) in out {
            self.routed(&target, m::TARGET_BROWSER_INPUT, json!({ "cast": cast, "viewport": viewport, "samples": samples }),
                Call::TargetBrowser(TbCall::Quiet(cast)));
        }
    }

    /// A routed notification of the target browser. Returns whether it was one.
    pub(super) fn on_target_browser_note(&mut self, target: &TargetId, method: &str, params: Value) -> bool {
        let tb = &mut self.state.target_browser;
        match method {
            m::TARGET_BROWSER_CHANGED => {
                if let Ok(list) = serde_json::from_value::<TargetBrowserListResult>(params) {
                    tb.lists.insert(target.clone(), list);
                }
                // A profile connecting or leaving changes where agents of threads without a
                // chosen profile go (`servesAgents`, P746), and `hirdd` sends those threads no
                // `tabsChanged`: ask their state again (the shown thread's, when next drawn).
                let implicit: Vec<ThreadKey> = tb.threads.iter()
                    .filter(|(k, s)| &k.target == target && s.pairing.is_none()).map(|(k, _)| k.clone()).collect();
                tb.asked_threads.retain(|k| !implicit.contains(k));
            }
            m::TARGET_BROWSER_TABS_CHANGED => {
                if let Ok(s) = serde_json::from_value::<TargetBrowserThreadState>(params) {
                    tb.threads.insert(ThreadKey::new(target.clone(), s.thread_id.clone()), s);
                }
            }
            m::TARGET_BROWSER_FRAME => {
                let Ok(f) = serde_json::from_value::<TargetBrowserFrame>(params) else { return true };
                let Some(c) = tb.casts.get_mut(&f.cast) else { return true };
                // A JPEG frame for a cast on the picture path: the hub left that path (it closed
                // the stream, or this client hid it), so the front end draws JPEG frames again.
                if let Some(stream) = c.pictures.take() {
                    c.picture_pieces.clear();
                    c.picture_drawing = false;
                    self.link.pace_stream(stream, false);
                }
                if let Some(jpeg) = decode_base64(&f.data) {
                    c.frame = Some(CastFrame { seq: f.seq, jpeg, width: f.width, height: f.height });
                }
            }
            m::TARGET_BROWSER_CAST_STATE => {
                let Ok(s) = serde_json::from_value::<TargetBrowserCastState>(params) else { return true };
                if let Some(c) = tb.casts.get_mut(&s.cast) {
                    c.apply(s);
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn on_target_browser_result(&mut self, call: TbCall, result: Value) {
        let tb = &mut self.state.target_browser;
        match call {
            TbCall::List(target) => {
                tb.asked_lists.retain(|t| t != &target);
                if let Ok(list) = serde_json::from_value::<TargetBrowserListResult>(result) {
                    tb.lists.insert(target, list);
                }
            }
            TbCall::Thread(key) | TbCall::ThreadOp(key) => {
                if let Ok(s) = serde_json::from_value::<TargetBrowserThreadState>(result) {
                    tb.threads.insert(key, s);
                }
            }
            TbCall::Pair(target) => {
                if let Ok(r) = serde_json::from_value::<TargetBrowserPairResult>(result) {
                    tb.codes.insert(target, (r.code, r.expires_at));
                }
            }
            TbCall::Suggest(key, tab, text, seq) => {
                // Answers can arrive out of order: one older than the answer shown is stale.
                let Some(s) = tb.suggest.as_mut().filter(|s| s.key == key && s.tab == tab && seq > s.since && seq > s.shown) else { return };
                // An answer for text the user has since changed is kept only until the next.
                let Ok(r) = serde_json::from_value::<hird_protocol::TargetBrowserSuggestResult>(result) else { return };
                if s.text.starts_with(text.as_str()) || s.text == text {
                    s.shown = seq;
                    s.answered = text;
                    if s.items != r.suggestions {
                        s.items = r.suggestions;
                        s.highlight = None;
                    }
                }
            }
            TbCall::Pictures(cast) => {
                if let Ok(r) = serde_json::from_value::<attach::TargetBrowserPicturesResult>(result) {
                    let installed = r.paced_pictures && self.link.pace_stream(r.stream, true);
                    match self.state.target_browser.casts.get_mut(&cast) {
                        Some(c) if installed => c.pictures = Some(r.stream),
                        // Gone meanwhile, or this link cannot reassemble paced pictures: JPEG frames.
                        _ => {
                            self.link.pace_stream(r.stream, false);
                            self.request(attach::names::DESKTOP_HIDE, json!(attach::DesktopStreamParams { stream: r.stream }), Call::TargetBrowser(TbCall::Quiet(cast)));
                        }
                    }
                }
            }
            TbCall::Act(_) | TbCall::Cast(_) | TbCall::Quiet(_) => {}
        }
    }

    pub(super) fn on_target_browser_error(&mut self, call: TbCall, error: &ErrorObject) {
        match call {
            // An older hub: the frames stay JPEG, nothing to tell the user.
            TbCall::Pictures(_) => {}

            // Not asked again until the target reconnects: a failing answer must not loop.
            TbCall::List(_) | TbCall::Thread(_) => {}
            // No suggestions, and no error: the field works as before.
            TbCall::Suggest(..) => {}
            TbCall::Pair(_) | TbCall::Act(_) => self.error(None, error.message.clone()),
            TbCall::ThreadOp(key) => {
                // What this window assumed is dropped; the thread's state is asked again.
                self.state.target_browser.threads.remove(&key);
                self.state.target_browser.asked_threads.retain(|k| k != &key);
                self.error(Some(key), error.message.clone());
            }
            TbCall::Cast(cast) | TbCall::Quiet(cast) => {
                if let Some(c) = self.state.target_browser.casts.get_mut(&cast) {
                    c.ended.get_or_insert_with(|| error.message.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::HubLink;
    use hird_protocol::{ClientId, ThreadId, rpc::Message};

    struct Silent;
    impl HubLink for Silent {
        fn send(&mut self, _: Message) {}
        fn poll(&mut self) -> Option<Message> {
            None
        }
    }

    fn answer(text: &str, urls: &[&str]) -> Value {
        json!({ "text": text, "suggestions": urls.iter().map(|u| json!({ "url": u, "title": "" })).collect::<Vec<_>>() })
    }

    /// An answer that arrives after a newer one never replaces it (P737).
    #[test]
    fn an_older_suggestion_answer_never_replaces_a_newer_one() {
        let mut client = Client::new(Box::new(Silent), "test", ClientId::new("suggest"));
        let key = ThreadKey::new(TargetId::new("t"), ThreadId::new("th"));
        client.state.target_browser.suggest = Some(AddressSuggest {
            key: key.clone(), tab: String::new(), text: "dev.azure".into(), answered: String::new(), items: Vec::new(),
            highlight: None, due: None, since: 0, shown: 0,
        });
        // Asked "dev" (1), then "dev.azure" (2); the answer to 2 comes first.
        client.on_target_browser_result(TbCall::Suggest(key.clone(), String::new(), "dev.azure".into(), 2),
            answer("dev.azure", &["https://dev.azure.com/a", "https://dev.azure.com/b"]));
        client.on_target_browser_result(TbCall::Suggest(key.clone(), String::new(), "dev".into(), 1),
            answer("dev", &["https://dev.example/"]));
        let s = client.state.target_browser.suggest.as_ref().unwrap();
        assert_eq!(s.answered, "dev.azure");
        assert_eq!(s.visible().len(), 2, "the newer rows stay");
        // In order, an earlier answer is shown until the next arrives.
        client.on_target_browser_result(TbCall::Suggest(key.clone(), String::new(), "dev.azure".into(), 3),
            answer("dev.azure", &["https://dev.azure.com/c"]));
        assert_eq!(client.state.target_browser.suggest.as_ref().unwrap().visible()[0].url, "https://dev.azure.com/c");

        // The field is left with question 5 still out, then edited again: question 6 is the
        // new editing's first, and the late answer to 5 is not taken for it.
        client.target_suggest_close();
        client.state.target_browser.suggest_seq = 5;
        client.state.target_browser.suggest = Some(AddressSuggest {
            key: key.clone(), tab: String::new(), text: "dev.azure".into(), answered: String::new(), items: Vec::new(),
            highlight: None, due: None, since: 5, shown: 5,
        });
        client.on_target_browser_result(TbCall::Suggest(key.clone(), String::new(), "dev".into(), 5),
            answer("dev", &["https://dev.example/"]));
        assert!(client.state.target_browser.suggest.as_ref().unwrap().visible().is_empty(), "an earlier editing's answer is ignored");
        client.on_target_browser_result(TbCall::Suggest(key.clone(), String::new(), "dev.azure".into(), 6),
            answer("dev.azure", &["https://dev.azure.com/d"]));
        assert_eq!(client.state.target_browser.suggest.as_ref().unwrap().visible()[0].url, "https://dev.azure.com/d");
    }

    /// A link that paces streams and records requests and data routes.
    #[derive(Default)]
    struct Pictures {
        requests: Vec<(String, Value)>,
        paced: Vec<(hird_protocol::StreamId, bool)>,
        data: std::collections::VecDeque<(hird_protocol::StreamId, Vec<u8>)>,
    }
    impl HubLink for std::rc::Rc<std::cell::RefCell<Pictures>> {
        fn send(&mut self, m: Message) {
            if let Message::Request { method, params, .. } = m {
                self.borrow_mut().requests.push((method, params));
            }
        }
        fn poll(&mut self) -> Option<Message> {
            None
        }
        fn pace_stream(&mut self, stream: hird_protocol::StreamId, on: bool) -> bool {
            self.borrow_mut().paced.push((stream, on));
            true
        }
        fn poll_data(&mut self) -> Option<(hird_protocol::StreamId, Vec<u8>)> {
            self.borrow_mut().data.pop_front()
        }
    }

    /// Leaving the picture path: a picture the front end cannot decode hides the stream, and a
    /// JPEG frame for a cast on the path (the hub closed it, or the hide took effect) returns
    /// the cast to JPEG frames, so neither front end waits on tiles that no longer come.
    #[test]
    fn a_failed_picture_or_a_jpeg_frame_returns_the_cast_to_jpeg() {
        let link = std::rc::Rc::new(std::cell::RefCell::new(Pictures::default()));
        let mut client = Client::new(Box::new(link.clone()), "test", ClientId::new("pictures"));
        let key = ThreadKey::new(TargetId::new("t"), ThreadId::new("th"));
        let viewport = hird_protocol::TargetBrowserViewport { width: 400, height: 300, scale: 1., mobile: false, touch: false };
        client.state.target_browser.casts.insert("c1".into(), Cast::new(key.clone(), "tb-1".into(), viewport.clone()));
        client.on_target_browser_result(TbCall::Pictures("c1".into()), json!({ "stream": 6, "pacedPictures": true }));
        let stream = hird_protocol::StreamId(6);

        // A picture that could not be decoded: hidden, unpaced, its pieces gone.
        client.state.target_browser.casts.get_mut("c1").unwrap().picture_pieces.push_back(vec![1]);
        client.target_pictures_failed(stream);
        let c = &client.state.target_browser.casts["c1"];
        assert_eq!((c.pictures, c.picture_pieces.len(), c.picture_drawing), (None, 0, false));
        assert_eq!(link.borrow().paced.last(), Some(&(stream, false)));
        assert!(link.borrow().requests.iter().any(|(m, p)| m == attach::names::DESKTOP_HIDE && p["stream"] == 6));

        // The hub closing the stream itself: its next JPEG frame takes the cast off the path.
        client.on_target_browser_result(TbCall::Pictures("c1".into()), json!({ "stream": 8, "pacedPictures": true }));
        client.state.target_browser.casts.get_mut("c1").unwrap().picture_drawing = true;
        assert!(client.on_target_browser_note(&key.target, m::TARGET_BROWSER_FRAME, json!({ "cast": "c1", "seq": 4, "data": "AAAA", "width": 4, "height": 4 })));
        let c = &client.state.target_browser.casts["c1"];
        assert_eq!((c.pictures, c.picture_drawing), (None, false));
        assert_eq!(c.frame.as_ref().map(|f| f.seq), Some(4), "the frame is drawn");
        assert_eq!(link.borrow().paced.last(), Some(&(hird_protocol::StreamId(8), false)));
    }

    /// Only a front end that draws tile pictures asks for them; the phone's pane keeps JPEG.
    #[test]
    fn only_a_front_end_that_draws_tiles_asks_for_them() {
        let asked = |tiles: bool| {
            let link = std::rc::Rc::new(std::cell::RefCell::new(Pictures::default()));
            let mut client = Client::new(Box::new(link.clone()), "test", ClientId::new("pictures"));
            client.state.target_browser.tile_pictures = tiles;
            let key = ThreadKey::new(TargetId::new("t"), ThreadId::new("th"));
            client.target_cast(&key, "tb-1", hird_protocol::TargetBrowserViewport { width: 400, height: 300, scale: 1., mobile: false, touch: false });
            let asked = link.borrow().requests.iter().any(|(m, _)| m == attach::names::TARGET_BROWSER_PICTURES);
            asked
        };
        assert!(asked(true));
        assert!(!asked(false));
    }

    /// A cast on the desktop picture path (P748): the stream is paced, its pieces are taken a
    /// whole picture at a time, acknowledged once drawn, and hidden with the cast.
    #[test]
    fn a_casts_pictures_come_whole_on_its_stream_and_are_acknowledged_once_drawn() {
        use hird_protocol::attach::DesktopFrame;
        let link = std::rc::Rc::new(std::cell::RefCell::new(Pictures::default()));
        let mut client = Client::new(Box::new(link.clone()), "test", ClientId::new("pictures"));
        let key = ThreadKey::new(TargetId::new("t"), ThreadId::new("th"));
        let viewport = hird_protocol::TargetBrowserViewport { width: 400, height: 300, scale: 1., mobile: false, touch: false };
        client.state.target_browser.casts.insert("c1".into(), Cast::new(key, "tb-1".into(), viewport));
        client.on_target_browser_result(TbCall::Pictures("c1".into()), json!({ "stream": 6, "pacedPictures": true }));
        let stream = hird_protocol::StreamId(6);
        assert_eq!(client.state.target_browser.casts["c1"].pictures, Some(stream));
        assert_eq!(link.borrow().paced, vec![(stream, true)]);

        // Two pieces of one picture, then the start of the next: one whole picture is taken.
        for piece in [vec![DesktopFrame::TILES_MORE, 1], vec![DesktopFrame::TILES_END, 2], vec![DesktopFrame::TILES_MORE, 3]] {
            link.borrow_mut().data.push_back((stream, piece));
        }
        client.sort_data();
        assert!(client.take_terminal_data().is_empty(), "picture pieces are not terminal output");
        let (s, pieces) = client.target_take_picture("c1").expect("a whole picture");
        assert_eq!((s, pieces.len()), (stream, 2));
        assert!(client.target_take_picture("c1").is_none(), "one at a time, and the next is not whole");
        let acks = |l: &Pictures| l.requests.iter().filter(|(m, _)| m == attach::names::DESKTOP_FRAME_ACK).count();
        assert_eq!(acks(&link.borrow()), 0);
        client.target_picture_drawn("c1");
        assert_eq!(acks(&link.borrow()), 1);
        client.target_picture_drawn("c1");
        assert_eq!(acks(&link.borrow()), 1, "acknowledged once per picture");

        client.target_uncast("c1");
        assert_eq!(link.borrow().paced.last(), Some(&(stream, false)));
        assert!(link.borrow().requests.iter().any(|(m, p)| m == attach::names::DESKTOP_HIDE && p["stream"] == 6));
    }

    /// A link that cannot pace a stream keeps the JPEG frames, and the hub's stream is hidden.
    #[test]
    fn without_paced_pictures_the_frames_stay_jpeg() {
        let mut client = Client::new(Box::new(Silent), "test", ClientId::new("pictures"));
        let key = ThreadKey::new(TargetId::new("t"), ThreadId::new("th"));
        let viewport = hird_protocol::TargetBrowserViewport { width: 400, height: 300, scale: 1., mobile: false, touch: false };
        client.state.target_browser.casts.insert("c1".into(), Cast::new(key, "tb-1".into(), viewport));
        client.on_target_browser_result(TbCall::Pictures("c1".into()), json!({ "stream": 6, "pacedPictures": true }));
        assert_eq!(client.state.target_browser.casts["c1"].pictures, None);
    }
}
