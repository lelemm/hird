//! Hub desktops (P698). Both renderers consume this model. A thread is a local
//! viewing preference and never enters a desktop request.
use crate::{
    ThreadKey,
    attention::Mark,
    row_view::{LeadMark, MetaItem, MetaKind, RowView},
    state::AppState,
};
use hird_protocol::{DesktopCertificate, DesktopMethod, StreamId, TargetId, attach::*};
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

/// Display Control layout changes kept for the Teams trace: Windows has been measured closing a
/// dynamic channel it writes to during a reactivation, so a Teams close is read against them.
pub const LAYOUT_EVENTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutEvent {
    /// This viewer asked the hub for another desktop size.
    Requested,
    /// The connected desktop's size changed (the reactivation finished on the hub).
    Applied,
}

pub const OBSERVE_TEAMS: &str = "Observe Teams media offer (experimental)";
pub const OBSERVE_TEAMS_HELP: &str = "Applies on the next connection. This won’t restart the session. HIRD has no media engine yet. Observing the offer may degrade Teams calls.";
/// Local mute is scoped to a viewer. Routing belongs to the desktop.
#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopAudioState {
    pub muted: bool,
    pub remote: bool,
    pub active_remote: bool,
}

/// The three-way Teams setting (P725). Wording approved by the owner.
pub const TEAMS_OFF: &str = "Off";
pub const TEAMS_OBSERVE: &str = "Observe Teams media offer";
pub const TEAMS_CALLS: &str = "Use this device for Teams calls (experimental)";
pub const TEAMS_APPLIES: &str = "Applies at the next connection";
pub const TEAMS_CALLS_NOTE: &str = "HIRD answers Teams' media offer on this device; calls are not expected to work yet.";
/// The separate local consent (P726), kept on this device.
pub const TEAMS_CONSENT: &str = "Allow this device to answer Teams' media offer";
pub const TEAMS_CAMERA_UNAVAILABLE: &str = "The camera is not available for Teams calls yet.";
pub const TEAMS_NO_CALL: &str = "No Teams call is running on this device.";

/// Why this viewer cannot offer Teams calls, if it cannot (P726).
pub fn teams_calls_unavailable(entry: &DesktopEntry) -> Option<&'static str> {
    if entry.teams_calls.is_none() {
        Some("This hub can only observe Teams' media offer. Update it to use calls.")
    } else if !crate::desktop_relay::ENGINE {
        Some("This build of HIRD has no Teams call endpoint.")
    } else if cfg!(windows) {
        Some("On Windows, HIRD only observes Teams' media offer.")
    } else {
        None
    }
}

pub fn teams_mode(entry: &DesktopEntry) -> DesktopTeamsMode {
    match (entry.teams_calls, entry.observe_teams) {
        (Some(true), _) => DesktopTeamsMode::Calls,
        (_, true) => DesktopTeamsMode::Observe,
        _ => DesktopTeamsMode::Off,
    }
}

#[derive(Debug, Default)]
pub struct Desktops {
    pub entries: BTreeMap<DesktopRef, DesktopEntry>,
    pub selected: Option<DesktopRef>,
    pub stream: Option<StreamId>,
    pub(crate) relay_stream: Option<StreamId>,
    pub(crate) relay_view: Option<crate::desktop_relay::RelayView>,
    /// The open result confirmed a calls grant for the running relay.
    pub(crate) relay_calls: bool,
    /// The device-local Teams consent, as last read from the link.
    pub(crate) consent: Option<bool>,
    /// A refusal of a call control (mute, camera), shown in place of the relay status.
    pub teams_notice: Option<String>,
    pub audio: Option<DesktopAudioState>,
    pub(crate) awaiting_resume: bool,
    pub(crate) muted: std::collections::BTreeSet<DesktopRef>,
    pub error: Option<String>,
    pub keyboard: bool,
    pub direct_touch: bool,
    pub resize: Resize,
    pub threads: BTreeMap<DesktopRef, ThreadKey>,
    pub(crate) pointer: Option<DesktopPointerParams>,
    pub(crate) generation: u64,
    pub(crate) opening: bool,
    /// The most recent layout changes, for the Teams trace.
    pub(crate) layouts: VecDeque<(Instant, LayoutEvent)>,
    // A legacy hub sends each band as an independent picture.
    pub(crate) frames: BTreeMap<StreamId, VecDeque<Vec<u8>>>,
}

impl Desktops {
    pub fn teams_status(&self) -> Option<&str> {
        self.relay_view.as_ref().map(|v| v.status.as_str())
    }

    /// The sanitized structural trace; counts and timings only with `diagnostics`.
    pub(crate) fn layout(&mut self, event: LayoutEvent, at: Instant) {
        if self.layouts.len() == LAYOUT_EVENTS {
            self.layouts.pop_front();
        }
        self.layouts.push_back((at, event));
    }

    pub fn teams_trace(&self, diagnostics: bool) -> Option<String> {
        let v = self.relay_view.as_ref()?;
        let mut trace = v.trace.clone()?;
        if let Some(opened) = v.opened
            && !self.layouts.is_empty()
        {
            trace.push_str("layout changes (ms from the opening; negative = before it)\n");
            for (at, event) in &self.layouts {
                let ms = |d: Duration| i64::try_from(d.as_millis()).unwrap_or(i64::MAX);
                let rel = if *at >= opened { ms(*at - opened) } else { -ms(opened - *at) };
                let kind = match event {
                    LayoutEvent::Requested => "requested",
                    LayoutEvent::Applied => "applied",
                };
                trace.push_str(&format!("layout\t{rel}\t{kind}\n"));
            }
        }
        if diagnostics && let Some(d) = &v.diagnostics {
            trace.push_str("diagnostics: ");
            trace.push_str(d);
            trace.push('\n');
        }
        Some(trace)
    }

    /// True only while a Teams call on this device has audio running. Always false while the
    /// port has no engine: the preflight never starts audio.
    pub fn teams_audio_active(&self) -> bool {
        self.relay_view.as_ref().is_some_and(|v| v.audio_active)
    }

    /// The view generation a call control must name (`teamsGeneration`).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn teams_consent(&self) -> bool {
        self.consent == Some(true)
    }

    /// The running relay is a confirmed calls grant.
    pub fn teams_calls_granted(&self) -> bool {
        self.relay_calls && self.relay_stream.is_some()
    }

    pub(crate) fn refresh_audio(&mut self) {
        if let Some(e) = self.current() {
            let (remote, active) = (e.audio_remote, e.active_audio_remote);
            if let Some(a) = &mut self.audio {
                a.remote = remote;
                a.active_remote = active;
            }
        }
    }

    /// Coalesced independently of picture delivery and acknowledgements.
    pub fn take_pointer(&mut self) -> Option<DesktopPointerParams> {
        self.pointer.take()
    }

    pub fn current(&self) -> Option<&DesktopEntry> {
        self.entries.get(self.selected.as_ref()?)
    }
    pub fn thread(&self) -> Option<&ThreadKey> {
        self.threads.get(self.selected.as_ref()?)
    }
    // Only the hub can establish machine identity. Never infer it from the name or fingerprint.
    fn alias(&self, entry: &DesktopEntry) -> bool {
        entry
            .same_as
            .as_ref()
            .is_some_and(|key| self.entries.contains_key(key))
    }
    pub fn routes(&self, key: &DesktopRef, state: &AppState) -> Vec<String> {
        self.entries
            .values()
            .filter(|e| &e.desktop == key || e.same_as.as_ref() == Some(key))
            .map(|e| {
                let machine = state.target_name(&e.desktop.target);
                if e.saved {
                    format!("{machine} · {}:{}", e.desktop.host, e.desktop.port)
                } else {
                    machine
                }
            })
            .collect()
    }
    pub fn needs(&self) -> impl Iterator<Item = &DesktopRef> {
        self.entries
            .values()
            .filter(|e| !self.alias(e) && mark(&e.state) == Mark::NeedsYou)
            .map(|e| &e.desktop)
    }
    pub fn rows(&self, state: &AppState, query: &str) -> Vec<(DesktopRef, RowView)> {
        let mut rows = vec![];
        let query = query.trim().to_lowercase();
        for entry in self.entries.values() {
            if self.alias(entry) {
                continue;
            }
            let key = &entry.desktop;
            let title = name(entry);
            let routes = self.routes(key, state).join(" / ");
            let address = format!("{}:{}", key.host, key.port);
            let method = method_label(preferred(entry).as_ref());
            if !format!("{title} {routes} {address} {method}")
                .to_lowercase()
                .contains(&query)
            {
                continue;
            }
            let status = mark(&entry.state);
            let label = match status {
                Mark::Done => "Connected",
                Mark::Waiting => "Signing in",
                Mark::NeedsYou => "Needs you",
                Mark::Failed => "Failed",
                Mark::Offline => "Unavailable",
                _ => "",
            };
            let location = format!("{routes} · {method}");
            rows.push((
                key.clone(),
                RowView {
                    title,
                    quiet: status == Mark::Offline,
                    unread: false,
                    lead: LeadMark {
                        word: label,
                        mark: status,
                        fast: false,
                        ultrafast: false,
                    },
                    locked: false,
                    forked: false,
                    bell: false,
                    flow: None,
                    state: None,
                    trailing: label.into(),
                    doing: None,
                    meta: vec![MetaItem {
                        kind: MetaKind::Location { name: location },
                        drop: None,
                    }],
                    meta_trailing: None,
                    menu: false,
                    is_self: false,
                },
            ));
        }
        rows.sort_by_key(|(k, _)| (state.target_name(&k.target), self.entries[k].saved));
        rows
    }

    /// Pass a complete picture to the worker without copying its payload on the UI thread.
    pub fn take_frame(&mut self) -> Option<(StreamId, Vec<Vec<u8>>)> {
        let stream = self.stream?;
        let frames = self.frames.get_mut(&stream)?;
        let last = frames.iter().position(|band| !matches!(band.first(), Some(&DesktopFrame::KIND_MORE | &DesktopFrame::TILES_MORE)))?;
        Some((stream, frames.drain(..=last).collect()))
    }

    /// A session starting or ending may change sameAs on *other* routes.
    pub(crate) fn changed(&mut self, p: DesktopChangedParams) -> bool {
        let mut refresh = false;
        if let Some(key) = p.removed {
            refresh = self
                .entries
                .remove(&key)
                .is_some_and(|e| e.state == DesktopState::Connected);
            self.threads.remove(&key);
        }
        if let Some(entry) = p.desktop {
            let was_connected = self
                .entries
                .get(&entry.desktop)
                .is_some_and(|e| e.state == DesktopState::Connected);
            let resized = self.entries.get(&entry.desktop).is_some_and(|e| {
                e.state == DesktopState::Connected
                    && entry.state == DesktopState::Connected
                    && e.width.is_some()
                    && (e.width, e.height) != (entry.width, entry.height)
            });
            if resized && self.selected.as_ref() == Some(&entry.desktop) {
                self.layout(LayoutEvent::Applied, Instant::now());
            }
            refresh |= was_connected != (entry.state == DesktopState::Connected);
            self.entries.insert(entry.desktop.clone(), entry);
        }
        self.refresh_audio();
        refresh
    }
}

/// The certificate a `needsCertificate` step asks about: what a session was shown, else what the
/// probe read.
pub fn asked_certificate(entry: &DesktopEntry) -> Option<&DesktopCertificate> {
    entry.presented.as_ref().or_else(|| entry.probe.as_ref().and_then(|p| p.certificate.as_ref()))
}

pub fn name(entry: &DesktopEntry) -> String {
    entry
        .name
        .clone()
        .unwrap_or_else(|| format!("{}:{}", entry.desktop.host, entry.desktop.port))
}

pub fn address(target: TargetId, s: &str) -> Option<DesktopRef> {
    let s = s.trim();
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        let (ip, tail) = rest.split_once(']')?;
        ip.parse::<std::net::Ipv6Addr>().ok()?;
        (
            ip,
            if tail.is_empty() {
                3389
            } else {
                tail.strip_prefix(':')?.parse().ok()?
            },
        )
    } else if s.parse::<std::net::Ipv6Addr>().is_ok() {
        (s, 3389)
    } else if let Some((host, port)) = s.split_once(':') {
        (host, port.parse().ok()?)
    } else {
        (s, 3389)
    };
    if host.is_empty()
        || host.contains(['/', '\\', '@', '[', ']'])
        || host.contains(char::is_whitespace)
        || port == 0
    {
        return None;
    }
    Some(DesktopRef {
        target,
        host: host.into(),
        port,
    })
}

pub fn mark(state: &DesktopState) -> Mark {
    use DesktopState::*;
    match state {
        Connected => Mark::Done,
        Connecting => Mark::Waiting,
        NeedsMethod | NeedsPassword | NeedsCertificate | NeedsEntra => Mark::NeedsYou,
        Failed => Mark::Failed,
        Idle => Mark::Idle,
        _ => Mark::Offline,
    }
}

pub fn methods(entry: &DesktopEntry) -> impl Iterator<Item = DesktopMethod> + '_ {
    [DesktopMethod::Nla, DesktopMethod::Entra, DesktopMethod::Tls]
        .into_iter()
        .filter(|m| {
            entry
                .probe
                .as_ref()
                .is_some_and(|p| p.methods.iter().any(|a| a.accepted && a.method == *m))
        })
}
pub fn preferred(entry: &DesktopEntry) -> Option<DesktopMethod> {
    methods(entry)
        .find(|m| Some(m) == entry.method.as_ref())
        .or_else(|| methods(entry).next())
}
pub fn method_label(method: Option<&DesktopMethod>) -> &'static str {
    match method {
        Some(DesktopMethod::Nla) => "User name and password",
        Some(DesktopMethod::Entra) => "Microsoft Entra ID",
        Some(DesktopMethod::Tls) => "Remote screen",
        _ => "RDP",
    }
}
pub fn failure(f: &DesktopFailure) -> String {
    use DesktopFailureKind::*;
    match f.kind {
        SignInRefused => "The user name or password is wrong.".into(),
        PasswordExpired => "Change your password on the machine itself.".into(),
        AccountRestricted => format!("This account cannot sign in remotely. {}", f.message),
        CertificateChanged => {
            "The certificate was not trusted or has changed. Verify it before signing in.".into()
        }
        _ => f.message.clone(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub width: u16,
    pub height: u16,
    pub scale: Option<u32>,
}
#[derive(Debug, Default)]
pub struct Resize {
    pending: Option<(Size, Instant)>,
    sent: Option<Size>,
}
impl Resize {
    /// Return a request once, or the delay until the next necessary wakeup.
    pub fn update(
        &mut self,
        size: Size,
        now: Instant,
        enabled: bool,
    ) -> (Option<Size>, Option<Duration>) {
        if !enabled || self.sent == Some(size) {
            self.pending = None;
            return (None, None);
        }
        let (last, since) = self.pending.get_or_insert((size, now));
        if *last != size {
            *last = size;
            *since = now;
        }
        let wait = Duration::from_millis(300).saturating_sub(now.saturating_duration_since(*since));
        if !wait.is_zero() {
            return (None, Some(wait));
        }
        self.pending = None;
        self.sent = Some(size);
        (Some(size), None)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Shortcut {
    Return,
    FullScreen,
    Remote,
}
pub fn route(ctrl: bool, alt: bool, scancode: u16) -> Shortcut {
    match (ctrl && alt, scancode) {
        (true, 0xe047) => Shortcut::Return,
        (true, 0xe046) => Shortcut::FullScreen,
        _ => Shortcut::Remote,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepted_methods_marks_and_search_are_shared() {
        let mut d = Desktops::default();
        let e:DesktopEntry=serde_json::from_value(serde_json::json!({
            "target":"lab","host":"address","port":3389,"kind":"typed","saved":true,
            "state":"needsPassword","name":"Workstation","probe":{"reach":"rdp","methods":[
                {"method":"entra","accepted":false},{"method":"tls","accepted":true},{"method":"nla","accepted":true}]}
        })).unwrap();
        assert_eq!(preferred(&e), Some(DesktopMethod::Nla));
        assert_eq!(
            methods(&e).collect::<Vec<_>>(),
            [DesktopMethod::Nla, DesktopMethod::Tls]
        );
        d.changed(DesktopChangedParams {
            desktop: Some(e.clone()),
            removed: None,
        });
        let state = AppState::new();
        let rows = d.rows(&state, "ADDRESS");
        assert_eq!(rows[0].1.title, "Workstation");
        assert_eq!(rows[0].1.lead.mark, Mark::NeedsYou);
        assert!(d.rows(&state, "missing").is_empty());
        assert_eq!(d.needs().next(), Some(&e.desktop));
        d.changed(DesktopChangedParams {
            desktop: None,
            removed: Some(e.desktop),
        });
        assert!(d.needs().next().is_none());
    }
    #[test]
    fn another_route_is_searchable_but_shown_only_once() {
        let mut d = Desktops::default();
        let first: DesktopEntry = serde_json::from_value(serde_json::json!({
            "target":"alpha","host":"localhost","port":3389,"kind":"typed","state":"connected"
        }))
        .unwrap();
        let mut second = first.clone();
        second.desktop.target = "beta".into();
        second.state = DesktopState::Idle;
        second.same_as = Some(first.desktop.clone());
        d.entries.insert(second.desktop.clone(), second);
        assert!(d.changed(DesktopChangedParams {
            desktop: Some(first.clone()),
            removed: None
        }));
        let state = AppState::new();
        assert_eq!(d.rows(&state, "").len(), 1);
        assert_eq!(d.rows(&state, "beta")[0].0, first.desktop);
        assert_eq!(d.routes(&first.desktop, &state), ["alpha", "beta"]);
    }

    #[test]
    fn teams_trace_places_layout_changes_against_the_opening() {
        let mut d = Desktops::default();
        let entry = |w: u16| -> DesktopEntry {
            serde_json::from_value(serde_json::json!({
                "target":"lab","host":"h","port":3389,"kind":"typed","state":"connected",
                "width":w,"height":600
            }))
            .unwrap()
        };
        let first = entry(800);
        d.selected = Some(first.desktop.clone());
        d.changed(DesktopChangedParams { desktop: Some(first), removed: None });
        assert!(d.layouts.is_empty(), "the first size is not a change");
        let opened = Instant::now();
        d.relay_view = Some(crate::desktop_relay::RelayView {
            trace: Some("HIRD Teams trace\n".into()),
            opened: Some(opened),
            ..Default::default()
        });
        d.layout(LayoutEvent::Requested, opened - Duration::from_millis(40));
        d.changed(DesktopChangedParams { desktop: Some(entry(1024)), removed: None });
        assert_eq!(d.layouts.back().map(|(_, e)| *e), Some(LayoutEvent::Applied));
        let trace = d.teams_trace(false).unwrap();
        assert!(trace.contains("layout\t-40\trequested"), "{trace}");
        assert!(trace.lines().any(|l| l.starts_with("layout\t") && l.ends_with("\tapplied")), "{trace}");
        // Bounded.
        for _ in 0..LAYOUT_EVENTS * 2 {
            d.layout(LayoutEvent::Requested, opened);
        }
        assert_eq!(d.layouts.len(), LAYOUT_EVENTS);
        // No opening traced: no layout section.
        d.relay_view = Some(crate::desktop_relay::RelayView { trace: Some("t\n".into()), ..Default::default() });
        assert!(!d.teams_trace(false).unwrap().contains("layout"));
    }

    #[test]
    fn address_defaults_and_ports() {
        let parse = |s| address("lab".into(), s);
        assert_eq!(parse("test").unwrap().port, 3389);
        assert_eq!(parse("[::1]:3390").unwrap().port, 3390);
        for s in [
            "",
            "host:0",
            "host:-1",
            "host:65536",
            "user@host",
            "bad address",
        ] {
            assert!(parse(s).is_none());
        }
    }
    #[test]
    fn only_the_last_size_after_stillness() {
        let mut d = Resize::default();
        let t = Instant::now();
        let a = Size {
            width: 1200,
            height: 700,
            scale: None,
        };
        let b = Size { width: 800, ..a };
        let ms = Duration::from_millis;
        assert_eq!(d.update(a, t, true), (None, Some(ms(300))));
        assert_eq!(d.update(b, t + ms(290), true), (None, Some(ms(300))));
        assert_eq!(d.update(b, t + ms(589), true), (None, Some(ms(1))));
        assert_eq!(d.update(b, t + ms(590), true), (Some(b), None));
        assert_eq!(d.update(b, t + ms(950), true), (None, None));
        assert_eq!(d.update(a, t + ms(999), false), (None, None));
    }
    #[test]
    fn local_chords_only() {
        assert_eq!(route(true, true, 0xe047), Shortcut::Return);
        assert_eq!(route(true, true, 0xe046), Shortcut::FullScreen);
        assert_eq!(route(false, true, 0xe046), Shortcut::Remote);
        assert_eq!(route(true, true, 0xe053), Shortcut::Remote);
    }
}

/// Local presentation of the chosen thread. Only a dock takes space from
/// the desktop. The renderer supplies the orientation-specific dock constraint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chat {
    Hidden,
    Dock,
    Bubble,
    Floating,
}
#[derive(Debug, Default)]
pub struct Layout {
    pub full: bool,
    pub panel: bool,
    pub overlay: bool,
    pub expanded: bool,
    pub width: Option<f32>,
    pub bubble: Option<[f32; 2]>,
    pub actual: bool,
}
impl Layout {
    pub fn chat(&mut self, can_dock: bool, connected: bool) -> Chat {
        if !connected {
            self.expanded = false;
        }
        if !self.panel {
            Chat::Hidden
        } else if can_dock && !(self.full && self.overlay) {
            Chat::Dock
        } else if self.expanded {
            Chat::Floating
        } else {
            Chat::Bubble
        }
    }
    /// A normalised point on the nearest edge, so resizing preserves the anchor.
    pub fn place_bubble(&mut self, mut x: f32, mut y: f32) {
        if (x - 0.5).abs() > (y - 0.5).abs() {
            x = x.round();
        } else {
            y = y.round();
        }
        self.bubble = Some([x.clamp(0., 1.), y.clamp(0., 1.)]);
    }
}
#[test]
fn overlay_never_takes_space_and_yields_to_sign_in() {
    let mut v = Layout {
        panel: true,
        full: true,
        ..Default::default()
    };
    assert_eq!(v.chat(true, true), Chat::Dock);
    v.overlay = true;
    assert_eq!(v.chat(true, true), Chat::Bubble);
    v.expanded = true;
    assert_eq!(v.chat(true, true), Chat::Floating);
    assert_eq!(v.chat(true, false), Chat::Bubble);
    assert_eq!(v.chat(true, true), Chat::Bubble);
    v.place_bubble(0.03, 0.88);
    assert_eq!(v.bubble, Some([0., 0.88]));
}
