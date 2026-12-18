//! The hub's dashboard index and the `dashboardList` answer (docs/19-dashboards.md).
//!
//! The hub keeps, for each connected target with the `dashboards` feature, the summary of
//! every dashboard it holds: filled by `dashboard/list` when the target connects, kept current
//! by `dashboard/changed`, dropped when the target disconnects. `dashboard_list` is answered
//! from it with no fan-out. Everything here is pure: the core feeds it and calls these.

use std::collections::{BTreeMap, HashMap};

use hird_protocol::{
    DashboardCaller, DashboardListQuery, DashboardListReply, DashboardListed, DashboardProject, DashboardSummary, ProjectIconRepoIdentity,
    TargetId, ThreadId,
};

/// `target → thread → summary` of every dashboard on the connected targets.
#[derive(Debug, Default)]
pub struct Index {
    by_target: HashMap<TargetId, BTreeMap<ThreadId, DashboardSummary>>,
}

impl Index {
    /// The target's whole list (`dashboard/list`), replacing what was known.
    pub fn replace(&mut self, target: &TargetId, dashboards: Vec<DashboardSummary>) {
        let list = dashboards.into_iter().map(|d| (d.thread.clone(), d)).collect();
        self.by_target.insert(target.clone(), list);
    }

    /// One dashboard changed (`summary`), or was removed (`None`). Answers whether the
    /// dashboard is new to the index.
    pub fn apply(&mut self, target: &TargetId, thread: &ThreadId, summary: Option<DashboardSummary>) -> bool {
        match summary {
            Some(s) => self.by_target.entry(target.clone()).or_default().insert(thread.clone(), s).is_none(),
            None => {
                if let Some(list) = self.by_target.get_mut(target) {
                    list.remove(thread);
                }
                false
            }
        }
    }

    /// The target disconnected: what it held is unknown until it is back.
    pub fn drop_target(&mut self, target: &TargetId) {
        self.by_target.remove(target);
    }

    /// Whether `thread` is a known dashboard of `target`.
    pub fn contains(&self, target: &TargetId, thread: &ThreadId) -> bool {
        self.by_target.get(target).is_some_and(|l| l.contains_key(thread))
    }

    /// The summary of one dashboard.
    pub fn get(&self, target: &TargetId, thread: &ThreadId) -> Option<&DashboardSummary> {
        self.by_target.get(target)?.get(thread)
    }

    /// Every dashboard of `target`.
    pub fn threads(&self, target: &TargetId) -> Vec<ThreadId> {
        self.by_target.get(target).map(|l| l.keys().cloned().collect()).unwrap_or_default()
    }
}

/// A target as the list sees it.
#[derive(Clone, Debug)]
pub struct ListedTarget {
    pub id: TargetId,
    /// Its display name.
    pub name: String,
    /// Connected and announcing `dashboards`: its dashboards are in the index.
    pub answers: bool,
}

/// Case-folded exact name match (P488's rule for names).
fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Whether two registrations are the same project: the same known repository identity, or the
/// same registration on the same target.
pub fn same_project(a: &DashboardProject, b: &DashboardProject) -> bool {
    // The same registration on the same target.
    if a.target == b.target && a.id.is_some() && a.id == b.id {
        return true;
    }
    // Across machines, the identities each hirdd recorded when the user added the project
    // (never re-read from git, which an agent in the checkout can change).
    let known = |p: &DashboardProject| p.identity.clone().filter(|i| matches!(i, ProjectIconRepoIdentity::Known { .. }));
    matches!((known(a), known(b)), (Some(x), Some(y)) if x == y)
}

fn caller_writes(caller: &DashboardCaller, summary: &DashboardSummary) -> bool {
    matches!((&caller.project, &summary.project), (Some(c), Some(d)) if same_project(c, d))
}

/// `dashboard_list`: the published dashboards the query selects, from every target that
/// answers; the others are named as unreachable. With `all`, every project; with `project`, the
/// projects of that name; otherwise the caller's own project (nothing when it has none).
/// Ordered by machine, then title.
pub fn list(index: &Index, targets: &[ListedTarget], query: &DashboardListQuery) -> DashboardListReply {
    let mut reply = DashboardListReply::default();
    for t in targets {
        if !t.answers {
            reply.unreachable.push(t.name.clone());
            continue;
        }
        let Some(list) = index.by_target.get(&t.id) else { continue };
        for summary in list.values().filter(|s| s.published) {
            let selected = if query.all {
                true
            } else if let Some(name) = &query.project {
                summary.project.as_ref().is_some_and(|p| same_name(&p.name, name))
            } else {
                caller_writes(&query.caller, summary)
            };
            if selected {
                let write = caller_writes(&query.caller, summary);
                reply.dashboards.push(DashboardListed { summary: summary.clone(), machine: t.name.clone(), write });
            }
        }
    }
    reply.dashboards.sort_by(|a, b| {
        a.machine.to_lowercase().cmp(&b.machine.to_lowercase()).then_with(|| a.summary.title.to_lowercase().cmp(&b.summary.title.to_lowercase()))
    });
    reply.unreachable.sort();
    reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::{Address, ProjectId};

    fn project(target: &str, id: &str, name: &str, origin: Option<&str>) -> DashboardProject {
        DashboardProject {
            target: TargetId::new(target),
            id: Some(ProjectId::new(id)),
            name: name.into(),
            identity: origin.map(|o| ProjectIconRepoIdentity::Known { origin: o.into(), relative_folder: String::new() }),
        }
    }

    fn summary(target: &str, thread: &str, title: &str, project: Option<DashboardProject>, published: bool) -> DashboardSummary {
        let t = TargetId::new(target);
        let th = ThreadId::new(thread);
        DashboardSummary {
            id: Address::new(&t, &th),
            thread: th,
            title: title.into(),
            description: None,
            owner_title: "owner".into(),
            project,
            metric_count: 1,
            published,
            rev: 1,
        }
    }

    fn caller(project: Option<DashboardProject>) -> DashboardCaller {
        DashboardCaller { title: "me".into(), machine: "arch".into(), project }
    }

    fn query(project: Option<DashboardProject>, name: Option<&str>, all: bool) -> DashboardListQuery {
        DashboardListQuery { caller: caller(project), project: name.map(str::to_owned), all }
    }

    fn fleet() -> (Index, Vec<ListedTarget>) {
        let mut index = Index::default();
        let hird_a = project("a", "p1", "Hird", Some("github.com/x/hird"));
        let hird_b = project("b", "p9", "hird", Some("github.com/x/hird"));
        let other = project("b", "p2", "Other", None);
        index.replace(&TargetId::new("a"), vec![
            summary("a", "t1", "Build", Some(hird_a), true),
            summary("a", "t2", "Draft", Some(project("a", "p1", "Hird", None)), false),
        ]);
        index.replace(&TargetId::new("b"), vec![
            summary("b", "t3", "Bench", Some(hird_b), true),
            summary("b", "t4", "Other board", Some(other), true),
            summary("b", "t5", "Loose", None, true),
        ]);
        let targets = vec![
            ListedTarget { id: TargetId::new("a"), name: "Arch".into(), answers: true },
            ListedTarget { id: TargetId::new("b"), name: "Box".into(), answers: true },
            ListedTarget { id: TargetId::new("c"), name: "Cold".into(), answers: false },
        ];
        (index, targets)
    }

    fn titles(r: &DashboardListReply) -> Vec<(&str, bool)> {
        r.dashboards.iter().map(|d| (d.summary.title.as_str(), d.write)).collect()
    }

    #[test]
    fn same_project_by_identity_or_by_registration() {
        let a = project("a", "p1", "Hird", Some("o"));
        assert!(same_project(&a, &project("b", "p7", "x", Some("o"))));
        assert!(same_project(&a, &project("a", "p1", "Hird", Some("other"))), "the registration decides on its own target");
        assert!(!same_project(&a, &project("b", "p7", "x", Some("other"))), "other machines need equal recorded identities");
        assert!(!same_project(&project("b", "p7", "x", None), &a), "no recorded identity: another project");
        assert!(same_project(&project("a", "p1", "Hird", None), &a), "same registration");
        assert!(!same_project(&project("b", "p1", "Hird", None), &a), "same id on another target is another project");
        let mut no_id = project("a", "p1", "Hird", None);
        no_id.id = None;
        assert!(!same_project(&no_id, &no_id.clone()));
    }

    #[test]
    fn the_callers_project_by_default_on_every_machine() {
        let (index, targets) = fleet();
        let r = list(&index, &targets, &query(Some(project("a", "p1", "Hird", Some("github.com/x/hird"))), None, false));
        assert_eq!(titles(&r), vec![("Build", true), ("Bench", true)], "published only, both machines");
        assert_eq!(r.dashboards[1].machine, "Box");
        assert_eq!(r.unreachable, vec!["Cold".to_owned()]);
    }

    #[test]
    fn a_caller_without_a_project_lists_nothing_by_default() {
        let (index, targets) = fleet();
        assert!(list(&index, &targets, &query(None, None, false)).dashboards.is_empty());
    }

    #[test]
    fn by_name_case_folded_and_write_only_for_the_callers_project() {
        let (index, targets) = fleet();
        let r = list(&index, &targets, &query(Some(project("a", "p1", "Hird", Some("github.com/x/hird"))), Some(" other "), false));
        assert_eq!(titles(&r), vec![("Other board", false)]);
        let r = list(&index, &targets, &query(None, Some("HIRD"), false));
        assert_eq!(titles(&r), vec![("Build", false), ("Bench", false)]);
    }

    #[test]
    fn all_lists_every_published_dashboard() {
        let (index, targets) = fleet();
        let r = list(&index, &targets, &query(Some(project("b", "p2", "Other", None)), None, true));
        assert_eq!(titles(&r), vec![("Build", false), ("Bench", false), ("Loose", false), ("Other board", true)]);
    }

    #[test]
    fn the_index_follows_changes_and_disconnects() {
        let (mut index, _) = fleet();
        let (a, t1, t9) = (TargetId::new("a"), ThreadId::new("t1"), ThreadId::new("t9"));
        assert!(!index.apply(&a, &t1, Some(summary("a", "t1", "Renamed", None, false))));
        assert_eq!(index.get(&a, &t1).map(|s| s.title.as_str()), Some("Renamed"));
        assert!(index.apply(&a, &t9, Some(summary("a", "t9", "New", None, true))), "a new dashboard");
        index.apply(&a, &t1, None);
        assert!(!index.contains(&a, &t1));
        assert_eq!(index.threads(&a), vec![ThreadId::new("t2"), t9]);
        index.drop_target(&a);
        assert!(index.threads(&a).is_empty());
    }
}
