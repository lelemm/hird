//! Window-local font discovery, import, and loading off the UI thread.
use egui::{self, FontData, FontDefinitions, FontFamily};
use fontdb::{Database, Source};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hird_core::client::{HubFont, ImportOutcome};
use hird_core::prefs::FontPrefs;

pub(crate) use hird_core::settings::appearance::{
    CODE_SAMPLE, NORMAL_SAMPLE as SAMPLE, SYMBOL_SAMPLE as NERD_SAMPLE,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Normal,
    Code,
}

impl Role {
    pub(crate) fn get(self, prefs: &FontPrefs) -> &str {
        match self {
            Self::Normal => &prefs.normal,
            Self::Code => &prefs.code,
        }
    }

    pub(crate) fn set(self, prefs: &mut FontPrefs, value: String) {
        match self {
            Self::Normal => prefs.normal = value,
            Self::Code => prefs.code = value,
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Choice {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) native: NativeFont,
}

#[derive(Clone, Default, Serialize)]
pub(crate) struct NativeFont {
    /// The family name (empty: the bundled default). The dashboard page asks for it by name.
    pub(crate) name: String,
    folder: Option<PathBuf>,
}

struct Face {
    native: NativeFont,
    regular: fontdb::ID,
    bold: fontdb::ID,
}

type Preview = (Role, String);

enum Request {
    Apply(FontPrefs, Option<Preview>),
    /// Pick a font file; `hub`: send it to the hub (P445) instead of keeping it here.
    Import(Role, bool),
    /// The hub's fonts: load the ones already in this computer's folder, answer the others.
    Sync(Vec<HubFont>),
    /// A hub font copied here (`bytes`), or already in the folder (`None`): load it, and
    /// select it for `select`.
    Have(HubFont, Option<Vec<u8>>, Option<Role>),
}
enum Reply {
    Catalog(Vec<Choice>),
    Applied(FontPrefs, Option<Preview>, FontDefinitions, [NativeFont; 2]),
    Imported(Role, String),
    Error(String),
    /// A picked font for the hub: its name, size and base64 pieces.
    Upload(Role, String, u64, Vec<String>),
    /// Hub fonts this computer's folder lacks.
    Missing(Vec<HubFont>),
    /// The picker was closed without a file.
    Cancelled,
}

/// A hub font being copied here: what is known of it and the bytes so far.
type Fetch = (HubFont, Vec<u8>);

#[derive(Default)]
pub(crate) struct Fonts {
    worker: Option<(mpsc::Sender<Request>, mpsc::Receiver<Reply>)>,
    requested: FontPrefs,
    preview: Option<Preview>,
    requested_preview: Option<Preview>,
    loaded_preview: Option<Preview>,
    pub(crate) choices: Vec<Choice>,
    pub(crate) catalog_ready: bool,
    pub(crate) native: [NativeFont; 2],
    pub(crate) error: Option<String>,
    /// A font sent to the hub: its import token and the control it is for (P445).
    uploading: Option<(u64, Role)>,
    /// A font the hub stored for this window's import: selected once it is here.
    select: Option<(String, Role)>,
    /// Hub fonts to copy here, and the one being read.
    missing: Vec<HubFont>,
    fetching: Option<Fetch>,
    /// A picked font for the hub, to send.
    pending_upload: Option<(Role, String, u64, Vec<String>)>,
    /// The embedder draws only with its own fonts (the Android app, P445): the hub's fonts are
    /// listed, never copied here.
    list_only: bool,
    /// The worker's catalog, and the hub's fonts listed without their files.
    catalog: Vec<Choice>,
    listed: Vec<Choice>,
    /// A font imported while listing only: selected at the next pump.
    imported: Option<(Role, String)>,
}

/// The choices a hub's fonts give, named as this window's list names an imported font.
fn listed_choices(fonts: &[HubFont]) -> Vec<Choice> {
    fonts
        .iter()
        .flat_map(|font| font.families.iter().map(move |family| Choice {
            id: format!("import:{}:{family}", font.id),
            label: format!("{family} (imported)"),
            native: NativeFont { name: family.clone(), folder: None },
        }))
        .collect()
}

#[cfg(test)]
pub(crate) struct SettingsFontWorker {
    commands: mpsc::Receiver<Request>,
    replies: mpsc::Sender<Reply>,
}

#[cfg(test)]
impl SettingsFontWorker {
    pub(crate) fn take_import(&self) -> Option<Role> {
        self.commands.try_iter().find_map(|request| match request {
            Request::Import(role, _) => Some(role),
            _ => None,
        })
    }

    pub(crate) fn take_preview(&self) -> Option<(Role, String)> {
        self.commands.try_iter().find_map(|request| match request {
            Request::Apply(_, preview) => preview,
            _ => None,
        })
    }

    pub(crate) fn reply_imported(&self, role: Role, key: &str) {
        self.replies.send(Reply::Imported(role, key.to_owned())).unwrap();
    }
}

impl Fonts {
    /// Whether the embedder draws text with the chosen fonts (`shell.customFonts`, P445).
    /// Without, the hub's fonts are listed and never copied here.
    pub(crate) fn set_renders(&mut self, renders: bool) {
        self.list_only = !renders;
        self.missing.clear();
        self.fetching = None;
    }

    /// The worker's catalog with the listed hub fonts it lacks, by label.
    fn merge_choices(&mut self) {
        let mut choices = self.catalog.clone();
        choices.extend(self.listed.iter().filter(|l| !self.catalog.iter().any(|c| c.id == l.id)).cloned());
        choices.sort_by_cached_key(|choice| choice.label.to_lowercase());
        self.choices = choices;
    }

    pub(crate) fn start(&mut self, ctx: &egui::Context) {
        if self.worker.is_some() {
            return;
        }
        let (send, commands) = mpsc::channel();
        let (events, recv) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            worker(commands, |reply| {
                let _ = events.send(reply);
                ctx.request_repaint();
            })
        });
        self.worker = Some((send, recv));
    }

    #[cfg(test)]
    pub(crate) fn settings_test_worker(&mut self) -> SettingsFontWorker {
        let (send, commands) = mpsc::channel();
        let (replies, recv) = mpsc::channel();
        self.worker = Some((send, recv));
        SettingsFontWorker { commands, replies }
    }

    /// **Import font…**: through the hub when attached to one (`hub`), so every client gets
    /// it (P445); kept here otherwise (the demo). One import at a time.
    pub(crate) fn import(&mut self, role: Role, hub: bool, ctx: &egui::Context) {
        self.start(ctx);
        if self.uploading.is_some() {
            return;
        }
        self.error = None;
        if hub {
            // Token 0 is never an import's: it holds the place while the picker is open.
            self.uploading = Some((0, role));
        }
        self.send(Request::Import(role, hub));
    }

    /// Takes an import's outcome when it is this font import's; answers it back otherwise.
    pub(crate) fn import_outcome(&mut self, outcome: ImportOutcome) -> Option<ImportOutcome> {
        let Some((token, role)) = self.uploading.filter(|(token, _)| *token == outcome.token) else { return Some(outcome) };
        debug_assert_eq!(token, outcome.token);
        self.uploading = None;
        match outcome.result.map(serde_json::from_value::<HubFont>) {
            Ok(Ok(font)) if self.list_only => {
                // Not copied here: selected by the name the hub's list gives it.
                let choices = listed_choices(std::slice::from_ref(&font));
                self.imported = choices.first().map(|c| (role, c.id.clone()));
                for choice in choices {
                    if !self.listed.iter().any(|l| l.id == choice.id) {
                        self.listed.push(choice);
                    }
                }
                self.merge_choices();
            }
            Ok(Ok(font)) => {
                self.select = Some((font.id.clone(), role));
                // Here already (the hub's own computer), or copied once `hub/fonts/changed`
                // lists it.
                self.send(Request::Have(font, None, Some(role)));
            }
            Ok(Err(e)) => self.error = Some(e.to_string()),
            Err(failure) => self.error = Some(failure.message),
        }
        None
    }

    /// Whether a font is on its way to the hub.
    pub(crate) fn importing(&self) -> bool {
        self.uploading.is_some()
    }

    fn send(&self, request: Request) {
        if let Some((send, _)) = &self.worker {
            let _ = send.send(request);
        }
    }

    /// The hub's side (P445): sends a picked font, follows its import, and keeps a copy here of
    /// every font the hub keeps. Only while the worker runs (Settings open, or a chosen font).
    pub(crate) fn hub_upkeep(&mut self, client: &mut hird_core::client::Client) {
        if self.worker.is_none() {
            return;
        }
        if !client.state.hub.attached {
            if self.pending_upload.take().is_some() {
                self.uploading = None;
                self.error = Some("Not connected to the hub. The font was not imported.".into());
            }
            return;
        }
        if client.hub_fonts_changed() {
            client.list_hub_fonts();
        }
        if let Some(Ok(fonts)) = client.take_hub_fonts() {
            if self.list_only {
                self.listed = listed_choices(&fonts);
                self.merge_choices();
            } else {
                self.send(Request::Sync(fonts));
            }
        }
        for (id, offset, piece) in client.take_font_pieces() {
            let Some((font, bytes)) = self.fetching.as_mut().filter(|(f, b)| f.id == id && b.len() as u64 == offset) else { continue };
            let chunk = piece.ok().and_then(|v| v.get("dataBase64").and_then(serde_json::Value::as_str).and_then(|d| STANDARD.decode(d).ok()));
            match chunk {
                Some(chunk) if !chunk.is_empty() && (bytes.len() + chunk.len()) as u64 <= font.size => {
                    bytes.extend(chunk);
                    if bytes.len() as u64 == font.size {
                        let (font, bytes) = self.fetching.take().expect("fetching");
                        let select = self.select.as_ref().filter(|(id, _)| *id == font.id).map(|(_, role)| *role);
                        self.send(Request::Have(font, Some(bytes), select));
                    } else {
                        client.read_hub_font(font, bytes.len() as u64);
                    }
                }
                // The font changed or went: it is listed again on the next change.
                _ => self.fetching = None,
            }
        }
        if self.fetching.is_none()
            && let Some(font) = self.missing.pop()
        {
            client.read_hub_font(&font, 0);
            self.fetching = Some((font, Vec::new()));
        }
        if let Some((role, name, size, chunks)) = self.pending_upload.take() {
            let token = client.import_font(&name, size, chunks);
            self.uploading = Some((token, role));
        }
    }

    pub(crate) fn preview_font(&self, role: Role, key: &str, size: f32) -> Option<egui::FontId> {
        self.loaded_preview
            .as_ref()
            .filter(|(loaded_role, loaded_key)| *loaded_role == role && loaded_key == key)
            .map(|_| egui::FontId::new(size, FontFamily::Name("picker-sample".into())))
    }

    pub(crate) fn preview(&mut self, role: Role, key: &str, ctx: &egui::Context) {
        let pick = (role, key.to_owned());
        if self.preview.as_ref() != Some(&pick) {
            self.preview = Some(pick);
            ctx.request_repaint();
        }
    }

    pub(crate) fn pump(&mut self, prefs: &mut FontPrefs, ctx: &egui::Context) -> bool {
        let mut changed = false;
        if let Some((role, id)) = self.imported.take() {
            role.set(prefs, id);
        }
        let Some((_, recv)) = &self.worker else {
            return false;
        };
        let replies: Vec<Reply> = recv.try_iter().collect();
        for reply in replies {
            match reply {
                Reply::Catalog(choices) => {
                    self.catalog = choices;
                    self.merge_choices();
                    self.catalog_ready = true;
                }
                Reply::Imported(role, key) => {
                    if self.select.as_ref().is_some_and(|(_, r)| *r == role) {
                        self.select = None;
                    }
                    role.set(prefs, key);
                }
                Reply::Error(error) => {
                    self.uploading = self.uploading.filter(|(token, _)| *token != 0);
                    self.error = Some(error);
                }
                Reply::Cancelled => self.uploading = self.uploading.filter(|(token, _)| *token != 0),
                Reply::Upload(role, name, size, chunks) => self.pending_upload = Some((role, name, size, chunks)),
                Reply::Missing(fonts) => {
                    let fetching = self.fetching.as_ref().map(|(f, _)| f.id.clone());
                    self.missing = fonts.into_iter().filter(|f| Some(&f.id) != fetching.as_ref()).collect();
                }
                Reply::Applied(selection, preview, definitions, native)
                    if selection == *prefs && preview == self.preview =>
                {
                    ctx.set_fonts(definitions);
                    self.native = native;
                    self.loaded_preview = preview;
                    changed = true;
                }
                Reply::Applied(..) => {}
            }
        }
        if *prefs != self.requested || self.preview != self.requested_preview {
            self.requested = prefs.clone();
            self.requested_preview = self.preview.clone();
            self.send(Request::Apply(prefs.clone(), self.preview.clone()));
        }
        changed
    }
}

fn font_root() -> Option<PathBuf> {
    #[cfg(feature = "hub")]
    if let Ok(paths) = hird_hub::paths::HubPaths::from_env() {
        return Some(paths.data_dir.join("fonts"));
    }
    std::env::var_os("HIRD_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("hird")))
        .map(|p| p.join("fonts"))
}

fn catalog(db: &Database, root: Option<&Path>) -> (Vec<Choice>, BTreeMap<String, Face>) {
    let mut families = BTreeMap::<String, (NativeFont, Vec<&fontdb::FaceInfo>)>::new();
    for face in db.faces() {
        let Some((name, _)) = face.families.first() else {
            continue;
        };
        let folder = match &face.source {
            Source::File(path) | Source::SharedFile(path, _)
                if root.is_some_and(|root| path.starts_with(root)) =>
            {
                path.parent().map(Path::to_owned)
            }
            _ => None,
        };
        let id = match folder
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
        {
            Some(hash) => format!("import:{hash}:{name}"),
            None => format!("system:{name}"),
        };
        families
            .entry(id)
            .or_insert_with(|| {
                (
                    NativeFont {
                        name: name.clone(),
                        folder,
                    },
                    Vec::new(),
                )
            })
            .1
            .push(face);
    }
    let mut choices = Vec::new();
    let mut faces = BTreeMap::new();
    for (id, (native, variants)) in families {
        let closest = |weight| {
            variants
                .iter()
                .min_by_key(|face| {
                    (
                        face.style != fontdb::Style::Normal,
                        face.weight.0.abs_diff(weight),
                    )
                })
                .expect("a font family has a face")
                .id
        };
        let label = if native.folder.is_some() {
            format!("{} (imported)", native.name)
        } else {
            native.name.clone()
        };
        choices.push(Choice {
            id: id.clone(),
            label,
            native: native.clone(),
        });
        faces.insert(
            id,
            Face {
                native,
                regular: closest(400),
                bold: closest(700),
            },
        );
    }
    choices.sort_by_cached_key(|choice| choice.label.to_lowercase());
    (choices, faces)
}

fn worker(commands: mpsc::Receiver<Request>, send: impl Fn(Reply)) {
    let root = font_root();
    let mut db = Database::new();
    // Without the desktop pieces (Android) only HIRD's own and imported fonts are offered.
    #[cfg(feature = "desktop")]
    db.load_system_fonts();
    if let Some(root) = &root {
        db.load_fonts_dir(root);
    }
    let (choices, mut faces) = catalog(&db, root.as_deref());
    send(Reply::Catalog(choices));
    let default = crate::theme::base_fonts();
    let mut cache = HashMap::<fontdb::ID, Arc<FontData>>::new();
    for command in commands {
        match command {
            Request::Apply(prefs, preview) => {
                let mut definitions = default.clone();
                let normal = faces.get(&prefs.normal);
                let code = faces.get(&prefs.code);
                let hover = preview.as_ref().and_then(|(_, key)| faces.get(key));
                let active = [
                    normal.map(|f| f.regular),
                    normal.map(|f| f.bold),
                    code.map(|f| f.regular),
                    hover.map(|f| f.regular),
                ];
                cache.retain(|id, _| active.contains(&Some(*id)));
                let mut load = |id| {
                    if let Some(data) = cache.get(&id) {
                        return Some(data.clone());
                    }
                    let data = db.with_face_data(id, |data, index| {
                        Arc::new(FontData::from_blob(Arc::new(data.to_vec()), index))
                    })?;
                    cache.insert(id, data.clone());
                    Some(data)
                };
                for (family, name, id) in [
                    (
                        FontFamily::Proportional,
                        "user-normal",
                        normal.map(|f| f.regular),
                    ),
                    (
                        FontFamily::Name("bold".into()),
                        "user-bold",
                        normal.map(|f| f.bold),
                    ),
                    (FontFamily::Monospace, "user-code", code.map(|f| f.regular)),
                ] {
                    if let Some(data) = id.and_then(&mut load) {
                        definitions.font_data.insert(name.into(), data);
                        definitions
                            .families
                            .entry(family)
                            .or_default()
                            .insert(0, name.into());
                    }
                }
                if let Some((role, _)) = &preview {
                    let base = match role {
                        Role::Normal => FontFamily::Proportional,
                        Role::Code => FontFamily::Monospace,
                    };
                    let mut family = default.families[&base].clone();
                    if let Some(data) = hover.and_then(|face| load(face.regular)) {
                        definitions.font_data.insert("picker-face".into(), data);
                        family.insert(0, "picker-face".into());
                    }
                    definitions
                        .families
                        .insert(FontFamily::Name("picker-sample".into()), family);
                }
                let native =
                    [normal, code].map(|face| face.map(|f| f.native.clone()).unwrap_or_default());
                send(Reply::Applied(prefs, preview, definitions, native));
            }
            Request::Import(role, hub) => {
                let Some(path) = crate::platform::pick_file(
                    None,
                    Some(crate::platform::Filter { name: "Font files", extensions: &["ttf", "otf", "ttc", "otc"] }),
                ) else {
                    send(Reply::Cancelled);
                    continue;
                };
                if hub {
                    match read_for_hub(&path) {
                        Ok((name, size, chunks)) => send(Reply::Upload(role, name, size, chunks)),
                        Err(error) => send(Reply::Error(error)),
                    }
                    continue;
                }
                match import_font(root.as_deref(), &path) {
                    Ok(folder) => {
                        let id = adopt(&mut db, root.as_deref(), &mut faces, &folder, &send);
                        if let Some(id) = id {
                            send(Reply::Imported(role, id));
                        }
                    }
                    Err(error) => send(Reply::Error(error)),
                }
            }
            Request::Sync(fonts) => {
                let Some(root) = root.as_deref() else { continue };
                let mut missing = Vec::new();
                for font in fonts {
                    let folder = root.join(&font.id);
                    if folder.join(&font.file).is_file() {
                        if !has_folder(&faces, &folder) {
                            adopt(&mut db, Some(root), &mut faces, &folder, &send);
                        }
                    } else {
                        missing.push(font);
                    }
                }
                send(Reply::Missing(missing));
            }
            Request::Have(font, bytes, select) => {
                let Some(root) = root.as_deref() else { continue };
                let folder = root.join(&font.id);
                if let Some(bytes) = bytes
                    && let Err(error) = keep_copy(&folder, &font, &bytes)
                {
                    send(Reply::Error(error));
                    continue;
                }
                if !folder.join(&font.file).is_file() {
                    // Not on this computer yet: the hub's list brings it.
                    continue;
                }
                let id = if has_folder(&faces, &folder) {
                    faces.iter().find(|(_, face)| face.native.folder.as_ref() == Some(&folder)).map(|(id, _)| id.clone())
                } else {
                    adopt(&mut db, Some(root), &mut faces, &folder, &send)
                };
                if let (Some(role), Some(id)) = (select, id) {
                    send(Reply::Imported(role, id));
                }
            }
        }
    }
}

fn has_folder(faces: &BTreeMap<String, Face>, folder: &Path) -> bool {
    faces.values().any(|face| face.native.folder.as_deref() == Some(folder))
}

/// Loads a font folder, sends the new catalog, and answers the choice it added.
fn adopt(db: &mut Database, root: Option<&Path>, faces: &mut BTreeMap<String, Face>, folder: &Path, send: &impl Fn(Reply)) -> Option<String> {
    db.load_fonts_dir(folder);
    let (choices, next) = catalog(db, root);
    *faces = next;
    let id = choices
        .iter()
        .find(|choice| faces[&choice.id].native.folder.as_deref() == Some(folder))
        .map(|choice| choice.id.clone());
    send(Reply::Catalog(choices));
    id
}

/// A picked font for the hub (P445): its name, size and base64 pieces. Only what the picker
/// filters on is checked here; the hub validates it as the desktop does.
fn read_for_hub(source: &Path) -> Result<(String, u64, Vec<String>), String> {
    use std::io::Read as _;
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    let name = source.file_name().and_then(|n| n.to_str()).ok_or("Font file names must be UTF-8.")?.to_owned();
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if !matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "otc") {
        return Err("Choose a TTF, OTF, TTC or OTC font file.".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(source)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Font files can be up to 64 MiB.".into());
    }
    let chunks = bytes.chunks(hird_core::attachments::BLOB_CHUNK_MAX).map(|c| STANDARD.encode(c)).collect();
    Ok((name, bytes.len() as u64, chunks))
}

/// Keeps a copy of a hub font in this computer's folder, as the hub keeps it.
fn keep_copy(folder: &Path, font: &HubFont, bytes: &[u8]) -> Result<(), String> {
    if format!("{:x}", Sha256::digest(bytes)) != font.id {
        return Err("A font copied from the hub did not match. It will be copied again when the hub's fonts change.".into());
    }
    let dest = folder.join(&font.file);
    if dest.is_file() {
        return Ok(());
    }
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let mut temporary = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
    temporary.write_all(bytes).map_err(|e| e.to_string())?;
    temporary.persist(dest).map_err(|e| e.to_string())?;
    Ok(())
}

fn import_font(root: Option<&Path>, source: &Path) -> Result<PathBuf, String> {
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    use std::io::Read as _;
    let root = root.ok_or("HIRD's data directory is unavailable")?;
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "otc") {
        return Err("Choose a TTF, OTF, TTC or OTC font file.".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(source)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Font files can be up to 64 MiB.".into());
    }
    let folder = root.join(format!("{:x}", Sha256::digest(&bytes)));
    let mut validation = Database::new();
    let source = Arc::new(bytes);
    if validation
        .load_font_source(Source::Binary(source.clone()))
        .is_empty()
    {
        return Err("HIRD could not read a font in this file.".into());
    }
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    // Android locates OpenType collections through the .ttc extension.
    let ext = if ext == "otc" { "ttc" } else { ext.as_str() };
    let dest = folder.join(format!("font.{ext}"));
    if !dest.is_file() {
        let mut temporary = tempfile::NamedTempFile::new_in(&folder).map_err(|e| e.to_string())?;
        temporary.write_all(&source).map_err(|e| e.to_string())?;
        temporary.persist(dest).map_err(|e| e.to_string())?;
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_imported_font_loads_without_its_original_file() {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("selected.ttf");
        let storage = temp.path().join("fonts");
        let data = include_bytes!("../assets/fonts/CaskaydiaCoveNerdFontMono-Regular.ttf");
        fs::write(&original, data).unwrap();
        let folder = import_font(Some(&storage), &original).unwrap();
        assert_eq!(import_font(Some(&storage), &original).unwrap(), folder);
        fs::remove_file(original).unwrap();
        let mut db = Database::new();
        db.load_fonts_dir(&storage);
        let (choices, faces) = catalog(&db, Some(&storage));
        let choice = choices
            .iter()
            .find(|font| font.label.contains("Caskaydia"))
            .unwrap();
        let face = &faces[&choice.id];
        assert_eq!(face.native.folder.as_deref(), Some(folder.as_path()));
        assert!(
            db.with_face_data(face.regular, |bytes, _| bytes == data)
                .unwrap()
        );
    }

    /// A font sent to the hub goes in bounded pieces, and the copy a client keeps of a hub
    /// font is the hub's own layout, refused when its bytes are not the font's (P445).
    #[test]
    fn a_font_for_the_hub_is_sent_in_pieces_and_a_copy_lands_where_the_hub_keeps_it() {
        let temp = tempfile::tempdir().unwrap();
        let data = include_bytes!("../assets/fonts/CaskaydiaCoveNerdFontMono-Regular.ttf");
        let picked = temp.path().join("Caskaydia.TTF");
        fs::write(&picked, data).unwrap();
        let (name, size, chunks) = read_for_hub(&picked).unwrap();
        assert_eq!((name.as_str(), size), ("Caskaydia.TTF", data.len() as u64));
        let joined: Vec<u8> = chunks.iter().flat_map(|c| STANDARD.decode(c).unwrap()).collect();
        assert_eq!(joined, data);
        assert!(chunks.iter().all(|c| STANDARD.decode(c).unwrap().len() <= hird_core::attachments::BLOB_CHUNK_MAX));
        let text = temp.path().join("notes.txt");
        fs::write(&text, b"x").unwrap();
        assert_eq!(read_for_hub(&text).unwrap_err(), "Choose a TTF, OTF, TTC or OTC font file.");

        let root = temp.path().join("fonts");
        let id = format!("{:x}", Sha256::digest(data));
        let font = HubFont { id: id.clone(), file: "font.ttf".into(), size: data.len() as u64, families: Vec::new() };
        assert!(keep_copy(&root.join(&id), &font, b"tampered").is_err());
        keep_copy(&root.join(&id), &font, data).unwrap();
        // Where the desktop's own Import font… puts the same file.
        assert_eq!(import_font(Some(&root), &picked).unwrap(), root.join(&id));
        assert_eq!(fs::read(root.join(&id).join("font.ttf")).unwrap(), data);
        #[cfg(feature = "hub")]
        assert_eq!(hird_hub::imports::store_font(&root, &name, data).unwrap().id, id);
    }

    /// An embedder that draws only with its own fonts (the Android app, P445) lists the hub's
    /// fonts by family and never reads one; a font it imports is selected by that name.
    #[test]
    fn a_client_that_does_not_draw_custom_fonts_lists_the_hubs_without_copying_them() {
        use hird_core::client::Client;
        use hird_protocol::ClientId;
        use hird_protocol::rpc::Message;

        type Shared<T> = std::rc::Rc<std::cell::RefCell<T>>;
        struct Wire(Shared<Vec<Message>>, Shared<std::collections::VecDeque<Message>>);
        impl hird_core::link::HubLink for Wire {
            fn send(&mut self, m: Message) { self.0.borrow_mut().push(m); }
            fn poll(&mut self) -> Option<Message> { self.1.borrow_mut().pop_front() }
        }
        let sent: Shared<Vec<Message>> = Default::default();
        let inbox: Shared<std::collections::VecDeque<Message>> = Default::default();
        let mut client = Client::new(Box::new(Wire(sent.clone(), inbox.clone())), "b", ClientId::new("phone"));
        client.state.hub.attached = true;
        let mut fonts = Fonts::default();
        fonts.set_renders(false);
        // A worker that is never asked anything here (its catalog would be the phone's own).
        let (send, _commands) = mpsc::channel();
        let (_events, recv) = mpsc::channel();
        fonts.worker = Some((send, recv));
        let request = |method: &str| sent.borrow().iter().rev().find_map(|m| match m {
            Message::Request { id, method: m, .. } if m == method => Some(id.clone()),
            _ => None,
        });
        inbox.borrow_mut().push_back(Message::notification("hub/fonts/changed", serde_json::json!({})));
        client.pump();
        fonts.hub_upkeep(&mut client);
        let list = request("hub/fonts/list").expect("the fonts are listed when the hub's fonts change");
        let font = serde_json::json!({ "id": "ab".repeat(32), "file": "font.ttf", "size": 9, "families": ["Iosevka", "Iosevka Term"] });
        inbox.borrow_mut().push_back(Message::Response { id: list, result: serde_json::json!({ "fonts": [font] }) });
        client.pump();
        fonts.hub_upkeep(&mut client);
        let labels: Vec<&str> = fonts.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Iosevka (imported)", "Iosevka Term (imported)"]);
        assert_eq!(fonts.choices[0].id, format!("import:{}:Iosevka", "ab".repeat(32)));
        assert!(request("hub/fonts/read").is_none(), "nothing is copied");

        // Its own import: selected by the listed name, still without reading the file.
        fonts.uploading = Some((7, Role::Code));
        let stored = serde_json::json!({ "id": "cd".repeat(32), "file": "font.otf", "size": 3, "families": ["Fira Code"] });
        assert!(fonts.import_outcome(hird_core::client::ImportOutcome { token: 7, result: Ok(stored) }).is_none());
        let mut prefs = FontPrefs::default();
        fonts.pump(&mut prefs, &egui::Context::default());
        assert_eq!(prefs.code, format!("import:{}:Fira Code", "cd".repeat(32)));
        assert!(fonts.choices.iter().any(|c| c.label == "Fira Code (imported)"));
        assert!(request("hub/fonts/read").is_none());
    }
}
