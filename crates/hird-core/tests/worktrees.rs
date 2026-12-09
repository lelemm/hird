//! The new-thread sentence and New worktree (P608, P609, P613) against the demo hub.

mod common;

use common::{boot, settle};
use hird_core::worktrees::{self, Status};
use hird_protocol::TargetId;

fn enable(c: &mut hird_core::client::Client, target: &TargetId, on: bool) {
    enable_base(c, target, on, false);
}

fn enable_base(c: &mut hird_core::client::Client, target: &TargetId, on: bool, base: bool) {
    let t = c.state.targets.iter_mut().find(|t| &t.entry.id == target).unwrap();
    t.entry.state.daemon = Some(serde_json::from_value(serde_json::json!({
        "build": "demo", "older": false, "schemaHashMatches": true, "worktrees": on, "worktreeBase": base
    })).unwrap());
}

fn items(view: &hird_core::dialog_view::DialogView) -> Vec<String> {
    view.body.iter().find_map(|b| match b {
        hird_core::dialog_view::Block::List(l) if l.name == worktrees::BRANCHES => Some(l.items.iter().map(|i| i.1.clone()).collect()),
        _ => None,
    }).unwrap_or_default()
}

/// P613: New worktree asks what the new branch is based on — the project's local and remote
/// branches, narrowed by fuzzy match, the checkout's own chosen first.
#[test]
fn new_worktree_starts_from_a_branch_found_by_fuzzy_match() {
    let (mut c, hub) = boot();
    let devbox = TargetId::new("devbox");
    enable_base(&mut c, &devbox, true, true);
    let project = c.state.projects.iter().find(|p| p.target == devbox && p.name == "hird").unwrap().id.clone();
    let d = c.new_thread(devbox.clone(), None);
    c.set_draft_project(d, &project);
    settle(&mut c, &hub);
    c.open_new_worktree(d);
    let w = c.state.new_worktree.clone().unwrap();
    assert_eq!(w.branches, worktrees::Branches::Reading);
    assert_eq!(w.view(None).actions[0].disabled.as_deref(), Some("Name the worktree"));
    settle(&mut c, &hub);
    let w = c.state.new_worktree.clone().unwrap();
    assert_eq!((w.base.as_str(), w.chosen.as_deref()), ("main", Some("refs/heads/main")), "the checkout's own branch first");
    let view = w.view(None);
    assert_eq!(items(&view), ["main · current", "origin/main", "origin/feature/frame-decoder", "origin/release/1.4"], "all of them while it shows the chosen one");
    assert_eq!(view.initial_focus().as_deref(), Some("field.name"), "the name first");

    // Typing narrows by letters in order; Create waits for a choice; Enter picks the best.
    let w = c.state.new_worktree.as_mut().unwrap();
    w.edit_base("frdec");
    assert_eq!(items(&w.view(None)), ["origin/feature/frame-decoder"]);
    assert_eq!(w.blocked(), Some("Name the worktree"));
    w.edit_name("decoder");
    assert_eq!(w.blocked(), Some("Choose the branch to start from"));
    assert!(!w.submit(), "Enter chooses, it does not create");
    assert_eq!(w.chosen.as_deref(), Some("refs/remotes/origin/feature/frame-decoder"));
    assert_eq!(w.name, "decoder", "a typed name stays");
    assert_eq!(w.blocked(), None);
    assert_eq!(w.base_to_send().as_deref(), Some("refs/remotes/origin/feature/frame-decoder"));
    assert!(w.view(Some("/home/dev/hird")).body.iter().any(|b| matches!(b, hird_core::dialog_view::Block::Status { text, .. } if text == "Created at /home/dev/hird/.wt/decoder on a new branch decoder, from origin/feature/frame-decoder.")));

    // An emptied name follows a chosen branch, without its remote.
    w.edit_name("");
    assert!(w.choose("branch:refs/remotes/origin/release/1.4"));
    assert_eq!(w.name, "release-1.4", "one folder name");
    assert!(w.choose("branch:refs/remotes/origin/main"));
    assert_eq!(w.name, "main", "still the suggestion: it follows");
    assert!(!w.choose("branch:refs/heads/nope"), "only listed branches");
    // The name of an existing local branch checks it out as it is: no base is sent.
    assert_eq!(w.base_to_send(), None);
    w.edit_name("later");
    w.edit_base("zzz");
    assert!(items(&w.view(None)).is_empty());
    assert!(!w.submit(), "nothing matches: nothing chosen, nothing created");
    w.edit_base("origin/release/1.4");
    assert!(!w.submit(), "an exact name is chosen first");
    assert_eq!((w.chosen.as_deref(), w.name.as_str()), (Some("refs/remotes/origin/release/1.4"), "later"));
    assert!(w.submit(), "then Enter creates");
    c.create_worktree();
    settle(&mut c, &hub);
    assert!(c.state.new_worktree.is_none(), "created");
    assert_eq!(c.state.new_threads.iter().find(|x| x.id == d).unwrap().cwd.as_ref().map(|p| p.as_str()), Some("/home/dev/hird/.wt/later"));
}

/// P613: a local branch named like a remote one (`origin/topic`) and the remote branch are
/// two rows; each is chosen and sent by its own ref.
#[test]
fn a_local_branch_named_like_a_remote_one_is_its_own_row() {
    use hird_protocol::{BranchInfo, WorktreeBranchesResult};
    let mut w = worktrees::NewWorktree::new(1, "p".into(), true);
    let b = |name: &str, remote: Option<&str>| BranchInfo { name: name.into(), remote: remote.map(Into::into), head: false };
    w.branches_read(Ok(WorktreeBranchesResult { branches: vec![b("main", None), b("origin/topic", None), b("origin/topic", Some("origin"))], truncated: false }));
    let ids: Vec<String> = w.view(None).body.iter().find_map(|x| match x {
        hird_core::dialog_view::Block::List(l) => Some(l.items.iter().map(|i| i.0.clone()).collect()),
        _ => None,
    }).unwrap();
    assert_eq!(ids, ["branch:refs/heads/main", "branch:refs/heads/origin/topic", "branch:refs/remotes/origin/topic"]);
    w.edit_name("t");
    assert!(w.choose("branch:refs/remotes/origin/topic"));
    assert_eq!(w.base_to_send().as_deref(), Some("refs/remotes/origin/topic"), "the remote one, not the local one listed first");
    assert!(w.choose("branch:refs/heads/origin/topic"));
    assert_eq!(w.base_to_send().as_deref(), Some("refs/heads/origin/topic"));
}

/// P613: a target that cannot list the branches still creates from the current checkout.
#[test]
fn branches_that_cannot_be_read_leave_the_checkout_as_the_start() {
    let mut w = worktrees::NewWorktree::new(1, "p".into(), true);
    w.edit_name("x");
    assert_eq!(w.blocked(), Some("Reading the branches…"));
    // Typed in Based on while they were read, then they could not be: Create starts from the
    // checkout, it does not try to choose from nothing.
    w.edit_base("feat");
    w.branches_read(Err("Could not read the branches: git is missing.".into()));
    assert_eq!(w.blocked(), None);
    assert!(w.submit(), "Create goes ahead");
    assert_eq!(w.base_to_send(), None);
    let old = worktrees::NewWorktree::new(1, "p".into(), false);
    assert!(items(&old.view(None)).is_empty());
    assert!(!old.view(None).body.iter().any(|b| matches!(b, hird_core::dialog_view::Block::List(_))), "an older hirdd: the name only");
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
    c.state.new_worktree.as_mut().unwrap().edit_name("fix/login");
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
