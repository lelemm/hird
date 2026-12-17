//! Rate limits across targets (D161): the hub asks targets whose providers report rate limits,
//! groups the reports by account, passes changes to the windows, keeps an offline target's
//! last values marked stale, and holds refreshes.

mod support;

use serde_json::{Value, json};
use support::{FakeDaemon, Home, wait_until};
use hird_protocol::attach::{self, ConnectionStatus, RateLimitsResult};
use hird_protocol::rpc::Message;

fn provider(instance: &str, kind: &str) -> Value {
    json!({ "instance": instance, "kind": kind, "displayName": kind, "backend": "sdk", "store": { "key": null }, "status": "ready",
            "capabilities": ["threadList", "rateLimits"], "revision": 1 })
}

fn limits(instance: &str, kind: &str, key: &str, used: u32, at: &str) -> Value {
    json!({ "instance": instance, "kind": kind, "account": { "key": key, "label": "Plan" },
            "windows": [{ "id": "weekly", "label": "weekly", "usedPercent": used, "resetsAt": "2026-11-25T15:00:00Z", "windowMinutes": 10080 }],
            "at": at })
}

fn get(c: &support::Client, refresh: bool) -> RateLimitsResult {
    serde_json::from_value(c.call(attach::names::RATE_LIMITS_GET, json!({ "refresh": refresh })).expect("get")).expect("result")
}

fn changes(messages: &[Message]) -> Vec<RateLimitsResult> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::Notification { method, params } if method == attach::names::RATE_LIMITS_CHANGED => serde_json::from_value(params.clone()).ok(),
            _ => None,
        })
        .collect()
}

#[test]
fn one_account_on_two_targets_is_one_entry_and_another_stays_apart() {
    let home = Home::new();
    let wsl = FakeDaemon::new("wsl");
    let devbox = FakeDaemon::new("devbox");
    for (f, used, at) in [(&wsl, 40, "2026-11-22T13:00:00Z"), (&devbox, 55, "2026-11-22T13:05:00Z")] {
        f.set_providers(vec![provider("pi_claude", "claude"), provider("pi_codex", "codex")]);
        f.set_rate_limits(vec![limits("pi_claude", "claude", "claude:aaaa", used, at)]);
        home.fakes.add(f);
    }
    devbox.set_rate_limits(vec![
        limits("pi_claude", "claude", "claude:aaaa", 55, "2026-11-22T13:05:00Z"),
        limits("pi_codex", "codex", "codex:bbbb", 70, "2026-11-22T13:05:00Z"),
    ]);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("wsl").id;
    let b = c.add_target("devbox").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("both reported", || get(&c, false).accounts.first().is_some_and(|x| x.targets.len() == 2));
    let r = get(&c, false);
    assert_eq!(r.accounts.len(), 2, "{r:?}");
    let claude = &r.accounts[0];
    assert_eq!(claude.key, "claude:aaaa");
    assert_eq!(claude.windows[0].used_percent, 55, "the newest report wins");
    assert!(!claude.stale);
    assert_eq!(r.accounts[1].key, "codex:bbbb");
    assert_eq!(r.accounts[1].targets, vec![b.clone()]);
    // Each target was asked once, without refresh, when its providers arrived.
    assert_eq!(wsl.rate_limit_asks(), vec![false]);
    // Both answered: their limits are known.
    let mut known = r.known.clone();
    known.sort();
    let mut both = vec![a.clone(), b.clone()];
    both.sort();
    assert_eq!(known, both);

    // A rolling update reaches the window as hub/rateLimits/changed.
    c.drain();
    wsl.originate_notification("provider/rateLimits/updated", limits("pi_claude", "claude", "claude:aaaa", 90, "2026-11-22T13:10:00Z"));
    wait_until("the update", || {
        let all = c.drain();
        changes(&all).iter().any(|x| x.accounts[0].windows[0].used_percent == 90)
    });
}

#[test]
fn an_offline_target_keeps_its_values_marked_stale_also_after_a_hub_restart() {
    let home = Home::new();
    let devbox = FakeDaemon::new("devbox");
    devbox.set_providers(vec![provider("pi_codex", "codex")]);
    devbox.set_rate_limits(vec![limits("pi_codex", "codex", "codex:bbbb", 55, "2026-11-22T13:05:00Z")]);
    home.fakes.add(&devbox);
    let hub = home.start();
    let c = hub.client();
    let b = c.add_target("devbox").id;
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("reported", || !get(&c, false).accounts.is_empty());
    devbox.set_offline(true);
    devbox.kill_connections();
    wait_until("stale", || get(&c, false).accounts.first().is_some_and(|x| x.stale));
    assert_eq!(get(&c, false).accounts[0].windows[0].used_percent, 55);
    drop(c);
    hub.shutdown();
    let hub = home.start();
    let c = hub.client();
    let r = get(&c, false);
    assert_eq!(r.accounts.len(), 1, "kept in the cache across the restart");
    assert!(r.accounts[0].stale);
}

#[test]
fn refreshes_are_asked_at_most_every_five_minutes_per_target() {
    let home = Home::new();
    let wsl = FakeDaemon::new("wsl");
    wsl.set_providers(vec![provider("pi_claude", "claude")]);
    wsl.set_rate_limits(vec![limits("pi_claude", "claude", "claude:aaaa", 1, "2026-11-22T13:00:00Z")]);
    home.fakes.add(&wsl);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("wsl").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    wait_until("asked", || !wsl.rate_limit_asks().is_empty());
    get(&c, true);
    get(&c, true);
    wait_until("refresh asked", || wsl.rate_limit_asks().len() == 2);
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(wsl.rate_limit_asks(), vec![false, true]);
}

#[test]
fn a_target_that_answers_with_no_reports_is_known_and_the_windows_are_told() {
    let home = Home::new();
    let quiet = FakeDaemon::new("quiet");
    quiet.set_providers(vec![provider("pi_claude", "claude")]);
    quiet.set_rate_limits(vec![]);
    home.fakes.add(&quiet);
    let hub = home.start();
    let c = hub.client();
    let id = c.add_target("quiet").id;
    c.wait_status(&id, ConnectionStatus::Connected);
    // Nothing to show, but the target answered: a draft there may take its default instance.
    wait_until("known", || get(&c, false).known.contains(&id));
    assert!(get(&c, false).accounts.is_empty());
    assert!(changes(&c.drain()).iter().any(|x| x.known.contains(&id)), "hub/rateLimits/changed says so");
}

#[test]
fn a_target_without_rate_limits_or_whose_ask_fails_is_known() {
    let home = Home::new();
    // No instance there reports limits (an older hirdd, or a harness without them).
    let plain = FakeDaemon::new("plain");
    plain.set_providers(vec![json!({ "instance": "pi_x", "kind": "x", "displayName": "X", "backend": "sdk", "store": { "key": null },
        "status": "ready", "capabilities": ["threadList"], "revision": 1 })]);
    // Its instances do, but reading them fails.
    let broken = FakeDaemon::new("broken");
    broken.set_providers(vec![provider("pi_claude", "claude")]);
    broken.fail_rate_limits();
    home.fakes.add(&plain);
    home.fakes.add(&broken);
    let hub = home.start();
    let c = hub.client();
    let p = c.add_target("plain").id;
    let b = c.add_target("broken").id;
    c.wait_status(&p, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("both known", || {
        let known = get(&c, false).known;
        known.contains(&p) && known.contains(&b)
    });
    assert!(plain.rate_limit_asks().is_empty(), "nothing to ask there");
    assert_eq!(broken.rate_limit_asks(), vec![false]);
}

#[test]
fn a_target_that_becomes_able_to_report_limits_is_unknown_until_it_answers() {
    let home = Home::new();
    let fake = FakeDaemon::new("recovering");
    // Codex is down: its instance has no `rateLimits` yet, so the target's limits are known.
    fake.set_providers(vec![json!({ "instance": "pi_codex", "kind": "codex", "displayName": "Codex", "backend": "sdk", "store": { "key": null },
        "status": "unreachable", "capabilities": ["threadList"], "revision": 1 })]);
    fake.set_rate_limits(vec![limits("pi_codex", "codex", "codex:aaaa", 100, "2026-11-22T13:00:00Z")]);
    home.fakes.add(&fake);
    let hub = home.start();
    let c = hub.client();
    let id = c.add_target("recovering").id;
    c.wait_status(&id, ConnectionStatus::Connected);
    wait_until("known", || get(&c, false).known.contains(&id));
    assert!(fake.rate_limit_asks().is_empty());
    // Codex comes back, now with `rateLimits`: unknown again (the windows are told), asked,
    // and known with its report once it answers.
    c.drain();
    let mut back = provider("pi_codex", "codex");
    back["revision"] = json!(2);
    fake.originate_notification("provider/updated", json!({ "provider": back }));
    wait_until("asked", || fake.rate_limit_asks() == vec![false]);
    wait_until("known with the report", || {
        let r = get(&c, false);
        r.known.contains(&id) && r.accounts.iter().any(|a| a.windows[0].used_percent == 100)
    });
    let told = changes(&c.drain());
    let unknown_at = told.iter().position(|x| !x.known.contains(&id));
    assert!(unknown_at.is_some(), "the windows were told it is unknown: {told:?}");
}

