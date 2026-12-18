use super::*;
use hird_core::pr::{AgentDraft, CreatePr, Prepare};
use hird_core::{dialog_view, fork, mode_confirm, mute};
use hird_protocol::{InstanceId, ModelId};

fn form(id: &str, title: &str, body: &str, submit: &str, fields: Vec<Value>) -> Value {
    json!({ "id": id, "title": title, "body": body, "submit": submit, "fields": Value::Array(fields) })
}
fn described(id: &str, view: dialog_view::DialogView) -> Value {
    use dialog_view::ActionKind;
    let submit = view.actions.iter().find(|action| matches!(action.kind, ActionKind::Primary | ActionKind::Danger));
    let hints: serde_json::Map<String, Value> = view.actions.iter()
        .filter_map(|action| view.hint(action).map(|hint| (action.name.clone(), json!(hint))))
        .collect();
    json!({
        "id": id, "title": view.title,
        "submit": submit.map(|action| &action.label),
        "submitBlocked": submit.and_then(|action| action.disabled.as_deref()),
        "actionHints": hints, "ctrlEnter": view.enter_chord().ctrl,
        "presentation": view,
    })
}

/// The shown and own names of a saved hub being renamed (desktop hub builds only).
#[cfg(feature = "hub")]
fn hub_rename_names(app: &crate::app::HirdApp, key: &str) -> Option<(String, String)> {
    app.hub_rows().into_iter().find(|h| h.key == key).map(|h| (h.name, h.own_name))
}
#[cfg(not(feature = "hub"))]
fn hub_rename_names(_: &crate::app::HirdApp, _: &str) -> Option<(String, String)> {
    None
}

fn field(id: &str, label: &str, value: &str) -> Value {
    json!({ "id": id, "label": label, "value": value, "type": "text" })
}
fn choice(id: &str, label: &str, value: &str, options: Vec<Value>) -> Value {
    json!({ "id": id, "label": label, "value": value, "type": "choice", "options": Value::Array(options) })
}
fn option(id: &str, label: &str) -> Value {
    json!({ "id": id, "label": label })
}

fn live_field(id: &str, label: &str, value: &str) -> Value {
    let mut value = field(id, label, value);
    value["live"] = json!(true);
    value
}

pub(super) fn upkeep(app: &mut HirdApp) {
    #[cfg(feature = "hub")]
    if app.ui.transfer_confirm.is_some() && (!app.ui.settings
        || app.ui.settings_page != hird_core::settings::Page::Advanced
        || app.transfer_view().confirmation(app.ui.transfer_confirm.as_ref()).is_none())
    {
        app.ui.transfer_confirm = None;
    }
    let state = &app.client.state;
    if state.mode_confirm.as_ref().is_some_and(|d| !mode_confirm::still_relevant(state, d)) {
        app.apply(vec![Action::CancelMode]);
    }
    // Create project: the home folder resolves `~` and names a project in it (P606).
    if let Some(target) = app.ui.create_project.as_ref().map(|d| d.target.clone()) {
        crate::folder_picker::ensure_home(app, &target);
        let home = hird_core::folder_picker::home(&app.client.state, &target);
        if let Some(d) = app.ui.create_project.as_mut() {
            d.folder_changed(home);
        }
    }
    crate::folder_picker::sync(app);
}

fn settings_dialog(app: &HirdApp) -> Option<Value> {
    use hird_core::settings::{self, Page};
    let u = &app.ui;
    if u.platform == hird_core::input::Platform::Android || !u.settings { return None; }
    let view = match u.settings_page {
        Page::Targets => crate::settings::targets::confirmation_view(app)?,
        Page::Keyboard => {
            let (command, chord, other) = u.set.keys.conflict.as_ref()?;
            settings::keyboard::conflict(*command, chord, *other)
        }
        Page::Advanced if u.set.clear_cache_confirm => settings::auxiliary::clear_cache_confirmation(),
        #[cfg(feature = "hub")]
        Page::Advanced => app.transfer_view().confirmation(u.transfer_confirm.as_ref())?,
        Page::Providers if app.client.state.maintain_confirm.is_some() => {
            let confirm = app.client.state.maintain_confirm.as_ref()?;
            let unavailable = settings::providers_view(&app.client.state, &confirm.target).map_or_else(
                || Some("The target is no longer configured.".into()), |target| target.offline_reason());
            confirm.dialog(unavailable)
        }
        Page::Providers => {
            let change = app.client.state.home_confirm.as_ref()?;
            let unavailable = settings::providers_view(&app.client.state, &change.target).map_or_else(
                || Some("The target is no longer configured.".into()), |target| target.offline_reason());
            change.dialog(unavailable)
        }
        Page::Skills => crate::catalog_settings::removal_dialog(app)?,
        #[cfg(feature = "hub")]
        Page::Hubs => {
            let key = u.hub_remove_confirm.as_ref()?;
            let row = app.hub_rows().into_iter().find(|h| &h.key == key && h.removable && !h.local)?;
            settings::hubs::Confirmation::RemoveSaved.dialog(
                format!("Remove {}?", row.name), settings::hubs::SAVED_HUB_REMOVAL)
        }
        _ => return None,
    };
    let id = view.id.clone();
    Some(described(&id, view))
}

/// New worktree (P609): the Android sheet reads `fields`,
/// `body`, `hint` and, under `worktreeBase` (P613), the branches as `folders` rows.
fn new_worktree_view(app: &HirdApp, d: &hird_core::worktrees::NewWorktree) -> Value {
    use hird_core::worktrees::{BASE, BRANCHES, Branches};
    let view = d.view(d.root(&app.client.state).as_deref());
    let mut v = described("newWorktree", view.clone());
    v["instance"] = json!(format!("newWorktree:{}:{}", d.draft, d.project));
    v["fieldRevision"] = json!(d.revision);
    if app.ui.platform == hird_core::input::Platform::Android {
        let mut fields = vec![live_field("name", "Name", &d.name)];
        if d.branches != Branches::Unsupported {
            fields.push(live_field(BASE, "Based on", &d.base));
            if let Some(dialog_view::Block::List(l)) = view.body.iter().find(|b| matches!(b, dialog_view::Block::List(l) if l.name == BRANCHES)) {
                let entries: Vec<Value> = l.items.iter().map(|(id, label)| json!({ "id": "branch", "label": label, "path": id, "enabled": true })).collect();
                v["folders"] = json!({ "text": l.header, "entries": entries, "hint": l.note });
            }
        }
        v["fields"] = json!(fields);
        v["submitBlocked"] = json!(d.blocked());
        v["body"] = json!(view.body.iter().find_map(|b| match b {
            dialog_view::Block::Status { tone: dialog_view::Tone::Info, text } => Some(text.clone()),
            _ => None,
        }));
        if let hird_core::worktrees::Status::Failed(why) = &d.status {
            v["hint"] = json!(why);
        }
    }
    v
}

pub(super) fn view(app: &HirdApp) -> Value {
    let u = &app.ui;
    let state = &app.client.state;
    if let Some(scene) = &u.scene_dialog {
        described("scene", scene.clone())
    } else if let Some(d) = &u.folder_picker
        && crate::folder_picker::owner_open(app, d.purpose)
    {
        picker_view(app, d)
    } else if let Some(dialog) = settings_dialog(app) {
        dialog
    } else if let Some(notice) = &app.updater.notice {
        described("updateNotice", dialog_view::update_failed(notice))
    } else if u.quit_confirm {
        described("quit", dialog_view::quit())
    } else if let Some(d) = &state.create_pr {
        pull_request_view(app, d)
    } else if let Some((_, title)) = &u.rename {
        described("rename", dialog_view::rename(title))
    } else if let Some(d) = &state.new_worktree {
        new_worktree_view(app, d)
    } else if !(u.settings && u.settings_page == hird_core::settings::Page::Hubs &&
        u.platform != hird_core::input::Platform::Android)
        && let Some((name, own_name)) = u.hub_rename.as_ref().and_then(|(key, _)| hub_rename_names(app, key))
    {
        let label = u.hub_rename.as_ref().map_or("", |(_, l)| l.as_str());
        form(
            "hubRename",
            &format!("Rename {name}"),
            &format!("The name this window shows for the hub. Leave it empty to use the hub's own name ({own_name})."),
            "Rename",
            vec![field("label", "Label", label)],
        )
    } else if let Some(review) = &app.client.family_archive_review {
        let view = review.dialog(|target| app.client.state.target_name(target).into());
        let id = match view.confirm {
            Some("Delete") => "familyDelete",
            Some(_) => "familyArchive",
            None => "familyArchiveBlocked",
        };
        if u.platform == hird_core::input::Platform::Android {
            // A blocked review has no submit of its own: P612's Remove from HIRD takes that place.
            let submit = view.confirm.or(view.forget.as_ref().map(|_| "Remove from HIRD…")).unwrap_or("");
            let mut frame = form(id, &view.title, &view.body(), submit, vec![]);
            if id == "familyDelete" { frame["explicit"] = json!(true); }
            frame
        } else {
            described(id, view.presentation())
        }
    } else if let Some(report) = &app.client.family_archive_report {
        let check = report.can_check_status();
        let id = if check { "familyArchiveStatus" } else { "familyArchiveReport" };
        if u.platform == hird_core::input::Platform::Android {
            // Only Check status is a submit; the form's own Close dismisses (one Close, not two).
            form(id, report.title(), &report.body(), if check { "Check status" } else { "" }, vec![])
        } else {
            described(id, report.presentation())
        }
    } else if let Some(d) = &u.archive {
        described("archive", d.view())
    } else if let Some(d) = &u.tags && u.platform == hird_core::input::Platform::Android {
        tags_form(app, d)
    } else if let Some(d) = &u.tags {
        described(hird_core::tags::DIALOG_ID, d.view(&app.client.state))
    } else if let Some(d) = &u.delete {
        described("delete", d.view())
    } else if let Some(d) = &u.bulk_archive {
        described("bulkArchive", d.view())
    } else if let Some(d) = &u.mute && u.platform != hird_core::input::Platform::Android {
        let mut form = described("mute", d.view(app.now(), app.zone));
        form["calendarStart"] = json!(hird_core::time::date_in(app.now(), app.zone));
        form["calendarOpen"] = json!(d.calendar_open);
        form
    } else if let Some(d) = &u.mute {
        let options = [
            ("forever", "Until I unmute it"),
            ("for", "For a duration"),
            ("until", "Until a date and time"),
        ];
        let selected = match d.choice {
            mute::MuteChoice::Forever => "forever",
            mute::MuteChoice::For => "for",
            mute::MuteChoice::Until => "until",
        };
        let mut fields = vec![choice(
            "when",
            "Mute",
            selected,
            options
                .into_iter()
                .map(|(id, label)| option(id, label))
                .collect(),
        )];
        if selected == "for" {
            fields.push(live_field("amount", "Amount", &d.amount));
            fields.push(choice(
                "unit",
                "Unit",
                d.unit.label(),
                mute::DurationUnit::ALL
                    .into_iter()
                    .map(|unit| option(unit.label(), unit.label()))
                    .collect(),
            ));
        } else if selected == "until" {
            let mut date = live_field("date", "Date", &d.date_text);
            date["type"] = json!("date");
            date["minDate"] = json!(hird_core::time::date_in(app.now(), app.zone));
            fields.push(date);
            fields.push(live_field("time", "Local time", &d.time));
        }
        let mut form = form("mute", &d.title, "The agent keeps working. If it gets blocked it still comes to the top of its group.", "Mute", fields);
        if d.choice == mute::MuteChoice::For {
            form["hint"] = json!(d.for_preview(app.now(), app.zone));
        }
        if let mute::MuteOutcome::Unavailable(why) = d.outcome_in(app.now(), app.zone) {
            form["submitBlocked"] = json!(why);
        }
        form
    } else if let Some(d) = &u.move_dialog && u.platform != hird_core::input::Platform::Android {
        described("move", d.view(state))
    } else if let Some(d) = &u.move_dialog {
        let mut fields = vec![];
        if d.blocked.is_none() {
            fields.push(choice(
                "project",
                "Project",
                d.project.as_deref().unwrap_or_default(),
                d.projects(state)
                    .iter()
                    .map(|p| option(&p.id, &p.name))
                    .collect(),
            ));
            let trees = d.worktrees(state);
            if !trees.is_empty() {
                fields.push(choice(
                    "worktree",
                    "Worktree",
                    d.worktree.as_deref().unwrap_or_default(),
                    std::iter::once(option("", "Project folder"))
                        .chain(
                            trees
                                .iter()
                                .filter(|tree| !tree.own)
                                .map(|tree| option(&tree.root, &tree.label)),
                        )
                        .collect(),
                ));
            }
        }
        let body = [Some(d.sentence(state)), d.skipped.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n\n");
        form(
            "move",
            &d.title,
            &body,
            if d.can_move(state) { "Move" } else { "" },
            fields,
        )
    } else if let Some(d) = &u.create_project {
        project_view(app, d)
    } else if let Some(d) = &u.fork
        && let Some(v) = fork::view(state, &d.key, &d.choice)
    {
        if u.platform != hird_core::input::Platform::Android {
            let draft = fork::DialogDraft {
                preview_open: d.preview_open,
                keep_children: fork::can_keep_children(state, &d.key).then_some(d.keep_children),
                message: &d.message,
            };
            return described("fork", fork::dialog(&v, &d.choice, draft));
        }
        let mut fields = vec![choice(
            "provider",
            "Continue with",
            d.choice.instance.as_str(),
            v.destinations
                .iter()
                .map(|dest| json!({ "id": dest.instance, "label": dest.name,
                    "disabled": dest.reason.is_some(), "detail": dest.reason }))
                .collect(),
        )];
        if let Some(dest) = v.destinations.iter().find(|dest| dest.instance == d.choice.instance)
            && !dest.models.is_empty() {
            fields.push(choice("model", "Model", d.choice.model.as_ref().map_or("", ModelId::as_str),
                std::iter::once(option("", "Provider default"))
                    .chain(dest.models.iter().map(|(id, name, default)| {
                        let label = if *default { format!("{name} (default)") } else { name.clone() };
                        option(id.as_str(), &label)
                    })).collect()));
        }
        if v.handoff {
            fields.push(json!({ "id": "message", "label": "First message to the new agent", "type": "multiline", "value": d.message }));
        }
        if fork::can_keep_children(state, &d.key) {
            fields.push(json!({ "id": "keepChildren", "label": "Keep children", "type": "check", "value": d.keep_children }));
        }
        let body = [
            Some(v.at),
            v.instance_line,
            Some(v.result_text),
            v.reason,
            Some(format!("Carries · {}", v.carried)),
            v.not_carried.map(|note| format!("Leaves behind · {note}")),
            v.size,
            v.notice,
            v.unavailable.clone(),
            v.preview.or_else(|| v.preview_loading.then_some("Loading preview…".to_owned())),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n");
        form(
            "fork",
            &format!("Fork {}", v.from),
            &body,
            if v.confirm_waits || v.unavailable.is_some() {
                ""
            } else {
                &v.confirm
            },
            fields,
        )
    } else if let Some(d) = &state.mode_confirm {
        let v = mode_confirm::view(state, d);
        let mut dialog = described("mode", mode_confirm::dialog(&v, d, u.mode_workers_open));
        if !d.workers.is_empty() {
            dialog["workers"] = json!(true);
            dialog["instance"] = json!(format!("{:?}/{}", d.target, d.mode));
        }
        dialog
    } else if u.ultrafast_confirm.as_ref().and_then(|draft| app.composer_speed(draft)).is_some_and(|control| control.offers_ultrafast) {
        described("ultrafast", dialog_view::ultrafast_consent())
    } else if let Some(request) = app.external_link_confirmation() {
        let mut dialog = described("externalLink", dialog_view::confirm_external_link(request.url.as_str()));
        dialog["instance"] = json!(request.serial.to_string());
        dialog["body"] = json!(request.url.as_str());
        dialog
    } else if let Some((thread, address, error)) = &u.open_address {
        let mut dialog = described("openAddress", dialog_view::open_address(address, error.as_deref()));
        dialog["instance"] = json!(thread.address());
        dialog
    } else if let Some(d) = &u.update_now {
        described("update", d.view())
    } else {
        Value::Null
    }
}

fn project_view(app: &HirdApp, d: &crate::app::CreateProject) -> Value {
    let state = &app.client.state;
    let count = crate::shell::project_thread_count(app, &d.target, d.folder.trim());
    if app.ui.platform != hird_core::input::Platform::Android {
        let mut form = described("project", d.view(state, count));
        form["instance"] = json!(format!("project:{}:{}", d.target, d.for_draft.unwrap_or_default()));
        form["fieldRevision"] = json!(d.field_revision);
        return form;
    }
    let mut form = form("project", "Create project",
        &format!("On {}\nUse a parent folder to include the whole project.", state.target_name(&d.target)),
        "Create project", vec![live_field("folder", "Folder", &d.folder), live_field("name", "Name", &d.name)]);
    form["instance"] = json!(format!("project:{}:{}", d.target, d.for_draft.unwrap_or_default()));
    form["fieldRevision"] = json!(d.field_revision);
    form["hint"] = json!(format!("{} in this folder will move into the project.", hird_core::bulk::threads(count)));
    if d.folder.trim().is_empty() {
        form["submitBlocked"] = json!("Enter the project folder.");
    } else if let Some(error) = hird_core::folder_picker::folder_error(&d.folder) {
        form["submitBlocked"] = json!(error);
    } else if d.name.trim().is_empty() {
        form["submitBlocked"] = json!("Enter a project name.");
    }
    let mut actions = vec![sidebar_view::action("browse", "Browse…", true)];
    if let Some(root) = &d.repo_root && !hird_core::folder_picker::same_folder(root, &d.folder) {
        actions.push(sidebar_view::action("repoRoot", &format!("Use repository root · {root}"), true));
    }
    form["auxiliaryActions"] = json!(actions);
    form
}

/// The folder picker (P606): Android draws a form with the path
/// field, Home, and the folder's rows (`folders`).
fn picker_view(app: &HirdApp, d: &crate::folder_picker::PickerDialog) -> Value {
    let state = &app.client.state;
    let machine = state.target_name(&d.picker.target);
    let v = d.picker.view(state);
    let instance = json!(format!("folderPicker:{}:{:?}", d.picker.target, d.purpose));
    if app.ui.platform != hird_core::input::Platform::Android {
        let mut form = described("folderPicker", hird_core::folder_picker::dialog(&machine, &v));
        form["instance"] = instance;
        form["fieldRevision"] = json!(d.picker.revision);
        return form;
    }
    let mut form = form("folderPicker", "Choose a folder",
        &format!("On {machine}\nA full path, or one starting with ~."), v.primary_label(),
        vec![live_field("path", "Folder", &v.field), live_field(hird_core::folder_picker::FILTER, "Filter", &v.filter)]);
    form["instance"] = instance;
    form["fieldRevision"] = json!(d.picker.revision);
    form["submitBlocked"] = json!(v.blocked);
    form["hint"] = json!(v.error);
    form["auxiliaryActions"] = json!([sidebar_view::action("home", "Home", true)]);
    let entries: Vec<Value> = v.rows().into_iter()
        .map(|(id, label)| json!({ "id": "folder", "label": label, "path": id, "enabled": true }))
        .collect();
    form["folders"] = json!({ "text": v.folder, "entries": entries, "hint": v.note });
    form
}

fn pull_request_view(app: &HirdApp, d: &CreatePr) -> Value {
    let state = &app.client.state;
    if app.ui.platform != hird_core::input::Platform::Android {
        let mut form = described("pullRequest", d.view(state));
        form["instance"] = json!(format!("pullRequest:{}", d.key.address()));
        form["editRevision"] = json!(app.ui.pr_edit_revision);
        form["creating"] = json!(d.creating);
        form["writing"] = json!(matches!(d.agent, Some(AgentDraft::Sending | AgentDraft::Writing(_))));
        return form;
    }
    let ready = d.ready();
    let repo = ready.and_then(|r| r.access.repo.as_ref()).map(|r| r.slug.as_str());
    let branch = ready.and_then(|r| r.branch.as_deref());
    let source = match (branch, repo) {
        (Some(branch), Some(repo)) => format!("{branch} · {repo}"),
        (Some(branch), None) => branch.to_owned(),
        (None, Some(repo)) => repo.to_owned(),
        (None, None) => state.summary(&d.key).map(|s| s.title.clone()).unwrap_or_default(),
    };
    let default = ready.and_then(|r| r.default_branch.as_deref());
    let branches: Vec<_> = d.branches().iter().map(|branch| {
        if Some(branch.as_str()) == default {
            option(branch, &format!("{branch}  (default)"))
        } else {
            option(branch, branch)
        }
    }).collect();
    let writing = matches!(d.agent, Some(AgentDraft::Sending | AgentDraft::Writing(_)));
    let (agent_status, agent_failed) = match &d.agent {
        Some(AgentDraft::Failed(error)) => (error.as_str(), true),
        _ if writing => ("The agent is writing…", false),
        _ => ("", false),
    };
    let error = match &d.prepare {
        Prepare::Failed(error) => Some(error),
        _ => d.error.as_ref(),
    };
    let ask_blocked = match &d.prepare {
        _ if d.creating => Some("Creating…".into()),
        Prepare::Failed(error) => Some(error.clone()),
        _ => d.ask_blocked(state),
    };
    json!({
        "id": "pullRequest",
        "instance": format!("pullRequest:{}", d.key.address()),
        "title": "Create pull request",
        "body": source,
        "submit": if d.creating { "Creating…" } else { "Create" },
        "submitBlocked": d.create_blocked(),
        "askBlocked": ask_blocked,
        "creating": d.creating,
        "writing": writing,
        "agentStatus": agent_status,
        "agentFailed": agent_failed,
        "loading": matches!(d.prepare, Prepare::Loading),
        "error": error,
        "notice": d.push_notice(),
        "warning": d.uncommitted_warning(),
        "branches": branches,
        "base": d.base,
        "prTitle": d.title,
        "description": d.body,
        "draft": d.draft,
        "editRevision": app.ui.pr_edit_revision,
    })
}

fn update_mute(d: &mut mute::MuteDialog, v: &Value) {
    if let Some(when) = v["when"].as_str() {
        d.choice = match when {
            "for" => mute::MuteChoice::For,
            "until" => mute::MuteChoice::Until,
            _ => mute::MuteChoice::Forever,
        };
    }
    if let Some(amount) = v["amount"].as_str() {
        d.amount = amount.to_owned();
    }
    if let Some(unit) = v["unit"].as_str().and_then(|label| {
        mute::DurationUnit::ALL.into_iter().find(|u| u.label() == label)
    }) {
        d.unit = unit;
    }
    if let Some(date) = v["date"].as_str() {
        d.date_text = date.to_owned();
        d.date_typed();
    }
    if let Some(time) = v["time"].as_str() {
        d.time = time.to_owned();
    }
}

fn update_project(d: &mut crate::app::CreateProject, v: &Value, home: Option<&str>) {
    if let (Some(selector), Some(item)) = (v["selector"].as_str(), v["choice"].as_str()) {
        d.choose(selector, item);
    }
    // Every field comes back each time: only a changed one is an edit (the clone's folder and
    // name follow the URL until the user changes them).
    for field in ["folder", "name", "url", "parent", "folderName"] {
        let Some(text) = v[field].as_str() else { continue };
        let current = match field {
            "folder" => &d.folder,
            "name" if d.cloning => &d.clone_name,
            "name" => &d.name,
            "url" => &d.url,
            "parent" => &d.parent,
            _ => &d.folder_name,
        };
        if current != text {
            d.edit(field, text.to_owned(), home);
        }
    }
}

fn project_action(app: &mut HirdApp, p: &Value) {
    let home = app.ui.create_project.as_ref().and_then(|d| hird_core::folder_picker::home(&app.client.state, &d.target)).map(str::to_owned);
    let Some(d) = app.ui.create_project.as_mut() else { return };
    update_project(d, &p["values"], home.as_deref());
    match string(p, "action") {
        "browse" => {
            let (target, start) = (d.target.clone(), d.browse_start());
            crate::folder_picker::open(app, &target, &start, crate::folder_picker::PickerFor::CreateProject);
        }
        "repoRoot" | "root" => {
            let Some(root) = d.repo_root.clone() else { return };
            d.folder = root;
            d.field_revision += 1;
            d.folder_changed(home.as_deref());
        }
        _ => {}
    }
}

/// The folder picker's commands: the path typed, Home, a row, the primary, Cancel.
fn picker_command(app: &mut HirdApp, name: &str, p: &Value) {
    let v = &p["values"];
    let Some(d) = app.ui.folder_picker.as_mut() else { return };
    if let Some(path) = v["path"].as_str() {
        d.picker.edit(path);
    }
    if let Some(filter) = v[hird_core::folder_picker::FILTER].as_str() {
        d.picker.filter_edit(filter);
    }
    match name {
        "dialog.cancel" => {
            app.ui.folder_picker = None;
            return;
        }
        "dialog.action" => match string(p, "action") {
            "home" => d.picker.home(),
            "folder" => {
                let item = p["item"].as_str().unwrap_or_else(|| string(p, "path"));
                d.picker.choose(&app.client.state, item);
            }
            _ => {}
        },
        "dialog.submit" => {
            crate::folder_picker::submit(app);
            return;
        }
        _ => {}
    }
    crate::folder_picker::sync(app);
}

pub(super) fn command(app: &mut HirdApp, name: &str, p: &Value) -> Result<(), String> {
    let id = string(p, "id");
    if id == "pullRequest" {
        return pull_request_command(app, name, p);
    }
    let current = view(app);
    if current["id"] != id || current["instance"].as_str().is_some_and(|instance| p["instance"] != instance) {
        return Ok(());
    }
    let v = &p["values"];
    if id == "newWorktree" && name == "dialog.action" && string(p, "action") == "branch" {
        if let Some(d) = app.client.state.new_worktree.as_mut() {
            if let Some(text) = v["name"].as_str() {
                d.edit_name(text);
            }
            d.choose(p["item"].as_str().unwrap_or_else(|| string(p, "path")));
        }
        return Ok(());
    }
    if id == "folderPicker" {
        picker_command(app, name, p);
        return Ok(());
    }
    if id == "settingsTarget" {
        let decision = match name {
            "dialog.cancel" => "cancel",
            "dialog.action" => string(p, "action"),
            "dialog.submit" => current["presentation"]["actions"].as_array()
                .and_then(|actions| actions.iter()
                    .find(|action| matches!(action["kind"].as_str(), Some("primary" | "danger"))))
                .map_or("", |action| string(action, "name")),
            _ => return Ok(()),
        };
        crate::settings::targets::resolve_confirmation(app, decision);
        return Ok(());
    }
    if id == "externalLink" {
        match name {
            "dialog.submit" => app.browsers.answer_external_link(&mut app.client, true),
            "dialog.cancel" => app.browsers.answer_external_link(&mut app.client, false),
            _ => {}
        }
        return Ok(());
    }
    if name == "dialog.cancel" {
        let u = &mut app.ui;
        match id {
            "rename" => u.rename = None,
            "newWorktree" => app.client.state.new_worktree = None,
            "hubRename" => u.hub_rename = None,
            "archive" => u.archive = None,
            hird_core::tags::DIALOG_ID => u.tags = None,
            "familyArchive" | "familyDelete" | "familyArchiveBlocked" => app.client.family_archive_review = None,
            "familyArchiveReport" | "familyArchiveStatus" => app.client.close_family_archive_report(),
            "delete" => u.delete = None,
            "bulkArchive" => u.bulk_archive = None,
            "mute" => u.mute = None,
            "move" => u.move_dialog = None,
            "project" => u.create_project = None,
            "fork" => u.fork = None,
            "update" => u.update_now = None,
            "openAddress" => u.open_address = None,
            "scene" => u.scene_dialog = None,
            "mode" => app.apply(vec![Action::CancelMode]),
            "ultrafast" => u.ultrafast_confirm = None,
            "quit" => u.quit_confirm = false,
            "updateNotice" => app.updater.notice = None,
            "keyboardConflict" => u.set.keys.conflict = None,
            "clearCache" => u.set.clear_cache_confirm = false,
            "hubTransfer" => u.transfer_confirm = None,
            "providerHome" => app.apply(vec![Action::CancelInstanceHome]),
            "providerMaintain" => app.apply(vec![Action::CancelMaintenance]),
            "removeSkill" => crate::catalog_settings::cancel_removal(app),
            #[cfg(feature = "hub")]
            "hubRemoveSaved" => u.hub_remove_confirm = None,
            _ => {}
        }
        return Ok(());
    }
    if name == "dialog.action" && id == "mode" && p["action"] == "all" && current["workers"] == true {
        app.apply(vec![Action::ConfirmModeTree]);
        return Ok(());
    }
    if name == "dialog.action" && id == "mode" && p["action"] == "workers" && current["workers"] == true {
        app.ui.mode_workers_open = !app.ui.mode_workers_open;
        return Ok(());
    }
    if name == "dialog.action" && id == "familyArchiveBlocked" && p["action"] == hird_core::family_archive::FORGET_ACTION {
        if let Some(action) = forget_from_review(app) {
            app.apply(vec![action]);
        }
        return Ok(());
    }
    if name == "dialog.action" && id == hird_core::tags::DIALOG_ID {
        if p["action"] == hird_core::tags::MANAGE_ACTION {
            app.ui.tags = None;
            app.apply(vec![Action::Settings(true), Action::SettingsPage(hird_core::settings::Page::Tags)]);
        } else if p["action"] == "save" {
            tags_values(app, v);
            app.apply(vec![Action::SaveTags]);
        } else {
            app.ui.tags = None;
        }
        return Ok(());
    }
    if name == "dialog.action" && id == "project" {
        project_action(app, p);
        return Ok(());
    }
    if name == "dialog.action" && id == "fork" && p["action"] == "preview" {
        if let Some(d) = &mut app.ui.fork {
            d.preview_open = !d.preview_open;
        }
        return Ok(());
    }
    if name == "dialog.change" {
        match id {
            "rename" => {
                if let Some((_, title)) = &mut app.ui.rename && let Some(text) = v["title"].as_str() {
                    *title = text.to_owned();
                }
            }
            "newWorktree" => {
                if let Some(d) = app.client.state.new_worktree.as_mut() {
                    if let Some(text) = v["name"].as_str() {
                        d.edit_name(text);
                    }
                    if let Some(text) = v[hird_core::worktrees::BASE].as_str() {
                        d.edit_base(text);
                    }
                }
            }
            "openAddress" => {
                if let Some((_, address, error)) = &mut app.ui.open_address && let Some(text) = v["address"].as_str() {
                    *address = text.to_owned();
                    *error = None;
                }
            }
            hird_core::tags::DIALOG_ID => tags_values(app, v),
            "delete" => {
                if let Some(d) = &mut app.ui.delete && let Some(checked) = v["harness"].as_bool() {
                    d.also_in_harness = checked;
                }
            }
            "mute" => {
                if let Some(d) = &mut app.ui.mute {
                    if let (Some(selector), Some(item)) = (v["selector"].as_str(), v["choice"].as_str()) {
                        d.choose(selector, item);
                    }
                    update_mute(d, v);
                }
            }
            "project" => {
                let home = app.ui.create_project.as_ref().and_then(|d| hird_core::folder_picker::home(&app.client.state, &d.target)).map(str::to_owned);
                if let Some(d) = &mut app.ui.create_project {
                    update_project(d, v, home.as_deref());
                }
            }
            "move" => {
                if let Some(d) = &mut app.ui.move_dialog {
                    if let Some(item) = v["choice"].as_str().filter(|id| {
                        current["presentation"]["body"].as_array().into_iter().flatten()
                            .flat_map(|block| block["menu"].as_array().into_iter().flatten())
                            .any(|entry| entry["id"] == *id && entry["disabled"].is_null())
                    }) {
                        d.choose(&app.client.state, item);
                    }
                    if let Some(project) = v["project"].as_str() {
                        d.set_project(project);
                    }
                    if let Some(worktree) = v["worktree"].as_str() {
                        d.worktree = (!worktree.is_empty()).then(|| worktree.to_owned());
                    }
                }
            }
            "fork" => {
                if let Some(d) = &mut app.ui.fork
                    && let Some(fields) = fork::view(&app.client.state, &d.key, &d.choice) {
                    if let Some(message) = v["message"].as_str() {
                        d.message = message.to_owned();
                    }
                    if let Some(keep) = v["keep_children"].as_bool()
                        && fork::can_keep_children(&app.client.state, &d.key) {
                        d.keep_children = keep;
                    }
                    if let Some(choice) = v["choice"].as_str().and_then(|item| fork::choice_of(&fields, item)) {
                        app.client.fork_preview(&d.key, &choice.instance);
                        d.choice = choice;
                    } else if let Some(provider) = v["provider"].as_str()
                        && fields.destinations.iter().any(|dest| dest.instance.as_str() == provider && dest.reason.is_none()) {
                        let instance = InstanceId::from(provider);
                        d.choice = fork::ForkChoice { instance: instance.clone(), model: None };
                        app.client.fork_preview(&d.key, &instance);
                    } else if let Some(model) = v["model"].as_str()
                        && fields.destinations.iter().any(|dest| dest.instance == d.choice.instance
                            && dest.reason.is_none() && (model.is_empty() || dest.models.iter().any(|(id, _, _)| id.as_str() == model))) {
                        d.choice.model = (!model.is_empty()).then(|| ModelId::from(model));
                    }
                }
            }
            _ => {}
        }
        return Ok(());
    }
    if name != "dialog.submit" {
        return Ok(());
    }
    let now = app.now();
    let action = match id {
        "keyboardConflict" => {
            if current["submit"].is_string() {
                super::settings::keyboard_command(app, "keys.replace", &Value::Null)?;
            }
            None
        }
        "clearCache" => {
            app.ui.set.clear_cache_confirm = false;
            Some(Action::ClearCache)
        }
        #[cfg(feature = "hub")]
        "hubTransfer" => {
            let target = app.ui.transfer_confirm.take();
            app.transfer_view().confirmation(target.as_ref()).map(|_| Action::TransferStart)
        }
        "providerHome" => current["submitBlocked"].is_null().then_some(Action::ConfirmInstanceHome),
        "providerMaintain" => current["submitBlocked"].is_null().then_some(Action::ConfirmMaintenance),
        "removeSkill" => {
            if current["submitBlocked"].is_null() {
                crate::catalog_settings::settings_command(app, "catalog.remove", &Value::Null)?;
            }
            None
        }
        #[cfg(feature = "hub")]
        "hubRemoveSaved" => {
            let key = app.ui.hub_remove_confirm.take();
            key.and_then(|key| app.hub_rows().into_iter().find(|h| h.key == key && h.removable && !h.local))
                .map(|h| Action::RemoveHub(h.index))
        }
        "newWorktree" => {
            // The dialog stays open until the target answers; its refusal shows there.
            let Some(d) = app.client.state.new_worktree.as_mut() else { return Ok(()) };
            if let Some(name) = v["name"].as_str() {
                d.edit_name(name);
            }
            if let Some(base) = v[hird_core::worktrees::BASE].as_str() {
                d.edit_base(base);
            }
            // A narrowed branch filter chooses its best match first (P613).
            if !d.submit() {
                return match d.blocked() {
                    Some(why) if d.status != hird_core::worktrees::Status::Creating => Err(format!("{why}.")),
                    _ => Ok(()),
                };
            }
            Some(Action::CreateWorktree)
        }
        "rename" => {
            let value = string(v, "title").trim();
            if value.is_empty() {
                return Err("Enter a thread name.".into());
            }
            app.ui
                .rename
                .take()
                .map(|(key, _)| Action::Rename(key, value.to_owned()))
        }
        "openAddress" => {
            let Some((thread, address, _)) = app.ui.open_address.as_ref() else { return Ok(()) };
            let thread = thread.clone();
            let address = v["address"].as_str().unwrap_or(address).to_owned();
            if address.trim().is_empty() { return Ok(()) }
            app.preview_ui.external_address.clone_from(&address);
            app.ui.open_address = match app.browsers.external_address(&mut app.client, &thread, &address) {
                Ok(()) => None,
                Err(error) => Some((thread, address, Some(error))),
            };
            None
        }
        "hubRename" => app.ui.hub_rename.take().map(|(key, _)| Action::RenameHub(key, string(v, "label").to_owned())),
        "archive" => app
            .ui
            .archive
            .as_ref()
            .map(|d| Action::Archive(d.key.clone())),
        hird_core::tags::DIALOG_ID => {
            tags_values(app, v);
            app.ui.tags.as_ref().map(|_| Action::SaveTags)
        }
        "familyArchive" | "familyDelete" => Some(Action::ConfirmFamilyArchive),
        // Android's form puts P612's Remove from HIRD on its submit; elsewhere it is an action.
        "familyArchiveBlocked" if app.ui.platform == hird_core::input::Platform::Android => forget_from_review(app),
        "familyArchiveBlocked" => {
            app.client.family_archive_review = None;
            None
        }
        "familyArchiveReport" => {
            app.client.close_family_archive_report();
            None
        }
        "familyArchiveStatus" => {
            if let Some(id) = app.client.family_archive_report.as_ref().map(|report| report.cleanup_id.clone()) {
                app.client.check_family_archive(id);
            }
            None
        }
        "delete" => app.ui.delete.as_ref().map(|d| {
            Action::Delete(
                d.key.clone(),
                d.harness_label.is_some() && v["harness"].as_bool().or(v["also"].as_bool()).unwrap_or(d.also_in_harness),
            )
        }),
        "bulkArchive" => app
            .ui
            .bulk_archive
            .as_ref()
            .map(|d| Action::BulkArchive(d.plan.eligible.clone())),
        "mute" => {
            let Some(d) = &mut app.ui.mute else {
                return Ok(());
            };
            update_mute(d, v);
            match d.outcome_in(now, app.zone) {
                mute::MuteOutcome::Mute(until) if d.many.is_empty() => {
                    Some(Action::MuteUntil(d.key.clone(), until))
                }
                mute::MuteOutcome::Mute(until) => Some(Action::MuteMany(d.many.clone(), until)),
                mute::MuteOutcome::Unavailable(reason) => return Err(reason),
            }
        }
        "project" if app.ui.create_project.as_ref().is_some_and(|d| d.cloning && d.can_clone(&app.client.state)) => {
            // The dialog stays open while the clone runs, and closes when it is done.
            let home = app.ui.create_project.as_ref().and_then(|d| hird_core::folder_picker::home(&app.client.state, &d.target)).map(str::to_owned);
            let d = app.ui.create_project.as_mut().expect("checked above");
            update_project(d, v, home.as_deref());
            let d = app.ui.create_project.as_ref().expect("checked above");
            if let Some(why) = hird_core::projects::clone_blocked(&hird_core::projects::CloneView {
                machine: "", url: &d.url, parent: &d.parent, folder_name: &d.folder_name, name: &d.clone_name, progress: d.clone_progress(&app.client.state),
            }) {
                return Err(why.into());
            }
            Some(Action::CloneProject)
        }
        "project" => {
            let folder = string(v, "folder").trim();
            if folder.is_empty() {
                return Err("Enter the project folder.".into());
            }
            if let Some(error) = hird_core::folder_picker::folder_error(folder) {
                return Err(error.into());
            }
            let name = string(v, "name").trim();
            if name.is_empty() {
                return Err("Enter a project name.".into());
            }
            app.ui.create_project.take().map(|mut d| {
                d.folder = folder.to_owned();
                d.name = name.to_owned();
                Action::CreateProject(d)
            })
        }
        "move" => app.ui.move_dialog.as_ref().filter(|dialog| dialog.can_move(&app.client.state)).map(|dialog| {
            let state = &app.client.state;
            let moves = dialog.moves(state);
            let label = dialog.destination().map(|to| hird_core::moving::label(state, &dialog.target, &to)).unwrap_or_default();
            let notice = (!dialog.changes_folder(state)).then(|| {
                hird_core::moving::notice(state, &moves.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>(), &label)
            });
            Action::Move(moves, notice)
        }),
        "fork" => {
            let Some(d) = &app.ui.fork else {
                return Ok(());
            };
            let Some(view) = fork::view(&app.client.state, &d.key, &d.choice) else {
                return Ok(());
            };
            if view.confirm_waits || view.unavailable.is_some() {
                return Ok(());
            }
            let message = string(v, "message").trim();
            if view.handoff && message.is_empty() {
                return Err("Enter a first message for the new agent.".into());
            }
            Some(Action::Fork(
                d.key.clone(),
                d.choice.clone(),
                view.handoff.then(|| message.to_owned()),
                v["keep_children"].as_bool().or_else(|| v["keepChildren"].as_bool()).unwrap_or(d.keep_children),
            ))
        }
        "scene" => { app.ui.scene_dialog = None; None }
        "mode" => Some(Action::ConfirmMode),
        "ultrafast" => Some(Action::ConfirmUltrafast),
        "quit" => {
            app.ui.quit_confirm = false;
            app.quit_window();
            None
        }
        "updateNotice" => {
            app.updater.notice = None;
            None
        }
        "update" => app
            .ui
            .update_now
            .as_ref()
            .map(|d| Action::ConfirmUpdateDaemon(d.target.clone())),
        _ => None,
    };
    if let Some(action) = action {
        app.apply(vec![action]);
    }
    Ok(())
}

fn pull_request_command(app: &mut HirdApp, name: &str, p: &Value) -> Result<(), String> {
    let Some(d) = app.client.state.create_pr.as_mut() else { return Ok(()) };
    if p["instance"] != format!("pullRequest:{}", d.key.address()) {
        return Ok(());
    }
    let v = &p["values"];
    if name == "dialog.change"
        && let Some(revision) = p["editRevision"].as_u64()
        && revision > app.ui.pr_edit_revision
    {
        app.ui.pr_edit_revision = revision;
        if !d.creating
            && !matches!(d.agent, Some(AgentDraft::Sending | AgentDraft::Writing(_)))
            && let (Some(title), Some(body)) = (v["title"].as_str(), v["body"].as_str())
        {
            d.edited |= d.title != title || d.body != body;
            d.title = title.to_owned();
            d.body = body.to_owned();
        }
    }
    if d.creating {
        return Ok(());
    }
    let action = match name {
        "dialog.cancel" => {
            app.client.state.create_pr = None;
            None
        }
        "dialog.change" => {
            if let Some(draft) = v["draft"].as_bool() {
                d.draft = draft;
            }
            let base = string(v, "choice").strip_prefix("pr.base.").unwrap_or_else(|| string(v, "base"));
            (base != d.base && d.ready().is_some_and(|r| r.branches.iter().any(|b| b == base)))
                .then(|| Action::PrBase(base.to_owned()))
        }
        "dialog.askAgent" => Some(Action::AskAgentPr),
        "dialog.action" if p["action"] == "ask" => Some(Action::AskAgentPr),
        "dialog.submit" => {
            if let Some(reason) = d.create_blocked() {
                return Err(reason);
            }
            d.draft = v["draft"] == true;
            Some(Action::CreatePr)
        }
        _ => None,
    };
    if let Some(action) = action {
        app.apply(vec![action]);
    }
    Ok(())
}

/// P612: close a blocked review whose harness lost the history and open the ordinary
/// **Remove from HIRD** confirmation for its thread.
fn forget_from_review(app: &mut HirdApp) -> Option<Action> {
    let review = app.client.family_archive_review.take()?;
    review.dialog(|_| String::new()).forget.map(Action::ForgetThread)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::demo::threads;

    #[test]
    fn worker_mode_dialog_routes_the_listed_workers() {
        let mut app = crate::app::tests::worker_mode_dialog(&egui::Context::default());
        let dialog = view(&app);
        let body = dialog["presentation"]["body"].as_array().unwrap();
        let workers = body.iter().find(|block| block["kind"] == "disclosure" && block["name"] == "workers")
            .and_then(|block| block["body"].as_str()).unwrap();
        assert!(workers.contains("interrupt and resume"));
        assert!(body.iter().any(|block| block.to_string().contains("1 running worker")));
        command(&mut app, "dialog.action", &json!({
            "id": "mode", "instance": dialog["instance"], "action": "all"
        })).unwrap();
        let calls = app.demo.as_ref().unwrap().requests();
        assert_eq!(calls.iter().filter(|(_, method, _)| method == "thread/setMode").count(), workers.lines().count() + 1);
    }

    fn settle(app: &mut HirdApp) {
        for _ in 0..6 {
            app.pump_demo();
            upkeep(app);
        }
    }

    fn send(app: &mut HirdApp, name: &str, mut payload: Value) {
        let current = view(app);
        payload["id"] = current["id"].clone();
        payload["instance"] = current["instance"].clone();
        command(app, name, &payload).unwrap();
    }

    /// P606: Browse… opens the folder picker as its own dialog; only listed folders open;
    /// typing goes; only Use this folder writes Create project's Folder (and the name follows
    /// it when it was emptied); Cancel goes back unchanged.
    #[test]
    fn project_folder_picker_is_its_own_dialog_and_only_use_fills_the_folder() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let target = hird_protocol::TargetId::new("devbox");
        app.ui.create_project = Some(crate::sidebar::create_project_for(&app, &target, "/home/dev/api"));
        settle(&mut app);
        send(&mut app, "dialog.change", json!({ "values": { "name": "" } }));
        assert_eq!(view(&app)["submitBlocked"], "Name the project");
        send(&mut app, "dialog.action", json!({ "action": "browse" }));
        settle(&mut app);
        let picker = view(&app);
        assert_eq!(picker["id"], "folderPicker");
        assert_eq!(picker["presentation"]["body"][3]["header"], "/home/dev/api");
        assert_eq!(picker["presentation"]["body"][3]["items"], json!([["parent", "Parent folder"]]));
        assert_eq!(picker["submit"], "Use this folder");
        send(&mut app, "dialog.action", json!({ "action": "folder", "item": "folder:/etc" }));
        settle(&mut app);
        assert_eq!(view(&app)["presentation"]["body"][3]["header"], "/home/dev/api", "only listed rows open");
        send(&mut app, "dialog.action", json!({ "action": "folder", "item": "parent" }));
        settle(&mut app);
        let up = view(&app);
        assert_eq!(up["presentation"]["body"][3]["header"], "/home/dev");
        assert_eq!(up["presentation"]["body"][1]["value"]["controls"][0]["value"], "/home/dev");
        assert!(up["fieldRevision"].as_u64().unwrap() > picker["fieldRevision"].as_u64().unwrap());
        // Typing a folder (relative to the one shown) goes there; a missing one is explained.
        send(&mut app, "dialog.change", json!({ "values": { "path": "nowhere" } }));
        assert_eq!(view(&app)["submit"], "Go to folder");
        send(&mut app, "dialog.submit", json!({ "values": { "path": "nowhere" } }));
        settle(&mut app);
        let missing = view(&app);
        assert_eq!(missing["presentation"]["body"][1]["value"]["controls"][0]["error"], "No folder at /home/dev/nowhere");
        assert_eq!(missing["presentation"]["body"][3]["header"], "/home/dev", "the folder shown stays");
        send(&mut app, "dialog.submit", json!({ "values": { "path": "scratch" } }));
        settle(&mut app);
        assert_eq!(view(&app)["presentation"]["body"][3]["header"], "/home/dev/scratch");
        assert_eq!(app.ui.create_project.as_ref().unwrap().folder, "/home/dev/api", "browsing leaves the field alone");
        // Cancel: back to Create project, unchanged.
        send(&mut app, "dialog.cancel", json!({}));
        let back = view(&app);
        assert_eq!(back["id"], "project");
        assert_eq!(back["presentation"]["body"][1]["value"]["controls"][0]["value"], "/home/dev/api");
        // Again, and Use.
        let revision = back["fieldRevision"].as_u64().unwrap();
        send(&mut app, "dialog.action", json!({ "action": "browse" }));
        settle(&mut app);
        send(&mut app, "dialog.action", json!({ "action": "folder", "item": "parent" }));
        settle(&mut app);
        send(&mut app, "dialog.submit", json!({ "values": { "path": "/home/dev" } }));
        let used = view(&app);
        assert_eq!(used["id"], "project");
        assert_eq!(used["presentation"]["body"][1]["value"]["controls"][0]["value"], "/home/dev");
        assert!(used["fieldRevision"].as_u64().unwrap() > revision);
        assert!(used["presentation"]["body"].as_array().unwrap().iter().any(|block| {
            block["label"] == "Name" && block["value"]["controls"][0]["value"] == "dev"
        }), "an emptied name follows the chosen folder");
        assert!(used["submitBlocked"].is_null());
    }

    /// P613 on Android: New worktree has a Based on field over the branches (as rows); a row
    /// chooses one and the name follows it; Create sends it as the base.
    #[test]
    fn android_new_worktree_is_based_on_a_branch() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        for _ in 0..6 {
            app.pump_demo();
        }
        let devbox = hird_protocol::TargetId::new("devbox");
        let t = app.client.state.targets.iter_mut().find(|t| t.entry.id == devbox).unwrap();
        t.entry.state.daemon = Some(serde_json::from_value(json!({
            "build": "demo", "older": false, "schemaHashMatches": true, "worktrees": true, "worktreeBase": true
        })).unwrap());
        let project = app.client.state.projects.iter().find(|p| p.target == devbox && p.name == "hird").unwrap().id.clone();
        let d = app.client.new_thread(devbox, None);
        app.client.set_draft_project(d, &project);
        app.client.open_new_worktree(d);
        settle(&mut app);
        let v = view(&app);
        assert_eq!(v["id"], "newWorktree");
        assert_eq!(v["fields"][1]["id"], hird_core::worktrees::BASE);
        assert_eq!(v["fields"][1]["value"], "main");
        let rows: Vec<String> = v["folders"]["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap().to_owned()).collect();
        assert!(rows.contains(&"branch:refs/remotes/origin/feature/frame-decoder".to_owned()), "{rows:?}");
        assert_eq!(v["submitBlocked"], "Name the worktree");
        send(&mut app, "dialog.change", json!({ "values": { "base": "frame" } }));
        let narrowed = view(&app);
        assert_eq!(narrowed["folders"]["entries"].as_array().unwrap().len(), 1);
        send(&mut app, "dialog.action", json!({ "action": "branch", "path": "branch:refs/remotes/origin/feature/frame-decoder", "values": { "name": "" } }));
        let chosen = view(&app);
        assert_eq!(chosen["fields"][0]["value"], "feature-frame-decoder", "the name follows the branch");
        assert_eq!(chosen["fields"][1]["value"], "origin/feature/frame-decoder");
        assert!(chosen["fieldRevision"].as_u64().unwrap() > v["fieldRevision"].as_u64().unwrap());
        assert!(chosen["submitBlocked"].is_null());
        let current = view(&app);
        command(&mut app, "dialog.submit", &json!({ "id": "newWorktree", "instance": current["instance"],
            "values": { "name": "feature-frame-decoder", "base": "origin/feature/frame-decoder" } })).unwrap();
        let sent = app.demo.as_ref().unwrap().requests();
        assert!(sent.iter().any(|(_, method, params)| method == "worktree/create" && params["base"] == "refs/remotes/origin/feature/frame-decoder"), "{sent:?}");
    }

    /// Android: `~` names the project after the home folder; the picker is a form with the
    /// folder's rows and Home; a relative folder is refused.
    #[test]
    fn android_project_picker_rows_home_and_relative_folders() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        let target = hird_protocol::TargetId::new("devbox");
        app.ui.create_project = Some(crate::sidebar::create_project_for(&app, &target, "~"));
        settle(&mut app);
        assert_eq!(app.ui.create_project.as_ref().unwrap().name, "dev", "`~` is named after the home folder");
        send(&mut app, "dialog.action", json!({ "action": "browse" }));
        settle(&mut app);
        let picker = view(&app);
        assert_eq!(picker["id"], "folderPicker");
        assert_eq!(picker["folders"]["text"], "/home/dev");
        assert!(picker["folders"]["entries"].as_array().unwrap().iter().any(|e| e["path"] == "folder:/home/dev/hird"));
        // P614: the filter narrows the rows (no Parent folder), and submitting opens the best.
        send(&mut app, "dialog.change", json!({ "values": { "filter": "hrd" } }));
        let filtered = view(&app);
        let entries = filtered["folders"]["entries"].as_array().unwrap();
        assert_eq!(entries.first().map(|e| e["path"].clone()), Some(json!("folder:/home/dev/hird")), "{entries:?}");
        assert!(entries.iter().all(|e| e["path"] != "parent"));
        assert_eq!(filtered["submit"], "Open folder");
        send(&mut app, "dialog.submit", json!({ "values": { "filter": "hrd" } }));
        settle(&mut app);
        let inside = view(&app);
        assert_eq!(inside["folders"]["text"], "/home/dev/hird");
        assert_eq!(inside["fields"][1]["value"], "", "the filter empties in another folder");
        send(&mut app, "dialog.action", json!({ "action": "home" }));
        settle(&mut app);
        send(&mut app, "dialog.action", json!({ "action": "folder", "path": "folder:/home/dev/hird" }));
        settle(&mut app);
        assert_eq!(view(&app)["folders"]["text"], "/home/dev/hird");
        send(&mut app, "dialog.action", json!({ "action": "home" }));
        settle(&mut app);
        assert_eq!(view(&app)["folders"]["text"], "/home/dev");
        send(&mut app, "dialog.cancel", json!({}));
        assert_eq!(view(&app)["id"], "project");
        send(&mut app, "dialog.change", json!({ "values": { "folder": "projects/x" } }));
        assert_eq!(view(&app)["submitBlocked"], hird_core::folder_picker::RELATIVE);
        let current = view(&app);
        let refused = command(&mut app, "dialog.submit", &json!({ "id": "project", "instance": current["instance"],
            "values": { "folder": "projects/x", "name": "X" } }));
        assert_eq!(refused, Err(hird_core::folder_picker::RELATIVE.to_owned()));
        // `~/…` is sent resolved.
        let current = view(&app);
        command(&mut app, "dialog.submit", &json!({ "id": "project", "instance": current["instance"],
            "values": { "folder": "~/hird", "name": "HIRD" } })).unwrap();
        let sent = app.demo.as_ref().unwrap().requests();
        assert!(sent.iter().any(|(_, method, params)| method == "project/create" && params["folder"] == "/home/dev/hird"), "{sent:?}");
    }

    #[test]
    fn mute_duration_edits_keep_the_selected_choice_and_validate_before_submit() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.mute = Some(mute::MuteDialog::new(threads::billing(), "Billing", app.now(), app.zone));
        assert_eq!(view(&app)["presentation"]["body"][0]["value"], "Until I unmute it");
        let change = |app: &mut HirdApp, values| {
            command(app, "dialog.change", &json!({ "id": "mute", "values": values })).unwrap();
        };
        change(&mut app, json!({ "selector": "kind", "choice": mute::KIND_FOR }));
        change(&mut app, json!({ "amount": "0" }));
        assert_eq!(view(&app)["submitBlocked"], "Enter a number above zero");
        change(&mut app, json!({ "amount": "5" }));
        assert!(string(&view(&app)["presentation"]["body"][1], "caption").starts_with("until "));
        assert!(view(&app)["submitBlocked"].is_null());
        change(&mut app, json!({ "selector": "kind", "choice": mute::KIND_UNTIL }));
        assert_eq!(view(&app)["presentation"]["body"][1]["value"]["controls"][0]["name"], "date");
        change(&mut app, json!({ "date": "not a date" }));
        assert!(!view(&app)["submitBlocked"].is_null());
    }

    #[test]
    fn pull_request_edits_survive_preparation_and_create_cannot_be_cancelled() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let send = |app: &mut HirdApp, name, payload: &Value| {
            super::super::dispatch(app, &ctx, &mut None, name, payload).unwrap();
        };
        let key = threads::billing();
        let instance = format!("pullRequest:{}", key.address());
        let payload = json!({ "id": "pullRequest", "instance": instance });
        app.apply(vec![Action::OpenCreatePr(key)]);
        assert_eq!(view(&app)["submitBlocked"], "Reading the branch…");

        let mut change = payload.clone();
        change["editRevision"] = json!(1);
        change["values"] = json!({ "title": "My PR title", "body": "My description" });
        send(&mut app, "dialog.change", &change);
        app.pump_demo();
        let ready = view(&app);
        let body = &ready["presentation"]["body"];
        assert_eq!(body[0]["value"]["text"], "auth/billing · acme/platform");
        assert_eq!(body[1]["menu"][0]["trailing"], "default");
        assert_eq!(body[1]["value"], "main");
        assert_eq!(body[2]["value"]["controls"][0]["value"], "My PR title");
        assert_eq!(body[3]["value"]["controls"][0]["value"], "My description");
        assert_eq!(ready["editRevision"], 1);
        assert!(ready["submitBlocked"].is_null());

        send(&mut app, "dialog.askAgent", &payload);
        assert!(view(&app)["presentation"]["body"].as_array().unwrap().iter().any(|block| {
            block["text"] == "The agent is writing the title and the description…"
        }));
        for _ in 0..200 {
            app.demo.as_ref().unwrap().tick();
            app.pump_demo();
            if app.client.poll_create_pr() {
                break;
            }
        }
        assert_eq!(view(&app)["presentation"]["body"][2]["value"]["controls"][0]["value"],
            "Fix the frame decoder's off-by-one on the last frame");

        send(&mut app, "dialog.submit", &payload);
        assert_eq!(view(&app)["submit"], "Creating…");
        send(&mut app, "dialog.cancel", &payload);
        send(&mut app, "dialog.askAgent", &payload);
        assert!(app.client.state.create_pr.as_ref().is_some_and(|d| d.creating && d.agent.is_none()));
        app.pump_demo();
        assert!(view(&app).is_null());
    }
}


/// The Tags dialog on Android: a live **Filter** field, then a box per tag it shows (fuzzy, best
/// first; the description after the name), Save. Manage tags… is Settings → Tags there.
fn tags_form(app: &HirdApp, d: &hird_core::tags::TagsDialog) -> Value {
    let state = &app.client.state;
    if state.tags.is_empty() {
        return form(hird_core::tags::DIALOG_ID, &d.title,
            "There are no tags yet. Make them in Settings → Tags.", "", vec![]);
    }
    let mut fields = vec![{
        let mut f = field(hird_core::tags::FILTER, "Filter", &d.query);
        f["live"] = json!(true);
        f["placeholder"] = json!("Find a tag");
        f
    }];
    let shown = d.shown(state);
    fields.extend(shown.iter().map(|t| {
        let label = if t.description.is_empty() { t.name.clone() } else { format!("{} — {}", t.name, t.description) };
        json!({ "id": t.id, "label": label, "type": "check", "value": d.chosen.contains(&t.id), "color": t.color })
    }));
    let body = if shown.is_empty() { format!("No tag matches {}.", hird_core::dialog_view::quoted(d.query.trim())) } else { String::new() };
    let mut out = form(hird_core::tags::DIALOG_ID, &d.title, &body, "Save", fields);
    // The boxes keep what the user ticked while the filter changes the list.
    out["fieldRevision"] = json!(0);
    out
}

/// The Tags dialog's filter and boxes as a client sent them (`{ filter?, <tag id>: bool }`):
/// the filter is kept, and each box it names is set.
fn tags_values(app: &mut HirdApp, v: &Value) {
    let (Some(d), Some(values)) = (app.ui.tags.as_mut(), v.as_object()) else { return };
    if let Some(q) = values.get(hird_core::tags::FILTER).and_then(Value::as_str) {
        d.query = q.to_owned();
    }
    for (id, on) in values {
        if let Some(on) = on.as_bool()
            && d.chosen.contains(id) != on
        {
            d.set(id, on);
        }
    }
}
