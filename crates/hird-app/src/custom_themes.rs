//! Custom palettes, import, and the native and tool theme previews.
use super::{
    app::HirdApp,
    theme::{Palette, ThemeChoice},
};
use crate::theme_capture::{Capture, ThemeInput};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use egui::{self, Color32};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Read,
    sync::{Arc, mpsc},
};
use hird_core::{
    display::Renderer,
    settings::Page,
    themes::{Base, MAX_BYTES, Theme},
};
use hird_protocol::{
    ThemeAction, ThemeCallResult,
    rpc::{ErrorCode, ErrorObject, RpcId},
};

impl Palette {
    pub(crate) fn wpf_colors(self) -> Value {
        let panel = self.on_panel();
        let raised = self.on_raised();
        let rgb = |c: Color32| u32::from_be_bytes([0, c.r(), c.g(), c.b()]);
        let [r, g, b, a] = self.scrim.to_srgba_unmultiplied();
        let mut v = json!({"dark":self.dark,"HirdScrim":u32::from_be_bytes([a, r, g, b]),"HirdCanvas":rgb(self.bg),"HirdPanel":rgb(self.panel),"HirdCard":rgb(self.raised),
        "HirdRaised":rgb(self.raised),"HirdInput":rgb(self.faint),"HirdRule":rgb(self.border),"HirdText":rgb(self.text),
        "HirdMuted":rgb(self.text2),"HirdUnavailable":rgb(self.unavailable),"HirdAccent":rgb(self.primary),"HirdOnAccent":rgb(self.on_primary),"HirdLink":rgb(self.text),
        "HirdSelected":rgb(self.selected),"HirdHover":rgb(self.hover),"HirdPressed":rgb(self.pressed),"HirdSelectedHover":rgb(self.selected_hover),"HirdAccentHover":rgb(self.primary_hover),"HirdAccentPressed":rgb(self.primary_pressed),"HirdMulti":rgb(self.multi),"HirdFocus":rgb(self.focus),"HirdUnseen":rgb(self.unseen),"HirdWarning":rgb(self.needs),"HirdFailure":rgb(self.failed),
        "HirdSuccess":rgb(self.done),"HirdUser":rgb(self.user_bg),"HirdFast":rgb(self.fast),"HirdUltrafast":rgb(self.ultrafast),"HirdShell":rgb(self.shell),
        "HirdCodeKeyword":rgb(self.code_keyword),"HirdCodeString":rgb(self.code_string),"HirdCodeComment":rgb(self.code_comment),
        "HirdCodeNumber":rgb(self.code_number),"HirdCodeType":rgb(self.code_type),"HirdDiffAdded":rgb(self.diff_added),
        "HirdDiffRemoved":rgb(self.diff_removed),"HirdDiffAddWord":rgb(self.diff_add_word),"HirdDiffDelWord":rgb(self.diff_del_word),
        "HirdUnread":rgb(self.unseen)});
        // The filled danger button's fill states and ink.
        for (k, c) in [("HirdFailureHover", self.failed_hover), ("HirdFailurePressed", self.failed_pressed), ("HirdOnFailure", self.on_failed), ("HirdRaisedHover", self.raised_hover), ("HirdRaisedPressed", self.raised_pressed)] {
            v[k] = json!(rgb(c));
        }
        for (name, fill) in [
            ("HirdCode", self.code_bg), ("HirdSelection", self.selection_bg),
            ("HirdGitAdded", self.git_added), ("HirdGitDeleted", self.git_deleted),
            ("HirdGitModified", self.git_modified),
            ("HirdPanelInput", panel.faint), ("HirdPanelCode", panel.code_bg),
            ("HirdRaisedInput", raised.faint), ("HirdRaisedCode", raised.code_bg),
        ] {
            v[name] = json!(rgb(fill));
        }
        v
    }
}

struct Cached {
    capture: Capture,
}

type Completed = Result<Cached, String>;
type CaptureJob = (String, mpsc::Receiver<Result<Capture, String>>);

#[derive(Default)]
pub(crate) struct Import {
    file: Option<mpsc::Receiver<Result<Option<Theme>, String>>>,
    previews: Vec<(RpcId, String, ThemeCallResult)>,
    queued: VecDeque<(String, ThemeInput, bool)>,
    job: Option<CaptureJob>,
    cache: VecDeque<(String, Completed)>,
    pub(crate) error: Option<String>,
    /// A theme sent to the hub (P445): its import token.
    pending: Option<u64>,
    export: Option<mpsc::Receiver<Result<bool, String>>>,
}

fn key(input: &ThemeInput, wpf: bool) -> String {
    let theme = match input {
        ThemeInput::BuiltIn(choice) => choice.id().to_owned(),
        ThemeInput::Custom(theme) => serde_json::to_string(theme).expect("serializable theme"),
    };
    format!("{}:{theme}", if wpf { "wpf" } else { "egui" })
}

impl Import {
    /// A file the picker answered with, as the import thread hands it over (tests).
    #[cfg(test)]
    pub(crate) fn picked(&mut self, result: Result<Option<Theme>, String>) {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(result);
        self.file = Some(rx);
    }

    /// Whether a theme is being picked or is on its way to the hub.
    pub(crate) fn importing(&self) -> bool {
        self.file.is_some() || self.pending.is_some()
    }

    pub(crate) fn exporting(&self) -> bool {
        self.export.is_some()
    }

    fn cached(&self, key: &str) -> Option<&Completed> {
        self.cache
            .iter()
            .find_map(|(name, preview)| (name == key).then_some(preview))
    }

    fn schedule(&mut self, input: ThemeInput, wpf: bool, priority: bool) -> String {
        let key = key(&input, wpf);
        if self.cached(&key).is_some()
            || self
                .job
                .as_ref()
                .is_some_and(|(running, _)| *running == key)
        {
            return key;
        }
        if priority {
            self.queued.retain(|(queued, _, _)| *queued != key);
            self.queued.push_front((key.clone(), input, wpf));
        } else if !self.queued.iter().any(|(queued, _, _)| *queued == key) {
            self.queued.push_back((key.clone(), input, wpf));
        }
        key
    }

    fn pump(&mut self, ctx: &egui::Context) {
        if let Some((name, rx)) = self.job.take() {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => self.job = Some((name, rx)),
                result => {
                    let completed = result
                        .unwrap_or_else(|_| Err("Preview renderer stopped.".into()))
                        .map(|capture| Cached { capture });
                    self.cache.push_back((name, completed));
                }
            }
        }
        if self.job.is_none()
            && let Some((name, input, wpf)) = self.queued.pop_front()
        {
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            self.job = Some((name, rx));
            std::thread::spawn(move || {
                let _ = tx.send(crate::theme_capture::generate(input, wpf));
                ctx.request_repaint();
            });
        }
    }

    fn prune(&mut self, catalog: &hird_core::themes::Catalog, wpf: bool) {
        let valid: Vec<_> = catalog
            .entries
            .values()
            .map(|theme| key(&ThemeInput::Custom(theme.clone()), wpf))
            .collect();
        let keep = |name: &String| {
            name.ends_with(":dark")
                || name.ends_with(":light")
                || valid.contains(name)
                || self.previews.iter().any(|(_, request, _)| request == name)
        };
        self.cache.retain(|(name, _)| keep(name));
        self.queued.retain(|(name, _, _)| keep(name));
    }

    pub(crate) fn wpf_card(&self, theme: &Theme, selected: bool) -> Value {
        let key = key(&ThemeInput::Custom(theme.clone()), true);
        let preview = self.cached(&key);
        json!({
            "name": theme.name, "selected": selected,
            "imagePath": preview.and_then(|p| p.as_ref().ok()).map(|p| p.capture.tile.to_string_lossy()),
            "status": match preview { Some(Ok(_)) => "", Some(Err(_)) => "Preview unavailable", None => "Rendering preview…" },
            "error": preview.and_then(|p| p.as_ref().err()),
        })
    }
}

/// A theme name is a label, not a path. Avoid Windows device names too.
fn export_filename(name: &str) -> String {
    let name = name.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| stem.strip_prefix(*prefix)
            .is_some_and(|suffix| matches!(suffix, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")));
    if reserved { format!("_{name}.json") } else { format!("{name}.json") }
}

impl HirdApp {
    pub(crate) fn export_theme(&mut self, name: &str) -> Result<(), String> {
        if self.theme_import.exporting() || self.theme_import.importing() {
            return Err("A theme file dialog is already open.".into());
        }
        let theme = self.ui.themes.entries.get(name).cloned().ok_or("Theme not found.")?;
        let (tx, rx) = mpsc::channel();
        self.theme_import.export = Some(rx);
        self.theme_import.error = None;
        let ctx = self.ctx.clone();
        #[cfg(test)]
        let probe = crate::platform::test_hooks();
        std::thread::spawn(move || {
            let save = || {
                let bytes = theme.export_json()?;
                let name = export_filename(&theme.name);
                crate::platform::save_with(
                    &name,
                    Some(crate::platform::Filter { name: "HIRD theme", extensions: &["json"] }),
                    |path| std::fs::write(path, &bytes),
                ).map_err(|e| e.to_string())
            };
            #[cfg(test)]
            let result = if let Some(probe) = probe {
                crate::platform::with_test_hooks(probe, save)
            } else { save() };
            #[cfg(not(test))]
            let result = save();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        Ok(())
    }

    pub(crate) fn import_theme(&mut self) {
        if self.theme_import.importing() || self.theme_import.exporting() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.theme_import.file = Some(rx);
        let ctx = self.ctx.clone();
        let pick = crate::platform::file_picker(
            None, Some(crate::platform::Filter { name: "HIRD theme", extensions: &["json"] }),
        );
        std::thread::spawn(move || {
            let result = (|| {
                let Some(path) = pick() else {
                    return Ok(None);
                };
                let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
                if !file.metadata().map_err(|e| e.to_string())?.is_file() {
                    return Err("Choose a regular JSON file.".into());
                }
                let mut bytes = Vec::new();
                file.take(MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| e.to_string())?;
                Theme::parse(&bytes).map(Some)
            })();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    /// The hub's answer to a theme import (P445): the stored library, applied here as stored;
    /// or why not, shown under Custom themes. An import whose answer was lost is not sent again.
    pub(crate) fn theme_import_outcome(&mut self, outcome: hird_core::client::ImportOutcome) {
        if self.theme_import.pending != Some(outcome.token) {
            return;
        }
        self.theme_import.pending = None;
        match outcome.result {
            Ok(stored) => {
                if let (Some(key), Some(value)) = (stored.get("key").and_then(Value::as_str), stored.get("value")) {
                    self.apply_stored_prefs(&[(key.to_owned(), value.clone())]);
                }
                self.theme_import.error = None;
            }
            Err(failure) => self.theme_import.error = Some(failure.message),
        }
        self.ctx.request_repaint();
    }

    pub(crate) fn select_theme(&mut self, name: &str) -> Result<(), String> {
        self.ui.theme = match name {
            "dark" => ThemeChoice::Dark,
            "light" => ThemeChoice::Light,
            "system" => ThemeChoice::System,
            _ if self.ui.themes.entries.contains_key(name) => {
                Arc::make_mut(&mut self.ui.themes).selected = name.to_owned();
                ThemeChoice::Custom
            }
            _ => return Err(format!("Unknown theme {name}.")),
        };
        self.ctx.request_repaint();
        Ok(())
    }

    fn theme_result(&self) -> ThemeCallResult {
        let builtins = ["system", "dark", "light"];
        let selected = match self.ui.theme {
            ThemeChoice::Dark => "dark",
            ThemeChoice::Light => "light",
            ThemeChoice::System => "system",
            ThemeChoice::Custom => &self.ui.themes.selected,
        };
        ThemeCallResult {
            selected: selected.into(),
            themes: builtins
                .into_iter()
                .map(String::from)
                .chain(self.ui.themes.entries.keys().cloned())
                .collect(),
            png: None,
        }
    }

    fn handle_theme(
        &mut self,
        id: &RpcId,
        action: ThemeAction,
    ) -> Result<Option<ThemeCallResult>, String> {
        match action {
            ThemeAction::List(_) => {}
            ThemeAction::Select(p) => self.select_theme(&p.name)?,
            ThemeAction::Import(p) => Arc::make_mut(&mut self.ui.themes)
                .import(Theme::parse(p.json.as_bytes())?, p.overwrite)?,
            ThemeAction::Preview(p) => {
                let input = match p.name.as_str() {
                    "dark" => ThemeInput::BuiltIn(ThemeChoice::Dark),
                    "light" => ThemeInput::BuiltIn(ThemeChoice::Light),
                    "system" => ThemeInput::BuiltIn(
                        if self.ctx.system_theme() == Some(egui::Theme::Light) {
                            ThemeChoice::Light
                        } else {
                            ThemeChoice::Dark
                        },
                    ),
                    name => ThemeInput::Custom(
                        self.ui
                            .themes
                            .entries
                            .get(name)
                            .cloned()
                            .ok_or("Unknown theme.")?,
                    ),
                };
                if self.theme_import.previews.len() >= 2 {
                    return Err("Theme preview is busy.".into());
                }
                let wpf = self.display.in_use.renderer == Renderer::WindowsWpf;
                let key = self.theme_import.schedule(input, wpf, true);
                self.theme_import
                    .previews
                    .push((id.clone(), key, self.theme_result()));
                return Ok(None);
            }
            ThemeAction::Unknown(_) => return Err("Unknown theme operation.".into()),
        }
        Ok(Some(self.theme_result()))
    }

    pub(crate) fn theme_upkeep(&mut self) {
        if let Some(rx) = self.theme_import.export.take() {
            match rx.try_recv() {
                Ok(result) => self.theme_import.error = result.err(),
                Err(mpsc::TryRecvError::Empty) => self.theme_import.export = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => self.theme_import.error = Some("Theme export stopped.".into()),
            }
        }
        if let Some(result) = self
            .theme_import
            .file
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            self.theme_import.file = None;
            self.theme_import.error = result
                .and_then(|t| {
                    if let Some(t) = t.as_ref().filter(|_| self.client.state.hub.attached) {
                        // Attached to a hub: it validates and keeps the theme for every client
                        // (P445), and the answer applies it here.
                        let json = serde_json::to_string(t).map_err(|e| e.to_string())?;
                        self.theme_import.pending = Some(self.client.import_theme(&json));
                    } else if let Some(t) = t {
                        let name = t.name.clone();
                        Arc::make_mut(&mut self.ui.themes).import(t, false)?;
                        self.select_theme(&name)?;
                    }
                    Ok(())
                })
                .err();
        }
        let reply = |result: Result<ThemeCallResult, String>| {
            result
                .map(|r| json!(r))
                .map_err(|e| ErrorObject::new(ErrorCode::InvalidParams, e))
        };
        for (id, call) in std::mem::take(&mut self.client.theme_calls) {
            match self.handle_theme(&id, call.action) {
                Ok(None) => {}
                Ok(Some(result)) => {
                    self.persist_prefs();
                    self.client.answer_window_call(id, Ok(json!(result)));
                }
                Err(message) => self.client.answer_window_call(id, reply(Err(message))),
            }
        }
        let wpf = self.display.in_use.renderer == Renderer::WindowsWpf;
        self.theme_import.prune(&self.ui.themes, wpf);
        if wpf && self.ui.settings && self.ui.settings_page == Page::Appearance {
            for theme in self.ui.themes.entries.values() {
                self.theme_import
                    .schedule(ThemeInput::Custom(theme.clone()), wpf, false);
            }
        }
        self.theme_import.pump(&self.ctx);
        for (id, key, mut result) in std::mem::take(&mut self.theme_import.previews) {
            if let Some(capture) = self.theme_import.cached(&key) {
                let outcome = match capture {
                    Ok(cached) => {
                        result.png = Some(STANDARD.encode(&cached.capture.full));
                        Ok(result)
                    }
                    Err(error) => Err(error.clone()),
                };
                self.client.answer_window_call(id, reply(outcome));
            } else {
                self.theme_import.previews.push((id, key, result));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_core::prefs::{UiPrefs, keys};
    #[test]
    fn imported_colors_apply_in_both_renderers_and_survive_restart() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let action = |v| serde_json::from_value::<ThemeAction>(v).unwrap();
        let id = RpcId::Number(1);
        let theme =
            r##"{"name":"Oasis","base":"light","colors":{"bg":"#cceedd","primary":"#334433"}}"##;
        let import = action(json!({"kind":"import","json":theme,"overwrite":false,"opId":"1"}));
        app.handle_theme(&id, import.clone()).unwrap();
        assert!(app.handle_theme(&id, import).is_err());
        app.handle_theme(
            &id,
            action(json!({"kind":"select","name":"Oasis","opId":"2"})),
        )
        .unwrap();
        crate::app::tests::window_frame(&ctx, &mut app, Default::default());
        let p = app.p;
        assert!(!p.dark);
        assert_eq!(p.bg, Color32::from_rgb(0xcc, 0xee, 0xdd));
        assert_eq!(p.wpf_colors()["HirdCanvas"], 0xcceedd);
        let [r, g, b, a] = p.scrim.to_srgba_unmultiplied();
        assert_eq!(p.wpf_colors()["HirdScrim"], u32::from_be_bytes([a, r, g, b]));
        assert_eq!(crate::theme::visuals(&p).panel_fill, p.bg);
        let mut loaded = UiPrefs::default();
        let saved = app.ui.prefs().value(keys::THEME);
        #[cfg(feature = "hub")]
        let saved = {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("cache.sqlite");
            hird_hub::cache::Cache::open(&path)
                .unwrap()
                .set_ui_state(keys::THEME, &saved)
                .unwrap();
            hird_hub::cache::Cache::open_read_only(&path)
                .unwrap()
                .ui_state(keys::THEME)
                .unwrap()
                .unwrap()
        };
        loaded.load(keys::THEME, &saved);
        assert_eq!(loaded.theme, ThemeChoice::Custom);
        assert_eq!(loaded.themes, app.ui.themes);
        let updated = theme.replace("cceedd", "123456");
        app.handle_theme(
            &id,
            action(json!({"kind":"import","json":updated,"overwrite":true,"opId":"3"})),
        )
        .unwrap();
        crate::app::tests::window_frame(&ctx, &mut app, Default::default());
        assert_eq!(
            ctx.global_style().visuals.panel_fill,
            Color32::from_rgb(0x12, 0x34, 0x56)
        );
        app.handle_theme(&id, action(json!({"kind":"preview","name":"dark"})))
            .unwrap();
        assert_eq!(app.theme_result().selected, "Oasis");
        assert_eq!(app.theme_import.previews.len(), 1);
        assert_eq!(app.theme_import.queued.len(), 1);
    }
    #[test]
    fn validation_rejects_invalid_theme_files() {
        for s in [
            r##"{"name":" x","colors":{}}"##,
            r##"{"name":"light","colors":{}}"##,
            r##"{"name":"x","colors":{"typo":"#ffffff"}}"##,
            r#"{"name":"x","colors":{"text":"red"}}"#,
            r#"{"name":"x","base":"auto","colors":{}}"#,
        ] {
            assert!(Theme::parse(s.as_bytes()).is_err());
        }
        assert!(Theme::parse(&vec![b' '; MAX_BYTES + 1]).is_err());
    }
}

#[cfg(test)]
mod export_tests {
    use super::*;

    struct SaveProbe {
        expected: Theme,
        answer: Result<bool, &'static str>,
    }

    impl crate::platform::PlatformHooks for SaveProbe {
        fn save_file(&self, name: &str, filter: Option<crate::platform::Filter<'_>>, staged: &std::path::Path) -> std::io::Result<bool> {
            assert_eq!(name, "Harbor.json");
            assert_eq!(filter.unwrap().extensions, &["json"]);
            let saved = std::fs::read(staged).unwrap();
            assert_eq!(Theme::parse(&saved).unwrap(), self.expected);
            self.answer.map_err(std::io::Error::other)
        }
    }

    #[test]
    fn export_of_an_unselected_theme_keeps_library_and_releases_busy_state() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        let theme = Theme::parse(br##"{"name":"Harbor","base":"light","colors":{"bg":"#abcdef"}}"##).unwrap();
        let other = Theme::parse(br#"{"name":"Other","colors":{}}"#).unwrap();
        let catalog = Arc::make_mut(&mut app.ui.themes);
        catalog.import(other, false).unwrap();
        catalog.import(theme.clone(), false).unwrap();
        let before = app.ui.themes.clone();
        for answer in [Ok(true), Ok(false), Err("save failed")] {
            let probe = Arc::new(SaveProbe { expected: theme.clone(), answer });
            crate::platform::with_test_hooks(probe, || app.export_theme("Harbor")).unwrap();
            assert!(app.theme_import.exporting());
            assert!(app.export_theme("Harbor").is_err());
            // Wait only in the test, then hand the result back to ordinary upkeep.
            let result = app.theme_import.export.take().unwrap().recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            let (tx, rx) = mpsc::channel();
            tx.send(result).unwrap();
            app.theme_import.export = Some(rx);
            app.theme_upkeep();
            assert!(!app.theme_import.exporting());
            assert_eq!(app.theme_import.error.as_deref(), answer.err());
            assert_eq!(app.ui.themes, before);
        }
    }

    #[test]
    fn export_filename_is_a_safe_label() {
        assert_eq!(export_filename("Harbor"), "Harbor.json");
        assert_eq!(export_filename("A/B"), "A_B.json");
        assert_eq!(export_filename("CON"), "_CON.json");
        assert_eq!(export_filename("lpt1.v2"), "_lpt1.v2.json");
    }
}
