//! One picture stream per visible desktop. Late opens must be hidden too.
use super::{Call, Client};
use crate::desktops::{self, Size};
use crate::desktop_relay;
use hird_protocol::{
    StreamId,
    attach::{names as n, *},
};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Request {
    List,
    Open,
    Command,
}
impl Client {
    fn desktop_request(&mut self, method: &str, value: Value, request: Request) {
        self.request(
            method,
            value,
            Call::Desktop(request, self.desktops.generation),
        );
    }
    pub fn desktop_list(&mut self) {
        self.desktop_request(n::DESKTOP_LIST, json!({}), Request::List);
    }
    pub fn desktop_add(&mut self, key: &DesktopRef) {
        self.desktop_request(n::DESKTOP_ADD, json!(key), Request::Command);
    }
    pub fn desktop_remove(&mut self, key: &DesktopRef) {
        self.desktop_request(n::DESKTOP_REMOVE, json!(key), Request::Command);
    }
    pub fn desktop_select(&mut self, key: DesktopRef) {
        self.desktop_hide();
        self.desktops.selected = Some(key);
    }
    pub fn desktop_open(&mut self, size: Size) {
        self.desktop_open_with_pacing(size, true);
    }

    /// Request a small picture window when this viewer needs low-latency DATA.
    pub fn desktop_open_with_pacing(&mut self, size: Size, paced_pictures: bool) {
        let Some(desktop) = self.desktops.selected.clone() else {
            return;
        };
        if self.desktops.awaiting_resume || self.desktops.opening || self.desktops.stream.is_some() || self.desktops.error.is_some()
        {
            return;
        }
        self.desktops.opening = true;
        let consent = self.teams_consent();
        let calls_mode = self.desktops.entries.get(&desktop).is_some_and(|e| desktops::teams_mode(e) == DesktopTeamsMode::Calls);
        let teams_calls = desktop_relay::offer_calls(desktop_relay::ENGINE, cfg!(windows), calls_mode, consent);
        self.desktop_request(
            n::DESKTOP_OPEN,
            json!(DesktopOpenParams {
                paced_pictures,
                desktop_audio: paced_pictures,
                atomic_pictures: true,
                adaptive_tiles: true,
                client_pointer: true,
                teams_relay: true,
                // Offered only by a viewer with a call engine and local consent (P725, P726).
                teams_calls,
                desktop,
                width: size.width,
                height: size.height,
                scale: size.scale
            }),
            Request::Open,
        );
    }
    pub(super) fn desktop_pointer(&mut self, mut update: DesktopPointerParams) {
        // Open replies and pointer notifications share the ordered RPC channel.
        if Some(update.stream) != self.desktops.stream {
            return;
        }
        if let Some(previous) = self.desktops.pointer.take() {
            update.position = update.position.or(previous.position);
            update.shape = update.shape.or(previous.shape);
        }
        self.desktops.pointer = Some(update);
    }

    pub fn desktop_observe_teams(&mut self, enabled: bool) {
        if let Some(desktop) = self.desktops.selected.clone() {
            self.desktop_request(
                n::DESKTOP_OBSERVE_TEAMS,
                json!(DesktopObserveTeamsParams { desktop, enabled }),
                Request::Command,
            );
        }
    }

    /// Off, observe or calls on the next connection. A hub without `teamsCalls` in its
    /// entries knows only the observe switch, and calls cannot be chosen there.
    pub fn desktop_teams_mode(&mut self, mode: DesktopTeamsMode) {
        let Some(desktop) = self.desktops.selected.clone() else { return };
        let calls_known = self.desktops.entries.get(&desktop).is_some_and(|e| e.teams_calls.is_some());
        if calls_known {
            self.desktop_request(n::DESKTOP_TEAMS_MODE, json!(DesktopTeamsModeParams { desktop, mode }), Request::Command);
        } else if mode != DesktopTeamsMode::Calls {
            self.desktop_observe_teams(mode == DesktopTeamsMode::Observe);
        }
    }

    /// The user's consent on this device to answer Teams' media offer (P726).
    pub fn teams_consent(&mut self) -> bool {
        let known = self.link.teams_consent();
        self.desktops.consent = known;
        known == Some(true)
    }

    /// Given or withdrawn on this device; offered at the next connection. Withdrawing ends a
    /// running calls relay at once, which closes its opening so Teams falls back.
    pub fn desktop_teams_consent(&mut self, granted: bool) {
        self.link.set_teams_consent(granted);
        self.desktops.consent = Some(granted);
        if !granted && self.desktops.relay_calls {
            self.stop_desktop_relay();
        }
    }

    /// Calls can be chosen for the selected desktop on this viewer (P726).
    pub fn teams_calls_available(&self) -> bool {
        self.desktops.current().is_some_and(|e| desktops::teams_calls_unavailable(e).is_none())
    }

    /// True only while a Teams call on this device has audio running (always false with the
    /// preflight). The RDP sound path gates on this.
    pub fn teams_audio_active(&self) -> bool {
        self.desktops.teams_audio_active()
    }

    /// The trace the owner may copy; counts and timings only with diagnostic telemetry on.
    pub fn teams_trace(&self) -> Option<String> {
        self.desktops.teams_trace(self.state.hub.diagnostic_telemetry == Some(true))
    }

    pub(super) fn stop_desktop_relay(&mut self) {
        if let Some(stream) = self.desktops.relay_stream.take() {
            self.link.stop_relay(stream);
        }
        self.desktops.relay_view = None;
        self.desktops.relay_calls = false;
        self.desktops.teams_notice = None;
    }

    pub(super) fn poll_desktop_relay(&mut self) -> bool {
        // The device file is read off the UI thread; show its answer once it arrives. After
        // that the value changes only through desktop_teams_consent, so the link is not asked
        // again on every pump (two locks per frame for a value that does not change).
        if self.desktops.selected.is_some() && self.desktops.consent.is_none() {
            self.teams_consent();
            return self.desktops.consent.is_some();
        }
        if let Some(stream) = self.desktops.relay_stream
            && let Some(view) = self.link.relay_view(stream)
            && self.desktops.relay_view.as_ref() != Some(&view)
        {
            self.desktops.relay_view = Some(view);
            return true;
        }
        false
    }

    pub fn desktop_mute(&mut self, muted: bool) {
        let Some(key) = self.desktops.selected.clone() else { return };
        let Some(audio) = &mut self.desktops.audio else { return };
        audio.muted = muted;
        if muted {
            self.desktops.muted.insert(key);
        } else {
            self.desktops.muted.remove(&key);
        }
        self.desktop_audio_setting(Some(muted), None);
    }

    /// Suspend a failed output only until Retry or the next session.
    /// Do not change the viewer’s explicit mute preference.
    pub fn desktop_pause_audio(&mut self) {
        if let Some(audio) = &mut self.desktops.audio {
            audio.muted = true;
            self.desktop_audio_setting(Some(true), None);
        }
    }

    pub fn desktop_audio_remote(&mut self, remote: bool) {
        self.desktop_audio_setting(None, Some(remote));
    }

    fn desktop_audio_setting(&mut self, muted: Option<bool>, remote: Option<bool>) {
        if self.desktops.audio.is_some() && let Some(stream) = self.desktops.stream {
            self.desktop_request(n::DESKTOP_AUDIO, json!(DesktopAudioParams { stream, muted, remote }), Request::Command);
        }
    }

    pub fn desktop_answer(&mut self, answer: DesktopAnswer) {
        if let Some(desktop) = self.desktops.selected.clone() {
            self.desktop_request(
                n::DESKTOP_ANSWER,
                json!(DesktopAnswerParams { desktop, answer }),
                Request::Command,
            );
        }
    }
    pub fn desktop_disconnect(&mut self) {
        if let Some(key) = self.desktops.selected.clone() {
            self.desktop_hide();
            self.desktop_request(n::DESKTOP_DISCONNECT, json!(key), Request::Command);
        }
    }
    pub fn desktop_input(&mut self, inputs: Vec<DesktopInput>) {
        if let Some(stream) = self.desktops.stream
            && !inputs.is_empty()
        {
            self.desktop_request(
                n::DESKTOP_INPUT,
                json!(DesktopInputParams { stream, inputs }),
                Request::Command,
            );
        }
    }
    pub fn desktop_release(&mut self) {
        if std::mem::take(&mut self.desktops.keyboard) {
            self.desktop_input(vec![DesktopInput::ReleaseAll]);
        }
    }
    pub fn desktop_resize(&mut self, size: Size) {
        if let Some(stream) = self.desktops.stream {
            self.desktops.layout(crate::desktops::LayoutEvent::Requested, std::time::Instant::now());
            self.desktop_request(
                n::DESKTOP_RESIZE,
                json!(DesktopResizeParams {
                    stream,
                    width: size.width,
                    height: size.height,
                    scale: size.scale
                }),
                Request::Command,
            );
        }
    }
    pub fn desktop_ack(&mut self, stream: StreamId) {
        if self.desktops.stream == Some(stream) {
            self.desktop_request(
                n::DESKTOP_FRAME_ACK,
                json!(DesktopStreamParams { stream }),
                Request::Command,
            );
        }
    }
    fn hide_stream(&mut self, stream: StreamId) {
        self.desktop_request(
            n::DESKTOP_HIDE,
            json!(DesktopStreamParams { stream }),
            Request::Command,
        );
    }
    pub fn desktop_hide(&mut self) {
        self.stop_desktop_relay();
        self.desktop_release();
        self.desktops.generation += 1;
        self.desktops.selected = None;
        self.desktops.awaiting_resume = false;
        self.desktops.direct_touch = false;
        self.desktops.opening = false;
        self.desktops.frames.clear();
        self.desktops.pointer = None;
        self.desktops.audio = None;
        self.desktops.error = None;
        self.desktops.resize = Default::default();
        if let Some(stream) = self.desktops.stream.take() {
            self.link.pace_pictures(None);
            self.hide_stream(stream);
        }
    }
    /// The shown desktop is `entry`'s session: an open joined a live session through another
    /// route, or the hub moved this stream there. All answers, disconnect and the local thread
    /// preference now use its primary key.
    fn desktop_adopt(&mut self, entry: DesktopEntry) {
        let key = entry.desktop.clone();
        if let Some(requested) = self.desktops.selected.replace(key.clone())
            && requested != key
        {
            if let Some(e) = self.desktops.entries.get_mut(&requested) {
                e.same_as = Some(key.clone());
            }
            if let Some(thread) = self.desktops.threads.get(&requested).cloned() {
                self.desktops.threads.insert(key.clone(), thread);
            }
        }
        self.desktops.entries.insert(key, entry);
        self.desktops.refresh_audio();
    }

    /// `hub/desktop/moved`: the hub joined this window's stream to the same machine's session.
    pub(super) fn desktop_moved(&mut self, p: DesktopMovedParams) {
        if self.desktops.stream == Some(p.stream) {
            self.stop_desktop_relay();
            self.desktop_adopt(p.desktop);
        }
    }

    pub(super) fn desktop_reply(
        &mut self,
        request: Request,
        generation: u64,
        result: Result<Value, String>,
    ) {
        let current = self.desktops.generation == generation;
        if current && request == Request::Open {
            self.desktops.opening = false;
        }
        let value = match result {
            Ok(value) => value,
            Err(message) => {
                if current {
                    self.desktops.error = Some(message);
                }
                return;
            }
        };
        match request {
            Request::List => {
                if let Ok(list) = serde_json::from_value::<DesktopListResult>(value) {
                    self.desktops.entries = list
                        .desktops
                        .into_iter()
                        .map(|e| (e.desktop.clone(), e))
                        .collect();
                    if std::mem::take(&mut self.desktops.awaiting_resume)
                        && !self.desktops.current().is_some_and(|e| e.state == DesktopState::Connected)
                    {
                        self.desktops.selected = None;
                    }
                    self.desktops.refresh_audio();
                }
            }
            Request::Open => match serde_json::from_value::<DesktopOpenResult>(value) {
                Ok(p) if current => {
                    if p.paced_pictures && !self.link.pace_pictures(Some(p.stream)) {
                        self.hide_stream(p.stream);
                        self.desktops.error = Some("Could not start the desktop picture stream.".into());
                        return;
                    }
                    self.desktops.audio = (p.paced_pictures && p.desktop_audio).then(|| crate::desktops::DesktopAudioState {
                        muted: self.desktops.muted.contains(&p.desktop.desktop),
                        remote: p.desktop.audio_remote,
                        active_remote: p.desktop.active_audio_remote,
                    });
                    self.desktop_adopt(p.desktop);
                    self.desktops.stream = Some(p.stream);
                    if self.desktops.audio.is_some_and(|a| a.muted) {
                        self.desktop_audio_setting(Some(true), None);
                    }
                    self.desktops.frames.retain(|s, _| *s == p.stream);
                    if let Some(stream) = p.relay_stream
                        && p.stream.0 & RELAY_STREAM_BIT == 0
                        && stream.0 == (p.stream.0 | RELAY_STREAM_BIT)
                    {
                        // A calls grant only answers an offer this viewer made.
                        let calls = p.teams_calls && self.desktops.consent == Some(true) && desktop_relay::ENGINE && !cfg!(windows);
                        if self.link.start_relay(stream, calls) {
                            self.desktops.relay_stream = Some(stream);
                            self.desktops.relay_calls = calls;
                        } else {
                            self.desktops.relay_view = Some(desktop_relay::RelayView {
                                status: "Teams relay unavailable.".into(),
                                ..Default::default()
                            });
                        }
                    }
                }
                Ok(p) => self.hide_stream(p.stream),
                Err(_) if current => {
                    self.desktops.error = Some("Could not read the desktop response.".into());
                }
                Err(_) => {}
            },
            Request::Command => {}
        }
    }
    /// Attach data can beat the JSON reply when joining a running session.
    /// Keep all tiles of the first picture until open resolves. Data sorted before
    /// the reply can also reach the terminal dispatch just after the reply.
    pub fn desktop_early_data(&mut self, stream: StreamId, bytes: Vec<u8>) {
        if (self.desktops.stream == Some(stream)
            || self.desktops.opening
                && (self.desktops.frames.len() < 4 || self.desktops.frames.contains_key(&stream)))
            && (DesktopFrame::decode(&bytes).is_some() || DesktopFrame::tile_piece(&bytes))
        {
            self.desktops
                .frames
                .entry(stream)
                .or_default()
                .push_back(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::HubLink;
    use hird_protocol::{ClientId, rpc::Message};
    use std::{cell::RefCell, rc::Rc};
    struct Capture(Rc<RefCell<Vec<String>>>);
    impl HubLink for Capture {
        fn pace_pictures(&mut self, _: Option<StreamId>) -> bool { true }
        fn send(&mut self, m: Message) {
            if let Message::Request { method, .. } = m {
                self.0.borrow_mut().push(method);
            }
        }
        fn poll(&mut self) -> Option<Message> {
            None
        }
    }

    #[derive(Default)]
    struct RelayLink {
        requests: Vec<(String, Value)>,
        routes: Vec<(StreamId, bool)>,
        calls: Vec<bool>,
        consent: bool,
        /// The stored choice is still being read.
        unread: bool,
        consent_reads: usize,
        input: Vec<(StreamId, Vec<u8>)>,
    }

    impl HubLink for Rc<RefCell<RelayLink>> {
        fn send(&mut self, m: Message) {
            if let Message::Request { method, params, .. } = m {
                self.borrow_mut().requests.push((method, params));
            }
        }
        fn poll(&mut self) -> Option<Message> {
            None
        }
        fn start_relay(&mut self, stream: StreamId, calls: bool) -> bool {
            self.borrow_mut().routes.push((stream, true));
            self.borrow_mut().calls.push(calls);
            true
        }
        fn teams_consent(&mut self) -> Option<bool> {
            let mut l = self.borrow_mut();
            l.consent_reads += 1;
            (!l.unread).then_some(l.consent)
        }
        fn set_teams_consent(&mut self, granted: bool) {
            self.borrow_mut().consent = granted;
        }
        fn stop_relay(&mut self, stream: StreamId) {
            self.borrow_mut().routes.push((stream, false));
        }
        fn relay_view(&mut self, _: StreamId) -> Option<crate::desktop_relay::RelayView> {
            Some(crate::desktop_relay::RelayView { status: "Waiting".into(), ..Default::default() })
        }
        fn poll_data(&mut self) -> Option<(StreamId, Vec<u8>)> {
            self.borrow_mut().input.pop()
        }
    }

    fn open_calls_desktop(client: &mut Client, calls_mode: bool) {
        let id = crate::desktops::address("lab".into(), "host").unwrap();
        let entry: DesktopEntry = serde_json::from_value(json!({
            "target":"lab","host":"host","port":3389,"kind":"typed","state":"connected",
            "observeTeams":true, "teamsCalls": calls_mode
        }))
        .unwrap();
        client.desktops.entries.insert(id.clone(), entry);
        client.desktop_select(id);
        client.desktop_open(Size { width: 1024, height: 768, scale: None });
        let generation = client.desktops.generation;
        client.desktop_reply(Request::Open, generation, Ok(json!({"stream":2,"relayStream":2 | RELAY_STREAM_BIT,
            "teamsCalls": true, "desktop":{"target":"lab","host":"host","port":3389,"kind":"typed",
            "state":"connected","observeTeams":true,"teamsCalls":calls_mode}})));
    }

    #[test]
    fn consent_is_read_from_the_link_until_known_never_on_every_pump() {
        let link = Rc::new(RefCell::new(RelayLink { unread: true, ..RelayLink::default() }));
        let mut client = Client::new(Box::new(link.clone()), "test", ClientId::new("consent"));
        client.desktop_select(crate::desktops::address("lab".into(), "host").unwrap());
        // While the device file is being read, each pump asks once and shows nothing new.
        assert!(!client.poll_desktop_relay());
        assert!(!client.poll_desktop_relay());
        assert_eq!(link.borrow().consent_reads, 2);
        // The stored answer arrives: shown once, then the link is not asked again.
        link.borrow_mut().unread = false;
        link.borrow_mut().consent = true;
        assert!(client.poll_desktop_relay());
        assert!(client.desktops.teams_consent());
        let reads = link.borrow().consent_reads;
        for _ in 0..100 {
            assert!(!client.poll_desktop_relay());
        }
        assert_eq!(link.borrow().consent_reads, reads, "no per-pump consent reads");
        // A choice on this device still lands at once.
        client.desktop_teams_consent(false);
        assert!(!client.desktops.teams_consent());
    }

    #[test]
    fn calls_are_offered_only_after_local_consent_in_calls_mode_on_an_engine_build() {
        let link = Rc::new(RefCell::new(RelayLink::default()));
        let mut client = Client::new(Box::new(link.clone()), "test", ClientId::new("calls"));
        let offered = |link: &Rc<RefCell<RelayLink>>| {
            link.borrow().requests.iter().rev().find(|(m, _)| m == n::DESKTOP_OPEN).map(|(_, p)| p["teamsCalls"] == true).unwrap()
        };
        // Calls mode without consent: observe only.
        open_calls_desktop(&mut client, true);
        assert!(!offered(&link));
        assert_eq!(link.borrow().calls.last(), Some(&false), "a grant without our offer is never hosted as calls");
        client.desktop_hide();
        // Consent without calls mode: observe only.
        client.desktop_teams_consent(true);
        assert!(link.borrow().consent, "consent is kept by the link, on this device");
        open_calls_desktop(&mut client, false);
        assert!(!offered(&link));
        client.desktop_hide();
        // Both: offered on an engine build that is not Windows.
        open_calls_desktop(&mut client, true);
        let expected = crate::desktop_relay::ENGINE && !cfg!(windows);
        assert_eq!(offered(&link), expected);
        assert_eq!(client.teams_calls_available(), expected);
        assert_eq!(client.desktops.teams_calls_granted(), expected);
        assert!(!client.teams_audio_active());
        // Withdrawing consent ends a calls relay at once.
        let before = link.borrow().routes.len();
        client.desktop_teams_consent(false);
        if expected {
            assert_eq!(link.borrow().routes.len(), before + 1);
            assert!(!client.desktops.teams_calls_granted());
        }
    }

    #[test]
    fn relay_follows_only_a_granted_current_open_and_never_reaches_other_consumers() {
        let link = Rc::new(RefCell::new(RelayLink::default()));
        let mut client = Client::new(Box::new(link.clone()), "test", ClientId::new("observer"));
        client.desktop_select(crate::desktops::address("lab".into(), "host").unwrap());
        client.desktop_open(Size {
            width: 1024,
            height: 768,
            scale: None,
        });
        assert_eq!(link.borrow().requests.last().unwrap().1["teamsRelay"], true);
        let relay = StreamId(2 | RELAY_STREAM_BIT);
        let generation = client.desktops.generation;
        let reply = json!({"stream":2,"relayStream":relay,"desktop":{
            "target":"lab","host":"host","port":3389,"kind":"typed","state":"connected",
            "observeTeams":true
        }});
        let mut stale = reply.clone();
        stale["stream"] = json!(1);
        stale["relayStream"] = json!(1 | RELAY_STREAM_BIT);
        client.desktop_reply(Request::Open, generation - 1, Ok(stale));
        assert!(link.borrow().routes.is_empty());
        let check_drop = |client: &mut Client| {
            link.borrow_mut().input.push((relay, vec![1, 2, 3]));
            assert!(client.take_terminal_data().is_empty());
            assert!(client.take_tunnel_data().is_empty());
            assert!(client.desktops.frames.is_empty());
        };
        check_drop(&mut client);
        client.desktop_reply(Request::Open, generation, Ok(reply));
        assert_eq!(link.borrow().routes, [(relay, true)]);
        assert!(client.poll_desktop_relay());
        assert!(!client.poll_desktop_relay());
        assert_eq!(client.desktops.teams_status(), Some("Waiting"));
        check_drop(&mut client);

        link.borrow_mut().requests.clear();
        client.desktop_observe_teams(false);
        assert_eq!(
            link.borrow().requests,
            [(
                n::DESKTOP_OBSERVE_TEAMS.into(),
                json!({"target":"lab","host":"host","port":3389,"enabled":false})
            )]
        );
        assert_eq!(client.desktops.stream, Some(StreamId(2)));
        assert_eq!(link.borrow().routes, [(relay, true)]);
        client.desktop_hide();
        assert_eq!(link.borrow().routes, [(relay, true), (relay, false)]);
        assert_eq!(client.desktops.teams_status(), None);
        check_drop(&mut client);
    }

    #[test]
    fn ignores_mismatched_relay_grants_and_stops_on_rebind() {
        let link = Rc::new(RefCell::new(RelayLink::default()));
        let mut client = Client::new(Box::new(link.clone()), "test", ClientId::new("observer"));
        let key = crate::desktops::address("lab".into(), "host").unwrap();
        for relay in [
            StreamId(2),
            StreamId(3 | RELAY_STREAM_BIT),
            StreamId(2 | RELAY_STREAM_BIT),
        ] {
            client.desktop_select(key.clone());
            let reply = json!({"stream":2,"relayStream":relay,"desktop":{
                "target":"lab","host":"host","port":3389,"kind":"typed","state":"connected"
            }});
            client.desktop_reply(Request::Open, client.desktops.generation, Ok(reply));
        }
        client.connection_lost();
        let relay = StreamId(2 | RELAY_STREAM_BIT);
        assert_eq!(link.borrow().routes, [(relay, true), (relay, false)]);
        assert_eq!(client.desktops.teams_status(), None);
    }

    #[test]
    fn playback_requires_both_confirmations_and_mute_belongs_to_the_viewer() {
        let messages = Rc::new(RefCell::new(Vec::new()));
        let mut client = Client::new(Box::new(Capture(messages.clone())), "test", ClientId::new("sound"));
        let key: DesktopRef = serde_json::from_value(json!({"target":"a","host":"h","port":3389})).unwrap();
        let open = |client: &mut Client, paced, audio| {
            client.desktop_select(key.clone());
            let answer = json!({
                "stream": 5, "pacedPictures":paced, "desktopAudio":audio,
                "desktop":{"target":"a","host":"h","port":3389,"kind":"typed","state":"connected"}
            });
            client.desktop_reply(Request::Open, client.desktops.generation, Ok(answer));
        };
        for (paced, audio) in [(false,false), (true,false), (false,true)] {
            open(&mut client, paced, audio);
            assert!(client.desktops.audio.is_none());
            client.desktop_mute(true);
            assert!(!messages.borrow().iter().any(|m|m == n::DESKTOP_AUDIO));
        }
        open(&mut client,true,true);
        assert!(!client.desktops.audio.unwrap().muted);
        client.desktop_pause_audio();
        assert!(client.desktops.audio.unwrap().muted);
        open(&mut client,true,true);
        assert!(!client.desktops.audio.unwrap().muted);
        client.desktop_mute(true);
        open(&mut client,true,true);
        assert!(client.desktops.audio.unwrap().muted);
        assert_eq!(messages.borrow().last().unwrap(), n::DESKTOP_AUDIO);
        let selected = client.desktops.selected.clone();
        client.connection_lost();
        client.rebind(Box::new(Capture(messages.clone())));
        assert_eq!(client.desktops.selected, selected);
        assert!(client.desktops.audio.is_none());
        assert!(client.desktops.stream.is_none());
        assert!(client.desktops.awaiting_resume);
        client.desktop_reply(Request::List, client.desktops.generation, Ok(json!({"desktops":[]})));
        assert!(client.desktops.selected.is_none());
        open(&mut client,true,true);
        assert!(client.desktops.audio.unwrap().muted);
        client.desktop_hide();
        assert!(client.desktops.audio.is_none());
    }

    #[test]
    fn a_moved_stream_selects_the_session_it_joined() {
        let mut client = Client::new(Box::new(Capture(Default::default())), "test", ClientId::new("moved"));
        let first: DesktopRef = serde_json::from_value(json!({"target":"a","host":"h","port":3389})).unwrap();
        let second: DesktopRef = serde_json::from_value(json!({"target":"b","host":"h","port":3389})).unwrap();
        let pending: DesktopEntry = serde_json::from_value(json!({"target":"b","host":"h","port":3389,"kind":"windowsHost","state":"needsPassword"})).unwrap();
        client.desktops.entries.insert(second.clone(), pending);
        client.desktops.selected = Some(second.clone());
        client.desktops.stream = Some(StreamId(7));
        let entry: DesktopEntry = serde_json::from_value(json!({"target":"a","host":"h","port":3389,"kind":"windowsHost","state":"connected"})).unwrap();
        // Another window's stream: nothing changes here.
        client.desktop_moved(DesktopMovedParams { stream: StreamId(8), desktop: entry.clone() });
        assert_eq!(client.desktops.selected, Some(second.clone()));
        client.desktop_moved(DesktopMovedParams { stream: StreamId(7), desktop: entry });
        assert_eq!(client.desktops.selected, Some(first.clone()));
        assert_eq!(client.desktops.entries.get(&second).and_then(|e| e.same_as.clone()), Some(first));
    }

    #[test]
    fn desktop_pointer_coalesces_only_on_the_active_stream() {
        let mut client = Client::new(Box::new(Capture(Default::default())), "test", ClientId::new("pointer"));
        let stream = StreamId(2);
        client.desktops.stream = Some(stream);
        let shape = Some(DesktopPointerShape::Arrow);
        client.desktop_pointer(DesktopPointerParams { stream, position: None, shape: shape.clone() });
        for s in [2_u16, 3] {
            client.desktop_pointer(DesktopPointerParams { stream: StreamId(u32::from(s)), position: Some([s, 0]), shape: None });
        }
        assert_eq!(client.desktops.take_pointer(), Some(DesktopPointerParams { stream, position: Some([2, 0]), shape }));
        assert!(client.desktops.take_pointer().is_none());
    }

    #[test]
    fn all_tiles_survive_a_race_with_open() {
        let mut client = Client::new(
            Box::new(Capture(Default::default())),
            "test",
            ClientId::new("tiles"),
        );
        let stream = StreamId(2);
        let tile = |y| {
            let mut bytes = vec![];
            DesktopFrame {
                screen_width: 1,
                screen_height: 3,
                x: 0,
                y,
                width: 1,
                height: 1,
            }
            .encode_header(&mut bytes);
            bytes
        };
        client.desktops.opening = true;
        client.desktop_early_data(stream, tile(0));
        client.desktop_early_data(stream, tile(1));
        let answer = json!({"stream":2,"desktop":{"target":"lab","host":"host","port":3389,"kind":"typed","state":"connected"}});
        client.desktop_reply(Request::Open, client.desktops.generation, Ok(answer));
        client.desktop_early_data(stream, tile(2));
        for y in 0..3 {
            assert_eq!(client.desktops.take_frame(), Some((stream, vec![tile(y)])));
        }
        assert!(client.desktops.take_frame().is_none());
        let mut first = tile(0);
        first[0] = DesktopFrame::KIND_MORE;
        client.desktop_early_data(stream, first.clone());
        assert!(client.desktops.take_frame().is_none(), "a partial picture stays queued");
        client.desktop_early_data(stream, tile(1));
        assert_eq!(client.desktops.take_frame(), Some((stream, vec![first, tile(1)])));
    }

    #[test]
    fn late_open_is_hidden_and_focus_released_once() {
        let sent = Rc::new(RefCell::new(vec![]));
        let mut client = Client::new(
            Box::new(Capture(sent.clone())),
            "test",
            ClientId::new("desktop-test"),
        );
        let key = crate::desktops::address("lab".into(), "host").unwrap();
        client.desktop_select(key.clone());
        client.desktop_open(Size {
            width: 1024,
            height: 768,
            scale: None,
        });
        let old = client.desktops.generation;
        client.desktop_select(crate::desktops::address("another".into(), "alias").unwrap());
        let answer = json!({"stream":2,"desktop":{"target":"lab","host":"host","port":3389,"kind":"typed","state":"connected"}});
        sent.borrow_mut().clear();
        client.desktop_reply(Request::Open, old, Ok(answer.clone()));
        assert_eq!(client.desktops.stream, None);
        client.desktop_reply(Request::Open, old + 1, Ok(answer));
        assert_eq!(client.desktops.stream, Some(StreamId(2)));
        assert_eq!(client.desktops.selected, Some(key));
        client.desktops.keyboard = true;
        client.desktop_release();
        client.desktop_hide();
        assert_eq!(
            *sent.borrow(),
            [n::DESKTOP_HIDE, n::DESKTOP_INPUT, n::DESKTOP_HIDE]
        );
    }
}
