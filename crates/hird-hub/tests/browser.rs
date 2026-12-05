//! A fake daemon and fake windows exercising browser requests over both hub links.

mod support;

use serde_json::{Value, json};
use support::{Client, FakeDaemon, Home, wait_until};
use hird_protocol::attach::{self, ConnectionStatus};
use hird_protocol::methods;
use hird_protocol::rpc::{ErrorCode, ErrorObject, Message, RpcId};

fn list_tabs(daemon: &FakeDaemon) -> i64 {
    list_thread_tabs(daemon, "thread-with-tabs")
}

fn list_thread_tabs(daemon: &FakeDaemon, thread: &str) -> i64 {
    daemon
        .originate(
            methods::names::BROWSER_CALL,
            json!({
                "threadId": thread,
                "action": { "kind": "list" },
            }),
        )
        .expect("send browser/call")
}

fn request(window: &Client) -> (RpcId, Value) {
    let mut found = None;
    wait_until("hub/browser/call", || {
        found = window.drain().into_iter().find_map(|msg| match msg {
            Message::Request { id, method, params } if method == attach::names::BROWSER_CALL => Some((id, params)),
            _ => None,
        });
        found.is_some()
    });
    found.unwrap()
}

fn answer(daemon: &FakeDaemon, id: i64) -> Result<Value, ErrorObject> {
    wait_until("browser answer at the daemon", || daemon.peer_answer(id).is_some());
    daemon.peer_answer(id).unwrap()
}

#[test]
fn a_browser_request_uses_the_first_window_that_accepts() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    home.fakes.add(&daemon);
    let hub = home.start();
    let first = hub.client();
    let target = first.add_target("target").id;
    first.wait_status(&target, ConnectionStatus::Connected);
    let second = hub.client();

    let peer = list_tabs(&daemon);
    let (id, params) = request(&first);
    assert_eq!(
        params,
        json!({
            "target": target,
            "threadId": "thread-with-tabs",
            "action": { "kind": "list" },
        })
    );

    // An answer on the other attach socket cannot complete the first window's request.
    second
        .link
        .send(Message::Response {
            id: id.clone(),
            result: json!({ "kind": "list", "tabs": [] }),
        })
        .unwrap();
    second.call(attach::names::PREVIEW_LIST, json!({})).unwrap();
    assert!(daemon.peer_answer(peer).is_none());
    first
        .link
        .send(Message::Error {
            id: Some(id.clone()),
            error: ErrorObject::new(ErrorCode::MethodNotFound, "browser unavailable here"),
        })
        .unwrap();

    let (next, retry) = request(&second);
    assert_ne!(next, id);
    assert_eq!(retry, params);
    let result = json!({
        "kind": "list",
        "tabs": [{ "tab": "opaque", "url": "http://localhost:5173/", "title": "Preview", "loading": false }],
    });
    second
        .link
        .send(Message::Response {
            id: next,
            result: result.clone(),
        })
        .unwrap();
    assert_eq!(answer(&daemon, peer).unwrap(), result);
    hub.shutdown();
}

#[test]
fn a_browser_request_without_an_attached_window_fails_immediately() {
    let home = Home::new();
    // The seeded local target is named after this machine (P441): the harness's `test-host`.
    let daemon = FakeDaemon::new("test-host");
    home.fakes.add(&daemon);
    let mut config = home.config();
    config.seed_local_target = true;
    let hub = home.start_with(config);
    wait_until("fake daemon connection", || daemon.connected());

    // Connected is not yet initialised: a request that arrives before the hub has finished its
    // `initialize` handshake is answered `NotInitialized`. Ask again until the handshake is
    // done (each try is a new request), then the answer must be `NoWindow` at once.
    let deadline = std::time::Instant::now() + support::WAIT;
    let error = loop {
        let peer = list_tabs(&daemon);
        let error = answer(&daemon, peer).unwrap_err();
        if error.code != ErrorCode::NotInitialized || std::time::Instant::now() > deadline {
            break error;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(error.code, ErrorCode::NoWindow);
    assert_eq!(error.message, "No HIRD window is open; the browser needs one");
    hub.shutdown();
}

#[test]
fn a_browser_request_finishes_when_its_window_detaches() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    home.fakes.add(&daemon);
    let hub = home.start();
    let first = hub.client();
    let target = first.add_target("target").id;
    first.wait_status(&target, ConnectionStatus::Connected);
    let second = hub.client();

    let peer = list_tabs(&daemon);
    request(&first);
    drop(first);
    let error = answer(&daemon, peer).unwrap_err();
    assert_eq!(error.code, ErrorCode::InternalError);
    assert!(error.message.contains("window handling the browser request closed"));
    assert!(second.drain().iter().all(|msg| !matches!(msg, Message::Request { .. })));
    hub.shutdown();
}

#[test]
fn remote_theme_call_uses_the_attached_window_and_returns_its_palette_result() {
    let home = Home::new();
    let daemon = FakeDaemon::new("remote");
    home.fakes.add(&daemon);
    let hub = home.start();
    let window = hub.client();
    let target = window.add_target("remote").id;
    window.wait_status(&target, ConnectionStatus::Connected);
    let params = json!({"threadId":"remote-thread","kind":"select","name":"Oasis","opId":"once"});
    let peer = daemon.originate(methods::names::THEME_CALL, params.clone()).unwrap();
    let mut request = None;
    wait_until("theme request reaches window", || {
        request = window.drain().into_iter().find_map(|msg| match msg {
            Message::Request { id, method, params } if method == attach::names::THEME_CALL => Some((id,params)),
            _ => None,
        });
        request.is_some()
    });
    let (id, got) = request.unwrap();
    assert_eq!(params,got);
    let result = json!({"selected":"Oasis","themes":["dark","Oasis"]});
    window.link.send(Message::Response {id,result:result.clone()}).unwrap();
    assert_eq!(answer(&daemon, peer).unwrap(), result);
    hub.shutdown();
}

#[test]
fn the_target_reads_catalog_metadata_and_bundles_even_after_the_window_closes() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    home.fakes.add(&daemon);
    let hub = home.start();
    let window = hub.client();
    let target = window.add_target("target").id;
    window.wait_status(&target, ConnectionStatus::Connected);
    let expected = window.call(attach::names::CATALOG_SKILLS, json!({})).unwrap();
    assert_eq!(expected["skills"][0]["id"], "hird.create-hird-theme");
    assert_eq!(expected["skills"][0]["automatic"], true);
    drop(window);
    let list = daemon.originate(methods::names::CATALOG_SKILLS, json!({})).unwrap();
    assert_eq!(answer(&daemon, list).unwrap(), expected);
    let load = daemon.originate(methods::names::CATALOG_SKILLS, json!({
        "id": "hird.create-hird-theme"
    })).unwrap();
    let packet = answer(&daemon, load).unwrap();
    assert_eq!(packet["skill"]["info"], expected["skills"][0]);
    assert_eq!(packet["skill"]["files"][0]["path"], "SKILL.md");
    assert!(packet["skill"]["files"][0]["dataBase64"].as_str().unwrap().len() > 100);
    hub.shutdown();
}

fn update(window: &Client, params: Value) {
    window.link.send(Message::notification(attach::names::BROWSER_HOST, params)).unwrap();
    window.call(attach::names::PREVIEW_LIST, json!({})).unwrap();
}

fn place(window: &Client, thread: &str, here: bool) -> Value {
    let mut result = None;
    wait_until("browser host state", || {
        result = window.drain().into_iter().find_map(|m| match m {
            Message::Notification { method, params }
                if method == attach::names::BROWSER_HOST_CHANGED
                    && params["threadId"] == thread && params["here"] == here => Some(params),
            _ => None,
        });
        result.is_some()
    });
    result.unwrap()
}

fn served_by(daemon: &FakeDaemon, thread: &str, window: &Client) {
    let peer = list_thread_tabs(daemon, thread);
    let (id, params) = request(window);
    assert_eq!(params["threadId"], thread);
    window.link.send(Message::Response { id, result: json!({"kind": "list", "tabs": []}) }).unwrap();
    answer(daemon, peer).unwrap();
}

#[test]
fn browser_host_tracks_input_per_thread_and_watches_are_passive() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    home.fakes.add(&daemon);
    let hub = home.start();
    let pc = hub.client();
    let target = pc.add_target("target").id;
    pc.wait_status(&target, ConnectionStatus::Connected);
    let phone = hub.client();
    update(&pc, json!({"kind": "register", "device": "pc"}));
    update(&phone, json!({"kind": "register", "device": "phone"}));

    update(&phone, json!({"kind": "interact", "target": target, "threadId": "build"}));
    update(&pc, json!({"kind": "interact", "target": target, "threadId": "review"}));
    served_by(&daemon, "build", &phone);
    served_by(&daemon, "review", &pc);
    served_by(&daemon, "unvisited", &pc);

    // Watching after reattach and opening a page without input do not steal the host.
    update(&pc, json!({"kind": "watch", "target": target, "threadId": "build"}));
    assert_eq!(place(&pc, "build", false)["device"], "phone");
    update(&pc, json!({"kind": "claim", "target": target, "threadId": "build"}));
    served_by(&daemon, "build", &phone);

    update(&phone, json!({"kind": "activity"}));
    served_by(&daemon, "unvisited", &phone);
    served_by(&daemon, "review", &pc);
    update(&pc, json!({"kind": "interact", "target": target, "threadId": "build"}));
    served_by(&daemon, "build", &pc);
    hub.shutdown();
}

#[test]
fn unvisited_workers_follow_their_parent_on_another_target() {
    let home = Home::new();
    let parent = FakeDaemon::new("parent");
    let worker = FakeDaemon::new("worker");
    worker.add_thread("child");
    home.fakes.add(&parent);
    home.fakes.add(&worker);
    let hub = home.start();
    let pc = hub.client();
    let parent_target = pc.add_target("parent").id;
    let worker_target = pc.add_target("worker").id;
    pc.wait_status(&parent_target, ConnectionStatus::Connected);
    pc.wait_status(&worker_target, ConnectionStatus::Connected);
    let phone = hub.client();
    update(&pc, json!({"kind": "register", "device": "pc"}));
    update(&phone, json!({"kind": "register", "device": "phone"}));

    let mut summary = support::fake_daemon::summary("child");
    summary.spawned_by = Some(hird_protocol::Address::new(&parent_target, &"root".into()));
    worker.originate_notification_thread_updated(&summary);
    wait_until("worker lineage in the hub index", || {
        home.cache().threads(&worker_target).unwrap().iter().any(|s| s.spawned_by == summary.spawned_by)
    });

    update(&phone, json!({"kind": "interact", "target": parent_target, "threadId": "root"}));
    update(&pc, json!({"kind": "interact", "target": worker_target, "threadId": "different"}));
    served_by(&worker, "child", &phone);
    update(&pc, json!({"kind": "select", "target": parent_target, "threadId": "root", "device": "pc"}));
    served_by(&worker, "child", &pc);
    update(&phone, json!({"kind": "interact", "target": worker_target, "threadId": "child"}));
    served_by(&worker, "child", &phone);
    served_by(&parent, "root", &pc);
    hub.shutdown();
}

#[test]
fn manual_handoff_moves_the_host_until_input_on_the_other_client_and_never_replays() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    home.fakes.add(&daemon);
    let hub = home.start();
    let pc = hub.client();
    let target = pc.add_target("target").id;
    pc.wait_status(&target, ConnectionStatus::Connected);
    let phone = hub.client();
    update(&pc, json!({"kind": "register", "device": "pc"}));
    update(&phone, json!({"kind": "register", "device": "phone"}));
    let thread = "thread-with-tabs";
    update(&pc, json!({"kind": "interact", "target": target, "threadId": thread}));

    let pending = list_tabs(&daemon);
    let (stale, _) = request(&pc);
    update(&pc, json!({"kind": "select", "target": target, "threadId": thread, "device": "phone"}));
    assert_eq!(answer(&daemon, pending).unwrap_err().code, ErrorCode::OutcomeUnknown);
    assert_eq!(place(&pc, thread, false)["device"], "phone");
    assert_eq!(place(&phone, thread, true)["device"], "phone");
    assert!(phone.drain().iter().all(|msg| !matches!(msg, Message::Request { .. })));
    pc.link.send(Message::Response { id: stale, result: json!({"kind": "list", "tabs": []}) }).unwrap();

    update(&pc, json!({"kind": "interact", "target": target, "threadId": "another-thread"}));
    served_by(&daemon, thread, &phone);
    let pending = list_tabs(&daemon);
    request(&phone);
    update(&pc, json!({"kind": "interact", "target": target, "threadId": thread}));
    assert_eq!(answer(&daemon, pending).unwrap_err().code, ErrorCode::OutcomeUnknown);
    assert_eq!(place(&phone, thread, false)["device"], "pc");
    served_by(&daemon, thread, &pc);
    hub.shutdown();
}

#[test]
fn detaching_a_browser_host_falls_back_to_the_remaining_input_history() {
    let home = Home::new();
    let daemon = FakeDaemon::new("target");
    home.fakes.add(&daemon);
    let hub = home.start();
    let pc = hub.client();
    let target = pc.add_target("target").id;
    pc.wait_status(&target, ConnectionStatus::Connected);
    let phone = hub.client();
    let other_pc = hub.client();
    update(&pc, json!({"kind": "register", "device": "pc"}));
    update(&phone, json!({"kind": "register", "device": "phone"}));
    update(&other_pc, json!({"kind": "register", "device": "pc"}));

    let thread = "thread-with-tabs";
    update(&pc, json!({"kind": "interact", "target": target, "threadId": thread}));
    update(&phone, json!({"kind": "interact", "target": target, "threadId": thread}));
    update(&other_pc, json!({"kind": "activity"}));
    update(&pc, json!({"kind": "watch", "target": target, "threadId": thread}));
    assert_eq!(place(&pc, thread, false)["device"], "phone");

    let pending = list_tabs(&daemon);
    request(&phone);
    drop(phone);
    assert_eq!(answer(&daemon, pending).unwrap_err().code, ErrorCode::InternalError);
    assert_eq!(place(&pc, thread, true)["device"], "pc");
    served_by(&daemon, thread, &pc);
    served_by(&daemon, "unvisited", &other_pc);
    hub.shutdown();
}
