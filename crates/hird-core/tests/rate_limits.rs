//! The rate-limit panel (D161) through the client and the demo hub: read on attaching, the
//! panel built from it, and refreshes asked at most every five minutes while it is drawn.

mod common;

use common::{NOW, boot, boot_with, settle};
use hird_core::demo::Scenario;
use hird_core::limits::{self, Segment};
use hird_core::time::Zone;
use hird_protocol::attach;

fn asks(hub: &hird_core::demo::DemoHub) -> Vec<bool> {
    hub.requests()
        .into_iter()
        .filter(|(t, m, _)| t.is_none() && m == attach::names::RATE_LIMITS_GET)
        .map(|(_, _, p)| p["refresh"].as_bool().unwrap_or(false))
        .collect()
}

#[test]
fn the_accounts_are_read_on_attaching_and_make_the_panel() {
    let (c, hub) = boot();
    assert_eq!(asks(&hub), vec![false]);
    assert_eq!(c.state.rate_limits.known.len(), 3, "the targets the hub answered for");
    let names = |t: &hird_protocol::TargetId| c.state.target(t).map_or_else(|| t.to_string(), |r| r.entry.name.to_string());
    let p = limits::panel(&c.state.rate_limits.accounts, &names, NOW, Zone::UTC);
    assert_eq!(p.groups.len(), 2);
    let claude = &p.groups[0];
    assert_eq!(claude.kind.as_str(), "claude");
    assert_eq!(claude.bars.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), vec!["100% · 53m", "55% · 2d 5h"]);
    assert_eq!(claude.bars[1].segments, [Segment::Full, Segment::Full, Segment::Partial, Segment::Empty, Segment::Empty]);
    assert!(claude.bars[0].near && !claude.bars[1].near);
    assert!(claude.tooltip.contains("Used on local, devbox"), "{}", claude.tooltip);
    assert_eq!(p.groups[1].bars[0].text, "55% · 4d 7h");
}

#[test]
fn a_refresh_is_asked_only_every_five_minutes_while_the_panel_is_drawn() {
    let (mut c, hub) = boot();
    c.rate_limits_shown(NOW);
    c.rate_limits_shown(NOW + 60);
    settle(&mut c, &hub);
    assert_eq!(asks(&hub), vec![false]);
    c.rate_limits_shown(NOW + limits::REFRESH_SECS);
    c.rate_limits_shown(NOW + limits::REFRESH_SECS + 1);
    settle(&mut c, &hub);
    assert_eq!(asks(&hub), vec![false, true]);
}

#[test]
fn a_fresh_install_has_no_panel() {
    let (c, _hub) = boot_with(Scenario::Fresh);
    assert!(limits::panel(&c.state.rate_limits.accounts, &|t| t.to_string(), NOW, Zone::UTC).groups.is_empty());
}

#[test]
fn the_demo_hub_answers_a_client_going_to_the_background_and_back() {
    let (mut c, hub) = boot();
    c.set_background(true);
    settle(&mut c, &hub);
    c.set_background(false);
    settle(&mut c, &hub);
    assert!(hub.requests().iter().any(|(t, m, _)| t.is_none() && m == attach::names::CLIENT_VISIBILITY));
    assert!(c.errors.is_empty(), "no error from the demo hub: {:?}", c.errors);
}

#[test]
fn attaching_to_a_hub_without_rate_limits_forgets_the_last_hubs() {
    let (mut c, hub) = boot();
    assert!(!c.state.rate_limits.accounts.is_empty() && !c.state.rate_limits.known.is_empty());
    // The next hub (here the same one, now without the method) refuses `hub/rateLimits/get`.
    hub.set_no_rate_limits();
    c.connection_lost();
    c.rebind(Box::new(hub.clone()));
    settle(&mut c, &hub);
    assert!(c.state.hub.attached);
    assert_eq!(asks(&hub).len(), 2, "asked again on attaching");
    assert!(c.state.rate_limits.accounts.is_empty(), "the last hub's accounts are gone");
    assert!(c.state.rate_limits.known.is_empty(), "no target's limits are known: drafts pin only on a setting");
    assert!(c.errors.is_empty(), "a hub without rate limits is no error: {:?}", c.errors);
}
