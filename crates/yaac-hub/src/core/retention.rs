//! Ordinary family retention. The window requests a review, but only the hub
//! can combine verified branches and decide whether the complete family is eligible.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};
use yaac_protocol::attach::HubThreadFamilyForecastResult;
use yaac_protocol::{
    Address, Capability, Sha256Hex, ThreadFamilyBlocker, ThreadFamilyForecastParams,
    ThreadFamilyForecastResult, ThreadFamilyMember, methods,
};
use yaac_protocol::rpc::{ErrorCode, ErrorObject, RpcId};

use super::{ClientKey, Core, Pending, err, to_value};

const REVIEW_TTL: Duration = Duration::from_secs(5 * 60);
const FORECAST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BRANCHES: usize = 256;
const MAX_MEMBERS: usize = 10_000;

#[derive(Debug, Default)]
pub(super) struct Retention {
    next: u64,
    forecasts: BTreeMap<u64, Forecast>,
    reviews: BTreeMap<(ClientKey, Sha256Hex), Review>,
}

#[derive(Debug)]
struct Forecast {
    client: ClientKey,
    reply: RpcId,
    expires: Instant,
    selection: ThreadFamilyForecastParams,
    pending: VecDeque<(Address, Option<Address>)>,
    seen: BTreeSet<Address>,
    members: BTreeMap<Address, ThreadFamilyMember>,
    branches: Vec<ThreadFamilyForecastResult>,
    blockers: Vec<ThreadFamilyBlocker>,
}

#[derive(Debug)]
struct Review {
    expires: Instant,
    branches: Vec<ThreadFamilyForecastResult>,
    view: HubThreadFamilyForecastResult,
}

impl Forecast {
    fn new(client: ClientKey, reply: RpcId, selection: ThreadFamilyForecastParams, now: Instant) -> Self {
        Self {
            client,
            reply,
            expires: now + FORECAST_TIMEOUT,
            pending: [(selection.root.clone(), None)].into(),
            seen: [selection.root.clone()].into(),
            selection,
            members: BTreeMap::new(),
            branches: Vec::new(),
            blockers: Vec::new(),
        }
    }

    fn block(&mut self, address: Address, code: &str, detail: impl Into<String>) {
        self.blockers.push(ThreadFamilyBlocker { address, code: code.into(), detail: detail.into() });
    }

    fn merge(&mut self, root: Address, parent: Option<&Address>, branch: ThreadFamilyForecastResult) {
        if let Err(detail) = verify_branch(&branch, &root, parent, &self.selection) {
            self.block(root, "family_changed", detail);
            return;
        }
        if self.members.len() + branch.members.len() > MAX_MEMBERS {
            self.block(root, "limit_exceeded", "This family exceeds the supported review size.");
            return;
        }
        for member in &branch.members {
            if self.members.contains_key(&member.address) {
                self.block(member.address.clone(), "family_changed", "Two reviewed family branches overlap.");
            } else {
                self.members.insert(member.address.clone(), member.clone());
            }
        }
        self.blockers.extend(branch.blockers.iter().cloned());
        for edge in &branch.remote_branches {
            if self.seen.len() >= MAX_BRANCHES || !self.seen.insert(edge.worker.clone()) {
                self.block(edge.worker.clone(), "family_changed", "The family has a repeated branch or exceeds the supported review size.");
            } else {
                self.pending.push_back((edge.worker.clone(), Some(edge.parent.clone())));
            }
        }
        self.branches.push(branch);
    }

    fn finish(self, view_blockers: Vec<ThreadFamilyBlocker>, now: Instant) -> Review {
        let mut blockers = self.blockers;
        blockers.extend(view_blockers);
        let members: Vec<_> = self.members.into_values().collect();
        let digest = (blockers.is_empty() && !members.iter().any(|member| !member.blockers.is_empty()))
            .then(|| digest(&self.selection, &members));
        Review {
            expires: now + REVIEW_TTL,
            branches: self.branches,
            view: HubThreadFamilyForecastResult { selection: self.selection, members, blockers, digest },
        }
    }
}

fn digest(selection: &ThreadFamilyForecastParams, members: &[ThreadFamilyMember]) -> Sha256Hex {
    let canonical = serde_json::to_vec(&(selection, members.iter().map(|m| {
        (&m.address, &m.parent, &m.instance, &m.store_key, &m.native_id, &m.incarnation, &m.revision, m.archived, &m.native_scope)
    }).collect::<Vec<_>>())).expect("serializable family review");
    Sha256Hex::new(format!("{:x}", Sha256::digest(canonical)))
}

fn verify_branch(
    branch: &ThreadFamilyForecastResult,
    root: &Address,
    parent: Option<&Address>,
    selection: &ThreadFamilyForecastParams,
) -> Result<(), &'static str> {
    let target = root.target();
    if branch.root != *root || branch.action != selection.action || target.is_none() {
        return Err("The target answered for a different family or action.");
    }
    let members: BTreeMap<_, _> = branch.members.iter().map(|m| (&m.address, m)).collect();
    if members.len() != branch.members.len() || branch.members.iter().any(|m| {
        m.address.target() != target || m.address.thread().is_none() || m.store_key.is_empty()
            || m.native_id.is_empty() || m.incarnation.is_empty() || !members.contains_key(&m.native_scope)
    }) {
        return Err("The target supplied inconsistent family identities.");
    }
    if let Some(member) = members.get(root) {
        if parent.is_some() && member.parent.as_ref() != parent {
            return Err("The worker's target could not confirm the parent's ownership.");
        }
    } else if branch.blockers.is_empty() {
        return Err("The target did not account for its branch root.");
    }
    let mut connected = BTreeSet::from([root]);
    for address in members.keys() {
        let mut path = BTreeSet::new();
        let mut current = *address;
        while !connected.contains(current) {
            if !path.insert(current) {
                return Err("The target reported a cycle in the worker family.");
            }
            current = members.get(current).and_then(|member| member.parent.as_ref())
                .ok_or("A member's path to the reviewed root could not be verified.")?;
        }
        connected.extend(path);
    }
    if branch.remote_branches.iter().any(|edge| {
        !members.contains_key(&edge.parent) || edge.worker.target().is_none() || edge.worker.target() == target
    }) {
        return Err("The target supplied an invalid remote ownership edge.");
    }
    Ok(())
}

impl Core {
    pub(super) fn start_family_forecast(
        &mut self,
        client: ClientKey,
        reply: &RpcId,
        selection: ThreadFamilyForecastParams,
    ) -> Option<Result<Value, ErrorObject>> {
        if !selection.action.is_known() || selection.root.target().is_none() || selection.root.thread().is_none() {
            return Some(Err(err(ErrorCode::InvalidParams, "a qualified root and an archive or restore action are required")));
        }
        if self.retention.forecasts.len() >= 16 {
            return Some(Err(err(ErrorCode::LimitExceeded, "too many family reviews are in progress")));
        }
        self.retention.next += 1;
        let serial = self.retention.next;
        self.advance_family_forecast(serial, Forecast::new(client, reply.clone(), selection, Instant::now()));
        None
    }

    fn advance_family_forecast(&mut self, serial: u64, mut forecast: Forecast) {
        while let Some((root, parent)) = forecast.pending.pop_front() {
            let Some(target) = root.target() else { continue };
            let ready = self.targets.get(&target).and_then(|t| t.conn.as_ref()).filter(|c| c.ready);
            let Some(conn) = ready else {
                forecast.block(root.clone(), "target_offline", format!("{} cannot join this family operation.", self.family_target_name(&target)));
                continue;
            };
            if !conn.session.features().is_some_and(|features| features.allows(&Capability::ThreadFamilyRetention)) {
                forecast.block(root.clone(), "capability_missing", format!("{} cannot review a thread family.", self.family_target_name(&target)));
                continue;
            }
            let ask = ThreadFamilyForecastParams { root: root.clone(), action: forecast.selection.action.clone() };
            if self.send::<methods::ThreadFamilyForecast>(&target, &ask, Pending::FamilyForecast { serial, root: root.clone(), parent }) {
                self.retention.forecasts.insert(serial, forecast);
                self.flush(&target);
                return;
            }
            forecast.block(root, "target_offline", "The target could not be asked to verify its part of the family.");
        }
        let client = forecast.client;
        let reply = forecast.reply.clone();
        let view_blockers = forecast.members.keys().filter_map(|address| {
            let key = (address.target()?, address.thread()?);
            let others = self.open.get(&key)?;
            let holder = others.iter().filter(|other| **other != client).find_map(|other| self.clients.get(other))?;
            Some(ThreadFamilyBlocker {
                address: address.clone(),
                code: "open_view".into(),
                detail: if holder.remote { "This thread is open on another device." } else { "This thread is open in another window." }.into(),
            })
        }).collect();
        let review = forecast.finish(view_blockers, Instant::now());
        let result = to_value(&review.view);
        if let Some(digest) = &review.view.digest {
            self.retention.reviews.retain(|(owner, _), _| *owner != client);
            self.retention.reviews.insert((client, digest.clone()), review);
        }
        self.reply(client, reply, Ok(result));
    }

    pub(super) fn family_forecast_answered(
        &mut self,
        serial: u64,
        root: Address,
        parent: Option<Address>,
        outcome: Result<Value, ErrorObject>,
    ) {
        let Some(mut forecast) = self.retention.forecasts.remove(&serial) else { return };
        if !self.clients.contains_key(&forecast.client) { return }
        match outcome {
            Ok(wire) => match serde_json::from_value::<ThreadFamilyForecastResult>(wire) {
                Ok(branch) => forecast.merge(root, parent.as_ref(), branch),
                Err(_) => forecast.block(root, "family_changed", "The target returned an invalid family forecast."),
            },
            Err(error) => forecast.block(root, error.code.as_str(), error.message),
        }
        self.advance_family_forecast(serial, forecast);
    }

    pub(super) fn expire_family_forecasts(&mut self, now: Instant) {
        let expired: Vec<_> = self.retention.forecasts.iter()
            .filter_map(|(serial, forecast)| (forecast.expires <= now).then_some(*serial)).collect();
        for serial in expired {
            if let Some(forecast) = self.retention.forecasts.remove(&serial) {
                self.reply(forecast.client, forecast.reply, Err(err(ErrorCode::TargetOffline, "A family participant did not finish its review.")));
            }
        }
        self.retention.reviews.retain(|(client, _), review| self.clients.contains_key(client) && review.expires > now);
    }

    fn family_target_name(&self, id: &yaac_protocol::TargetId) -> String {
        self.targets.get(id).map_or_else(|| id.to_string(), |target| target.def.name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yaac_protocol::{InstanceId, ThreadFamilyAction, ThreadFamilyEdge};

    fn member(raw: &str, parent: Option<&str>) -> ThreadFamilyMember {
        let address = Address(raw.into());
        ThreadFamilyMember {
            title: raw.into(),
            instance: InstanceId::new("fixture-instance"),
            store_key: "fixture-store".into(),
            native_id: raw.into(),
            incarnation: "fixture-incarnation".into(),
            revision: Sha256Hex::new("fixture-revision"),
            archived: false,
            native_scope: address.clone(),
            address,
            parent: parent.map(|value| Address(value.into())),
            blockers: vec![],
        }
    }

    fn branch(root: &str, parent: Option<&str>) -> ThreadFamilyForecastResult {
        ThreadFamilyForecastResult {
            root: Address(root.into()),
            action: ThreadFamilyAction::Archive,
            members: vec![member(root, parent)],
            remote_branches: vec![],
            blockers: vec![],
        }
    }

    fn forecast(now: Instant) -> Forecast {
        Forecast::new(
            1,
            RpcId::Number(4),
            ThreadFamilyForecastParams {
                root: Address("a/root".into()),
                action: ThreadFamilyAction::Archive,
            },
            now,
        )
    }

    #[test]
    fn a_cross_target_worker_must_confirm_the_authoritative_parent() {
        let now = Instant::now();
        let mut plan = forecast(now);
        let mut root = branch("a/root", None);
        root.remote_branches.push(ThreadFamilyEdge { parent: Address("a/root".into()), worker: Address("b/child".into()) });
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address, parent.as_ref(), root);
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address.clone(), parent.as_ref(), branch("b/child", Some("a/other")));
        let blocked = plan.finish(vec![], now);
        assert!(blocked.view.digest.is_none());
        assert_eq!(blocked.view.blockers[0].address, address);
        assert_eq!(blocked.view.blockers[0].code, "family_changed");
    }

    #[test]
    fn the_review_includes_remote_members_and_binds_their_archive_state() {
        let now = Instant::now();
        let mut plan = forecast(now);
        let mut root = branch("a/root", None);
        root.remote_branches.push(ThreadFamilyEdge { parent: Address("a/root".into()), worker: Address("b/child".into()) });
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address, parent.as_ref(), root);
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address, parent.as_ref(), branch("b/child", Some("a/root")));
        let review = plan.finish(vec![], now);
        let mut members = review.view.members;
        assert_eq!(members.iter().map(|m| m.address.as_str()).collect::<Vec<_>>(), ["a/root", "b/child"]);
        let unchanged = digest(&review.view.selection, &members);
        assert_eq!(review.view.digest, Some(unchanged.clone()));
        members[1].archived = true;
        assert_ne!(digest(&review.view.selection, &members), unchanged);
    }

    #[test]
    fn an_incomplete_branch_cannot_authorize_archive() {
        let now = Instant::now();
        let mut plan = forecast(now);
        let mut root = branch("a/root", None);
        root.members.push(member("a/child", Some("a/missing")));
        let (address, parent) = plan.pending.pop_front().unwrap();
        plan.merge(address, parent.as_ref(), root);
        assert!(plan.finish(vec![], now).view.digest.is_none());
    }
}
