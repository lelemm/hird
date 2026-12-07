//! Plan review state shared by the desktop and native renderers.
use crate::{app::HirdApp, file_pane::TabKind};
use hird_core::{ThreadKey, attachments::DraftRef};
use hird_protocol::{ItemBody, RequestState};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default, Debug)]
pub(crate) struct Plans {
    threads: HashMap<ThreadKey, Pane>,
    foreground: Option<ThreadKey>,
}

#[derive(Default, Debug)]
struct Pane {
    revision: Option<u32>,
    observed: Option<u32>,
    seen: u32,
    feedback: Option<u32>,
    raw: bool,
    diff: bool,
    base: Option<u32>,
    job: Option<hird_code::Job<hird_code::DiffResult>>,
    comparison: Option<(u32, u32)>,
    patch: Option<String>,
    question: Option<hird_protocol::RequestId>,
    selection: crate::seltext::TextSel,
}

fn latest(app: &HirdApp, k: &ThreadKey) -> Option<u32> {
    Some(app.client.plans.get(k)?.revisions.last()?.revision)
}

fn writable(app: &HirdApp, k: &ThreadKey) -> bool {
    app.client.plan_supported(k)
        && app.client.state.may_act(k)
        && app.client.state.hub.attached
        && !app.client.state.hub.reconnecting
        && app
            .client
            .state
            .target(&k.target)
            .is_some_and(|t| t.connected())
}

fn can_decide(app: &HirdApp, k: &ThreadKey, revision: u32) -> bool {
    let Some(plan) = app.client.plans.get(k).and_then(|p| p.revisions.last()) else {
        return false;
    };
    writable(app, k) && plan.revision == revision && plan.status == "proposed"
        && app.client.state.transcripts.get(k).is_some_and(|t| {
            (plan.request_id.is_some() || t.active_turn.is_none()) && !t.items().iter().any(|item|
                matches!(&item.body, ItemBody::Request(r) if r.state == RequestState::Pending && Some(&r.request_id) != plan.request_id.as_ref()))
        })
}

pub(crate) fn draft_composer(app: &HirdApp, id: u64) -> Value {
    let enabled = app.client.state.new_threads.iter().any(|d| d.id == id && d.plan_mode);
    let available = enabled || app.client.draft_plan_supported(id);
    json!({
        "available": available, "enabled": enabled, "awaiting": false, "nextTurn": true,
        "canToggle": available && app.client.draft_start(id).is_none(),
    })
}

pub(crate) fn composer(app: &HirdApp, k: &ThreadKey) -> Value {
    let p = app.ui.planning.threads.get(k);
    let list = app.client.plans.get(k);
    let last = latest(app, k);
    json!({"available":app.client.plan_supported(k), "canToggle":writable(app,k), "awaiting":list.and_then(|l|l.revisions.last()).is_some_and(|r|r.status=="proposed"),
        "enabled":list.and_then(|l|l.enabled), "nextTurn":list.is_some_and(|l|l.next_turn),
        "latest":last, "unread":last.is_some_and(|n|n > p.map_or(0, |p|p.seen)),
        "feedbackRevision":p.and_then(|p|p.feedback)})
}

pub(crate) fn active(app: &HirdApp, k: &ThreadKey) -> bool {
    app.browsers.areas.get(k).is_some_and(|a| {
        !a.chat
            && a.tabs
                .iter()
                .any(|t| t.id == a.active && t.kind == TabKind::Plan)
    })
}

fn select(app: &mut HirdApp, k: &ThreadKey, revision: u32) {
    let Some(list) = app.client.plans.get(k) else {
        return;
    };
    if !list.revisions.iter().any(|r| r.revision == revision) {
        return;
    }
    let base = list
        .revisions
        .iter()
        .rev()
        .find(|r| r.revision < revision)
        .map(|r| r.revision);
    let p = app.ui.planning.threads.entry(k.clone()).or_default();
    if p.revision != Some(revision) {
        p.selection = Default::default();
    }
    p.revision = Some(revision);
    p.seen = p.seen.max(revision);
    if base.zip(p.revision) != p.comparison {
        p.patch = None;
    }
    p.base = base;
    p.diff &= base.is_some();
    app.client.read_plan(k, revision);
    if p.diff
        && let Some(base) = base
    {
        app.client.read_plan(k, base);
    }
}

fn open(app: &mut HirdApp, k: &ThreadKey) {
    let Some(n) = latest(app, k) else { return };
    let id = app
        .browsers
        .areas
        .get(k)
        .and_then(|a| a.tabs.iter().find(|t| t.kind == TabKind::Plan))
        .map(|t| t.id);
    if let Some(id) = id {
        app.browsers.select(k, id);
    } else {
        let id = app.browsers.insert(k);
        let tab = app.browsers.tab_mut(k, id).unwrap();
        tab.kind = TabKind::Plan;
        tab.title = "Plan".into();
    }
    select(app, k, n);
}

pub(crate) fn upkeep(app: &mut HirdApp, visible: bool) {
    let selected = app.client.state.selected_thread().cloned();
    let foreground = selected.clone().filter(|_| visible && !app.ui.settings);
    let continuous = foreground.is_some() && foreground == app.ui.planning.foreground;
    app.ui.planning.foreground = foreground;
    let Some(k) = selected else { return };
    let Some(list) = app.client.plans.get(&k) else {
        return;
    };
    let n = list.revisions.last().map_or(0, |r| r.revision);
    let question = app.client.state.transcripts.get(&k).and_then(|t| {
        t.items().iter().rev().find_map(|item| {
            if let ItemBody::Request(r) = &item.body
                && r.state == RequestState::Pending
                && hird_core::hints::RequestKindWord::of(&r.body).is_question_or_form()
            {
                Some(r.request_id.clone())
            } else {
                None
            }
        })
    });
    let draft = app.client.draft(&DraftRef::Thread(k.clone()));
    let safe = continuous
        && !app.ui.settings
        && !app.client.state.queue_edits.contains_key(&k)
        && question.is_none()
        && draft.is_none_or(|d| d.text.is_empty() && d.attachments.is_empty())
        && !app.ui.textsel.tracks_selection_in(&k);
    let p = app.ui.planning.threads.entry(k.clone()).or_default();
    let new_question = p.question != question && question.is_some();
    p.question = question;
    let new_plan = p.observed.replace(n).is_some_and(|old| n > old);
    if new_question && visible && active(app, &k) && app.browsers.areas[&k].tabs_full_screen() {
        app.browsers.select_chat(&k);
    } else if safe && new_plan {
        open(app, &k);
    }
    if active(app, &k) {
        update_diff(app, &k);
    }
}

fn update_diff(app: &mut HirdApp, k: &ThreadKey) {
    let p = app.ui.planning.threads.entry(k.clone()).or_default();
    let Some((base, rev)) = p.base.zip(p.revision).filter(|_| p.diff) else {
        return;
    };
    if p.comparison != Some((base, rev)) {
        p.job = None;
        p.patch = None;
        let Some(old) = app.client.plan_text.get(&(k.clone(), base)) else {
            return;
        };
        let Some(new) = app.client.plan_text.get(&(k.clone(), rev)) else {
            return;
        };
        p.comparison = Some((base, rev));
        let ctx = app.ctx.clone();
        let input = hird_code::DiffInput {
            path: "plan.md".into(),
            old_path: None,
            old: Some(old.clone()),
            new: Some(new.clone()),
            notice: None,
        };
        match hird_code::spawn_diff(input, move || ctx.request_repaint()) {
            Ok(job) => p.job = Some(job),
            Err(e) => p.patch = Some(e.to_string()),
        }
    }
    if let Some(result) = p.job.as_ref().and_then(|job| job.try_recv().ok()) {
        p.job = None;
        p.patch = Some(match result {
            hird_code::DiffResult::Notice(_) => "The revision is too large to compare.".into(),
            hird_code::DiffResult::Text(d) => {
                let mut out = String::new();
                for row in &d.unified.rows {
                    use hird_code::DiffRow::*;
                    match *row {
                        Line {
                            old: Some(i),
                            new: None,
                        } => {
                            out.push('-');
                            out.push_str(d.old.line_text(i));
                        }
                        Line { old, new: Some(i) } => {
                            out.push(if old.is_some() { ' ' } else { '+' });
                            out.push_str(d.new.line_text(i));
                        }
                        Fold { count, .. } => out.push_str(&format!("… {count} unchanged lines …")),
                        _ => continue,
                    }
                    out.push('\n');
                }
                out
            }
        });
    }
}

pub(crate) fn view(app: &HirdApp, k: &ThreadKey) -> Value {
    let Some(p) = app.ui.planning.threads.get(k) else {
        return Value::Null;
    };
    let Some(n) = p.revision else {
        return Value::Null;
    };
    json!({"revision":n,"revisions":app.client.plans.get(k).map(|l| &l.revisions),
        "markdown":app.client.plan_text.get(&(k.clone(),n)), "raw":p.raw, "diff":p.diff,
        "diffBase":p.base,"diffText":p.patch,"canDecide":can_decide(app,k,n)})
}

pub(crate) fn command(app: &mut HirdApp, k: &ThreadKey, cmd: &str, payload: &Value) {
    let can_toggle = cmd == "planning.toggle" && writable(app, k);
    let p = app.ui.planning.threads.entry(k.clone()).or_default();
    let rev = p.revision;
    let requested = payload["revision"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok());
    match cmd {
        "planning.open" => open(app, k),
        "planning.toggle" if can_toggle => {
            let enabled = app
                .client
                .plans
                .get(k)
                .and_then(|p| p.enabled)
                .unwrap_or(false);
            if enabled {
                // Leaving Plan also leaves the revision-feedback composer, but preserves its
                // draft text so the next message is not accidentally sent as a Plan decision.
                p.feedback = None;
            }
            app.client.set_plan(k, !enabled);
        }
        "planning.cancelChanges" => p.feedback = None,
        "planning.select" => {
            if let Some(n) = requested {
                select(app, k, n)
            }
        }
        "planning.raw" => {
            p.raw = payload["raw"] == true;
            p.diff = false;
        }
        "planning.diff" => {
            p.diff = payload["enabled"] == true && p.base.is_some();
            p.raw = false;
            if p.diff
                && let Some(base) = p.base
            {
                app.client.read_plan(k, base);
            }
        }
        "planning.diffBase" => {
            if let Some(n) = requested.filter(|n| rev.is_some_and(|r| *n < r))
                && app
                    .client
                    .plans
                    .get(k)
                    .is_some_and(|l| l.revisions.iter().any(|r| r.revision == n))
            {
                p.patch = None;
                p.comparison = None;
                p.base = Some(n);
                app.client.read_plan(k, n);
            }
        }
        "planning.implement" | "planning.changes" => {
            if let Some(n) = rev.filter(|r| Some(*r) == requested)
                && can_decide(app, k, n)
            {
                if cmd == "planning.implement" {
                    app.client.decide_plan(k, n, None);
                } else {
                    app.ui.planning.threads.get_mut(k).unwrap().feedback = Some(n);
                    app.browsers.select_chat(k);
                    app.ui.focus_composer = true;
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn feedback_send(app: &mut HirdApp, k: &ThreadKey) -> bool {
    let Some(n) = app.ui.planning.threads.get(k).and_then(|p| p.feedback) else {
        return false;
    };
    if can_decide(app, k, n)
        && let Some(d) = app.client.state.drafts.get(k)
        && !d.text.trim().is_empty()
        && d.attachments.is_empty()
    {
        app.client.decide_plan(k, n, Some(d.text.clone()));
        app.ui.planning.threads.get_mut(k).unwrap().feedback = None;
        app.client.state.drafts.get_mut(k).unwrap().text.clear();
        app.client.draft_changed(&DraftRef::Thread(k.clone()));
    }
    true
}

pub(crate) fn draw(ui: &mut egui::Ui, app: &mut HirdApp, k: &ThreadKey) {
    let Some(list) = app.client.plans.get(k) else {
        ui.spinner();
        return;
    };
    let revisions = list.revisions.clone();
    let Some(p) = app.ui.planning.threads.get(k) else {
        return;
    };
    let Some(n) = p.revision else { return };
    let (raw, diff, base) = (p.raw, p.diff, p.base);
    ui.horizontal_wrapped(|ui| {
        let label =
            |r: &hird_protocol::PlanRevision| format!("v{} · {} · {}", r.revision, r.status, r.at);
        egui::ComboBox::from_id_salt("plan-version")
            .selected_text(
                revisions
                    .iter()
                    .find(|r| r.revision == n)
                    .map(label)
                    .unwrap_or_default(),
            )
            .show_ui(ui, |ui| {
                for r in revisions.iter().rev() {
                    if ui.selectable_label(r.revision == n, label(r)).clicked() {
                        select(app, k, r.revision);
                    }
                }
            });
        if ui.selectable_label(!raw && !diff, "Markdown").clicked() {
            command(app, k, "planning.raw", &json!({"raw":false}));
        }
        if ui.selectable_label(raw, "Raw").clicked() {
            command(app, k, "planning.raw", &json!({"raw":true}));
        }
        if base.is_some() && ui.selectable_label(diff, "Diff").clicked() {
            command(app, k, "planning.diff", &json!({"enabled":true}));
        }
        if diff && let Some(b) = base {
            egui::ComboBox::from_id_salt("plan-base")
                .selected_text(format!("From v{b}"))
                .show_ui(ui, |ui| {
                    for r in revisions.iter().rev().filter(|r| r.revision < n) {
                        if ui
                            .selectable_label(r.revision == b, format!("v{}", r.revision))
                            .clicked()
                        {
                            command(app, k, "planning.diffBase", &json!({"revision":r.revision}));
                        }
                    }
                });
        }
    });
    ui.horizontal_wrapped(|ui| {
        if can_decide(app, k, n) {
            if ui.button("Implement plan").clicked() {
                command(app, k, "planning.implement", &json!({"revision":n}));
            }
            if ui.button("Ask for changes").clicked() {
                command(app, k, "planning.changes", &json!({"revision":n}));
            }
        } else if latest(app, k) != Some(n) && ui.button("View latest").clicked() {
            open(app, k);
        }
    });
    let p = app.ui.planning.threads.get_mut(k).unwrap();
    let text = if diff {
        p.patch.as_deref()
    } else {
        app.client
            .plan_text
            .get(&(k.clone(), n))
            .map(String::as_str)
    };
    let Some(text) = text else {
        ui.spinner();
        return;
    };
    egui::ScrollArea::both()
        .id_salt(("plan", k, n, base, raw, diff))
        .show(ui, |ui| {
            if raw || diff {
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(text.to_owned());
                }
                if diff {
                    ui.add(egui::Label::new(diff_job(text, &app.p)).selectable(true));
                } else {
                    ui.add(
                        egui::Label::new(egui::RichText::new(text).monospace()).selectable(true),
                    );
                }
            } else {
                let parsed = app.md.get(
                    &hird_protocol::ItemId::new(format!("plan:{}:{n}", k.address())),
                    text,
                    true,
                );
                let blocks = parsed.blocks().collect::<Vec<_>>();
                p.selection.begin(k);
                let mut sc = crate::seltext::SelCx {
                    ts: &mut p.selection,
                    unit: hird_core::selection::Unit::new(0, 0),
                };
                crate::markdown::show(ui, &mut sc, &blocks, &app.p, app.p.text, 14.);
                if p.selection.end(ui, ui.clip_rect(), None, |_| vec![]) {
                    ui.ctx().request_repaint();
                }
            }
        });
    if let Some(url) = p.selection.take_opened_link() {
        app.apply(vec![crate::app::Action::OpenUrl(url)]);
    }
}

fn diff_job(text: &str, p: &crate::theme::Palette) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for line in text.split_inclusive('\n') {
        let color = match line.as_bytes().first() {
            Some(b'+') => p.git_added,
            Some(b'-') => p.git_deleted,
            _ => p.text,
        };
        job.append(
            line,
            0.,
            egui::TextFormat {
                font_id: egui::FontId::monospace(14.),
                color,
                ..Default::default()
            },
        );
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_source_keeps_signs_newlines_and_selectable_text() {
        let palette = crate::theme::Palette::DARK;
        let text = " unchanged\n-old\n+new\n";
        let job = diff_job(text, &palette);
        assert_eq!(job.text, text);
        assert_eq!(
            job.sections
                .iter()
                .map(|s| s.format.color)
                .collect::<Vec<_>>(),
            [palette.text, palette.git_deleted, palette.git_added]
        );
    }
}
