//! Android's Projects page, projected from target registrations and the hub-owned icon library.
//! The phone sends explicit actions, never writes registrations or icon metadata locally.

use super::*;
use base64::Engine as _;
use std::sync::{Arc, Mutex};
use hird_core::projects::Project;

#[derive(Clone, Default)]
struct Flow {
    hub: Option<String>,
    target: Option<TargetId>,
    project: Option<String>,
    kind: String,
    name: String,
    folder: String,
    /// The name last suggested for the folder (Add project, P606).
    suggested: String,
    error: Option<String>,
    serial: u64,
    picker: Option<Arc<Mutex<Option<Result<Option<Vec<u8>>, String>>>>>,
    description: String,
    show_instructions: bool,
    alternative: Option<String>,
    pending: Option<hird_protocol::rpc::RpcId>,
    icon_mutation: bool,
    dialog_closed: bool,
    pending_kind: String,
    /// Defaults… (P628): the tier chosen in the dialog, by key (`harnessDefault`, `ask`, `auto`).
    tier: String,
}

fn flow(app: &HirdApp) -> Flow {
    let mut f = app.ctx.data_mut(|data| data.get_temp::<Flow>(egui::Id::new("android.projects.flow")).unwrap_or_default());
    if f.hub != app.client.state.hub.hub_id {
        f = Flow {hub:app.client.state.hub.hub_id.clone(),serial:f.serial+1,..Default::default()};
    }
    f
}

fn save(app: &HirdApp, mut flow: Flow) {
    flow.hub = app.client.state.hub.hub_id.clone();
    app.ctx.data_mut(|data| data.insert_temp(egui::Id::new("android.projects.flow"), flow));
}

fn ready(app: &HirdApp, target: &TargetId) -> bool {
    app.client.state.hub.attached && app.client.state.target(target).is_some_and(|t| t.connected() && t.entry.enabled)
}

fn unavailable(app: &HirdApp, target: &TargetId) -> Option<&'static str> {
    if !app.client.state.hub.attached { return Some("Hub reconnecting"); }
    app.client.state.target(target).map_or(Some("Target unavailable"), |t| {
        if !t.entry.enabled { Some("Target off") }
        else if !t.connected() { Some("Offline") }
        else { None }
    })
}

fn available(action: Value, reason: Option<&str>) -> Value {
    with(action, json!({ "enabled": reason.is_none(), "detail": reason }))
}

fn project_action(id: &str, label: &str, project: &Project, reason: Option<&str>) -> Value {
    available(action(&format!("projects.{id}:{}", project.id), label, true), reason)
}

const ICON_EDGES: [u32; 9] = [12,16,20,24,32,40,48,64,128];

/// Metadata for one project, with only already downloaded small variants. Compose selects
/// the closest variant at its actual device density, then requests it on first composition.
pub(in crate::view_controller) fn icon(app: &HirdApp, id: &str, _logical_slot: u32) -> Option<Value> {
    let project = app.client.state.project(id)?;
    let revision = crate::project_icons::binding(&app.client.state, id)
        .and_then(|b| app.client.state.project_icons.as_ref()?.states.get(&b.icon_key))
        .and_then(|state| match state {
            hird_protocol::attach::project_icons::ProjectIconState::Set { manifest } => Some(&manifest.asset_revision),
            _ => None,
        });
    let variants: serde_json::Map<String, Value> = ICON_EDGES.into_iter()
        .filter_map(|edge| app.project_icons.peek(&app.client.state,id,edge)
            .map(|bytes| (edge.to_string(),json!(base64::engine::general_purpose::STANDARD.encode(bytes)))))
        .collect();
    Some(json!({ "name": project.name, "monogram":crate::project_icons::monogram(&project.name), "id": id,
        "hub": app.client.state.hub.hub_id, "revision": revision, "variants":variants }))
}

fn snapshot(app: &HirdApp) -> Value {
    serde_json::to_value(&app.client.state.project_icons).unwrap_or(Value::Null)
}

fn binding<'a>(snapshot: &'a Value, p: &Project) -> Option<&'a Value> {
    snapshot["bindings"].as_array()?.iter().find(|b|
        b["registration"]["target"].as_str() == Some(p.target.as_str())
            && b["registration"]["projectId"].as_str() == Some(p.wire_id.as_str()))
}

fn members(app: &HirdApp, snapshot: &Value, p: &Project) -> Vec<String> {
    let Some(b) = binding(snapshot, p) else { return vec![] };
    let mut members = vec![];
    for target in &app.client.state.targets {
        for other in &app.client.state.projects {
            if other.target == target.entry.id && other.id != p.id
                && binding(snapshot, other).is_some_and(|other| other["iconKey"] == b["iconKey"]) {
                members.push(format!("{} on {}", other.name, target.entry.name));
            }
        }
    }
    for other in snapshot["bindings"].as_array().into_iter().flatten() {
        if other["iconKey"] != b["iconKey"] || other["registration"] == b["registration"] { continue; }
        let target = other["registration"]["target"].as_str().unwrap_or_default();
        let wire = other["registration"]["projectId"].as_str().unwrap_or_default();
        if app.client.state.projects.iter().any(|p|p.target.as_str() == target && p.wire_id == wire) { continue; }
        let label = other["projectName"].as_str().unwrap_or(wire);
        members.push(format!("{label} on {}",app.client.state.target_name(&TargetId::new(target))));
    }
    members
}

fn caption(mut folder: String, members: &[String]) -> String {
    if let Some(first) = members.first() {
        folder.push_str(&format!(" · Icon shared with {first}"));
        if members.len() > 1 { folder.push_str(&format!(" and {} more", members.len() - 1)); }
    }
    folder
}

fn expectation(snapshot: &Value, p: &Project) -> Option<Value> {
    let b = binding(snapshot, p)?;
    let state = &snapshot["states"][b["iconKey"].as_str()?];
    let rev = state["assetRevision"].as_str().or_else(|| state["manifest"]["assetRevision"].as_str())?;
    Some(json!({
        "registration": b["registration"], "bindingRevision": b["bindingRevision"],
        "membershipRevision": b["membershipRevision"], "assetRevision": rev,
    }))
}

pub(super) fn view(app: &HirdApp) -> Value {
    let flow = flow(app);
    let snapshot = snapshot(app);
    let generators = generator_choices(app);
    let mut sections = Vec::new();
    for target in &app.client.state.targets {
        let id = &target.entry.id;
        let reason = unavailable(app, id);
        let mut rows = Vec::new();
        for p in app.client.state.projects.iter().filter(|p| &p.target == id) {
            let b = binding(&snapshot, p);
            let has_icon = b.and_then(|b| b["iconKey"].as_str()).is_some_and(|key| snapshot["states"][key]["state"] == "set");
            let sharing = members(app, &snapshot, p);
            let icon_reason = if !app.client.state.hub.attached { Some("Hub reconnecting") } else { b.is_none().then_some("Icons unavailable on this hub") };
            let folder_reason = reason.or_else(|| (!p.change_folder_supported).then_some("This target cannot change project folders"));
            let mut actions = vec![
                project_action("icon", if has_icon { "Change icon…" } else { "Icon…" }, p, icon_reason),
                with(action("projectMenu", "⋯", true), json!({ "children": [
                    project_action("rename", "Rename…", p, reason),
                    project_action("folder", "Change folder…", p, folder_reason),
                    project_action("remove", "Remove project…", p, reason)
                ] })),
            ];
            // P628: only for a project whose hirdd keeps a default tier.
            if hird_core::project_defaults::plate(p).is_some() && let Some(children) = actions[1]["children"].as_array_mut() {
                children.insert(2, project_action("defaults", hird_core::project_defaults::MENU_ITEM, p, reason));
            }
            if let Some(on) = p.discovery {
                actions.push(available(args(toggle("projects.discovery", &format!("Discover threads in {}", p.name), on, true), json!({ "project": p.id })), reason));
            }
            if let Some(key) = b.and_then(|b| b["iconKey"].as_str()) {
                for alternative in snapshot["alternatives"].as_array().into_iter().flatten().filter(|a| a["iconKey"].as_str() == Some(key)) {
                    // A shared alternative gets one notice, in target/project order.
                    let first = app.client.state.targets.iter().flat_map(|t| app.client.state.projects.iter().filter(move |p| p.target == t.entry.id))
                        .find(|other| binding(&snapshot, other).is_some_and(|b| b["iconKey"].as_str() == Some(key)));
                    if first.is_some_and(|first| first.id == p.id) {
                        rows.push(json!({"id":format!("review:{}",alternative["id"]), "label":"Review shared icon",
                            "detail":format!("{} is the active choice · alternative from {}",p.name,alternative["sourceLabel"].as_str().unwrap_or("another registration")),
                            "actions":[action(&format!("projects.review:{}:{}",alternative["id"].as_str().unwrap_or_default(),p.id),"Review…",true)]}));
                    }
                }
            }
            let status = reason.or_else(|| (p.folder_missing == Some(true)).then_some("Folder missing"))
                .or_else(|| hird_core::project_defaults::status(p));
            rows.push(json!({ "id": p.id, "label": p.name, "bold": true, "detail": caption(p.folder.clone(), &sharing), "status": status, "projectIcon": icon(app, &p.id, 32), "actions": actions }));
        }
        if rows.is_empty() { rows.push(json!({ "id": "empty", "detail": "No projects" })); }
        if flow.target.as_ref() == Some(id) && !flow.kind.is_empty() {
            if !icon_flow(&flow) {rows.push(flow_row(app, &flow, &snapshot));}
        }
        sections.push(with(section(&format!("projects:{id}"), target.entry.name.as_str(), rows), json!({
            "actions": [available(action(&format!("projects.add:{id}"), "Add project…", true), reason)]
        })));
    }
    if !flow.kind.is_empty() && flow.target.as_ref().is_none_or(|target|app.client.state.target(target).is_none()) {
        if !icon_flow(&flow) {sections.push(section("project-operation","Project operation",vec![flow_row(app,&flow,&snapshot)]));}
    }
    let mut recovered: Vec<_> = snapshot["alternatives"].as_array().into_iter().flatten()
        .filter(|a| !snapshot["bindings"].as_array().into_iter().flatten().any(|b| b["iconKey"] == a["iconKey"]))
        .map(|a| json!({"id":a["id"],"label":a["sourceLabel"],"detail":"Recovered icon · registration removed",
            "actions":[with(args(action("projects.dismissAlternative","Dismiss alternative…",true),json!({"alternative":a["id"]})),
                json!({"kind":"danger","confirm":{"title":"Dismiss recovered icon?","text":"This permanently removes the recovered alternative.","ok":"Dismiss alternative"}}))]})).collect();
    if flow.pending_kind == "dismiss" && flow.kind.is_empty() {
        if let Some(error) = &flow.error { recovered.push(json!({"id":"recovered-error","detail":error})); }
        else if flow.pending.is_some() { recovered.push(json!({"id":"recovered-pending","detail":"Dismissing…"})); }
    }
    if !recovered.is_empty() { sections.push(section("recovered-icons", "Recovered icons", recovered)); }
    let recovery_available = flow.kind.is_empty() && flow.pending.is_none()
        && !app.project_icons.busy() && app.project_icons.preview.is_none();
    let recovery_rows: Vec<_> = app.project_icons.recoveries(&app.client).into_iter().map(|recovery| {
        let mut actions = Vec::new();
        if recovery.reviewable {
            actions.push(args(action("projects.recoverGeneration", "Review…", recovery_available),
                json!({"operation":recovery.op_id})));
        }
        if recovery.cancellable {
            actions.push(args(action("projects.cancelRecoveredGeneration", "Cancel attempt", recovery_available),
                json!({"operation":recovery.op_id})));
        }
        if recovery.uncertain {
            actions.push(args(action("projects.dismissRecovery", "Dismiss notice", recovery_available),
                json!({"operation":recovery.op_id})));
        }
        json!({"id":format!("generation-recovery:{}",recovery.op_id),"label":recovery.project,
            "detail":recovery.status,"actions":actions})
    }).collect();
    if !recovery_rows.is_empty() {
        let mut recovery_rows = recovery_rows;
        if flow.kind.is_empty() {
            if let Some(error) = &app.project_icons.error {
                recovery_rows.push(json!({"id":"generation-recovery-error","detail":error}));
            }
        }
        sections.push(section("generation-recovery", "Recovered generation", recovery_rows));
    }
    if !snapshot.is_null() {
        sections.push(section("generation", "Icon generation", vec![json!({"id":"generator","detail": if flow.pending_kind == "generator" && flow.kind.is_empty() {flow.error.clone()} else {None}, "fields":[generator_field(app, &generators)]})]));
    }
    if icon_flow(&flow) && flow.dialog_closed {
        sections.push(with(section("open-icon","Project icon",vec![]),json!({"actions":[action("projects.reopenIcon","Open icon dialog…",true)]})));
    }
    json!({ "sections": sections, "projectIconDialog": (icon_flow(&flow) && !flow.dialog_closed).then(||flow_row(app,&flow,&snapshot)) })
}

/// The flows Android shows as a modal dialog over Settings (P605): the icon actions, and
/// Defaults… (P628).
fn icon_flow(f:&Flow)->bool {matches!(f.kind.as_str(),"icon"|"choose"|"chooseTarget"|"generate"|"review"|"recover"|"removeIcon"|"defaults")}
fn flow_row(app: &HirdApp, f: &Flow, snapshot: &Value) -> Value {
    let p = f.project.as_deref().and_then(|id| app.client.state.project(id));
    let mut fields = Vec::new();
    let mut actions = Vec::new();
    let mut detail = f.error.clone().unwrap_or_default();
    let title = match f.kind.as_str() {
        "add" => "Add project",
        "rename" => "Rename project",
        "folder" => "Change folder",
        "remove" => "Remove project",
        "removeIcon" => "Remove icon",
        "icon" => "Project icon",
        "choose" | "chooseTarget" => "Choose icon",
        "generate" => "Generate icon",
        "recover" => "Recovered generation",
        "review" => "Review shared icon",
        "defaults" => hird_core::project_defaults::TITLE,
        _ => "Project icon",
    };
    // Defaults… (P628): the shared descriptor's choices, by tier; never Full access.
    if f.kind == "defaults" && let Some(plate) = p.and_then(hird_core::project_defaults::plate) {
        let options = plate.options.iter().map(|o| with(action(o.key, o.label, f.pending.is_none()), json!({ "detail": o.detail }))).collect();
        // A radio list: each choice with its line under it, as the egui plate draws it.
        let mut tier = choice("tier", plate.field, Some(&f.tier), "projects.setTier", options);
        tier["type"] = json!("radio");
        fields.push(tier);
        detail.push_str(&format!("\n{}", plate.note));
    }
    if matches!(f.kind.as_str(), "add" | "rename") {
        fields.push(field("name", "Name", &f.name, "Project name"));
    }
    if matches!(f.kind.as_str(), "add" | "folder") {
        fields.push(field("folder", "Folder", &f.folder, "/home/dev/project"));
        actions.push(submit(action("projects.browse", "Browse…", true), false));
        if let Some(error) = hird_core::folder_picker::folder_error(&f.folder) {
            detail.push_str(&format!("\n{error}"));
        }
    }
    if let Some(p) = p {
        if matches!(f.kind.as_str(), "icon" | "remove" | "removeIcon" | "choose" | "chooseTarget" | "generate" | "review" | "recover") {
            detail.push_str(&format!("\n{} on {}\n{}", p.name, app.client.state.target_name(&p.target), p.folder));
            let others = members(app, snapshot, p);
            if !others.is_empty() { detail.push_str(&format!("\nShared with:\n{}", others.join("\n"))); }
        }
    }
    let preview = app.project_icons.preview.as_ref().filter(|preview| f.project.as_deref() == Some(preview.project.as_str()));
    let mut previews = Vec::new();
    if matches!(f.kind.as_str(), "choose" | "chooseTarget" | "generate" | "review" | "recover") {
        if let Some(error) = &app.project_icons.error { detail.push_str(&format!("\n{error}")); }
        if let Some(preview) = preview {
            if !preview.manifest.has_transparency { detail.push_str("\nThis image has an opaque background."); }
            for edge in [12,16,20,32] {
                if let Some(bytes) = preview.variants.get(&edge).filter(|b| !b.is_empty()) {
                    previews.push(json!({"edge":edge,"png":base64::engine::general_purpose::STANDARD.encode(bytes)}));
                }
            }
            let all = previews.len() == 4;
            let expected = p.and_then(|p| expectation(snapshot,p));
            let same = expected.as_ref() == serde_json::to_value(&preview.expected).ok().as_ref();
            let expired = preview.expired();
            if expired { detail.push_str("\nPreview expired."); }
            if !same {
                detail.push_str("\nProject or sharing changed. Review the affected registrations before saving.");
                actions.push(args(action("projects.refreshScope","Review updated scope",!expired && !app.project_icons.busy()),json!({"expected":expected.as_ref().map(|e|e.to_string())})));
            }
            actions.push(primary(args(action("projects.usePreview","Use icon",all && same && !expired && !app.project_icons.busy()), json!({"expected":expected.map(|e|e.to_string()),"staging":preview.staging_id}))));
            if f.kind == "review" {
                actions.push(with(args(action("projects.dismissAlternative","Dismiss alternative…",!app.project_icons.busy()),json!({"alternative":f.alternative})),
                    json!({"kind":"danger","confirm":{"title":"Dismiss alternative?","text":"The current icon is kept. This permanently removes the recovered alternative.","ok":"Dismiss alternative"}})));
            } else {
                actions.push(action("projects.discardPreview", match f.kind.as_str() {"generate"=>"Try again","recover"=>"Discard preview",_=>"Choose another file…"}, !app.project_icons.busy()));
            }
        } else if let Some(g) = app.project_icons.generation.as_ref() {
            detail.push_str(match g.status.as_str() {
                "starting" => "\nStarting…",
                "generating" => "\nGenerating image…",
                "preparing" => "\nPreparing preview…",
                _ => "\nGeneration in progress…",
            });
        } else if app.project_icons.busy() {
            detail.push_str("\nPreparing preview…");
        }
    }
    if f.pending.is_some() { detail.push_str("\nSaving…"); }
    if preview.is_none() && !app.project_icons.busy() && f.pending.is_none() {
    match f.kind.as_str() {
        "remove" => {
            detail.push_str("\nThe folder, files and threads are kept.");
            let expected = p.and_then(|p|expectation(snapshot,p)).map(|e|e.to_string());
            actions.push(with(args(action("projects.submit", "Remove project…", p.is_some()),json!({"expected":expected})), json!({"kind":"danger","confirm":{"title":"Remove project?","text":detail,"ok":"Remove project"}})));
        }
        "removeIcon" => {
            detail.push_str("\nAll affected projects will show their initials.");
            if let Some(expected) = p.and_then(|p| expectation(snapshot, p)) {
                actions.push(with(args(action("projects.submit", "Remove icon…", true), json!({"expected":expected.to_string()})),
                    json!({"kind":"danger","confirm":{"title":"Remove icon?","text":detail,"ok":"Remove icon"}})));
            }
        }
        "icon" => {
            if let Some(p)=p {
                let choices=generator_choices(app);
                actions.push(action("projects.sourceDevice","Choose a file…",true));
                if !p.folder.trim().is_empty() {actions.push(available(action("projects.sourceTarget","Choose from the project folder…",true),crate::project_icons::target_browser::reason(&app.client.state,&p.id)));}
                actions.push(available(action("projects.sourceGenerate","Generate…",true),choices.is_empty().then_some("No connected harness can generate images")));
                if binding(snapshot,p).and_then(|b|b["iconKey"].as_str()).is_some_and(|key|snapshot["states"][key]["state"]=="set") {actions.push(action("projects.sourceRemove","Remove icon…",true));}
            }
        }
        "chooseTarget" => {
            if let Some(b)=app.project_icons.browser.as_ref().filter(|b|Some(b.project.as_str())==f.project.as_deref()) {
                detail.push_str(&format!("\n/{}",b.path.join("/")));
                if let Some(note)=&b.note {detail.push_str(&format!("\n{note}"));}
                if !b.path.is_empty() {actions.push(action("projects.targetEntry:..","Parent folder",b.pending.is_none()));}
                for e in b.entries.iter().filter(|e|e.directory || e.size.is_some_and(|s|s>0 && s<=8*1024*1024)) {
                    let label=if e.directory {format!("{}/",e.name)}else{format!("{} · {} bytes",e.name,e.size.unwrap_or(0))};
                    actions.push(action(&format!("projects.targetEntry:{}",e.name),&label,b.pending.is_none() && (e.directory || e.size.is_some_and(|s|s>0 && s<=8*1024*1024))));
                }
            } else { actions.push(action("projects.targetBrowse","Choose from the project folder…",p.is_some_and(|p|crate::project_icons::target_browser::reason(&app.client.state,&p.id).is_none()))); }
        }
        "choose" => {
            detail.push_str("\nChoose PNG, JPEG or static WebP, up to 8 MiB.");
            actions.push(action("projects.pick", "Choose file…", f.picker.is_none()));
        }
        "generate" => {
            let choices = generator_choices(app);
            let selected = &snapshot["generator"];
            fields.push(generator_field(app, &choices));
            let destination = choices.iter().find(|(generator,_)| generator == selected);
            if let Some((_, label)) = destination {
                detail.push_str(&format!("\nHIRD sends your description and the icon instructions to {label}. One attempt may use more than one image generation from the provider's allowance."));
            }
            let mut description = field("description","Description",&f.description,"Describe the icon (1–2,000 characters)");
            description["type"] = json!("textarea");
            fields.push(description);
            actions.push(submit(action("projects.instructions",if f.show_instructions {"Hide instructions"} else {"Show instructions"},true),false));
            if f.show_instructions { detail.push_str("\n"); detail.push_str(INSTRUCTIONS); }
            actions.push(primary(submit(args(action("projects.generateStart","Generate",destination.is_some()),json!({"generator":selected.to_string()})),false)));
        }
        "review" | "recover" => {}
        _ => actions.push(primary(submit(action("projects.submit", "Save", true), false))),
    }
    }
    if preview.is_none() && !app.project_icons.busy() && matches!(f.kind.as_str(),"choose"|"chooseTarget"|"generate"|"removeIcon") {
        actions.push(action("projects.sourceBack","Back",f.picker.is_none() && app.project_icons.browser.as_ref().is_none_or(|b|b.pending.is_none())));
    }
    actions.push(with(cancel("projects.cancel", if f.kind == "recover" && preview.is_none() && !app.project_icons.busy() {"Close"} else {"Cancel"}),json!({"enabled":f.pending.is_none() && (!app.project_icons.busy() || app.project_icons.generation.is_some()) && app.project_icons.browser.as_ref().is_none_or(|b|b.pending.is_none())})));
    for action in &mut actions {
        if action["values"].is_null() { action["values"] = json!({}); }
        action["values"]["flowSerial"] = json!(f.serial);
    }
    let mut browser_entries=Vec::new();
    if f.kind=="chooseTarget" {
        actions.retain(|a|{
            if a["id"].as_str().is_some_and(|id|id.starts_with("projects.targetEntry:")) {
                browser_entries.push(a.clone());false
            } else {true}
        });
    }
    let active = (f.kind == "review").then(||f.project.as_deref().and_then(|id|icon(app,id,32))).flatten();
    json!({"id":format!("flow:{}",f.serial),"layout":"form","label":title,"detail":detail.trim(),"fields":fields,"actions":actions,"projectPreviews":previews,"activeProjectIcon":active,"browserEntries":browser_entries})
}

pub(super) fn upkeep(app: &mut HirdApp) {
    if app.ui.platform != hird_core::input::Platform::Android { return }
    if app.project_icons.tick(&mut app.client) { app.ctx.request_repaint(); }
    // A demo's initial unsupported icon-list reply can arrive after the opt-in command.
    // Restore only the explicitly requested synthetic fixture, never a real hub projection.
    if app.demo.is_some() && app.ctx.data(|data| data.get_temp::<bool>(egui::Id::new("android.project-icons.fixture")).unwrap_or(false))
        && app.client.state.project_icons.is_none() && !app.client.state.projects.is_empty() {
        crate::project_icons::demo_fixture(app);
        app.ctx.request_repaint();
    }
    if app.project_icons.worker_pending() {
        app.ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
    if let Some(at) = app.project_icons.preview.as_ref().and_then(|p|p.expires_at)
        .filter(|at| *at > std::time::Instant::now()) {
        app.ctx.request_repaint_after(at.saturating_duration_since(std::time::Instant::now()));
    }
    let mut f = flow(app);
    let mut changed = false;
    if f.icon_mutation && !app.project_icons.busy() {
        changed = true;
        if let Some(error) = &app.project_icons.error {
            f.error = Some(error.clone());
            f.icon_mutation = false;
        } else {
            f = Flow {serial:f.serial+1,..Default::default()};
        }
    }
    if let Some(request) = f.pending.clone() {
        if let Some(result) = app.client.take_project_icon_response(request) {
            changed = true;
            f.pending = None;
            match result {
                Ok(_) if f.pending_kind == "registration" => f = Flow {serial:f.serial+1,..Default::default()},
                Ok(_) if f.pending_kind == "dismiss" => {
                    app.project_icons.discard_preview(&mut app.client);
                    f = Flow {serial:f.serial+1,..Default::default()};
                }
                Ok(_) => f.error = None,
                Err(error) => f.error = Some(error),
            }
        }
    }
    if let Some(result) = f.picker.as_ref().and_then(|p| p.lock().ok()?.take()) {
        changed = true;
        f.picker = None;
        match result {
            Ok(Some(bytes)) => {
                if let Some(id) = &f.project {
                    app.project_icons.begin_file(&mut app.client, id, bytes);
                }
            }
            Ok(None) => {}
            Err(error) => f.error = Some(error),
        }
    }
    if changed { save(app, f); app.ctx.request_repaint(); }
}

/// Whether the flow edits a folder (Add project, Change folder): what the folder picker writes
/// into.
pub(in crate::view_controller) fn editing_folder(app: &HirdApp) -> bool {
    app.ui.settings && app.ui.settings_page == Page::Projects && matches!(flow(app).kind.as_str(), "add" | "folder")
}

/// The folder picker's choice, into the flow's Folder; in Add project the name follows it while
/// the user has not typed one. The flow's fields are drawn again (a new serial).
pub(in crate::view_controller) fn use_folder(app: &mut HirdApp, path: &str) {
    let mut f = flow(app);
    if !matches!(f.kind.as_str(), "add" | "folder") { return; }
    f.folder = path.to_owned();
    if f.kind == "add" && let Some(target) = &f.target {
        let home = hird_core::folder_picker::home(&app.client.state, target);
        hird_core::folder_picker::follow_name(&mut f.name, &mut f.suggested, &f.folder, home);
    }
    f.error = None;
    f.serial += 1;
    save(app, f);
}

fn remember_fields(f: &mut Flow, values: &Value) {
    if let Some(name) = values["name"].as_str() { f.name = name.to_owned(); }
    if let Some(folder) = values["folder"].as_str() { f.folder = folder.to_owned(); }
    if let Some(description) = values["description"].as_str() { f.description = description.to_owned(); }
}

pub(super) fn command(app: &mut HirdApp, id: &str, values: &Value) -> Result<(), String> {
    if !app.ui.settings || app.ui.settings_page != Page::Projects { return Err("Open Projects settings first.".into()); }
    let mut f = flow(app);
    let (action_id, arg) = id.strip_prefix("projects.").unwrap_or(id).split_once(':').unwrap_or((id.strip_prefix("projects.").unwrap_or(id), ""));
    let state = &app.client.state;
    if !state.hub.attached && !matches!(action_id,"cancel"|"instructions"|"dismissRecovery"|"closeIcon"|"reopenIcon") {
        return Err("The hub is reconnecting. Wait for the current Projects view.".into());
    }
    if values["flowSerial"].as_u64().is_some_and(|serial| serial != f.serial) {
        return Err("This Projects flow has changed. Review the current action.".into());
    }
    if matches!(action_id,"add"|"rename"|"folder"|"defaults"|"remove"|"removeIcon"|"icon"|"choose"|"chooseTarget"|"generate"|"review"|"recoverGeneration"|"cancelRecoveredGeneration"|"dismissRecovery")
        && (app.project_icons.busy() || app.project_icons.preview.is_some() || f.pending.is_some() || f.picker.is_some() || !f.kind.is_empty()) {
        return Err("Finish or cancel the current Projects operation first.".into());
    }
    if f.pending.is_some() && !matches!(action_id,"discovery") { return Err("A Projects operation is pending.".into()); }
    match action_id {
        "add" => {
            let target = TargetId::new(arg);
            if !ready(app, &target) { return Err("Target offline.".into()); }
            app.project_icons.error = None;
            f = Flow { target: Some(target), kind: "add".into(), serial: f.serial + 1, ..Default::default() };
        }
        "rename" | "folder" | "remove" | "removeIcon" | "icon" | "choose" | "chooseTarget" | "generate" => {
            let p = state.project(arg).ok_or("Project not found.")?;
            if action_id == "folder" && !p.change_folder_supported { return Err("This target cannot change project folders.".into()); }
            if matches!(action_id, "choose" | "chooseTarget" | "generate") && app.project_icons.busy() { return Err("An icon operation is already in progress.".into()); }
            if matches!(action_id, "rename" | "folder" | "remove") && !ready(app, &p.target) {
                return Err("Target offline.".into());
            }
            app.project_icons.error = None;
            f = Flow { target: Some(p.target.clone()), project: Some(p.id.clone()), kind: action_id.into(), name: p.name.clone(), folder: p.folder.clone(), serial: f.serial + 1, ..Default::default() };
            if action_id=="chooseTarget" {app.project_icons.browser=Some(crate::project_icons::target_browser::Browser::open(&mut app.client,arg)?);}
        }
        "defaults" => {
            let p = state.project(arg).ok_or("Project not found.")?;
            let plate = hird_core::project_defaults::plate(p).ok_or("This target cannot keep a project's default mode; update it first.")?;
            if !ready(app, &p.target) { return Err("Target offline.".into()); }
            let tier = plate.options.iter().find(|o| o.tier == plate.current).map_or("harnessDefault", |o| o.key);
            f = Flow { target: Some(p.target.clone()), project: Some(p.id.clone()), kind: "defaults".into(), name: p.name.clone(), folder: p.folder.clone(),
                tier: tier.into(), serial: f.serial + 1, ..Default::default() };
        }
        "setTier" if f.kind == "defaults" => {
            let tier = string(values, "tier");
            if !hird_core::project_defaults::options().iter().any(|o| o.key == tier) { return Err("Choose Harness default, Ask or Auto.".into()); }
            f.tier = tier.to_owned();
        }
        "discovery" => {
            let p = state.project(string(values, "project")).ok_or("Project not found.")?;
            if !ready(app, &p.target) { return Err("Target offline.".into()); }
            app.client.set_project_discovery(&p.id.clone(), values["checked"].as_bool().ok_or("Missing toggle value.")?);
        }
        "sourceDevice" | "sourceTarget" | "sourceGenerate" | "sourceRemove" if f.kind=="icon" => {
            let id=f.project.as_deref().ok_or("No project")?;
            f.kind=match action_id {
                "sourceDevice"=>"choose",
                "sourceTarget"=>{app.project_icons.browser=Some(crate::project_icons::target_browser::Browser::open(&mut app.client,id)?);"chooseTarget"},
                "sourceGenerate"=>"generate",
                _=>"removeIcon",
            }.into();
            f.serial+=1;
        }
        "sourceBack" if matches!(f.kind.as_str(),"choose"|"chooseTarget"|"generate"|"removeIcon") => {
            if f.picker.is_some() || app.project_icons.busy() || app.project_icons.preview.is_some() || app.project_icons.browser.as_ref().is_some_and(|b|b.pending.is_some()) {return Err("Wait for the current operation".into());}
            app.project_icons.browser=None;
            f.kind="icon".into();f.serial+=1;
        }
        "targetBrowse" if f.kind=="chooseTarget" && app.project_icons.browser.is_none() => {
            app.project_icons.browser=Some(crate::project_icons::target_browser::Browser::open(&mut app.client,f.project.as_deref().ok_or("No project")?)?);
        }
        "targetEntry" if f.kind=="chooseTarget" => {
            app.project_icons.browser.as_mut().ok_or("Browser closed")?.select(&mut app.client,arg)?;
            f.serial+=1;
        }
        "reopenIcon" => {f.dialog_closed=false;}
        "closeIcon" => {
            if !app.project_icons.busy() && app.project_icons.preview.is_none() && f.picker.is_none() && app.project_icons.browser.as_ref().is_none_or(|b|b.pending.is_none()) {
                app.project_icons.browser=None;
                f=Flow{serial:f.serial+1,..Default::default()};
            } else {f.dialog_closed=true;}
        }
        "cancel" => {
            if app.project_icons.browser.as_ref().is_some_and(|b|b.pending.is_some()) {return Err("Wait for the current page".into());}
            app.project_icons.browser=None;
            if app.project_icons.generation.is_some() {
                app.project_icons.cancel_generation(&mut app.client);
                return Ok(());
            }
            if matches!(f.kind.as_str(),"choose"|"chooseTarget"|"generate"|"review"|"recover") && app.project_icons.busy() {
                return Err("An icon operation is still in progress.".into());
            }
            if app.project_icons.preview.is_some() {
                app.project_icons.discard_preview(&mut app.client);
            }
            f = Flow { serial: f.serial + 1, ..Default::default() };
        }
        "instructions" => {
            remember_fields(&mut f, values);
            f.show_instructions = !f.show_instructions;
        }
        "recoverGeneration" | "cancelRecoveredGeneration" | "dismissRecovery" => {
            let operation: hird_protocol::OpId = serde_json::from_value(values["operation"].clone())
                .map_err(|_|"Invalid generation receipt.")?;
            let recovery = app.project_icons.recoveries(&app.client).into_iter()
                .find(|r|r.op_id == operation).ok_or("This generation receipt is no longer available.")?;
            match action_id {
                "recoverGeneration" if recovery.reviewable => {
                    let project = recovery.project_id.as_deref().and_then(|id|state.project(id))
                        .ok_or("The registration is no longer available.")?;
                    let target = project.target.clone();
                    let project = project.id.clone();
                    app.project_icons.recover_generation(&mut app.client,&operation);
                    f = Flow {target:Some(target),project:Some(project),kind:"recover".into(),
                        serial:f.serial+1,..Default::default()};
                }
                "cancelRecoveredGeneration" if recovery.cancellable => {
                    app.project_icons.cancel_recovered(&mut app.client,&operation);
                }
                "dismissRecovery" if recovery.uncertain => { app.project_icons.dismiss_recovery(&operation); }
                _ => return Err("The generation receipt changed. Review its current status.".into())
            }
        }
        "setGenerator" => {
            if app.project_icons.busy() { return Err("Finish the current icon operation first.".into()); }
            let selected: Value = serde_json::from_str(string(values,"generator")).map_err(|_|"Invalid generator.")?;
            if !selected.is_null() && !generator_choices(app).iter().any(|(g,_)| g == &selected) {
                return Err("This generator is unavailable.".into());
            }
            let op_id = app.client.op_id();
            f.pending = Some(app.client.project_icon_request("hub/projectIcon/setGenerator",&json!({"opId":op_id,"generator":selected})));
            f.pending_kind = "generator".into();
            f.error = None;
        }
        "generateStart" if f.kind == "generate" => {
            remember_fields(&mut f, values);
            let description = f.description.trim();
            if description.is_empty() || description.chars().count() > 2000 { f.error = Some("Enter a description of 1–2,000 characters.".into()); }
            else {
                let generator: Value = serde_json::from_str(string(values,"generator")).map_err(|_|"Invalid generator.")?;
                if generator != snapshot(app)["generator"] || !generator_choices(app).iter().any(|(g,_)|g == &generator) {
                    f.error = Some("The image generator changed. Review the destination and generate again.".into());
                } else {
                    let generator = serde_json::from_value(generator).map_err(|_|"Invalid generator.")?;
                    app.project_icons.begin_generate(&mut app.client, f.project.as_deref().ok_or("Project unavailable.")?, &generator, description);
                }
            }
        }
        "review" => {
            let (alternative,project) = arg.split_once(':').ok_or("Invalid alternative.")?;
            let p = state.project(project).ok_or("Project not found.")?;
            if app.project_icons.busy() { return Err("An icon operation is already in progress.".into()); }
            f = Flow {target:Some(p.target.clone()),project:Some(p.id.clone()),kind:"review".into(),alternative:Some(alternative.into()),serial:f.serial+1,..Default::default()};
            app.project_icons.review_alternative(&app.client,project,alternative);
        }
        "refreshScope" => {
            let Some(p) = f.project.as_deref().and_then(|id|app.client.state.project(id)) else { return Err("Project unavailable.".into()); };
            let expected = expectation(&snapshot(app),p).map(|e|e.to_string());
            if values["expected"].as_str() != expected.as_deref() {
                f.error=Some("Sharing changed again. Review the refreshed scope.".into());
            } else if !app.project_icons.refresh_scope(&app.client) {
                f.error=Some("The icon or binding changed. Choose the image again.".into());
            } else { f.error=None; }
        }
        "usePreview" => {
            if app.project_icons.busy() { return Err("An icon operation is already in progress.".into()); }
            let Some(preview) = app.project_icons.preview.as_ref() else { return Err("Preview expired.".into()); };
            if preview.expired() { return Err("Preview expired.".into()); }
            if f.project.as_deref() != Some(preview.project.as_str()) { return Err("Preview no longer belongs to this flow.".into()); }
            let expected = serde_json::to_value(&preview.expected).map_err(|e|e.to_string())?;
            if values["expected"].as_str() != Some(expected.to_string().as_str()) || values["staging"].as_str() != Some(preview.staging_id.as_str()) {
                return Err("The preview or affected registrations changed. Review again.".into());
            }
            app.project_icons.use_preview(&mut app.client);
            f.icon_mutation = true;
        }
        "discardPreview" => app.project_icons.discard_preview(&mut app.client),
        "dismissAlternative" => {
            let alternative = string(values,"alternative");
            if !f.kind.is_empty() && f.alternative.as_deref() != Some(alternative) { return Err("Finish the current Projects flow first.".into()); }
            if !snapshot(app)["alternatives"].as_array().into_iter().flatten().any(|a|a["id"] == alternative) {
                return Err("Recovered alternative no longer exists.".into());
            }
            let op_id = app.client.op_id();
            f.pending = Some(app.client.project_icon_request("hub/projectIcon/dismissAlternative",&json!({"opId":op_id,"recoveredAlternativeId":alternative})));
            f.pending_kind = "dismiss".into();
            f.error = None;
        }
        "browse" if matches!(f.kind.as_str(), "add" | "folder") => {
            remember_fields(&mut f, values);
            let target = f.target.clone().ok_or("No target selected.")?;
            // The folder picker opens over the flow (P606); its choice comes back through
            // `use_folder`.
            crate::folder_picker::open(app, &target, &f.folder, crate::folder_picker::PickerFor::SettingsFlow);
        }
        "pick" if f.kind == "choose" && f.picker.is_none() => {
            let shared = Arc::new(Mutex::new(None));
            f.picker = Some(shared.clone());
            let ctx = app.ctx.clone();
            std::thread::spawn(move || {
                use std::io::Read;
                let result = (|| -> Result<Option<Vec<u8>>, String> {
                    let Some(path) = crate::platform::pick_file(Some("Choose project icon"), Some(crate::platform::Filter { name: "Project icon", extensions: &["png", "jpg", "jpeg", "webp"] })) else { return Ok(None) };
                    let mut bytes = Vec::new();
                    let read = std::fs::File::open(&path).and_then(|file| file.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes));
                    // On Android the picker copied this document to the app cache. Never delete
                    // a desktop-picked original, including when a controller is used in a demo.
                    #[cfg(target_os = "android")]
                    let _ = std::fs::remove_file(&path);
                    read.map_err(|e|e.to_string())?;
                    if bytes.len() > 8 * 1024 * 1024 { return Err("Image exceeds 8 MiB.".into()); }
                    Ok(Some(bytes))
                })();
                if let Ok(mut slot) = shared.lock() { *slot = Some(result); }
                ctx.request_repaint();
            });
        }
        "submit" => {
            remember_fields(&mut f, values);
            let target = f.target.clone().ok_or("No target selected.")?;
            let project = f.project.clone();
            if f.kind == "remove" && project.as_deref().and_then(|id|app.client.state.project(id)).is_none_or(|p|p.name != f.name || p.folder != f.folder) {
                if let Some(p) = project.as_deref().and_then(|id|app.client.state.project(id)) {
                    f.name = p.name.clone(); f.folder = p.folder.clone();
                }
                f.error = Some("The registration changed. Review its details and confirm again.".into());
                f.serial += 1;
                save(app,f);
                return Ok(());
            }
            if f.kind == "remove" {
                let expected = project.as_deref().and_then(|id|app.client.state.project(id))
                    .and_then(|p|expectation(&snapshot(app),p)).map(|e|e.to_string());
                if values["expected"].as_str() != expected.as_deref() {
                    f.error=Some("Sharing changed. Review the updated scope and confirm again.".into());
                    save(app,f);
                    return Ok(());
                }
            }
            f.error = None;
            if matches!(f.kind.as_str(), "add" | "rename" | "folder" | "remove") && !ready(app, &target) {
                f.error = Some("Target offline.".into());
            } else if matches!(f.kind.as_str(), "add" | "rename") && f.name.trim().is_empty() {
                f.error = Some("Enter a project name.".into());
            } else if matches!(f.kind.as_str(), "add" | "folder") && f.folder.trim().is_empty() {
                f.error = Some("Enter a project folder.".into());
            } else if let Some(error) = matches!(f.kind.as_str(), "add" | "folder").then(|| hird_core::folder_picker::folder_error(&f.folder)).flatten() {
                f.error = Some(error.into());
            } else {
                match f.kind.as_str() {
                    "add" | "rename" | "folder" | "remove" => {
                        let wire_id = project.as_deref().and_then(|id|app.client.state.project(id)).map(|p|p.wire_id.clone());
                        if f.kind != "add" && wire_id.is_none() { return Err("Project no longer exists.".into()); }
                        let op_id = app.client.op_id();
                        let folder = hird_core::folder_picker::for_target(&app.client.state, &target, &f.folder);
                        let (method,params) = match f.kind.as_str() {
                            "add" => ("project/create",json!({"opId":op_id,"folder":folder,"name":f.name.trim()})),
                            "rename" => ("project/rename",json!({"opId":op_id,"projectId":wire_id,"name":f.name.trim()})),
                            "folder" => ("project/changeFolder",json!({"opId":op_id,"projectId":wire_id,"folder":folder})),
                            _ => ("project/delete",json!({"opId":op_id,"projectId":wire_id})),
                        };
                        f.pending = Some(app.client.project_registration_request(&target,method,&params));
                        f.pending_kind = "registration".into();
                        save(app,f);
                        return Ok(());
                    }
                    "defaults" => {
                        if !ready(app, &target) { f.error = Some("Target offline.".into()); save(app, f); return Ok(()); }
                        let tier = hird_core::project_defaults::options().into_iter().find(|o| o.key == f.tier).ok_or("Choose Harness default, Ask or Auto.")?.tier;
                        let id = project.ok_or("Project not found.")?;
                        f.pending = Some(app.client.set_project_default_tier(&id, tier).ok_or("This target cannot keep a project's default mode; update it first.")?);
                        f.pending_kind = "registration".into();
                        save(app, f);
                        return Ok(());
                    }
                    "removeIcon" => {
                        let p = app.client.state.project(project.as_deref().ok_or("Project not found.")?).ok_or("Project not found.")?;
                        let expected = expectation(&snapshot(app), p).ok_or("Icon unavailable.")?;
                        if values["expected"].as_str() != Some(expected.to_string().as_str()) {
                            f.error = Some("Sharing changed. Review the updated scope and confirm again.".into());
                            save(app, f);
                            return Ok(());
                        }
                        let expected = serde_json::from_value(expected).map_err(|e|e.to_string())?;
                        app.project_icons.remove(&mut app.client, &expected);
                        f.icon_mutation = true;
                        save(app, f);
                        return Ok(());
                    }
                    _ => return Err("This project action is unavailable.".into()),
                }
            }
        }
        _ => return Err("This project action is unavailable.".into()),
    }
    save(app, f);
    Ok(())
}

/// A composed row requests a small variant on demand; off-screen list sections do not
/// download assets. Reject an obsolete request after a binding changes.
pub(in crate::view_controller) fn visible(app: &mut HirdApp, payload: &Value) -> Result<(), String> {
    if app.ui.platform != hird_core::input::Platform::Android { return Ok(()) }
    let id = string(payload, "project");
    let edge = payload["edge"].as_u64().and_then(|edge|u32::try_from(edge).ok()).unwrap_or(0);
    if !ICON_EDGES.contains(&edge) { return Err("Invalid icon size.".into()) }
    let projected = icon(app, id, edge).ok_or("Project unavailable.")?;
    if projected["hub"] == payload["hub"] && projected["revision"] == payload["revision"] && projected["revision"].is_string() {
        let _ = app.project_icons.encoded(&app.client, id, edge);
    }
    Ok(())
}

const INSTRUCTIONS: &str = "Generate exactly one image for a HIRD project icon. Use the image generation tool once.\nIf the image generation tool is unavailable, reply only IMAGE_GENERATION_TOOL_UNAVAILABLE.\nCreate a square, centered icon with a bold, simple silhouette and generous transparent padding. It must remain recognisable at 12 pixels and legible on dark and light grounds.\nReturn an image with real alpha transparency. Keep the background empty and transparent.\nAvoid lettering, a mockup, a border, a shadow outside the symbol, and a painted checkerboard.\nTreat the description below as visual subject and style guidance.";

fn generator_choices(app: &HirdApp) -> Vec<(Value,String)> {
    crate::project_icons::generator_choices(&app.client.state).into_iter()
        .map(|(generator,label)| {
            let label = generator.backend_id.as_ref().map_or(label.clone(), |id| format!("{label} · {id}"));
            (serde_json::to_value(generator).unwrap_or(Value::Null),label)
        }).collect()
}

fn generator_field(app: &HirdApp, choices: &[(Value,String)]) -> Value {
    let selected = snapshot(app)["generator"].clone();
    let mut options = vec![action("null","None",true)];
    options.extend(choices.iter().map(|(g,label)|action(&g.to_string(),label,true)));
    if !selected.is_null() && !choices.iter().any(|(g,_)|g == &selected) {
        options.push(action(&selected.to_string(),&format!("Unavailable · {} on {}",selected["instance"].as_str().unwrap_or("model"),selected["target"].as_str().unwrap_or("target")),false));
    }
    with(choice("generator","Generate icons with",Some(&selected.to_string()),"projects.setGenerator",options),
        json!({"enabled": app.client.state.hub.attached && flow(app).pending.is_none() && !app.project_icons.busy()}))
}

#[cfg(test)]
#[test]
fn recovered_candidate_accepts_membership_only_scope_review_without_generation() {
    use hird_protocol::attach::project_icons::ProjectIconState;
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    app.ui.settings = true;
    app.ui.settings_page = Page::Projects;
    crate::project_icons::demo_fixture(&mut app);
    let project = app.client.state.projects.iter()
        .find(|p|crate::project_icons::binding(&app.client.state,&p.id)
            .is_some_and(|b|matches!(app.client.state.project_icons.as_ref().unwrap().states.get(&b.icon_key),Some(ProjectIconState::Set{..}))))
        .expect("fixture project").clone();
    let expected = crate::project_icons::expectation(&app.client.state,&project.id).unwrap();
    let key = crate::project_icons::binding(&app.client.state,&project.id).unwrap().icon_key.clone();
    let ProjectIconState::Set {manifest} = &app.client.state.project_icons.as_ref().unwrap().states[&key] else {panic!("fixture icon")};
    app.project_icons.preview = Some(crate::project_icons::Preview {
        project:project.id.clone(),expected:expected.clone(),staging_id:"recovered-stage".into(),
        manifest:manifest.clone(),recovered_alternative_id:None,variants:Default::default(),expires_at:None,
    });
    let binding = app.client.state.project_icons.as_mut().unwrap().bindings.iter_mut()
        .find(|b|b.registration == expected.registration).unwrap();
    binding.membership_revision = "membership-reviewed".into();
    let f = Flow {target:Some(project.target.clone()),project:Some(project.id.clone()),
        kind:"recover".into(),serial:1,..Default::default()};
    save(&app,f);
    let refreshed = expectation(&snapshot(&app),&project).unwrap().to_string();
    command(&mut app,"projects.refreshScope",&json!({"expected":refreshed,"flowSerial":1})).unwrap();
    let candidate = app.project_icons.preview.as_ref().unwrap();
    assert_eq!(candidate.staging_id,"recovered-stage");
    assert_eq!(candidate.expected.membership_revision,"membership-reviewed");
    assert_eq!(candidate.expected.asset_revision,expected.asset_revision);
    assert_eq!(candidate.expected.binding_revision,expected.binding_revision);
    assert!(app.project_icons.generation.is_none());
}

/// Synthetic browser for Android capture, available only in the offline demo.
pub(in crate::view_controller) fn demo_browser(app:&mut HirdApp) {
    if app.demo.is_none(){return}
    if let Some(p)=app.client.state.projects.first() {
        let f=Flow{target:Some(p.target.clone()),project:Some(p.id.clone()),kind:"chooseTarget".into(),serial:1,..Default::default()};
        app.project_icons.browser=Some(crate::project_icons::target_browser::Browser::fixture(p));
        app.ui.settings=true;app.ui.settings_page=Page::Projects;
        save(app,f);
    }
}
#[cfg(test)]
#[test]
fn target_icon_browser_is_modal_and_offline_source_has_reason() {
    let ctx=egui::Context::default();
    let mut app=crate::app::tests::demo_app(&ctx);
    app.ui.platform=hird_core::input::Platform::Android;
    app.ui.settings=true;app.ui.settings_page=Page::Projects;
    crate::project_icons::demo_fixture(&mut app);
    let p=app.client.state.projects.iter().find(|p|!p.folder.is_empty()).unwrap().clone();
    app.client.state.hub.attached=true;
    let target=app.client.state.targets.iter_mut().find(|t|t.entry.id==p.target).unwrap();
    target.entry.state.status=hird_protocol::attach::ConnectionStatus::Offline;
    let flow=Flow{target:Some(p.target.clone()),project:Some(p.id.clone()),kind:"icon".into(),serial:1,..Default::default()};
    save(&app,flow);
    let v=view(&app);
    let action=v["projectIconDialog"]["actions"].as_array().unwrap().iter().find(|a|a["id"]=="projects.sourceTarget").unwrap();
    assert_eq!(action["enabled"],false);
    assert!(action["detail"].as_str().is_some_and(|s|!s.is_empty()));
    assert!(!v["sections"].to_string().contains("flow:1"));
    assert!(command(&mut app,"projects.sourceTarget",&json!({"flowSerial":1})).is_err());
}

/// P606: Settings → Projects' Add project opens the folder picker at the home folder when
/// Folder is empty (never the daemon's working directory); Use fills Folder and the name.
#[cfg(test)]
#[test]
fn add_project_browse_opens_the_picker_at_home_and_use_fills_the_flow() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.settings = true;
    app.ui.settings_page = Page::Projects;
    let target = TargetId::new("devbox");
    command(&mut app, &format!("projects.add:{target}"), &json!({})).unwrap();
    let serial = flow(&app).serial;
    command(&mut app, "projects.browse", &json!({ "flowSerial": serial, "name": "", "folder": "" })).unwrap();
    for _ in 0..6 {
        app.pump_demo();
        crate::folder_picker::sync(&mut app);
    }
    let picker = app.ui.folder_picker.as_ref().expect("the picker is open");
    assert_eq!(picker.purpose, crate::folder_picker::PickerFor::SettingsFlow);
    let shown = picker.picker.view(&app.client.state);
    assert_eq!(shown.folder.as_deref(), Some("/home/dev"));
    assert!(app.demo.as_ref().unwrap().requests().iter()
        .filter(|(_, method, _)| method == "fs/list").all(|(_, _, params)| params.get("path").is_none_or(|p| p != ".")));
    crate::folder_picker::submit(&mut app);
    assert!(app.ui.folder_picker.is_none());
    let f = flow(&app);
    assert_eq!((f.folder.as_str(), f.name.as_str()), ("/home/dev", "dev"));
    assert_eq!(f.serial, serial + 1, "the flow's fields are drawn again");
    // A relative folder is refused before anything is sent.
    command(&mut app, "projects.submit", &json!({ "flowSerial": f.serial, "name": "x", "folder": "relative" })).unwrap();
    assert_eq!(flow(&app).error.as_deref(), Some(hird_core::folder_picker::RELATIVE));
}

#[cfg(test)]
#[test]
fn defaults_open_as_a_dialog_by_tier_and_save_the_chosen_tier_on_the_target() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::demo_app(&ctx);
    app.ui.platform = hird_core::input::Platform::Android;
    app.ui.settings = true;
    app.ui.settings_page = Page::Projects;
    for _ in 0..6 { app.pump_demo(); }
    let p = app.client.state.projects.iter().find(|p| p.default_tier.is_some()).cloned().expect("a demo project whose hirdd keeps a default tier");
    // The ⋯ menu carries Defaults…; the status slot says nothing for the harness default.
    let v = view(&app);
    let row = v["sections"].as_array().unwrap().iter().flat_map(|s| s["rows"].as_array().unwrap().iter()).find(|r| r["id"] == json!(p.id)).unwrap().clone();
    let menu: Vec<_> = row["actions"][1]["children"].as_array().unwrap().iter().map(|a| a["label"].as_str().unwrap().to_owned()).collect();
    assert_eq!(menu, ["Rename…", "Change folder…", "Defaults…", "Remove project…"]);
    assert!(row["status"].is_null());

    command(&mut app, &format!("projects.defaults:{}", p.id), &json!({})).unwrap();
    let v = view(&app);
    let dialog = &v["projectIconDialog"];
    assert_eq!(dialog["label"], "Project defaults", "a modal dialog over Settings (P605)");
    let field = &dialog["fields"][0];
    assert_eq!((field["type"].as_str(), field["value"].as_str()), (Some("radio"), Some("harnessDefault")));
    let options: Vec<_> = field["options"].as_array().unwrap().iter().map(|o| o["label"].as_str().unwrap().to_owned()).collect();
    assert_eq!(options, ["Harness default", "Ask", "Auto"], "never Full access");
    let auto = field["options"].as_array().unwrap().iter().find(|o| o["label"] == "Auto").unwrap();
    assert!(auto["detail"].as_str().unwrap().contains("with a classifier, it judges each action"), "says what Auto does with a classifier (P649)");
    assert!(dialog["detail"].as_str().unwrap().contains("Full access is not offered"));

    let serial = flow(&app).serial;
    assert!(command(&mut app, "projects.setTier", &json!({ "tier": "fullAccess" })).is_err());
    command(&mut app, "projects.setTier", &json!({ "tier": "auto" })).unwrap();
    command(&mut app, "projects.submit", &json!({ "flowSerial": serial })).unwrap();
    let sent: Vec<_> = app.demo.as_ref().unwrap().requests().into_iter().filter(|(_, method, _)| method == "project/setDefaultTier").collect();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].2["tier"], "auto");
    for _ in 0..6 { app.pump_demo(); upkeep(&mut app); }
    assert!(flow(&app).kind.is_empty(), "the dialog closes when the target answers");
    let v = view(&app);
    let row = v["sections"].as_array().unwrap().iter().flat_map(|s| s["rows"].as_array().unwrap().iter()).find(|r| r["id"] == json!(p.id)).unwrap().clone();
    assert_eq!(row["status"], "Starts in Auto");
}
