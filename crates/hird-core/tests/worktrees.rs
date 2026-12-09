//! The new-thread sentence and New worktree (P608, P609) against the demo hub.

mod common;

use common::{boot, settle};
use hird_core::worktrees::{self, Status};
use hird_protocol::TargetId;

fn enable(c: &mut hird_core::client::Client, target: &TargetId, on: bool) {
    let t = c.state.targets.iter_mut().find(|t| &t.entry.id == target).unwrap();
    t.entry.state.daemon = Some(serde_json::from_value(serde_json::json!({
        "build": "demo", "older": false, "schemaHashMatches": true, "worktrees": on
    })).unwrap());
}

#[test]
fn the_sentence_lists_the_checkouts_and_new_worktree_starts_the_draft_there() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, true);
    let project = c.state.projects.iter().find(|p| p.target == devbox && p.name == "hird").unwrap().id.clone();
    let d = c.new_thread(devbox.clone(), None);
    c.set_draft_project(d, &project);
    settle(&mut c, &hub);
    assert_eq!(c.state.worktrees[&project].len(), 1, "worktree/list answered");
    let draft = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    let s = worktrees::sentence(&c.state, &draft);
    assert_eq!((s.project.as_str(), s.project_chosen), ("hird", true));
    assert_eq!(s.worktree.as_deref(), Some("main"), "the project's own checkout, by its branch");
    assert!(s.can_create);
    assert_eq!(s.detail.as_deref(), Some("devbox · /home/dev/hird"));

    c.open_new_worktree(d);
    let dialog = c.state.new_worktree.clone().unwrap();
    assert_eq!(dialog.status, Status::Editing);
    let view = dialog.view(dialog.root(&c.state).as_deref());
    assert!(!crate_allowed(&view), "Create waits for a name");
    // A name with a slash is refused before anything is sent.
    c.state.new_worktree.as_mut().unwrap().name = "fix/login".into();
    c.create_worktree();
    assert_eq!(c.state.new_worktree.as_ref().unwrap().status, Status::Editing);
    c.state.new_worktree.as_mut().unwrap().name = " fix-login ".into();
    let view = c.state.new_worktree.as_ref().unwrap().view(Some("/home/dev/hird"));
    assert!(crate_allowed(&view));
    c.create_worktree();
    assert_eq!(c.state.new_worktree.as_ref().unwrap().status, Status::Creating);
    settle(&mut c, &hub);
    assert!(c.state.new_worktree.is_none(), "closed once created");
    let draft = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    assert_eq!(draft.cwd.as_ref().map(|p| p.as_str()), Some("/home/dev/hird/.wt/fix-login"), "the draft starts in it");
    let s = worktrees::sentence(&c.state, &draft);
    assert_eq!(s.worktree.as_deref(), Some("fix-login"));
    assert_eq!(s.worktrees.iter().map(|(w, sel)| (w.label.as_str(), *sel)).collect::<Vec<_>>(), [("main", false), ("fix-login", true)]);

    // Back to the project's own checkout.
    let own = s.worktrees[0].0.root.clone();
    c.set_draft_worktree(d, &own);
    assert_eq!(c.state.new_threads.iter().find(|x| x.id == d).unwrap().cwd.as_ref().map(|p| p.as_str()), Some("/home/dev/hird"));

    // The target's refusal stays in the dialog, in words.
    c.open_new_worktree(d);
    c.state.new_worktree.as_mut().unwrap().name = "fix-login".into();
    c.create_worktree();
    settle(&mut c, &hub);
    let Some(Status::Failed(why)) = c.state.new_worktree.as_ref().map(|w| w.status.clone()) else { panic!("failed") };
    assert!(why.contains("already a folder .wt/fix-login"), "{why}");
    let view = c.state.new_worktree.as_ref().unwrap().view(None);
    assert!(crate_allowed(&view), "the user can change the name and try again");
}

#[test]
fn without_the_feature_there_is_no_new_worktree_and_nothing_is_asked() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable(&mut c, &devbox, false);
    let project = c.state.projects.iter().find(|p| p.target == devbox && p.name == "hird").unwrap().id.clone();
    let d = c.new_thread(devbox.clone(), None);
    c.set_draft_project(d, &project);
    settle(&mut c, &hub);
    assert!(!c.state.worktrees.contains_key(&project), "an older hirdd is not asked");
    let draft = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    let s = worktrees::sentence(&c.state, &draft);
    assert!(!s.can_create);
    assert_eq!(s.worktree, None, "a project not known to be in git has no worktree part");
    c.open_new_worktree(d);
    assert!(c.state.new_worktree.is_none());
}

#[test]
fn before_a_project_is_chosen_the_sentence_asks_for_one() {
    let (mut c, _hub) = boot();
    let d = c.new_thread(TargetId::new("devbox"), None);
    let draft = c.state.new_threads.iter().find(|x| x.id == d).unwrap().clone();
    let s = worktrees::sentence(&c.state, &draft);
    assert_eq!((s.project.as_str(), s.project_chosen, s.worktree.clone()), (worktrees::CHOOSE_PROJECT, false, None));
    assert_eq!(worktrees::invalid_name(""), Some("Name the worktree"));
    assert!(worktrees::invalid_name("..").is_some());
    assert!(worktrees::invalid_name("-x").is_some());
    assert_eq!(worktrees::invalid_name("fix-login"), None);
}

fn crate_allowed(view: &hird_core::dialog_view::DialogView) -> bool {
    view.actions.iter().find(|a| a.name == "create").is_some_and(hird_core::dialog_view::Action::enabled)
}
