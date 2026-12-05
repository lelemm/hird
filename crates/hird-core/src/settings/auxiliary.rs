//! Settings facts and simple controls that are shared by the desktop renderers.

use serde::Serialize;
use hird_protocol::TargetId;

use crate::components::{self, ComponentStatus};
use crate::dialog_view::{Action, Block, DialogView, DialogWidth};
use crate::prefs::SendKey;
use crate::state::AppState;
use crate::update::ReleaseCheck;

use super::preferences::{Choice, ChoiceOption};

pub const CLEAR_CACHE: &str = "Clear cache";
pub const CACHE_NAME: &str = "Thread and transcript cache";
pub const CACHE_CAPTION: &str = "HIRD reads thread lists and transcripts again. Drafts are kept.";
pub const SEND_KEY: &str = "Send key";
pub const DIAGNOSTIC_TARGET: &str = "Diagnostic target";
pub const DIAGNOSTIC_FACT_GAP: f32 = crate::design::space::S;
pub const RELEASES: &str = "Releases";
pub const SOURCE_REPOSITORY: &str = "Source repository";
pub const OPEN_IN_BROWSER: &str = "Open in browser";

pub const TROUBLESHOOT_GUIDANCE: &str = "Describe the problem and how to reproduce it. HIRD sends the filtered symptom and public source excerpts to the selected harness. Review the report before sharing.";
pub const TROUBLESHOOT_GUIDANCE_GAP: f32 = crate::design::space::L;
pub const TROUBLESHOOT_TITLE: &str = "Describe the problem";
pub const TROUBLESHOOT_NAME: &str = "Support diagnosis";
pub const TROUBLESHOOT_ACTION: &str = "Diagnose";
pub struct TroubleshootReportHeader {
    pub id: &'static str,
    pub name: &'static str,
    pub action_anchor: &'static str,
    pub action_label: &'static str,
    pub gap_before: f32,
}

pub const TROUBLESHOOT_REPORT_HEADER: TroubleshootReportHeader = TroubleshootReportHeader {
    id: "developerHandoff", name: "Developer handoff", action_anchor: "settings.flow.troubleshoot.action.copy",
    action_label: "Copy report", gap_before: crate::design::space::L,
};

#[derive(Debug)]
pub struct TroubleshootField {
    pub id: &'static str,
    pub anchor: &'static str,
    pub name: &'static str,
    pub placeholder: &'static str,
    pub lines: u32,
}

pub const TROUBLESHOOT_SYMPTOM: TroubleshootField = TroubleshootField {
    id: "symptom", anchor: "settings.flow.troubleshoot.field.symptom", name: "Symptom", placeholder: "What is happening?", lines: 4,
};
pub const TROUBLESHOOT_REPORT: TroubleshootField = TroubleshootField {
    id: "report", anchor: "settings.flow.troubleshoot.field.report", name: "Report", placeholder: "", lines: 8,
};

pub fn clear_cache_confirmation() -> DialogView {
    let mut dialog = DialogView::new("clearCache", "Clear the cache?", DialogWidth::Confirm);
    dialog.body.push(Block::prose(
        "Thread lists and transcripts are read again from their targets. Drafts are kept.",
    ));
    dialog
        .actions
        .push(Action::primary("confirm", CLEAR_CACHE).explicit(true));
    dialog.actions.push(Action::cancel());
    dialog
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Toggle {
    pub name: &'static str,
    pub caption: &'static str,
    pub on: bool,
    pub disabled: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidView {
    pub tailscale: Toggle,
    pub status: Option<Fact>,
}

pub fn android(state: &AppState) -> AndroidView {
    AndroidView {
        tailscale: Toggle {
            name: "Allow the Android client over Tailscale",
            caption: "Phones signed in to the same Tailscale account can attach to this hub.",
            on: state.hub.tailscale_attach.unwrap_or(false),
            disabled: state
                .hub
                .tailscale_attach
                .is_none()
                .then_some("The hub has not reported this setting."),
        },
        status: state.hub.tailscale_status.clone().map(|value| Fact {
            id: "tailscaleStatus".into(), name: "Hub status".into(), value, detail: None, needs_attention: false,
        }),
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvancedView {
    pub send_key: Choice,
    pub send_key_caption: &'static str,
    pub always: Toggle,
    pub last_error: Option<String>,
    pub diagnostic_target: Option<Choice>,
    pub diagnostics: Vec<Fact>,
}

pub fn advanced(
    state: &AppState,
    send: SendKey,
    remote: bool,
    target: Option<&TargetId>,
) -> AdvancedView {
    let selected = target
        .and_then(|id| state.target(id))
        .or_else(|| state.targets.first());
    let send_options = vec![
        ChoiceOption::new("enter", "Enter"),
        ChoiceOption::new("ctrlEnter", "Ctrl+Enter"),
    ];
    let send_option = &send_options[usize::from(send == SendKey::CtrlEnter)];
    AdvancedView {
        send_key: Choice::new(send_option.id.clone(), send_option.label.clone(), send_options),
        send_key_caption: match send {
            SendKey::Enter => "Shift+Enter starts a new line.",
            SendKey::CtrlEnter => "Enter starts a new line.",
        },
        always: Toggle {
            name: "Start the hub at login and keep it running",
            caption: "When off, the hub exits after the last window closes and its work finishes.",
            on: state.hub.always.unwrap_or(true),
            disabled: remote.then_some("Change this setting on the PC running the hub."),
        },
        last_error: state.hub.last_error.clone(),
        diagnostic_target: selected.map(|row| Choice {
            selected: row.entry.id.to_string(),
            label: row.entry.name.to_string(),
            options: state
                .targets
                .iter()
                .map(|row| ChoiceOption::new(row.entry.id.to_string(), row.entry.name.to_string()))
                .collect(),
        }),
        diagnostics: selected
            .map(|row| {
                super::diagnostics(state, &row.entry.id)
                    .into_iter()
                    .enumerate()
                    .map(|(index, (name, value))| Fact {
                        id: format!("diagnostic.{index}"),
                        name,
                        value,
                        detail: None,
                        needs_attention: false,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fact {
    pub id: String,
    pub name: String,
    pub value: String,
    pub detail: Option<String>,
    pub needs_attention: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutView {
    pub application: [Fact; 2],
    pub components: Vec<Fact>,
}

pub fn about(
    state: &AppState,
    build: &str,
    check: &ReleaseCheck,
    release_status: Option<String>,
) -> AboutView {
    let (version, _) = build.split_once('+').unwrap_or((build, ""));
    let rows = components::components(state, build)
        .into_iter()
        .chain([components::release(check, build)]);
    let components = rows
        .enumerate()
        .map(|(i, item)| {
            let release = item.name == "HIRD (latest release)";
            let (mut detail, needs_attention) = match item.status {
                ComponentStatus::Current => ("Up to date".into(), false),
                ComponentStatus::Unknown(reason) => (reason, false),
                ComponentStatus::Outdated(reason) => (reason, true),
            };
            if release && let Some(status) = &release_status {
                detail = format!("{detail} · {status}");
            }
            Fact {
                id: format!("component.{i}"),
                name: item.name,
                value: item.build.unwrap_or_else(|| "—".into()),
                detail: Some(detail),
                needs_attention,
            }
        })
        .collect();
    AboutView {
        application: [
            Fact { id: "applicationVersion".into(), name: "Version".into(), value: version.into(),
                detail: None, needs_attention: false },
            Fact { id: "applicationBuild".into(), name: "Build".into(), value: build.into(),
                detail: None, needs_attention: false },
        ],
        components,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_preserves_reported_status_and_gates_unknown_support() {
        let mut state = AppState::default();
        assert!(android(&state).tailscale.disabled.is_some());
        state.hub.tailscale_attach = Some(false);
        assert!(!android(&state).tailscale.on);
        state.hub.tailscale_attach = Some(true);
        state.hub.tailscale_status = Some("Listening".into());
        let view = android(&state);
        assert!(view.tailscale.on);
        assert_eq!(view.status.as_ref().map(|status| status.value.as_str()), Some("Listening"));
    }
}
