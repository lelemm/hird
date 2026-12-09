//! Settings for the hub-owned skill catalog, shared by the native and egui views.
use std::{
    fs,
    io::Read,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use hird_core::client::Client;
use hird_protocol::{
    CatalogSkill, CatalogSkillFile, CatalogSkillInfo, CatalogSkillRemove, CatalogSkillSave,
    CatalogSkillsResult, MAX_CATALOG_SKILL_BYTES, rpc::RpcId,
};

use crate::app::HirdApp;
use hird_core::settings::skills::GUIDANCE;

mod egui_view;
pub(crate) use egui_view::show;

#[derive(Default)]
struct Draft {
    id: String,
    description: String,
    markdown: String,
    automatic: bool,
    revision: Option<String>,
    bundled: bool,
    files: Vec<CatalogSkillFile>,
}

impl Draft {
    fn opened(skill: CatalogSkill) -> Result<Self, String> {
        let CatalogSkill { info, mut files } = skill;
        let i = files
            .iter()
            .position(|f| f.path == "SKILL.md")
            .ok_or("Missing SKILL.md.")?;
        let bytes = STANDARD
            .decode(files.remove(i).data_base64)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            id: info.id,
            description: info.description,
            automatic: info.automatic,
            revision: Some(info.revision),
            bundled: info.bundled,
            files,
            markdown: String::from_utf8(bytes).map_err(|_| "SKILL.md must be UTF-8.")?,
        })
    }

    fn bundle(&self) -> Result<CatalogSkill, String> {
        let id = self.id.trim();
        let slug = id.strip_prefix("hird.").unwrap_or(id);
        let description = self.description.trim();
        if slug.is_empty() || description.is_empty() || self.markdown.trim().is_empty() {
            return Err("Enter an ID, description, and instructions.".into());
        }
        let mut files = self.files.clone();
        let body = if self.markdown.starts_with("---\n") || self.markdown.starts_with("---\r\n") {
            self.markdown.clone()
        } else {
            // A JSON string is also a YAML double-quoted scalar.
            let description = serde_json::to_string(description).map_err(|e| e.to_string())?;
            format!(
                "---\nname: {slug}\ndescription: {description}\n---\n\n{}",
                self.markdown
            )
        };
        let bytes = files
            .iter()
            .map(|f| {
                let padding = f
                    .data_base64
                    .bytes()
                    .rev()
                    .take_while(|b| *b == b'=')
                    .count();
                f.data_base64.len() / 4 * 3 - padding
            })
            .sum::<usize>();
        if bytes + body.len() > MAX_CATALOG_SKILL_BYTES {
            return Err("Skill files exceed 512 KiB.".into());
        }
        files.push(CatalogSkillFile {
            path: "SKILL.md".into(),
            data_base64: STANDARD.encode(body),
            executable: false,
        });
        Ok(CatalogSkill {
            info: CatalogSkillInfo {
                id: format!("hird.{slug}"),
                description: description.into(),
                automatic: self.automatic,
                revision: String::new(),
                bundled: false,
            },
            files,
        })
    }
}

enum Operation {
    Open,
    Save,
    Remove,
}

#[derive(Default)]
pub(crate) struct Settings {
    draft: Option<Draft>,
    imported: Option<mpsc::Receiver<Result<Option<Draft>, String>>>,
    pending: Option<(RpcId, Operation, Instant)>,
    confirmation: bool,
    notice: Option<(String, bool)>,
    reset: u64,
    editor_revision_shown: Option<u64>,
    editor_focused: bool,
    opener: Option<egui::Id>,
}

impl Settings {
    pub(crate) fn confirming_removal(&self) -> bool {
        self.confirmation && self.draft.is_some()
    }

    fn busy(&self) -> bool {
        self.imported.is_some() || self.pending.is_some()
    }

    fn edit(&mut self, draft: Option<Draft>) {
        self.draft = draft;
        self.notice = None;
        self.confirmation = false;
        self.reset = self.reset.wrapping_add(1);
    }

    fn start(&mut self, id: RpcId, operation: Operation) {
        self.pending = Some((id, operation, Instant::now() + Duration::from_secs(12)));
        self.notice = None;
    }

    fn open(&mut self, client: &mut Client, id: &str) {
        if !self.busy() {
            self.start(client.catalog_edit(id), Operation::Open);
        }
    }

    fn import(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.imported = Some(rx);
        self.notice = None;
        let pick = crate::platform::folder_picker("Choose a folder containing SKILL.md");
        std::thread::spawn(move || {
            let result = pick().map(|folder| import_folder(&folder))
                .transpose();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn save(&mut self, client: &mut Client) {
        if self.busy() {
            return;
        }
        let Some(draft) = &self.draft else { return };
        match draft.bundle() {
            Ok(skill) => {
                let request = CatalogSkillSave {
                    op_id: client.op_id(),
                    previous_revision: draft.revision.clone(),
                    skill,
                };
                self.start(client.catalog_save(request), Operation::Save);
            }
            Err(error) => self.notice = Some((error, true)),
        }
    }

    fn remove(&mut self, client: &mut Client) {
        if !self.confirmation || self.busy() {
            return;
        }
        let Some(draft) = &self.draft else { return };
        let Some(previous_revision) = draft.revision.clone().filter(|_| !draft.bundled) else {
            return;
        };
        let request = CatalogSkillRemove {
            op_id: client.op_id(),
            id: draft.id.clone(),
            previous_revision,
        };
        self.confirmation = false;
        self.start(client.catalog_remove(request), Operation::Remove);
    }

    pub(crate) fn upkeep(&mut self, client: &mut Client, ctx: &egui::Context) {
        if let Some(rx) = &self.imported {
            match rx.try_recv() {
                Ok(result) => {
                    self.imported = None;
                    match result {
                        Ok(Some(draft)) => self.edit(Some(draft)),
                        Ok(None) => {}
                        Err(error) => self.notice = Some((error, true)),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.imported = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some((id, result)) = client.take_catalog_reply()
            && self
                .pending
                .as_ref()
                .is_some_and(|(expected, _, _)| *expected == id)
            && let Some((_, operation, _)) = self.pending.take()
        {
            let result = result.and_then(|value| match operation {
                Operation::Open => serde_json::from_value::<CatalogSkillsResult>(value)
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.skill.ok_or_else(|| "No skill returned.".into()))
                    .and_then(Draft::opened)
                    .map(Some),
                Operation::Save => serde_json::from_value(value)
                    .map_err(|e| e.to_string())
                    .and_then(Draft::opened)
                    .map(Some),
                Operation::Remove => Ok(None),
            });
            match result {
                Ok(draft) => {
                    self.edit(draft);
                    match operation {
                        Operation::Save => self.notice = Some(("Skill saved.".into(), false)),
                        Operation::Remove => self.notice = Some(("Skill removed.".into(), false)),
                        Operation::Open => {}
                    }
                }
                Err(error) => self.notice = Some((error, true)),
            }
        }
        if let Some((_, _, deadline)) = self.pending {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.pending = None;
                client.catalog_list();
                self.notice = Some((
                    "The hub didn’t confirm the request. Refresh the catalog before retrying."
                        .into(),
                    true,
                ));
            } else {
                ctx.request_repaint_after(left);
            }
        }
    }
}

fn import_folder(folder: &Path) -> Result<Draft, String> {
    let mut dirs = vec![folder.to_path_buf()];
    let mut visited = 0;
    let mut size = 0;
    let mut markdown = None;
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.file_name() == ".git" {
                continue;
            }
            visited += 1;
            if visited > 256 {
                return Err("Choose a skill folder with up to 64 files.".into());
            }
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let path = entry.path();
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            if !kind.is_file() || files.len() + usize::from(markdown.is_some()) >= 64 {
                return Err("A skill may contain up to 64 regular files.".into());
            }
            let relative = path
                .strip_prefix(folder)
                .ok()
                .and_then(Path::to_str)
                .ok_or("Skill filenames must be UTF-8.")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            let file = fs::File::open(&path).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                file.metadata()
                    .map_err(|e| e.to_string())?
                    .permissions()
                    .mode()
                    & 0o100
                    != 0
            };
            #[cfg(not(unix))]
            let executable = false;
            let mut bytes = Vec::new();
            file.take((MAX_CATALOG_SKILL_BYTES - size + 1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            size += bytes.len();
            if size > MAX_CATALOG_SKILL_BYTES {
                return Err("Skill files exceed 512 KiB.".into());
            }
            if relative == "SKILL.md" {
                markdown = Some(String::from_utf8(bytes).map_err(|_| "SKILL.md must be UTF-8.")?);
            } else {
                files.push(CatalogSkillFile {
                    path: relative,
                    data_base64: STANDARD.encode(bytes),
                    executable,
                });
            }
        }
    }
    let markdown = markdown.ok_or("Choose the folder containing SKILL.md.")?;
    let frontmatter = markdown
        .strip_prefix("---")
        .and_then(|s| s.split_once("\n---"))
        .map_or("", |(front, _)| front);
    let value = |key: &str| -> Option<&str> {
        frontmatter
            .lines()
            .find_map(|line| {
                line.split_once(':')
                    .filter(|(k, _)| *k == key)
                    .map(|(_, v)| v.trim().trim_matches(['"', '\'']))
            })
            .filter(|v| !matches!(*v, "" | "|" | ">" | ">-" | "|-"))
    };
    let id = value("name")
        .or_else(|| folder.file_name().and_then(|s| s.to_str()))
        .unwrap_or_default()
        .to_owned();
    let description = value("description").unwrap_or_default().to_owned();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Draft {
        id,
        description,
        markdown,
        files,
        ..Default::default()
    })
}

/// Stable fake catalogue data for offscreen scenes and activation tests.
pub(crate) fn seed_demo_catalog(app: &mut HirdApp) {
    let Some(hub) = &app.demo else { return };
    let skills = [
        ("hird.release-notes", "Summarize changes for a release.", false, false),
        ("hird.review-changes", "Review a patch and call out regressions.", true, true),
    ].into_iter().map(|(id, description, automatic, bundled)| CatalogSkill {
        info: CatalogSkillInfo {
            id: id.into(), description: description.into(), automatic, revision: format!("fixture-{id}"), bundled,
        },
        files: vec![CatalogSkillFile {
            path: "SKILL.md".into(),
            data_base64: STANDARD.encode(format!("# {id}\n\n{description}")),
            executable: false,
        }],
    }).collect();
    hub.set_catalog_fixture(skills);
    app.catalog_settings.edit(None);
    app.catalog_settings.confirmation = false;
    app.client.catalog_list();
    app.pump_demo();
}

pub(crate) fn open_demo_editor(app: &mut HirdApp, existing: bool, remove: bool) {
    if existing {
        app.catalog_settings.open(&mut app.client, "hird.release-notes");
        app.pump_demo();
        app.catalog_settings.upkeep(&mut app.client, &app.ctx);
        app.catalog_settings.confirmation = remove;
    } else {
        app.catalog_settings.edit(Some(Draft::default()));
    }
}

pub(crate) fn demo_long_editor(app: &mut HirdApp) {
    if let Some(draft) = &mut app.catalog_settings.draft {
        draft.description = "Summarize release changes, list any migration steps and known issues, and double-check that the notes match the version and the artifacts shipped in this release.".into();
        draft.markdown = (0..27).map(|i| format!("Line {}. Describe the change and verify its behaviour on the target.\n", i + 1)).collect();
    }
}

fn action(id: &str, label: &str, enabled: bool) -> Value {
    json!({ "id": id, "label": label, "enabled": enabled })
}

pub(crate) fn settings_view(app: &HirdApp) -> Value {
    use hird_core::settings::skills as model;
    let settings = &app.catalog_settings;
    let native = app.ui.platform != hird_core::input::Platform::Android;
    let unavailable = model::unavailable(app.client.state.hub.attached, settings.busy());
    let enabled = unavailable.is_none();
    let mut rows: Vec<_> = model::rows(&app.client.state.catalog_skills, unavailable).into_iter().map(|skill| {
        let base = format!("settings.row.skill.{}", skill.id);
        let mut edit = action("catalog.open", model::OPEN_SKILL, enabled);
        edit["values"] = json!({ "id": skill.id });
        let mut row = json!({ "id": skill.id, "label": skill.id, "detail": skill.description, "status": skill.mode });
        if native {
            edit["detail"] = json!(skill.unavailable);
            edit["anchor"] = json!(format!("{base}.action.edit"));
            edit["kind"] = json!("quiet");
            row["anchor"] = json!(base);
            row["layout"] = json!("setting");
            row["nameAction"] = edit.clone();
            row["skillLayout"] = json!(model::SKILL_ROW_LAYOUT);
        }
        row["actions"] = json!([edit]);
        row
    }).collect();
    if let Some(error) = &app.client.state.catalog_error {
        rows.push(json!({ "id": "error", "status": error, "tone": "error" }));
    }
    if let Some((notice, is_error)) = &settings.notice {
        rows.push(json!({ "id": "notice", "status": notice, "tone": if *is_error { "error" } else { "" } }));
    }
    if settings.busy() {
        rows.push(json!({ "id": "busy", "status": "Working…" }));
    }
    let header = model::HEADER_CONTROLS.into_iter().map(|(id, label)| {
        let mut control = action(&format!("catalog.{id}"), label, enabled);
        if native {
            control["kind"] = json!("quiet");
            control["anchor"] = json!(format!("settings.section.catalog.action.{id}"));
            control["detail"] = json!(unavailable);
        }
        control
    }).collect::<Vec<_>>();
    let mut catalog = json!({ "id": "catalog", "title": model::CATALOG, "detail": GUIDANCE, "rows": rows,
        "actions": header });
    if native {
        catalog["kind"] = json!("setting");
        catalog["inlineActions"] = json!(true);
        catalog["anchor"] = json!("settings.section.catalog");
        catalog["skillLayout"] = json!(model::SKILL_ROW_LAYOUT);
    }
    let mut sections = vec![catalog];
    if let Some(d) = &settings.draft {
        let mut actions = vec![
            json!({ "id": "catalog.save", "label": model::SAVE_SKILL, "enabled": enabled, "kind": "primary", "submit": true }),
            action("catalog.close", model::CLOSE_EDITOR, enabled),
        ];
        if !d.bundled && d.revision.is_some() {
            if settings.confirmation && !native {
                actions.push(action("catalog.remove", "Confirm removal", enabled));
                actions.push(action("catalog.keep", "Cancel", enabled));
            } else {
                actions.push(action("catalog.confirm", model::REMOVE_SKILL, enabled));
            }
        }
        let mut fields = vec![
            json!({ "id": model::SKILL_ID.id, "label": model::SKILL_ID.label, "value": d.id, "placeholder": model::SKILL_ID.placeholder,
                "enabled": enabled && d.revision.is_none(), "required": true }),
            json!({ "id": model::DESCRIPTION.id, "label": model::DESCRIPTION.label, "value": d.description, "enabled": enabled,
                "required": true, "type": "textarea", "height": 64, "maxLength": 240 }),
            json!({ "id": "activation", "label": model::ACTIVATION, "type": if native { "selector" } else { "radio" }, "menu": "skillActivation",
                "enabled": enabled, "value": if d.automatic { "auto" } else { "manual" },
                "options": [action("manual", model::mode(false), true), action("auto", model::mode(true), true)] }),
            json!({ "id": model::MARKDOWN.id, "label": model::MARKDOWN.label, "type": "textarea", "value": d.markdown, "height": 300,
                "enabled": enabled, "required": true, "maxLength": MAX_CATALOG_SKILL_BYTES }),
        ];
        let mut title = "Skill editor";
        if native {
            title = if d.revision.is_some() { model::EDIT_SKILL } else { model::NEW_SKILL };
            for (index, field) in [(0, model::SKILL_ID), (1, model::DESCRIPTION), (3, model::MARKDOWN)] {
                fields[index]["anchor"] = json!(format!("settings.flow.skillEditor.field.{}", field.id));
                fields[index]["editorField"] = json!(field);
            }
            fields[2]["anchor"] = json!(model::ACTIVATION_ANCHOR);
            for (control, id) in actions.iter_mut().zip(["save", "close", "remove"]) {
                control["anchor"] = json!(format!("settings.flow.skillEditor.action.{id}"));
                control["detail"] = json!(unavailable);
                if id != "save" {
                    control["kind"] = json!("quiet");
                }
            }
            actions[1]["cancel"] = json!(true);
        }
        let mut editor = json!({ "id": "catalog-editor", "title": title, "rows": [{
            "id": "form", "layout": "form", "resetKey": settings.reset.to_string(),
            "detail": model::file_summary(d.files.len()), "fields": fields, "actions": actions,
        }] });
        if native {
            editor["kind"] = json!("panel");
            editor["anchor"] = json!("settings.flow.skillEditor");
            editor["focus"] = json!(true);
            editor["editorLayout"] = json!(model::EDITOR_LAYOUT);
            editor["rows"][0]["editorLayout"] = json!(model::EDITOR_LAYOUT);
        }
        sections.push(editor);
    }
    json!({ "sections": sections })
}

pub(crate) fn removal_dialog(app: &HirdApp) -> Option<hird_core::dialog_view::DialogView> {
    use hird_core::settings::skills as model;
    let settings = &app.catalog_settings;
    let draft = settings.draft.as_ref().filter(|d| settings.confirmation && !d.bundled && d.revision.is_some())?;
    Some(model::remove_dialog(&draft.id, model::unavailable(app.client.state.hub.attached, settings.busy())))
}

pub(crate) fn cancel_removal(app: &mut HirdApp) {
    app.catalog_settings.confirmation = false;
}

pub(crate) fn settings_command(app: &mut HirdApp, id: &str, values: &Value) -> Result<(), String> {
    let settings = &mut app.catalog_settings;
    let client = &mut app.client;
    if settings.busy() || !client.state.hub.attached {
        return Ok(());
    }
    let field = |key: &str| values[key].as_str().unwrap_or_default().to_owned();
    match id {
        "catalog.new" => settings.edit(Some(Draft::default())),
        "catalog.open" => settings.open(client, &field("id")),
        "catalog.import" => settings.import(&app.ctx),
        "catalog.refresh" => client.catalog_list(),
        "catalog.close" => settings.edit(None),
        "catalog.confirm" => settings.confirmation = true,
        "catalog.keep" => settings.confirmation = false,
        "catalog.remove" => settings.remove(client),
        "catalog.save" => {
            let Some(draft) = &mut settings.draft else {
                return Ok(());
            };
            if draft.revision.is_none() {
                draft.id = field("skillId");
            }
            draft.description = field("description");
            draft.automatic = field("activation") == "auto";
            draft.markdown = field("markdown");
            settings.save(client);
        }
        _ => return Err("Unknown catalog command.".into()),
    }
    Ok(())
}
