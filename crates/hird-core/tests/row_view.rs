//! The shared row projection (`hird_core::row_view`): what every renderer paints for a sidebar
//! row, a Related-agents row and a group header.
mod common;

use common::{NOW, boot, settle};
use hird_core::attention::{AttentionMap, Mark};
use hird_core::demo::threads;
use hird_core::row_view::{MetaKind, StateWord, agent_row, header, sidebar_row};
use hird_core::sidebar::{SectionKind, sections};

#[test]
fn the_sidebar_row_puts_workers_at_the_end_and_drops_the_pull_request_and_git_first() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    let secs = sections(&c.state, &map, Default::default(), Default::default(), "", Default::default(), NOW, hird_core::time::Zone::UTC);
    let (s, r) = secs.iter().find_map(|s| s.rows.iter().find(|r| r.key == threads::orchestrator()).map(|r| (s, r))).expect("the orchestrator is listed");
    let v = sidebar_row(&c.state, s, r);
    assert_eq!(v.title, r.title);
    assert!(matches!(v.meta.first().map(|m| &m.kind), Some(MetaKind::Provider { .. })));
    assert!(v.meta.iter().all(|m| !matches!(m.kind, MetaKind::Workers { .. })), "workers are not inline in the sidebar");
    assert!(matches!(v.meta_trailing.as_ref().map(|m| &m.kind), Some(MetaKind::Workers { count: 3 })));
    let git = v.meta.iter().find(|m| matches!(m.kind, MetaKind::Git { .. })).expect("the orchestrator has changes");
    assert_eq!(git.drop, Some(2));
    assert!(v.meta.iter().any(|m| matches!(m.kind, MetaKind::Branch { .. }) && m.drop.is_none()), "the branch ellipsizes, it never leaves");
    assert_eq!(v.state, None, "the sidebar has no state word");
}

#[test]
fn an_agent_waiting_on_the_user_says_so_in_a_sentence_and_its_state_takes_its_tone() {
    let (mut c, hub) = boot();
    let keys: Vec<_> = c.state.threads.keys().cloned().collect();
    c.forge_visible(&keys, NOW);
    settle(&mut c, &hub);
    let map = AttentionMap::compute(&c.state);
    let panel = hird_core::agents::agents_panel(&c.state, &map, &threads::orchestrator()).expect("a panel");
    let row = panel.all().find(|r| r.key.as_ref() == Some(&threads::index())).expect("index-rebuild");
    let v = agent_row(&c.state, row, NOW);
    assert_eq!(v.doing.as_deref(), Some("Waiting for your approval"));
    assert_eq!(v.state, Some(StateWord { text: "needs you".into(), tone: Some(Mark::NeedsYou) }));
    let running = panel.all().find(|r| r.display.mark == Mark::Running).expect("a running agent");
    let v = agent_row(&c.state, running, NOW);
    assert_eq!(v.state.as_ref().and_then(|s| s.tone), None, "running is secondary");
    assert_eq!(v.meta.first().map(|m| m.drop), Some(None), "the glyph stays");
    let drops: Vec<(String, Option<u8>)> = v
        .meta
        .iter()
        .filter_map(|m| match &m.kind {
            MetaKind::Target { .. } => Some(("target".into(), m.drop)),
            MetaKind::Model { .. } => Some(("model".into(), m.drop)),
            MetaKind::Workers { .. } => Some(("workers".into(), m.drop)),
            _ => None,
        })
        .collect();
    // Every worker row names its machine (cross-machine-projects): the target never leaves.
    assert!(drops.contains(&("target".into(), None)) && drops.contains(&("model".into(), Some(1))), "{drops:?}");
    let pr = v.meta.iter().position(|m| matches!(m.kind, MetaKind::Pr(_))).expect("search-service's pull request");
    assert_eq!(v.meta[pr].drop, None, "the number stays");
    assert!(matches!(&v.meta[pr + 1].kind, MetaKind::PrState { text } if text == "merged") && v.meta[pr + 1].drop == Some(3));
    assert!(v.meta.iter().any(|m| matches!(m.kind, MetaKind::Git { .. }) && m.drop == Some(4)));
    let json = serde_json::to_value(&v).expect("serializes");
    assert_eq!(json["lead"]["mark"], "running");
}

#[test]
fn a_header_says_its_count_only_while_folded_and_an_offline_target_offers_retry() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    let secs = sections(&c.state, &map, Default::default(), Default::default(), "", Default::default(), NOW, hird_core::time::Zone::UTC);
    let muted = secs.iter().find(|s| s.kind == SectionKind::Muted).expect("a Muted section");
    let h = header(muted, true).expect("a header");
    assert_eq!(h.name, "Muted");
    assert!(h.folded && h.toggles);
    let offline = secs.iter().filter_map(|s| header(s, true)).find(|h| h.retry).expect("an offline target");
    assert!(offline.target.ends_with(" · offline"), "{}", offline.target);
    let json = serde_json::to_value(&h).expect("serializes");
    assert_eq!(json["name"], "Muted");
}

#[test]
fn spawned_by_is_one_line() {
    let (c, _) = boot();
    let map = AttentionMap::compute(&c.state);
    let p = hird_core::agents::agents_panel(&c.state, &map, &threads::orchestrator()).expect("a panel");
    let v = hird_core::row_view::spawned_by(&p);
    assert_eq!((v.text.as_str(), v.link.as_deref()), ("Spawned by you", None));
    let p = hird_core::agents::agents_panel(&c.state, &map, &threads::billing()).expect("a panel");
    let v = hird_core::row_view::spawned_by(&p);
    assert_eq!((v.text.as_str(), v.link.as_deref()), ("Spawned by", Some("Migrate auth module · orchestrator")));
    assert_eq!(v.key, Some(threads::orchestrator()));
}
