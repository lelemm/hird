//! The permission prompt of screen 25: "This agent wants to work with other agents", with the
//! orchestration's budget editable in the same decision. It travels as the protocol's
//! `meshPermission` request and is answered with a `meshPermission` answer; this module turns
//! them into the card's terms.

use hird_protocol::{
    MeshActionKind, MeshBudget, MeshCloneAsk, MeshPermissionAction, MeshPermissionAnswer, MeshPermissionDecision, MeshPermissionRequest,
    RequestBody, RequestResponse,
};

pub const AGENT_TURNS: &str = "Agent turns";
pub const HOURS: &str = "Hours (0 = no limit)";
/// The toggle a request offers (cross-machine-projects).
pub const ALLOW_CLONE: &str = "Allow cloning this project onto other machines";

/// The budget fields of the prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetFields {
    /// Agent-started turns.
    pub agent_turns: u32,
    /// Hours without the user; 0 means no time limit (P351).
    pub hours: u32,
}

/// What the agent asks to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRequest {
    /// One plain line per action ("Start 3 threads — <provider> · <model> on local and devbox").
    pub actions: Vec<String>,
    /// Proposed budget.
    pub budget: BudgetFields,
    /// The toggle [`ALLOW_CLONE`] is offered.
    pub offer_clone: bool,
    /// The clone this prompt asks about (cross-machine-projects).
    pub clone: Option<MeshCloneAsk>,
}

/// What the user chose about a clone, beside Allow / Deny (cross-machine-projects).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloneChoice {
    /// [`ALLOW_CLONE`] is on.
    pub allow_clone: bool,
    /// The machine's projects folder, when the request asked for one.
    pub projects_folder: String,
    /// The clone's folder name, when the request's folder held something else.
    pub folder_name: String,
}

impl CloneChoice {
    /// The choice a request starts with: the toggle off, the folder empty, the folder name the
    /// repository's with `-2` when its folder is taken.
    pub fn initial(r: &PermissionRequest) -> Self {
        let folder_name = r.clone.as_ref().filter(|c| c.conflict.is_some()).map(|c| format!("{}-2", c.folder_name)).unwrap_or_default();
        Self { allow_clone: false, projects_folder: String::new(), folder_name }
    }
}

/// Why Allow cannot be pressed yet, if it cannot: the projects folder or the folder name the
/// request asks for is missing.
pub fn allow_blocked(r: &PermissionRequest, c: &CloneChoice) -> Option<&'static str> {
    let ask = r.clone.as_ref()?;
    if ask.ask_folder && c.projects_folder.trim().is_empty() {
        return Some("Choose the projects folder");
    }
    if ask.ask_folder && let Some(e) = crate::folder_picker::folder_error(&c.projects_folder) {
        return Some(e);
    }
    if ask.conflict.is_some() && !crate::projects::valid_folder_name(c.folder_name.trim()) {
        return Some("Name its folder: one folder, without / or \\");
    }
    None
}

/// One plain line about the clone a request asks about ("Clones App onto gpu into ~/src/app.").
pub fn clone_line(ask: &MeshCloneAsk, c: &CloneChoice) -> String {
    let parent = if ask.ask_folder { c.projects_folder.trim().to_owned() } else { ask.projects_folder.as_ref().map(ToString::to_string).unwrap_or_default() };
    let name = if ask.conflict.is_some() && !c.folder_name.trim().is_empty() { c.folder_name.trim() } else { ask.folder_name.as_str() };
    if parent.is_empty() {
        format!("Clones {} onto {} into its projects folder, as {name}.", ask.project, ask.target_name)
    } else {
        format!("Clones {} onto {} into {}.", ask.project, ask.target_name, crate::folder_picker::join(&parent, name))
    }
}

/// The user's decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionDecision {
    /// Allow, with the budget as edited.
    Allow,
    /// Deny.
    Deny,
    /// Allow, and stop asking in this chat.
    AlwaysAllow,
}

fn hours(secs: u64) -> u32 {
    if secs >= MeshBudget::NO_TIME_LIMIT {
        return 0;
    }
    u32::try_from(secs.div_ceil(3600)).unwrap_or(u32::MAX)
}

fn budget_of(b: BudgetFields) -> MeshBudget {
    // Older daemons still read the legacy allowance. Send its maximum wire value.
    let wall_clock_secs = if b.hours == 0 { MeshBudget::NO_TIME_LIMIT } else { u64::from(b.hours) * 3600 };
    MeshBudget { agent_turns: b.agent_turns, threads_spawned: u32::MAX, wall_clock_secs }
}

/// Read a permission request from a request body.
pub fn parse(body: &RequestBody) -> Option<PermissionRequest> {
    let RequestBody::MeshPermission(r) = body else { return None };
    Some(PermissionRequest {
        actions: r.actions.iter().map(|a| a.summary.clone()).collect(),
        budget: BudgetFields { agent_turns: r.budget.agent_turns, hours: hours(r.budget.wall_clock_secs) },
        offer_clone: r.offer_clone,
        clone: r.clone.clone(),
    })
}

/// Build a permission request body (demo data and tests).
pub fn body(actions: &[&str], budget: BudgetFields) -> RequestBody {
    RequestBody::MeshPermission(MeshPermissionRequest {
        actions: actions
            .iter()
            .map(|a| MeshPermissionAction {
                action: if a.starts_with("Message") { MeshActionKind::Message } else { MeshActionKind::StartThreads },
                summary: (*a).to_owned(),
                threads: Vec::new(),
                recipients: Vec::new(),
            })
            .collect(),
        budget: budget_of(budget),
        root: None,
        offer_clone: false,
        clone: None,
    })
}

/// The answer to send.
pub fn response(decision: PermissionDecision, budget: BudgetFields) -> RequestResponse {
    response_with(decision, budget, &CloneChoice::default())
}

/// The answer to send, with the clone choice (cross-machine-projects).
pub fn response_with(decision: PermissionDecision, budget: BudgetFields, c: &CloneChoice) -> RequestResponse {
    let allow = decision != PermissionDecision::Deny;
    let some = |s: &str| (allow && !s.trim().is_empty()).then(|| s.trim().to_owned());
    RequestResponse::MeshPermission(MeshPermissionAnswer {
        decision: if allow { MeshPermissionDecision::Allow } else { MeshPermissionDecision::Deny },
        budget: allow.then(|| budget_of(budget)),
        always_allow: decision == PermissionDecision::AlwaysAllow,
        allow_clone: allow && c.allow_clone,
        projects_folder: some(&c.projects_folder),
        folder_name: some(&c.folder_name),
    })
}

/// "Allowed", "Denied", … for a permission answer.
pub fn summary(answer: &RequestResponse) -> Option<String> {
    let RequestResponse::MeshPermission(a) = answer else { return None };
    Some(match (&a.decision, a.always_allow) {
        (MeshPermissionDecision::Deny, _) => "Denied".to_owned(),
        (_, true) => "Always allowed in this chat".to_owned(),
        _ => "Allowed".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_the_open_union() {
        let b = BudgetFields { agent_turns: 100, hours: 12 };
        let body = body(&["Start 3 threads"], b);
        let wire = serde_json::to_value(&body).unwrap();
        let back: RequestBody = serde_json::from_value(wire).unwrap();
        assert_eq!(parse(&back), Some(PermissionRequest { actions: vec!["Start 3 threads".into()], budget: b, offer_clone: false, clone: None }));
        let r = response(PermissionDecision::Deny, b);
        assert_eq!(summary(&r).as_deref(), Some("Denied"));
    }

    /// P351: hours 0 in the prompt is no time limit, both ways.
    #[test]
    fn zero_hours_is_no_time_limit() {
        let none = BudgetFields { agent_turns: 100, hours: 0 };
        let back: RequestBody = serde_json::from_value(serde_json::to_value(body(&["Start a thread"], none)).unwrap()).unwrap();
        assert_eq!(parse(&back).unwrap().budget, none);
        assert_eq!(budget_of(none).wall_clock_secs, MeshBudget::NO_TIME_LIMIT);
        assert_eq!(budget_of(BudgetFields { agent_turns: 100, hours: 12 }).wall_clock_secs, 12 * 3600);
        assert_eq!(hours(MeshBudget::NO_TIME_LIMIT), 0);
        assert_eq!(hours(MeshBudget::default().wall_clock_secs), 0, "the default budget has no time limit");
        assert_eq!(hours(5400), 2, "a part hour rounds up");
    }

    /// cross-machine-projects: the clone's folder and name are asked for in the same prompt,
    /// and the answer carries them with the toggle.
    #[test]
    fn a_clone_prompt_asks_for_what_it_lacks_and_answers_with_it() {
        let ask = MeshCloneAsk {
            project: "App".into(), target: hird_protocol::TargetId::new("tg_gpu"), target_name: "gpu".into(), folder_name: "app".into(),
            projects_folder: None, ask_folder: true, conflict: None,
        };
        let r = PermissionRequest { actions: vec![], budget: BudgetFields { agent_turns: 100, hours: 0 }, offer_clone: true, clone: Some(ask.clone()) };
        let mut c = CloneChoice::initial(&r);
        assert_eq!(allow_blocked(&r, &c), Some("Choose the projects folder"));
        c.projects_folder = "/home/me/src".into();
        assert_eq!(allow_blocked(&r, &c), None);
        assert_eq!(clone_line(&ask, &c), "Clones App onto gpu into /home/me/src/app.");
        c.allow_clone = true;
        let RequestResponse::MeshPermission(a) = response_with(PermissionDecision::Allow, r.budget, &c) else { unreachable!() };
        assert!(a.allow_clone);
        assert_eq!(a.projects_folder.as_deref(), Some("/home/me/src"));
        assert_eq!(a.folder_name, None);
        // Deny carries nothing else.
        let RequestResponse::MeshPermission(d) = response_with(PermissionDecision::Deny, r.budget, &c) else { unreachable!() };
        assert!(!d.allow_clone && d.projects_folder.is_none());

        // A taken folder: another name, prefilled.
        let taken = MeshCloneAsk { ask_folder: false, projects_folder: Some("/srv".into()), conflict: Some("/srv/app".into()), ..ask };
        let r = PermissionRequest { clone: Some(taken.clone()), ..r };
        let mut c = CloneChoice::initial(&r);
        assert_eq!(c.folder_name, "app-2");
        assert_eq!(clone_line(&taken, &c), "Clones App onto gpu into /srv/app-2.");
        c.folder_name = "a/b".into();
        assert!(allow_blocked(&r, &c).is_some());
    }
}
