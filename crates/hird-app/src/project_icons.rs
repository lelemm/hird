//! Project artwork on the window side. Only descriptors and bounded attach chunks cross the
//! attach stream; the hub authoritatively owns revisions and all mutations.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_segmentation::UnicodeSegmentation;
use hird_core::{client::Client, state::AppState};
use hird_protocol::{rpc::RpcId, attach::project_icons::*};

pub mod target_browser;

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

type HashResult = std::sync::mpsc::Receiver<(Vec<u8>, String)>;
fn hash_async(bytes: Vec<u8>) -> HashResult {
    let (tx,rx)=std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let digest=format!("{:x}",Sha256::digest(&bytes));
        let _=tx.send((bytes,digest));
    });
    rx
}
enum Verify {
    Saved { key: Asset, digest: String, work: HashResult },
    #[cfg(feature="hub")]
    Local { key: Asset, digest: String, length: usize, work: HashResult },
    Preview { edge: u32, revision: String, digest: String, work: HashResult },
}
enum Upload {
    Hash { project: String, expected: ProjectIconExpectation, work: HashResult },
    Begin { project: String, expected: ProjectIconExpectation, bytes: Vec<u8>, request: RpcId },
    Chunk { project: String, expected: ProjectIconExpectation, bytes: Vec<u8>, staging: String, offset: usize, request: RpcId },
    End { project: String, expected: ProjectIconExpectation, staging: String, request: RpcId },
}

#[derive(Default)]
pub struct ProjectIcons {
    pub browser: Option<target_browser::Browser>,
    encoded: HashMap<Asset, Vec<u8>>,
    lru: Mutex<VecDeque<Asset>>,
    wanted: Mutex<VecDeque<(Asset, String, usize)>>,
    failed: HashMap<Asset, ()>,
    read: Option<Read>,
    verify: Option<Verify>,
    hub: Option<String>,
    #[cfg(feature="hub")]
    local_cache: Option<std::path::PathBuf>,
    attached: bool,
    retired_read: Option<RpcId>,
    upload: Option<Upload>,
    upload_op: Option<hird_protocol::OpId>,
    upload_reconcile: bool,
    upload_status_request: Option<RpcId>,
    preview_read: Option<(u32, RpcId, Vec<u8>)>,
    pub preview: Option<Preview>,
    pub error: Option<String>,
    pub mutation: Option<RpcId>,
    mutation_op: Option<hird_protocol::OpId>,
    mutation_status: bool,
    mutation_clears_preview: bool,
    pub generation: Option<Generation>,
    generation_preview: Option<(hird_protocol::OpId,String)>,
    dismissed_recoveries: HashSet<hird_protocol::OpId>,
}

pub struct Generation {
    pub project: String,
    pub expected: ProjectIconExpectation,
    pub op_id: hird_protocol::OpId,
    pub status: String,
    request: Option<RpcId>,
    reconcile: bool,
}

/// An attempt persisted by the hub. Its original expectation is authoritative until the
/// user reviews any changed sharing scope; operation IDs are never replayed as mutations.
#[derive(Clone, Debug)]
pub struct Recovery {
    pub op_id: hird_protocol::OpId,
    pub project: String,
    pub project_id: Option<String>,
    pub status: String,
    pub reviewable: bool,
    pub cancellable: bool,
    pub uncertain: bool,
}
fn generation_active(state:&str)->bool {
    matches!(state,"starting"|"generating"|"preparing")
}
fn generation_label(state:&str)->&str {
    match state {
        "starting"=>"Starting…",
        "generating"=>"Generating image…",
        "preparing"=>"Preparing preview…",
        "ready"=>"Ready to review",
        "outcomeUnknown"=>"Outcome unknown — this attempt was not retried",
        _=>state,
    }
}
fn project_for_expectation<'a>(state:&'a AppState,expected:&ProjectIconExpectation)->Option<&'a hird_core::projects::Project> {
    state.projects.iter().find(|p|p.target==expected.registration.target && p.wire_id==expected.registration.project_id.as_str())
}
fn same_asset(current:&ProjectIconExpectation,original:&ProjectIconExpectation)->bool {
    current.registration==original.registration && current.binding_revision==original.binding_revision && current.asset_revision==original.asset_revision
}
fn matching_project<'a>(state:&'a AppState,expected:&ProjectIconExpectation)->Option<&'a hird_core::projects::Project> {
    let project=project_for_expectation(state,expected)?;
    let current=expectation(state,&project.id)?;
    same_asset(&current,expected).then_some(project)
}

pub fn saved_generator(state:&AppState)->Option<hird_protocol::ProjectIconGenerator>{
    serde_json::from_value(serde_json::to_value(state.project_icons.as_ref()?.generator.as_ref()?).ok()?).ok()
}

pub fn generator_choices(state: &AppState) -> Vec<(hird_protocol::ProjectIconGenerator, String)> {
    if !state.hub.attached{return Vec::new()}
    let mut choices = Vec::new();
    for target in &state.targets {
        if !target.connected() || !target.providers_fresh || !target.entry.enabled { continue }
        for provider in &target.providers {
            if provider.status != hird_protocol::ProviderStatus::Ready
                || !provider.capabilities.contains(&hird_protocol::Capability::ImageGeneration) { continue }
            for model in provider.models.iter().filter(|m| !m.hidden) {
                choices.push((hird_protocol::ProjectIconGenerator { target: target.entry.id.clone(),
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
        if !self.failed.contains_key(&key) && !self.verifying(&key) && !self.read.as_ref().is_some_and(|r| r.key == key) {
            let mut q = self.wanted.lock().unwrap();
            if q.len() < 64 && !q.iter().any(|(k, _, _)| k == &key) && length <= 1024 * 1024 {
                q.push_back((key, digest, length));
            }
        }
        None
    }

    fn verifying(&self,key:&Asset)->bool {
        match &self.verify {
            Some(Verify::Saved{key:k,..})=>k==key,
            #[cfg(feature="hub")]
            Some(Verify::Local{key:k,..})=>k==key,
            _=>false,
        }
    }
    pub fn clear_cache(&mut self) {
        self.encoded.clear();
        self.lru.lock().unwrap().clear();
        self.wanted.lock().unwrap().clear();
        self.failed.clear();
        self.verify=None;
        if let Some(read)=self.read.take() { self.retired_read=Some(read.request); }
    }
    fn retire_preview_read(&mut self) {
        if matches!(&self.verify,Some(Verify::Preview{..})){self.verify=None;}
        if let Some((_, request, _))=self.preview_read.take() { self.retired_read=Some(request); }
    }
    #[cfg(feature="hub")]
    pub fn set_local_cache(&mut self,path:Option<std::path::PathBuf>) { self.local_cache=path; }
    pub fn worker_pending(&self)->bool { self.verify.is_some() || matches!(&self.upload,Some(Upload::Hash{..})) }
    pub fn busy(&self) -> bool { self.upload.is_some() || self.mutation_op.is_some() || self.mutation.is_some() || self.generation.is_some() }

    pub fn begin_file(&mut self, client: &mut Client, project: &str, bytes: Vec<u8>) {
        if !client.state.hub.attached {self.error=Some("Connect to the hub first".into());return}
        if self.busy() { return }
        if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
            self.error = Some("Choose a non-empty image of at most 8 MiB".into()); return
        }
        let Some(expected) = expectation(&client.state, project) else {
            self.error = Some("Project icon metadata unavailable".into()); return
        };
        self.error = None;
        self.preview = None;
        self.retire_preview_read();
        self.upload=Some(Upload::Hash { project:project.into(), expected, work:hash_async(bytes) });
    }

    pub fn review_alternative(&mut self, client: &Client, project: &str, id: &str) {
        if self.busy() { return }
        let Some(expected) = expectation(&client.state,project) else { return };
        let Some(b) = binding(&client.state,project) else { return };
        let Some(a) = client.state.project_icons.as_ref().and_then(|v| v.alternatives.iter().find(|a| a.id == id && a.icon_key == b.icon_key)) else { return };
        self.retire_preview_read();
        self.error = None;
        self.preview = Some(Preview { project:project.into(), expected, staging_id:String::new(), recovered_alternative_id:Some(id.into()), manifest:a.manifest.clone(), variants:HashMap::new(),expires_at:None });
    }

    pub fn dismiss_alternative(&mut self, client: &mut Client, id: &str) {
        if !client.state.hub.attached {self.error=Some("Connect to the hub first".into());return}
        if self.busy() { return }
        let op = client.op_id();
        self.mutation_op=Some(op.clone());
        self.mutation_status=false;
        self.mutation_clears_preview=false;
        self.mutation = Some(client.project_icon_request("hub/projectIcon/dismissAlternative",&json!({"opId":op,"recoveredAlternativeId":id})));
    }

    pub fn set_generator(&mut self, client: &mut Client, generator: Option<&hird_protocol::ProjectIconGenerator>) {
        if !client.state.hub.attached {self.error=Some("Connect to the hub first".into());return}
        if self.busy() { return }
        let op = client.op_id();
        self.mutation_op=Some(op.clone());
        self.mutation_status=false;
        self.mutation_clears_preview=false;
        self.mutation = Some(client.project_icon_request("hub/projectIcon/setGenerator",&json!({"opId":op,"generator":generator})));
    }

    pub fn begin_generate(&mut self, client: &mut Client, project: &str, generator: &hird_protocol::ProjectIconGenerator, description: &str) {
        if !client.state.hub.attached {self.error=Some("Connect to the hub first".into());return}
        if self.busy() || description.trim().is_empty() || description.trim().chars().count()>2000 { return }
        if self.recoveries(client).iter().any(|r|r.project_id.as_deref()==Some(project) && r.cancellable) {
            self.error=Some("Open or cancel the previous generation attempt first".into());return
        }
        if !generator_choices(&client.state).iter().any(|(g,_)|g == generator) { self.error = Some("Choose an available generator".into()); return }
        let Some(expected) = expectation(&client.state, project) else { return };
        let op = client.op_id();
        let request = client.project_icon_request("hub/projectIcon/generate",&json!({"opId":op,"expected":expected,"generator":generator,"description":description.trim()}));
        self.error = None;
        self.preview=None;
        self.retire_preview_read();
        self.generation = Some(Generation {project:project.into(),expected,op_id:op,status:"Starting…".into(),request:Some(request),reconcile:false});
    }

    /// Outstanding generation receipts are shown for a fresh or reattached window. Completed
    /// non-generation operations are not listed; a terminal uncertain generation remains visible.
    pub fn recoveries(&self,client:&Client)->Vec<Recovery> {
        if !client.state.hub.attached {return Vec::new()}
        let state=&client.state;
        let Some(snapshot)=state.project_icons.as_ref() else{return Vec::new()};
        snapshot.operations.iter().rev().filter_map(|op| {
            let expected=op.expected.as_ref()?;
            if self.dismissed_recoveries.contains(&op.op_id) ||
                self.generation.as_ref().is_some_and(|g|g.op_id==op.op_id) ||
                self.preview.as_ref().is_some_and(|p|op.staging_id.as_ref()==Some(&p.staging_id)) {return None}
            let active=generation_active(&op.state);
            let ready=op.state=="ready";
            let uncertain=op.state=="outcomeUnknown";
            if !active && !ready && !uncertain {return None}
            let valid=matching_project(state,expected).is_some();
            let project=project_for_expectation(state,expected)
                .map(|p|format!("{} on {}",p.name,state.target_name(&p.target)))
                .unwrap_or_else(||format!("Removed project on {}",state.target_name(&expected.registration.target)));
            let mut status=generation_label(&op.state).to_owned();
            if let Some(error)=&op.error {status.push_str(&format!(" · {error}"));}
            if !valid && !uncertain {status.push_str(" · The project or saved icon changed");}
            Some(Recovery {op_id:op.op_id.clone(),project,project_id:project_for_expectation(state,expected).map(|p|p.id.clone()),status,
                reviewable:valid && (active || (ready && op.manifest.is_some() && op.staging_id.is_some())),
                cancellable:valid && (active||ready),uncertain})
        }).collect()
    }

    /// Reopen monitoring or review a recorded candidate. Query its status before consuming
    /// an old ready snapshot (the lease may have expired while no window was open).
    pub fn recover_generation(&mut self,client:&mut Client,id:&hird_protocol::OpId) {
        if self.busy() || self.preview.is_some() {return}
        if !self.recoveries(client).iter().any(|r|&r.op_id==id && r.reviewable) {return}
        let Some(expected)=client.state.project_icons.as_ref().and_then(|s|s.operations.iter().find(|o|&o.op_id==id)).and_then(|o|o.expected.clone()) else{return};
        let Some(project)=matching_project(&client.state,&expected).map(|p|p.id.clone()) else{return};
        let request=client.project_icon_request("hub/projectIcon/status",&json!({"opId":id}));
        self.error=None;
        self.generation=Some(Generation{project,expected,op_id:id.clone(),status:"Checking saved attempt…".into(),request:Some(request),reconcile:true});
    }

    pub fn cancel_recovered(&mut self,client:&mut Client,id:&hird_protocol::OpId) {
        if self.busy() {return}
        if !self.recoveries(client).iter().any(|r|&r.op_id==id && r.cancellable) {return}
        self.send_cancel_attempt(client,id);
    }

    /// Acknowledgement is window-local: the durable hub receipt is not removed or replayed.
    pub fn dismiss_recovery(&mut self,id:&hird_protocol::OpId) {
        self.dismissed_recoveries.insert(id.clone());
    }

    fn send_cancel_attempt(&mut self,client:&mut Client,id:&hird_protocol::OpId) {
        let op=client.op_id();
        self.mutation_op=Some(op.clone());
        self.mutation_status=false;
        self.mutation_clears_preview=false;
        self.mutation=Some(client.project_icon_request("hub/projectIcon/cancel",&json!({"opId":op,"attemptId":id})));
    }

    pub fn cancel_generation(&mut self, client: &mut Client) {
        if !client.state.hub.attached {self.error=Some("Connect to the hub first".into());return}
        if self.mutation_op.is_some(){return}
        let Some(id)=self.generation.as_ref().map(|g|g.op_id.clone()) else{return};
        self.send_cancel_attempt(client,&id);
    }

    pub fn refresh_scope(&mut self, client:&Client) -> bool {
        let Some(p)=self.preview.as_mut() else{return false};
        let Some(current)=expectation(&client.state,&p.project) else{return false};
        if !same_asset(&current,&p.expected) {return false}
        p.expected=current;
        self.error=None;
        true
    }

    fn generation_preview_invalid(&self,client:&Client)->bool {
        let Some((id,staging))=self.generation_preview.as_ref() else{return false};
        if self.preview.as_ref().is_none_or(|p|&p.staging_id!=staging) {return false}
        client.state.hub.attached && client.state.project_icons.as_ref().is_some_and(|s| {
            !s.operations.iter().any(|op|&op.op_id==id && op.state=="ready" && op.staging_id.as_ref()==Some(staging))
        })
    }

    pub fn use_preview(&mut self, client: &mut Client) {
        if !client.state.hub.attached {self.error=Some("Connect to the hub first".into());return}
        let Some(p) = &self.preview else { return };
        if self.busy() { return }
        if p.expired() || self.generation_preview_invalid(client) {self.error=Some("This preview expired. Choose the file or generate again.".into());return}
        let Some(current) = expectation(&client.state, &p.project) else { return };
        if serde_json::to_value(&current).ok() != serde_json::to_value(&p.expected).ok() {
            self.error = Some("The project or affected registrations changed. Review the current scope and choose the file again.".into()); return
        }
        let op = client.op_id();
        self.mutation_op=Some(op.clone());
        self.mutation_status=false;
        self.mutation_clears_preview=true;
        self.mutation = Some(client.project_icon_request("hub/projectIcon/use", &json!({"opId":op,"expected":p.expected,"stagingId":if p.recovered_alternative_id.is_none() {Some(&p.staging_id)} else {None},"recoveredAlternativeId":p.recovered_alternative_id})));
    }

    pub fn discard_preview(&mut self, client: &mut Client) {
        if !client.state.hub.attached {self.error=Some("Connect to the hub first".into());return}
        if self.mutation_op.is_some(){return}
        if let Some(p) = self.preview.take().filter(|p|p.recovered_alternative_id.is_none()) {
            let op = client.op_id();
            self.mutation_op=Some(op.clone());
        self.mutation_status=false;
        self.mutation_clears_preview=false;
        self.mutation = Some(client.project_icon_request("hub/projectIcon/cancel", &json!({"opId":op,"stagingId":p.staging_id})));
        }
        self.retire_preview_read();
    }

    pub fn remove(&mut self, client: &mut Client, expected: &ProjectIconExpectation) {
        if !client.state.hub.attached {self.error=Some("Connect to the hub first".into());return}
        if self.busy() { return }
        let op = client.op_id();
        self.mutation_op=Some(op.clone());
        self.mutation_status=false;
        self.mutation_clears_preview=false;
        self.mutation = Some(client.project_icon_request("hub/projectIcon/remove", &json!({"opId":op,"expected":expected})));
    }

    fn read_request(client: &mut Client, key: &Asset, offset: usize) -> RpcId {
        client.project_icon_request("hub/projectIcon/read", &json!({"iconKey":key.1,"assetRevision":key.2,"edge":key.3,"offset":offset}))
    }

    fn read_chunk(value: Value, bytes: &mut Vec<u8>, limit: usize) -> Result<bool,String> {
        let total = value.get("total").and_then(Value::as_u64).ok_or("Missing icon size")? as usize;
        let raw = STANDARD.decode(value.get("bytes").and_then(Value::as_str).ok_or("Missing icon bytes")?).map_err(|e| e.to_string())?;
        if raw.is_empty() || raw.len() > CHUNK || total != limit || bytes.len() + raw.len() > total {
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
            #[cfg(feature="hub")]
            let local_cache=self.local_cache.clone();
            *self = Self { hub, ..Default::default() };
            #[cfg(feature="hub")]
            {self.local_cache=local_cache;}
            changed = true;
        }
        let attached=client.state.hub.attached;
        if attached && !self.attached {
            self.failed.clear();
            if let Some(g)=self.generation.as_mut() { if g.request.is_none(){g.reconcile=true;} }
            if let Some(p)=self.preview.as_mut() { p.variants.retain(|_, bytes| !bytes.is_empty()); }
            changed=true;
        }
        self.attached=attached;
        if let Some(mut browser)=self.browser.take() {
            match browser.tick(client) {
                Some(Ok(Some(bytes))) => { self.begin_file(client,&browser.project,bytes); changed=true; }
                Some(Ok(None)) | Some(Err(_)) => {self.browser=Some(browser);changed=true;}
                None=>self.browser=Some(browser),
            }
        }
        if let Some(request)=self.retired_read.clone() {
            if client.take_project_icon_response(request).is_some() { self.retired_read=None; changed=true; }
        }
        if let Some(verify)=self.verify.take() {
            let work=match &verify {
                Verify::Saved{work,..}|Verify::Preview{work,..}=>work,
                #[cfg(feature="hub")]
                Verify::Local{work,..}=>work,
            };
            match work.try_recv() {
                Ok((bytes,actual)) => {
                    changed=true;
                    match verify {
                        Verify::Saved{key,digest,..} if actual==digest && client.state.project_icons.as_ref().is_some_and(|s|s.states.get(&key.1).is_some_and(|state|state.asset_revision()==key.2)) => {
                            self.insert_encoded(key,bytes);
                        }
                        Verify::Saved{key,..} => {if self.failed.len()>=64{self.failed.clear();}self.failed.insert(key,());}
                        #[cfg(feature="hub")]
                        Verify::Local{key,digest,length,..} => {
                            if actual==digest && bytes.len()==length && client.state.project_icons.as_ref().is_some_and(|s|s.states.get(&key.1).is_some_and(|state|state.asset_revision()==key.2)) {
                                self.insert_encoded(key,bytes);
                            } else if attached {
                                let request=Self::read_request(client,&key,0);
                                self.read=Some(Read{key,digest,length,bytes:Vec::new(),request});
                            } else {
                                // The local cache miss is harmless offline; retry only once the hub reconnects.
                                if self.failed.len()>=64{self.failed.clear();}
                                self.failed.insert(key,());
                            }
                        }
                        Verify::Preview{edge,revision,digest,..} => {
                            if let Some(p)=self.preview.as_mut().filter(|p|p.manifest.asset_revision==revision) {
                                if digest==actual {p.variants.insert(edge,bytes);}
                                else {p.variants.insert(edge,Vec::new());self.error=Some("Preview digest mismatch".into());}
                            }
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty)=>self.verify=Some(verify),
                Err(_)=>{self.error=Some("Icon verification worker stopped".into());changed=true;}
            }
        }
        // Existing revisions are part of the key. Old bytes may be evicted normally, but can
        // never be displayed for a new binding. A hub switch clears all outstanding work.
        if let Some(mut read) = self.read.take() {
            if let Some(result) = client.take_project_icon_response(read.request.clone()) {
                changed = true;
                let lost=result.as_ref().err().is_some_and(|e|e.starts_with("Outcome unknown:"));
                match result.and_then(|v| Self::read_chunk(v, &mut read.bytes, read.length)) {
                    Ok(false) if attached => { read.request = Self::read_request(client, &read.key, read.bytes.len()); self.read = Some(read); }
                    Ok(false) => {self.wanted.lock().unwrap().push_front((read.key,read.digest,read.length));}
                    Ok(true) if read.bytes.len()==read.length => {
                        self.verify=Some(Verify::Saved {key:read.key,digest:read.digest,work:hash_async(read.bytes)});
                    }
                    _ if lost => {},
                    _ => { if self.failed.len() >= 64 { self.failed.clear(); } self.failed.insert(read.key, ()); }
                }
            } else { self.read = Some(read); }
        }
        #[cfg(feature="hub")]
        let can_read=attached||self.local_cache.is_some();
        #[cfg(not(feature="hub"))]
        let can_read=attached;
        if can_read && self.read.is_none() && self.preview_read.is_none() && self.retired_read.is_none() && self.verify.is_none() && self.preview.as_ref().is_none_or(|p|p.expired() || p.variants.len()>=8) {
            let wanted = self.wanted.lock().unwrap().pop_front();
            if let Some((key, digest, length)) = wanted.filter(|(k,_,_)|client.state.project_icons.as_ref().is_some_and(|s|s.states.get(&k.1).is_some_and(|state|state.asset_revision()==k.2))) {
                #[cfg(feature="hub")]
                if let Some(path)=self.local_cache.clone() {
                    let (tx,work)=std::sync::mpsc::channel();
                    let (hub,icon,d,e)=(key.0.clone(),key.1.clone(),digest.clone(),key.3);
                    std::thread::spawn(move || {
                        let bytes=hird_hub::cache::Cache::open_read_only(&path).ok()
                            .filter(|cache|cache.project_icon_hub_id().ok().flatten().as_deref()==Some(hub.as_str()))
                            .and_then(|cache|cache.project_icon_variant(&icon,&d,e).ok().flatten()).unwrap_or_default();
                        let actual=format!("{:x}",Sha256::digest(&bytes));
                        let _=tx.send((bytes,actual));
                    });
                    self.verify=Some(Verify::Local{key,digest,length,work});
                    return true;
                }
                let request = Self::read_request(client, &key, 0);
                self.read = Some(Read { key, digest, length, bytes: Vec::new(), request });
                changed = true;
            }
        }
        if let Some(Upload::Hash{project,expected,work})=self.upload.take_if(|u|matches!(u,Upload::Hash{..})) {
            match work.try_recv() {
                Ok((bytes,digest)) if attached && expectation(&client.state,&project).as_ref()==Some(&expected) => {
                    let op=client.op_id();
                    let request=client.project_icon_request("hub/projectIcon/fileBegin",&json!({"opId":op,"expected":expected,"byteLength":bytes.len(),"sha256":digest}));
                    self.upload_op=Some(op);
                    self.upload_reconcile=false;
                    self.upload=Some(Upload::Begin{project,expected,bytes,request});
                    changed=true;
                }
                Ok(_)=>{self.error=Some("Project or connection changed while preparing the file".into());changed=true;}
                Err(std::sync::mpsc::TryRecvError::Empty)=>self.upload=Some(Upload::Hash{project,expected,work}),
                Err(_)=>{self.error=Some("File preparation worker stopped".into());changed=true;}
            }
        }
        if let Some(upload) = self.upload.take_if(|u|!matches!(u,Upload::Hash{..})) {
            let request = match &upload { Upload::Hash{..}=>unreachable!(), Upload::Begin{request,..}|Upload::Chunk{request,..}|Upload::End{request,..} => request.clone() };
            let result=if self.upload_reconcile {
                if self.upload_status_request.is_none() && attached {
                    self.upload_status_request=Some(client.project_icon_request("hub/projectIcon/status",&json!({"opId":self.upload_op})));
                    changed=true;
                }
                self.upload_status_request.clone().and_then(|id|client.take_project_icon_response(id)).map(|r|{
                    self.upload_status_request=None;
                    r.and_then(|value|{
                        let receipt:Option<ProjectIconOperation>=serde_json::from_value(value).map_err(|e|e.to_string())?;
                        let receipt=receipt.ok_or("Outcome unknown: no upload receipt; choose the file again after reviewing.")?;
                        if receipt.state!="succeeded" {return Err(receipt.error.unwrap_or_else(||format!("Upload status: {}",receipt.state)))}
                        match &upload {
                            Upload::Begin{..}=>Ok(json!({"stagingId":receipt.staging_id})),
                            Upload::Chunk{..}=>Ok(json!({})),
                            Upload::End{..}=>receipt.manifest.map(|m|json!(m)).ok_or("Upload receipt has no manifest".into()),
                            Upload::Hash{..}=>unreachable!(),
                        }
                    })
                })
            } else {client.take_project_icon_response(request)};
            if let Some(result) = result {
                changed = true;
                match result {
                    Err(e) if e.starts_with("Outcome unknown: connection lost") => {
                        self.upload_reconcile=true;
                        self.upload=Some(upload);
                    }
                    Err(e) => {self.upload_op=None;self.upload_reconcile=false;self.error=Some(e);}
                    Ok(v) => {
                        self.upload_op=None;
                        self.upload_reconcile=false;
                        match upload {
                        Upload::Hash{..}=>unreachable!(),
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
                }
            } else { self.upload = Some(upload); }
        }
        if attached && self.mutation.is_none() && self.mutation_op.is_some() {
            self.mutation_status=true;
            self.mutation=Some(client.project_icon_request("hub/projectIcon/status",&json!({"opId":self.mutation_op})));
            changed=true;
        }
        if let Some(request) = self.mutation.clone() {
            if let Some(result) = client.take_project_icon_response(request) {
                changed = true;
                self.mutation = None;
                match result {
                    Err(e) if e.starts_with("Outcome unknown:") => self.error=Some(e),
                    Err(e) => { self.mutation_op=None; self.error=Some(e); }
                    Ok(value) => {
                        self.mutation_op=None;
                        if self.mutation_status {
                            match serde_json::from_value::<Option<ProjectIconOperation>>(value) {
                                Ok(Some(op)) if ["succeeded","cancelled"].contains(&op.state.as_str()) => {
                                    self.error=None; if self.mutation_clears_preview {self.preview=None; self.retire_preview_read();}
                                }
                                Ok(Some(op)) => self.error=Some(op.error.unwrap_or_else(||format!("Operation status: {}",op.state))),
                                _ => self.error=Some("Outcome unknown: the hub has no operation receipt. Review current settings before trying again.".into()),
                            }
                            client.project_icons_list();
                        } else {
                            self.error=None; if self.mutation_clears_preview {self.preview=None; self.retire_preview_read();}
                        }
                    }
                }
            }
        }
        if let Some(mut g) = self.generation.take() {
            let mut definitive_failure=false;
            if let Some(req) = g.request.clone() {
                if let Some(result) = client.take_project_icon_response(req) {
                    changed = true;
                    g.request = None;
                    match result {
                        Err(err) if err.starts_with("Outcome unknown:") => { g.reconcile=true; g.status="Reconciling…".into(); }
                        Err(err) => { g.reconcile=false; self.error=Some(err); definitive_failure=true; }
                        Ok(value) if g.reconcile => {
                            g.reconcile=false;
                            // Client already applied the status in wire order. The raw reply is
                            // just an acknowledgement; newer progress must remain authoritative.
                            if value.is_null() && !client.state.project_icons.as_ref().is_some_and(|s|s.operations.iter().any(|o|o.op_id==g.op_id)) {
                                self.error=Some("Outcome unknown: generation receipt unavailable. Do not retry automatically.".into());
                                definitive_failure=true;
                            }
                        }
                        Ok(_) => {}
                    }
                }
            }
            if g.reconcile && g.request.is_none() && attached {
                g.request=Some(client.project_icon_request("hub/projectIcon/status",&json!({"opId":g.op_id})));
                changed=true;
            }
            let receipt = client.state.project_icons.as_ref().and_then(|v| v.operations.iter().find(|op|op.op_id == g.op_id));
            match receipt {
                _ if definitive_failure => {changed=true;},
                _ if g.reconcile => {self.generation=Some(g);},
                Some(op) if op.state == "ready" => {
                    if matching_project(&client.state,&g.expected).is_none() {
                        self.error=Some("The project binding or saved icon changed. This candidate cannot be used.".into());
                    } else if let (Some(staging), Some(manifest)) = (&op.staging_id,&op.manifest) {
                        self.generation_preview=Some((g.op_id.clone(),staging.clone()));
                        self.preview = Some(Preview {project:g.project,expected:g.expected,staging_id:staging.clone(),manifest:manifest.clone(),recovered_alternative_id:None,variants:HashMap::new(),expires_at:lease()});
                    } else { self.error = Some("The generation completed without a preview".into()); }
                    changed = true;
                }
                Some(op) if ["failed","cancelled","expired","outcomeUnknown"].contains(&op.state.as_str()) => {
                    self.error = op.error.clone().or_else(||Some(op.state.clone())); changed=true;
                }
                Some(op) => { let label=generation_label(&op.state); if g.status != label { g.status = label.to_owned(); changed = true; } self.generation=Some(g); }
                None if !g.reconcile && g.request.is_none() && self.error.is_some() => { changed=true; }
                None => { self.generation=Some(g); }
            }
        }
        if self.generation_preview_invalid(client) {
            self.generation_preview=None;
            self.retire_preview_read();
            if let Some(p)=self.preview.as_mut() {
                p.expires_at=Some(std::time::Instant::now());
                p.variants.clear();
            }
            self.error=Some("This generation preview is no longer available. Review current settings before generating again.".into());
            changed=true;
        }
        if let Some(p) = self.preview.as_mut() {
            if let Some((edge, request, mut bytes)) = self.preview_read.take() {
                if let Some(result) = client.take_project_icon_response(request.clone()) {
                    changed = true;
                    let Some(variant) = p.manifest.variants.iter().find(|v| v.edge == Some(edge)) else { return changed };
                    let lost=result.as_ref().err().is_some_and(|e|e.starts_with("Outcome unknown:"));
                    match result.and_then(|v| Self::read_chunk(v, &mut bytes, variant.byte_length as usize)) {
                        Ok(true) if bytes.len() == variant.byte_length as usize => { self.verify=Some(Verify::Preview{edge,revision:p.manifest.asset_revision.clone(),digest:variant.sha256.clone(),work:hash_async(bytes)}); }
                        Ok(false) if attached => {
                            let request = client.project_icon_request("hub/projectIcon/read", &json!({"stagingId":if p.recovered_alternative_id.is_none() {Some(&p.staging_id)} else {None},"recoveredAlternativeId":p.recovered_alternative_id,"edge":edge,"offset":bytes.len()}));
                            self.preview_read = Some((edge, request, bytes));
                        }
                        _ if lost || !attached => {},
                        _ => { self.error = Some("The icon preview could not be loaded".into()); p.variants.insert(edge, Vec::new()); }
                    }
                } else { self.preview_read = Some((edge, request, bytes)); }
            }
            if attached && self.preview_read.is_none() && self.read.is_none() && self.retired_read.is_none() && self.verify.is_none() && !p.expired() {
                if let Some(edge) = [12,16,20,32,24,40,48,64].into_iter().find(|e| !p.variants.contains_key(e)) {
                    let request = client.project_icon_request("hub/projectIcon/read", &json!({"stagingId":if p.recovered_alternative_id.is_none() {Some(&p.staging_id)} else {None},"recoveredAlternativeId":p.recovered_alternative_id,"edge":edge,"offset":0}));
                    self.preview_read = Some((edge,request,Vec::new()));
                    changed = true;
                }
            }
        }
        changed
    }

    fn insert_encoded(&mut self,key:Asset,bytes:Vec<u8>) {
        let mut lru=self.lru.lock().unwrap();
        lru.retain(|k|k!=&key);lru.push_back(key.clone());
        self.encoded.insert(key,bytes);
        while self.encoded.values().map(Vec::len).sum::<usize>()>CACHE_BYTES {
            let Some(k)=lru.pop_front() else{break};self.encoded.remove(&k);
        }
    }

    fn send_chunk(&mut self, client: &mut Client, project: String, expected: ProjectIconExpectation, bytes: Vec<u8>, staging: String, offset: usize) {
        let op = client.op_id();
        self.upload_op=Some(op.clone());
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

type DecodeResult=std::sync::mpsc::Receiver<Option<egui::ColorImage>>;
#[derive(Default)]
struct Textures {
    ready: VecDeque<(Vec<u8>,Option<egui::TextureHandle>)>,
    pending: Option<(Vec<u8>,DecodeResult)>,
}
const TEXTURE_CACHE:&str="project-icon-textures";
pub fn clear_textures(ctx:&egui::Context) {
    ctx.data_mut(|d|d.remove::<std::sync::Arc<Mutex<Textures>>>(egui::Id::new(TEXTURE_CACHE)));
}
fn texture(ctx: &egui::Context, bytes: &[u8]) -> Option<egui::TextureHandle> {
    if bytes.is_empty(){return None}
    let id=egui::Id::new(TEXTURE_CACHE);
    let cache=ctx.data_mut(|d|d.get_temp_mut_or_default::<std::sync::Arc<Mutex<Textures>>>(id).clone());
    let mut cache=cache.lock().unwrap();
    if let Some((key,work))=cache.pending.take() {
        match work.try_recv() {
            Ok(result)=>{
                let handle=result.map(|image|ctx.load_texture("project icon",image,egui::TextureOptions::LINEAR));
                cache.ready.push_back((key,handle));
                while cache.ready.len()>64{cache.ready.pop_front();}
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Empty)=>cache.pending=Some((key,work)),
            Err(_)=>{cache.ready.push_back((key,None));}
        }
    }
    if let Some(i)=cache.ready.iter().position(|(k,_)|k==bytes) {
        let item=cache.ready.remove(i)?;
        let handle=item.1.clone();
        cache.ready.push_back(item);
        return handle
    }
    if cache.pending.is_none() {
        let raw=bytes.to_vec();
        let (tx,rx)=std::sync::mpsc::channel();
        let wake=ctx.clone();
        std::thread::spawn(move || {
            let mut reader=image::ImageReader::with_format(std::io::Cursor::new(raw),image::ImageFormat::Png);
            let mut limits=image::Limits::default();
            limits.max_image_width=Some(64);limits.max_image_height=Some(64);limits.max_alloc=Some(1024*1024);
            reader.limits(limits);
            let result=reader.decode().ok().map(|image|image.into_rgba8()).filter(|image|image.width()<=64 && image.height()<=64)
                .map(|image|egui::ColorImage::from_rgba_unmultiplied([image.width() as usize,image.height() as usize],image.as_raw()));
            let _=tx.send(result);
            wake.request_repaint();
        });
        cache.pending=Some((bytes.to_vec(),rx));
    }
    None
}

pub fn paint_project(ui: &egui::Ui, app: &crate::app::HirdApp, rect: egui::Rect, project_id: &str, name: &str) {
    if !ui.is_rect_visible(rect) { return }
    let bytes = app.project_icons.encoded(&app.client, project_id, edge(rect.width(),ui.ctx().pixels_per_point()));
    if bytes.is_none() && app.client.state.hub.attached && app.project_icons.preview.as_ref().is_none_or(|p|p.expired() || p.variants.len()>=8) && app.project_icons.retired_read.is_none() && app.project_icons.read.is_none() && app.project_icons.verify.is_none() && !app.project_icons.wanted.lock().unwrap().is_empty() { ui.ctx().request_repaint(); }
    paint(ui,&app.p,rect,name,bytes);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn recovery_fixture()->(ProjectIcons,Client,ProjectIconExpectation) {
        let (mut client,_)=crate::app::demo_client(hird_core::demo::Scenario::Fleet);
        let p=client.state.projects.first().expect("fleet projects");
        let registration=ProjectRegistrationKey {target:p.target.clone(),project_id:hird_protocol::ProjectId::new(p.wire_id.clone())};
        let expected=ProjectIconExpectation {registration:registration.clone(),binding_revision:"binding".into(),membership_revision:"members".into(),asset_revision:"asset".into()};
        let mut snapshot=HubProjectIconListResult::default();
        snapshot.bindings.push(ProjectIconBinding {registration,project_name:p.name.clone(),project:None,icon_key:"fixture".into(),binding_revision:expected.binding_revision.clone(),membership_revision:expected.membership_revision.clone()});
        snapshot.states.insert("fixture".into(),ProjectIconState::NeverSet{asset_revision:expected.asset_revision.clone()});
        for (id,state) in [("running","generating"),("ready","ready"),("unknown","outcomeUnknown"),("cancelled","cancelled")] {
            snapshot.operations.push(ProjectIconOperation {
                op_id:hird_protocol::OpId::new(id),state:state.into(),error:None,expected:Some(expected.clone()),
                staging_id:(state=="ready").then(||"fixture-staging".into()),
                manifest:(state=="ready").then(||ProjectIconManifest{asset_revision:"candidate".into(),digest:"candidate".into(),has_transparency:true,variants:Vec::new()}),
            });
        }
        client.state.project_icons=Some(snapshot);
        let icons=ProjectIcons{hub:client.state.hub.hub_id.clone(),attached:true,..Default::default()};
        (icons,client,expected)
    }

    #[test]
    fn fresh_window_lists_running_ready_and_uncertain_receipts() {
        let (mut icons,mut client,expected)=recovery_fixture();
        let rows=icons.recoveries(&client);
        assert_eq!(rows.len(),3);
        assert!(rows.iter().find(|r|r.op_id.as_str()=="running").is_some_and(|r|r.reviewable&&r.cancellable&&!r.uncertain));
        assert!(rows.iter().find(|r|r.op_id.as_str()=="ready").is_some_and(|r|r.reviewable&&r.cancellable));
        assert!(rows.iter().find(|r|r.op_id.as_str()=="unknown").is_some_and(|r|r.uncertain&&!r.reviewable&&!r.cancellable));
        icons.dismiss_recovery(&hird_protocol::OpId::new("unknown"));
        assert_eq!(icons.recoveries(&client).len(),2);
        assert!(icons.generation.is_none() && icons.preview.is_none());
        icons.recover_generation(&mut client,&hird_protocol::OpId::new("ready"));
        assert!(icons.preview.is_none()); // the old list is not evidence of a current lease
        let g=icons.generation.as_ref().expect("explicit status query");
        assert_eq!(g.expected,expected);
        assert!(g.reconcile && g.request.is_some());
        icons.tick(&mut client); // no response consumed yet, and stale ready list must not open a preview
        assert!(icons.preview.is_none());
    }

    #[derive(Default)]
    struct RecoveryWire { sent:Vec<hird_protocol::rpc::Message>, inbox:VecDeque<hird_protocol::rpc::Message> }
    type SharedWire=std::rc::Rc<std::cell::RefCell<RecoveryWire>>;
    struct RecoveryLink(SharedWire);
    impl hird_core::link::HubLink for RecoveryLink {
        fn send(&mut self,m:hird_protocol::rpc::Message){self.0.borrow_mut().sent.push(m);}
        fn poll(&mut self)->Option<hird_protocol::rpc::Message>{self.0.borrow_mut().inbox.pop_front()}
    }
    fn recorded_recovery()->(ProjectIcons,Client,ProjectIconExpectation,SharedWire) {
        let (icons,fixture,expected)=recovery_fixture();
        let wire=SharedWire::default();
        let mut client=Client::new(Box::new(RecoveryLink(wire.clone())),crate::BUILD,hird_protocol::ClientId::new("recovery-test"));
        client.state=fixture.state;
        (icons,client,expected,wire)
    }

    #[test]
    fn opening_saved_attempt_queries_status_and_opens_ready_candidate_without_generating() {
        use hird_protocol::rpc::Message;
        let (mut icons,mut client,expected,wire)=recorded_recovery();
        icons.recover_generation(&mut client,&hird_protocol::OpId::new("ready"));
        let request=icons.generation.as_ref().unwrap().request.clone().unwrap();
        {
            let wire=wire.borrow();
            assert!(wire.sent.iter().any(|m|matches!(m,Message::Request{method,params,..} if method=="hub/projectIcon/status" && params["opId"]=="ready")));
            assert!(!wire.sent.iter().any(|m|matches!(m,Message::Request{method,..} if method=="hub/projectIcon/generate")));
        }
        let op=client.state.project_icons.as_ref().unwrap().operations.iter().find(|o|o.op_id.as_str()=="ready").unwrap().clone();
        wire.borrow_mut().inbox.push_back(Message::Response{id:request,result:json!(op)});
        client.pump();
        icons.tick(&mut client);
        let preview=icons.preview.as_ref().expect("ready receipt was verified by status");
        assert_eq!(preview.expected,expected);
        assert_eq!(preview.staging_id,"fixture-staging");
        assert!(icons.generation.is_none());

        // A terminal receipt arriving while the restored preview is open invalidates its
        // lease immediately instead of trusting a freshly started client-side timer.
        let mut expired=op;
        expired.state="expired".into(); expired.staging_id=None; expired.manifest=None;
        wire.borrow_mut().inbox.push_back(Message::notification("hub/projectIcon/progress",json!(expired)));
        client.pump();
        icons.tick(&mut client);
        assert!(icons.preview.as_ref().unwrap().expired());
        assert!(icons.preview.as_ref().unwrap().variants.is_empty());
    }

    #[test]
    fn later_progress_in_same_pump_wins_over_status_in_either_direction() {
        use hird_protocol::rpc::Message;
        for (older,newer) in [("generating","ready"),("ready","cancelled"),("ready","generating"),("generating","cancelled"),("ready","expired")] {
            let (mut icons,mut client,_,wire)=recorded_recovery();
            icons.recover_generation(&mut client,&hird_protocol::OpId::new("ready"));
            let request=icons.generation.as_ref().unwrap().request.clone().unwrap();
            let mut op=client.state.project_icons.as_ref().unwrap().operations.iter().find(|o|o.op_id.as_str()=="ready").unwrap().clone();
            op.state=older.into();
            wire.borrow_mut().inbox.push_back(Message::Response{id:request,result:json!(op)});
            op.state=newer.into();
            if newer!="ready" {op.staging_id=None;op.manifest=None;}
            wire.borrow_mut().inbox.push_back(Message::notification("hub/projectIcon/progress",json!(op)));
            client.pump();
            icons.tick(&mut client);
            assert_eq!(client.state.project_icons.as_ref().unwrap().operations.iter().find(|o|o.op_id.as_str()=="ready").unwrap().state,newer);
            assert_eq!(icons.preview.is_some(),newer=="ready");
            assert_eq!(icons.generation.is_some(),newer=="generating");
        }
    }

    #[test]
    fn recovered_preview_can_review_changed_membership_but_not_changed_asset() {
        let (mut icons,mut client,expected)=recovery_fixture();
        let snapshot=client.state.project_icons.as_mut().unwrap();
        snapshot.bindings[0].membership_revision="members-new".into();
        assert!(icons.recoveries(&client).iter().any(|r|r.op_id.as_str()=="ready"&&r.reviewable));
        let project=matching_project(&client.state,&expected).unwrap().id.clone();
        let manifest=client.state.project_icons.as_ref().unwrap().operations.iter().find(|o|o.state=="ready").unwrap().manifest.clone().unwrap();
        icons.preview=Some(Preview{project:project.clone(),expected:expected.clone(),staging_id:"fixture-staging".into(),manifest,recovered_alternative_id:None,variants:HashMap::new(),expires_at:None});
        assert_ne!(expectation(&client.state,&project).unwrap(),expected);
        assert!(icons.refresh_scope(&client));
        assert_eq!(icons.preview.as_ref().unwrap().expected.membership_revision,"members-new");
        client.state.project_icons.as_mut().unwrap().states.insert("fixture".into(),ProjectIconState::Cleared{asset_revision:"changed".into()});
        assert!(!icons.refresh_scope(&client));
        icons.preview=None;
        assert!(icons.recoveries(&client).iter().all(|r|!r.reviewable&&!r.cancellable));
    }

    #[test]
    fn chunks_enforce_manifest_size_and_bounds() {
        let mut verified=Vec::new();
        let first=json!({"bytes":STANDARD.encode(vec![1;CHUNK]),"total":CHUNK+2});
        assert!(!ProjectIcons::read_chunk(first,&mut verified,CHUNK+2).unwrap());
        let bad_total=json!({"bytes":STANDARD.encode([2]),"total":CHUNK+1});
        assert!(ProjectIcons::read_chunk(bad_total,&mut verified,CHUNK+2).is_err());
        assert_eq!(verified.len(),CHUNK);
        let end=json!({"bytes":STANDARD.encode([2,3]),"total":CHUNK+2});
        assert!(ProjectIcons::read_chunk(end,&mut verified,CHUNK+2).unwrap());
        let too_large=json!({"bytes":STANDARD.encode(vec![0;CHUNK+1]),"total":CHUNK+1});
        assert!(ProjectIcons::read_chunk(too_large,&mut Vec::new(),CHUNK+1).is_err());
    }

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
pub(crate) fn menu_icon(ctx:&egui::Context,app:&crate::app::HirdApp,project:&hird_core::projects::Project)->MenuIcon {
    let edge=edge(16.,ctx.pixels_per_point());
    let bytes=app.project_icons.peek(&app.client.state,&project.id,edge).map(<[u8]>::to_vec);
    let request=app.client.state.hub.attached && bytes.is_none() && asset(&app.client.state,&project.id,edge).is_some_and(|(key,_,_)|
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
pub(crate) fn queue_menu_icons(ctx:&egui::Context,app:&crate::app::HirdApp) {
    let requests=ctx.data_mut(|d| { let id=egui::Id::new(MENU_WANTED); let v=d.get_temp::<Vec<(String,u32)>>(id).unwrap_or_default(); d.remove::<Vec<(String,u32)>>(id); v });
    for (id,edge) in requests {app.project_icons.encoded(&app.client,&id,edge);}
}

/// Isolated synthetic artwork for the demo/capture surfaces, never used by live clients.
pub(crate) fn demo_fixture(app:&mut crate::app::HirdApp) {
    const ART:&[(u32,&[u8])]=&[
        (12,include_bytes!("../assets/project-icon-fixture/12.png")),
        (16,include_bytes!("../assets/project-icon-fixture/16.png")),
        (20,include_bytes!("../assets/project-icon-fixture/20.png")),
        (24,include_bytes!("../assets/project-icon-fixture/24.png")),
        (32,include_bytes!("../assets/project-icon-fixture/32.png")),
        (40,include_bytes!("../assets/project-icon-fixture/40.png")),
        (48,include_bytes!("../assets/project-icon-fixture/48.png")),
        (64,include_bytes!("../assets/project-icon-fixture/64.png")),
        (128,include_bytes!("../assets/project-icon-fixture/128.png")),
    ];
    if app.demo.is_none(){return}
    let mut snapshot=HubProjectIconListResult::default();
    app.project_icons.hub=app.client.state.hub.hub_id.clone();
    let hub=app.project_icons.hub.clone().unwrap_or_default();
    for (i,p) in app.client.state.projects.iter().enumerate() {
        let key=format!("demo-art-{}",i);
        let binding=ProjectIconBinding{
            registration:ProjectRegistrationKey {target:p.target.clone(),project_id:hird_protocol::ProjectId::new(p.wire_id.clone())},
            project_name:p.name.clone(),project:None,icon_key:key.clone(),binding_revision:"demo-binding".into(),membership_revision:"demo-members".into(),
        };
        snapshot.bindings.push(binding);
        let revision="demo-revision".to_string();
        if i%2==0 {
            let variants=ART.iter().map(|(edge,bytes)| {
                app.project_icons.insert_encoded((hub.clone(),key.clone(),revision.clone(),*edge),bytes.to_vec());
                ProjectIconVariant{edge:Some(*edge),width:*edge,height:*edge,byte_length:bytes.len() as u64,sha256:format!("{:x}",Sha256::digest(bytes))}
            }).collect();
            snapshot.states.insert(key,ProjectIconState::Set{manifest:ProjectIconManifest{asset_revision:revision,digest:"demo-fixture".into(),has_transparency:true,variants}});
        } else {
            snapshot.states.insert(key,ProjectIconState::NeverSet{asset_revision:revision});
        }
    }
    app.client.state.project_icons=Some(snapshot);
}
