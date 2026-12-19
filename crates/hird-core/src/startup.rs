//! A disposable, display-only projection of the last shell for one hub. It has no
//! journal position, authorization, drafts or pending operations to restore into a client.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use hird_protocol::attach::{ConnectionState, TargetEntry, TargetTransport};
use hird_protocol::{Address, InputPart, Item, ItemBody, ProviderDescriptor, TargetId, ThreadSummary};

use crate::ThreadKey;
use crate::prefs::{UiPrefs, keys};
use crate::projects::Project;
use crate::sidebar::{Section, SectionKind};
use crate::state::{AppState, Selection, ViewPref};
use crate::transcript::{PAGE_BYTES, PAGE_ITEMS, Transcript};

const VERSION: u32 = 3;
const PAGE_VERSION: u32 = 1;
pub const MAX_PAGE_BYTES: usize = 8 * PAGE_BYTES + 1024;
pub const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    version: u32,
    scope: String,
    pub hub_id: Option<String>,
    host_name: Option<String>,
    targets: Vec<(TargetEntry, Vec<ProviderDescriptor>)>,
    threads: Vec<(TargetId, ThreadSummary, ViewPref)>,
    projects: Vec<Project>,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub project_icons: Option<hird_protocol::attach::HubProjectIconListResult>,
    selected: Option<Address>,
    tail: Option<Vec<Item>>,
    pub prefs: Vec<(String, Value)>,
    pub order: Order,
    pub chat: bool,
    pub needs: usize,
}

impl Snapshot {
    pub fn capture(scope: String, state: &AppState, prefs: &UiPrefs, mut order: Order, chat: bool, now: i64) -> Self {
        let prefs = [keys::GROUPING, keys::ORDERING, keys::COLLAPSED, keys::COLLAPSED_GROUPS,
            keys::SIDEBAR_DISCOVERY, keys::THEME, keys::FONT_SIZE, keys::CHAT_ALIGNMENT, keys::SIDEBAR, keys::AGENTS_DOCKED,
            keys::AGENTS_WIDTH, keys::PILL_POSITION, keys::PILL_LIMIT, keys::TRAY_ON_CLOSE]
            .into_iter().map(|key| (key.to_owned(), prefs.value(key))).collect();
        let targets = state.targets.iter().map(|target| {
            let entry = &target.entry;
            let transport = match &entry.transport {
                TargetTransport::Ssh(_) => TargetTransport::Ssh(hird_protocol::attach::SshTransport {
                    host: String::new(), port: None, user: None, via: None,
                }),
                TargetTransport::Wsl(_) => TargetTransport::Wsl(hird_protocol::attach::WslTransport {
                    distro: String::new(), user: None,
                }),
                TargetTransport::WindowsInterop(_) => TargetTransport::WindowsInterop(
                    hird_protocol::attach::WindowsInteropTransport { exe: String::new() },
                ),
                TargetTransport::Tailnet(t) => TargetTransport::Tailnet(hird_protocol::attach::TailnetTransport {
                    node: String::new(), host: String::new(),
                    wsl: t.wsl.as_ref().map(|_| hird_protocol::attach::WslTransport { distro: String::new(), user: None }),
                    windows: t.windows.clone(),
                }),
                _ => TargetTransport::Local(Default::default()),
            };
            let entry = TargetEntry {
                id: entry.id.clone(),
                name: entry.name.clone(),
                transport,
                enabled: entry.enabled,
                state: ConnectionState { status: entry.state.status.clone(), detail: None, daemon: None, update: None },
                default_tier: entry.default_tier.clone(),
                previous_ssh: None,
            };
            let providers = target.providers.iter().map(|p| ProviderDescriptor {
                instance: p.instance.clone(),
                kind: p.kind.clone(),
                display_name: p.display_name.clone(),
                backend: p.backend.clone(),
                status: p.status.clone(),
                name: None,
                harness_version: None,
                store: Default::default(),
                status_message: None,
                capabilities: vec![],
                models: vec![],
                disabled_models: vec![],
                approval_explanation_model: None,
                models_complete: false,
                modes: vec![],
                revision: 0,
                backend_origin: None,
                models_read_at: None,
                image_generation_backend: None,
                maintenance: None,
                transcription: None,
            }).collect();
            (entry, providers)
        }).collect();
        let attention = crate::attention::AttentionMap::compute(state);
        let threads = state.threads.iter().filter(|(_, record)| !record.summary.archived).map(|(key, record)| {
            let s = &record.summary;
            let summary = ThreadSummary { schedule: None, gist: None,
                id: s.id.clone(),
                instance: s.instance.clone(),
                native_id: None,
                title: s.title.clone(),
                preview: String::new(),
                cwd: s.cwd.clone(),
                project: s.project.as_ref().map(|project| hird_protocol::ProjectRef {
                    // The upstream identity can originate in a Git URL. Display groups use
                    // their name and stable project id, with no remote URL.
                    cross_target_key: None,
                    ..project.clone()
                }),
                worktree: s.worktree.clone(),
                repo: s.repo.clone(),
                git: s.git.clone(),
                branch: s.branch.clone(),
                model: s.model.clone(),
                model_off: s.model_off,
                state: if attention.of(key).is_some() { hird_protocol::ThreadState::NeedsAttention } else { s.state.clone() },
                control: state.control(key),
                control_holder: None,
                forked_from: s.forked_from.clone(),
                related: s.related.clone(),
                linked_children: s.linked_children.clone(),
                spawned_by: s.spawned_by.clone(),
                reports_to_parent: s.reports_to_parent,
                root: s.root.clone(),
                children: s.children,
                peers: s.peers,
                origin_kind: s.origin_kind.clone(),
                created_at: s.created_at.clone(),
                updated_at: s.updated_at.clone(),
                archived: s.archived,
                agents: s.agents.clone(),
                hold: None,
                fast: s.fast,
                ultrafast: s.ultrafast,
                placement: s.placement.clone(),
                subagent: s.subagent.as_ref().map(|agent| hird_protocol::HarnessSubagent {
                    agent_id: None, agent_type: agent.agent_type.clone(), status: agent.status.clone(),
                    read_only: None,
                }),
                unavailable: None,
                permission_mode: None,
                turn_active: s.turn_active,
                running_commands: None,
                surface: None,
                artifacts: None,
                wake: None,
                resource_incident: s.resource_incident.clone(),
            };
            (key.target.clone(), summary, state.view.get(key).cloned().unwrap_or_default())
        }).collect();
        for (_, addresses) in &mut order.0 {
            addresses.retain(|address| ThreadKey::from_address(address)
                .and_then(|key| state.threads.get(&key)).is_some_and(|record| !record.summary.archived));
        }
        let selected = state.selected_thread().filter(|key| state.threads.get(*key).is_some_and(|record| !record.summary.archived));
        let tail = selected.and_then(|key| state.transcripts.get(key))
            .filter(|t| t.is_loaded() && t.newer_cursor.is_none() && !t.history_away)
            .map(|t| transcript_tail(t.items().iter().rev()));
        Self {
            version: VERSION, scope, hub_id: state.hub.hub_id.clone(),
            host_name: state.hub.host_name.clone(), targets, threads, projects: state.projects.clone(),
            project_icons: state.project_icons.clone().map(|mut v| {
                v.operations.clear();
                v
            }),
            selected: selected.map(ThreadKey::address), tail, prefs, order, chat,
            needs: crate::sidebar::needs_you(state, &attention, now).len(),
        }
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        let bytes = serde_json::to_vec(self).ok()?;
        (bytes.len() <= MAX_BYTES).then_some(bytes)
    }

    pub fn decode(bytes: &[u8], scope: &str, expected_hub: Option<&str>) -> Option<Self> {
        if bytes.len() > MAX_BYTES { return None; }
        let snapshot: Self = serde_json::from_slice(bytes).ok()?;
        (snapshot.version == VERSION && snapshot.scope == scope
            && expected_hub.is_none_or(|id| snapshot.hub_id.as_deref() == Some(id))).then_some(snapshot)
    }

    /// Keep the last known newest page when the reader moves to an older history window.
    pub fn keep_newest_page(&mut self, previous: &Self) {
        if self.tail.is_none() && self.selected == previous.selected && self.hub_id == previous.hub_id {
            self.tail.clone_from(&previous.tail);
        }
    }

    pub fn thread_keys(&self) -> impl Iterator<Item = ThreadKey> + '_ {
        self.threads.iter().map(|(target, summary, _)| ThreadKey::new(target.clone(), summary.id.clone()))
    }

    pub fn has_selected_page(&self) -> bool { self.tail.is_some() }

    pub fn selected(&self) -> Option<ThreadKey> {
        self.selected.as_ref().and_then(ThreadKey::from_address)
    }

    /// A separate model for painting. Its target and thread badges reflect the saved view.
    /// Never install it as the live client's state outside a read-only paint.
    pub fn display(&self) -> AppState {
        let mut state = AppState::new();
        state.hub.hub_id.clone_from(&self.hub_id);
        state.hub.host_name.clone_from(&self.host_name);
        state.set_targets(self.targets.iter().map(|(entry, _)| entry.clone()).collect());
        for (entry, providers) in &self.targets {
            state.apply_providers(&entry.id, providers.clone(), true);
        }
        for (target, summary, view) in &self.threads {
            state.upsert_summary(target, summary.clone());
            state.view.insert(ThreadKey::new(target.clone(), summary.id.clone()), view.clone());
        }
        state.projects.clone_from(&self.projects);
        state.project_icons.clone_from(&self.project_icons);
        if let Some(key) = self.selected().filter(|key| state.threads.contains_key(key)) {
            let mut transcript = Transcript::new();
            transcript.replace_all(self.tail.clone().unwrap_or_default(), 1);
            state.transcripts.insert(key.clone(), transcript);
            state.selection = Selection::Thread(key);
        }
        state
    }
}

/// A sidecar contains only the ordinary message text of one page. Its scope is
/// checked again after decoding, so a copied file cannot label a different chat.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedPage {
    version: u32,
    hub: String,
    address: Address,
    items: Vec<Item>,
}

impl SavedPage {
    pub fn from_read(hub: String, key: &ThreadKey, newest_first: &[Item]) -> Self {
        Self::from_items(hub, key, newest_first.iter())
    }

    /// From items newest first, e.g. a live transcript read backwards.
    pub fn from_items<'a>(hub: String, key: &ThreadKey, newest_first: impl Iterator<Item = &'a Item>) -> Self {
        Self { version: PAGE_VERSION, hub, address: key.address(), items: transcript_tail(newest_first) }
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        let bytes = serde_json::to_vec(self).ok()?;
        (bytes.len() <= MAX_PAGE_BYTES).then_some(bytes)
    }

    pub fn decode(bytes: &[u8], hub: &str, key: &ThreadKey) -> Option<Self> {
        if bytes.len() > MAX_PAGE_BYTES { return None; }
        let page: Self = serde_json::from_slice(bytes).ok()?;
        (page.version == PAGE_VERSION && page.hub == hub && page.address == key.address()).then_some(page)
    }

    pub fn show(self, state: &mut AppState, key: &ThreadKey) {
        let mut transcript = Transcript::new();
        transcript.replace_all(self.items, 1);
        state.transcripts.insert(key.clone(), transcript);
    }
}

fn transcript_tail<'a>(newest_first: impl Iterator<Item = &'a Item>) -> Vec<Item> {
    let mut left = PAGE_BYTES;
    let mut items = Vec::new();
    for item in newest_first.take(PAGE_ITEMS) {
        if item.id.as_str().starts_with("pending:") { continue; }
        // Display text only. Tool arguments and results, attachments, unpublished inputs,
        // request bodies and answers (including secret answers) never enter this file.
        let body = match &item.body {
            ItemBody::AgentMessage(message) if message.text.len() <= left => {
                left -= message.text.len();
                ItemBody::AgentMessage(message.clone())
            }
            ItemBody::UserMessage(message) => {
                let parts: Vec<_> = message.parts.iter().filter_map(|part| match part {
                    InputPart::Text(text) if text.role.is_none() && text.text.len() <= left => {
                        left -= text.text.len();
                        Some(InputPart::text(text.text.clone()))
                    }
                    _ => None,
                }).collect();
                if parts.is_empty() { continue; }
                ItemBody::UserMessage(hird_protocol::UserMessageItem { parts, op_id: None, sent_from: None })
            }
            _ => continue,
        };
        items.push(Item {
            id: item.id.clone(), turn_id: item.turn_id.clone(), status: item.status.clone(),
            started_at: item.started_at.clone(), completed_at: item.completed_at.clone(), body,
        });
    }
    items.reverse();
    items
}

/// Retain relative positions from the painted list while replacing content, removing missing
/// identities, and appending new identities in the server-backed view's normal order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order(Vec<(String, Vec<Address>)>);

impl Order {
    pub fn capture(sections: &[Section]) -> Self {
        Self(sections.iter().map(|s| (s.id.clone(), s.rows.iter().map(|r| r.key.address()).collect())).collect())
    }

    pub fn apply(&self, sections: &mut [Section]) {
        let ranks: BTreeMap<_, _> = self.0.iter().enumerate().map(|(rank, (id, rows))| (id.as_str(), (rank, rows))).collect();
        // Pinned, discovery and archive sections keep their fixed slots.
        for group in sections.chunk_by_mut(|left, right| left.kind == right.kind) {
            if group[0].kind == SectionKind::Group {
                group.sort_by_key(|s| ranks.get(s.id.as_str()).map_or(usize::MAX, |r| r.0));
            }
        }
        for section in sections {
            let Some((_, rows)) = ranks.get(section.id.as_str()) else { continue };
            let ranks: BTreeMap<_, _> = rows.iter().enumerate().map(|(rank, id)| (id, rank)).collect();
            let rank = |row: &crate::sidebar::ThreadRow| ranks.get(&row.key.address()).copied().unwrap_or(usize::MAX);
            if let Some(at) = section.discovery.as_ref().and_then(|d| d.caption_at) {
                let (ordinary, discovered) = section.rows.split_at_mut(at);
                ordinary.sort_by_key(rank);
                discovered.sort_by_key(rank);
            } else {
                section.rows.sort_by_key(rank);
            }
        }
    }
}

/// Keep the saved order for the reconciliation and unchanged repaints. A subsequent
/// change in the live order or an attention/unread flag restores the ordinary sort.
#[derive(Debug)]
pub struct HandoffOrder {
    saved: Order,
    first_live: Option<(Order, Vec<(bool, bool)>)>,
    finished: bool,
}

impl HandoffOrder {
    pub fn new(saved: Order) -> Self {
        Self { saved, first_live: None, finished: false }
    }

    /// Whether [`HandoffOrder::apply`] still changes anything (or remembers what it saw).
    pub fn active(&self) -> bool {
        !self.finished
    }

    pub fn apply(&mut self, sections: &mut [Section], stale: bool) {
        if self.finished { return; }
        if !stale {
            let live = (Order::capture(sections), sections.iter().flat_map(|s| &s.rows)
                .map(|r| (r.display.attention.is_some(), r.display.unseen)).collect());
            if self.first_live.as_ref().is_some_and(|before| before != &live) {
                self.first_live = None;
                self.finished = true;
                return;
            }
            if self.first_live.is_none() { self.first_live = Some(live); }
        }
        self.saved.apply(sections);
    }
}

pub fn frame_command_allowed(stale: bool, offered: Option<u64>, current: u64, command: &str) -> bool {
    command_allowed(stale || (current != 0 && offered != Some(current)), command)
}

/// Renderer commands originating from a cached frame may arrive after reconciliation.
/// Lifecycle and viewport reports and other explicitly safe commands can run in either order.
pub fn command_allowed(stale_frame: bool, command: &str) -> bool {
    !stale_frame || matches!(command,
        "shell.ready" | "shell.visible" | "shell.viewport"
        | "shell.systemTheme" | "shell.inputMode" | "shell.platform" | "shell.browserHost"
        | "shell.customFonts" | "shell.requestFeed" | "shell.requestOpen" | "shell.requestAction"
        | "shell.startupSurface" | "shell.runningCommandsExpanded" | "shell.network"
        | "shell.networkState" | "shell.wake" | "shell.diagnostics")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::AttentionMap;
    use crate::sidebar::{Grouping, Open, Ordering, sections};
    use serde_json::json;

    fn fixture() -> AppState {
        let mut state = AppState::new();
        state.hub.hub_id = Some("hub-id".into());
        state.set_targets(vec![serde_json::from_value(json!({
            "id": "box", "name": "Desk", "transport": { "kind": "ssh", "host": "private-ssh-host" },
            "enabled": true, "state": { "status": "connected" }
        })).unwrap()]);
        state.set_projects(&TargetId::new("box"), vec![serde_json::from_value(json!({
            "id": "p", "name": "Example", "folder": "/demo", "createdAt": "2026-12-04T00:00:00Z"
        })).unwrap()]);
        add(&mut state, "one", "First", 1);
        add(&mut state, "two", "Second", 2);
        state
    }

    fn add(state: &mut AppState, id: &str, title: &str, time: u32) {
        let summary = serde_json::from_value(json!({
            "id": id, "instance": "example", "title": title, "cwd": "/demo",
            "state": "idle", "control": "free", "originKind": "hird",
            "createdAt": "2026-12-04T00:00:00Z",
            "updatedAt": format!("2026-12-04T00:00:{time:02}Z")
        })).unwrap();
        state.upsert_summary(&TargetId::new("box"), summary);
    }

    fn ordered(state: &AppState) -> Vec<Section> {
        sections(state, &AttentionMap::compute(state), Grouping::default(), Ordering::default(), "",
            Open::default(), 0, crate::time::Zone::UTC)
    }

    fn ids(sections: &[Section]) -> Vec<&str> {
        sections.iter().flat_map(|s| s.rows.iter().map(|r| r.key.thread.as_str())).collect()
    }

    #[test]
    fn round_trip_is_scoped_and_projects_only_display_data() {
        let mut state = fixture();
        let key = ThreadKey::new("box", "one");
        state.selection = Selection::Thread(key.clone());
        state.view.insert(key.clone(), ViewPref { pinned: true, unseen: true, ..Default::default() });
        state.threads.get_mut(&key).unwrap().summary.project = Some(serde_json::from_value(json!({
            "kind": "user", "id": "p", "path": "/demo", "displayName": "Example",
            "crossTargetKey": "example.test/repo?token=private-token"
        })).unwrap());
        let mut transcript = Transcript::new();
        let message = |id: &str, text: &str| json!({
            "id": id, "turnId": "turn", "status": "completed", "kind": "userMessage",
            "parts": [
                { "type": "text", "text": text },
                { "type": "text", "text": "private-context", "role": "context" }
            ]
        });
        transcript.replace_all(vec![
            serde_json::from_value(message("message", "The visible tail")).unwrap(),
            serde_json::from_value(json!({
                "id": "req", "turnId": "turn", "status": "inProgress", "kind": "request",
                "requestId": "request", "state": "pending", "requestKind": "future",
                "secret": "private-answer"
            })).unwrap(),
            serde_json::from_value(message("pending:op", "private-unsent")).unwrap(),
        ], 1);
        transcript.position = Some(hird_protocol::JournalPosition { epoch: hird_protocol::Epoch(1), seq: hird_protocol::Seq(2) });
        state.transcripts.insert(key.clone(), transcript);
        let prefs = UiPrefs { composer_history: vec!["private-draft".into()].into(), ..UiPrefs::default() };
        let snapshot = Snapshot::capture("localhost:1234".into(), &state, &prefs, Order::capture(&ordered(&state)), true, 0);
        let bytes = snapshot.encode().unwrap();
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(!text.contains("private-"), "{text}");
        assert!(Snapshot::decode(&bytes, "different", None).is_none());
        assert!(Snapshot::decode(&bytes, "localhost:1234", Some("different")).is_none());
        let restored = Snapshot::decode(&bytes, "localhost:1234", Some("hub-id")).unwrap();
        assert_eq!(restored, snapshot);
        let displayed = restored.display();
        assert_eq!(displayed.selected_thread(), Some(&key));
        assert_eq!(displayed.projects[0].name, "Example");
        assert!(displayed.view[&key].pinned);
        assert_eq!(displayed.transcripts[&key].items().len(), 1);
        assert!(displayed.transcripts[&key].position.is_none());
        assert!(!displayed.hub.attached);

        state.transcripts.get_mut(&key).unwrap().history_away = true;
        let mut while_reading_old = Snapshot::capture("localhost:1234".into(), &state, &prefs, Order::default(), true, 0);
        while_reading_old.keep_newest_page(&restored);
        assert_eq!(while_reading_old.display().transcripts[&key].items(), displayed.transcripts[&key].items());
    }

    #[test]
    fn older_newer_and_corrupt_versions_are_discarded() {
        let snapshot = Snapshot::capture("local".into(), &AppState::new(), &UiPrefs::default(), Order::default(), false, 0);
        let mut encoded: Value = serde_json::from_slice(&snapshot.encode().unwrap()).unwrap();
        for version in [0, VERSION + 1] {
            encoded["version"] = json!(version);
            assert!(Snapshot::decode(&serde_json::to_vec(&encoded).unwrap(), "local", None).is_none());
        }
        assert!(Snapshot::decode(b"{", "local", None).is_none());
        assert!(Snapshot::decode(&vec![b' '; MAX_BYTES + 1], "local", None).is_none());
    }

    #[test]
    fn a_refresh_replaces_data_and_keeps_survivors_in_place() {
        let mut state = fixture();
        add(&mut state, "gone", "Old", 3);
        let before = ordered(&state);
        let order = Order::capture(&before);
        assert_eq!(ids(&before), ["gone", "two", "one"]);

        state.remove_thread(&ThreadKey::new("box", "gone"));
        add(&mut state, "one", "Renamed", 8);
        add(&mut state, "new", "New", 9);
        let mut after = ordered(&state);
        assert_eq!(ids(&after), ["new", "one", "two"]);
        order.apply(&mut after);
        assert_eq!(ids(&after), ["two", "one", "new"]);
        assert_eq!(after.iter().flat_map(|s| s.rows.iter()).nth(1).unwrap().title, "Renamed");
    }

    #[test]
    fn the_next_live_attention_change_restores_normal_ordering() {
        let mut state = fixture();
        let mut order = HandoffOrder::new(Order::capture(&ordered(&state)));
        add(&mut state, "one", "First", 8);
        let mut fresh = ordered(&state);
        order.apply(&mut fresh, false);
        assert_eq!(ids(&fresh), ["two", "one"]);
        let mut same = ordered(&state);
        order.apply(&mut same, false);
        assert_eq!(ids(&same), ["two", "one"]);

        state.threads.get_mut(&ThreadKey::new("box", "one")).unwrap().summary.state = hird_protocol::ThreadState::NeedsAttention;
        let mut attention = ordered(&state);
        order.apply(&mut attention, false);
        assert_eq!(ids(&attention), ["one", "two"]);
    }

    #[test]
    fn cached_conversation_keeps_the_newest_page_within_the_text_budget() {
        let mut state = fixture();
        let key = ThreadKey::new("box", "one");
        state.selection = Selection::Thread(key.clone());
        let mut transcript = Transcript::new();
        let message = |i: usize, text: String| serde_json::from_value(json!({
            "id": format!("msg-{i}"), "turnId": "turn", "status": "completed",
            "kind": "agentMessage", "text": text
        })).unwrap();
        transcript.replace_all((0..=PAGE_ITEMS).map(|i| message(i, "a".repeat(200))).collect(), 1);
        transcript.position = Some(hird_protocol::JournalPosition { epoch: hird_protocol::Epoch(1), seq: hird_protocol::Seq(2) });
        state.transcripts.insert(key.clone(), transcript);
        let capture = |state: &AppState| Snapshot::capture("local".into(), state, &UiPrefs::default(), Order::default(), false, 0);

        let snapshot = capture(&state);
        let bytes = snapshot.encode().unwrap();
        let restored = Snapshot::decode(&bytes, "local", None).unwrap().display();
        let items = restored.transcripts[&key].items();
        assert_eq!(items.len(), PAGE_ITEMS);
        assert_eq!(items.first().unwrap().id.as_str(), "msg-1");
        assert_eq!(items.last().unwrap().id.as_str(), format!("msg-{PAGE_ITEMS}"));

        let size = 1024;
        let mut items: Vec<_> = (0..PAGE_ITEMS).map(|i| message(i, "a".repeat(size))).collect();
        items.push(message(PAGE_ITEMS, "X".repeat(PAGE_BYTES + 1)));
        state.transcripts.get_mut(&key).unwrap().replace_all(items, 1);
        let snapshot = capture(&state);
        let restored = snapshot.display();
        let items = restored.transcripts[&key].items();
        assert_eq!(items.len(), PAGE_BYTES / size);
        assert_eq!(items.last().unwrap().id.as_str(), format!("msg-{}", PAGE_ITEMS - 1));
        assert!(!String::from_utf8(snapshot.encode().unwrap()).unwrap().contains(&"X".repeat(PAGE_BYTES)));
    }

    #[test]
    fn stale_ui_commands_require_a_new_click_and_live_notifications_keep_their_authority() {
        for cmd in ["composer.send", "request.answer", "sidebar.rowAction", "bulk.archive", "terminal.write"] {
            assert!(!command_allowed(true, cmd));
            assert!(command_allowed(false, cmd));
        }
        assert!(command_allowed(true, "shell.visible"));
        assert!(command_allowed(true, "shell.wake"));
        assert!(frame_command_allowed(true, None, 1, "shell.runningCommandsExpanded"));
        assert!(!frame_command_allowed(true, None, 1, "composer.action"));
        assert!(!frame_command_allowed(false, Some(0), 1, "sidebar.action"));
        assert!(!frame_command_allowed(false, None, 1, "sidebar.action"));
        assert!(frame_command_allowed(false, Some(1), 1, "sidebar.action"));
        assert!(command_allowed(true, "shell.requestAction"));
        assert!(!command_allowed(true, "shell.visibleRequests"));
    }
}
