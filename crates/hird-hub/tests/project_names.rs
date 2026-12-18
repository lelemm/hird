//! One name per project (docs/decisions/cross-machine-projects.md): renaming a registration
//! renames every registration of the same repository identity, on every target, each with its
//! own operation id; a target away at the time is renamed when it is back; a rename whose
//! answer never came is shown, never sent again.

mod support;

use serde_json::json;
use support::{FakeDaemon, Home, wait_until};
use hird_protocol::attach::{self, ConnectionStatus};
use hird_protocol::rpc::Message;
use hird_protocol::{OpId, Project, ProjectIconRepoIdentity, ProjectId, TargetPath, Timestamp};

fn project(id: &str, name: &str, origin: Option<&str>) -> Project {
    Project {
        id: ProjectId::new(id),
        name: name.into(),
        folder: TargetPath::new(format!("/work/{id}")),
        repo: None,
        cross_target_key: None,
        icon_repo_identity: Some(origin.map_or(ProjectIconRepoIdentity::Absent, |o| ProjectIconRepoIdentity::Known {
            origin: o.into(),
            relative_folder: ".".into(),
        })),
        folder_missing: None,
        created_at: Timestamp::new("2026-01-01T00:00:00Z"),
        renamed_at: None,
        discovery: None,
        default_tier: None,
    }
}

fn op(n: &str) -> OpId {
    OpId::new(format!("window-{n}"))
}

#[test]
fn a_rename_reaches_every_machine_and_an_offline_one_when_it_is_back() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    home.fakes.add(&alpha);
    home.fakes.add(&beta);
    alpha.set_projects(vec![project("pa", "api", Some("github.com/acme/api")), project("solo", "notes", None)]);
    beta.set_projects(vec![project("pb", "api", Some("github.com/acme/api")), project("solo", "notes", None)]);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    let b = c.add_target("beta").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("both catalogs", || home.cache().projects(&a).unwrap().len() == 2 && home.cache().projects(&b).unwrap().len() == 2);

    c.routed(&a, "project/rename", json!({ "opId": op("1"), "projectId": "pa", "name": "Gateway" })).unwrap();
    wait_until("beta renamed", || beta.projects().iter().any(|p| p.id.as_str() == "pb" && p.name == "Gateway"));
    let renames = beta.project_renames();
    assert_eq!(renames.len(), 1, "{renames:?}");
    assert_ne!(renames[0].op_id, op("1"), "its own operation id");

    // A registration without a known identity is a project on its own.
    c.routed(&a, "project/rename", json!({ "opId": op("2"), "projectId": "solo", "name": "Journal" })).unwrap();

    // beta is away: it is renamed when it is back.
    c.call(attach::names::TARGETS_ENABLE, json!({ "id": b, "enabled": false })).unwrap();
    c.wait_status(&b, ConnectionStatus::Disabled);
    c.routed(&a, "project/rename", json!({ "opId": op("3"), "projectId": "pa", "name": "Edge" })).unwrap();
    wait_until("alpha's rename seen", || home.cache().projects(&a).unwrap().iter().any(|p| p.name == "Edge"));
    assert_eq!(beta.project_renames().len(), 1);
    c.call(attach::names::TARGETS_ENABLE, json!({ "id": b, "enabled": true })).unwrap();
    wait_until("beta renamed on reconnect", || beta.projects().iter().any(|p| p.id.as_str() == "pb" && p.name == "Edge"));
    let renames = beta.project_renames();
    assert_eq!(renames.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Gateway", "Edge"]);
    assert!(beta.projects().iter().any(|p| p.id.as_str() == "solo" && p.name == "notes"), "untouched");
    assert!(alpha.project_renames().iter().all(|r| r.op_id.as_str().starts_with("window-")), "nothing sent back to alpha");
}

#[test]
fn an_unanswered_rename_is_shown_and_not_sent_again() {
    let home = Home::new();
    let alpha = FakeDaemon::new("alpha");
    let beta = FakeDaemon::new("beta");
    home.fakes.add(&alpha);
    home.fakes.add(&beta);
    alpha.set_projects(vec![project("pa", "api", Some("github.com/acme/api"))]);
    beta.set_projects(vec![project("pb", "api", Some("github.com/acme/api"))]);
    let hub = home.start();
    let c = hub.client();
    let a = c.add_target("alpha").id;
    let b = c.add_target("beta").id;
    c.wait_status(&a, ConnectionStatus::Connected);
    c.wait_status(&b, ConnectionStatus::Connected);
    wait_until("both catalogs", || home.cache().projects(&a).unwrap().len() == 1 && home.cache().projects(&b).unwrap().len() == 1);

    beta.hold_project_renames(true);
    c.routed(&a, "project/rename", json!({ "opId": op("1"), "projectId": "pa", "name": "Gateway" })).unwrap();
    wait_until("beta asked", || beta.project_renames().len() == 1);
    beta.kill_connections();
    let mut notice = None;
    wait_until("the uncertain rename shown", || {
        notice = c.drain().into_iter().find_map(|m| match m {
            Message::Notification { method, params } if method == attach::names::PROJECT_NAME_NOTICE => Some(params),
            _ => None,
        });
        notice.is_some()
    });
    let text = notice.unwrap()["text"].as_str().unwrap().to_owned();
    assert!(text.contains("Gateway") && text.contains("beta") && text.contains("not sent again"), "{text}");
    beta.hold_project_renames(false);
    c.wait_status(&b, ConnectionStatus::Connected);
    // After beta's list is back, a later rename on alpha is still sent (a new operation), but
    // the uncertain one never is.
    wait_until("beta's catalog again", || home.cache().projects(&b).unwrap().len() == 1);
    c.routed(&a, "project/rename", json!({ "opId": op("2"), "projectId": "pa", "name": "Edge" })).unwrap();
    wait_until("beta renamed", || beta.projects().iter().any(|p| p.name == "Edge"));
    let renames = beta.project_renames();
    assert_eq!(renames.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Gateway", "Edge"]);
}
