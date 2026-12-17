//! The hub's own answers to agents' mesh queries (docs/10-agent-mesh.md#listing-is-scoped-and-bounded).
//!
//! Most `mesh/query` calls are routed to the destination `hirdd`. Two are answered here, from
//! what the hub already holds, except for an uncached exact id that needs a live lookup:
//!
//! - `findThreads` — `find_thread` across every target, by id or fuzzy title, over the cached
//!   thread index ([`crate::find`]), ten per page;
//! - `listTargets` — `list_targets`: names, reachability, and how many threads are active on
//!   each (from the cached index). Names and counts only, never the threads. Asked about a
//!   project, also where that project is registered on each target (cross-machine-projects);
//! - `projectThreads` — `list_threads` scope `project`: one project's threads on every target
//!   it is on, from the cached index, one bounded page at a time.
//!
//! A project across targets is the set of registrations that share one P481 repository
//! identity (`ProjectIconRepoIdentity::Known`); a registration without a known one is a
//! project on its own (docs/decisions/cross-machine-projects.md).
//!
//! For live queries see `core/diagnostics.rs` and `core/text_search.rs`.
//! Everything here is pure: the core gathers the cached rows and calls these.

use hird_protocol::{
    Address, FindThreadsQuery, FindThreadsReply, FoundThreadInfo, ListTargetsReply, MeshPeer, MeshProjectCheckout, MeshProjectInfo,
    MeshProjectSelector, MeshThreadInfo, OriginKind, Project, ProjectIconRepoIdentity, ProjectId, ProjectThreadsReply, ProjectThreadsQuery,
    ProviderDescriptor, TargetCount, TargetId, TargetName, ThreadState, ThreadSummary,
};

use crate::find::{FindParams, FindResult, MatchKind};

/// The `hub/threads/find` parameters a `findThreads` query stands for.
pub fn find_params(q: &FindThreadsQuery) -> FindParams {
    FindParams { query: q.query.clone(), target: q.only_target.clone(), state: q.state.clone(), limit: None, cursor: q.cursor.clone() }
}

/// What a target's threads are labelled with.
#[derive(Clone, Debug, Default)]
pub struct TargetLabels {
    /// The target's name.
    pub name: Option<TargetName>,
    /// Whether it is connected.
    pub reachable: bool,
    /// Its provider instances (for "Codex · work" labels).
    pub providers: Vec<ProviderDescriptor>,
}

/// One summary as an agent sees it.
pub fn thread_info(target: &TargetId, summary: &ThreadSummary, labels: Option<&TargetLabels>) -> MeshThreadInfo {
    let provider = labels
        .and_then(|l| l.providers.iter().find(|p| p.instance == summary.instance))
        .map(|p| p.display_name.clone())
        .or_else(|| Some(summary.instance.as_str().to_owned()));
    MeshThreadInfo {
        peer: MeshPeer {
            address: Address::new(target, &summary.id),
            title: Some(summary.title.clone()),
            provider,
            model: summary.model.clone(),
            target_name: labels.and_then(|l| l.name.as_ref().map(|n| n.as_str().to_owned())),
            reachable: labels.map(|l| l.reachable),
        },
        state: summary.state.clone(),
        spawned_by: summary.spawned_by.clone(),
        cwd: summary.cwd.clone(),
        project: summary.project.clone(),
    }
}

fn matched(kind: MatchKind) -> &'static str {
    match kind {
        MatchKind::Id => "id",
        MatchKind::NativeId => "nativeId",
        MatchKind::Address => "address",
        MatchKind::Title => "title",
    }
}

/// A `hub/threads/find` page as a `findThreads` reply.
pub fn find_reply(page: &FindResult, labels: &dyn Fn(&TargetId) -> Option<TargetLabels>) -> FindThreadsReply {
    let mut unanswered_targets: Vec<_> = page.unanswered
        .iter()
        .map(|t| labels(t).and_then(|l| l.name).unwrap_or_else(|| TargetName::new(t.as_str())))
        .collect();
    unanswered_targets.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    unanswered_targets.dedup();
    FindThreadsReply {
        results: page
            .results
            .iter()
            .map(|r| FoundThreadInfo { thread: thread_info(&r.target, &r.thread, labels(&r.target).as_ref()), matched: matched(r.matched).into(), exact: r.exact })
            .collect(),
        total: page.total,
        ambiguous: page.ambiguous,
        cursor: page.cursor.clone(),
        unanswered_targets: (!unanswered_targets.is_empty()).then_some(unanswered_targets),
    }
}

/// A bounded text page for an agent. Only public target labels and fixed failure reasons
/// cross this boundary, never target errors or the full cached summary.
pub(crate) fn text_reply(
    rows: impl Iterator<Item = (TargetId, ThreadSummary, hird_protocol::TextHit)>,
    cursor: Option<String>,
    missed: std::collections::BTreeMap<TargetId, &'static str>,
    names: &std::collections::HashMap<TargetId, TargetName>,
) -> hird_protocol::SearchTextReply {
    let results = rows.map(|(target, summary, h)| {
        let labels = TargetLabels { name: names.get(&target).cloned(), reachable: true, providers: vec![] };
        hird_protocol::FoundTextInfo {
            thread: thread_info(&target, &summary, Some(&labels)),
            kind: h.kind, at: h.at, snippet: h.snippet,
        }
    }).collect();
    let not_searched = (!missed.is_empty()).then(|| missed.into_iter().map(|(id, reason)| hird_protocol::NotSearched {
        target: names.get(&id).cloned().unwrap_or_else(|| TargetName::new(id.as_str())),
        reason: reason.into(),
    }).collect());
    hird_protocol::SearchTextReply { results, cursor, not_searched }
}

/// Whether a thread counts as active for `list_targets`.
pub fn is_active(state: &ThreadState) -> bool {
    matches!(state, ThreadState::Running | ThreadState::NeedsAttention | ThreadState::Waiting)
}

/// `listTargets`: every target with its active-thread count.
pub fn targets_reply(targets: &[(TargetId, TargetName, bool)], states: &[(TargetId, ThreadState)]) -> ListTargetsReply {
    ListTargetsReply {
        projects: None,
        targets: targets
            .iter()
            .map(|(id, name, reachable)| TargetCount {
                id: id.clone(),
                name: name.clone(),
                reachable: *reachable,
                active_threads: u32::try_from(states.iter().filter(|(t, s)| t == id && is_active(s)).count()).unwrap_or(u32::MAX),
            })
            .collect(),
    }
}

/// One target's registrations, as the hub has them cached.
#[derive(Clone, Debug)]
pub struct TargetProjects {
    /// The target.
    pub target: TargetId,
    /// Its name.
    pub name: TargetName,
    /// Whether it is connected.
    pub reachable: bool,
    /// Its registered projects.
    pub projects: Vec<Project>,
}

fn known(identity: Option<&ProjectIconRepoIdentity>) -> Option<&ProjectIconRepoIdentity> {
    identity.filter(|i| matches!(i, ProjectIconRepoIdentity::Known { .. }))
}

/// Case-folded exact name match (P488's rule for names).
fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The projects a selector names, each with every registration of its identity. An identity
/// selector gives at most one; a name gives one per distinct identity that carries the name
/// (a registration without a known identity is one on its own). Ordered by name, then by the
/// first registration's target name.
pub fn project_groups(all: &[TargetProjects], sel: &MeshProjectSelector) -> Vec<MeshProjectInfo> {
    // Seeds: the registrations the selector matches directly.
    let mut identities: Vec<ProjectIconRepoIdentity> = Vec::new();
    let mut lone: Vec<(usize, usize)> = Vec::new();
    if let Some(id) = known(sel.identity.as_ref()) {
        identities.push(id.clone());
    } else if let Some(name) = sel.name.as_deref().filter(|n| !n.trim().is_empty()) {
        for (ti, t) in all.iter().enumerate() {
            for (pi, p) in t.projects.iter().enumerate() {
                if !same_name(&p.name, name) {
                    continue;
                }
                match known(p.icon_repo_identity.as_ref()) {
                    Some(id) if !identities.contains(id) => identities.push(id.clone()),
                    Some(_) => {}
                    None => lone.push((ti, pi)),
                }
            }
        }
    }
    let mut out: Vec<(String, MeshProjectInfo)> = Vec::new();
    for id in identities {
        let mut regs: Vec<(&TargetProjects, &Project)> = all
            .iter()
            .flat_map(|t| t.projects.iter().filter(|p| known(p.icon_repo_identity.as_ref()) == Some(&id)).map(move |p| (t, p)))
            .collect();
        if regs.is_empty() {
            continue;
        }
        // The project's name is its earliest registration's (cross-machine-projects); once
        // names are unified they are all the same anyway.
        regs.sort_by(|(ta, a), (tb, b)| {
            a.created_at.as_str().cmp(b.created_at.as_str()).then(ta.target.as_str().cmp(tb.target.as_str())).then(a.id.cmp(&b.id))
        });
        let name = regs[0].1.name.clone();
        regs.sort_by(|(ta, a), (tb, b)| ta.name.as_str().cmp(tb.name.as_str()).then(a.folder.as_str().cmp(b.folder.as_str())));
        let checkouts = regs.into_iter().map(|(t, p)| checkout(t, p)).collect();
        out.push((name.to_lowercase(), MeshProjectInfo { name, identity: Some(id), checkouts }));
    }
    for (ti, pi) in lone {
        let (t, p) = (&all[ti], &all[ti].projects[pi]);
        out.push((p.name.to_lowercase(), MeshProjectInfo { name: p.name.clone(), identity: None, checkouts: vec![checkout(t, p)] }));
    }
    out.sort_by(|(a, x), (b, y)| {
        a.cmp(b).then_with(|| {
            let first = |i: &MeshProjectInfo| i.checkouts.first().map(|c| c.target_name.as_str().to_owned()).unwrap_or_default();
            first(x).cmp(&first(y))
        })
    });
    out.into_iter().map(|(_, i)| i).collect()
}

fn checkout(t: &TargetProjects, p: &Project) -> MeshProjectCheckout {
    MeshProjectCheckout {
        target: t.target.clone(),
        target_name: t.name.clone(),
        reachable: t.reachable,
        project_id: p.id.clone(),
        folder: p.folder.clone(),
    }
}

/// The registrations of every project a name selects, for a `project` filter: `(target,
/// project id)` pairs.
pub fn registrations_named(all: &[TargetProjects], name: &str) -> Vec<(TargetId, ProjectId)> {
    let sel = MeshProjectSelector { identity: None, name: Some(name.to_owned()) };
    project_groups(all, &sel).into_iter().flat_map(|g| g.checkouts.into_iter().map(|c| (c.target, c.project_id))).collect()
}

/// How long a finished thread still counts as active (the daemon's `ACTIVE_WINDOW_MS`).
const ACTIVE_WINDOW: chrono::Duration = chrono::Duration::hours(1);
/// `list_threads` pages (docs/10-agent-mesh.md#listing-is-scoped-and-bounded).
pub const PROJECT_PAGE_DEFAULT: u32 = 20;
/// Never more than this per page.
pub const PROJECT_PAGE_MAX: u32 = 50;

/// Whether a thread is active for a listing: running, waiting or needing the user, or one
/// that finished within the last hour; never an archived or automated one.
pub fn listing_active(s: &ThreadSummary, now: chrono::DateTime<chrono::Utc>) -> bool {
    if s.archived {
        return false;
    }
    if matches!(s.state, ThreadState::Running | ThreadState::Waiting | ThreadState::NeedsAttention) {
        return true;
    }
    if matches!(s.origin_kind, OriginKind::Programmatic) {
        return false;
    }
    chrono::DateTime::parse_from_rfc3339(s.updated_at.as_str()).is_ok_and(|t| now.signed_duration_since(t) <= ACTIVE_WINDOW)
}

/// Whether a thread is of the provider an agent named (an instance id, a kind, or words of
/// the instance's display name), as the daemon's `ofProvider` matches.
fn of_provider(s: &ThreadSummary, providers: &[ProviderDescriptor], wanted: Option<&str>) -> bool {
    let Some(p) = wanted.map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()) else { return true };
    let d = providers.iter().find(|d| d.instance == s.instance);
    let instance = s.instance.as_str().to_lowercase();
    let name = d.map(|d| d.display_name.to_lowercase()).unwrap_or_default();
    let kind = d.map(|d| d.kind.as_str().to_lowercase()).unwrap_or_default();
    instance == p || kind == p || name.contains(&p)
}

/// A stable tag of a listing's arguments, so a cursor is only used with its own listing.
fn listing_tag(caller: &Address, q: &ProjectThreadsQuery) -> String {
    use sha2::Digest;
    let f = &q.filter;
    let key = serde_json::json!([caller, q.project, f.text, f.state, f.include_inactive, q.provider]);
    let digest = sha2::Sha256::digest(key.to_string().as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// Why a `projectThreads` page cannot be answered.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProjectThreadsError {
    /// The cursor is unknown, expired, or not this listing's.
    #[error("that cursor has expired or belongs to a different listing; list again from the first page")]
    Cursor,
}

/// The order of a first page, kept so that later pages neither repeat nor skip threads.
#[derive(Debug)]
struct ProjectSnapshot {
    tag: String,
    keys: Vec<(TargetId, hird_protocol::ThreadId)>,
    name: Option<String>,
    targets: Vec<TargetName>,
    created: std::time::Instant,
}

/// `projectThreads` cursors, kept by the store worker (as [`crate::find::Pager`] keeps
/// `findThreads`'): a few minutes each, a bounded number in all.
#[derive(Debug, Default)]
pub struct ProjectListings {
    snapshots: std::collections::HashMap<String, ProjectSnapshot>,
    next: u64,
}

/// One page of a project's threads on every target it is on, most recent activity first.
/// Without a cursor, `load` gives the cached summaries of the project's registrations; they are
/// filtered, the caller left out, ordered, and the order kept for the next pages. With one,
/// the snapshot is continued, each thread as `current` has it now. Pages are 20 by default and
/// never more than 50.
#[allow(clippy::too_many_arguments)]
pub fn project_threads_page(
    listings: &mut ProjectListings,
    caller: &Address,
    q: &ProjectThreadsQuery,
    group: Option<&MeshProjectInfo>,
    load: impl FnOnce() -> Vec<(TargetId, ThreadSummary)>,
    current: &dyn Fn(&TargetId, &hird_protocol::ThreadId) -> Option<ThreadSummary>,
    labels: &dyn Fn(&TargetId) -> Option<TargetLabels>,
    now: chrono::DateTime<chrono::Utc>,
    clock: std::time::Instant,
) -> Result<ProjectThreadsReply, ProjectThreadsError> {
    listings.snapshots.retain(|_, s| clock.duration_since(s.created) < crate::find::CURSOR_TTL);
    let tag = listing_tag(caller, q);
    let f = &q.filter;
    let limit = f.limit.unwrap_or(PROJECT_PAGE_DEFAULT).clamp(1, PROJECT_PAGE_MAX) as usize;
    let (id, offset, rows) = match f.cursor.as_deref().filter(|c| !c.is_empty()) {
        Some(cursor) => {
            let (id, offset) = cursor.split_once('.').ok_or(ProjectThreadsError::Cursor)?;
            let offset: usize = offset.parse().map_err(|_| ProjectThreadsError::Cursor)?;
            let snap = listings.snapshots.get(id).filter(|s| s.tag == tag).ok_or(ProjectThreadsError::Cursor)?;
            let end = (offset + limit).min(snap.keys.len());
            let rows: Vec<_> = snap.keys[offset.min(end)..end].iter().filter_map(|(t, th)| current(t, th).map(|s| (t.clone(), s))).collect();
            (id.to_owned(), offset, (rows, snap.keys.len(), end, snap.name.clone(), snap.targets.clone()))
        }
        None => {
            let title = f.text.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(crate::find::TitleQuery::new);
            let mut all: Vec<(TargetId, ThreadSummary)> = load()
                .into_iter()
                .filter(|(t, s)| &Address::new(t, &s.id) != caller)
                .filter(|(_, s)| f.state.as_ref().is_none_or(|st| &s.state == st))
                .filter(|(_, s)| f.include_inactive || listing_active(s, now))
                .filter(|(_, s)| title.as_ref().is_none_or(|q| q.score(&s.title) > 0.0))
                .filter(|(t, s)| q.provider.is_none() || of_provider(s, &labels(t).map(|l| l.providers).unwrap_or_default(), q.provider.as_deref()))
                .collect();
            all.sort_by_cached_key(|(t, s)| {
                (std::cmp::Reverse(chrono::DateTime::parse_from_rfc3339(s.updated_at.as_str()).ok()), t.clone(), s.id.clone())
            });
            let mut targets: Vec<TargetName> = Vec::new();
            for c in group.map(|g| g.checkouts.as_slice()).unwrap_or_default() {
                if !targets.contains(&c.target_name) {
                    targets.push(c.target_name.clone());
                }
            }
            let total = all.len();
            let end = limit.min(total);
            let keys: Vec<_> = all.iter().map(|(t, s)| (t.clone(), s.id.clone())).collect();
            all.truncate(end);
            let name = group.map(|g| g.name.clone());
            listings.next += 1;
            let id = format!("p{}", listings.next);
            if end < total {
                if listings.snapshots.len() >= 256
                    && let Some(oldest) = listings.snapshots.iter().min_by_key(|(_, s)| s.created).map(|(k, _)| k.clone())
                {
                    listings.snapshots.remove(&oldest);
                }
                listings.snapshots.insert(id.clone(), ProjectSnapshot { tag, keys, name: name.clone(), targets: targets.clone(), created: clock });
            }
            (id, 0, (all, total, end, name, targets))
        }
    };
    let _ = offset;
    let (page, total, end, name, targets) = rows;
    Ok(ProjectThreadsReply {
        threads: page.iter().map(|(t, s)| thread_info(t, s, labels(t).as_ref())).collect(),
        total: u32::try_from(total).unwrap_or(u32::MAX),
        cursor: (end < total).then(|| format!("{id}.{end}")),
        name,
        targets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::MeshThreadFilter;

    fn project(id: &str, name: &str, folder: &str, created: &str, identity: Option<(&str, &str)>) -> Project {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "folder": folder, "createdAt": created,
            "iconRepoIdentity": match identity {
                Some((o, r)) => serde_json::json!({"state":"known","origin":o,"relativeFolder":r}),
                None => serde_json::json!({"state":"absent"}),
            },
        }))
        .unwrap()
    }

    fn fleet() -> Vec<TargetProjects> {
        vec![
            TargetProjects {
                target: TargetId::new("t_arch"),
                name: TargetName::new("arch"),
                reachable: true,
                projects: vec![
                    project("p1", "HIRD", "/home/u/hird", "2026-01-01T00:00:00Z", Some(("github.com/o/hird", "."))),
                    project("p2", "scratch", "/home/u/scratch", "2026-01-01T00:00:00Z", None),
                    project("p3", "api", "/home/u/mono/api", "2026-01-01T00:00:00Z", Some(("github.com/o/mono", "api"))),
                ],
            },
            TargetProjects {
                target: TargetId::new("t_devbox"),
                name: TargetName::new("devbox"),
                reachable: false,
                projects: vec![
                    // An older name for the same identity: the earliest registration's wins.
                    project("q1", "hird-old", "/srv/hird", "2025-06-01T00:00:00Z", Some(("github.com/o/hird", "."))),
                    project("q2", "scratch", "/srv/scratch", "2026-01-01T00:00:00Z", None),
                    // Same origin, another folder of the monorepo: a different project.
                    project("q3", "web", "/srv/mono/web", "2026-01-01T00:00:00Z", Some(("github.com/o/mono", "web"))),
                ],
            },
        ]
    }

    fn identity(o: &str, r: &str) -> ProjectIconRepoIdentity {
        ProjectIconRepoIdentity::Known { origin: o.into(), relative_folder: r.into() }
    }

    #[test]
    fn an_identity_selects_every_registration_of_it_and_nothing_else() {
        let sel = MeshProjectSelector { identity: Some(identity("github.com/o/hird", ".")), name: None };
        let groups = project_groups(&fleet(), &sel);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "hird-old");
        let at: Vec<_> = groups[0].checkouts.iter().map(|c| (c.target_name.as_str(), c.folder.as_str())).collect();
        assert_eq!(at, [("arch", "/home/u/hird"), ("devbox", "/srv/hird")]);
        // A monorepo's folders are different projects.
        let sel = MeshProjectSelector { identity: Some(identity("github.com/o/mono", "api")), name: None };
        assert_eq!(project_groups(&fleet(), &sel)[0].checkouts.len(), 1);
        // An absent identity selects nothing (it never falls back to a name or a key).
        let sel = MeshProjectSelector { identity: Some(ProjectIconRepoIdentity::Absent), name: None };
        assert!(project_groups(&fleet(), &sel).is_empty());
    }

    #[test]
    fn a_name_expands_to_its_identity_and_registrations_without_one_stay_apart() {
        let groups = project_groups(&fleet(), &MeshProjectSelector { identity: None, name: Some("hird".into()) });
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].checkouts.len(), 2, "the devbox registration joins by identity, whatever its name");
        let groups = project_groups(&fleet(), &MeshProjectSelector { identity: None, name: Some("Scratch".into()) });
        assert_eq!(groups.len(), 2, "two registrations without an identity are two projects");
        assert!(groups.iter().all(|g| g.identity.is_none() && g.checkouts.len() == 1));
        assert!(project_groups(&fleet(), &MeshProjectSelector::default()).is_empty());
        let regs = registrations_named(&fleet(), "HIRD");
        assert_eq!(regs.len(), 2);
    }

    fn summary(id: &str, state: &str, updated: &str, title: &str) -> ThreadSummary {
        serde_json::from_value(serde_json::json!({
            "id": id, "instance": "claude", "title": title, "cwd": "/x", "state": state,
            "control": "owned", "originKind": "interactive", "createdAt": updated, "updatedAt": updated,
        }))
        .unwrap()
    }

    #[test]
    fn project_pages_are_bounded_newest_first_without_the_caller_and_bound_to_their_listing() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-17T12:00:00Z").unwrap().with_timezone(&chrono::Utc);
        let clock = std::time::Instant::now();
        let a = TargetId::new("t_arch");
        let d = TargetId::new("t_devbox");
        let mut threads = vec![
            (a.clone(), summary("me", "running", "2026-12-17T11:59:00Z", "Caller")),
            (d.clone(), summary("old", "idle", "2026-12-01T00:00:00Z", "Old idle")),
        ];
        for i in 0..60 {
            let target = if i % 2 == 0 { a.clone() } else { d.clone() };
            threads.push((target, summary(&format!("w{i:02}"), "running", &format!("2026-12-17T10:{i:02}:00Z"), "Worker")));
        }
        let caller = Address::new(&a, &hird_protocol::ThreadId::new("me"));
        let group = project_groups(&fleet(), &MeshProjectSelector { identity: Some(identity("github.com/o/hird", ".")), name: None });
        let labels = |_: &TargetId| None;
        let rows = threads.clone();
        let current = move |t: &TargetId, th: &hird_protocol::ThreadId| rows.iter().find(|(x, s)| x == t && &s.id == th).map(|(_, s)| s.clone());
        let mut listings = ProjectListings::default();
        let mut q = ProjectThreadsQuery { project: MeshProjectSelector { identity: Some(identity("github.com/o/hird", ".")), name: None }, ..Default::default() };
        let first = project_threads_page(&mut listings, &caller, &q, group.first(), || threads.clone(), &current, &labels, now, clock).unwrap();
        assert_eq!(first.threads.len(), 20, "20 by default");
        assert_eq!(first.total, 60, "the caller and the idle thread are left out");
        assert_eq!(first.threads[0].peer.address.as_str(), "t_devbox/w59");
        assert_eq!(first.name.as_deref(), Some("hird-old"));
        assert_eq!(first.targets.iter().map(TargetName::as_str).collect::<Vec<_>>(), ["arch", "devbox"]);
        // The next page continues the snapshot: a thread that became newer does not move.
        q.filter = MeshThreadFilter { limit: Some(500), cursor: first.cursor.clone(), ..Default::default() };
        let second = project_threads_page(&mut listings, &caller, &q, group.first(), Vec::new, &current, &labels, now, clock).unwrap();
        assert_eq!(second.threads.len(), 40, "never more than 50, and the rest of the list");
        assert_eq!(second.threads[0].peer.address.as_str(), "t_devbox/w39");
        assert!(second.cursor.is_none());
        assert_eq!(second.targets.len(), 2);
        // A cursor is bound to its listing, and expires.
        q.filter = MeshThreadFilter { include_inactive: true, cursor: first.cursor.clone(), ..Default::default() };
        assert_eq!(project_threads_page(&mut listings, &caller, &q, group.first(), Vec::new, &current, &labels, now, clock), Err(ProjectThreadsError::Cursor));
        q.filter = MeshThreadFilter { cursor: first.cursor.clone(), ..Default::default() };
        let later = clock + crate::find::CURSOR_TTL;
        assert_eq!(project_threads_page(&mut listings, &caller, &q, group.first(), Vec::new, &current, &labels, now, later), Err(ProjectThreadsError::Cursor));
        q.filter = MeshThreadFilter { include_inactive: true, ..Default::default() };
        assert_eq!(project_threads_page(&mut listings, &caller, &q, group.first(), || threads.clone(), &current, &labels, now, clock).unwrap().total, 61);
        q.filter = MeshThreadFilter { text: Some("caller".into()), ..Default::default() };
        assert_eq!(project_threads_page(&mut listings, &caller, &q, group.first(), || threads.clone(), &current, &labels, now, clock).unwrap().total, 0);
    }
}
