//! A watched dashboard whose watch failed is watched again once its machine answers
//! (docs/19-dashboards.md): it does not stay unavailable until the user leaves and comes back.
mod common;
use common::*;

#[test]
fn a_failed_watch_is_sent_again_after_a_pause_while_the_target_is_connected() {
    let (mut c, hub) = boot();
    settle(&mut c, &hub);
    let key = c.state.threads.keys().find(|k| c.state.target(&k.target).is_some_and(|t| t.connected())).cloned().expect("a thread on a connected target");
    c.dashboard_watch(&key);
    // The demo hub keeps no dashboards: the watch fails, as it would with the machine offline.
    settle(&mut c, &hub);
    let view = c.state.dashboard.as_ref().expect("watched");
    assert!(view.error.is_some(), "the watch failed");
    assert!(!view.loading);
    // Watching again at once does nothing: no request per frame.
    c.dashboard_watch(&key);
    assert!(!c.state.dashboard.as_ref().unwrap().loading);
    // After the pause, with the target connected, the watch goes again.
    c.state.dashboard.as_mut().unwrap().retry_after = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    c.dashboard_watch(&key);
    let view = c.state.dashboard.as_ref().unwrap();
    assert!(view.loading, "sent again");
    let next = view.retry_after.expect("the next retry waits too");
    assert!(next > std::time::Instant::now());
    // While that watch is in flight, every frame's watch sends nothing more, even past the pause.
    c.state.dashboard.as_mut().unwrap().retry_after = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    let before = c.state.dashboard.clone();
    for _ in 0..3 {
        c.dashboard_watch(&key);
    }
    assert_eq!(c.state.dashboard, before, "no second watch while one is loading");
    // Its answer (an error again here) ends the flight; the next retry waits for the pause.
    settle(&mut c, &hub);
    let view = c.state.dashboard.as_ref().unwrap();
    assert!(!view.loading && view.error.is_some());
    assert!(view.retry_after.is_some_and(|at| at > std::time::Instant::now()));
}
