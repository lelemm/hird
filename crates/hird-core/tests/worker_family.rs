mod common;

use hird_core::{
    attention::AttentionMap,
    demo::threads,
    header::{Banner, header},
    sidebar::{Grouping, NeedsCycle, Open, Ordering, SectionKind, needs_you, sections},
    time::Zone,
    worker_family::{self, Parent},
};

fn list(c: &hird_core::client::Client) -> Vec<hird_core::sidebar::Section> {
    sections(
        &c.state,
        &AttentionMap::compute(&c.state),
        Grouping::default(),
        Ordering::default(),
        "",
        Open {
            muted: true,
            archived: true,
        },
        common::NOW,
        Zone::UTC,
    )
}

#[test]
fn needs_you_cycles_to_an_archived_root_and_worker_with_pending_requests() {
    let (mut c, _) = common::boot();
    let root = threads::fix();
    let worker = threads::index();
    let ancestor = threads::orchestrator();
    c.state.threads.get_mut(&ancestor).unwrap().summary.archived = true;
    assert!(c.state.summary(&worker).unwrap().spawned_by.is_some());
    assert!(c.state.summary(&root).unwrap().spawned_by.is_none());
    for key in [&root, &worker] {
        let summary = &mut c.state.threads.get_mut(key).unwrap().summary;
        summary.archived = true;
        summary.state = hird_protocol::ThreadState::Idle;
        c.state.hints.remove(key);
    }
    let waiters = |client: &hird_core::client::Client| needs_you(&client.state, &AttentionMap::compute(&client.state), common::NOW);
    assert!(waiters(&c).iter().all(|row| row.key != root && row.key != worker));
    let listed = |c: &hird_core::client::Client, key: &hird_core::ThreadKey| {
        sections(&c.state, &AttentionMap::compute(&c.state), Grouping::default(), Ordering::default(),
            "", Open::default(), common::NOW, Zone::UTC).into_iter().any(|s| {
            s.visible_rows().iter().any(|row| &row.key == key && !row.archived)
        })
    };
    assert!(!listed(&c, &root) && !listed(&c, &ancestor));
    for key in [&root, &worker] {
        c.state.threads.get_mut(key).unwrap().summary.state = hird_protocol::ThreadState::NeedsAttention;
    }
    assert!(listed(&c, &root) && listed(&c, &ancestor));
    let waiting = waiters(&c);
    for key in [&root, &worker] {
        assert_eq!(waiting.iter().filter(|row| &row.key == key).count(), 1);
    }
    let mut cycle = NeedsCycle::default();
    let visited: std::collections::BTreeSet<_> = (0..waiting.len()).filter_map(|_| cycle.next(&waiting)).collect();
    assert!(visited.contains(&root) && visited.contains(&worker));
}

#[test]
fn a_worker_whose_parent_is_archived_stays_under_that_parent() {
    let (mut c, _) = common::boot();
    let parent = threads::orchestrator();
    let worker = threads::users();
    let summary = c.state.summary(&worker).unwrap();
    assert_eq!(
        worker_family::parent(&c.state, summary),
        Some(Parent::Active)
    );

    // This is the idle-family case. A pending worker intentionally exposes
    // its path through an already archived ancestor.
    let index = threads::index();
    c.state.threads.get_mut(&index).unwrap().summary.state = hird_protocol::ThreadState::Done;
    c.state.hints.remove(&index);
    c.state.threads.get_mut(&parent).unwrap().summary.archived = true;
    assert_eq!(
        worker_family::parent(&c.state, c.state.summary(&worker).unwrap()),
        Some(Parent::Archived)
    );
    let sections = list(&c);
    assert!(
        sections
            .iter()
            .any(|s| s.kind == SectionKind::Archived && s.rows.iter().any(|row| row.key == parent))
    );
    assert!(
        !sections
            .iter()
            .flat_map(|s| &s.rows)
            .any(|row| row.key == worker)
    );
    let agents =
        hird_core::agents::agents_panel(&c.state, &AttentionMap::compute(&c.state), &parent)
            .unwrap();
    assert!(
        agents
            .workers
            .iter()
            .any(|row| row.key.as_ref() == Some(&worker))
    );
}

#[test]
fn a_top_level_thread_with_a_stale_self_root_has_no_worker_banner() {
    let (mut c, _) = common::boot();
    let key = threads::orchestrator();
    let summary = &mut c.state.threads.get_mut(&key).unwrap().summary;
    assert!(!worker_family::is_worker(summary));
    summary.root = Some(hird_protocol::Address::new(
        &hird_protocol::TargetId::new("old-target"),
        &summary.id,
    ));
    assert!(c.state.key_of(c.state.summary(&key).unwrap().root.as_ref().unwrap()).is_none());

    let view = header(&c.state, &AttentionMap::compute(&c.state), &key).unwrap();
    assert!(!view.banners.iter().any(|banner| matches!(banner, Banner::WorkerFamily(_))));
}

#[test]
fn opening_a_worker_with_missing_ancestry_preserves_its_history_and_skips_the_budget_request() {
    let (mut c, hub) = common::boot();
    let worker = threads::users();
    let parent = threads::orchestrator();
    c.state.remove_thread(&parent);
    assert_ne!(c.state.selected_thread(), Some(&worker));

    let section = list(&c)
        .into_iter()
        .find(|section| section.rows.iter().any(|row| row.key == worker))
        .expect("the worker remains reachable");
    assert_eq!(section.kind, SectionKind::UnplacedWorkers);
    let before = hub
        .requests()
        .iter()
        .filter(|(_, method, _)| method == "mesh/budget")
        .count();
    c.state.transcripts.remove(&worker);
    c.open(&worker);
    common::settle(&mut c, &hub);
    assert_eq!(c.state.selected_thread(), Some(&worker));
    assert!(
        c.state
            .transcripts
            .get(&worker)
            .is_some_and(|transcript| !transcript.items().is_empty())
    );
    assert_eq!(
        hub.requests()
            .iter()
            .filter(|(_, method, _)| method == "mesh/budget")
            .count(),
        before
    );
    let view = header(&c.state, &AttentionMap::compute(&c.state), &worker).unwrap();
    assert!(view.banners.iter().any(|banner| matches!(banner, Banner::WorkerFamily(message) if message.contains("still read its history"))));
}

#[test]
fn protected_workers_stay_visible_under_an_archived_ancestor() {
    for state in [
        hird_protocol::ThreadState::Running,
        hird_protocol::ThreadState::Waiting,
        hird_protocol::ThreadState::NeedsAttention,
    ] {
        let (mut c, _) = common::boot();
        let parent = threads::orchestrator();
        let worker = threads::users();
        c.state.threads.get_mut(&parent).unwrap().summary.archived = true;
        assert!(
            !list(&c)
                .iter()
                .flat_map(|section| &section.rows)
                .any(|row| row.key == worker)
        );

        c.state.threads.get_mut(&worker).unwrap().summary.state = state.clone();
        let sections = list(&c);
        let actual: Vec<_> = sections
            .iter()
            .filter(|section| section.rows.iter().any(|row| row.key == worker))
            .collect();
        assert_eq!(actual.len(), 1, "{state:?}");
        assert_eq!(actual[0].kind, SectionKind::ProtectedWorkers);
    }
}

#[test]
fn pending_work_survives_closed_mute_and_archive_and_missing_remote_ancestry() {
    use hird_core::{attention::Attention, hints::RequestKindWord};
    use hird_protocol::ThreadState;

    let (mut c, hub) = common::boot();
    let worker = threads::index();
    let parent = threads::orchestrator();
    assert_ne!(worker.target, parent.target);
    c.open(&worker);
    common::settle(&mut c, &hub);
    assert_eq!(
        AttentionMap::compute(&c.state).of(&worker),
        Some(Attention::Request(RequestKindWord::Approval))
    );

    // The visible request is newer than the summary. Missing ancestry and the
    // worker's own archive/mute settings must not hide that approval.
    c.state.remove_thread(&parent);
    let summary = &mut c.state.threads.get_mut(&worker).unwrap().summary;
    summary.spawned_by = Some(parent.address());
    summary.archived = true;
    summary.state = ThreadState::Idle;
    c.state.view.entry(worker.clone()).or_default().muted = true;
    let shown = |c: &hird_core::client::Client| {
        sections(
            &c.state,
            &AttentionMap::compute(&c.state),
            Grouping::default(),
            Ordering::default(),
            "",
            Open::default(),
            common::NOW,
            Zone::UTC,
        )
        .into_iter()
        .find(|s| s.visible_rows().iter().any(|r| r.key == worker))
        .map(|s| s.kind)
    };
    assert_eq!(shown(&c), Some(SectionKind::ProtectedWorkers));

    let map = AttentionMap::compute(&c.state);
    let waiting = needs_you(&c.state, &map, common::NOW);
    let mut cycle = NeedsCycle::default();
    let visited: Vec<_> = (0..waiting.len())
        .filter_map(|_| cycle.next(&waiting))
        .collect();
    assert_eq!(visited.iter().filter(|key| **key == worker).count(), 1);
    assert_eq!(
        map.of(&worker),
        Some(Attention::Request(RequestKindWord::Approval))
    );

    c.open(&threads::users());
    assert_ne!(c.state.selected_thread(), Some(&worker));
    let mut cycle = NeedsCycle::default();
    let focused = (0..waiting.len())
        .filter_map(|_| cycle.next(&waiting))
        .find(|key| key == &worker)
        .expect("the keyboard cycle reaches the archived worker");
    c.open(&focused);
    assert_eq!(c.state.selected_thread(), Some(&worker));
    assert!(
        c.state
            .transcripts
            .get(&worker)
            .is_some_and(|t| !t.items().is_empty())
    );

    c.state.hints.remove(&worker);
    assert_eq!(shown(&c), None, "an idle worker has no pending work left");
    let section = list(&c)
        .into_iter()
        .find(|s| s.rows.iter().any(|r| r.key == worker))
        .unwrap();
    assert_eq!(section.kind, SectionKind::UnplacedWorkers);
    assert!(section.collapsed);
    let row = section.rows.iter().find(|row| row.key == worker).unwrap();
    assert!(row.muted && row.archived);
}

#[test]
fn an_old_native_subagent_without_a_parent_address_stays_reachable_as_a_worker() {
    use hird_core::demo::Scene;
    let (mut c, hub) = common::boot();
    hub.play(Scene::HarnessSubagents);
    common::settle(&mut c, &hub);
    let worker = threads::subagent_schema();
    let parent = threads::search();
    assert!(c.state.summary(&worker).unwrap().subagent.is_some());
    let section = |c: &hird_core::client::Client| {
        list(c)
            .into_iter()
            .find(|s| s.rows.iter().any(|r| r.key == worker))
            .map(|s| s.kind)
    };
    assert_eq!(section(&c), None, "the live parent holds the subagent");
    c.state.remove_thread(&parent);
    let mut legacy = c.state.summary(&worker).unwrap().clone();
    legacy.spawned_by = None;
    c.state.upsert_summary(&worker.target, legacy);
    assert_eq!(section(&c), Some(SectionKind::UnplacedWorkers));
    c.state.transcripts.remove(&worker);
    c.open(&worker);
    common::settle(&mut c, &hub);
    assert_eq!(c.state.selected_thread(), Some(&worker));
    assert!(
        c.state
            .transcripts
            .get(&worker)
            .is_some_and(|t| !t.items().is_empty())
    );
}

#[derive(Clone, Default)]
struct FamilyLink {
    to_window:
        std::rc::Rc<std::cell::RefCell<std::collections::VecDeque<hird_protocol::rpc::Message>>>,
    from_window: std::rc::Rc<std::cell::RefCell<Vec<hird_protocol::rpc::Message>>>,
}

impl hird_core::link::HubLink for FamilyLink {
    fn send(&mut self, message: hird_protocol::rpc::Message) {
        self.from_window.borrow_mut().push(message);
    }

    fn poll(&mut self) -> Option<hird_protocol::rpc::Message> {
        self.to_window.borrow_mut().pop_front()
    }
}

impl FamilyLink {
    fn push(&self, message: hird_protocol::rpc::Message) {
        self.to_window.borrow_mut().push_back(message);
    }

    fn reply(&self, id: hird_protocol::rpc::RpcId, result: serde_json::Value) {
        self.push(hird_protocol::rpc::Message::Response { id, result });
    }

    fn routed_calls(&self, method: &str) -> Vec<(hird_protocol::rpc::RpcId, serde_json::Value)> {
        use hird_protocol::rpc::Message;
        self.from_window
            .borrow()
            .iter()
            .filter_map(|request| match request {
                Message::Request {
                    id,
                    method: name,
                    params,
                } if name == "hub/request" && params.get("method")?.as_str() == Some(method) => {
                    Some((id.clone(), params.clone()))
                }
                _ => None,
            })
            .collect()
    }
}

fn target_state(status: &str) -> serde_json::Value {
    serde_json::json!({ "status": status })
}

fn summary(id: &str, parent: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "id": id, "title": id, "instance": "fake", "cwd": "/work",
        "state": "idle", "control": "free", "originKind": "hird", "spawnedBy": parent,
        "createdAt": "2026-11-27T00:00:00Z", "updatedAt": "2026-11-27T00:00:00Z"
    })
}

fn attached(link: &FamilyLink) -> hird_core::client::Client {
    use serde_json::json;
    use hird_protocol::rpc::Message;

    let mut client = hird_core::client::Client::new(
        Box::new(link.clone()),
        "test",
        hird_protocol::ClientId::new("window"),
    );
    let hello = link
        .from_window
        .borrow()
        .iter()
        .find_map(|req| match req {
            Message::Request { id, method, .. } if method == "hub/hello" => Some(id.clone()),
            _ => None,
        })
        .expect("the window attaches to the hub");
    link.reply(hello, json!({
        "build": "test",
        "targets": [
            {"id": "parent-box", "name": "Parent box", "enabled": true, "transport": {"kind": "local"},
             "state": target_state("connected")},
            {"id": "worker-box", "name": "Worker box", "enabled": true, "transport": {"kind": "local"},
             "state": target_state("connected")}
        ]
    }));
    client.pump();
    client
}

fn publish_index(link: &FamilyLink, target: &str, changed: Vec<serde_json::Value>) {
    let (id, _) = link
        .routed_calls("thread/sync")
        .into_iter()
        .rev()
        .find(|(_, args)| args["target"] == target)
        .expect("the window requests a full or incremental index");
    link.reply(
        id,
        serde_json::json!({ "token": "sync", "full": true, "changed": changed }),
    );
}

#[test]
fn routed_index_reconnect_classifies_two_parent_targets_and_preserves_pending_requests() {
    use serde_json::json;
    use hird_core::ThreadKey;
    use hird_protocol::rpc::Message;

    let link = FamilyLink::default();
    let mut client = attached(&link);
    let archived_worker = ThreadKey::new("worker-box", "archived-local-worker");
    let active_worker = ThreadKey::new("worker-box", "pending-approval");
    let mut archived = summary(archived_worker.thread.as_str(), Some("parent-box/root"));
    archived["archived"] = json!(true);
    let mut approval = summary(active_worker.thread.as_str(), Some("parent-box/root"));
    approval["state"] = json!("needsAttention");
    approval["root"] = json!("parent-box/root");
    approval["archived"] = json!(true);
    client
        .state
        .view
        .entry(active_worker.clone())
        .or_default()
        .muted = true;
    publish_index(
        &link,
        "worker-box",
        vec![
            archived,
            approval,
            summary("other-worker", Some("worker-box/old-root")),
        ],
    );
    assert!(client.pump());
    let groups = |c: &hird_core::client::Client| {
        list(c)
            .into_iter()
            .filter(|s| s.kind == SectionKind::UnplacedWorkers)
            .map(|s| {
                (
                    s.header.unwrap().left,
                    s.rows.into_iter().map(|r| r.title).collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>()
    };
    let assert_available = |c: &hird_core::client::Client| {
        let section = list(c)
            .into_iter()
            .find(|s| s.visible_rows().iter().any(|r| r.key == active_worker))
            .expect("the pending worker stays visible");
        assert_eq!(section.kind, SectionKind::ProtectedWorkers);
        let waiting = needs_you(&c.state, &AttentionMap::compute(&c.state), common::NOW);
        assert_eq!(
            NeedsCycle::default().next(&waiting),
            Some(active_worker.clone())
        );
    };
    let target = |status| {
        link.push(Message::notification(
            "hub/target/state",
            json!({
                "id": "parent-box", "state": target_state(status)
            }),
        ))
    };
    let reads = || {
        link.routed_calls("thread/sync")
            .into_iter()
            .filter(|(_, args)| args["target"] == "parent-box")
            .count()
    };

    assert_available(&client);
    assert_eq!(reads(), 1);
    assert_eq!(
        groups(&client),
        [
            (
                "Parent unavailable on Parent box · 1".into(),
                vec![archived_worker.thread.to_string()]
            ),
            (
                "Parent not found on Worker box · 1".into(),
                vec!["other-worker".to_owned()]
            ),
        ]
    );
    publish_index(&link, "parent-box", vec![]);
    client.pump();
    assert_available(&client);
    assert_eq!(groups(&client)[0].0, "Parent not found on Parent box · 1");

    target("offline");
    client.pump();
    assert_available(&client);
    assert_eq!(groups(&client)[0].0, "Parent unavailable on Parent box · 1");
    target("connected");
    target("connected");
    client.pump();
    assert_eq!(reads(), 2, "the reconnect sends one sync for this target");
    assert_eq!(groups(&client)[0].0, "Parent unavailable on Parent box · 1");

    let old_read = link
        .routed_calls("thread/sync")
        .into_iter()
        .rev()
        .find(|(_, params)| params["target"] == "parent-box")
        .unwrap()
        .0;
    target("offline");
    target("connected");
    client.pump();
    assert_eq!(
        reads(),
        3,
        "the previous connection's unanswered read cannot delay a new one"
    );
    link.reply(
        old_read,
        json!({ "token": "expired", "full": true, "changed": [] }),
    );
    client.pump();
    assert_eq!(groups(&client)[0].0, "Parent unavailable on Parent box · 1");
    assert_available(&client);

    let mut ancestor = summary("root", None);
    ancestor["archived"] = json!(true);
    publish_index(&link, "parent-box", vec![ancestor]);
    client.pump();
    assert_available(&client);
    assert_eq!(
        groups(&client).len(),
        1,
        "the idle worker follows the archived parent"
    );
    assert!(list(&client).iter().any(|s| {
        s.kind == SectionKind::Group && s.visible_rows().iter()
            .any(|r| r.key.address().as_str() == "parent-box/root" && !r.archived)
    }));
    client.open(&active_worker);
    assert!(
        link.routed_calls("thread/subscribe")
            .iter()
            .any(|(_, call)| call["target"] == "worker-box"
                && call["params"]["threadId"] == "pending-approval")
    );
    let root = ThreadKey::new("parent-box", "root");
    client.refresh_budget(&root.address());
    let (budget_call, _) = link
        .routed_calls("mesh/budget")
        .pop()
        .expect("the root was listed during this read");
    link.push(Message::Error {
        id: Some(budget_call),
        error: hird_protocol::rpc::ErrorObject::new(
            hird_protocol::rpc::ErrorCode::ThreadNotFound,
            "the root is not a thread on this target",
        ),
    });
    client.pump();
    assert!(
        client.errors.is_empty(),
        "a missing-root reply is surfaced as ancestry, without a raw error"
    );
    let notice = header(
        &client.state,
        &AttentionMap::compute(&client.state),
        &active_worker,
    )
    .unwrap();
    assert!(
        notice
            .banners
            .iter()
            .any(|banner| matches!(banner, Banner::WorkerFamily(_)))
    );

    link.push(Message::notification(
        "hub/notification",
        json!({
            "target": "parent-box", "method": "thread/updated",
            "params": {"thread": summary("root", None), "token": "restored"}
        }),
    ));
    client.pump();
    let map = AttentionMap::compute(&client.state);
    let agents = hird_core::agents::agents_panel(&client.state, &map, &root).unwrap();
    assert!(
        agents
            .workers
            .iter()
            .any(|r| r.key.as_ref() == Some(&active_worker) && r.display.attention.is_some())
    );
    let waiting = needs_you(&client.state, &map, common::NOW);
    assert_eq!(NeedsCycle::default().next(&waiting), Some(active_worker));
}

#[test]
fn family_placement_matrix_keeps_worker_flags_out_of_ordinary_folds() {
    use hird_core::sidebar::RowRight;
    use hird_protocol::ThreadState;

    for parent_case in ["live", "archived", "missing", "offline", "legacy"] {
        for worker_state in [
            ThreadState::Idle,
            ThreadState::Running,
            ThreadState::Waiting,
            ThreadState::NeedsAttention,
        ] {
            for (muted, archived) in [(false, false), (true, false), (false, true), (true, true)] {
                let (mut client, _) = common::boot();
                let parent = threads::orchestrator();
                let worker = threads::billing();
                let record = &mut client.state.threads.get_mut(&worker).unwrap().summary;
                record.spawned_by = Some(parent.address());
                record.state = worker_state.clone();
                record.archived = archived;
                record.turn_active = None;
                let needle = record.title.clone();
                client.state.hints.remove(&worker);
                client.state.view.entry(worker.clone()).or_default().muted = muted;
                match parent_case {
                    "archived" => {
                        client
                            .state
                            .threads
                            .get_mut(&parent)
                            .unwrap()
                            .summary
                            .archived = true
                    }
                    "missing" => client.state.remove_thread(&parent),
                    "offline" => {
                        let entry = &mut client
                            .state
                            .targets
                            .iter_mut()
                            .find(|t| t.entry.id == parent.target)
                            .unwrap()
                            .entry;
                        entry.state.status = hird_protocol::attach::ConnectionStatus::Offline;
                    }
                    "legacy" => {
                        let summary = &mut client.state.threads.get_mut(&worker).unwrap().summary;
                        summary.spawned_by = None;
                        summary.subagent = Some(hird_protocol::HarnessSubagent {
                            agent_id: None,
                            agent_type: None,
                            status: hird_protocol::SubagentStatus::Completed,
                            read_only: None,
                        });
                    }
                    _ => {}
                }
                let expected = match (parent_case, &worker_state) {
                    ("live", _) | ("archived", ThreadState::Idle) => None,
                    (_, ThreadState::Idle) => Some(SectionKind::UnplacedWorkers),
                    (_, _) => Some(SectionKind::ProtectedWorkers),
                };
                let projected = |query| {
                    sections(
                        &client.state,
                        &AttentionMap::compute(&client.state),
                        Grouping::default(),
                        Ordering::default(),
                        query,
                        Open::default(),
                        common::NOW,
                        Zone::UTC,
                    )
                };
                let ordinary = projected("");
                let matching: Vec<_> = ordinary
                    .iter()
                    .filter(|s| s.rows.iter().any(|r| r.key == worker))
                    .collect();
                let case =
                    format!("{parent_case} {worker_state:?} muted={muted} archived={archived}");
                assert_eq!(matching.len(), usize::from(expected.is_some()), "{case}");
                if let Some(section) = matching.first() {
                    assert_eq!(Some(section.kind.clone()), expected, "{case}");
                    let row = section.rows.iter().find(|row| row.key == worker).unwrap();
                    assert_eq!((row.muted, row.archived), (muted, archived));
                    match (muted, archived) {
                        (true, true) => {
                            assert_eq!(row.right, RowRight::WorkerFlags("muted · archived"))
                        }
                        (true, false) => assert_eq!(row.right, RowRight::WorkerFlags("muted")),
                        (false, true) => assert_eq!(row.right, RowRight::WorkerFlags("archived")),
                        (false, false) => assert!(matches!(row.right, RowRight::Age(_))),
                    }
                    assert_eq!(
                        section.collapsed,
                        section.kind == SectionKind::UnplacedWorkers
                    );
                    assert!(
                        projected(&needle)
                            .iter()
                            .flat_map(|s| s.visible_rows())
                            .any(|r| r.key == worker),
                        "{case}"
                    );
                }
                if worker_state == ThreadState::NeedsAttention {
                    assert!(
                        needs_you(
                            &client.state,
                            &AttentionMap::compute(&client.state),
                            common::NOW
                        )
                        .iter()
                        .any(|entry| entry.key == worker),
                        "{case}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_disconnected_native_subagent_keeps_its_request_in_the_cycle_without_answer_authority() {
    use hird_core::demo::Scene;
    use hird_protocol::attach::{ConnectionStatus, TargetTransport, WslTransport};

    let (mut client, hub) = common::boot();
    hub.play(Scene::HarnessSubagents);
    common::settle(&mut client, &hub);
    let worker = threads::subagent_explore();
    client.state.threads.get_mut(&worker).unwrap().summary.state =
        hird_protocol::ThreadState::NeedsAttention;
    assert!(client.state.may_answer(&worker));
    assert!(!client.state.may_act(&worker));

    let target = client
        .state
        .targets
        .iter_mut()
        .find(|target| target.entry.id == worker.target)
        .unwrap();
    target.entry.transport = TargetTransport::Wsl(WslTransport {
        distro: "Test distro".into(),
        user: None,
    });
    target.entry.state.status = ConnectionStatus::Stopped;
    target.commands_current = false;
    assert!(!client.state.may_answer(&worker));
    assert!(
        needs_you(
            &client.state,
            &AttentionMap::compute(&client.state),
            common::NOW
        )
        .iter()
        .any(|entry| entry.key == worker)
    );
    assert!(
        list(&client)
            .iter()
            .any(|s| s.kind == SectionKind::ProtectedWorkers
                && s.visible_rows().iter().any(|r| r.key == worker))
    );
}

#[test]
fn pending_descendant_is_reachable_even_when_its_live_parent_is_in_the_unresolved_fold() {
    let (mut client, _) = common::boot();
    let root = threads::orchestrator();
    let parent = threads::search();
    let worker = threads::index();
    let parent_record = &mut client.state.threads.get_mut(&parent).unwrap().summary;
    parent_record.state = hird_protocol::ThreadState::Idle;
    parent_record.turn_active = None;
    client.state.hints.remove(&parent);
    client.state.remove_thread(&root);

    let sections = list(&client);
    let unresolved = sections
        .iter()
        .find(|s| s.rows.iter().any(|r| r.key == parent))
        .unwrap();
    assert_eq!(unresolved.kind, SectionKind::UnplacedWorkers);
    assert!(unresolved.collapsed);
    assert!(
        sections
            .iter()
            .any(|s| s.kind == SectionKind::ProtectedWorkers
                && s.visible_rows().iter().any(|r| r.key == worker))
    );
}


#[test]
fn keep_as_a_thread_changes_placement_only_after_acknowledgement_and_can_be_undone() {
    let (mut c, _) = common::boot();
    let worker = threads::users();
    let parent = threads::orchestrator();
    c.state.threads.remove(&parent);
    c.state.hints.remove(&worker);
    let original = c.state.summary(&worker).unwrap().spawned_by.clone();
    assert_eq!(original, Some(parent.address()));
    let section = |c: &hird_core::client::Client| list(c).into_iter()
        .find(|section| section.rows.iter().any(|row| row.key == worker)).unwrap().kind;
    assert_eq!(section(&c), SectionKind::UnplacedWorkers);
    c.state.hub.thread_family_delete = true;
    c.keep_orphans(&[worker.clone()], true);
    assert_eq!(section(&c), SectionKind::UnplacedWorkers);
    let view = |kept| serde_json::json!({ "views": [{
        "target": worker.target, "threadId": worker.thread, "keptAsThread": kept,
    }] });
    c.state.apply_view(&view(true));
    assert_eq!(section(&c), SectionKind::Group);
    assert_eq!(c.state.summary(&worker).unwrap().spawned_by, original);
    let before_state = c.state.summary(&worker).unwrap().state.clone();
    c.state.threads.get_mut(&worker).unwrap().summary.state = hird_protocol::ThreadState::Waiting;
    assert_eq!(section(&c), SectionKind::ProtectedWorkers);
    c.state.threads.get_mut(&worker).unwrap().summary.state = before_state;
    c.keep_orphans(&[worker.clone()], false);
    assert_eq!(section(&c), SectionKind::Group);
    c.state.apply_view(&view(false));
    assert_eq!(section(&c), SectionKind::UnplacedWorkers);
    assert_eq!(c.state.summary(&worker).unwrap().spawned_by, original);
}
