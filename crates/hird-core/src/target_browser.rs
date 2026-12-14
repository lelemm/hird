//! The browser on the target (P622, P638), as every client draws it: each target's browsers and
//! profiles, each thread's profile and tabs there, and the casts this window shows. egui and
//! Android draw from this model; the requests are in `client/target_browser.rs`.
use std::collections::HashMap;
use std::time::{Duration, Instant};

use hird_protocol::{
    TargetBrowserCastState, TargetBrowserInput, TargetBrowserListResult, TargetBrowserSuggestion, TargetBrowserThreadState,
    TargetBrowserViewport, TargetId,
};

use crate::key::ThreadKey;

/// Everything the window knows about browsers on targets.
#[derive(Clone, Debug, Default)]
pub struct TargetBrowserModel {
    /// `targetBrowser/list`, per target.
    pub lists: HashMap<TargetId, TargetBrowserListResult>,
    /// A thread's profile and tabs (`targetBrowser/tabs`, `tabsChanged`).
    pub threads: HashMap<ThreadKey, TargetBrowserThreadState>,
    /// The last pairing code issued for a target: the code and when it expires (ms since epoch).
    pub codes: HashMap<TargetId, (String, u64)>,
    /// The casts this window shows, by cast id.
    pub casts: HashMap<String, Cast>,
    /// The front end draws casts from desktop tile pictures (P747); without it they stay JPEG.
    pub tile_pictures: bool,
    /// Outstanding profile queries.
    pub(crate) asked_lists: Vec<TargetId>,
    /// Thread snapshots requested on this hub attachment, including completed queries.
    pub(crate) asked_threads: Vec<ThreadKey>,
    pub(crate) next_cast: u64,
    /// The address field being edited and its suggestions (P737), in memory only.
    pub suggest: Option<AddressSuggest>,
    /// Suggestion questions are numbered by this counter, which never goes back, so an answer
    /// from a field the user left is never taken for one of the field's new questions.
    pub(crate) suggest_seq: u64,
}

/// How long typing must pause before the target is asked for suggestions.
pub const SUGGEST_DEBOUNCE: Duration = Duration::from_millis(130);

/// The address field of one target tab while the user types in it (P737). Suggestions come
/// from `targetBrowser/suggest` and live here only, for the field; they are dropped when the
/// field is left.
#[derive(Clone, Debug, PartialEq)]
pub struct AddressSuggest {
    pub key: ThreadKey,
    /// The tab, or empty for a new tab.
    pub tab: String,
    /// What the field holds now.
    pub text: String,
    /// The text the suggestions answer.
    pub answered: String,
    pub items: Vec<TargetBrowserSuggestion>,
    /// The row chosen with the arrow keys, among [`Self::visible`].
    pub highlight: Option<usize>,
    /// When to ask, once typing has paused.
    pub(crate) due: Option<Instant>,
    /// The counter when this editing began: answers to questions asked before it are ignored.
    pub(crate) since: u64,
    /// The number of the answer shown: an answer older than it is ignored, however it arrives.
    pub(crate) shown: u64,
}

impl AddressSuggest {
    /// The rows to show: the answer for this text, or, while a newer answer is on its way, the
    /// previous rows that still match what was typed since.
    pub fn visible(&self) -> Vec<&TargetBrowserSuggestion> {
        let text = self.text.trim();
        if text.is_empty() {
            return Vec::new();
        }
        if self.text == self.answered {
            return self.items.iter().collect();
        }
        let needle = text.to_lowercase();
        if !self.text.starts_with(self.answered.as_str()) || self.answered.trim().is_empty() {
            return Vec::new();
        }
        self.items.iter().filter(|s| s.url.to_lowercase().contains(&needle) || s.title.to_lowercase().contains(&needle)).collect()
    }

    /// The highlighted row's address.
    pub fn chosen(&self) -> Option<&str> {
        self.highlight.and_then(|i| self.visible().get(i).map(|s| s.url.as_str()))
    }

    /// Move the highlight down (`1`) or up (`-1`); past either end, back to the text.
    pub fn step(&mut self, delta: i32) {
        let n = self.visible().len();
        if n == 0 {
            self.highlight = None;
            return;
        }
        self.highlight = match (self.highlight, delta.signum()) {
            (None, 1) => Some(0),
            (None, _) => Some(n - 1),
            (Some(i), 1) if i + 1 < n => Some(i + 1),
            (Some(i), -1) if i > 0 => Some(i - 1),
            _ => None,
        };
    }
}

impl TargetBrowserModel {
    /// The paired profiles of a target, as `(pairing, "Browser · profile", connected)`.
    pub fn paired(&self, target: &TargetId) -> Vec<PairedProfile> {
        let Some(list) = self.lists.get(target) else { return Vec::new() };
        list.browsers
            .iter()
            .flat_map(|b| {
                b.profiles.iter().filter_map(move |p| {
                    p.pairing.as_ref().map(|pairing| PairedProfile {
                        pairing: pairing.id.clone(),
                        label: if b.id == "other" { p.name.clone() } else { format!("{} · {}", b.name, p.name) },
                        connected: p.connected,
                        browser: b.id.clone(),
                        dir: p.dir.clone(),
                        can_open: b.can_open && !p.dir.is_empty(),
                    })
                })
            })
            .collect()
    }

    /// The cast showing a thread's tab, if this window has one.
    pub fn cast_of(&self, key: &ThreadKey, tab: &str) -> Option<(&String, &Cast)> {
        self.casts.iter().find(|(_, c)| &c.key == key && c.tab == tab)
    }
}

/// One paired profile, ready for a menu row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairedProfile {
    pub pairing: String,
    pub label: String,
    pub connected: bool,
    pub browser: String,
    pub dir: String,
    pub can_open: bool,
}

/// One frame of a cast, decoded from base64 but still a JPEG.
#[derive(Clone, Debug)]
pub struct CastFrame {
    pub seq: u64,
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// One cast this window shows.
#[derive(Clone, Debug)]
pub struct Cast {
    pub key: ThreadKey,
    pub tab: String,
    pub viewport: TargetBrowserViewport,
    /// The newest frame not yet taken by the front end.
    pub frame: Option<CastFrame>,
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// An editable element has focus in the page.
    pub editable: bool,
    /// The window on the target is covered or minimized (P634).
    pub stalled: bool,
    /// Why the cast ended, in words.
    pub notice: Option<String>,
    pub ended: Option<String>,
    /// An agent's use of the tab (P735); `None` from a `hirdd` that predates it.
    pub agent: Option<hird_protocol::TargetBrowserAgentState>,
    /// Samples waiting for this frame's flush.
    pub(crate) input: Vec<TargetBrowserInput>,
    /// The viewport to send with the next input, when it changed.
    pub(crate) new_viewport: Option<TargetBrowserViewport>,
    /// A frame was taken and not yet acknowledged.
    pub(crate) drawing: Option<u64>,
    /// Its pictures come as a desktop picture stream (P747): the stream, once the hub gave it.
    pub pictures: Option<hird_protocol::StreamId>,
    /// That stream's pieces not yet taken, in order.
    pub(crate) picture_pieces: std::collections::VecDeque<Vec<u8>>,
    /// A picture was taken and not yet acknowledged.
    pub(crate) picture_drawing: bool,
    pub(crate) started: Instant,
}

impl Cast {
    pub(crate) fn new(key: ThreadKey, tab: String, viewport: TargetBrowserViewport) -> Self {
        Self {
            key, tab, viewport, frame: None, url: String::new(), title: String::new(), loading: false, editable: false,
            stalled: false, notice: None, ended: None, agent: None, input: Vec::new(), new_viewport: None, drawing: None, started: Instant::now(),
            pictures: None, picture_pieces: Default::default(), picture_drawing: false,
        }
    }

    pub(crate) fn apply(&mut self, s: TargetBrowserCastState) {
        if let Some(u) = s.url { self.url = u; }
        if let Some(t) = s.title { self.title = t; }
        if let Some(l) = s.loading { self.loading = l; }
        if let Some(e) = s.editable { self.editable = e; }
        if let Some(st) = s.stalled { self.stalled = st; }
        if s.notice.is_some() { self.notice = s.notice; }
        if s.ended.is_some() { self.ended = s.ended; }
        if s.agent.is_some() { self.agent = s.agent; }
    }

    /// Whether the client offers **Take control** or **Hand back** (P735).
    pub fn agent_controls(&self) -> Option<bool> {
        let a = self.agent.as_ref()?;
        (a.driving || a.user_control).then_some(a.user_control)
    }

    /// Milliseconds on this cast's own clock, for input samples' capture times.
    pub fn clock_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.
    }
}

/// Standard base64 (frames come as base64 JPEG); `None` on anything malformed.
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut acc = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decodes() {
        assert_eq!(decode_base64("/9j/4A==").unwrap(), vec![0xff, 0xd8, 0xff, 0xe0]);
        assert_eq!(decode_base64("aGlyZA").unwrap(), b"hird");
        assert!(decode_base64("a b").is_none());
    }

    #[test]
    fn take_control_is_offered_only_while_an_agent_uses_the_tab() {
        let viewport = TargetBrowserViewport { width: 400, height: 300, scale: 1., mobile: false, touch: false };
        let mut c = Cast::new(ThreadKey::new("local", "t"), "tb-1".into(), viewport);
        assert_eq!(c.agent_controls(), None, "an older hirdd sends no agent state");
        let state = |agent: serde_json::Value| serde_json::from_value::<TargetBrowserCastState>(serde_json::json!({ "cast": "c", "agent": agent })).unwrap();
        c.apply(state(serde_json::json!({ "driving": false, "userControl": false })));
        assert_eq!(c.agent_controls(), None);
        c.apply(state(serde_json::json!({ "driving": true, "userControl": false, "cursor": { "x": 3, "y": 4, "pressed": true } })));
        assert_eq!(c.agent_controls(), Some(false));
        assert_eq!(c.agent.as_ref().and_then(|a| a.cursor).map(|k| (k.x, k.y, k.pressed)), Some((3, 4, true)));
        // A state without `agent` leaves it as it was.
        c.apply(serde_json::from_value(serde_json::json!({ "cast": "c", "loading": true })).unwrap());
        assert_eq!(c.agent_controls(), Some(false));
        c.apply(state(serde_json::json!({ "driving": false, "userControl": true })));
        assert_eq!(c.agent_controls(), Some(true), "Hand back stays offered after the agent stops");
    }
}
