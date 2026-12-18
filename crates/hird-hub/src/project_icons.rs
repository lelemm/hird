//! Durable, hub-local project icon library. All calls run on the store worker.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageDecoder, ImageEncoder, ImageFormat, RgbaImage};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use hird_protocol::attach::project_icons::*;
use hird_protocol::{OpId, Project, ProjectIconRepoIdentity, TargetId};

#[path = "project_names.rs"]
mod names;
pub(crate) use names::{NameNotice, NameRename};

const MIB: usize = 1024 * 1024;
const INPUT: usize = 8 * MIB;
const STORE: usize = 256 * MIB;
const STAGING: usize = 64 * MIB;
const CHUNK: usize = 8192;
const LEASE: Duration = Duration::from_secs(900);
const RECEIPT_RETENTION_MS:u64=14*24*60*60*1000;
const MAX_RECEIPTS:u64=32768; // file chunks also have receipts (up to 1024 per upload)
const EDGES: [u32; 11] = [12,16,20,24,32,40,48,64,128,256,512];

fn err(e: impl std::fmt::Display) -> String { e.to_string() }
fn digest(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }
fn now_ms()->u64 {std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0,|d|d.as_millis().min(u64::MAX as u128) as u64)}
fn json<T: serde::Serialize>(value: &T) -> Result<String,String> { serde_json::to_string(value).map_err(err) }

#[derive(Debug)]
struct Candidate {
    expected: ProjectIconExpectation,
    length: u64,
    sha: String,
    file: tempfile::NamedTempFile,
    received: u64,
    prepared: Option<ProjectIconManifest>,
    variants: BTreeMap<String, tempfile::NamedTempFile>,
    expires: Instant,
}

#[derive(Debug)]
pub(crate) struct Store {
    conn: Connection,
    data: HubProjectIconListResult,
    candidates: BTreeMap<String, Candidate>,
    seq: u64,
    directory: std::path::PathBuf,
    mutation_receipt: Option<String>,
    /// Name notices handed to the core and not yet shown or given back (project_names).
    notice_claims: BTreeSet<i64>,
}

impl Store {
    pub(crate) fn open(file: &Path) -> Result<Self,String> {
        let conn = Connection::open(file).map_err(err)?;
        crate::paths::make_private_file(file).map_err(err)?;
        let version:u32=conn.query_row("PRAGMA user_version",[],|r|r.get(0)).map_err(err)?;
        if version>2 {return Err("A newer hub wrote this icon library; update before opening it.".into());}
        conn.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;").map_err(err)?;
        if version==0 {
            conn.execute_batch("BEGIN IMMEDIATE;
              CREATE TABLE IF NOT EXISTS metadata(id INTEGER PRIMARY KEY CHECK(id=1), snapshot TEXT NOT NULL, seq INTEGER NOT NULL);
              CREATE TABLE IF NOT EXISTS blobs(digest TEXT PRIMARY KEY, bytes BLOB NOT NULL);
              CREATE TABLE IF NOT EXISTS receipts(id TEXT PRIMARY KEY, input TEXT NOT NULL, result TEXT, error TEXT, stage TEXT, created_ms INTEGER NOT NULL);
              CREATE TABLE IF NOT EXISTS catalog_targets(target TEXT PRIMARY KEY);
              CREATE INDEX IF NOT EXISTS receipts_created ON receipts(created_ms);
              PRAGMA user_version=2; COMMIT;").map_err(err)?;
        } else if version==1 {
            // V1 was only an experiment; retain its known bindings and receipts.
            conn.execute_batch("BEGIN IMMEDIATE;
              ALTER TABLE receipts ADD COLUMN created_ms INTEGER NOT NULL DEFAULT 0;
              CREATE TABLE catalog_targets(target TEXT PRIMARY KEY);
              CREATE INDEX receipts_created ON receipts(created_ms);
              UPDATE receipts SET created_ms=CAST(strftime('%s','now') AS INTEGER)*1000 WHERE created_ms=0;
              PRAGMA user_version=2; COMMIT;").map_err(err)?;
        }
        let row: Option<(String,u64)> = conn.query_row("SELECT snapshot,seq FROM metadata WHERE id=1", [], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(err)?;
        let (data,seq) = match row { Some((s,n)) => (serde_json::from_str(&s).map_err(err)?,n), None => (Default::default(),0) };
        let directory = file.parent().unwrap_or(Path::new(".")).join("project-icon-staging");
        crate::paths::ensure_private_dir(&directory).map_err(err)?;
        // All candidate leases belong to one running hub only.
        for e in std::fs::read_dir(&directory).map_err(err)? { let e=e.map_err(err)?; if e.file_type().map_err(err)?.is_file() { std::fs::remove_file(e.path()).map_err(err)?; } }
        let mut this = Self { conn, data, candidates:BTreeMap::new(),seq,directory,mutation_receipt:None,notice_claims:BTreeSet::new() };
        let mut next = this.data.clone();
        for op in &mut next.operations {
            if matches!(op.state.as_str(), "accepted" | "starting" | "generating" | "running" | "preparing" | "ready") {
                op.state = "outcomeUnknown".into(); op.error = Some("The hub restarted; the candidate lease ended.".into()); op.staging_id=None; op.manifest=None;
            }
        }
        if version==1 {
            let targets:BTreeSet<_>=next.bindings.iter().map(|b|b.registration.target.as_str()).collect();
            for target in targets {this.conn.execute("INSERT OR IGNORE INTO catalog_targets VALUES(?1)",[target]).map_err(err)?;}
        }
        this.commit(next, &[])?;
        this.prune_receipts()?;
        this.open_names()?;
        Ok(this)
    }
    fn revision(&mut self) -> String { self.seq += 1; format!("r{}",self.seq) }
    pub(crate) fn projects(&self, target:&TargetId)->Vec<Project> {
        self.data.bindings.iter().filter(|b|&b.registration.target==target).filter_map(|b|b.project.clone()).collect()
    }
    fn has_catalog(&self,target:&TargetId)->Result<bool,String>{
        self.conn.query_row("SELECT EXISTS(SELECT 1 FROM catalog_targets WHERE target=?1)",[target.as_str()],|r|r.get(0)).map_err(err)
    }
    /// Seed the last-known registrations once, then always prefer the durable
    /// catalog, including a confirmed empty list. A disposable cache can never revive it.
    pub(crate) fn restore_target(&mut self,cache:&mut crate::cache::Cache,target:&TargetId)->Result<(),String>{
        if !self.has_catalog(target)? {self.reconcile(target,&cache.projects(target).map_err(err)?)?;}
        cache.replace_projects(target,&self.projects(target)).map_err(err)
    }
    fn prune_receipts(&self)->Result<(),String>{
        self.conn.execute("DELETE FROM receipts WHERE created_ms<?1",[now_ms().saturating_sub(RECEIPT_RETENTION_MS)]).map_err(err)?;
        Ok(())
    }
    fn insert_receipt(&self,id:&str,input:&str)->Result<(),String>{
        self.prune_receipts()?;
        let count:u64=self.conn.query_row("SELECT count(*) FROM receipts",[],|r|r.get(0)).map_err(err)?;
        if count>=MAX_RECEIPTS{return Err("Project icon receipt storage is full; no mutation was attempted.".into());}
        self.conn.execute("INSERT INTO receipts(id,input,created_ms) VALUES(?1,?2,?3)",params![id,input,now_ms()]).map_err(err)?;
        Ok(())
    }
    pub(crate) fn list(&self) -> HubProjectIconListResult {
        let mut data=self.data.clone();
        for op in &mut data.operations { self.expire_ready(op); }
        data
    }
    fn expire_ready(&self, op:&mut ProjectIconOperation) {
        if op.state=="ready" && !op.staging_id.as_ref().is_some_and(|id|self.candidates.get(id).is_some_and(|c|c.expires>Instant::now())) {
            op.state="expired".into(); op.staging_id=None; op.manifest=None;
        }
    }
    pub(crate) fn reserve_external(&mut self, id:&OpId, method:&str, input:&impl serde::Serialize)->Result<bool,String>{
        let id=id.as_str();
        if id.is_empty() || id.len()>256 { return Err("Invalid operation ID.".into()); }
        let input=digest(json(&(method,serde_json::to_value(input).map_err(err)?))?.as_bytes());
        let prior:Option<String>=self.conn.query_row("SELECT input FROM receipts WHERE id=?1",[id],|r|r.get(0)).optional().map_err(err)?;
        if let Some(prior)=prior {
            if prior!=input { return Err("Operation ID was used with different input.".into()); }
            return Ok(false);
        }
        if self.data.operations.iter().any(|op|op.op_id.as_str()==id) { return Err("Operation ID was already used.".into()); }
        self.insert_receipt(id,&input)?;
        Ok(true)
    }
    pub(crate) fn snapshot_into(&self, dest:&Path)->Result<(),String> { crate::transfer::vacuum_into(&self.conn,dest) }
    fn sweep(&mut self) { self.expire_candidates(); }
    pub(crate) fn expire_candidates(&mut self)->bool { let now=Instant::now();let before=self.candidates.len();self.candidates.retain(|_,c| c.expires>now);before!=self.candidates.len() }

    fn commit(&mut self, next: HubProjectIconListResult, new_blobs: &[(String,Vec<u8>)]) -> Result<(),String> {
        self.commit_catalog(next,new_blobs,None)
    }
    fn commit_catalog(&mut self, next:HubProjectIconListResult,new_blobs:&[(String,Vec<u8>)],target:Option<&TargetId>)->Result<(),String>{
        let mut kept = BTreeSet::new();
        for manifest in next.states.values().filter_map(|s| if let ProjectIconState::Set{manifest}=s {Some(manifest)} else {None})
            .chain(next.alternatives.iter().map(|a| &a.manifest)) {
            kept.extend(manifest.variants.iter().map(|v| v.sha256.clone()));
        }
        let tx = self.conn.transaction().map_err(err)?;
        for (d,b) in new_blobs { tx.execute("INSERT OR IGNORE INTO blobs VALUES(?1,?2)",params![d,b]).map_err(err)?; }
        let all = {
            let mut q=tx.prepare("SELECT digest FROM blobs").map_err(err)?;
            q.query_map([],|r| r.get::<_,String>(0)).map_err(err)?.collect::<Result<Vec<_>,_>>().map_err(err)?
        };
        for k in all { if !kept.contains(&k) { tx.execute("DELETE FROM blobs WHERE digest=?1",[k]).map_err(err)?; } }
        let size:u64=tx.query_row("SELECT COALESCE(SUM(length(bytes)),0) FROM blobs",[],|r|r.get(0)).map_err(err)?;
        if size>STORE as u64 {return Err("Project icon library is full.".into());}
        tx.execute("INSERT OR REPLACE INTO metadata VALUES(1,?1,?2)",params![json(&next)?,self.seq]).map_err(err)?;
        if let Some(target)=target{tx.execute("INSERT OR IGNORE INTO catalog_targets VALUES(?1)",[target.as_str()]).map_err(err)?;}
        if let Some(id)=&self.mutation_receipt {tx.execute("UPDATE receipts SET result='{}' WHERE id=?1",[id]).map_err(err)?;}
        tx.commit().map_err(err)?;
        self.data=next;
        Ok(())
    }

    pub(crate) fn reconcile(&mut self,target:&TargetId,projects:&[Project])->Result<(),String> {
        let before:Vec<ProjectIconBinding>=self.data.bindings.iter().filter(|b|&b.registration.target==target).cloned().collect();
        self.reconcile_icons(target,projects)?;
        self.names_after_reconcile(target,&before)
    }
    fn reconcile_icons(&mut self,target:&TargetId,projects:&[Project])->Result<(),String> {
        let mut next=self.data.clone();
        let mut touched=BTreeSet::new();
        next.bindings.retain(|b| {
            let keep=&b.registration.target!=target || projects.iter().any(|p| p.id==b.registration.project_id);
            if !keep { touched.insert(b.icon_key.clone()); }
            keep
        });
        let mut projects:Vec<_>=projects.iter().collect();
        projects.sort_by(|a,b| a.created_at.as_str().cmp(b.created_at.as_str()).then(a.id.cmp(&b.id)));
        for p in projects {
            let registration=ProjectRegistrationKey{target:target.clone(),project_id:p.id.clone()};
            let old=next.bindings.iter().find(|b| b.registration==registration).cloned();
            let key=match &p.icon_repo_identity {
                Some(ProjectIconRepoIdentity::Known{origin,relative_folder}) => format!("repo:{}",digest(json(&(origin,relative_folder))?.as_bytes())),
                Some(ProjectIconRepoIdentity::Absent) => format!("registration:{}",digest(json(&registration)?.as_bytes())),
                _ => old.as_ref().map(|b|b.icon_key.clone()).unwrap_or_else(||format!("registration:{}",digest(json(&registration).unwrap_or_default().as_bytes()))),
            };
            if old.as_ref().is_some_and(|b|b.icon_key==key) {
                if let Some(b)=next.bindings.iter_mut().find(|b|b.registration==registration){b.project_name=p.name.clone();b.project=Some(p.clone());}
                continue;
            }
            let from=old.as_ref().and_then(|b|next.states.get(&b.icon_key)).cloned();
            if let Some(b)=&old {touched.insert(b.icon_key.clone());}
            touched.insert(key.clone());
            let current=next.states.get(&key).cloned().unwrap_or_else(||ProjectIconState::NeverSet{asset_revision:self.revision()});
            let mut destination=current.clone();
            if let Some(from)=from {
                match (current,from) {
                    (ProjectIconState::NeverSet{..},ProjectIconState::Set{mut manifest}) => {
                        manifest.asset_revision=self.revision(); destination=ProjectIconState::Set{manifest};
                    }
                    (ProjectIconState::NeverSet{..},ProjectIconState::Cleared{..}) => {
                        destination=ProjectIconState::Cleared{asset_revision:self.revision()};
                    }
                    (current,ProjectIconState::Set{manifest}) => {
                        let identical=matches!(&current, ProjectIconState::Set{manifest:m} if m.digest==manifest.digest);
                        if !identical && !next.alternatives.iter().any(|a|a.icon_key==key && a.manifest.digest==manifest.digest) {
                            next.alternatives.push(ProjectIconAlternative{id:self.revision(),icon_key:key.clone(),source_label:format!("{} ({target})",p.name),manifest});
                        }
                    }
                    _=>{}
                }
            }
            next.states.insert(key.clone(),destination);
            next.bindings.retain(|b|b.registration!=registration);
            next.bindings.push(ProjectIconBinding{registration,project_name:p.name.clone(),project:Some(p.clone()),icon_key:key,binding_revision:self.revision(),membership_revision:String::new()});
        }
        for k in touched {
            let revision=self.revision();
            for b in &mut next.bindings { if b.icon_key==k {b.membership_revision=revision.clone();} }
        }
        // Independent registration keys cannot be reused; shared clear markers are retained.
        next.states.retain(|k,state| next.bindings.iter().any(|b|&b.icon_key==k) || (!k.starts_with("registration:") && matches!(state,ProjectIconState::Cleared{..})));
        if next!=self.data || !self.has_catalog(target)? { self.commit_catalog(next,&[],Some(target))?; }
        Ok(())
    }

    pub(crate) fn validate(&self, expected:&ProjectIconExpectation)->Result<(),String> {
        self.binding(expected).map(|_|())
    }
    fn same_asset_scope(a:&ProjectIconExpectation,b:&ProjectIconExpectation)->bool {
        a.registration==b.registration && a.binding_revision==b.binding_revision && a.asset_revision==b.asset_revision
    }
    fn candidate_binding(&self,e:&ProjectIconExpectation)->Result<&ProjectIconBinding,String>{
        self.data.bindings.iter().find(|b|b.registration==e.registration && b.binding_revision==e.binding_revision && self.data.states.get(&b.icon_key).is_some_and(|s|s.asset_revision()==e.asset_revision))
            .ok_or_else(||"The project icon or binding changed. Review again.".into())
    }
    fn binding(&self, e:&ProjectIconExpectation)->Result<&ProjectIconBinding,String> {
        let b=self.candidate_binding(e)?;
        if b.membership_revision!=e.membership_revision{return Err("The shared registrations changed. Review again.".into());}
        Ok(b)
    }
    fn temp(&self) -> Result<tempfile::NamedTempFile,String> { tempfile::NamedTempFile::new_in(&self.directory).map_err(err) }
    fn staged_size(&self)->usize { self.candidates.values().map(|c|c.length as usize+c.prepared.as_ref().map_or(0,|m|m.variants.iter().map(|v|v.byte_length as usize).sum())).sum() }
    fn begin(&mut self,p:HubProjectIconFileBeginParams)->Result<HubProjectIconFileBeginResult,String> {
        self.begin_candidate(p,true)
    }
    fn begin_candidate(&mut self,p:HubProjectIconFileBeginParams,exact_membership:bool)->Result<HubProjectIconFileBeginResult,String>{
        self.sweep();
        if exact_membership{self.validate(&p.expected)?;}else{self.candidate_binding(&p.expected)?;}
        if p.byte_length==0 || p.byte_length>INPUT as u64 || p.sha256.len()!=64 {return Err("Invalid image size or SHA-256.".into());}
        if self.candidates.len()>=64 || self.staged_size()+p.byte_length as usize>STAGING{return Err("Project icon staging is full.".into());}
        let id=self.revision();
        self.conn.execute("UPDATE metadata SET seq=?1 WHERE id=1",[self.seq]).map_err(err)?;
        let c=Candidate{expected:p.expected,length:p.byte_length,sha:p.sha256,file:self.temp()?,received:0,prepared:None,variants:BTreeMap::new(),expires:Instant::now()+LEASE};
        self.candidates.insert(id.clone(),c);
        Ok(HubProjectIconFileBeginResult{staging_id:id})
    }
    fn chunk(&mut self,p:HubProjectIconFileChunkParams)->Result<(),String> {
        self.sweep();
        if p.bytes.len()>CHUNK.div_ceil(3)*4 {return Err("Icon chunk exceeds frame budget.".into());}
        let raw=STANDARD.decode(p.bytes).map_err(err)?;
        let c=self.candidates.get_mut(&p.staging_id).ok_or("Candidate expired.")?;
        if raw.is_empty() || raw.len()>CHUNK || p.offset!=c.received || c.received+raw.len() as u64>c.length || c.prepared.is_some() {return Err("Invalid icon chunk offset or size.".into());}
        c.file.write_all(&raw).map_err(err)?; c.received+=raw.len() as u64;
        Ok(())
    }
    pub(crate) fn prepare_input(&mut self,id:&str)->Result<(Vec<u8>,String),String> {
        self.sweep();
        let c=self.candidates.get(id).ok_or("Candidate expired.")?;
        self.candidate_binding(&c.expected)?;
        if c.received!=c.length{return Err("Incomplete icon file.".into());}
        let bytes=std::fs::read(c.file.path()).map_err(err)?;
        if digest(&bytes)!=c.sha{return Err("Icon file digest mismatch.".into());}
        let revision=self.revision();
        self.conn.execute("UPDATE metadata SET seq=?1 WHERE id=1",[self.seq]).map_err(err)?;
        Ok((bytes,revision))
    }
    pub(crate) fn prepare_output(&mut self,id:&str,result:Normalized)->Result<ProjectIconManifest,String> {
        self.sweep();
        let c=self.candidates.get(id).ok_or("Candidate expired.")?;
        self.candidate_binding(&c.expected)?;
        if let Some(m)=&c.prepared{return Ok(m.clone());}
        let (manifest,blobs)=result?;
        if self.staged_size()+blobs.iter().map(|(_,b)|b.len()).sum::<usize>()>STAGING{return Err("Project icon staging is full.".into());}
        let mut files=BTreeMap::new();
        for (sha,bytes) in blobs {let mut file=self.temp()?; file.write_all(&bytes).map_err(err)?; files.insert(sha,file);}
        let c=self.candidates.get_mut(id).ok_or("Candidate expired.")?;
        c.variants=files; c.prepared=Some(manifest.clone()); c.expires=Instant::now()+LEASE;
        Ok(manifest)
    }
    fn end(&mut self,id:&str)->Result<ProjectIconManifest,String> {
        if let Some(m)=self.candidates.get(id).and_then(|c|c.prepared.clone()){return Ok(m);}
        let (bytes,revision)=self.prepare_input(id)?;
        self.prepare_output(id,normalize(&bytes,revision))
    }
    pub(crate) fn stage_source(&mut self,expected:ProjectIconExpectation,bytes:Vec<u8>)->Result<String,String> {
        let id=self.begin_candidate(HubProjectIconFileBeginParams{op_id:OpId::new("internal"),expected,byte_length:bytes.len() as u64,sha256:digest(&bytes)},false)?.staging_id;
        let result=(|| {
            let candidate=self.candidates.get_mut(&id).ok_or("Candidate expired.")?;
            candidate.file.write_all(&bytes).map_err(err)?;
            candidate.received=bytes.len() as u64;
            Ok(id.clone())
        })();
        if result.is_err(){self.candidates.remove(&id);}
        result
    }
    #[cfg(test)]
    pub(crate) fn stage_bytes(&mut self,expected:ProjectIconExpectation,bytes:Vec<u8>)->Result<(String,ProjectIconManifest),String> {
        let id=self.stage_source(expected,bytes)?;
        match self.end(&id) { Ok(manifest)=>Ok((id,manifest)), Err(e)=>{self.candidates.remove(&id);Err(e)} }
    }
    pub(crate) fn finish_external(&mut self,id:&OpId,result:&Result<Value,String>,stage:Option<&str>)->Result<(),String>{
        match result {
            Ok(v)=>self.conn.execute("UPDATE receipts SET result=?2,stage=?3 WHERE id=?1",params![id.as_str(),json(v)?,stage]),
            Err(e)=>self.conn.execute("UPDATE receipts SET error=?2 WHERE id=?1",params![id.as_str(),e]),
        }.map_err(err)?;
        Ok(())
    }
    pub(crate) fn receipt_result(&self,id:&OpId)->Result<Value,String>{
        let (result,error):(Option<String>,Option<String>)=self.conn.query_row("SELECT result,error FROM receipts WHERE id=?1",[id.as_str()],|r|Ok((r.get(0)?,r.get(1)?))).map_err(err)?;
        match(result,error){(Some(r),_)=>serde_json::from_str(&r).map_err(err),(_,Some(e))=>Err(e),_=>Err("Operation outcome unknown; review status.".into())}
    }
    pub(crate) fn cancel(&mut self,id:&str)->Result<(),String> {self.candidates.remove(id);Ok(())}
    fn use_icon(&mut self,p:HubProjectIconUseParams)->Result<(),String> {
        self.sweep();
        let key=self.binding(&p.expected)?.icon_key.clone();
        let mut next=self.data.clone();
        let (mut manifest,blobs)=match (&p.staging_id,&p.recovered_alternative_id) {
            (Some(id),None)=>{
                let c=self.candidates.get(id).ok_or("Candidate expired.")?;
                if !Self::same_asset_scope(&c.expected,&p.expected) {return Err("Candidate belongs to another revision.".into());}
                let manifest=c.prepared.clone().ok_or("Candidate not prepared.")?;
                let blobs=c.variants.iter().map(|(d,f)|Ok((d.clone(),std::fs::read(f.path()).map_err(err)?))).collect::<Result<Vec<_>,String>>()?;
                (manifest,blobs)
            }
            (None,Some(id))=>{
                let i=next.alternatives.iter().position(|a|&a.id==id && a.icon_key==key).ok_or("Recovered icon is unavailable.")?;
                (next.alternatives.remove(i).manifest,vec![])
            }
            _=>return Err("Choose exactly one icon candidate.".into()),
        };
        manifest.asset_revision=self.revision();
        next.states.insert(key,ProjectIconState::Set{manifest});
        self.commit(next,&blobs)?;
        if let Some(id)=p.staging_id {self.candidates.remove(&id);}
        Ok(())
    }
    fn remove(&mut self,p:HubProjectIconRemoveParams)->Result<(),String> {
        let key=self.binding(&p.expected)?.icon_key.clone();
        let mut next=self.data.clone();
        next.states.insert(key,ProjectIconState::Cleared{asset_revision:self.revision()});
        self.commit(next,&[])
    }
    fn dismiss(&mut self,id:&str)->Result<(),String>{
        let mut next=self.data.clone(); next.alternatives.retain(|a|a.id!=id); self.commit(next,&[])
    }
    pub(crate) fn read(&mut self,p:&HubProjectIconReadParams)->Result<HubProjectIconReadResult,String> {
        self.sweep();
        let (m,staging)=match (&p.icon_key,&p.asset_revision,&p.staging_id,&p.recovered_alternative_id) {
            (Some(k),Some(r),None,None) => match self.data.states.get(k) {
                Some(ProjectIconState::Set{manifest}) if &manifest.asset_revision==r && self.data.bindings.iter().any(|b|&b.icon_key==k)=>(manifest,None),
                _=>return Err("Icon revision unavailable.".into())
            },
            (None,None,Some(id),None)=> {
                let c=self.candidates.get(id).ok_or("Candidate expired.")?;
                self.candidate_binding(&c.expected)?;
                (c.prepared.as_ref().ok_or("Candidate not prepared.")?,Some(c))
            }
            (None,None,None,Some(id))=>( &self.data.alternatives.iter().find(|a|&a.id==id).ok_or("Recovered icon unavailable.")?.manifest,None),
            _=>return Err("Choose exactly one icon source.".into())
        };
        let v=m.variants.iter().find(|v|v.edge==p.edge).ok_or("Variant unavailable.")?;
        if p.offset>v.byte_length{return Err("Invalid icon read offset.".into());}
        let count=(v.byte_length-p.offset).min(CHUNK as u64) as usize;
        let raw=if let Some(c)=staging {
            let mut file=c.variants.get(&v.sha256).ok_or("Candidate blob unavailable.")?.reopen().map_err(err)?;
            file.seek(SeekFrom::Start(p.offset)).map_err(err)?; let mut b=vec![0;count];file.read_exact(&mut b).map_err(err)?;b
        }else{self.conn.query_row("SELECT substr(bytes,?2,?3) FROM blobs WHERE digest=?1",params![v.sha256,p.offset+1,count],|r|r.get::<_,Vec<u8>>(0)).map_err(err)?};
        Ok(HubProjectIconReadResult{bytes:STANDARD.encode(raw),total:v.byte_length})
    }

    pub(crate) fn ui_variant(&self,p:&HubProjectIconReadParams)->Option<(String,String,u32,Vec<u8>)>{
        if p.offset!=0 {return None;}
        let key=p.icon_key.as_ref()?;
        let edge=p.edge.filter(|n|*n<=64)?;
        let ProjectIconState::Set{manifest}=self.data.states.get(key)? else{return None;};
        if p.asset_revision.as_ref()!=Some(&manifest.asset_revision) {return None;}
        let variant=manifest.variants.iter().find(|v|v.edge==Some(edge))?;
        let bytes=self.conn.query_row("SELECT bytes FROM blobs WHERE digest=?1",[&variant.sha256],|r|r.get(0)).ok()?;
        Some((key.clone(),variant.sha256.clone(),edge,bytes))
    }
    pub(crate) fn status(&self,id:&OpId)->Option<ProjectIconOperation>{
        if let Some(op)=self.data.operations.iter().find(|o|&o.op_id==id){let mut op=op.clone();self.expire_ready(&mut op);return Some(op);}
        let (result,error,stage): (Option<String>,Option<String>,Option<String>)=self.conn.query_row("SELECT result,error,stage FROM receipts WHERE id=?1",[id.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).ok()?;
        let result=result.and_then(|r|serde_json::from_str::<Value>(&r).ok());
        let staging_id=stage.or_else(||result.as_ref().and_then(|r|r.get("stagingId")).and_then(Value::as_str).map(str::to_owned));
        let manifest=result.as_ref().and_then(|r|serde_json::from_value::<ProjectIconManifest>(r.clone()).ok());
        let state=if error.is_some(){"failed"}else if staging_id.as_ref().is_some_and(|s| !self.candidates.get(s).is_some_and(|c|c.expires>Instant::now())){"expired"}else if result.is_some(){"succeeded"}else{"outcomeUnknown"};
        Some(ProjectIconOperation{op_id:id.clone(),state:state.into(),staging_id,error,manifest,expected:None})
    }
    pub(crate) fn record_operation(&mut self,mut op:ProjectIconOperation)->Result<ProjectIconOperation,String>{
        let mut next=self.data.clone();
        if op.expected.is_none(){op.expected=next.operations.iter().find(|prior|prior.op_id==op.op_id).and_then(|prior|prior.expected.clone());}
        next.operations.retain(|o|o.op_id!=op.op_id);next.operations.push(op.clone());
        while next.operations.len()>1024{next.operations.remove(0);}
        self.commit(next,&[])?;
        Ok(op)
    }
    pub(crate) fn set_generator(&mut self,id:&OpId,generator:Option<hird_protocol::ProjectIconGenerator>)->Result<(),String>{
        let mut next=self.data.clone();next.generator=generator;
        self.mutation_receipt=Some(id.as_str().to_owned());
        let outcome=self.commit(next,&[]);
        self.mutation_receipt=None;
        outcome
    }

    pub(crate) fn request(&mut self,method:&str,value:Value)->Result<Value,String>{
        use hird_protocol::attach::names::*;
        self.sweep();
        if method==PROJECT_ICON_LIST{return serde_json::to_value(self.list()).map_err(err);}
        if method==PROJECT_ICON_READ{return serde_json::to_value(self.read(&serde_json::from_value(value).map_err(err)?)?).map_err(err);}
        if method==PROJECT_ICON_STATUS {
            let p:HubProjectIconStatusParams=serde_json::from_value(value).map_err(err)?;
            return serde_json::to_value(self.status(&p.op_id)).map_err(err);
        }
        let id=value.get("opId").and_then(Value::as_str).filter(|s|!s.is_empty() && s.len()<=256).ok_or("Operation ID required.")?.to_string();
        let input=digest(json(&(method,&value))?.as_bytes());
        let old:Option<(String,Option<String>,Option<String>)>=self.conn.query_row("SELECT input,result,error FROM receipts WHERE id=?1",[&id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(err)?;
        if let Some((old,result,error))=old{
            if old!=input{return Err("Operation ID was used with different input.".into());}
            return match(result,error){(Some(r),_)=>serde_json::from_str(&r).map_err(err),(_,Some(e))=>Err(e),_=>Err("Operation outcome unknown; review current metadata.".into())};
        }
        if self.data.operations.iter().any(|op|op.op_id.as_str()==id) { return Err("Operation ID was already used.".into()); }
        self.insert_receipt(&id,&input)?;
        let stage=if matches!(method,PROJECT_ICON_FILE_CHUNK|PROJECT_ICON_FILE_END){value.get("stagingId").and_then(Value::as_str).map(str::to_owned)}else{None};
        if matches!(method,PROJECT_ICON_USE|PROJECT_ICON_REMOVE|PROJECT_ICON_DISMISS_ALTERNATIVE){self.mutation_receipt=Some(id.clone());}
        let result=(||{
            match method{
                PROJECT_ICON_FILE_BEGIN=>serde_json::to_value(self.begin(serde_json::from_value(value).map_err(err)?)?).map_err(err),
                PROJECT_ICON_FILE_CHUNK=>{self.chunk(serde_json::from_value(value).map_err(err)?)?;Ok(serde_json::json!({}))},
                PROJECT_ICON_FILE_END=>{let p:HubProjectIconFileEndParams=serde_json::from_value(value).map_err(err)?;serde_json::to_value(self.end(&p.staging_id)?).map_err(err)},
                PROJECT_ICON_USE=>{self.use_icon(serde_json::from_value(value).map_err(err)?)?;Ok(serde_json::json!({}))},
                PROJECT_ICON_REMOVE=>{self.remove(serde_json::from_value(value).map_err(err)?)?;Ok(serde_json::json!({}))},
                PROJECT_ICON_DISMISS_ALTERNATIVE=>{let p:HubProjectIconDismissAlternativeParams=serde_json::from_value(value).map_err(err)?;self.dismiss(&p.recovered_alternative_id)?;Ok(serde_json::json!({}))},
                PROJECT_ICON_CANCEL=>{let p:HubProjectIconCancelParams=serde_json::from_value(value).map_err(err)?;self.cancel(p.staging_id.as_deref().ok_or("Candidate required.")?)?;Ok(serde_json::json!({}))},
                _=>Err("Unknown project icon method.".into()),
            }
        })();
        self.mutation_receipt=None;
        match &result{
            Ok(v)=>self.conn.execute("UPDATE receipts SET result=?2,stage=?3 WHERE id=?1",params![id,json(v)?,stage.or_else(||v.get("stagingId").and_then(Value::as_str).map(str::to_owned))]),
            Err(e)=>self.conn.execute("UPDATE receipts SET error=?2 WHERE id=?1",params![id,e]),
        }.map_err(err)?;
        Ok(result?)
    }
}

pub(crate) type Normalized = Result<(ProjectIconManifest,Vec<(String,Vec<u8>)>),String>;
pub(crate) fn normalize(bytes:&[u8], revision:String)->Normalized{
    if bytes.len()>INPUT{return Err("Image exceeds 8 MiB.".into());}
    let format=image::guess_format(bytes).map_err(err)?;
    if !matches!(format,ImageFormat::Png|ImageFormat::Jpeg|ImageFormat::WebP){return Err("Choose static PNG, JPEG or WebP.".into());}
    // Chunk headers, not arbitrary bytes of compressed pixels, identify animation.
    fn contains_chunk(mut bytes:&[u8], target:&[u8;4], little:bool, padding:bool)->bool{
        while bytes.len()>=8 {
            let (name,len)=if little {(&bytes[..4],u32::from_le_bytes(bytes[4..8].try_into().unwrap()))}
                else {(&bytes[4..8],u32::from_be_bytes(bytes[..4].try_into().unwrap()))};
            if name==target{return true;}
            let total=8usize.saturating_add(len as usize).saturating_add(if padding {(len%2) as usize}else{4});
            if total>bytes.len(){return false;}
            bytes=&bytes[total..];
        }
        false
    }
    if format==ImageFormat::Png && contains_chunk(bytes.get(8..).unwrap_or_default(),b"acTL",false,false){return Err("Animated PNG is not supported.".into());}
    if format==ImageFormat::WebP && contains_chunk(bytes.get(12..).unwrap_or_default(),b"ANIM",true,true){return Err("Animated WebP is not supported.".into());}
    let mut reader=image::ImageReader::with_format(Cursor::new(bytes),format);
    let mut limits=image::Limits::default();limits.max_image_width=Some(4096);limits.max_image_height=Some(4096);limits.max_alloc=Some(80*MIB as u64);reader.limits(limits);
    let mut decoder=reader.into_decoder().map_err(err)?;
    let orientation=decoder.orientation().map_err(err)?;
    let (w,h)=decoder.dimensions();if u64::from(w)*u64::from(h)>16*MIB as u64{return Err("Image exceeds 16 Mi pixels.".into());}
    let mut source=image::DynamicImage::from_decoder(decoder).map_err(err)?;
    source.apply_orientation(orientation);
    let rgba=source.into_rgba8();
    let transparent=rgba.pixels().any(|p|p[3]!=255);
    let mut variants=Vec::new();let mut blobs=Vec::new();
    fn encode(img:&RgbaImage,edge:Option<u32>,variants:&mut Vec<ProjectIconVariant>,blobs:&mut Vec<(String,Vec<u8>)>)->Result<(),String>{
        struct Limited { bytes:Vec<u8>, max:usize }
        impl Write for Limited {
            fn write(&mut self,b:&[u8])->std::io::Result<usize>{
                if b.len()>self.max.saturating_sub(self.bytes.len()){return Err(std::io::Error::other("Normalized PNG exceeds its encoded byte limit."));}
                self.bytes.extend_from_slice(b);Ok(b.len())
            }
            fn flush(&mut self)->std::io::Result<()>{Ok(())}
        }
        let max=if edge.is_none(){INPUT}else{MIB+MIB/2-blobs.iter().skip(1).map(|(_,b)|b.len()).sum::<usize>()};
        let mut limited=Limited{bytes:Vec::new(),max};
        image::codecs::png::PngEncoder::new(&mut limited).write_image(img.as_raw(),img.width(),img.height(),image::ExtendedColorType::Rgba8).map_err(err)?;
        let bytes=limited.bytes;let sha=digest(&bytes);
        variants.push(ProjectIconVariant{edge,width:img.width(),height:img.height(),byte_length:bytes.len() as u64,sha256:sha.clone()});
        blobs.push((sha,bytes));Ok(())
    }
    encode(&rgba,None,&mut variants,&mut blobs)?;
    if blobs[0].1.len()>INPUT{return Err("Normalized PNG exceeds 8 MiB.".into());}
    let full_digest=variants[0].sha256.clone();
    let mut premult=rgba;
    for p in premult.pixels_mut(){for c in 0..3{p[c]=((u16::from(p[c])*u16::from(p[3])+127)/255) as u8;}}
    for e in EDGES {
        let (w,h)=premult.dimensions();let scale=e as f64/f64::from(w.max(h));
        let w=(w as f64*scale).round().max(1.) as u32; let h=(h as f64*scale).round().max(1.) as u32;
        let mut resized=image::imageops::resize(&premult,w,h,image::imageops::FilterType::Triangle);
        for p in resized.pixels_mut(){if p[3]>0{for c in 0..3{p[c]=((u16::from(p[c])*255+u16::from(p[3])/2)/u16::from(p[3])).min(255) as u8;}}}
        let mut square=RgbaImage::new(e,e);image::imageops::replace(&mut square,&resized,((e-w)/2) as i64,((e-h)/2) as i64);
        encode(&square,Some(e),&mut variants,&mut blobs)?;
    }
    if blobs.iter().skip(1).map(|(_,b)|b.len()).sum::<usize>()>MIB+MIB/2{return Err("Derived variants exceed 1.5 MiB.".into());}
    Ok((ProjectIconManifest{asset_revision:revision,digest:full_digest,has_transparency:transparent,variants},blobs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{ProjectId, TargetPath, Timestamp};
    fn project(id:&str, origin:Option<&str>)->Project {
        Project{id:ProjectId::new(id),name:id.into(),folder:TargetPath::new("/demo"),repo:None,cross_target_key:None,
            icon_repo_identity:Some(origin.map(|o|ProjectIconRepoIdentity::Known{origin:o.into(),relative_folder:".".into()}).unwrap_or(ProjectIconRepoIdentity::Absent)),
            created_at:Timestamp::new("2026-12-05T00:00:00Z"),renamed_at:None,discovery:None,folder_missing:Some(false),default_tier:None}
    }
    fn expected(s:&Store,target:&TargetId,id:&str)->ProjectIconExpectation {
        let b=s.data.bindings.iter().find(|b|&b.registration.target==target && b.registration.project_id.as_str()==id).unwrap();
        ProjectIconExpectation{registration:b.registration.clone(),binding_revision:b.binding_revision.clone(),membership_revision:b.membership_revision.clone(),
            asset_revision:s.data.states[&b.icon_key].asset_revision().into()}
    }
    fn source(c:[u8;4])->Vec<u8>{
        let rgba=RgbaImage::from_pixel(8,4,image::Rgba(c));
        let mut b=Cursor::new(Vec::new());rgba.write_to(&mut b,ImageFormat::Png).unwrap();b.into_inner()
    }
    fn set(s:&mut Store,expected:ProjectIconExpectation,c:[u8;4])->ProjectIconManifest {
        let (id,m)=s.stage_bytes(expected.clone(),source(c)).unwrap();
        s.use_icon(HubProjectIconUseParams{op_id:OpId::new("use"),expected,staging_id:Some(id),recovered_alternative_id:None}).unwrap();m
    }
    #[test]
    fn png_variants_contain_source_with_alpha_and_native_original() {
        let (m,bytes)=normalize(&source([240,10,30,255]),"a".into()).unwrap();
        assert!(!m.has_transparency);
        assert_eq!(m.variants.len(),12);
        assert_eq!((m.variants[0].width,m.variants[0].height),(8,4));
        let image=image::load_from_memory(&bytes[1].1).unwrap().into_rgba8();
        assert_eq!(*image.get_pixel(0,0),image::Rgba([0,0,0,0]));
        assert_eq!(*image.get_pixel(6,6),image::Rgba([240,10,30,255]));
    }
    #[test]
    fn clear_marker_survives_restart_and_membership_changes() {
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("icons.sqlite");
        let a=TargetId::new("a");let b=TargetId::new("b");let mut s=Store::open(&path).unwrap();
        s.reconcile(&a,&[project("p",Some("origin"))]).unwrap();
        let exp=expected(&s,&a,"p");set(&mut s,exp.clone(),[1,2,3,255]);
        s.reconcile(&b,&[project("q",Some("origin"))]).unwrap();
        assert!(s.validate(&exp).is_err());
        let now=expected(&s,&b,"q");
        s.remove(HubProjectIconRemoveParams{op_id:OpId::new("remove"),expected:now}).unwrap();
        s.reconcile(&a,&[]).unwrap();s.reconcile(&b,&[]).unwrap();drop(s);
        let mut s=Store::open(&path).unwrap();
        s.reconcile(&a,&[project("x",Some("origin"))]).unwrap();
        assert!(matches!(s.data.states.values().next(),Some(ProjectIconState::Cleared{..})));
    }
    #[test]
    fn joining_conflict_retains_art_after_last_member_removal() {
        let dir=tempfile::tempdir().unwrap();let a=TargetId::new("a");let b=TargetId::new("b");
        let mut s=Store::open(&dir.path().join("icons.sqlite")).unwrap();
        s.reconcile(&a,&[project("p",Some("origin"))]).unwrap();
        s.reconcile(&b,&[project("q",None)]).unwrap();
        let ea=expected(&s,&a,"p");let eb=expected(&s,&b,"q");
        set(&mut s,ea,[1,2,3,255]);let alternative=set(&mut s,eb,[3,2,1,255]);
        s.reconcile(&b,&[project("q",Some("origin"))]).unwrap();
        assert_eq!(s.data.alternatives[0].manifest.digest,alternative.digest);
        let id=s.data.alternatives[0].id.clone();
        s.reconcile(&a,&[]).unwrap();s.reconcile(&b,&[]).unwrap();
        let result=s.read(&HubProjectIconReadParams{icon_key:None,asset_revision:None,staging_id:None,recovered_alternative_id:Some(id),edge:None,offset:0}).unwrap();
        assert_eq!(digest(&STANDARD.decode(result.bytes).unwrap()),alternative.digest);
    }
    #[test]
    fn a_confirmed_empty_catalog_never_reseeds_from_a_stale_cache() {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("icons.sqlite");let cachepath=dir.path().join("cache.sqlite");
        let a=TargetId::new("a");let b=TargetId::new("b");
        let mut cache=crate::cache::Cache::open(&cachepath).unwrap();
        let mut s=Store::open(&path).unwrap();
        cache.replace_projects(&a,&[project("old",None)]).unwrap();
        s.restore_target(&mut cache,&a).unwrap();
        assert_eq!(s.projects(&a).len(),1);
        // Durable removal committed, process stops before disposable cache write.
        s.reconcile(&a,&[]).unwrap();
        // A known empty registration list is authoritative even on first restore.
        s.reconcile(&b,&[]).unwrap();
        cache.replace_projects(&b,&[project("stale",None)]).unwrap();
        drop(s);drop(cache);
        let mut s=Store::open(&path).unwrap();let mut cache=crate::cache::Cache::open(&cachepath).unwrap();
        assert!(s.has_catalog(&a).unwrap());assert!(s.has_catalog(&b).unwrap());
        s.restore_target(&mut cache,&a).unwrap();s.restore_target(&mut cache,&b).unwrap();
        assert!(s.projects(&a).is_empty());assert!(s.projects(&b).is_empty());
        assert!(cache.projects(&a).unwrap().is_empty());assert!(cache.projects(&b).unwrap().is_empty());
    }
    #[test]
    fn membership_change_requires_current_review_but_keeps_file_and_native_candidates() {
        let dir=tempfile::tempdir().unwrap();let mut s=Store::open(&dir.path().join("icons.sqlite")).unwrap();
        let a=TargetId::new("a");let b=TargetId::new("b");let c=TargetId::new("c");
        s.reconcile(&a,&[project("p",Some("origin"))]).unwrap();
        let old=expected(&s,&a,"p");let bytes=source([1,2,3,255]);
        let stage=s.begin(HubProjectIconFileBeginParams{op_id:OpId::new("file"),expected:old.clone(),byte_length:bytes.len() as u64,sha256:digest(&bytes)}).unwrap().staging_id;
        s.chunk(HubProjectIconFileChunkParams{op_id:OpId::new("chunk"),staging_id:stage.clone(),offset:0,bytes:STANDARD.encode(&bytes)}).unwrap();
        s.reconcile(&b,&[project("q",Some("origin"))]).unwrap();
        let changed=expected(&s,&a,"p");assert_ne!(old.membership_revision,changed.membership_revision);
        s.end(&stage).unwrap();
        let read=HubProjectIconReadParams{icon_key:None,asset_revision:None,staging_id:Some(stage.clone()),recovered_alternative_id:None,edge:Some(12),offset:0};
        assert!(s.read(&read).is_ok());
        assert!(s.use_icon(HubProjectIconUseParams{op_id:OpId::new("stale"),expected:old.clone(),staging_id:Some(stage.clone()),recovered_alternative_id:None}).is_err());
        s.use_icon(HubProjectIconUseParams{op_id:OpId::new("reviewed"),expected:changed.clone(),staging_id:Some(stage),recovered_alternative_id:None}).unwrap();
        let native_expected=expected(&s,&a,"p");
        s.reconcile(&c,&[project("r",Some("origin"))]).unwrap();
        // Native output arrives after the membership changed; no second paid turn is needed.
        let (native,_) = s.stage_bytes(native_expected.clone(),source([4,5,6,255])).unwrap();
        assert!(s.use_icon(HubProjectIconUseParams{op_id:OpId::new("stale-native"),expected:native_expected,staging_id:Some(native.clone()),recovered_alternative_id:None}).is_err());
        let current=expected(&s,&a,"p");
        s.use_icon(HubProjectIconUseParams{op_id:OpId::new("reviewed-native"),expected:current,staging_id:Some(native),recovered_alternative_id:None}).unwrap();
    }
    #[test]
    fn generation_scope_and_atomic_generator_receipt_survive_restart() {
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("icons.sqlite");let mut s=Store::open(&path).unwrap();
        let a=TargetId::new("a");s.reconcile(&a,&[project("p",None)]).unwrap();
        let expected=expected(&s,&a,"p");let op=OpId::new("gen");
        s.record_operation(ProjectIconOperation{op_id:op.clone(),state:"starting".into(),staging_id:None,error:None,manifest:None,expected:Some(expected.clone())}).unwrap();
        let next=s.record_operation(ProjectIconOperation{op_id:op.clone(),state:"generating".into(),staging_id:None,error:None,manifest:None,expected:None}).unwrap();
        assert_eq!(next.expected,Some(expected.clone()));
        let set=OpId::new("set");let selection=hird_protocol::ProjectIconGenerator{target:a,instance:hird_protocol::InstanceId::new("instance"),backend_id:None,model:hird_protocol::ModelId::new("model")};
        s.reserve_external(&set,"hub/projectIcon/setGenerator",&selection).unwrap();
        s.set_generator(&set,Some(selection.clone())).unwrap();
        // No finish_external call: the preference transaction already included the success receipt.
        drop(s);let s=Store::open(&path).unwrap();
        assert_eq!(s.list().generator,Some(selection));assert_eq!(s.receipt_result(&set).unwrap(),serde_json::json!({}));
        let recovered=s.status(&op).unwrap();assert_eq!(recovered.state,"outcomeUnknown");assert_eq!(recovered.expected,Some(expected));
    }
    #[test]
    fn interrupted_and_external_receipts_are_bounded_and_age_out() {
        let dir=tempfile::tempdir().unwrap();let mut s=Store::open(&dir.path().join("icons.sqlite")).unwrap();
        let input=serde_json::json!({"opId":"existing"});let existing=OpId::new("existing");
        s.reserve_external(&existing,"method",&input).unwrap();
        // Fill the remaining allowance with pending receipts (including interrupted operations).
        s.conn.execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?1-1) INSERT INTO receipts(id,input,created_ms) SELECT printf('pending-%d',i),'hash',?2 FROM n",params![MAX_RECEIPTS,now_ms()]).unwrap();
        assert!(!s.reserve_external(&existing,"method",&input).unwrap());
        assert!(s.reserve_external(&OpId::new("new"),"method",&input).is_err());
        assert_eq!(s.status(&existing).unwrap().state,"outcomeUnknown");
        s.conn.execute("UPDATE receipts SET created_ms=0",[]).unwrap();
        assert!(s.reserve_external(&OpId::new("new"),"method",&input).unwrap());
        assert!(s.status(&existing).is_none());
    }
    #[test]
    fn generation_receipts_are_hashed_and_cross_method_collisions_fail() {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("icons.sqlite");let id=OpId::new("generate");
        let input=serde_json::json!({"description":"private description","opId":"generate"});
        let mut s=Store::open(&path).unwrap();
        assert!(s.reserve_external(&id,"hub/projectIcon/generate",&input).unwrap());
        assert!(!s.reserve_external(&id,"hub/projectIcon/generate",&input).unwrap());
        assert!(s.reserve_external(&id,"hub/projectIcon/setGenerator",&input).is_err());
        assert!(s.reserve_external(&id,"hub/projectIcon/generate",&serde_json::json!({"description":"changed"})).is_err());
        let hash:String=s.conn.query_row("SELECT input FROM receipts WHERE id='generate'",[],|r|r.get(0)).unwrap();
        assert_eq!(hash.len(),64);assert!(!hash.contains("private"));
        drop(s);let mut s=Store::open(&path).unwrap();
        assert!(!s.reserve_external(&id,"hub/projectIcon/generate",&input).unwrap());
        assert_eq!(s.status(&id).unwrap().state,"outcomeUnknown");
    }
    #[test]
    fn ready_status_and_list_expire_before_sweep() {
        let dir=tempfile::tempdir().unwrap();let mut s=Store::open(&dir.path().join("icons.sqlite")).unwrap();
        let a=TargetId::new("a");s.reconcile(&a,&[project("p",None)]).unwrap();
        let (id,manifest)=s.stage_bytes(expected(&s,&a,"p"),source([1,2,3,255])).unwrap();
        let op=OpId::new("generated");
        s.record_operation(ProjectIconOperation{op_id:op.clone(),state:"ready".into(),staging_id:Some(id.clone()),manifest:Some(manifest),error:None,expected:None}).unwrap();
        s.candidates.get_mut(&id).unwrap().expires=Instant::now()-Duration::from_secs(1);
        assert_eq!(s.status(&op).unwrap().state,"expired");
        assert_eq!(s.list().operations[0].state,"expired");
        assert!(s.expire_candidates());assert!(!s.candidates.contains_key(&id));
    }
    #[test]
    fn transfer_snapshot_preserves_committed_art_and_receipts_but_not_candidates() {
        let dir=tempfile::tempdir().unwrap();let dest=tempfile::tempdir().unwrap();
        let path=dir.path().join("icons.sqlite");let mut s=Store::open(&path).unwrap();
        let target=TargetId::new("a");s.reconcile(&target,&[project("p",Some("origin"))]).unwrap();
        let exp=expected(&s,&target,"p");let m=set(&mut s,exp,[1,2,3,255]);
        let (stage,_) = s.stage_bytes(expected(&s,&target,"p"),source([8,9,10,255])).unwrap();
        let receipt=OpId::new("generation");
        s.reserve_external(&receipt,"hub/projectIcon/generate",&serde_json::json!({"opId":"generation"})).unwrap();
        let copied=dest.path().join("icons.sqlite");s.snapshot_into(&copied).unwrap();
        let mut t=Store::open(&copied).unwrap();let b=t.list().bindings[0].clone();
        let read=t.read(&HubProjectIconReadParams{icon_key:Some(b.icon_key.clone()),asset_revision:Some(t.list().states[&b.icon_key].asset_revision().into()),staging_id:None,recovered_alternative_id:None,edge:None,offset:0}).unwrap();
        assert_eq!(digest(&STANDARD.decode(read.bytes).unwrap()),m.digest);
        assert!(!t.candidates.contains_key(&stage));assert_eq!(t.status(&receipt).unwrap().state,"outcomeUnknown");
    }
    #[test]
    fn receipts_reject_changed_payload_and_survive_restart() {
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("icons.sqlite");let a=TargetId::new("a");
        let mut s=Store::open(&path).unwrap();s.reconcile(&a,&[project("p",None)]).unwrap();
        let p=HubProjectIconRemoveParams{op_id:OpId::new("explicit-clear"),expected:expected(&s,&a,"p")};
        let v=serde_json::to_value(&p).unwrap();s.request("hub/projectIcon/remove",v.clone()).unwrap();
        drop(s);let mut s=Store::open(&path).unwrap();s.request("hub/projectIcon/remove",v.clone()).unwrap();
        assert_eq!(s.status(&p.op_id).unwrap().state,"succeeded");
        let mut changed=v;changed["expected"]["assetRevision"]=Value::String("wrong".into());
        assert!(s.request("hub/projectIcon/remove",changed).is_err());
    }
}
