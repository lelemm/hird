//! The dashboard wire shapes (docs/19-dashboards.md) match the fixtures the renderer and
//! `hirdd`'s tests consume, exactly: every field decodes and re-encodes unchanged.

use hird_protocol::{DashboardSnapshot, HubDashboardDelta};
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
}

#[test]
fn the_snapshot_fixture_round_trips_unchanged() {
    let wire = fixture("dashboard-snapshot.json");
    let snapshot: DashboardSnapshot = serde_json::from_value(wire.clone()).unwrap();
    let spec = snapshot.spec.as_ref().unwrap();
    assert_eq!(spec.metrics.len(), 7);
    assert_eq!(spec.layout.iter().map(|s| s.widgets.len()).sum::<usize>(), 8);
    assert_eq!(serde_json::to_value(&snapshot).unwrap(), wire);
}

#[test]
fn the_delta_fixture_round_trips_unchanged() {
    let wire = fixture("dashboard-delta.json");
    let delta: HubDashboardDelta = serde_json::from_value(wire.clone()).unwrap();
    assert!(delta.values["notes"].is_none(), "null: cleared or dropped");
    assert_eq!(serde_json::to_value(&delta).unwrap(), wire);
}
