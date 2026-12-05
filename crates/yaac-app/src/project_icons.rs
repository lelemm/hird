//! Project artwork on the window side. Only descriptors and bounded attach chunks cross the
//! attach stream; the hub authoritatively owns revisions and all mutations.
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_segmentation::UnicodeSegmentation;
use yaac_core::{client::Client, state::AppState};
use yaac_protocol::{rpc::RpcId, attach::project_icons::*};

type Asset = (String, String, String, u32); // hub, icon key, revision, edge
const CACHE_BYTES: usize = 4 * 1024 * 1024;
const CHUNK: usize = 8192;

pub fn monogram(name: &str) -> String {
    let Some(g) = name.graphemes(true).find(|g| !g.trim().is_empty()) else { return "·".into() };
    let upper = g.to_uppercase();
    if upper.graphemes(true).count() == 1 { upper } else { g.into() }
}

pub fn edge(slot: f32, scale: f32) -> u32 {
    let pixels = (slot * scale).ceil() as u32;
    [12, 16, 20, 24, 32, 40, 48, 64].into_iter().find(|n| *n >= pixels).unwrap_or(64)
}

pub fn binding<'a>(state: &'a AppState, project: &str) -> Option<&'a ProjectIconBinding> {
    let p = state.project(project)?;
    state.project_icons.as_ref()?.bindings.iter().find(|b|
        b.registration.target == p.target && b.registration.project_id.to_string() == p.wire_id)
}

pub fn expectation(state: &AppState, project: &str) -> Option<ProjectIconExpectation> {
    let b = binding(state, project)?;
    let revision = match state.project_icons.as_ref()?.states.get(&b.icon_key)? {
        ProjectIconState::NeverSet { asset_revision } | ProjectIconState::Cleared { asset_revision } => asset_revision.clone(),
        ProjectIconState::Set { manifest } => manifest.asset_revision.clone(),
    };
    Some(ProjectIconExpectation { registration: b.registration.clone(), binding_revision: b.binding_revision.clone(),
        membership_revision: b.membership_revision.clone(), asset_revision: revision })
}

pub fn members(state: &AppState, project: &str) -> Vec<String> {
    let Some(b) = binding(state, project) else { return Vec::new() };
    state.projects.iter().filter(|p| p.id != project && binding(state, &p.id).is_some_and(|other| other.icon_key == b.icon_key))
        .map(|p| format!("{} on {}", p.name, state.target_name(&p.target))).collect()
}

fn asset(state: &AppState, project: &str, edge: u32) -> Option<(Asset, String, usize)> {
    let b = binding(state, project)?;
    let ProjectIconState::Set { manifest } = state.project_icons.as_ref()?.states.get(&b.icon_key)? else { return None };
    let variant = manifest.variants.iter().find(|v| v.edge == Some(edge))?;
    Some(((state.hub.hub_id.clone().unwrap_or_default(), b.icon_key.clone(), manifest.asset_revision.clone(), edge),
          variant.sha256.clone(), variant.byte_length as usize))
}

struct Read {
    key: Asset,
    digest: String,
    length: usize,
    bytes: Vec<u8>,
    request: RpcId,
}

pub struct Preview {
    pub project: String,
    pub expected: ProjectIconExpectation,
    pub staging_id: String,
    pub manifest: ProjectIconManifest,
    pub recovered_alternative_id: Option<String>,
    pub variants: HashMap<u32, Vec<u8>>,
    pub expires_at: Option<std::time::Instant>,
}

impl Preview {
    pub fn expired(&self)->bool {self.expires_at.is_some_and(|t|std::time::Instant::now()>=t)}
}
fn lease()->Option<std::time::Instant>{Some(std::time::Instant::now()+std::time::Duration::from_secs(15*60))}

enum Upload {
    Begin { project: String, expected: ProjectIconExpectation, bytes: Vec<u8>, request: RpcId },
    Chunk { project: String, expected: ProjectIconExpectation, bytes: Vec<u8>, staging: String, offset: usize, request: RpcId },
    End { project: String, expected: ProjectIconExpectation, staging: String, request: RpcId },
}

#[derive(Default)]
pub struct ProjectIcons {
    encoded: HashMap<Asset, Vec<u8>>,
    lru: Mutex<VecDeque<Asset>>,
    wanted: Mutex<VecDeque<(Asset, String, usize)>>,
    failed: HashMap<Asset, ()>,
    read: Option<Read>,
    hub: Option<String>,
    upload: Option<Upload>,
    preview_read: Option<(u32, RpcId, Vec<u8>)>,
    pub preview: Option<Preview>,
    pub error: Option<String>,
    pub mutation: Option<RpcId>,
    pub generation: Option<Generation>,
}

pub struct Generation {
    pub project: String,
    pub expected: ProjectIconExpectation,
    pub op_id: yaac_protocol::OpId,
    pub status: String,
    request: Option<RpcId>,
}

pub fn saved_generator(state:&AppState)->Option<yaac_protocol::ProjectIconGenerator>{
    serde_json::from_value(serde_json::to_value(state.project_icons.as_ref()?.generator.as_ref()?).ok()?).ok()
}

pub fn generator_choices(state: &AppState) -> Vec<(yaac_protocol::ProjectIconGenerator, String)> {
    let mut choices = Vec::new();
    for target in &state.targets {
        if !target.connected() || !target.providers_fresh || !target.entry.enabled { continue }
        for provider in &target.providers {
            if provider.status != yaac_protocol::ProviderStatus::Ready
                || !provider.capabilities.contains(&yaac_protocol::Capability::ImageGeneration) { continue }
            for model in provider.models.iter().filter(|m| !m.hidden) {
                choices.push((yaac_protocol::ProjectIconGenerator { target: target.entry.id.clone(),
                    instance: provider.instance.clone(), backend_id:provider.image_generation_backend.clone(), model:model.id.clone() },
                    format!("{} · {} · {}", target.entry.name, provider.display_name, model.display_name)));
            }
        }
    }
    choices
}

impl ProjectIcons {
    /// A read-only projection never schedules downloads.
    pub fn peek<'a>(&'a self, state: &AppState, project: &str, edge: u32) -> Option<&'a [u8]> {
        let (key, _, _) = asset(state, project, edge)?;
        self.encoded.get(&key).map(Vec::as_slice)
    }

    pub fn encoded<'a>(&'a self, client: &Client, project: &str, edge: u32) -> Option<&'a [u8]> {
        let (key, digest, length) = asset(&client.state, project, edge)?;
        if let Some(bytes) = self.encoded.get(&key) {
            let mut lru = self.lru.lock().unwrap();
            lru.retain(|k| k != &key);
            lru.push_back(key);
            return Some(bytes);
        }
        if !self.failed.contains_key(&key) && !self.read.as_ref().is_some_and(|r| r.key == key) {
            let mut q = self.wanted.lock().unwrap();
            if q.len() < 64 && !q.iter().any(|(k, _, _)| k == &key) && length <= 1024 * 1024 {
                q.push_back((key, digest, length));
            }
        }
        None
    }

    pub fn clear_cache(&mut self) {
        self.encoded.clear();
        self.lru.lock().unwrap().clear();
        self.wanted.lock().unwrap().clear();
        self.failed.clear();
        self.read=None;
    }
    pub fn busy(&self) -> bool { self.upload.is_some() || self.mutation.is_some() || self.generation.is_some() }

    pub fn begin_file(&mut self, client: &mut Client, project: &str, bytes: Vec<u8>) {
        if self.busy() { return }
        if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
            self.error = Some("Choose a non-empty image of at most 8 MiB".into()); return
        }
        let Some(expected) = expectation(&client.state, project) else {
            self.error = Some("Project icon metadata unavailable".into()); return
        };
        self.error = None;
        self.preview = None;
        self.preview_read = None;
        let op = client.op_id();
        let request = client.project_icon_request("hub/projectIcon/fileBegin", &json!({
            "opId":op, "expected":expected, "byteLength": bytes.len(), "sha256":format!("{:x}",Sha256::digest(&bytes))
        }));
        self.upload = Some(Upload::Begin { project: project.into(), expected, bytes, request });
    }

    pub fn review_alternative(&mut self, client: &Client, project: &str, id: &str) {
        if self.busy() { return }
        let Some(expected) = expectation(&client.state,project) else { return };
        let Some(b) = binding(&client.state,project) else { return };
        let Some(a) = client.state.project_icons.as_ref().and_then(|v| v.alternatives.iter().find(|a| a.id == id && a.icon_key == b.icon_key)) else { return };
        self.preview_read = None;
        self.error = None;
        self.preview = Some(Preview { project:project.into(), expected, staging_id:String::new(), recovered_alternative_id:Some(id.into()), manifest:a.manifest.clone(), variants:HashMap::new(),expires_at:None });
    }

    pub fn dismiss_alternative(&mut self, client: &mut Client, id: &str) {
        if self.busy() { return }
        let op = client.op_id();
        self.mutation = Some(client.project_icon_request("hub/projectIcon/dismissAlternative",&json!({"opId":op,"recoveredAlternativeId":id})));
    }

    pub fn set_generator(&mut self, client: &mut Client, generator: Option<&yaac_protocol::ProjectIconGenerator>) {
        if self.busy() { return }
        let op = client.op_id();
        self.mutation = Some(client.project_icon_request("hub/projectIcon/setGenerator",&json!({"opId":op,"generator":generator})));
    }

    pub fn begin_generate(&mut self, client: &mut Client, project: &str, generator: &yaac_protocol::ProjectIconGenerator, description: &str) {
        if self.busy() || description.trim().is_empty() || description.trim().chars().count()>2000 { return }
        if !generator_choices(&client.state).iter().any(|(g,_)|g == generator) { self.error = Some("Choose an available generator".into()); return }
        let Some(expected) = expectation(&client.state, project) else { return };
        let op = client.op_id();
        let request = client.project_icon_request("hub/projectIcon/generate",&json!({"opId":op,"expected":expected,"generator":generator,"description":description.trim()}));
        self.error = None;
        self.preview=None;
        self.preview_read=None;
        self.generation = Some(Generation {project:project.into(),expected,op_id:op,status:"Starting…".into(),request:Some(request)});
    }

    pub fn cancel_generation(&mut self, client: &mut Client) {
        let Some(g) = &self.generation else { return };
        let op = client.op_id();
        self.mutation = Some(client.project_icon_request("hub/projectIcon/cancel",&json!({"opId":op,"attemptId":g.op_id})));
    }

    pub fn refresh_scope(&mut self, client:&Client) -> bool {
        let Some(p)=self.preview.as_mut() else{return false};
        let Some(current)=expectation(&client.state,&p.project) else{return false};
        if current.binding_revision!=p.expected.binding_revision || current.asset_revision!=p.expected.asset_revision {return false}
        p.expected=current;
        self.error=None;
        true
    }

    pub fn use_preview(&mut self, client: &mut Client) {
        let Some(p) = &self.preview else { return };
        if self.busy() { return }
        if p.expired(){self.error=Some("This preview expired. Choose the file or generate again.".into());return}
        let Some(current) = expectation(&client.state, &p.project) else { return };
        if serde_json::to_value(&current).ok() != serde_json::to_value(&p.expected).ok() {
            self.error = Some("The project or affected registrations changed. Review the current scope and choose the file again.".into()); return
        }
        let op = client.op_id();
        self.mutation = Some(client.project_icon_request("hub/projectIcon/use", &json!({"opId":op,"expected":p.expected,"stagingId":if p.recovered_alternative_id.is_none() {Some(&p.staging_id)} else {None},"recoveredAlternativeId":p.recovered_alternative_id})));
    }

    pub fn discard_preview(&mut self, client: &mut Client) {
        if let Some(p) = self.preview.take().filter(|p|p.recovered_alternative_id.is_none()) {
            let op = client.op_id();
            self.mutation = Some(client.project_icon_request("hub/projectIcon/cancel", &json!({"opId":op,"stagingId":p.staging_id})));
        }
        self.preview_read = None;
    }

    pub fn remove(&mut self, client: &mut Client, expected: &ProjectIconExpectation) {
        if self.busy() { return }
        let op = client.op_id();
        self.mutation = Some(client.project_icon_request("hub/projectIcon/remove", &json!({"opId":op,"expected":expected})));
    }

    fn read_request(client: &mut Client, key: &Asset, offset: usize) -> RpcId {
        client.project_icon_request("hub/projectIcon/read", &json!({"iconKey":key.1,"assetRevision":key.2,"edge":key.3,"offset":offset}))
    }

    fn read_chunk(value: Value, bytes: &mut Vec<u8>, limit: usize) -> Result<bool,String> {
        let total = value.get("total").and_then(Value::as_u64).ok_or("Missing icon size")? as usize;
        let raw = STANDARD.decode(value.get("bytes").and_then(Value::as_str).ok_or("Missing icon bytes")?).map_err(|e| e.to_string())?;
        if raw.is_empty() || raw.len() > CHUNK || total > limit || bytes.len() + raw.len() > total {
            return Err("Invalid icon chunk".into());
        }
        bytes.extend(raw);
        Ok(bytes.len() == total)
    }

    /// Returns true only when state changed or more work was dispatched.
    pub fn tick(&mut self, client: &mut Client) -> bool {
        let mut changed = false;
        let hub = client.state.hub.hub_id.clone();
        if self.hub != hub {
            *self = Self { hub, ..Default::default() };
            changed = true;
        }
        // Existing revisions are part of the key. Old bytes may be evicted normally, but can
        // never be displayed for a new binding. A hub switch clears all outstanding work.
        if let Some(mut read) = self.read.take() {
            if let Some(result) = client.take_project_icon_response(read.request.clone()) {
                changed = true;
                match result.and_then(|v| Self::read_chunk(v, &mut read.bytes, read.length)) {
                    Ok(false) => { read.request = Self::read_request(client, &read.key, read.bytes.len()); self.read = Some(read); }
                    Ok(true) if read.bytes.len() == read.length && format!("{:x}", Sha256::digest(&read.bytes)) == read.digest => {
                        let mut lru = self.lru.lock().unwrap();
                        lru.retain(|k| k != &read.key); lru.push_back(read.key.clone());
                        self.encoded.insert(read.key, read.bytes);
                        while self.encoded.values().map(Vec::len).sum::<usize>() > CACHE_BYTES {
                            let Some(k) = lru.pop_front() else { break }; self.encoded.remove(&k);
                        }
                    }
                    _ => { if self.failed.len() >= 64 { self.failed.clear(); } self.failed.insert(read.key, ()); }
                }
            } else { self.read = Some(read); }
        }
        if self.read.is_none() {
            let wanted = self.wanted.lock().unwrap().pop_front();
            if let Some((key, digest, length)) = wanted {
                let request = Self::read_request(client, &key, 0);
                self.read = Some(Read { key, digest, length, bytes: Vec::new(), request });
                changed = true;
            }
        }
        if let Some(upload) = self.upload.take() {
            let request = match &upload { Upload::Begin{request,..}|Upload::Chunk{request,..}|Upload::End{request,..} => request.clone() };
            if let Some(result) = client.take_project_icon_response(request) {
                changed = true;
                match result {
                    Err(e) => self.error = Some(e),
                    Ok(v) => match upload {
                        Upload::Begin {project,expected,bytes,..} => {
                            if let Some(staging) = v.get("stagingId").and_then(Value::as_str) {
                                self.send_chunk(client, project, expected, bytes, staging.into(), 0);
                            } else { self.error = Some("No icon staging identifier returned".into()); }
                        }
                        Upload::Chunk {project,expected,bytes,staging,offset,..} => self.send_chunk(client,project,expected,bytes,staging,offset),
                        Upload::End {project,expected,staging,..} => match serde_json::from_value(v) {
                            Ok(manifest) => self.preview = Some(Preview { project,expected,staging_id:staging,recovered_alternative_id:None,manifest,variants:HashMap::new(),expires_at:lease() }),
                            Err(e) => self.error = Some(e.to_string()),
                        }
                    }
                }
            } else { self.upload = Some(upload); }
        }
        if let Some(request) = self.mutation.clone() {
            if let Some(result) = client.take_project_icon_response(request) {
                changed = true;
                self.mutation = None;
                match result { Ok(_) => {self.preview = None; self.preview_read = None;}, Err(e) => self.error = Some(e) }
            }
        }
        if let Some(mut g) = self.generation.take() {
            if let Some(req) = g.request.clone() {
                if let Some(result) = client.take_project_icon_response(req) {
                    changed = true;
                    g.request = None;
                    if let Err(err) = result { self.error = Some(err); }
                }
            }
            let receipt = client.state.project_icons.as_ref().and_then(|v| v.operations.iter().find(|op|op.op_id == g.op_id));
            match receipt {
                Some(op) if op.state == "ready" => {
                    if let (Some(staging), Some(manifest)) = (&op.staging_id,&op.manifest) {
                        self.preview = Some(Preview {project:g.project,expected:g.expected,staging_id:staging.clone(),manifest:manifest.clone(),recovered_alternative_id:None,variants:HashMap::new(),expires_at:lease()});
                    } else { self.error = Some("The generation completed without a preview".into()); }
                    changed = true;
                }
                Some(op) if ["failed","cancelled","expired","outcomeUnknown"].contains(&op.state.as_str()) => {
                    self.error = op.error.clone().or_else(||Some(op.state.clone())); changed=true;
                }
                Some(op) => { if g.status != op.state { g.status = op.state.clone(); changed = true; } self.generation=Some(g); }
                None if g.request.is_none() && self.error.is_some() => { changed=true; }
                None => { self.generation=Some(g); }
            }
        }
        if let Some(p) = self.preview.as_mut() {
            if let Some((edge, request, mut bytes)) = self.preview_read.take() {
                if let Some(result) = client.take_project_icon_response(request.clone()) {
                    changed = true;
                    let Some(variant) = p.manifest.variants.iter().find(|v| v.edge == Some(edge)) else { return changed };
                    match result.and_then(|v| Self::read_chunk(v, &mut bytes, variant.byte_length as usize)) {
                        Ok(true) if bytes.len() == variant.byte_length as usize && format!("{:x}",Sha256::digest(&bytes)) == variant.sha256 => { p.variants.insert(edge, bytes); }
                        Ok(false) => {
                            let request = client.project_icon_request("hub/projectIcon/read", &json!({"stagingId":if p.recovered_alternative_id.is_none() {Some(&p.staging_id)} else {None},"recoveredAlternativeId":p.recovered_alternative_id,"edge":edge,"offset":bytes.len()}));
                            self.preview_read = Some((edge, request, bytes));
                        }
                        _ => { self.error = Some("The icon preview could not be loaded".into()); p.variants.insert(edge, Vec::new()); }
                    }
                } else { self.preview_read = Some((edge, request, bytes)); }
            }
            if self.preview_read.is_none() {
                if let Some(edge) = [12,16,20,32,24,40,48,64].into_iter().find(|e| !p.variants.contains_key(e)) {
                    let request = client.project_icon_request("hub/projectIcon/read", &json!({"stagingId":if p.recovered_alternative_id.is_none() {Some(&p.staging_id)} else {None},"recoveredAlternativeId":p.recovered_alternative_id,"edge":edge,"offset":0}));
                    self.preview_read = Some((edge,request,Vec::new()));
                    changed = true;
                }
            }
        }
        changed
    }

    fn send_chunk(&mut self, client: &mut Client, project: String, expected: ProjectIconExpectation, bytes: Vec<u8>, staging: String, offset: usize) {
        let op = client.op_id();
        if offset == bytes.len() {
            let request = client.project_icon_request("hub/projectIcon/fileEnd", &json!({"opId":op,"stagingId":staging}));
            self.upload = Some(Upload::End {project,expected,staging,request});
        } else {
            let end = (offset + CHUNK).min(bytes.len());
            let request = client.project_icon_request("hub/projectIcon/fileChunk", &json!({"opId":op,"stagingId":staging,"offset":offset,"bytes":STANDARD.encode(&bytes[offset..end])}));
            self.upload = Some(Upload::Chunk {project,expected,bytes,staging,offset:end,request});
        }
    }
}

pub fn paint(ui: &egui::Ui, p: &crate::theme::Palette, rect: egui::Rect, name: &str, bytes: Option<&[u8]>) {
    if !ui.is_rect_visible(rect) { return }
    if let Some(bytes) = bytes {
        if let Some(texture) = texture(ui.ctx(), bytes) {
            ui.painter().image(texture.id(),rect,egui::Rect::from_min_max(egui::Pos2::ZERO,egui::pos2(1.,1.)),egui::Color32::WHITE);
            return
        }
    }
    let (size,radius) = match rect.width() as u32 { 12=>(8.,4.),16=>(10.,4.),20=>(12.,6.),_=>(14.,6.) };
    ui.painter().rect_filled(rect,radius,p.faint);
    ui.painter().text(rect.center(),egui::Align2::CENTER_CENTER,monogram(name),egui::FontId::new(size,egui::FontFamily::Name("bold".into())),p.text);
}

fn texture(ctx: &egui::Context, bytes: &[u8]) -> Option<egui::TextureHandle> {
    let key = format!("{:x}",Sha256::digest(bytes));
    let id = egui::Id::new("project-icon-textures");
    let mut cache = ctx.data_mut(|d| d.get_temp::<VecDeque<(String,egui::TextureHandle)>>(id).unwrap_or_default());
    if let Some(i) = cache.iter().position(|(k,_)| k == &key) {
        let item = cache.remove(i)?;
        let handle = item.1.clone();
        cache.push_back(item);
        ctx.data_mut(|d| d.insert_temp(id,cache));
        return Some(handle)
    }
    // Only verified small variants arrive here.
    let mut reader=image::ImageReader::with_format(std::io::Cursor::new(bytes),image::ImageFormat::Png);
    let mut limits=image::Limits::default();
    limits.max_image_width=Some(64);limits.max_image_height=Some(64);limits.max_alloc=Some(1024*1024);
    reader.limits(limits);
    let img=reader.decode().ok()?.into_rgba8();
    if img.width() > 64 || img.height() > 64 { return None }
    let handle = ctx.load_texture(key.clone(),egui::ColorImage::from_rgba_unmultiplied([img.width() as usize,img.height() as usize],img.as_raw()),egui::TextureOptions::LINEAR);
    cache.push_back((key,handle.clone()));
    while cache.len()>64 { cache.pop_front(); }
    ctx.data_mut(|d| d.insert_temp(id,cache));
    Some(handle)
}

pub fn paint_project(ui: &egui::Ui, app: &crate::app::YaacApp, rect: egui::Rect, project_id: &str, name: &str) {
    if !ui.is_rect_visible(rect) { return }
    let bytes = app.project_icons.encoded(&app.client, project_id, edge(rect.width(),ui.ctx().pixels_per_point()));
    if bytes.is_none() && app.project_icons.read.is_none() && !app.project_icons.wanted.lock().unwrap().is_empty() { ui.ctx().request_repaint(); }
    paint(ui,&app.p,rect,name,bytes);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn graphemes_and_edges() {
        assert_eq!(monogram("  hello"),"H");
        assert_eq!(monogram("ß"),"ß");
        assert_eq!(monogram("👩‍💻 repo"),"👩‍💻");
        assert_eq!(monogram("   "),"·");
        assert_eq!(edge(12.,1.5),20);
        assert_eq!(edge(32.,3.),64);
    }
}

/// Renderer-owned menu icon data. Bytes are copied only from the bounded encoded cache; a
/// visible menu row queues a miss for the next logic step rather than preloading a long menu.
#[derive(Clone,Debug)]
pub(crate) struct MenuIcon {
    name: String,
    id: String,
    edge: u32,
    bytes: Option<Vec<u8>>,
    request: bool,
}
const MENU_WANTED: &str = "project-menu-wanted";
pub(crate) fn menu_icon(ctx:&egui::Context,app:&crate::app::YaacApp,project:&yaac_core::projects::Project)->MenuIcon {
    let edge=edge(16.,ctx.pixels_per_point());
    let bytes=app.project_icons.peek(&app.client.state,&project.id,edge).map(<[u8]>::to_vec);
    let request=bytes.is_none() && asset(&app.client.state,&project.id,edge).is_some_and(|(key,_,_)|
        !app.project_icons.failed.contains_key(&key) &&
        !app.project_icons.read.as_ref().is_some_and(|r|r.key==key) &&
        !app.project_icons.wanted.lock().unwrap().iter().any(|(k,_,_)|k==&key));
    MenuIcon {name:project.name.clone(),id:project.id.clone(),edge,bytes,request}
}
pub(crate) fn paint_menu_icon(ui:&egui::Ui,p:&crate::theme::Palette,rect:egui::Rect,icon:&MenuIcon) {
    if !ui.is_rect_visible(rect) { return }
    if icon.request {
        ui.data_mut(|d| {
            let id=egui::Id::new(MENU_WANTED);
            let mut v=d.get_temp::<Vec<(String,u32)>>(id).unwrap_or_default();
            if v.len()<64 && !v.iter().any(|(p,e)|p==&icon.id&&e==&icon.edge) {v.push((icon.id.clone(),icon.edge));}
            d.insert_temp(id,v);
        });
        ui.ctx().request_repaint();
    }
    paint(ui,p,rect,&icon.name,icon.bytes.as_deref());
}
pub(crate) fn queue_menu_icons(ctx:&egui::Context,app:&crate::app::YaacApp) {
    let requests=ctx.data_mut(|d| { let id=egui::Id::new(MENU_WANTED); let v=d.get_temp::<Vec<(String,u32)>>(id).unwrap_or_default(); d.remove::<Vec<(String,u32)>>(id); v });
    for (id,edge) in requests {app.project_icons.encoded(&app.client,&id,edge);}
}
