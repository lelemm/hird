//! Generation and authorised export of project icons, multiplexed over the existing
//! target connection. The store owns durable receipts and validates revision expectations;
//! the core owns only the in-flight attempts and short-lived, caller-bound read handles.
use super::{Core, CoreEvent, ClientKey, Pending, RpcId, Value, err, parse, to_value, new_id};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};
use hird_protocol::attach as a;
use hird_protocol::methods::{self, names};
use hird_protocol::rpc::{ErrorCode, ErrorObject};
use hird_protocol::{
    Address, Capability, OpId, ProjectIconCancelParams, ProjectIconExportVariant,
    ProjectIconGenerateParams, ProjectIconMatch, ProjectIconOperation, ProjectIconOperationStage,
    ProjectIconOutput, ProjectIconReadParams, ProjectIconReadResult, ProjectIconResolveParams,
    ProjectIconResolveResult, ProjectIconSelector, ProviderStatus, TargetId, UploadId,
    UploadReadParams, UploadReadResult, PROJECT_ICON_CHUNK,
};

const LEASE: Duration = Duration::from_secs(15 * 60);
const CHUNK_DEADLINE: Duration = Duration::from_secs(20);
const MAX_SOURCE: u64 = 8 * 1024 * 1024;
const PAGE: usize = 10;
const MAX_ATTEMPTS: usize = 4;

#[derive(Debug, Default)]
pub(super) struct Runtime {
    attempts: HashMap<OpId, Attempt>,
    accepting: HashSet<OpId>,
    cancel_accepting: HashSet<OpId>,
    handles: HashMap<String, Handle>,
    next_sweep: Option<Instant>,
    normalizing: bool,
    prepare_queue: VecDeque<(OpId,a::ProjectIconExpectation,Vec<u8>)>,
    export_reads: HashMap<TargetId,u64>,
}

#[derive(Debug)]
struct Attempt {
    target: TargetId,
    expected: a::ProjectIconExpectation,
    expires: Instant,
    read_deadline: Option<Instant>,
    reading: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Handle {
    caller: Address,
    expected: a::ProjectIconExpectation,
    icon_key: a::ProjectIconKey,
    expires: Instant,
}

#[derive(Debug)]
pub(super) enum Ask {
    Start(OpId),
    Status(OpId),
    Read { attempt: OpId, output: ProjectIconOutput, bytes: Vec<u8> },
}

#[derive(Debug)]
pub(crate) enum PrepareOwner {
    File {client:ClientKey,id:RpcId,op:OpId},
    Generation(OpId),
}

#[derive(Debug)]
pub(crate) enum Event {
    PrepareInput {owner:PrepareOwner,staging:String,input:Result<(Vec<u8>,String),String>},
    Prepared {owner:PrepareOwner,staging:String,result:crate::project_icons::Normalized},
    PrepareDuplicate {client:ClientKey,id:RpcId,outcome:Result<Value,String>},
    Accepted {
        client: ClientKey,
        id: RpcId,
        request: a::HubProjectIconGenerateParams,
        outcome: Result<bool, ErrorObject>,
    },
    CancelReserved { client: ClientKey, id: RpcId, op_id: OpId, attempt: OpId, outcome: Result<bool, ErrorObject> },
    Resolve {
        source: TargetId,
        generation: u64,
        id: RpcId,
        outcome: Result<(ProjectIconResolveResult, Option<(String, Handle)>), ErrorObject>,
    },
    Read {
        source: TargetId,
        generation: u64,
        id: RpcId,
        outcome: Result<Value, ErrorObject>,
    },
}

fn operation(op_id: OpId, state: &str, staging_id: Option<String>, error: Option<String>) -> a::ProjectIconOperation {
    a::ProjectIconOperation { op_id, state: state.into(), staging_id, manifest: None, error, expected: None }
}

fn store_error(e: String) -> ErrorObject { err(ErrorCode::InvalidParams, e) }

fn active(state: &str) -> bool { matches!(state, "starting" | "generating" | "preparing") }

impl Core {
    pub(super) fn icon_generate(&mut self, client: ClientKey, id: &RpcId, input: Value) -> Option<Result<Value, ErrorObject>> {
        let p: a::HubProjectIconGenerateParams = match parse(input) { Ok(p) => p, Err(e) => return Some(Err(e)) };
        if p.description.trim().is_empty() || p.description.trim().chars().count() > 2000 {
            return Some(Err(err(ErrorCode::InvalidParams, "Describe the icon in at most 2,000 characters.")));
        }
        if !self.icon_feature(&p.generator.target, Capability::ProjectIconGenerate) {
            return Some(Err(err(ErrorCode::CapabilityMissing, "The selected target is not connected with icon generation support.")));
        }
        if self.icon_runtime.attempts.len() + self.icon_runtime.accepting.len() + self.icon_runtime.prepare_queue.len() + usize::from(self.icon_runtime.normalizing) >= MAX_ATTEMPTS {
            return Some(Err(err(ErrorCode::LimitExceeded, "Too many icon generations are in progress.")));
        }
        if self.icon_runtime.attempts.values().any(|a| a.target == p.generator.target) {
            return Some(Err(err(ErrorCode::LimitExceeded, "An icon generation is already running on this target.")));
        }
        if !self.icon_runtime.accepting.insert(p.op_id.clone()) {
            return Some(Err(err(ErrorCode::InvalidParams, "This operation is already being accepted; read its status.")));
        }
        let id = id.clone();
        self.worker.submit(move |s| {
            let outcome = (|| {
                // A duplicate acknowledges the recorded operation, never starts another turn.
                if !s.project_icons.reserve_external(&p.op_id, "hub/projectIcon/generate", &p).map_err(store_error)? {
                    s.project_icons.receipt_result(&p.op_id).map_err(store_error)?;
                    return Ok(false);
                }
                let accepted=(|| {
                s.project_icons.validate(&p.expected).map_err(store_error)?;
                let providers = s.cache.providers(&p.generator.target).map_err(|e| err(ErrorCode::InternalError, e.to_string()))?;
                let available = providers.iter().any(|provider| {
                    provider.instance == p.generator.instance && provider.status == ProviderStatus::Ready
                    && provider.capabilities.contains(&Capability::ImageGeneration)
                    && provider.image_generation_backend == p.generator.backend_id
                    && provider.models.iter().any(|m| m.id == p.generator.model && !m.hidden)
                });
                if !available { return Err(err(ErrorCode::CapabilityMissing, "The selected live model no longer offers image generation.")); }
                s.project_icons.record_operation(a::ProjectIconOperation{expected:Some(p.expected.clone()),..operation(p.op_id.clone(), "starting", None, None)}).map_err(store_error)?;
                Ok(true)
                })();
                let receipt=accepted.as_ref().map(|_|serde_json::json!({"opId":p.op_id})).map_err(|e:&ErrorObject|e.message.clone());
                s.project_icons.finish_external(&p.op_id,&receipt,None).map_err(store_error)?;
                accepted
            })();
            Some(CoreEvent::IconGeneration(Event::Accepted { client, id, request: p, outcome }))
        });
        None
    }

    pub(super) fn icon_set_generator(&self, client: ClientKey, id: &RpcId, input: Value) -> Option<Result<Value, ErrorObject>> {
        let p: a::HubProjectIconSetGeneratorParams = match parse(input) { Ok(p) => p, Err(e) => return Some(Err(e)) };
        let id = id.clone();
        self.worker.submit(move |s| {
            let outcome = (|| {
                if !s.project_icons.reserve_external(&p.op_id, "hub/projectIcon/setGenerator", &p).map_err(store_error)? {
                    return s.project_icons.receipt_result(&p.op_id).map_err(store_error);
                }
                let outcome=s.project_icons.set_generator(&p.op_id,p.generator).map(|()|serde_json::json!({}));
                s.project_icons.finish_external(&p.op_id,&outcome,None).map_err(store_error)?;
                outcome.map_err(store_error)
            })();
            Some(CoreEvent::ReplyAndNotify { client, id, outcome, notify: super::Message::notification(
                "hub/projectIcon/changed", to_value(&s.project_icons.list()),
            ) })
        });
        None
    }

    pub(super) fn icon_feature(&self, target: &TargetId, cap: Capability) -> bool {
        self.targets.get(target).and_then(|t| t.conn.as_ref()).filter(|c| c.ready)
            .and_then(|c| c.session.features()).is_some_and(|f| f.allows(&cap))
    }

    pub(super) fn icon_event(&mut self, event: Event) {
        match event {
            Event::PrepareInput {owner,staging,input} => {
                let tx=self.tx.clone();
                match input {
                    Ok((bytes,revision)) => {
                        std::thread::spawn(move || {
                            let result=crate::project_icons::normalize(&bytes,revision);
                            let _=tx.send(CoreEvent::IconGeneration(Event::Prepared {owner,staging,result}));
                        });
                    }
                    Err(e) => self.icon_event(Event::Prepared{owner,staging,result:Err(e)}),
                }
            }
            Event::Prepared {owner,staging,result} => {
                self.icon_runtime.normalizing=false;
                let result=if self.transfer_quiesced(){Err("The hub is moving.".into())}else{result};
                self.worker.submit(move |s| {
                    match owner {
                        PrepareOwner::File{client,id,op}=>{
                            let outcome=s.project_icons.prepare_output(&staging,result).map(|manifest|to_value(&manifest));
                            if let Err(e)=s.project_icons.finish_external(&op,&outcome,Some(&staging)){
                                return Some(CoreEvent::Reply{client,id,outcome:Err(store_error(e))});
                            }
                            Some(CoreEvent::Reply{client,id,outcome:outcome.map_err(store_error)})
                        }
                        PrepareOwner::Generation(op)=>{
                            if !s.project_icons.status(&op).is_some_and(|p|active(&p.state)) {
                                let _=s.project_icons.cancel(&staging);return None;
                            }
                            let progress=match s.project_icons.prepare_output(&staging,result){
                                Ok(manifest)=>a::ProjectIconOperation{manifest:Some(manifest),..operation(op,"ready",Some(staging),None)},
                                Err(e)=>{let _=s.project_icons.cancel(&staging);operation(op,"failed",None,Some(e))}
                            };
                            match s.project_icons.record_operation(progress) {
                                Ok(progress)=>Some(CoreEvent::Broadcast(super::Message::notification("hub/projectIcon/progress",to_value(&progress)))),
                                Err(e)=>Some(CoreEvent::StoreError(e)),
                            }
                        }
                    }
                });
                self.icon_next_prepare();
            }
            Event::PrepareDuplicate{client,id,outcome}=>{
                self.icon_runtime.normalizing=false;
                self.reply(client,id,outcome.map_err(store_error));
                self.icon_next_prepare();
            }
            Event::Accepted { client, id, request, outcome } => {
                let op = request.op_id.clone();
                self.icon_runtime.accepting.remove(&op);
                let cancelled = self.icon_runtime.cancel_accepting.remove(&op);
                let target = request.generator.target;
                match outcome {
                    Err(error) => self.reply(client, id, Err(error)),
                    Ok(false) => self.reply(client, id, Ok(serde_json::json!({ "opId": op }))),
                    Ok(true) => {
                        // Acceptance is durable before any turn may be started.
                        self.reply(client, id, Ok(serde_json::json!({ "opId": op })));
                        if cancelled { return; }
                        if self.icon_runtime.attempts.values().any(|a| a.target == target)
                            || !self.icon_feature(&target, Capability::ProjectIconGenerate)
                            || self.transfer_quiesced()
                        {
                            self.icon_finish(op, "failed", Some("The selected target became unavailable or busy.".into()));
                            return;
                        }
                        let wire = ProjectIconGenerateParams { op_id: op.clone(), instance: request.generator.instance,
                            backend_id: request.generator.backend_id, model: request.generator.model, description: request.description };
                        self.icon_runtime.attempts.insert(op.clone(), Attempt { target: target.clone(), expected: request.expected,
                            expires: Instant::now() + LEASE, read_deadline: None, reading: false });
                        if self.send::<methods::ProjectIconGenerate>(&target, &wire, Pending::IconGeneration(Ask::Start(op.clone()))) {
                            self.flush(&target);
                        } else {
                            self.icon_finish(op, "failed", Some("The target disconnected before generation could start.".into()));
                        }
                    }
                }
            }
            Event::CancelReserved {client,id,op_id,attempt,outcome} => match outcome {
                Ok(true) => self.icon_cancel_reserved(client,&id,op_id,attempt),
                Ok(false) => self.reply(client,id,Ok(serde_json::json!({}))),
                Err(e) => self.reply(client,id,Err(e)),
            },
            Event::Resolve { source, generation, id, outcome } => {
                let result = outcome.map(|(result, handle)| {
                    if let Some((id, handle)) = handle {
                        // One active export per caller; a new explicit resolution invalidates the old one.
                        self.icon_runtime.handles.retain(|_, old| old.caller != handle.caller && old.expires > Instant::now());
                        if self.icon_runtime.handles.len() >= 64 {
                            if let Some(oldest) = self.icon_runtime.handles.iter().min_by_key(|(_, h)| h.expires).map(|(k, _)| k.clone()) {
                                self.icon_runtime.handles.remove(&oldest);
                            }
                        }
                        self.icon_runtime.handles.insert(id, handle);
                    }
                    to_value(&result)
                });
                self.respond_peer(&source, generation, id, names::PROJECT_ICON_RESOLVE, result);
            }
            Event::Read { source, generation, id, outcome } => {
                if self.icon_runtime.export_reads.get(&source)==Some(&generation){self.icon_runtime.export_reads.remove(&source);}
                self.respond_peer(&source, generation, id, names::PROJECT_ICON_READ, outcome);
            }
        }
    }

    pub(super) fn icon_generation_response(&mut self, source: &TargetId, ask: Ask, outcome: Result<Value, ErrorObject>) {
        match ask {
            Ask::Start(op) => match outcome.and_then(|v| self.decode_typed::<methods::ProjectIconGenerate>(source, v)) {
                Ok(p) if p.op_id == op => self.icon_progress(source, p),
                Ok(_) => self.icon_finish(op, "failed", Some("Generation returned the wrong operation id.".into())),
                Err(e) => self.icon_finish(op, "failed", Some(e.message)),
            },
            Ask::Status(op) => match outcome.and_then(|v| self.decode_typed::<methods::ProjectIconStatus>(source, v)) {
                Ok(p) if p.op_id == op => self.icon_progress(source, p),
                _ => self.icon_finish(op, "outcomeUnknown", Some("The target could not recover the generation receipt; it was not retried.".into())),
            },
            Ask::Read { attempt, output, mut bytes } => {
                let Some(a) = self.icon_runtime.attempts.get_mut(&attempt) else { return };
                if &a.target != source || !a.reading { return; }
                a.read_deadline = None;
                let result = outcome.and_then(|v| self.decode_typed::<methods::UploadRead>(source, v)).and_then(|chunk| append(&output, &mut bytes, chunk));
                match result {
                    Ok(true) => self.icon_request_chunk(source, attempt, output, bytes),
                    Ok(false) => self.icon_prepare(source, attempt, bytes),
                    Err(e) => {
                        self.icon_release(source, &attempt);
                        self.icon_finish(attempt, "failed", Some(e.message));
                    }
                }
            }
        }
    }

    pub(super) fn icon_progress(&mut self, source: &TargetId, p: ProjectIconOperation) {
        let Some(attempt) = self.icon_runtime.attempts.get_mut(&p.op_id) else {
            // Late native output following cancellation/timeout is not a candidate.
            if p.output.is_some() { self.icon_release(source, &p.op_id); }
            return;
        };
        if &attempt.target != source { return; }
        match p.stage {
            ProjectIconOperationStage::Ready => {
                if attempt.reading { return; }
                let Some(output) = p.output else {
                    self.icon_finish(p.op_id, "failed", Some("Generation returned no native image.".into())); return;
                };
                if output.size == 0 || output.size > MAX_SOURCE || !valid_sha(&output.sha256) {
                    self.icon_release(source, &p.op_id);
                    self.icon_finish(p.op_id, "failed", Some("Generated image exceeds the source limit or has invalid metadata.".into())); return;
                }
                attempt.reading = true;
                self.icon_record(operation(p.op_id.clone(), "preparing", None, None));
                self.icon_request_chunk(source, p.op_id, output, Vec::new());
            }
            ProjectIconOperationStage::Starting | ProjectIconOperationStage::Generating => {
                if !attempt.reading { self.icon_record(operation(p.op_id, p.stage.as_str(), None, None)); }
            }
            ProjectIconOperationStage::Unknown(_) | ProjectIconOperationStage::Preparing => self.icon_finish(p.op_id, "failed", Some("Unexpected native generation state.".into())),
            _ => self.icon_finish(p.op_id, p.stage.as_str(), match (p.error_code, p.error_message) { (Some(code), Some(message)) => Some(format!("{code}: {message}")), (code, message) => message.or(code) }),
        }
    }

    fn icon_request_chunk(&mut self, source: &TargetId, attempt: OpId, output: ProjectIconOutput, bytes: Vec<u8>) {
        if let Some(a) = self.icon_runtime.attempts.get_mut(&attempt) {
            a.read_deadline = Some(Instant::now() + CHUNK_DEADLINE);
        } else { return; }
        let wire = UploadReadParams { upload_id: UploadId::new(&output.upload_id), offset: bytes.len() as u64, max_bytes: u64::from(PROJECT_ICON_CHUNK) };
        if self.send::<methods::UploadRead>(source, &wire, Pending::IconGeneration(Ask::Read { attempt: attempt.clone(), output, bytes })) {
            self.flush(source);
        } else {
            self.icon_finish(attempt, "outcomeUnknown", Some("The target disconnected during the image transfer.".into()));
        }
    }

    pub(super) fn icon_file_end(&mut self,client:ClientKey,id:&RpcId,p:a::HubProjectIconFileEndParams)->Option<Result<Value,ErrorObject>>{
        if self.icon_runtime.normalizing {
            return Some(Err(err(ErrorCode::LimitExceeded,"Another icon is being prepared; wait for it to finish.")));
        }
        self.icon_runtime.normalizing=true;
        let id=id.clone();
        self.worker.submit(move |s| {
            match s.project_icons.reserve_external(&p.op_id,"hub/projectIcon/fileEnd",&p) {
                Ok(true)=>{
                    let input=s.project_icons.prepare_input(&p.staging_id);
                    Some(CoreEvent::IconGeneration(Event::PrepareInput{
                        owner:PrepareOwner::File{client,id,op:p.op_id},staging:p.staging_id,input
                    }))
                }
                Ok(false)=>Some(CoreEvent::IconGeneration(Event::PrepareDuplicate{client,id,outcome:s.project_icons.receipt_result(&p.op_id)})),
                Err(e)=>Some(CoreEvent::IconGeneration(Event::PrepareDuplicate{client,id,outcome:Err(e)})),
            }
        });
        None
    }

    fn icon_prepare(&mut self, source: &TargetId, op: OpId, bytes: Vec<u8>) {
        self.icon_release(source, &op);
        let Some(attempt) = self.icon_runtime.attempts.remove(&op) else { return };
        // Native output can cost allowance: do not discard it just because a
        // different file is being normalized. The attempt cap also bounds queued
        // source buffers; only one full-size raster is decoded at a time.
        self.icon_runtime.prepare_queue.push_back((op,attempt.expected,bytes));
        self.icon_next_prepare();
    }

    fn icon_next_prepare(&mut self) {
        if self.icon_runtime.normalizing {return;}
        let Some((op,expected,bytes))=self.icon_runtime.prepare_queue.pop_front() else{return;};
        self.icon_runtime.normalizing=true;
        self.worker.submit(move |s| {
            let (staging,input)=if !s.project_icons.status(&op).is_some_and(|p|active(&p.state)) {
                (String::new(),Err("Generation no longer active.".into()))
            } else {match s.project_icons.stage_source(expected,bytes) {
                Ok(staging)=>{let input=s.project_icons.prepare_input(&staging);(staging,input)}
                Err(e)=>(String::new(),Err(e)),
            }};
            Some(CoreEvent::IconGeneration(Event::PrepareInput{owner:PrepareOwner::Generation(op),staging,input}))
        });
    }

    pub(super) fn icon_cancel_attempt(&mut self, client: ClientKey, id: &RpcId, op_id: OpId, attempt: OpId) {
        let id=id.clone();
        self.worker.submit(move |s| {
            let outcome=(|| {
                let reserved=s.project_icons.reserve_external(&op_id,"hub/projectIcon/cancel",&attempt).map_err(store_error)?;
                if !reserved {s.project_icons.receipt_result(&op_id).map_err(store_error)?;return Ok(false);}
                if !s.project_icons.status(&attempt).is_some_and(|p|active(&p.state)||matches!(p.state.as_str(),"ready"|"cancelled"|"expired")) {
                    let message="Unknown or finished icon generation operation.".to_owned();
                    s.project_icons.finish_external(&op_id,&Err(message.clone()),None).map_err(store_error)?;
                    return Err(store_error(message));
                }
                Ok(true)
            })();
            Some(CoreEvent::IconGeneration(Event::CancelReserved{client,id,op_id,attempt,outcome}))
        });
    }
    fn icon_cancel_reserved(&mut self,client:ClientKey,id:&RpcId,op_id:OpId,attempt:OpId) {
        // Invalidate before asking the target. A late result is always discarded.
        self.icon_runtime.prepare_queue.retain(|(op,_,_)|op!=&attempt);
        if self.icon_runtime.accepting.contains(&attempt) { self.icon_runtime.cancel_accepting.insert(attempt.clone()); }
        self.icon_forget_pending(&attempt);
        if let Some(a) = self.icon_runtime.attempts.remove(&attempt) {
            let wire = ProjectIconCancelParams { op_id: op_id.clone(), attempt_id: attempt.clone() };
            if self.send::<methods::ProjectIconCancel>(&a.target, &wire, Pending::Ignore) { self.flush(&a.target); }
            self.icon_release(&a.target, &attempt);
        }
        let id = id.clone();
        self.worker.submit(move |s| {
            let outcome = (|| {
                let Some(current) = s.project_icons.status(&attempt) else {
                    return Err(err(ErrorCode::InvalidParams, "Unknown icon generation operation."));
                };
                if let Some(staging) = &current.staging_id { s.project_icons.cancel(staging).map_err(store_error)?; }
                let progress = operation(attempt, "cancelled", None, None);
                s.project_icons.record_operation(progress).map_err(store_error)
            })();
            let receipt=outcome.as_ref().map(to_value).map_err(|e:&ErrorObject|e.message.clone());
            if let Err(e)=s.project_icons.finish_external(&op_id,&receipt,None){
                return Some(CoreEvent::Reply{client,id,outcome:Err(store_error(e))});
            }
            match outcome {
                Ok(progress) => Some(CoreEvent::ReplyAndNotify { client, id, outcome: Ok(to_value(&progress)),
                    notify: super::Message::notification("hub/projectIcon/progress", to_value(&progress)) }),
                Err(e) => Some(CoreEvent::Reply { client, id, outcome: Err(e) }),
            }
        });
    }

    fn icon_release(&mut self, source: &TargetId, attempt: &OpId) {
        let wire = ProjectIconCancelParams { op_id: OpId::new(new_id("icon-release-")), attempt_id: attempt.clone() };
        if self.send::<methods::ProjectIconRelease>(source, &wire, Pending::Ignore) { self.flush(source); }
    }

    fn icon_record(&self, progress: a::ProjectIconOperation) {
        self.worker.submit(move |s| {
            if s.project_icons.status(&progress.op_id).is_some_and(|p| !active(&p.state)) { return None; }
            match s.project_icons.record_operation(progress) {
                Ok(progress) => Some(CoreEvent::Broadcast(super::Message::notification("hub/projectIcon/progress", to_value(&progress)))),
                Err(e) => Some(CoreEvent::StoreError(e)),
            }
        });
    }

    fn icon_finish(&mut self, op: OpId, state: &str, error: Option<String>) {
        self.icon_runtime.attempts.remove(&op);
        self.icon_forget_pending(&op);
        self.icon_record(operation(op, state, None, error));
    }

    fn icon_forget_pending(&mut self, op: &OpId) {
        for conn in self.targets.values_mut().filter_map(|t| t.conn.as_mut()) {
            conn.pending.retain(|_, pending| !matches!(pending, Pending::IconGeneration(Ask::Start(id) | Ask::Status(id) | Ask::Read { attempt: id, .. }) if id == op));
        }
    }

    pub(super) fn icon_disconnected(&mut self, target: &TargetId) {
        let affected: Vec<_> = self.icon_runtime.attempts.iter().filter(|(_, a)| &a.target == target).map(|(op, _)| op.clone()).collect();
        for op in affected {
            if let Some(a) = self.icon_runtime.attempts.get_mut(&op) { a.reading = false; a.read_deadline = None; }
            self.icon_record(operation(op, "generating", None, Some("The generating target disconnected. Status will be checked when it reconnects.".into())));
        }
        self.icon_runtime.handles.retain(|_, h| h.caller.target().as_ref() != Some(target));
        self.icon_runtime.export_reads.remove(target);
    }

    pub(super) fn icon_reconnected(&mut self, target: &TargetId) {
        let ops: Vec<_> = self.icon_runtime.attempts.iter().filter(|(_, a)| &a.target == target).map(|(op, _)| op.clone()).collect();
        for op in ops {
            let p = hird_protocol::ProjectIconStatusParams { op_id: op.clone() };
            if self.icon_feature(target, Capability::ProjectIconGenerate) && self.send::<methods::ProjectIconStatus>(target, &p, Pending::IconGeneration(Ask::Status(op.clone()))) { self.flush(target); }
            else { self.icon_finish(op, "outcomeUnknown", Some("The reconnected target could not report icon generation status.".into())); }
        }
    }

    pub(super) fn icon_transfer_quiesce(&mut self) {
        let ops: Vec<_> = self.icon_runtime.attempts.iter().map(|(op,a)| (op.clone(),a.target.clone())).collect();
        for (op,target) in ops {
            let p = ProjectIconCancelParams { op_id: OpId::new(new_id("icon-cancel-")), attempt_id: op.clone() };
            if self.send::<methods::ProjectIconCancel>(&target, &p, Pending::Ignore) { self.flush(&target); }
            self.icon_release(&target, &op);
            self.icon_finish(op, "outcomeUnknown", Some("Generation interrupted by hub move.".into()));
        }
        let queued:Vec<_>=self.icon_runtime.prepare_queue.drain(..).map(|(op,_,_)|op).collect();
        for op in queued {self.icon_record(operation(op,"outcomeUnknown",None,Some("Generation interrupted by hub move.".into())));}
        self.icon_runtime.handles.clear();
        self.icon_runtime.export_reads.clear();
    }

    pub(super) fn icon_tick(&mut self, now: Instant) {
        if self.icon_runtime.next_sweep.is_none_or(|next|next<=now) {
            self.icon_runtime.next_sweep=Some(now+Duration::from_secs(60));
            self.worker.submit(|s| {
                if s.project_icons.expire_candidates() {
                    Some(CoreEvent::ProjectIconsChanged {snapshot:s.project_icons.list(),notification:None})
                } else {None}
            });
        }
        let expired: Vec<_> = self.icon_runtime.attempts.iter().filter(|(_, a)| a.expires <= now || a.read_deadline.is_some_and(|d| d <= now))
            .map(|(op, a)| (op.clone(), a.target.clone())).collect();
        for (op, target) in expired {
            self.icon_release(&target, &op);
            self.icon_finish(op, "outcomeUnknown", Some("The generation or transfer timed out; it was not retried.".into()));
        }
        self.icon_runtime.handles.retain(|_, h| h.expires > now);
    }

    pub(super) fn icon_resolve(&mut self, source: &TargetId, generation: u64, id: RpcId, p: ProjectIconResolveParams) {
        if !self.icon_feature(source, Capability::ProjectIconRead) {
            self.respond_peer(source, generation, id, names::PROJECT_ICON_RESOLVE, Err(err(ErrorCode::CapabilityMissing, "The target did not negotiate icon export.")));
            return;
        }
        if p.caller.target().as_ref() != Some(source) || p.caller.thread().is_none() {
            self.respond_peer(source, generation, id, names::PROJECT_ICON_RESOLVE,
                Err(err(ErrorCode::PolicyDenied, "Icon export requires a caller on this negotiated target.")));
            return;
        }
        let targets: HashSet<_> = self.targets.keys().cloned().collect();
        let source = source.clone();
        self.worker.submit(move |s| {
            let outcome = (|| {
                let catalog = s.project_icons.list();
                let mut matches = Vec::new();
                let caller = s.cache.thread_summary(&source, &p.caller.thread().expect("verified thread")).map_err(|e| err(ErrorCode::InternalError, e.to_string()))?;
                let Some(caller) = caller else { return Err(err(ErrorCode::PolicyDenied, "The caller is not known to this hub.")); };
                let selector = match p.project.clone() {
                    Some(selector) => selector,
                    None => {
                        let Some(project_id) = caller.project.and_then(|p| p.id) else { return Ok((empty_result("project_not_registered"), None)); };
                        ProjectIconSelector { target: Some(source.clone()), id: Some(project_id), name: None }
                    }
                };
                if selector.id.is_some() == selector.name.is_some() || selector.id.is_some() && selector.target.is_none() {
                    return Err(err(ErrorCode::InvalidParams, "Select a project by target and id, or exact name with optional target."));
                }
                for b in &catalog.bindings {
                    let target = &b.registration.target;
                    if !targets.contains(target) || selector.target.as_ref().is_some_and(|t| t != target)
                        || selector.id.as_ref().is_some_and(|id| id != &b.registration.project_id)
                        || selector.name.as_ref().is_some_and(|name| folded(name) != folded(&b.project_name)) { continue; }
                    matches.push(ProjectIconMatch { target: target.clone(), id: b.registration.project_id.clone(), name: b.project_name.clone() });
                }
                // A name resolves to its repository identity (cross-machine-projects): every
                // registration of a matched identity joins, whatever its own name, so one project
                // on several machines is one match set, never an ambiguity.
                if selector.name.is_some() {
                    let keys: HashSet<&str> = matches.iter()
                        .filter_map(|m| catalog.bindings.iter().find(|b| b.registration.target == m.target && b.registration.project_id == m.id))
                        .map(|b| b.icon_key.as_str()).filter(|k| is_repo_key(k)).collect();
                    for b in &catalog.bindings {
                        let target = &b.registration.target;
                        if !keys.contains(b.icon_key.as_str()) || !targets.contains(target) || selector.target.as_ref().is_some_and(|t| t != target)
                            || matches.iter().any(|m| &m.target == target && m.id == b.registration.project_id) { continue; }
                        matches.push(ProjectIconMatch { target: target.clone(), id: b.registration.project_id.clone(), name: b.project_name.clone() });
                    }
                }
                matches.sort_by(|a, b| (&a.target, &a.id).cmp(&(&b.target, &b.id)));
                resolve(&catalog, &p, matches, Instant::now())
            })();
            Some(CoreEvent::IconGeneration(Event::Resolve { source, generation, id, outcome }))
        });
    }

    pub(super) fn icon_read(&mut self, source: &TargetId, generation: u64, id: RpcId, p: ProjectIconReadParams) {
        let Some(handle) = self.icon_runtime.handles.get(&p.handle).filter(|h| h.expires > Instant::now() && h.caller == p.caller).cloned()
            .filter(|h| h.caller.target().as_ref() == Some(source) && self.icon_feature(source, Capability::ProjectIconRead))
        else {
            self.respond_peer(source, generation, id, names::PROJECT_ICON_READ, Err(err(ErrorCode::PolicyDenied, "The icon export handle is invalid or expired.")));
            return;
        };
        let edge = if p.variant == "original" { None } else {
            match p.variant.parse::<u32>() {
                Ok(n) if [12,16,20,24,32,40,48,64,128,256,512].contains(&n) => Some(n),
                _ => { self.respond_peer(source, generation, id, names::PROJECT_ICON_READ, Err(err(ErrorCode::InvalidParams, "Unknown icon variant."))); return; }
            }
        };
        if p.limit == 0 || p.limit > PROJECT_ICON_CHUNK {
            self.respond_peer(source, generation, id, names::PROJECT_ICON_READ, Err(err(ErrorCode::InvalidParams, "Invalid icon chunk limit.")));
            return;
        }
        if self.icon_runtime.export_reads.contains_key(source) {
            self.respond_peer(source,generation,id,names::PROJECT_ICON_READ,Err(err(ErrorCode::LimitExceeded,"An icon chunk is already outstanding on this target.")));
            return;
        }
        self.icon_runtime.export_reads.insert(source.clone(),generation);
        let source = source.clone();
        self.worker.submit(move |s| {
            let outcome = (|| {
                s.project_icons.validate(&handle.expected).map_err(|_| err(ErrorCode::from_wire("icon_changed"), "The project icon changed during export; resolve it again."))?;
                let r = s.project_icons.read(&a::HubProjectIconReadParams { icon_key: Some(handle.icon_key), asset_revision: Some(handle.expected.asset_revision),
                    staging_id: None, recovered_alternative_id: None, edge, offset: p.offset }).map_err(store_error)?;
                let bytes = STANDARD.decode(r.bytes).map_err(|_| err(ErrorCode::InternalError, "Invalid stored icon bytes."))?;
                if p.offset > r.total { return Err(err(ErrorCode::InvalidParams, "Icon offset is beyond the end.")); }
                let bytes = &bytes[..bytes.len().min(p.limit as usize)];
                Ok(to_value(&ProjectIconReadResult { data_base64: STANDARD.encode(bytes), more: p.offset + (bytes.len() as u64) < r.total }))
            })();
            Some(CoreEvent::IconGeneration(Event::Read { source, generation, id, outcome }))
        });
    }
}

fn folded(name: &str) -> String { name.to_lowercase() }

/** An icon key of a repository identity (P481), shared by its registrations on every target. */
fn is_repo_key(key: &str) -> bool { key.starts_with("repo:") }

fn empty_result(code: &str) -> ProjectIconResolveResult {
    ProjectIconResolveResult { matches: Vec::new(), total: 0, cursor: None, handle: None, revision: None, monogram: None,
        variants: Vec::new(), error_code: Some(code.into()) }
}

fn resolve(catalog: &a::HubProjectIconListResult, p: &ProjectIconResolveParams, matches: Vec<ProjectIconMatch>, now: Instant)
    -> Result<(ProjectIconResolveResult, Option<(String, Handle)>), ErrorObject>
{
    if matches.is_empty() { return Ok((empty_result("project_not_found"), None)); }
    let entry = |m: &ProjectIconMatch| {
        let b = catalog.bindings.iter().find(|b| b.registration.target == m.target && b.registration.project_id == m.id)?;
        let state = catalog.states.get(&b.icon_key)?;
        Some((b, state))
    };
    let first = entry(&matches[0]);
    let same_key = first.is_some_and(|(b, _)| matches.iter().all(|m| entry(m).is_some_and(|(other, _)| other.icon_key == b.icon_key)));
    let same_active = same_key && first.is_some_and(|(_, state)| matches!(state, a::ProjectIconState::Set { .. }));
    // One repository identity is one project, with or without artwork (cross-machine-projects).
    let same_identity = same_key && first.is_some_and(|(b, _)| is_repo_key(&b.icon_key));
    let total = matches.len().min(u32::MAX as usize) as u32;
    if matches.len() > 1 && !same_active && !same_identity {
        // Bind paging to the caller, exact selector, and full candidate set (including names).
        let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&(&p.caller, &p.project, &matches)).unwrap_or_default()));
        let start = match &p.cursor {
            None => 0,
            Some(c) => {
                let Some((d, n)) = c.split_once(':') else { return Err(err(ErrorCode::InvalidParams, "Invalid project cursor; start from the first page.")); };
                let Some(n) = n.parse::<usize>().ok().filter(|n| *n < matches.len() && *n % PAGE == 0 && *n > 0 && d == digest) else {
                    return Err(err(ErrorCode::InvalidParams, "Project candidates changed; start from the first page."));
                };
                n
            }
        };
        let end = (start + PAGE).min(matches.len());
        let mut result = empty_result("project_ambiguous");
        result.total = total;
        result.cursor = (end < matches.len()).then(|| format!("{digest}:{end}"));
        result.matches = matches[start..end].to_vec();
        return Ok((result, None));
    }
    if p.cursor.is_some() { return Err(err(ErrorCode::InvalidParams, "Project candidates changed; start from the first page.")); }
    let mut result = empty_result("");
    result.error_code = None;
    result.total = total;
    result.matches = matches.iter().take(PAGE).cloned().collect();
    match first {
        Some((b, a::ProjectIconState::Set { manifest })) => {
            let id = new_id("icon-read-");
            result.handle = Some(id.clone());
            result.revision = Some(manifest.asset_revision.clone());
            result.variants = manifest.variants.iter().map(|v| ProjectIconExportVariant {
                variant: v.edge.map_or_else(|| "original".into(), |n| n.to_string()), width: v.width, height: v.height,
                size: v.byte_length, sha256: v.sha256.clone(),
            }).collect();
            let handle = Handle { caller: p.caller.clone(), icon_key: b.icon_key.clone(),
                expected: a::ProjectIconExpectation { registration: b.registration.clone(), binding_revision: b.binding_revision.clone(),
                    membership_revision: b.membership_revision.clone(), asset_revision: manifest.asset_revision.clone() }, expires: now + LEASE };
            Ok((result, Some((id, handle))))
        }
        _ => {
            result.monogram = Some(matches[0].name.trim().chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into()));
            Ok((result, None))
        }
    }
}

fn valid_sha(hash: &str) -> bool { hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) }

fn append(output: &ProjectIconOutput, bytes: &mut Vec<u8>, chunk: UploadReadResult) -> Result<bool, ErrorObject> {
    if !chunk.present || chunk.size != output.size { return Err(err(ErrorCode::UploadMismatch, "The generated upload changed or disappeared.")); }
    let data = STANDARD.decode(chunk.data_base64).map_err(|_| err(ErrorCode::UploadMismatch, "Invalid generated upload chunk."))?;
    if data.is_empty() || data.len() > PROJECT_ICON_CHUNK as usize || bytes.len() as u64 + data.len() as u64 > output.size {
        return Err(err(ErrorCode::UploadMismatch, "Generated upload exceeds its declared size or chunk limit."));
    }
    bytes.extend_from_slice(&data);
    if chunk.more != ((bytes.len() as u64) < output.size) {
        return Err(err(ErrorCode::UploadMismatch, "Generated upload ended at the wrong length."));
    }
    if !chunk.more && !format!("{:x}", Sha256::digest(bytes.as_slice())).eq_ignore_ascii_case(&output.sha256) {
        return Err(err(ErrorCode::UploadMismatch, "Generated upload digest does not match."));
    }
    Ok(chunk.more)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{ProjectId, ThreadId};

    fn key(n: u32) -> ProjectIconMatch {
        ProjectIconMatch { target: TargetId::new(format!("target-{n}")), id: ProjectId::new(format!("project-{n}")), name: "Example".into() }
    }

    fn request() -> ProjectIconResolveParams {
        ProjectIconResolveParams { caller: Address::new(&TargetId::new("caller"), &ThreadId::new("thread")),
            project: Some(ProjectIconSelector { target: None, id: None, name: Some("Example".into()) }), cursor: None }
    }

    fn catalog(matches: &[ProjectIconMatch]) -> a::HubProjectIconListResult {
        let mut catalog = a::HubProjectIconListResult::default();
        let manifest = a::ProjectIconManifest { asset_revision: "rev".into(), digest: "digest".into(), has_transparency: false,
            variants: vec![a::ProjectIconVariant { edge: None, width: 30, height: 20, byte_length: 7, sha256: "sha".into() }] };
        catalog.states.insert("shared".into(), a::ProjectIconState::Set { manifest });
        for m in matches {
            catalog.bindings.push(a::ProjectIconBinding { registration: a::ProjectRegistrationKey {
                target: m.target.clone(), project_id: m.id.clone() }, project_name: m.name.clone(), project: None, icon_key: "shared".into(),
                binding_revision: "bind".into(), membership_revision: "members".into() });
        }
        catalog
    }

    #[test]
    fn shared_matches_resolve_to_one_active_icon_and_bound_read_handle() {
        let matches = vec![key(1), key(2)];
        let catalog = catalog(&matches);
        let p = request();
        let (result, handle) = resolve(&catalog, &p, matches, Instant::now()).unwrap();
        assert_eq!(result.total, 2);
        assert_eq!(result.revision.as_deref(), Some("rev"));
        let (id, handle) = handle.unwrap();
        assert_eq!(result.handle.as_deref(), Some(id.as_str()));
        assert_eq!(handle.caller, p.caller);
        assert_eq!(handle.expected.asset_revision, "rev");
        assert_eq!(result.variants[0].variant, "original");
    }

    #[test]
    fn cleared_multiple_matches_are_ambiguous_and_cursor_is_caller_bound() {
        let matches: Vec<_> = (0..12).map(key).collect();
        let mut catalog = catalog(&matches);
        catalog.states.insert("shared".into(), a::ProjectIconState::Cleared { asset_revision: "clear".into() });
        let mut p = request();
        let (first, handle) = resolve(&catalog, &p, matches.clone(), Instant::now()).unwrap();
        assert!(handle.is_none());
        assert_eq!(first.error_code.as_deref(), Some("project_ambiguous"));
        assert_eq!(first.matches.len(), PAGE);
        p.cursor = first.cursor;
        let (next, _) = resolve(&catalog, &p, matches.clone(), Instant::now()).unwrap();
        assert_eq!(next.matches.len(), 2);
        assert!(next.cursor.is_none());
        p.caller = Address::new(&TargetId::new("other"), &ThreadId::new("thread"));
        assert!(resolve(&catalog, &p, matches, Instant::now()).is_err());
    }

    #[test]
    fn one_repository_identity_on_several_targets_is_one_project_even_without_artwork() {
        let matches = vec![key(1), key(2)];
        let mut catalog = catalog(&matches);
        for b in &mut catalog.bindings { b.icon_key = "repo:abc".into(); }
        catalog.states.clear();
        catalog.states.insert("repo:abc".into(), a::ProjectIconState::NeverSet { asset_revision: "r1".into() });
        let (r, handle) = resolve(&catalog, &request(), matches, Instant::now()).unwrap();
        assert_eq!(r.error_code, None, "not ambiguous across machines");
        assert_eq!(r.total, 2);
        assert_eq!(r.monogram.as_deref(), Some("E"));
        assert!(handle.is_none());
    }

    #[test]
    fn unset_project_is_a_monogram_not_an_export() {
        let (r, handle) = resolve(&a::HubProjectIconListResult::default(), &request(), vec![key(1)], Instant::now()).unwrap();
        assert_eq!(r.monogram.as_deref(), Some("E"));
        assert!(handle.is_none());
    }

    #[test]
    fn generated_upload_checks_length_more_and_digest() {
        let body = b"image bytes";
        let output = ProjectIconOutput { upload_id: "upload".into(), size: body.len() as u64, sha256: format!("{:x}", Sha256::digest(body)) };
        let chunk = |b: &[u8], more| UploadReadResult { present: true, data_base64: STANDARD.encode(b), size: output.size, media_type: None, more };
        let mut bytes = Vec::new();
        assert!(append(&output, &mut bytes, chunk(&body[..5], true)).unwrap());
        assert!(!append(&output, &mut bytes, chunk(&body[5..], false)).unwrap());
        assert_eq!(bytes, body);
        assert!(append(&output, &mut Vec::new(), chunk(b"bad image!!", false)).is_err());
        assert!(append(&output, &mut Vec::new(), chunk(b"", true)).is_err());
    }
}
