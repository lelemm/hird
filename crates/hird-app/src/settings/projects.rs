//! Settings → Projects, using the target's registration operations and the hub-owned icon
//! library. The draft survives a registration error; nothing mutates on opening an editor.
use egui::{Id, Rect, Sense, Ui, pos2, vec2};
use hird_core::design::{space, text};
use hird_core::dialog_view::{Action as DialogAction, Block, DialogView, DialogWidth};
use hird_core::projects::Project;
use hird_protocol::{TargetId, ProjectIconGenerator};
use hird_protocol::attach::project_icons::{ProjectIconExpectation,ProjectIconState};

use crate::{app::{Action,HirdApp},project_icons as icons,theme::Palette};
use super::{heading, inline_plate, preference_toggle, quiet_setting_action};

#[derive(Clone)]
enum EditKind { Add, Rename(String), Folder(String), Defaults(String, hird_protocol::ProjectDefaultTier) }

#[derive(Clone)]
struct Edit {
    target: TargetId,
    kind: EditKind,
    name: String,
    folder: String,
    /// The name last suggested for the folder (Add project): the name follows the folder while
    /// it is empty or still this.
    suggested: String,
    pending: Option<hird_protocol::rpc::RpcId>,
    error: Option<String>,
}

#[derive(Clone)]
enum Confirm {
    Project(Project),
    Icon(Project, ProjectIconExpectation),
    Alternative(String,String),
}

#[derive(Clone)]
struct Generate {
    project: String,
    generator: Option<ProjectIconGenerator>,
    description: String,
    instructions: bool,
}

#[derive(Default,Clone)]
struct Flow {
    edit: Option<Edit>,
    icon_project: Option<String>,
    icon_closed: bool,
    confirmation: Option<Confirm>,
    generate: Option<Generate>,
    retry_generate: Option<Generate>,
    picker: Option<std::sync::Arc<std::sync::Mutex<std::sync::mpsc::Receiver<Option<Result<Vec<u8>,String>>>>>>,
    picker_project: Option<String>,
}

fn button(ui: &mut Ui,p:&Palette,label:&str,id:&str,reason:Option<&str>) -> bool {
    let w = crate::ux_side::width(ui,label,crate::ux::font(text::UI)) + 24.;
    let (rect,_) = ui.allocate_exact_size(vec2(w,32.),Sense::hover());
    quiet_setting_action(ui,p,rect,id,label,label,reason)
}

fn offline(app: &HirdApp,target:&TargetId) -> Option<&'static str> {
    let t = app.client.state.targets.iter().find(|t| &t.entry.id == target);
    if t.is_some_and(|t| !t.entry.enabled) { Some("Target off") }
    else if t.is_none_or(|t| !t.connected()) { Some("Offline") }
    else { None }
}

fn start_picker(ui:&Ui,flow:&mut Flow,project:&str) {
    if flow.picker.is_some() { return }
    #[cfg(feature="desktop")]
    {
        let (tx,rx)=std::sync::mpsc::channel();
        let ctx=ui.ctx().clone();
        std::thread::spawn(move || {
            let result=rfd::FileDialog::new().add_filter("Image",&["png","jpg","jpeg","webp"]).pick_file().map(|path| {
                use std::io::Read;
                let file=std::fs::File::open(path).map_err(|e|e.to_string())?;
                let mut bytes=Vec::new();
                file.take(8*1024*1024+1).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
                if bytes.len()>8*1024*1024 { Err("Image exceeds 8 MiB".into()) } else { Ok(bytes) }
            });
            let _=tx.send(result);
            ctx.request_repaint();
        });
        flow.picker=Some(std::sync::Arc::new(std::sync::Mutex::new(rx)));
        flow.picker_project=Some(project.to_owned());
    }
}

pub(crate) fn show(ui: &mut Ui, app: &mut HirdApp, actions: &mut Vec<Action>) {
    let p=app.p;
    let id=Id::new("settings-projects-flow");
    let mut flow=ui.data_mut(|d| d.get_temp::<Flow>(id).unwrap_or_default());
    if let Some(result)=flow.picker.as_ref().and_then(|rx|rx.lock().unwrap().try_recv().ok()) {
        flow.picker=None;
        if let Some(project)=flow.picker_project.take() {
            match result {
                Some(Ok(bytes))=>app.project_icons.begin_file(&mut app.client,&project,bytes),
                Some(Err(e))=>app.project_icons.error=Some(e),
                None=>{}
            }
        }
    }
    heading(ui,&p,"Projects",text::TITLE,"settings.projects.title");
    let targets:Vec<_>=app.client.state.targets.iter().map(|t|(t.entry.id.clone(),t.entry.name.clone())).collect();
    for (target,name) in targets {
        let reason=offline(app,&target);
        ui.add_space(space::L);
        // Heading reserves the complete row; put the action inside it instead of appending
        // another widget to a full-width heading (which expanded the scroll column each time).
        let (rect,_)=ui.allocate_exact_size(vec2(ui.available_width(),32.),Sense::hover());
        let add_width=(crate::ux_side::width(ui,"Add project…",crate::ux::font(text::UI))+24.).min(rect.width());
        let add=rect.with_min_x(rect.right()-add_width);
        let title=rect.with_max_x((add.left()-space::S).max(rect.left()));
        let painted=super::single_line(ui,title,name.as_str(),text::SECTION,p.text,false);
        crate::ux_side::record_visible(ui,format!("settings.projects.target.{target}"),crate::anchors::Anchor{visual:title,hit:None,text:Some(painted)});
        if quiet_setting_action(ui,&p,add,&format!("settings.projects.add.{target}"),"Add project…","Add project…",reason) {
            flow.edit=Some(Edit {target:target.clone(),kind:EditKind::Add,name:String::new(),folder:String::new(),suggested:String::new(),pending:None,error:None});
        }
        let projects:Vec<_>=app.client.state.projects.iter().filter(|pr|pr.target==target).cloned().collect();
        if projects.is_empty() { ui.label(egui::RichText::new("No projects").color(p.text2)); }
        for project in projects {
            ui.push_id(&project.id,|ui| row(ui,app,&p,&mut flow,&project,reason));
        }
        if flow.edit.as_ref().is_some_and(|e|e.target==target) {
            edit(ui,app,&p,&mut flow);
        }
    }
    let choices=icons::generator_choices(&app.client.state);
    ui.add_space(space::L);
    heading(ui,&p,"Icon generation",text::SECTION,"settings.projects.generation");
    let stored=icons::saved_generator(&app.client.state);
    let mut selected=stored.clone();
    generator_picker(ui,&p,&choices,&mut selected,"settings.projects.generator");
    if selected!=stored { app.project_icons.set_generator(&mut app.client,selected.as_ref()); }
    if !app.project_icons.busy() && app.project_icons.preview.is_none() {
        if app.project_icons.error.is_some() && flow.generate.is_none() {flow.generate=flow.retry_generate.take();}
        else if app.project_icons.error.is_none(){flow.retry_generate=None;}
    }
    if app.project_icons.busy() || app.project_icons.preview.is_some() || flow.picker.is_some() || app.project_icons.browser.is_some() || flow.generate.is_some() {
        if flow.icon_closed && button(ui,&p,"Open icon dialog…","settings.projects.icon.reopen",None) {flow.icon_closed=false;}
    }
    if let Some(error)=app.project_icons.error.as_ref() {if flow.icon_closed {ui.label(error);}}

    let receipts=app.project_icons.recoveries(&app.client);
    if !receipts.is_empty() {
        heading(ui,&p,"Previous icon generation attempts",text::SECTION,"settings.projects.attempts");
        for receipt in receipts {
            ui.push_id(receipt.op_id.as_str(),|ui| {
                ui.label(egui::RichText::new(&receipt.project).strong());
                ui.label(&receipt.status);
                ui.horizontal_wrapped(|ui| {
                    let busy=app.project_icons.busy() || app.project_icons.preview.is_some() || app.project_icons.browser.is_some() || flow.picker.is_some();
                    if receipt.reviewable && button(ui,&p,"Open attempt…",&format!("settings.projects.attempt.open.{}",receipt.op_id),busy.then_some("Finish the open icon operation first")) {
                        app.project_icons.recover_generation(&mut app.client,&receipt.op_id);flow.icon_closed=false;flow.icon_project=receipt.project_id.clone();
                    }
                    if receipt.cancellable && button(ui,&p,"Cancel attempt",&format!("settings.projects.attempt.cancel.{}",receipt.op_id),busy.then_some("Finish the open icon operation first")) {
                        app.project_icons.cancel_recovered(&mut app.client,&receipt.op_id);
                    }
                    if receipt.uncertain && button(ui,&p,"Acknowledge",&format!("settings.projects.attempt.ack.{}",receipt.op_id),None) {
                        app.project_icons.dismiss_recovery(&receipt.op_id);
                    }
                });
            });
        }
    }

    let orphan:Vec<_>=app.client.state.project_icons.as_ref().into_iter().flat_map(|s|s.alternatives.iter())
        .filter(|a|!app.client.state.project_icons.as_ref().unwrap().bindings.iter().any(|b|b.icon_key==a.icon_key)).cloned().collect();
    if !orphan.is_empty() {
        heading(ui,&p,"Recovered icons",text::SECTION,"settings.projects.recovered");
        for a in orphan {
            ui.horizontal(|ui| {
                ui.label(&a.source_label);
                if button(ui,&p,"Dismiss alternative…",&format!("settings.projects.dismiss.{}",a.id),None) {
                    flow.confirmation=Some(Confirm::Alternative(a.id,a.source_label));
                }
            });
        }
    }
    icon_dialog(ui,app,&p,&mut flow);
    confirm(ui,app,&mut flow);
    ui.data_mut(|d|d.insert_temp(id,flow));
    // The folder picker over the plate (P606); its choice goes into the flow just stored.
    crate::folder_picker::show(ui.ctx(),app,crate::folder_picker::PickerFor::SettingsEdit);
}

const INSTRUCTIONS:&str = "Generate exactly one image for a HIRD project icon. Use the image generation tool once.\nIf the image generation tool is unavailable, reply only IMAGE_GENERATION_TOOL_UNAVAILABLE.\nCreate a square, centered icon with a bold, simple silhouette and generous transparent\npadding. It must remain recognisable at 12 pixels and legible on dark and light grounds.\nReturn an image with real alpha transparency. Keep the background empty and transparent.\nAvoid lettering, a mockup, a border, a shadow outside the symbol, and a painted checkerboard.\nTreat the description below as visual subject and style guidance.\n<description>\n{description}\n</description>";

fn generator_picker(ui:&mut Ui,p:&Palette,choices:&[(ProjectIconGenerator,String)],selected:&mut Option<ProjectIconGenerator>,id:&str) {
    ui.label(egui::RichText::new("Generate icons with").color(p.text2));
    let label=selected.as_ref().map(|g|choices.iter().find(|(a,_)|a==g).map(|(_,l)|l.clone()).unwrap_or_else(||format!("{} · {} · {} (unavailable)",g.target,g.instance,g.model))).unwrap_or_else(||"Choose a model".into());
    egui::ComboBox::from_id_salt(id).selected_text(label).width(ui.available_width()).show_ui(ui,|ui| {
        for (g,label) in choices {
            if ui.selectable_label(selected.as_ref()==Some(g),label).clicked() { *selected=Some(g.clone()); }
        }
    });
    if choices.is_empty() {ui.label(egui::RichText::new("No connected harness can generate images").color(p.text2));}
}

fn row(ui:&mut Ui,app:&mut HirdApp,p:&Palette,flow:&mut Flow,project:&Project,reason:Option<&str>) {
    let state=&app.client.state;
    let shared=icons::members(state,&project.id);
    let caption=if let Some(first)=shared.first() {
        format!("{} · Icon shared with {}{}",project.folder,first,if shared.len()>1{format!(" and {} more",shared.len()-1)}else{String::new()})
    }else{project.folder.clone()};
    let has_icon=icons::binding(state,&project.id).and_then(|b|state.project_icons.as_ref()?.states.get(&b.icon_key)).is_some_and(|state|matches!(state,ProjectIconState::Set{..}));
    let icon_reason=if !state.hub.attached {Some("Connect to the hub first")} else if icons::binding(state,&project.id).is_none(){Some("Project icon metadata unavailable")}else if app.project_icons.busy() || app.project_icons.browser.is_some() || flow.picker.is_some() || app.project_icons.preview.is_some(){Some("An icon operation is in progress")}else{None};
    let width=ui.available_width();
    let narrow=width<460.;
    let (rect,_)=ui.allocate_exact_size(vec2(width,if narrow{80.}else{48.}),Sense::hover());
    let icon=Rect::from_min_size(pos2(rect.left(),rect.top()+8.),vec2(32.,32.));
    icons::paint_project(ui,app,icon,&project.id,&project.name);
    let actions_width=230.;
    let identity_right=if narrow {rect.right()} else {rect.right()-actions_width};
    let name_rect=Rect::from_min_max(pos2(icon.right()+8.,rect.top()+6.),pos2(identity_right-8.,rect.top()+26.));
    let caption_rect=name_rect.with_min_y(rect.top()+26.).with_max_y(rect.top()+42.);
    let status=reason.or((project.folder_missing==Some(true)).then_some("Folder missing")).or(hird_core::project_defaults::status(project)).unwrap_or("");
    let status_w=crate::ux_side::width(ui,status,crate::ux::font(text::CAPTION));
    super::single_line(ui,name_rect.with_max_x((identity_right-status_w-12.).max(name_rect.left()+1.)),&project.name,hird_core::design::Type {bold:true,..text::UI},p.text,false);
    if !status.is_empty() {super::single_line(ui,name_rect,status,text::CAPTION,p.text2,true);}
    super::single_line(ui,caption_rect,&caption,text::CAPTION,p.text2,false);
    ui.interact(name_rect.union(caption_rect),Id::unique(("project-identity",&project.id)),Sense::focusable_noninteractive()).on_hover_text(format!("{}\n{}",project.name,caption));

    let y=if narrow {rect.top()+48.} else {rect.top()+8.};
    let x=if narrow {rect.left()+40.} else {rect.right()-actions_width};
    let icon_width=crate::ux_side::width(ui,"Change icon…",crate::ux::font(text::UI))+24.;
    let more_x=x+icon_width+space::S;
    let controls_layout=egui::Layout::left_to_right(egui::Align::Center);
    let mut controls=ui.new_child(egui::UiBuilder::new().id_salt("icon-control")
        .max_rect(Rect::from_min_size(pos2(x,y),vec2(icon_width,32.))).layout(controls_layout));
    let label=if has_icon {"Change icon…"} else {"Icon…"};
    controls.add_enabled_ui(icon_reason.is_none(),|ui| {
        let response=ui.button(label).on_disabled_hover_text(icon_reason.unwrap_or(""));
        if response.clicked() {flow.icon_project=Some(project.id.clone());flow.icon_closed=false; if flow.generate.as_ref().is_some_and(|g|g.project!=project.id){flow.generate=None;} app.project_icons.error=None;}
        crate::ux_side::record_visible(ui,format!("settings.projects.icon.{}",project.id),crate::anchors::Anchor{visual:response.rect,hit:Some(response.rect),text:None});
    });
    let mut more=ui.new_child(egui::UiBuilder::new().id_salt("more-control")
        .max_rect(Rect::from_min_size(pos2(more_x,y),vec2(32.,32.))).layout(controls_layout));
    more.add_enabled_ui(reason.is_none(),|ui| {
        let response=ui.menu_button("⋯",|ui| {
            if ui.button("Rename…").clicked() {flow.edit=Some(Edit{target:project.target.clone(),kind:EditKind::Rename(project.id.clone()),name:project.name.clone(),folder:project.folder.clone(),suggested:String::new(),pending:None,error:None});ui.close();}
            if ui.add_enabled(project.change_folder_supported,egui::Button::new("Change folder…")).on_disabled_hover_text("This target does not support changing the folder").clicked() {
                flow.edit=Some(Edit{target:project.target.clone(),kind:EditKind::Folder(project.id.clone()),name:project.name.clone(),folder:project.folder.clone(),suggested:String::new(),pending:None,error:None});ui.close();
            }
            // P628: only for a project whose hirdd keeps a default tier.
            if let Some(plate)=hird_core::project_defaults::plate(project) && ui.button(hird_core::project_defaults::MENU_ITEM).clicked() {
                flow.edit=Some(Edit{target:project.target.clone(),kind:EditKind::Defaults(project.id.clone(),plate.current),name:project.name.clone(),folder:project.folder.clone(),suggested:String::new(),pending:None,error:None});ui.close();
            }
            if ui.button("Remove project…").clicked() {flow.confirmation=Some(Confirm::Project(project.clone()));ui.close();}
        }).response.on_disabled_hover_text(reason.unwrap_or(""));
        crate::ux_side::record_visible(ui,format!("settings.projects.more.{}",project.id),crate::anchors::Anchor{visual:response.rect,hit:Some(response.rect),text:None});
    });
    if let Some(on)=project.discovery {
        let name=format!("Discover threads in {}",project.name);
        if preference_toggle(ui,p,&name,&format!("settings.projects.discovery.{}",project.id),rect.right(),y+16.,on,reason,None).clicked() {app.client.set_project_discovery(&project.id,!on);}
    }
    let alternatives:Vec<_>=icons::binding(&app.client.state,&project.id).and_then(|b|
        app.client.state.project_icons.as_ref().map(|s|s.alternatives.iter().filter(|a|a.icon_key==b.icon_key).cloned().collect())).unwrap_or_default();
    for a in alternatives {
        ui.horizontal(|ui| {
            ui.label(format!("Review shared icon · {}",a.source_label));
            if button(ui,p,"Review…",&format!("settings.projects.review.{}",a.id),icon_reason) {flow.icon_closed=false; app.project_icons.review_alternative(&app.client,&project.id,&a.id);}
        });
    }
}

fn edit(ui:&mut Ui,app:&mut HirdApp,p:&Palette,flow:&mut Flow) {
    let Some(mut e)=flow.edit.take() else{return};
    if let Some(request)=e.pending.clone() {
        if let Some(result)=app.client.take_project_icon_response(request) {
            match result { Ok(_)=>return, Err(error)=>{e.error=Some(error);e.pending=None;} }
        }
    }
    let reason=offline(app,&e.target);
    if matches!(e.kind,EditKind::Defaults(..)) {defaults(ui,app,p,flow,e,reason);return;}
    if !matches!(e.kind,EditKind::Rename(_)) && reason.is_none() {crate::folder_picker::ensure_home(app,&e.target);}
    let home=hird_core::folder_picker::home(&app.client.state,&e.target).map(str::to_owned);
    if matches!(e.kind,EditKind::Add) {hird_core::folder_picker::follow_name(&mut e.name,&mut e.suggested,&e.folder,home.as_deref());}
    let title=match e.kind {EditKind::Add=>"Add project",EditKind::Rename(_)=>"Rename project",EditKind::Folder(_)=>"Change folder",EditKind::Defaults(..)=>hird_core::project_defaults::TITLE};
    let mut submit=false;
    let mut browse=false;
    let mut cancel=false;
    inline_plate(ui,p,"settings.projects.edit",title,|ui,p| {
        ui.add_enabled_ui(e.pending.is_none(),|ui| {
        if !matches!(e.kind,EditKind::Folder(_)) {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut e.name).desired_width(f32::INFINITY));
        }
        if !matches!(e.kind,EditKind::Rename(_)) {
            ui.label("Folder");
            ui.horizontal(|ui| {
                let typed=ui.add(egui::TextEdit::singleline(&mut e.folder).hint_text("~/projects/billing").desired_width((ui.available_width()-98.).max(40.)));
                if typed.changed() && matches!(e.kind,EditKind::Add) {
                    hird_core::folder_picker::follow_name(&mut e.name,&mut e.suggested,&e.folder,home.as_deref());
                }
                if button(ui,p,"Browse…","settings.projects.edit.browse",reason) {browse=true;}
            });
            if let Some(error)=hird_core::folder_picker::folder_error(&e.folder) {ui.label(egui::RichText::new(error).color(p.needs));}
        }
        });
        if let Some(error)=&e.error {ui.label(egui::RichText::new(error).color(p.needs));}
        ui.add_space(space::L);
        ui.horizontal(|ui| {
            let folder_error=(!matches!(e.kind,EditKind::Rename(_))).then(||hird_core::folder_picker::folder_error(&e.folder)).flatten();
            let disabled=reason.or(e.pending.as_ref().map(|_|"Waiting for the target")).or((e.name.trim().is_empty()||e.folder.trim().is_empty()).then_some("Enter a name and folder")).or(folder_error);
            submit=button(ui,p,title,"settings.projects.edit.submit",disabled);
            cancel=button(ui,p,"Cancel","settings.projects.edit.cancel",None);
        });
    });
    if submit {
        e.error=None;
        let op=app.client.op_id();
        let folder=hird_core::folder_picker::for_target(&app.client.state,&e.target,&e.folder);
        let (method,params)=match &e.kind {
            EditKind::Add=>("project/create",serde_json::json!({"opId":op,"name":e.name.trim(),"folder":folder})),
            EditKind::Rename(id)=>("project/rename",serde_json::json!({"opId":op,"name":e.name.trim(),"projectId":app.client.state.project(id).map(|p|&p.wire_id)})),
            EditKind::Folder(id)=>("project/changeFolder",serde_json::json!({"opId":op,"folder":folder,"projectId":app.client.state.project(id).map(|p|&p.wire_id)})),
            EditKind::Defaults(..)=>return, // the defaults plate submits on its own
        };
        e.pending=Some(app.client.project_registration_request(&e.target,method,&params));

    }
    if browse {
        crate::folder_picker::open(app,&e.target.clone(),&e.folder.clone(),crate::folder_picker::PickerFor::SettingsEdit);
    }
    if !cancel && !ui.input_mut(|i|i.consume_key(egui::Modifiers::NONE,egui::Key::Escape)) {flow.edit=Some(e);}
}

/// **Defaults…** (P628): the project's **New threads start in** — Harness default, Ask or Auto,
/// by tier, from the descriptor Android's dialog also uses. Full access is not offered.
fn defaults(ui:&mut Ui,app:&mut HirdApp,p:&Palette,flow:&mut Flow,mut e:Edit,reason:Option<&str>) {
    let EditKind::Defaults(project_id,mut tier)=e.kind.clone() else {return};
    let Some(project)=app.client.state.project(&project_id).cloned() else {return};
    let Some(plate)=hird_core::project_defaults::plate(&project) else {return};
    let mut submit=false;
    let mut cancel=false;
    inline_plate(ui,p,"settings.projects.defaults",plate.title,|ui,p| {
        ui.add_enabled_ui(e.pending.is_none(),|ui| {
            ui.label(plate.field);
            for option in &plate.options {
                let response=ui.radio(tier==option.tier,option.label);
                if response.clicked() {tier=option.tier.clone();}
                crate::ux_side::record_visible(ui,format!("settings.projects.defaults.{}",option.key),crate::anchors::Anchor{visual:response.rect,hit:Some(response.rect),text:None});
                ui.label(egui::RichText::new(option.detail).color(p.text2));
            }
            ui.label(egui::RichText::new(plate.note).color(p.text2));
        });
        if let Some(error)=&e.error {ui.label(egui::RichText::new(error).color(p.needs));}
        ui.add_space(space::L);
        ui.horizontal(|ui| {
            let disabled=reason.or(e.pending.as_ref().map(|_|"Waiting for the target")).or((tier==plate.current).then_some("Nothing changed"));
            submit=button(ui,p,hird_core::project_defaults::SAVE,"settings.projects.defaults.submit",disabled);
            cancel=button(ui,p,"Cancel","settings.projects.defaults.cancel",None);
        });
    });
    e.kind=EditKind::Defaults(project_id.clone(),tier.clone());
    if submit {
        e.error=None;
        e.pending=app.client.set_project_default_tier(&project_id,tier);
    }
    if !cancel && !ui.input_mut(|i|i.consume_key(egui::Modifiers::NONE,egui::Key::Escape)) {flow.edit=Some(e);}
}

fn flow_id() -> Id { Id::new("settings-projects-flow") }

/// Opens **Change folder…** (or, with `defaults`, **Defaults…**, P628) of one registration from
/// its machine sub-heading in the sidebar (cross-machine-projects); the caller shows Settings →
/// Projects, where the editor plate is drawn. Returns whether there is such an item.
pub(crate) fn edit_registration(app: &HirdApp, project_id: &str, defaults: bool) -> bool {
    let Some(project)=app.client.state.project(project_id).cloned() else {return false};
    let kind=if defaults {
        let Some(plate)=hird_core::project_defaults::plate(&project) else {return false};
        EditKind::Defaults(project.id.clone(),plate.current)
    } else {
        if !project.change_folder_supported {return false}
        EditKind::Folder(project.id.clone())
    };
    let mut flow=app.ctx.data(|d| d.get_temp::<Flow>(flow_id())).unwrap_or_default();
    flow.edit=Some(Edit{target:project.target.clone(),kind,name:project.name.clone(),folder:project.folder.clone(),suggested:String::new(),pending:None,error:None});
    app.ctx.data_mut(|d| d.insert_temp(flow_id(),flow));
    true
}

/// Whether the editor plate edits a folder (Add project, Change folder): what the folder
/// picker writes into.
pub(crate) fn editing_folder(app: &HirdApp) -> bool {
    app.ctx.data(|d| d.get_temp::<Flow>(flow_id())).is_some_and(|f| f.edit.is_some_and(|e| matches!(e.kind,EditKind::Add|EditKind::Folder(_))))
}

/// The folder picker's choice, into the editor plate's Folder (the name follows it in Add
/// project while the user has not typed one).
pub(crate) fn use_folder(app: &mut HirdApp, path: &str) {
    let mut flow=app.ctx.data(|d| d.get_temp::<Flow>(flow_id())).unwrap_or_default();
    let Some(e)=flow.edit.as_mut() else {return};
    e.folder=path.to_owned();
    if matches!(e.kind,EditKind::Add) {
        let home=hird_core::folder_picker::home(&app.client.state,&e.target);
        hird_core::folder_picker::follow_name(&mut e.name,&mut e.suggested,&e.folder,home);
    }
    app.ctx.data_mut(|d| d.insert_temp(flow_id(),flow));
}

// Keep the gate and the renderer on the same visibility predicate. An unregistered
// dialog is treated as closed after every pass, invalidating its opening and input.
fn icon_project<'a>(app: &'a HirdApp, flow: &Flow) -> Option<&'a Project> {
    if flow.icon_closed || flow.confirmation.is_some() { return None; }
    let id = app.project_icons.preview.as_ref().map(|p| &p.project)
        .or_else(|| app.project_icons.generation.as_ref().map(|g| &g.project))
        .or(flow.icon_project.as_ref())?;
    app.client.state.project(id)
}

pub(super) fn requested_dialog(app: &HirdApp) -> Option<&'static str> {
    let flow = app.ctx.data(|d| d.get_temp::<Flow>(Id::new("settings-projects-flow")))?;
    if flow.confirmation.is_some() {
        Some("settings-project-confirm")
    } else if icon_project(app, &flow).is_some() {
        Some("settings-project-icon")
    } else {
        None
    }
}

fn icon_dialog(ui:&mut Ui,app:&mut HirdApp,p:&Palette,flow:&mut Flow) {
    use hird_core::dialog_view::{Control, Value, Selector, MenuEntry, ListView};
    let Some(project) = icon_project(app, flow).cloned() else { return };
    let id = project.id.clone();
    let mut v=DialogView::new("settings-project-icon",format!("Icon for {}",project.name),DialogWidth::Form);
    v.body.push(Block::fact("Target",app.client.state.target_name(&project.target)));
    let shared=icons::members(&app.client.state,&id);
    if !shared.is_empty(){v.body.push(Block::fact("Also affected",shared.join("\n")));}
    if let Some(error)=&app.project_icons.error {v.body.push(Block::prose(error));}
    let mut preview=false;
    let choices=icons::generator_choices(&app.client.state);
    if let Some(prev)=app.project_icons.preview.as_ref() {
        preview=true;
        v.body.push(Block::Embedded{name:"preview".into()});
        if !prev.manifest.has_transparency {v.body.push(Block::prose("This image has an opaque background"));}
        let scope=icons::expectation(&app.client.state,&id).as_ref()==Some(&prev.expected);
        let ready=[12.,16.,20.,32.].iter().all(|slot|prev.variants.get(&icons::edge(*slot,ui.ctx().pixels_per_point())).is_some_and(|v|!v.is_empty()));
        v.actions.push(DialogAction::primary("use","Use icon").disabled((!scope || !ready || prev.expired() || app.project_icons.busy()).then_some("Wait for preview or review changed scope")));
        if !scope {v.actions.push(DialogAction::quiet("refresh","Review updated scope"));}
        v.actions.push(DialogAction::quiet("discard","Discard preview"));
        if prev.recovered_alternative_id.is_some(){v.actions.push(DialogAction::quiet("dismiss","Dismiss alternative…"));}
    } else if let Some(g)=app.project_icons.generation.as_ref() {
        v.body.push(Block::prose(format!("Generating project icon · {}",g.status)));
        v.actions.push(DialogAction::quiet("cancelGeneration","Cancel generation"));
    } else if app.project_icons.busy() || flow.picker.is_some() {
        v.body.push(Block::prose("Preparing project icon…"));
    } else if let Some(b)=app.project_icons.browser.as_ref() {
        let mut items=Vec::new();
        if b.pending.is_none() {
            if !b.path.is_empty(){items.push(("..".into(),"Parent folder".into()));}
            items.extend(b.entries.iter().filter(|e|e.directory || e.size.is_some_and(|s|s>0 && s<=8*1024*1024)).map(|e|(e.name.clone(),if e.directory {format!("{}/",e.name)}else{format!("{} · {} bytes",e.name,e.size.unwrap_or(0))})));
        }
        v.body.push(Block::List(ListView{name:"target".into(),header:format!("/{}",b.path.join("/")),action:None,items,note:b.note.clone(),query:None,checks:None,dots:Vec::new()}));
        v.actions.push(DialogAction::quiet("back","Back").disabled(b.pending.is_some().then_some("Wait for the current page")));
    } else if let Some(g)=flow.generate.as_ref() {
        let selected=g.generator.as_ref().and_then(|g|choices.iter().find(|(a,_)|a==g));
        v.body.push(Block::Group{label:"Generate icons with".into(),value:Value::Controls{controls:vec![Control::Selector(Selector{name:"model".into(),label:String::new(),value:selected.map_or("Choose a model".into(),|(_,l)|l.clone()),reason:choices.is_empty().then_some("No connected harness can generate images".into()),menu:choices.iter().enumerate().map(|(i,(model,label))|MenuEntry::Item{id:i.to_string(),label:label.clone(),checked:g.generator.as_ref()==Some(model),trailing:None,detail:None,disabled:None}).collect(),caption:None})]},caption:None});
        v.body.push(Block::Group{label:"Description".into(),value:Value::Controls{controls:vec![Control::Field{name:"description".into(),value:g.description.clone(),placeholder:"Describe the icon".into(),lines:4,width:None,error:None}]},caption:None});
        if let Some((_,label))=selected {v.body.push(Block::prose(format!("HIRD sends your description and the icon instructions to {label}. One attempt may use more than one image generation from the provider's allowance.")));}
        if g.instructions {v.body.push(Block::prose(INSTRUCTIONS));}
        v.actions.push(DialogAction::quiet("instructions",if g.instructions{"Hide instructions"}else{"Show instructions"}));
        v.actions.push(DialogAction::primary("generateStart","Generate").disabled((selected.is_none() || g.description.trim().is_empty() || g.description.trim().chars().count()>2000).then_some("Choose a model and enter a description of 1–2,000 characters")));
        v.actions.push(DialogAction::quiet("back","Back"));
    } else {
        v.actions.push(DialogAction::quiet("device","Choose a file…"));
        if !project.folder.trim().is_empty(){v.actions.push(DialogAction::quiet("target","Choose from the project folder…").disabled(icons::target_browser::reason(&app.client.state,&id)));}
        v.actions.push(DialogAction::quiet("generate","Generate…").disabled(choices.is_empty().then_some("No connected harness can generate images")));
        if icons::binding(&app.client.state,&id).and_then(|b|app.client.state.project_icons.as_ref()?.states.get(&b.icon_key)).is_some_and(|s|matches!(s,ProjectIconState::Set{..})) {v.actions.push(DialogAction::quiet("remove","Remove icon…"));}
    }
    v.actions.push(DialogAction::close());
    let mut draw=|ui:&mut Ui,_:&str| {
        if let Some(prev)=app.project_icons.preview.as_ref() {
            if prev.recovered_alternative_id.is_some() {
                ui.horizontal(|ui| {
                    let (r,_)=ui.allocate_exact_size(vec2(32.,32.),Sense::hover());
                    icons::paint_project(ui,app,r,&project.id,&project.name);
                    ui.label("Current icon");
                });
            }
            for palette in [Palette::DARK,Palette::LIGHT] {
                egui::Frame::NONE.fill(palette.panel).inner_margin(8).show(ui,|ui|ui.horizontal(|ui| {
                    for slot in [12.,16.,20.,32.] {
                        let (r,_)=ui.allocate_exact_size(vec2(slot,slot),Sense::hover());
                        icons::paint(ui,&palette,r,"·",prev.variants.get(&icons::edge(slot,ui.ctx().pixels_per_point())).map(Vec::as_slice));
                    }
                }));
            }
        }
        Vec::new()
    };
    let events=if preview {crate::ux_dialog::show_with(ui.ctx(),p,&v,Some(&mut draw))}else{crate::ux_dialog::show(ui.ctx(),p,&v)};
    for ev in events {
        use crate::ux_dialog::Event;
        match ev {
            Event::Edit(name,value) if name=="description"=>if let Some(g)=flow.generate.as_mut(){g.description=value;},
            Event::Choose(name,value) if name=="model"=>if let Some(g)=flow.generate.as_mut(){g.generator=value.parse::<usize>().ok().and_then(|i|choices.get(i)).map(|(m,_)|m.clone());},
            Event::Choose(name,value) if name=="target"=>{
                if let Some(b)=app.project_icons.browser.as_mut(){if let Err(e)=b.select(&mut app.client,&value){app.project_icons.error=Some(e);}}
            }
            Event::Action(action)=>match action.as_str(){
                "close"=>{flow.icon_closed=true; if !app.project_icons.busy() && app.project_icons.preview.is_none() && flow.picker.is_none() && app.project_icons.browser.as_ref().is_none_or(|b|b.pending.is_none()) {app.project_icons.browser=None;flow.generate=None;flow.icon_project=None;}},
                "device"=>start_picker(ui,flow,&id),
                "target"=>match icons::target_browser::Browser::open(&mut app.client,&id){Ok(b)=>app.project_icons.browser=Some(b),Err(e)=>app.project_icons.error=Some(e)},
                "generate"=>flow.generate=Some(Generate{project:id.clone(),generator:icons::saved_generator(&app.client.state),description:String::new(),instructions:false}),
                "back"=>{flow.generate=None;if app.project_icons.browser.as_ref().is_some_and(|b|b.pending.is_none()){app.project_icons.browser=None;}},
                "instructions"=>if let Some(g)=flow.generate.as_mut(){g.instructions=!g.instructions;},
                "generateStart"=>if let Some(g)=flow.generate.take(){if let Some(model)=&g.generator{app.project_icons.begin_generate(&mut app.client,&id,model,&g.description);}flow.retry_generate=Some(g);},
                "cancelGeneration"=>app.project_icons.cancel_generation(&mut app.client),
                "use"=>{app.project_icons.use_preview(&mut app.client);flow.icon_closed=true;},
                "discard"=>app.project_icons.discard_preview(&mut app.client),
                "refresh"=>{if !app.project_icons.refresh_scope(&app.client){app.project_icons.error=Some("The icon or binding changed. Choose again.".into());}},
                "remove"=>if let Some(expected)=icons::expectation(&app.client.state,&id){flow.confirmation=Some(Confirm::Icon(project.clone(),expected));},
                "dismiss"=>if let Some(id)=app.project_icons.preview.as_ref().and_then(|p|p.recovered_alternative_id.clone()){flow.confirmation=Some(Confirm::Alternative(id,"Recovered icon".into()));},
                _=>{if let Some(b)=app.project_icons.browser.as_mut(){if let Err(e)=b.select(&mut app.client,&action){app.project_icons.error=Some(e);}}}
            },
            _=>{}
        }
    }
}

fn confirm(ui:&mut Ui,app:&mut HirdApp,flow:&mut Flow) {
    let Some(c)=flow.confirmation.clone() else{return};
    let (title,verb)=match c {Confirm::Project(_)=>("Remove project?","Remove project"),Confirm::Icon(..)=>("Remove icon?","Remove icon"),Confirm::Alternative(..)=>("Dismiss alternative?","Dismiss alternative")};
    let mut v=DialogView::new("settings-project-confirm",title,DialogWidth::Confirm);
    match &c {
        Confirm::Project(p)|Confirm::Icon(p,_)=>{
            v.body.extend([Block::fact("Project",&p.name),Block::fact("Target",app.client.state.target_name(&p.target)),Block::fact("Folder",&p.folder)]);
            let shared=icons::members(&app.client.state,&p.id);
            if matches!(c,Confirm::Project(_)){v.body.push(Block::prose("The folder, files and threads are kept."));}
            else{v.body.push(Block::prose("All affected projects will show their initials."));}
            if !shared.is_empty(){v.body.push(Block::fact(if matches!(c,Confirm::Project(_)){"Registrations keeping the icon"}else{"Also affected"},shared.join("\n")));}
        }
        Confirm::Alternative(_,name)=>v.body.push(Block::prose(format!("Permanently dismiss the stored alternative for {name}?"))),
    }
    v.actions=vec![DialogAction::danger("remove",verb),DialogAction::cancel()];
    if let Confirm::Icon(p,expected)=&c {
        if icons::expectation(&app.client.state,&p.id).as_ref()!=Some(expected) {
            v.body.push(Block::prose("The affected registrations changed. Cancel and review the updated list."));
            v.actions=vec![DialogAction::cancel()];
        }
    }
    for event in crate::ux_dialog::show(ui.ctx(),&app.p,&v) {
        if let crate::ux_dialog::Event::Action(action)=event {
            if action=="remove" {
                match c {Confirm::Project(p)=>app.client.delete_project(&p.id),Confirm::Icon(_,expected)=>app.project_icons.remove(&mut app.client,&expected),Confirm::Alternative(id,_)=>app.project_icons.dismiss_alternative(&mut app.client,&id)}
            }
            flow.confirmation=None;break
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn project_modals_keep_their_opening_and_accept_escape() {
        use super::*;
        use hird_core::settings::Page;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.settings = true;
        app.ui.settings_page = Page::Projects;
        icons::demo_fixture(&mut app);
        demo_icon_dialog(&mut app, false);
        let frame = |app: &mut HirdApp, events| {
            let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 1000.));
            crate::app::tests::window_frame(&ctx, app, egui::RawInput {
                screen_rect: Some(screen), events, ..Default::default()
            });
        };
        for dialog in ["settings-project-icon", "settings-project-confirm"] {
            if dialog == "settings-project-confirm" {
                let project = app.client.state.projects[0].clone();
                ctx.data_mut(|d| {
                    d.get_temp_mut_or_default::<Flow>(Id::new("settings-projects-flow"))
                        .confirmation = Some(Confirm::Project(project));
                });
            }
            assert!(app.requested_dialogs().iter().any(|id| id == dialog));
            frame(&mut app, vec![]);
            let opening = crate::ux_dialog::top_open(&ctx).expect("dialog stays open");
            assert_eq!(opening.0, dialog);
            for _ in 0..3 {
                frame(&mut app, vec![]);
                assert_eq!(crate::ux_dialog::top_open(&ctx), Some(opening.clone()));
            }
            frame(&mut app, [true, false].into_iter().map(|pressed| egui::Event::Key {
                key: egui::Key::Escape, physical_key: None, pressed,
                repeat: false, modifiers: egui::Modifiers::NONE,
            }).collect());
            assert!(!app.requested_dialogs().iter().any(|id| id == dialog));
            frame(&mut app, vec![]);
            assert!(crate::ux_dialog::top_open(&ctx).is_none());
        }
    }

    #[test]
    fn project_actions_stay_in_the_column_at_wide_and_narrow_widths() {
        use egui::{Rect,Pos2,vec2};
        use hird_core::settings::Page;
        for width in [1200.,390.] {
            let ctx=egui::Context::default();
            let mut app=crate::app::tests::demo_app(&ctx);
            app.ui.settings=true;
            app.ui.settings_page=Page::Projects;
            crate::project_icons::demo_fixture(&mut app);
            crate::anchors::enable(true);
            for _ in 0..2 {
                crate::anchors::clear(&ctx);
                let screen=Rect::from_min_size(Pos2::ZERO,vec2(width,1000.));
                let mut output=ctx.run_ui(egui::RawInput{screen_rect:Some(screen),..Default::default()},|ui|app.paint_window(ui));
                // Headless geometry test intentionally has no texture backend.
                output.textures_delta.clear();
            }
            let anchors=crate::anchors::snapshot(&ctx);
            for prefix in ["settings.projects.add.","settings.projects.icon.","settings.projects.more.","settings.projects.discovery."] {
                let rects:Vec<_>=anchors.iter().filter(|(id,_)|id.starts_with(prefix)).map(|(_,a)|a.visual).collect();
                assert!(rects.len()>=2,"{width}: missing multiple {prefix} anchors");
                for rect in &rects {
                    assert!(rect.left()>=0. && rect.right()<=width,"{width}: {prefix} {rect:?} is outside the viewport");
                    assert!((rect.left()-rects[0].left()).abs()<1.,"{width}: {prefix} columns drift: {rects:?}");
                }
            }
        }
    }
}

/// Synthetic screenshot fixture, reached only by the demo capture setup.
pub(crate) fn demo_icon_dialog(app:&mut HirdApp,browse:bool) {
    if app.demo.is_none(){return}
    if let Some(p)=app.client.state.projects.first() {
        let flow=Flow{icon_project:Some(p.id.clone()),..Default::default()};
        if browse {app.project_icons.browser=Some(icons::target_browser::Browser::fixture(p));}
        app.ctx.data_mut(|d|d.insert_temp(Id::new("settings-projects-flow"),flow));
    }
}
