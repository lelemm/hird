use super::*;
use std::collections::BTreeMap;
use hird_core::activity::{self, ActivityLine, Block};
use hird_core::diff::{self, FileDiff, LineKind};
use hird_core::agentcall;
use hird_core::attention::AttentionMap;
use hird_core::permission::{self, BudgetFields, PermissionDecision};
use hird_core::requests::{self, CardState};
use hird_core::sending::{self, SendState};
use hird_core::transcript::Transcript;
use hird_core::{public_extension, turns, wake};
use hird_protocol::{
    AgentCallKind, AgentCallOutcome, ApprovalAnswer, InputPart, Item, ItemBody, ItemStatus, MeshPeer, QuestionAnswer,
    QuestionAnswers, RequestBody, RequestItem, RequestResponse, RequestState, TextRole, TurnId,
};

fn inline_identity(action: &mut Value, agent: &agentcall::InlineAgent) {
    let logo = agent.kind.as_deref().and_then(crate::logos::for_kind);
    action["logo"] = json!(logo.map(|(mark, _)| crate::logos::source(mark).0));
    action["logoColor"] = json!(logo.and_then(|(_, ink)| ink).map(|color| {
        format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
    }));
    action["provider"] = json!(agent.provider);
    action["finished"] = json!(agent.finished);
    action["starting"] = json!(agent.starting);
}

fn peer_action(app: &HirdApp, map: &AttentionMap, peer_data: &MeshPeer, gone: bool) -> Value {
    let peer_key = key(app, peer_data.address.as_str());
    let title = hird_core::agentcall::compact_label(peer_data.title.as_deref().unwrap_or(peer_data.address.as_str()));
    let mut action = sidebar_view::action(
        &format!("openPeer:{}", peer_data.address),
        &title,
        peer_key.is_some() && !gone,
    );
    action["machine"] = json!(peer_data.target_name);
    action["suffix"] = json!(agentcall::peer_suffix(peer_data));
    inline_identity(&mut action, &agentcall::InlineAgent::peer(&app.client.state, map, peer_data));
    action
}

fn prose_references(app: &HirdApp, map: &AttentionMap, key: &ThreadKey, blocks: &mut Value) {
    if let Some(object) = blocks.as_object_mut() {
        if let Some(spans) = object.get_mut("spans").and_then(Value::as_array_mut) {
            annotate_spans(app, map, key, spans);
        }
        for field in ["head", "rows"] {
            if let Some(cells) = object.get_mut(field).and_then(Value::as_array_mut) {
                if field == "head" {
                    for cell in cells.iter_mut().filter_map(Value::as_array_mut) {
                        annotate_spans(app, map, key, cell);
                    }
                } else {
                    for row in cells.iter_mut().filter_map(Value::as_array_mut) {
                        for cell in row.iter_mut().filter_map(Value::as_array_mut) {
                            annotate_spans(app, map, key, cell);
                        }
                    }
                }
            }
        }
    } else if let Some(blocks) = blocks.as_array_mut() {
        for block in blocks {
            prose_references(app, map, key, block);
        }
    }
}

fn annotate_spans(app: &HirdApp, map: &AttentionMap, key: &ThreadKey, spans: &mut Vec<Value>) {
    let mut output = Vec::new();
    for span in std::mem::take(spans) {
        let text = string(&span, "text");
        let references = if span["link"].is_null() { agentcall::references(&app.client.state, key, text) } else { vec![] };
        if references.is_empty() {
            output.push(span);
            continue;
        }
        let mut start = 0;
        for (range, pill) in references {
            let Some(peer) = pill.key.as_ref() else { continue };
            if start < range.start {
                let mut part = span.clone();
                part["text"] = json!(&text[start..range.start]);
                output.push(part);
            }
            let mut action = sidebar_view::action(&format!("openReference:{}", peer.address()), &pill.label, true);
            action["machine"] = json!(pill.machine);
            inline_identity(&mut action, &agentcall::InlineAgent::pill(&app.client.state, map, &pill));
            output.push(json!({ "text": &text[range.clone()], "pill": action }));
            start = range.end;
        }
        if start < text.len() {
            let mut part = span.clone();
            part["text"] = json!(&text[start..]);
            output.push(part);
        }
    }
    *spans = output;
}

fn budget_card(app: &HirdApp, key: &ThreadKey, text: &str) -> Value {
    let state = &app.client.state;
    let exhausted = hird_core::agents::root_of(state, key)
        .is_some_and(|root| state.budgets.get(&root).is_some_and(|b| b.exhausted));
    let (title, body) = text.split_once(':').unwrap_or((text, ""));
    let actions = if exhausted {
        vec![
            json!({ "id": "continueBudget", "label": "Continue (+100 turns)", "primary": true, "enabled": true }),
            sidebar_view::action("reviewWorkers", "Review workers", true),
        ]
    } else {
        vec![]
    };
    json!({ "kind": "budget", "title": title, "text": body.trim(),
        "status": (!exhausted).then_some("Continued · the orchestration has a new allowance."),
        "tone": if exhausted { "warning" } else { "muted" }, "actions": actions })
}

fn approval_action_layout(app: &HirdApp, actions: &[Value]) -> Value {
    use hird_core::design::{control, sheet::ButtonVariant, text};
    if actions.is_empty() || app.ctx.cumulative_pass_nr() == 0 { return Value::Null; }
    app.ctx.fonts_mut(|fonts| {
        let mut measure = |label: &str, font| fonts.layout_no_wrap(label.to_owned(), font, egui::Color32::WHITE).size().x;
        let helper = actions.last().filter(|action| action["helper"] == true).map(|action| {
            (measure(string(action, "label"), crate::ux::font(text::CAPTION)) + 2.0 * control::PAD_X_SMALL).ceil()
        });
        let decisions = &actions[..actions.len() - usize::from(helper.is_some())];
        let widths: Vec<_> = decisions.iter().map(|action| {
            let variant = if action["primary"] == true { ButtonVariant::Primary } else { ButtonVariant::Quiet };
            let button = crate::ux::ButtonText { variant, label: string(action, "label"), hint: action["key"].as_str() };
            crate::ux::button_width(&button, &mut measure)
        }).collect();
        let pair = decisions.iter().position(|action| action["key"] == "Enter")
            .zip(decisions.iter().position(|action| action["key"] == "Esc"));
        json!({
            "widths": widths, "helperWidth": helper,
            "plans": hird_core::shell_layout::action_row_breakpoints(&widths, pair, helper).into_iter().map(|(width, plan)| {
                json!({"width":width,"rows":plan.rows,"helperTrailing":plan.helper_trailing})
            }).collect::<Vec<_>>(),
        })
    })
}

fn card(app: &HirdApp, viewing: &ThreadKey, key: &ThreadKey, transcript: &Transcript, item: &Item, request: &RequestItem) -> Value {
    let state = &app.client.state;
    let local = transcript.local_answers.get(&request.request_id);
    let status = requests::card_state(
        request,
        state.may_answer(key),
        state.client_id.as_ref(),
        local.map(|a| a.summary.as_str()),
        &state.target_name(&key.target),
        app.now(),
    );
    if let CardState::Automatic { text, detail } = &status {
        // P342: a quiet line, not a card; it opens to the harness's reason and the input.
        return json!({ "kind": "activity", "icon": "done", "lead": text, "detail": (!detail.is_empty()).then_some(detail),
            "tone": "muted", "disclosureName": "approval", "copyText": text });
    }
    if status == CardState::Dismissed {
        return json!({ "kind": "activity", "icon": "done", "lead": requests::DISMISSED,
            "copyText": requests::DISMISSED, "tone": "muted" });
    }
    let waiting_for_stop = requests::dismissal_waiting_for_stop(request);
    if let Some(dismissal) = transcript.dismissal(request).or(waiting_for_stop.then_some(requests::Dismissal::Sending)) {
        let status = dismissal.status(waiting_for_stop);
        let (status, tone, actions) = if dismissal == requests::Dismissal::Unknown {
            let status = if waiting_for_stop { format!("{status}\n{}", requests::DISMISS_STOP_PENDING) } else { status.to_owned() };
            (status, "warning", vec![sidebar_view::action("checkLatest", requests::UNKNOWN_CHECK, true)])
        } else {
            (status.to_owned(), "muted", vec![])
        };
        return json!({ "kind": if matches!(&request.body, RequestBody::Form(_)) { "form" } else { "question" },
            "title": if matches!(&request.body, RequestBody::Form(_)) { "Form" } else { requests::QUESTION_TITLE },
            "pending": true, "actionable": false, "status": status, "tone": tone, "actions": actions,
            "requestLocation": { "target":key.target, "threadId":key.thread, "requestId":request.request_id } });
    }
    let pending = matches!(status, CardState::Pending { actionable: true });
    let is_pending = matches!(status, CardState::Pending { .. });
    let status_icon = match status {
        CardState::Pending { .. } | CardState::Submitted { .. } => "waiting",
        CardState::Confirmed { .. } => "done",
        CardState::Expired => "clock",
        CardState::OutcomeUnknown => "question",
        _ => "info",
    };
    let mut approval = Value::Null;
    let place = hird_core::copies::answered_where(state, key, request, viewing);
    let (label, tone) = match &status {
        CardState::Pending { actionable: true } => ("Waiting for you".to_owned(), "warning"),
        CardState::Pending { actionable: false } => (
            "Waiting for an answer in the other program".to_owned(),
            "muted",
        ),
        CardState::Submitted { summary } => (format!("Submitted\nYou chose: {summary}\nSent · waiting for the agent to confirm"), "muted"),
        CardState::Confirmed { summary, when } => (
            when.as_deref().map_or_else(|| format!("Confirmed\nAnswered by you · {summary}"), |w| format!("Confirmed\nAnswered by you · {summary} · {w}")),
            "success",
        ),
        CardState::ResolvedElsewhere { text } => (text.clone(), "muted"),
        CardState::Dismissed => unreachable!("Dismissed requests are activity lines"),
        CardState::Expired => ("Expired\nNo longer needed · the turn ended before this was answered.".to_owned(), "muted"),
        CardState::OutcomeUnknown => ("Outcome unknown\nHIRD lost contact while sending your answer. It may or may not have arrived. Your answer will not be sent again.".to_owned(), "warning"),
        CardState::Other(s) => (s.clone(), "muted"),
        CardState::Automatic { text, .. } => (text.clone(), "muted"),
    };
    let mut actions = vec![];
    let mut questions = vec![];
    let mut fields = vec![];
    let mut dialog = None;
    let mut generic_answer = false;
    let (kind, title, text) = match &request.body {
        RequestBody::Approval(a) => {
            let mut lines = vec![];
            if is_pending {
                if let Some(command) = &a.command {
                    if let Some(warning) = requests::command_warning(command, a.cwd.as_ref().map(|v| v.as_str()), state.project_of(key).map(|p| p.folder.as_str()).filter(|_| pending)) {
                        lines.push(json!({"kind":"warning", "text":warning}));
                    }
                    let fold = requests::approval_command_fold(command).map(|(preview, all, fewer)| {
                        json!({"preview":preview,"all":all,"fewer":fewer})
                    });
                    lines.push(json!({"kind":"command","text":command,"fold":fold,"copy":requests::COMMAND_COPY,
                        "copied":requests::COMMAND_COPIED,"copiedSeconds":requests::COMMAND_COPIED_SECONDS}));
                }
                if let Some(explanation) = &a.command_explanation {
                    lines.push(json!({"kind":"explanation","label":requests::EXPLANATION_LABEL,"text":explanation}));
                }
            }
            if is_pending {
                let explaining = pending && a.command_explanation.is_none() && requests::explanation_input(a).is_some()
                    && state.hub.explanations.main.is_some() && transcript.explanations.get(&request.request_id) != Some(&false);
                for line in requests::approval_lines(a, explaining, requests::started_by_agent(transcript, &item.turn_id)) {
                    lines.push(match line {
                        requests::ApprovalLine::Explaining => json!({"kind":"note","text":requests::EXPLAINING}),
                        requests::ApprovalLine::Change(change) => json!({"kind":"change","text":change}),
                        requests::ApprovalLine::Note(note) => json!({"kind":"note","text":note}),
                        requests::ApprovalLine::Metadata { folder, actor } => json!({"kind":"metadata","folder":folder,"actor":actor}),
                    });
                }
            }
            if pending {
                for (d, key) in a.decisions.iter().zip(requests::decision_keys(&a.decisions)) {
                    actions.push(json!({
                        "id": format!("approval:{}", d.id), "label": d.label, "enabled": true, "detail": d.description,
                        "primary": key == Some("Enter"), "key": key,
                    }));
                }
                if a.command_explanation.is_none() && requests::explanation_input(a).is_some() && state.hub.explanations.main.is_none() {
                    actions.push(json!({"id":"chooseExplanation","label":requests::CHOOSE_EXPLANATION,"enabled":true,"helper":true}));
                }
            } else if is_pending {
                lines.push(json!({"kind":"note","text":requests::WAITING_ELSEWHERE}));
            }
            let (title, icon) = match &status {
                CardState::Pending { .. } => (requests::approval_title(a), Some("terminal")),
                CardState::Submitted { .. } => (requests::SUBMITTED_TITLE, None),
                CardState::Confirmed { .. } => (requests::CONFIRMED_TITLE, Some("check")),
                CardState::Expired => (requests::EXPIRED_TITLE, None),
                CardState::ResolvedElsewhere { .. } => (requests::ELSEWHERE_TITLE, None),
                CardState::OutcomeUnknown => (requests::UNKNOWN_TITLE, Some("question")),
                _ => ("", None),
            };
            if !is_pending {
                let detail = label.strip_prefix(title).unwrap_or(&label).trim_start();
                lines.push(json!({"kind":"note","text":detail}));
            }
            approval = json!({"lines":lines,"title":title,"icon":icon,"place":place,
                "edge": if is_pending { "warning" } else { tone }});
            ("approval", title.to_owned(), String::new())
        }

        RequestBody::Question(q) => {
            let show_options = pending || is_pending && app.ui.platform == hird_core::input::Platform::Android;
            if show_options {
                questions = q.questions.iter().map(|q| json!({
                    "id": q.id, "header": q.header, "text": q.text, "multiSelect": q.multi_select,
                    "allowOther": q.allow_other || q.options.is_empty(), "secret": q.secret,
                    "answerLabel": if q.options.is_empty() { requests::QUESTION_TEXT_PLACEHOLDER } else { requests::QUESTION_OTHER_PLACEHOLDER },
                    "missingAnswer": requests::question_missing_answer(q),
                    "options": q.options.iter().map(|o| json!({ "id": o.label, "label": o.label, "enabled": true,
                        "detail": o.description.as_ref().or(o.preview.as_ref()) })).collect::<Vec<_>>(),
                })).collect();
            }
            if pending {
                actions.push(json!({ "id": "answerQuestions", "label": "Submit answer", "enabled": true, "primary": true }));
            }
            let text = if show_options {
                String::new()
            } else {
                q.questions
                    .iter()
                    .map(|q| q.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            ("question", "Question".to_owned(), text)
        }
        RequestBody::MeshPermission(_) => {
            let prompt = permission::parse(&request.body).expect("mesh permission");
            if pending {
                fields = [
                    ("turns", "Agent-started turns", prompt.budget.agent_turns),
                    ("hours", "Hours without the user (0 = no limit)", prompt.budget.hours),
                ].into_iter().map(|(id, label, value)| json!({ "id": id, "label": label, "value": value, "min": 0, "max": u32::MAX })).collect();
                // The clone's part (cross-machine-projects): the folder it lacks, another
                // name for a taken folder, and the toggle.
                let initial = permission::CloneChoice::initial(&prompt);
                if let Some(ask) = &prompt.clone {
                    if ask.ask_folder {
                        fields.push(json!({ "id": "projectsFolder", "type": "text", "label": format!("Projects folder on {}", ask.target_name), "value": "" }));
                    }
                    if ask.conflict.is_some() {
                        fields.push(json!({ "id": "folderName", "type": "text", "label": "Clone into the folder", "value": initial.folder_name }));
                    }
                }
                if prompt.offer_clone {
                    fields.push(json!({ "id": "allowClone", "type": "toggle", "label": permission::ALLOW_CLONE, "value": false }));
                }
                actions = vec![
                    json!({ "id": "permission:allow", "label": "Allow", "enabled": true, "primary": true }),
                    sidebar_view::action("permission:always", "Always allow", true),
                    json!({ "id": "permission:deny", "label": "Deny", "enabled": true, "key": "Escape" }),
                ];
            }
            (
                "permission",
                "This agent wants to work with other agents".to_owned(),
                if pending {
                    let clone = prompt.clone.as_ref().map(|ask| {
                        let mut line = format!("\n\n{}", permission::clone_line(ask, &permission::CloneChoice::initial(&prompt)));
                        if let Some(conflict) = &ask.conflict {
                            line.push_str(&format!(" {conflict} holds something else: name another folder."));
                        }
                        if ask.ask_folder {
                            line.push_str(&format!(" {0} has no projects folder yet: the one you give becomes {0}'s.", ask.target_name));
                        }
                        line
                    }).unwrap_or_default();
                    format!("It will:\n{}{clone}\n\nWhen a budget runs out, work pauses and asks you. Nothing is cancelled.", prompt.actions.join("\n"))
                } else {
                    prompt.actions.join("\n")
                },
            )
        }
        // A schedule an agent proposes (P627): the whole prompt, with Save schedule, Edit…
        // and Dismiss.
        RequestBody::ScheduleProposal(_) => {
            let view = hird_core::schedules::proposal_view(state, key, &request.body);
            if pending {
                actions = vec![
                    json!({ "id": "proposal:save", "label": hird_core::schedules::SAVE_PROPOSAL, "enabled": true, "primary": true }),
                    sidebar_view::action("proposal:edit", hird_core::schedules::EDIT_PROPOSAL, true),
                    json!({ "id": "proposal:dismiss", "label": hird_core::schedules::DISMISS_PROPOSAL, "enabled": true, "key": "Escape" }),
                ];
            }
            let title = view.as_ref().map_or_else(|| hird_core::schedules::PROPOSED.to_owned(), |v| v.title.clone());
            let text = view.map(|v| {
                let zone = if v.zone.is_empty() { String::new() } else { format!("\nTimes in {}", v.zone) };
                format!("{}\n{} · {} · {}{zone}\n\n{}", v.name, v.place, v.mode, v.runs, v.prompt)
            }).unwrap_or_default();
            ("scheduleProposal", title, text)
        }
        RequestBody::BrowserPermission(b) => {
            if pending {
                actions = vec![
                    json!({ "id": "browser:allow", "label": "Allow", "enabled": true, "primary": true }),
                    json!({ "id": "browser:deny", "label": "Deny", "enabled": true, "key": "Escape" }),
                ];
            }
            ("permission", requests::BROWSER_PERMISSION_TITLE.to_owned(), requests::browser_permission_text(b, &state.target_name(&key.target), pending))
        }
        // An agent of another project asks to update this dashboard (docs/19-dashboards.md).
        RequestBody::DashboardAccess(d) => {
            if pending {
                actions = vec![
                    json!({ "id": "dashboard:allow", "label": "Allow", "enabled": true, "primary": true }),
                    json!({ "id": "dashboard:deny", "label": "Deny", "enabled": true, "key": "Escape" }),
                ];
            }
            ("permission", requests::DASHBOARD_ACCESS_TITLE.to_owned(), requests::dashboard_access_text(d, pending))
        }
        RequestBody::Dialog(d) => {
            let draft = app.ui.dialog_drafts.get(&(key.target.clone(), key.thread.clone(), request.request_id.clone()));
            let mut frame = super::inbox::frame(d, &state.target_name(&key.target), draft, pending);
            super::inbox::files_frame(state, &key.target, &request.request_id, &mut frame);
            dialog = Some(frame);
            if pending {
                actions.push(json!({ "id": "dialogDismiss", "label": "Dismiss", "enabled": true }));
            }
            let text = match &request.state {
                RequestState::Expired => format!("Withdrawn by {}", d.source.name),
                _ => String::new(),
            };
            ("dialog", d.title.clone(), text)
        }
        RequestBody::Form(f) => (
            "form",
            f.source.clone().unwrap_or_else(|| "Form".to_owned()),
            if pending { format!("{}\nThis form must be answered in the harness itself.", f.message) } else { f.message.clone() },
        ),
        RequestBody::Unknown(unknown) => {
            let summary = public_extension::summary(unknown).unwrap_or("This request type needs a newer HIRD.");
            if is_pending && app.ui.platform == hird_core::input::Platform::Android {
                let response_revision = transcript.index_of(&item.id).filter(|_| pending).map(|index| transcript.item_rev(index));
                for action in public_extension::actions(unknown, response_revision) {
                    generic_answer |= matches!(action.operation, Some(public_extension::Operation::Respond(_)));
                    actions.push(action.descriptor());
                }
            }
            let text = if app.ui.platform == hird_core::input::Platform::Android {
                summary.to_owned()
            } else if pending {
                "This request must be answered in the harness itself.".into()
            } else { String::new() };
            ("request", "Agent request".into(), text)
        }
    };
    if request.state == RequestState::Unknown {
        actions.push(sidebar_view::action(
            "checkLatest",
            "Check latest status",
            true,
        ));
    }
    let mut dismissal_confirmation = None;
    if let Some(eligible) = requests::question_dismissible(request).filter(|_| pending) {
        let enabled = eligible && !state.hub.reconnecting;
        let stops = requests::dismissal_stop_turn(request, &item.turn_id);
        if enabled && app.ui.question_dismiss_confirm.as_ref().is_some_and(|(k, id, turn)|
            k == key && id == &request.request_id && turn.as_ref() == stops) {
            dismissal_confirmation = Some(requests::dismissal_confirmation(request));
            let (id, label) = stops.map_or(("confirmQuestionDismissal".to_owned(), requests::DISMISS_QUESTION), |turn|
                (format!("confirmQuestionDismissalAndStop:{turn}"), requests::DISMISS_AND_STOP));
            actions.push(sidebar_view::action(&id, label, true));
            actions.push(sidebar_view::action("cancelQuestionDismissal", "Cancel", true));
        } else {
            actions.push(json!({ "id": "dismissQuestion", "label": requests::DISMISS_QUESTION, "enabled": enabled,
                "detail": (!eligible).then_some(requests::DISMISS_UNAVAILABLE) }));
        }
    }
    // The desktop view already renders body text; keep the warning visible there too.
    let text = if app.ui.platform != hird_core::input::Platform::Android && let Some(confirm) = dismissal_confirmation {
        if text.is_empty() { confirm.to_owned() } else { format!("{text}\n\n{confirm}") }
    } else { text };
    let approval_layout = (!approval.is_null()).then(|| approval_action_layout(app, &actions));
    let label = place
        .map_or_else(|| label.clone(), |place| format!("{label}\n{place}"));
    let answer_elsewhere = (is_pending && !generic_answer && matches!(request.body, RequestBody::Unknown(_)))
        .then_some(public_extension::ANSWER_ELSEWHERE);
    json!({ "pending": is_pending, "actionable": pending, "statusIcon": status_icon, "canAnswerHere": generic_answer, "answerElsewhere": answer_elsewhere, "approval": approval, "approvalLayout": approval_layout, "requestId": request.request_id, "requestLocation": (request.state == RequestState::Pending).then(|| json!({ "target":key.target,"threadId":key.thread,"requestId":request.request_id })), "kind": kind, "title": title, "text": text, "tone": tone, "status": label,
        "actions": actions, "questions": questions, "fields": fields, "dialog": dialog, "dismissalConfirmation": dismissal_confirmation })
}

fn render(app: &HirdApp, map: &AttentionMap, key: &ThreadKey, transcript: &Transcript, item: &Item, markdown: &mut super::markdown_view::MarkdownView, task: bool) -> Option<Value> {
    let mut row = match &item.body {
        ItemBody::UserMessage(message) => {
            let mut parts = vec![];
            let mut attachments = vec![];
            for (index, part) in message.parts.iter().enumerate() {
                match part {
                    InputPart::Text(t) => parts.push(json!({
                        "kind": match t.role { Some(TextRole::Pasted) => "pasted", Some(TextRole::Command) => "command",
                            Some(TextRole::Context) => "detail", _ => "markdown" },
                        "text": t.text, "label": t.label,
                        "disclosure": (t.role == Some(TextRole::Pasted)).then(|| json!({
                            "closed": hird_core::message::pasted_label(hird_core::message::line_count(&t.text)),
                            "open": hird_core::message::HIDE_PASTED,
                        })),
                    })),
                    InputPart::Image(image) => attachments.push(json!({ "label": image.name.as_deref().unwrap_or(image.upload_id.as_str()),
                        "image": true, "missing": transcript.missing_uploads.contains(&image.upload_id),
                        "action": (!transcript.missing_uploads.contains(&image.upload_id)).then(|| sidebar_view::action(
                            &format!("openAttachment:{index}"), "Open image", true)) })),
                    InputPart::File(file) => attachments.push(json!({ "label": file.name.as_deref().unwrap_or(file.upload_id.as_str()),
                        "missing": transcript.missing_uploads.contains(&file.upload_id) })),
                    _ => {}
                }
            }
            let mut row = json!({ "kind": "user", "title": "You", "parts": parts, "attachments": attachments });
            let context_count = hird_core::message::context(message).len();
            if context_count > 0 {
                row["contextOnly"] = json!(hird_core::message::context_only(message));
                row["contextDisclosure"] = json!({
                    "closed": hird_core::message::context_label(context_count),
                    "open": hird_core::message::HIDE_CONTEXT,
                });
            }
            if let Some(p) = transcript.pending_of(&item.id) {
                let (status, actions) = match &p.state {
                    SendState::Sending => ("Sending…", vec![]),
                    SendState::Sent => ("", vec![]),
                    SendState::Failed(reason) => (
                        reason.as_str(),
                        vec![
                            sidebar_view::action("editSend", "Edit", true),
                            sidebar_view::action("retrySend", "Retry", true),
                        ],
                    ),
                    SendState::Unknown => (
                        "Send outcome unknown",
                        vec![
                            sidebar_view::action("editSend", "Edit", true),
                            sidebar_view::action("dismissSend", "Dismiss", true),
                        ],
                    ),
                };
                row["status"] = json!(status);
                row["actions"] = json!(actions);
            }
            row
        }
        ItemBody::AgentMessage(a) => {
            json!({ "kind": "agent", "text": a.text, "streaming": item.status == ItemStatus::InProgress })
        }
        ItemBody::Reasoning(_) => {
            // A thought is its words after the brain mark: no title, nothing to open
            // (thoughts-split-groups). One with nothing to read is no row.
            activity::line_of(&app.client.state, map, key, 0, item)?;
            let thought = activity::thought_text(item)?;
            json!({ "kind": "activity", "thought": true, "icon": "brain", "message": thought, "copyText": thought })
        }
        ItemBody::ToolCall(t) if t.workflow.is_some() && hird_core::workflow::card(&app.client.state, key, item).is_some() => {
            let card = t.workflow.as_ref().expect("workflow");
            let confirming = app.ui.workflow_stop_confirm.as_ref()
                .is_some_and(|(thread, id)| thread == key && id == &item.id);
            let can_stop = hird_core::workflow::can_stop(&app.client.state, key, &item.id);
            let actions = match (can_stop, confirming) {
                (true, true) => vec![
                    sidebar_view::action("stopWorkflow", "Stop workflow", true),
                    sidebar_view::action("cancelWorkflowStop", "Cancel", true),
                ],
                (true, false) => vec![sidebar_view::action("confirmWorkflowStop", "Stop workflow", true)],
                _ => vec![],
            };
            let phases: Vec<_> = card.phases.iter().map(|phase| json!({
                "label": phase.label,
                "agents": phase.agents.iter().map(|agent| json!({
                    "label": agent.label,
                    "summary": hird_core::workflow::agent_summary(&agent.state, agent.duration_ms),
                })).collect::<Vec<_>>(),
            })).collect();
            json!({ "kind": "workflow", "title": card.name, "text": card.description,
                "workflowState": hird_core::workflow::label(&card.state),
                "phases": phases, "result": card.result,
                "status": (can_stop && confirming).then_some("Stop this workflow and its running agents?"),
                "actions": actions,
            })
        }
        ItemBody::ToolCall(t) if t.agent_call.is_some() => {
            let call = t.agent_call.as_ref().expect("agent call");
            let line = agentcall::line(&app.client.state, map, key, Some(transcript), item, call);
            let detail = agentcall::detail(Some(transcript), t, call);
            let failed = item.status == ItemStatus::Failed || call.outcome == Some(AgentCallOutcome::Failed);
            let icon = if failed { Some("failed") } else { match (&call.kind, &call.outcome) {
                (AgentCallKind::Message, Some(AgentCallOutcome::Resumed)) | (AgentCallKind::Resume, _) => Some("refresh"),
                (AgentCallKind::Message, _) => Some("mesh-out"),
                (AgentCallKind::Spawn, _) => Some("fork"),
                (AgentCallKind::Wait, Some(AgentCallOutcome::Returned)) if item.status != ItemStatus::InProgress => Some("mesh-in"),
                (AgentCallKind::Wait, _) => Some("waiting"),
                _ => None,
            }};
            let pills: Vec<_> = line.pills.iter().enumerate().map(|(index, pill)| {
                let mut action = sidebar_view::action(&format!("openCall:{index}"), &pill.label, pill.key.is_some());
                action["machine"] = json!(pill.machine);
                action["anchor"] = json!(format!("transcript.row.{}.agent.{index}", item.id));
                action["detailAnchor"] = json!(format!("transcript.agent.{}.call.{index}", item.id));
                inline_identity(&mut action, &agentcall::InlineAgent::pill(&app.client.state, map, pill));
                action
            }).collect();
            let tail = line.meta.iter().chain(line.status.iter()).cloned().collect::<Vec<_>>().join(" · ");
            let mut parts = Vec::new();
            tool_images(app, key, item, t, &mut parts);
            json!({ "kind": "call", "icon": icon, "lead": line.lead, "after": line.after,
                "preview": line.preview, "tail": tail, "pills": pills, "tone": if failed { "error" } else { "muted" },
                "heading": detail.heading, "message": detail.text, "result": detail.result, "receipt": detail.status,
                "parts": parts, "copyText": line.plain(),
            })
        }
        ItemBody::ToolCall(t) => {
            let line = hird_core::activity::line_of(&app.client.state, map, key, 0, item).expect("tool activity");
            // The open body holds only what the collapsed row does not already say (the same
            // rules as the egui renderer): the command when it is more than the title, the
            // working directory when it is not the thread's, output that is not an echo.
            let mut parts = Vec::new();
            if let Some(command) = activity::command_detail(t) {
                parts.push(json!({ "kind": "command", "text": command }));
            }
            if let Some(output) = activity::tool_output_detail(t) {
                let kind = if t.output_format == Some(hird_protocol::ToolOutputFormat::Markdown) { "markdown" } else { "code" };
                parts.push(json!({ "kind": kind, "text": activity::strip_ansi(output) }));
            }
            tool_output_details(t, item.status == ItemStatus::Failed, &mut parts);
            tool_images(app, key, item, t, &mut parts);
            let thread_cwd = app.client.state.summary(key).map(|s| s.cwd.as_str());
            json!({
                "kind": "tool", "icon": line.failed.then_some("failed").or(line.in_progress.then_some("running")),
                "lead": hird_core::message::one_line(&line.text),
                "tone": if line.failed { "error" } else { "muted" },
                "parts": parts,
                "receipt": activity::cwd_detail(t, thread_cwd), "copyText": line.text,
            })
        }
        ItemBody::ProposedPlan(p) => json!({
            "kind": "activity", "lead": format!("Plan v{} ready",p.revision),
        }),
        ItemBody::Plan(p) => {
            let line = hird_core::activity::line_of(&app.client.state, map, key, 0, item)?;
            let detail = p.explanation.iter().map(String::as_str).map(str::to_owned)
                .chain(p.steps.iter().map(|s| format!("{} {}", if s.state == hird_protocol::PlanStepState::Completed { "✓" } else { "○" }, s.text)))
                .collect::<Vec<_>>().join("\n");
            json!({ "kind": "activity", "lead": line.text, "detail": detail,
                "disclosureName": "plan", "copyText": line.text })
        }
        ItemBody::Request(r) => card(app, key, key, transcript, item, r),
        ItemBody::Notice(n) if n.notice_kind != hird_protocol::NoticeKind::BudgetExhausted => {
            let line = hird_core::activity::line_of(&app.client.state, map, key, 0, item)?;
            let icon = match line.mark {
                hird_core::activity::LineMark::Interrupted => "stop",
                _ if line.failed => "error",
                _ if matches!(n.notice_kind, hird_protocol::NoticeKind::Warning | hird_protocol::NoticeKind::RateLimit) => "warning",
                _ => "info",
            };
            json!({ "kind": "activity", "icon": icon, "lead": line.text, "detail": activity::notice_detail(n),
                "tone": if line.failed { "error" } else { "muted" },
                "disclosureName": "notice", "copyText": line.text })
        }
        ItemBody::Notice(n) => budget_card(app, key, &n.text),
        // A project being cloned onto another machine for a worker (cross-machine-projects).
        ItemBody::MeshClone(c) => {
            let tone = match c.phase {
                hird_protocol::MeshClonePhase::Failed | hird_protocol::MeshClonePhase::Cancelled => "error",
                hird_protocol::MeshClonePhase::Uncertain | hird_protocol::MeshClonePhase::Asking => "warning",
                _ => "muted",
            };
            let progress = match (c.sent, c.total) {
                #[allow(clippy::cast_precision_loss, reason = "a progress fraction")]
                (Some(sent), Some(total)) if total > 0 => json!(sent as f64 / total as f64),
                _ => Value::Null,
            };
            let actions = if c.cancellable { vec![json!({ "id": "clone:cancel", "label": "Cancel", "enabled": true })] } else { Vec::new() };
            json!({ "kind": "activity", "icon": if tone == "error" { "error" } else { "fork" }, "lead": format!("{} on {}", c.project, c.target_name),
                "detail": c.text, "tone": tone, "progress": progress, "actions": actions, "copyText": c.text })
        }
        ItemBody::Unknown(unknown) if app.ui.platform == hird_core::input::Platform::Android => {
            let kind = unknown.tag("kind");
            let summary = public_extension::summary(unknown).map_or_else(|| format!("{kind} needs a newer HIRD."), str::to_owned);
            let actions: Vec<_> = public_extension::actions(unknown, None).iter().map(public_extension::Action::descriptor).collect();
            json!({ "kind": "unknownItem", "fallback": { "summary": summary, "state": item.status.as_str() }, "actions": actions })
        }
        ItemBody::Handoff(h) => {
            let source = ThreadKey::new(key.target.clone(), h.forked_from.clone());
            let title = app.client.state.summary(&source).map_or(h.forked_from.as_str(), |s| s.title.as_str());
            json!({ "kind": "handoff", "text": h.transcript, "divider": format!("Inherited from {title} · read-only above this line") })
        }
        ItemBody::MeshSent(m) => {
            use hird_protocol::{ReceiptReason, ReceiptStatus};
            let gone = m.receipt.status == ReceiptStatus::Failed
                && matches!(m.receipt.reason, Some(ReceiptReason::ThreadDeleted | ReceiptReason::UnknownAddress));
            let mut receipt = hird_core::header::receipt_text(&m.receipt.status, m.receipt.reason.as_ref(), m.receipt.detail.as_deref(), m.to.target_name.as_deref().unwrap_or("the target"));
            if m.receipt.status == ReceiptStatus::Delivered && m.receipt.detail.is_none()
                && let Some(ago) = hird_core::time::ago(app.now(), &m.message.sent_at) {
                receipt.push_str(&format!(" · {ago}"));
            }
            json!({ "kind": "call", "icon": if m.receipt.status == ReceiptStatus::Failed { "failed" } else { "mesh-out" },
                "heading": "To", "message": m.message.text, "copyText": m.message.text,
                "preview": hird_core::message::one_line(&m.message.text), "pills": [peer_action(app, map, &m.to, gone)],
                "tail": receipt, "receipt": receipt, "tone": if m.receipt.status == ReceiptStatus::Failed { "error" } else { "muted" } })
        }
        ItemBody::MeshReceived(m) => {
            if task {
                let mut peer = peer_action(app, map, &m.from, false);
                peer["headingPrefix"] = json!(requests::WORKER_FROM);
                peer["anchor"] = json!(format!("transcript.agent.{}.from", item.id));
                json!({ "kind": "task", "text": m.message.text, "taskPeer": peer })
            } else {
                json!({ "kind": "call", "icon": "mesh-in", "heading": "From", "message": m.message.text, "copyText": m.message.text,
                    "receipt": hird_core::time::ago(app.now(), &m.message.sent_at).map(|ago| format!("Sent {ago}")),
                    "preview": hird_core::message::one_line(&m.message.text), "pills": [peer_action(app, map, &m.from, false)] })
            }
        }
        ItemBody::MeshSpawn(m) => json!({ "kind": "call", "icon": "fork", "lead": "Started", "heading": "Workers",
            "pills": m.threads.iter().map(|t| {
                let mut pill = peer_action(app, map, &t.peer, false);
                let agent = app.client.state.key_of(&t.peer.address).and_then(|k| hird_core::agents::row_for(&app.client.state, map, &k, 0));
                pill["detail"] = json!([t.peer.provider.as_deref(), t.peer.model.as_ref().map(|m| m.as_str()),
                    agent.as_ref().map(|r| r.activity.as_str()), t.error.as_deref()].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "));
                pill
            }).collect::<Vec<_>>() }),
        ItemBody::MeshWait(m) => json!({ "kind": "call", "icon": "waiting", "lead": "Waiting for",
            "heading": if m.for_messages { "Ends on any message, or when these finish" } else { "Waiting for" },
            "pills": m.targets.iter().map(|t| peer_action(app, map, &t.peer, false)).collect::<Vec<_>>() }),
        _ => json!({ "kind": "activity", "lead": item.kind() }),
    };
    let complete = item.status != ItemStatus::InProgress;
    if let Some(parts) = row["parts"].as_array_mut() {
        for (index, part) in parts.iter_mut().enumerate() {
            let text = string(part, "text");
            let kind = string(part, "kind");
            let fenced = text.trim_start().starts_with("```")
                || text.trim_start().starts_with("~~~");
            if kind == "markdown" || kind == "pasted" && fenced {
                let mut blocks = markdown.blocks(&item.id, &format!("part{index}"), text, kind == "markdown", complete);
                if text.contains("hird-") {
                    prose_references(app, map, key, &mut blocks);
                }
                part["blocks"] = blocks;
            }
        }
    }
    let fields: &[&str] = match string(&row, "kind") {
        "agent" | "task" | "handoff" => &["text"],
        "activity" => &["message"],
        "call" => &["message", "result"],
        _ => &[],
    };
    for &field in fields {
        if let Some(text) = row[field].as_str() {
            let mut blocks = markdown.blocks(&item.id, field, text, false, complete);
            if text.contains("hird-") {
                prose_references(app, map, key, &mut blocks);
            }
            row[format!("{field}Blocks")] = blocks;
        }
    }
    row["id"] = json!(row_id(item));
    row["actionId"] = json!(item.id);
    row["itemState"] = json!(match &item.status {
        ItemStatus::InProgress => "In progress",
        ItemStatus::Completed => "Completed",
        ItemStatus::Failed => "Failed",
        ItemStatus::Declined => "Declined",
        ItemStatus::Unknown(state) => state.as_str(),
    });
    if let Some(source) = hird_core::message::source_details(&app.client.state, key, item) {
        row["sentFrom"] = json!(source.expanded);
    }
    if matches!(string(&row, "kind"), "user" | "task" | "agent") {
        row["stamp"] = json!(crate::messages::item_time(item).map(|at| hird_core::time::message_time(app.now(), at, app.zone)));
    }
    Some(row)
}

fn row_id(item: &Item) -> ItemId {
    if let ItemBody::UserMessage(message) = &item.body
        && let Some(op) = &message.op_id
    {
        return sending::echo_id(op);
    }
    item.id.clone()
}

fn tool_output_details(tool: &hird_protocol::ToolCallItem, failed: bool, parts: &mut Vec<Value>) {
    if let Some(text) = activity::raw_truncation(tool) {
        parts.push(json!({ "kind": "text", "text": text, "tone": "muted" }));
    }
    // Failure is the item's status (`hirdd` decides it per harness); the exit code only
    // decorates it.
    if let Some(exit) = tool.exit_code {
        let (text, tone) = match (failed, exit) {
            (false, _) => ("Success".to_owned(), "success"),
            (true, 0) => ("Failed".to_owned(), "error"),
            (true, exit) => (format!("Failed (exit {exit})"), "error"),
        };
        parts.push(json!({ "kind": "text", "text": text, "tone": tone }));
    }
}

fn raw_tool_view(app: &HirdApp, key: &ThreadKey, item: &Item) -> Option<Value> {
    let ItemBody::ToolCall(tool) = &item.body else { return None };
    if !activity::has_raw_tool_payload(tool) { return None; }
    let open = app.ui.expansion.raw.contains(&(key.clone(), item.id.clone()));
    let parts = open.then(|| {
        let input = tool.input.as_ref().and_then(|value| serde_json::to_string_pretty(value).ok());
        [(activity::RAW_INPUT, input.as_deref().unwrap_or("")), (activity::RAW_OUTPUT, tool.output.as_str())]
            .into_iter().filter(|(_, text)| !text.is_empty())
            .map(|(label, text)| json!({ "label": label, "text": text }))
            .collect::<Vec<_>>()
    });
    Some(json!({
        "scope": activity::RAW_MENU, "id": activity::RAW_ACTION, "itemId": item.id, "open": open, "parts": parts,
        "truncation": open.then(|| activity::raw_truncation(tool)).flatten(),
        "menu": [sidebar_view::action(activity::RAW_ACTION, if open { activity::HIDE_RAW } else { activity::SHOW_RAW }, true)],
    }))
}

fn tool_images(app: &HirdApp, key: &ThreadKey, item: &Item, tool: &hird_protocol::ToolCallItem, parts: &mut Vec<Value>) {
    if tool.images.is_empty() {
        return;
    }
    let address = (key.clone(), item.id.clone());
    let expanded = app.ui.expansion.lines.contains(&address) || app.client.state.focus_item.as_ref() == Some(&address);
    for (index, image) in tool.images.iter().enumerate() {
        let source = crate::images::ImageSource::Target(key.target.clone(), image.upload_id.clone());
        parts.push(json!({ "kind": "image", "id": format!("image:{index}"), "label": image.name,
            "preview": expanded.then(|| app.images.wire_preview(&source)).flatten(),
            "action": sidebar_view::action(&format!("openImage:{index}"), &image.name, true),
            "request": sidebar_view::action(&format!("previewImage:{index}"), &image.name, true) }));
    }
}

fn render_file(app: &HirdApp, key: &ThreadKey, item: &Item, line: &ActivityLine, id: &str,
    markdown: &mut super::markdown_view::MarkdownView) -> Value {
    let part = line.diff.expect("file activity");
    let (added, removed) = diff::counts(part.added, part.removed);
    let mut row = json!({
        "id": id, "actionId": item.id, "kind": "tool", "lead": line.text,
        "added": added, "removed": removed, "activityOpen": line.expanded, "copyText": line.text,
        "activityToggle": sidebar_view::action(&format!("toggleFile:{}", part.file), "Toggle file diff", true),
        "disclosureName": "file diff",
        "holds": activity::holds(item, line), "stepLabel": activity::step_label("diff", line.expanded),
    });
    if line.expanded && let ItemBody::ToolCall(tool) = &item.body {
        let files = markdown.diffs.get(&item.id, &tool.output);
        if let Some(file) = files.get(part.file) {
            let rest_open = app.ui.expansion.rest.contains(&(key.clone(), item.id.clone(), part.file));
            let (shown, hidden) = diff::fold(file, rest_open);
            let (text, prefix) = diff_excerpt(file, shown);
            let mut parts = vec![json!({ "kind": "diff", "text": text, "blocks": {
                "copyText": file.text, "prefixWidth": prefix,
            } })];
            tool_output_details(tool, item.status == ItemStatus::Failed, &mut parts);
            row["parts"] = json!(parts);
            if hidden > 0 {
                let label = format!("Show the rest ({hidden} more lines)");
                row["restAction"] = sidebar_view::action(&format!("showDiffRest:{}", part.file), &label, true);
            }
        }
    }
    row
}

fn diff_excerpt(file: &FileDiff, shown: usize) -> (String, usize) {
    if file.hunks.is_empty() {
        return ("Renamed without changes.".to_owned(), 0);
    }
    let max_no = file.hunks.iter().flat_map(|h| &h.lines).filter_map(|l| l.old.max(l.new)).max().unwrap_or(1);
    let digits = max_no.to_string().len().max(2);
    let prefix = 2 * (digits + 2);
    let blank = " ".repeat(prefix);
    let mut lines = Vec::new();
    for hunk in &file.hunks[..shown] {
        lines.push(format!("{blank}{}", hunk.header));
        for line in &hunk.lines {
            let old = line.old.map(|n| n.to_string()).unwrap_or_default();
            let new = line.new.map(|n| n.to_string()).unwrap_or_default();
            let sign = match line.kind {
                LineKind::Added => "+",
                LineKind::Removed => "-",
                LineKind::Context => " ",
                LineKind::NoNewline => "",
            };
            lines.push(format!("{old:>digits$}  {new:>digits$}  {sign}{}", line.text));
        }
    }
    (lines.join("\n"), prefix)
}

fn run_row(first: &ItemId, text: &str, failed: bool, open: bool, script: Option<&activity::ScriptGroup>) -> Value {
    if let Some(s) = script {
        // A script group (P752): the shell prompt (a spinner while one runs), muted text, and
        // its failures after it in the failed colour.
        return json!({ "id": format!("~run:{first}"), "actionId": first, "kind": "activity",
            "icon": if s.running { "running" } else { "terminal" }, "tone": "muted",
            "lead": text, "failures": s.failures(), "disclosureName": "script group", "groupOpen": open,
            "copyText": s.plain(), "groupToggle": sidebar_view::action("toggleRun", "Toggle script group", true) });
    }
    json!({ "id": format!("~run:{first}"), "actionId": first, "kind": "activity",
        "icon": failed.then_some("failed"), "tone": if failed { "error" } else { "muted" },
        "lead": text, "disclosureName": "command group", "groupOpen": open, "copyText": text,
        "groupToggle": sidebar_view::action("toggleRun", "Toggle command group", true) })
}

struct Projection<'a> {
    app: &'a HirdApp,
    map: &'a AttentionMap,
    key: &'a ThreadKey,
    transcript: &'a Transcript,
    markdown: &'a mut super::markdown_view::MarkdownView,
    rows: Vec<Value>,
    step_counts: BTreeMap<TurnId, usize>,
    hidden_runs: Vec<(std::ops::RangeInclusive<usize>, String)>,
}

impl Projection<'_> {
    fn push(&mut self, mut row: Value, turn: &TurnId) {
        row["turnId"] = json!(turn);
        self.rows.push(row);
    }

    fn render(&mut self, index: usize, line: Option<&activity::ActivityLine>, run: Option<&str>) {
        let item = &self.transcript.items()[index];
        let mut row = match line.and_then(|line| line.diff) {
            Some(diff) => {
                let id = if diff.file == 0 { item.id.to_string() } else { format!("~file:{}:{}", diff.file, item.id) };
                render_file(self.app, self.key, item, line.expect("file line"), &id, self.markdown)
            }
            None => {
                let Some(mut row) = render(self.app, self.map, self.key, self.transcript, item, self.markdown, line.is_none()) else {
                    return;
                };
                let thread_cwd = self.app.client.state.summary(self.key).map(|s| s.cwd.as_str());
                let held = line.and_then(|line| activity::holds_with_cwd(Some(self.transcript), thread_cwd, item, line));
                // A tool call (an agent call too) opens only when its body says more than its
                // row (D150 strict disclosure): a heading or pills that repeat the row do not count.
                let tool = matches!(item.body, ItemBody::ToolCall(_));
                if let Some(line) = line
                    && !matches!(item.body, ItemBody::Reasoning(_))
                    && matches!(string(&row, "kind"), "activity" | "call" | "tool")
                    && (if tool { held.is_some() } else {
                        row["parts"].as_array().is_some_and(|parts| !parts.is_empty())
                        || row["pills"].as_array().is_some_and(|pills| !pills.is_empty())
                        || ["detail", "message", "result", "receipt", "heading"].iter()
                            .any(|field| row[*field].as_str().is_some_and(|text| !text.is_empty()))
                    })
                {
                    let holds = held.unwrap_or_else(|| activity::GENERIC_HOLDS.to_owned());
                    row["stepLabel"] = json!(activity::step_label(&holds, line.expanded));
                    row["holds"] = json!(holds);
                    row["activityOpen"] = json!(line.expanded);
                    row["activityToggle"] = sidebar_view::action("toggleActivity", "Toggle details", true);
                }
                row
            }
        };
        if line.is_some_and(|line| line.highlighted) {
            row["highlighted"] = json!(true);
        }
        if line.and_then(|line| line.diff).is_none_or(|part| part.file == 0)
            && let Some(raw) = raw_tool_view(self.app, self.key, item)
        {
            row["rawTool"] = raw;
        }
        if let Some(id) = run {
            row["foldRun"] = json!(id);
        }
        self.push(row, &item.turn_id);
    }

    fn block(&mut self, block: Block, open_runs: &mut BTreeMap<ItemId, activity::OpenRun>) {
        let items = self.transcript.items();
        match block {
            Block::Copy { worker, item } => {
                let state = &self.app.client.state;
                let Some(t) = state.transcripts.get(&worker) else { return };
                let Some(i) = t.item(&item) else { return };
                let ItemBody::Request(request) = &i.body else { return };
                let mut row = card(self.app, self.key, &worker, t, i, request);
                let origin = hird_core::copies::origin(state, &worker);
                let (range, _) = origin.link;
                let id = hird_core::copies::copy_id(&worker, &item);
                row["id"] = json!(id);
                row["actionId"] = json!(id);
                let mut peer = sidebar_view::action("openWorker", requests::OPEN_WORKER, true);
                peer["detail"] = json!(requests::OPEN_WORKER_TOOLTIP);
                peer["heading"] = json!(origin.text);
                peer["headingPrefix"] = json!(&origin.text[..range.start]);
                peer["inlineName"] = json!(&origin.text[range.clone()]);
                peer["suffix"] = json!(&origin.text[range.end..]);
                inline_identity(&mut peer, &agentcall::InlineAgent::thread(state, self.map, &worker));
                row["taskPeer"] = peer;
                self.rows.push(row);
            }
            Block::User { index } => match hird_core::shell_block::block(self.transcript, index) {
                Some(command) => {
                    let row = shell_row(self.app, self.map, self.key, self.transcript, index, &command, self.markdown);
                    self.push(row, &items[index].turn_id);
                }
                None => self.render(index, None, None),
            },
            Block::Task { index } | Block::Prose { index }
            | Block::Card { index } | Block::Handoff { index } => self.render(index, None, None),
            Block::Wake { index } => {
                let item = &items[index];
                let mut details = Vec::new();
                let (kind, label, actions) = match wake::row(item, self.app.zone) {
                    Some(wake::Row::Ended { label }) => ("wakeOutcome", label, vec![]),
                    // A schedule's run (P627): the same divider; it opens the schedule.
                    Some(wake::Row::ScheduleRun { label, schedule, details: lines }) => {
                        let key = hird_core::schedules::ScheduleKey { target: self.key.target.clone(), id: schedule };
                        let actions = hird_core::schedules::find(&self.app.client.state, &key)
                            .map(|_| sidebar_view::action("openSchedule", "Open the schedule", true))
                            .into_iter().collect::<Vec<_>>();
                        // What started a forge run, shown under the divider (P627).
                        details = lines;
                        ("wakeDelivery", label, actions)
                    }
                    Some(wake::Row::Delivery { label, .. }) => {
                        let actions = wake::destination(&self.app.client.state, self.key, item)
                            .map(|_| sidebar_view::action("openWakeSchedule", wake::OPEN_SCHEDULE_HELP, true))
                            .into_iter().collect::<Vec<_>>();
                        ("wakeDelivery", label, actions)
                    }
                    None => return,
                };
                let mut row = json!({ "id": item.id, "kind": kind, "title": label, "actions": actions });
                if !details.is_empty() {
                    row["details"] = json!(details);
                }
                self.push(row, &item.turn_id);
            }
            Block::Compaction { index, summary } => {
                let item = &items[index];
                let Some((label, at, complete)) = activity::compaction(item) else { return };
                let label = at.map_or_else(|| label.to_owned(), |at| format!(
                    "{label} · {}", hird_core::time::message_time(self.app.now(), at, self.app.zone)));
                self.push(json!({ "id": item.id, "kind": "compaction", "divider": label, "complete": complete }), &item.turn_id);
                if let Some(summary) = summary {
                    let tail = self.rows.len();
                    self.render(index, Some(&summary), None);
                    if self.rows.len() > tail {
                        let row = self.rows.last_mut().expect("the compaction summary was added");
                        row["id"] = json!(format!("~compaction-summary:{}", item.id));
                        row["actionId"] = json!(item.id);
                    }
                }
            }
            Block::Run { lines } => {
                let mut open_run: Option<(String, usize)> = None;
                for line in lines {
                    let item = &items[line.index];
                    if let Some((text, failed, last, script)) = open_runs.remove(&line.id) {
                        let row = run_row(&line.id, &text, failed, true, script.as_ref());
                        open_run = Some((string(&row, "id").to_owned(), last));
                        self.push(row, &item.turn_id);
                    }
                    let run = open_run.as_ref().filter(|(_, last)| line.index <= *last).map(|(id, _)| id.as_str());
                    self.render(line.index, Some(&line), run);
                }
            }
            Block::Folded { first, text, failed, last_index, script, .. } => {
                if let Some(index) = self.transcript.index_of(&first) {
                    let row = run_row(&first, &text, failed, false, script.as_ref());
                    self.hidden_runs.push((index..=last_index, string(&row, "id").to_owned()));
                    self.push(row, &items[index].turn_id);
                }
            }
            Block::Worked { turn, text, failed, error, expanded } => {
                if let Some(first) = items.iter().find(|item| item.turn_id == turn) {
                    let steps = self.step_counts.get(&turn).copied().unwrap_or_default();
                    let text = turns::worked_label(&text, steps);
                    self.push(json!({ "id": format!("~worked:{turn}"), "actionId": first.id, "kind": "worked",
                        "icon": failed.then_some("failed"), "tone": if failed { "error" } else { "muted" }, "lead": text,
                        "groupError": error, "groupOpen": expanded, "disclosureName": "turn work", "copyText": text,
                        "groupToggle": sidebar_view::action("toggleWorked", "Toggle turn work", true) }), &turn);
                }
            }
            Block::TurnChanges { turn, totals, expanded, items } => {
                let (added, removed) = hird_core::diff::counts(totals.added, totals.removed);
                let text = totals.text();
                self.push(json!({ "id": format!("~changes:{turn}"), "actionId": items.first(), "kind": "changes",
                    "lead": text, "added": added, "removed": removed, "copyText": text,
                    "tail": if expanded { "hide all" } else { "show all" },
                    "groupOpen": expanded, "disclosureName": "turn file changes",
                    "groupToggle": sidebar_view::action("toggleTurnChanges", "Toggle turn file changes", true) }), &turn);
            }
        }
    }

    fn anchor(&self, anchor: &hird_core::history::Anchor) -> Option<Value> {
        let id = anchor.item.as_str();
        let visible = |id| self.rows.iter().any(|row| string(row, "id") == id);
        if visible(id) {
            return Some(json!({ "id": id, "offset": anchor.offset }));
        }
        let items = self.transcript.items();
        let index = match id.split_once(':') {
            Some(("~worked", turn)) => items.iter().position(|item| item.turn_id.as_str() == turn),
            Some(("~changes", turn)) => items.iter().rposition(|item| item.turn_id.as_str() == turn),
            Some(("~run", first)) => self.transcript.index_of(&ItemId::from(first)),
            Some(("~file", file)) => file.split_once(':').and_then(|(_, item)| self.transcript.index_of(&ItemId::from(item))),
            _ => self.transcript.index_of(&anchor.item),
        }?;
        let item = &items[index];
        let id = row_id(item);
        if visible(id.as_str()) {
            return Some(json!({ "id": id, "offset": anchor.offset }));
        }
        if let Some((_, id)) = self.hidden_runs.iter().find(|(range, _)| range.contains(&index)) {
            return Some(json!({ "id": id, "offset": 0 }));
        }
        let worked = format!("~worked:{}", item.turn_id);
        visible(worked.as_str()).then(|| json!({ "id": worked, "offset": 0 }))
    }
}

/// A `!command` the user ran (P346): one block, not a bubble — the command in mono, a status
/// badge, the output on a code surface folded to about 12 lines (the client unfolds it in place).
fn shell_row(app: &HirdApp, map: &AttentionMap, key: &ThreadKey, transcript: &Transcript, index: usize,
    command: &hird_core::shell_block::CommandBlock, markdown: &mut super::markdown_view::MarkdownView) -> Value {
    use hird_core::shell_block;
    let item = &transcript.items()[index];
    let fold = shell_block::fold(&command.output, false);
    let state = &app.client.state;
    let stop = command.running && state.may_act(key) && state.summary(key).is_some();
    let mut row = json!({
        "id": row_id(item), "actionId": item.id, "kind": "shell",
        "command": command.command, "cwd": command.cwd, "running": command.running,
        "ok": command.ok(), "badge": command.badge(), "output": command.output,
        "truncated": command.truncated, "copyText": format!("!{}", command.command),
        "stop": stop.then(|| sidebar_view::action("stopShell", "Stop", true)),
    });
    if fold.hidden > 0 {
        row["shown"] = json!(fold.shown);
        row["showAll"] = json!(shell_block::show_all_label(fold.total));
    }
    if let Some(raw) = command.call.as_ref().and_then(|id| transcript.item(id)).and_then(|item| raw_tool_view(app, key, item)) {
        row["rawTool"] = raw;
    }
    // A `!cmd` still being sent keeps its send state (Sending…, a failure with Retry).
    if matches!(item.body, ItemBody::UserMessage(_))
        && let Some(user) = render(app, map, key, transcript, item, markdown, false)
    {
        for field in ["status", "actions", "stamp", "sentFrom", "itemState"] {
            if !user[field].is_null() {
                row[field] = user[field].clone();
            }
        }
    }
    row
}

fn work_focus<'a>(app: &'a HirdApp, key: &ThreadKey) -> Option<&'a ItemId> {
    app.client.state.focus_item.as_ref().filter(|(thread, _)| thread == key).map(|(_, id)| id)
        .or(app.ui.focus_card.as_ref()).or(app.ui.scroll_to.as_ref())
}

pub(super) fn view(app: &HirdApp, map: &AttentionMap, markdown: &mut super::markdown_view::MarkdownView) -> Value {
    let selected = selected_thread(app);
    markdown.select(selected);
    let Some(key) = selected else {
        let state = &app.client.state;
        let empty = if matches!(state.selection, Selection::None)
            && !hird_core::first_run::is_first_run(state)
            && !matches!(state.hub.outcome, hird_core::state::HelloOutcome::WindowOutdated { .. }) {
            let text = crate::shell::empty_workspace(app);
            // the client's Retry for the hub in WSL is in Settings (P423).
            #[cfg(feature = "hub")]
            let text = if app.wsl_update_failed() { format!("{text} Retry in Settings → Advanced → Hub.") } else { text };
            text
        } else {
            String::new()
        };
        return json!({ "emptyText": empty, "rows": [] });
    };
    conversation(app, map, markdown, key, false)
}

pub(super) fn preview(app: &HirdApp, map: &AttentionMap, markdown: &mut super::markdown_view::MarkdownView) -> Value {
    let key = selected_thread(app).and_then(|owner| app.ui.dock_preview.target(owner));
    markdown.select(key);
    let Some(key) = key else { return Value::Null };
    conversation(app, map, markdown, key, true)
}

fn project_timeline(app: &HirdApp, transcript: &hird_core::transcript::Transcript, blocks: &[activity::Block]) -> Value {
    use hird_core::timeline as tl;

    let prompts = tl::entries(transcript, blocks);
    let markers = tl::markers(transcript, &prompts, blocks);
    let stamps: Vec<_> = markers.iter().map(|marker| marker.at.map(|at| hird_core::time::message_time(app.now(), at, app.zone))).collect();
    let android = app.ui.platform == hird_core::input::Platform::Android;
    let entries: Vec<_> = markers.iter().zip(&stamps).map(|(marker, stamp)| {
        let mut entry = json!({ "id": marker.item, "title": marker.title, "stamp": stamp, "boundary": marker.prompt.is_none() });
        if android && let Some(item) = transcript.item(marker.item) {
            entry["rowId"] = json!(row_id(item));
        }
        entry
    }).collect();
    if android {
        // Android owns the viewport and input. Send the full chronological index and the
        // fixed-pitch window spec so scrubbing stays local to the display frame.
        return json!({ "label": tl::LABEL, "entries": entries, "windowPitch": tl::WINDOW_PITCH,
            "pageLabels": { "earlierPrompts": tl::EARLIER_PROMPTS, "laterPrompts": tl::LATER_PROMPTS,
                "earlierMarks": tl::EARLIER_MARKS, "laterMarks": tl::LATER_MARKS } });
    }
    let bounds = app.ui.timeline.native_viewport;
    let height = bounds.filter(|(width, _)| !hird_core::shell_layout::reflow_chat(*width))
        .map_or(0.0, |(_, height)| height - 2.0 * tl::END_INSET);
    let layout = tl::marker_layout(&markers, height);
    let geometry = tl::cells(&layout, height);
    let cells: Vec<_> = geometry.iter().map(|cell| {
        let mut group = vec![json!({ "type": "header", "label": tl::group_title(&markers[cell.prompts.clone()]) })];
        group.extend(cell.prompts.clone().map(|i| json!({
            "id": format!("timeline.prompt.{}", markers[i].item),
            "label": markers[i].title, "trailing": stamps[i]
        })));
        json!({ "first": cell.prompts.start, "end": cell.prompts.end, "top": cell.top, "group": group, "dashFirst": cell.dashes.start, "dashEnd": cell.dashes.end })
    }).collect();
    let dashes: Vec<_> = layout.dashes.iter().map(|dash| {
        let range = dash.first..=dash.last;
        let boundary = range.clone().find(|&i| markers[i].prompt.is_none());
        let has_prompt = range.clone().any(|i| markers[i].prompt.is_some());
        let more = geometry.iter().find(|cell| cell.prompts.contains(&dash.first))
            .map_or(dash.last - dash.first, |cell| cell.prompts.len() - 1);
        let detail = |i: usize| tl::card_detail(stamps[i].as_deref(), more);
        json!({
            "first": dash.first, "end": dash.last + 1, "y": dash.y, "prompt": has_prompt,
            "boundaries": range.filter(|&i| markers[i].prompt.is_none()).collect::<Vec<_>>(),
            "boundaryX": tl::boundary_x(has_prompt),
            "detail": detail(dash.first), "boundaryDetail": boundary.map(detail)
        })
    }).collect();
    let hover = app.ui.timeline.force_hover.and_then(|index| {
        let dash = layout.dashes.get(index)?;
        Some(json!({ "index": index,
            "detail": tl::card_detail(stamps[dash.first].as_deref(), dash.last - dash.first) }))
    });
    json!({ "label": tl::LABEL, "bounds": bounds, "entries": entries, "cells": cells, "dashes": dashes,
        "cursor": app.ui.timeline.force_cursor, "group": app.ui.timeline.force_group, "hover": hover })
}

const HTML_UNAVAILABLE: &str = "Opening isolated HTML requires a WebView with isolated profile support.";
const WAKE_STOP_OFFLINE: &str = "Connect to the target to stop scheduled wakes.";

fn android_html_available(app: &HirdApp) -> bool {
    app.browsers.external.as_ref().is_some_and(|host| host.isolated_html)
}

fn pinned_wake(app: &HirdApp, key: &ThreadKey) -> Option<Value> {
    let state = &app.client.state;
    let schedule = wake::sticky(state, key)?;
    let id = wake::item_id(&schedule.id);
    let card = wake::card(schedule, app.now(), app.zone);
    let timing = if card.repaint_after.is_some() && schedule.total > 1 {
        format!("{} · {} of {}", card.timing, wake::ordinal(schedule), schedule.total)
    } else {
        card.timing
    };
    let enabled = wake::can_stop(state, key);
    let mut stop = sidebar_view::action("stopWakeSchedule", wake::STOP, enabled);
    stop["help"] = json!(wake::STOP_HELP);
    if !enabled {
        stop["detail"] = json!(WAKE_STOP_OFFLINE);
    }
    let focus_token = app.ui.focus_wake.as_ref()
        .filter(|(thread, schedule_id)| thread == key && schedule_id == &schedule.id)
        .map(|_| format!("{}:{id}", app.ui.transcript_focus_serial));
    let mut row = json!({ "id": id, "kind": "wakeSchedule", "title": card.title,
        "status": timing, "actions": [stop], "focusToken": focus_token });
    publish_fallback(&mut row);
    Some(row)
}

fn conversation(app: &HirdApp, map: &AttentionMap, markdown: &mut super::markdown_view::MarkdownView, key: &ThreadKey, preview: bool) -> Value {
    use hird_core::timeline::{JUMP_BOTTOM, JUMP_LATEST, JUMP_NEW_SUFFIX, JUMP_ONE};
    let state = &app.client.state;
    let transcript = state.transcripts.get(key);
    let history = history_view(app, key, transcript);
    let show_wakes = app.ui.platform == hird_core::input::Platform::Android;
    let restore = app.ui.timeline.force_inset.as_ref().or(app.ui.restore.as_ref());
    let focus = (!preview).then(|| app.ui.focus_card.as_ref().or(app.ui.scroll_to.as_ref())).flatten();
    let (mut rows, anchor, timeline) = if let Some(t) = transcript {
        let expansion = &app.ui.expansion;
        let blocks = if show_wakes {
            activity::blocks_with_wakes(state, map, key, expansion)
        } else {
            activity::blocks(state, map, key, expansion)
        };
        let (blocks, step_counts) = turns::collapse_with_step_counts(t, key, &blocks, &app.ui.worked, expansion, work_focus(app, key));
        let blocks = hird_core::copies::with_copies(state, key, blocks);
        let timeline = (!preview).then(|| project_timeline(app, t, &blocks));
        let open_groups = turns::open_groups(&blocks, t);
        let worked_ends: BTreeMap<usize, usize> = open_groups.iter()
            .filter(|g| g.depth == 0 && matches!(blocks.get(g.header), Some(Block::Worked { .. })))
            .map(|g| (g.header, g.end))
            .collect();
        let mut open_runs = activity::open_runs_for_projection(state, map, key, expansion, show_wakes);
        let mut projection = Projection {
            app, map, key, transcript: t, markdown, rows: Vec::new(), step_counts, hidden_runs: Vec::new(),
        };
        let mut active_worked: Option<(String, usize)> = None;
        for (index, block) in blocks.into_iter().enumerate() {
            let is_copy = matches!(block, Block::Copy { .. });
            let worked_header = worked_ends.get(&index).copied();
            let before = projection.rows.len();
            projection.block(block, &mut open_runs);
            if let Some(end) = worked_header {
                if let Some(id) = projection.rows.get(before).and_then(|row| row["id"].as_str()) {
                    active_worked = Some((id.to_owned(), end));
                }
            } else if let Some((worked_id, end)) = &active_worked {
                if !is_copy {
                    for row in &mut projection.rows[before..] {
                        row["workedGroup"] = json!(worked_id);
                    }
                }
                if index >= *end {
                    active_worked = None;
                }
            }
        }
        let anchor = (!preview).then(|| restore.and_then(|anchor| projection.anchor(anchor))).flatten();
        (projection.rows, anchor, timeline)
    } else {
        (Vec::new(), None, None)
    };
    let insertion = rows.iter().rposition(|row| !string(row, "id").starts_with("~copy:")).map_or(0, |i| i + 1);
    let pinned = rows.split_off(insertion);
    for card in crate::artifacts::cards(state, key, &app.ui.dismissed_artifacts) {
        let id = card.id();
        let browser = app.browsers.reason(&app.client, Some(key)).is_none();
        let android_html = app.ui.platform == hird_core::input::Platform::Android && card.is_html();
        let html_unavailable = (android_html && !android_html_available(app)).then_some(HTML_UNAVAILABLE);
        let actions = card.actions(browser && !android_html).into_iter()
            .map(|(command, label)| {
                let reason = (command == crate::artifacts::Command::Open).then_some(html_unavailable).flatten();
                let mut action = sidebar_view::action(&format!("artifact{command:?}"), label, reason.is_none());
                if let Some(reason) = reason { action["detail"] = json!(reason); }
                action
            }).collect::<Vec<_>>();
        let progress = app.artifacts.status.get(&id).filter(|text| !text.is_empty());
        let status = match (progress, html_unavailable) {
            (Some(progress), Some(reason)) => Some(format!("{progress}\n{reason}")),
            (Some(progress), None) => Some(progress.clone()),
            (None, Some(reason)) => Some(reason.to_owned()),
            (None, None) => None,
        };
        let from = (card.worker != *key).then(|| hird_core::copies::header(state, &card.worker).text());
        let text = [from.as_deref(), (card.artifact.name != card.artifact.title).then_some(card.artifact.name.as_str())].into_iter().flatten().collect::<Vec<_>>().join("\n");
        let parts: Vec<_> = card.inline_image().into_iter().map(|source| json!({
            "kind":"image","id":"image","label":card.artifact.title,"preview":app.images.wire_preview(&source),
            "action":sidebar_view::action("artifactOpenImage","Open image",true),
            "request":sidebar_view::action("artifactPreviewImage","Preview image",true)
        })).collect();
        rows.push(json!({"id": id, "kind":"artifact","parts":parts, "title":card.artifact.title, "text":text, "filename":card.artifact.name,
            "publishedAt":card.publication_time(app.zone),
            "mermaidSource":app.artifacts.diagrams.get(&id), "status":status, "actions":actions}));
    }
    let pinned_wake = show_wakes.then(|| pinned_wake(app, key)).flatten();
    if let Some(card) = &pinned_wake
        && !rows.iter().any(|row| row["id"] == card["id"])
    {
        // The generic transcript surface keeps the public card and Stop action
        // available to a renderer that has not adopted the pinned slot.
        rows.push(card.clone());
    }
    rows.extend(pinned);
    if app.ui.platform == hird_core::input::Platform::Android {
        rows.iter_mut().for_each(publish_fallback);
    }
    if preview {
        let Some(summary) = state.summary(key) else { return Value::Null };
        return json!({ "threadId": key.address(), "rows": rows, "pinnedWake": pinned_wake, "loading": transcript.is_none_or(|t| !t.is_loaded()),
            "history": history, "emptyText": "No messages yet", "previewTitle": summary.title });
    }
    let focus = focus.and_then(|id| {
        transcript.and_then(|t| t.item(id).map(row_id)).or_else(|| hird_core::copies::find(state, key, id).map(|c| c.id()))
    });
    let focus_token = focus.as_ref().map(|id| {
        if app.ui.platform == hird_core::input::Platform::Android && app.ui.transcript_focus_serial != 0 {
            format!("{}:{id}", app.ui.transcript_focus_serial)
        } else { id.to_string() }
    });
    let anchor_token = restore.map(|a| format!("{}:{}", a.offset, a.item));
    let page = transcript.map(|t| json!({
        "older": t.older_cursor, "newer": t.newer_cursor,
        "loading": t.loading.is_some() || t.loading_older || t.loading_newer,
    }));
    let now = app.now();
    let prompts = transcript.and_then(|t| t.prompts.as_ref()).map(|prompts| prompts.iter().map(|p| {
        let stamp = p.at.as_ref().and_then(hird_core::time::secs).map(|at| hird_core::time::message_time(now, at, app.zone));
        json!({ "id": p.item_id, "title": p.title, "stamp": stamp })
    }).collect::<Vec<_>>());
    json!({ "threadId": key.address(), "rows": rows, "pinnedWake": pinned_wake, "loading": history["state"] == "opening" || history["state"] == "syncing",
        "history": history,
        "page": page, "prompts": prompts, "timeline": timeline, "historyAway": transcript.is_some_and(|t| t.history_away),
        "latestShortcut": app.ui.bindings.label(hird_core::commands::Cmd::JumpToBottom),
        "latestCopy": { "latest": JUMP_LATEST, "bottom": JUMP_BOTTOM, "one": JUMP_ONE, "suffix": JUMP_NEW_SUFFIX },
        "emptyText": "No messages yet", "focusId": focus, "focusToken": focus_token,
        "anchor": anchor, "anchorToken": anchor_token })
}

fn history_view(app: &HirdApp, key: &ThreadKey, transcript: Option<&Transcript>) -> Value {
    let status = app.client.history_status(key);
    json!({ "state": status.name(), "detail": status.detail(), "hasMessages": transcript.is_some_and(|t| !t.items().is_empty()) })
}

/// The public presentation that older renderers can always show. New row kinds with
/// private or structured payloads supply `fallback` explicitly when they are projected.
fn publish_fallback(row: &mut Value) {
    if row["fallback"].is_null() {
        let fields = match string(row, "kind") {
            "form" | "request" => ["text", "title", "lead", "divider", "heading", "command"],
            _ => ["title", "lead", "divider", "text", "heading", "command"],
        };
        let summary = fields
            .into_iter().map(|field| string(row, field)).find(|text| !text.trim().is_empty())
            .map_or_else(|| "Conversation item".into(), |text| {
                if string(row, "kind") == "agent" && let Some((end, _)) = text.char_indices().nth(240) {
                    format!("{}…", hird_core::message::one_line(&text[..end]))
                } else {
                    hird_core::message::one_line(text)
                }
            });
        let state = ["status", "workflowState", "badge", "itemState"]
            .into_iter().map(|field| string(row, field)).find(|text| !text.trim().is_empty()).unwrap_or("");
        let summary = row["questions"].as_array().and_then(|questions|
            questions.first().map(|q| hird_core::message::one_line(string(q, "text"))))
            .filter(|text| !text.is_empty()).unwrap_or(summary);
        row["fallback"] = json!({ "summary": summary, "state": state });
    }
    if !row["actions"].is_array() {
        row["actions"] = json!([]);
    }
    let kind = string(row, "kind");
    let input = match kind {
        "question" => Some(("answerQuestions", "question")),
        "permission" => Some(("permission:", "fields")),
        _ => None,
    };
    if let Some((prefix, input)) = input
        && let Some(actions) = row["actions"].as_array_mut()
    {
        for action in actions.iter_mut().filter(|action| string(action, "id").starts_with(prefix)) {
            action["input"] = json!(input);
        }
    }
    // Some specialized layouts position actions next to an attachment, peer or activity
    // disclosure. Use the same descriptors for renderers that only know the fallback.
    let inline = ["taskPeer", "groupToggle", "activityToggle", "stop", "restAction"]
        .into_iter().map(|field| &row[field])
        .chain(row["pills"].as_array().into_iter().flatten())
        .chain(row["attachments"].as_array().into_iter().flatten().map(|attachment| &attachment["action"]))
        .chain(row["parts"].as_array().into_iter().flatten().filter(|part| part["kind"] == "image").map(|part| &part["action"]))
        .chain(row["rawTool"]["menu"].as_array().into_iter().flatten())
        .filter(|action| !string(action, "id").is_empty() && !string(action, "label").is_empty())
        .cloned().collect::<Vec<_>>();
    if !inline.is_empty() {
        let mut actions = row["actions"].as_array().cloned().unwrap_or_default();
        actions.extend(inline);
        row["fallback"]["actions"] = json!(actions);
    }
}

fn budget_value(p: &Value, id: &str, fallback: u32) -> u32 {
    p["fields"][id]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(fallback)
}

fn answer(r: &RequestItem, id: &str, p: &Value) -> Option<RequestResponse> {
    match &r.body {
        RequestBody::Approval(a) => {
            let decision = id.strip_prefix("approval:")?;
            a.decisions.iter().any(|d| d.id == decision).then(|| {
                RequestResponse::Approval(ApprovalAnswer {
                    decision: decision.to_owned(),
                    reason: None,
                })
            })
        }
        RequestBody::Question(q) if id == "answerQuestions" => {
            let mut answers = BTreeMap::new();
            for question in &q.questions {
                let entry = p["answers"].get(question.id.as_str())?;
                let selected: Vec<_> = entry["selected"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|v| question.options.iter().any(|o| o.label == *v))
                    .map(str::to_owned)
                    .collect();
                let other = entry["other"]
                    .as_str()
                    .filter(|t| {
                        !t.trim().is_empty()
                            && (question.allow_other || question.options.is_empty())
                    })
                    .map(str::to_owned);
                if (!question.multi_select && selected.len() > 1)
                    || (selected.is_empty() && other.is_none())
                {
                    return None;
                }
                answers.insert(
                    question.id.clone(),
                    QuestionAnswer {
                        selected,
                        other,
                        redacted: false,
                    },
                );
            }
            Some(RequestResponse::Question(QuestionAnswers { answers }))
        }
        RequestBody::ScheduleProposal(_) => match id {
            "proposal:save" => Some(hird_core::schedules::proposal_response(true, None)),
            "proposal:dismiss" => Some(hird_core::schedules::proposal_response(false, None)),
            _ => None,
        },
        RequestBody::BrowserPermission(_) => match id {
            "browser:allow" => Some(RequestResponse::BrowserPermission(hird_protocol::BrowserPermissionAnswer { allow: true })),
            "browser:deny" => Some(RequestResponse::BrowserPermission(hird_protocol::BrowserPermissionAnswer { allow: false })),
            _ => None,
        },
        RequestBody::DashboardAccess(_) => match id {
            "dashboard:allow" => Some(RequestResponse::DashboardAccess(hird_protocol::DashboardAccessAnswer { allow: true })),
            "dashboard:deny" => Some(RequestResponse::DashboardAccess(hird_protocol::DashboardAccessAnswer { allow: false })),
            _ => None,
        },
        RequestBody::MeshPermission(_) => {
            let decision = match id {
                "permission:allow" => PermissionDecision::Allow,
                "permission:always" => PermissionDecision::AlwaysAllow,
                "permission:deny" => PermissionDecision::Deny,
                _ => return None,
            };
            let prompt = permission::parse(&r.body)?;
            let fallback = prompt.budget;
            let budget = BudgetFields {
                agent_turns: budget_value(p, "turns", fallback.agent_turns),
                hours: budget_value(p, "hours", fallback.hours),
            };
            let mut choice = permission::CloneChoice::initial(&prompt);
            choice.allow_clone = p["fields"]["allowClone"].as_bool().unwrap_or_else(|| p["fields"]["allowClone"].as_str() == Some("true"));
            if let Some(folder) = p["fields"]["projectsFolder"].as_str() {
                folder.clone_into(&mut choice.projects_folder);
            }
            if let Some(name) = p["fields"]["folderName"].as_str() {
                name.clone_into(&mut choice.folder_name);
            }
            if decision != PermissionDecision::Deny && permission::allow_blocked(&prompt, &choice).is_some() {
                return None;
            }
            Some(permission::response_with(decision, budget, &choice))
        }
        _ => None,
    }
}

const STALE_PUBLIC_RESPONSE: &str = "This request changed. Review it again before answering.";

pub(super) fn command(app: &mut HirdApp, name: &str, p: &Value) -> Result<(), String> {
    let unavailable = |app: &mut HirdApp| {
        if name == "transcript.action" && public_extension::is_response(string(p, "action")) {
            app.client.notice(STALE_PUBLIC_RESPONSE);
            Err(STALE_PUBLIC_RESPONSE.into())
        } else if p["fallback"] == true || public_extension::is_action(string(p, "action")) {
            Err("This action is no longer available.".into())
        } else {
            Ok(())
        }
    };
    let Some(k) = selected_thread(app).cloned() else {
        return unavailable(app);
    };
    if let Some(thread) = p["threadId"].as_str()
        && k.address().as_str() != thread
    {
        return unavailable(app);
    }
    if name == "transcript.openLink" {
        // "Open in …" on a link (P747); the default browser is the embedder's to open.
        let url = string(p, "url");
        let rows = crate::preview_ui::link_open_rows(app, &k, url, false);
        let Some(row) = rows.into_iter().find(|r| r.id == string(p, "id")) else {
            return Err("That place to open the link is no longer available.".into());
        };
        crate::preview_ui::open_link_in(app, &k, url, row.choice);
        return Ok(());
    }
    if name == "transcript.retryHistory" {
        app.apply(vec![Action::RetryHistory(k)]);
        return Ok(());
    }
    if name == "transcript.timelineViewport" {
        if let (Some(width), Some(height)) = (p["width"].as_f64(), p["height"].as_f64())
            && (0.0..100_000.0).contains(&width) && (0.0..100_000.0).contains(&height)
        {
            app.ui.timeline.native_viewport = Some((width as f32, height as f32));
        }
        return Ok(());
    }
    if name == "transcript.page" {
        match string(p, "id") {
            "older" => app.apply(vec![Action::OlderHistory(k)]),
            "newer" => app.apply(vec![Action::NewerHistory(k)]),
            "latest" => app.apply(vec![Action::LatestHistory(k)]),
            _ => {}
        }
        return Ok(());
    }
    if name == "transcript.prompt" {
        let id = ItemId::new(string(p, "id"));
        let indexed = app.client.state.transcripts.get(&k).and_then(|t| t.prompts.as_ref())
            .is_some_and(|prompts| prompts.iter().any(|p| p.item_id == id));
        let local = !indexed && app.ui.platform == hird_core::input::Platform::Android
            && app.client.state.transcripts.get(&k).is_some_and(|t| {
                if t.item(&id).is_none() {
                    return false;
                }
                let state = &app.client.state;
                let map = AttentionMap::compute(state);
                let blocks = activity::blocks_with_wakes(state, &map, &k, &app.ui.expansion);
                let prompts = hird_core::timeline::entries(t, &blocks);
                hird_core::timeline::markers(t, &prompts, &blocks).iter().any(|marker| marker.item == &id)
            });
        if indexed || local {
            if app.ui.platform == hird_core::input::Platform::Android {
                app.ui.transcript_focus_serial += 1;
            }
            app.ui.focus_wake = None;
            app.ui.focus_card = None;
            app.ui.scroll_to = Some(id.clone());
            app.apply(vec![Action::FocusHistory(k, id)]);
        }
        return Ok(());
    }
    if name == "transcript.anchor" {
        use hird_core::history::Place;
        if !matches!(app.ui.history.current().map(|entry| &entry.place), Some(Place::Thread(thread)) if thread == &k) {
            return Ok(());
        }
        let offset = p["offset"]
            .as_f64()
            .unwrap_or_default()
            .clamp(0.0, 100_000.0);
        let id = string(p, "id");
        let item_id = p["itemId"].as_str().unwrap_or_else(|| id.strip_prefix("~run:").unwrap_or(id));
        let anchor_item = selected_item(app, item_id).and_then(|item| {
            let source = app.client.state.transcripts.get(&k)?.item(&item)?;
            let summary = id == format!("~worked:{}", source.turn_id)
                || id == format!("~changes:{}", source.turn_id)
                || id.strip_prefix("~run:") == Some(source.id.as_str())
                || id.strip_prefix("~file:").and_then(|part| part.split_once(':')).is_some_and(|(index, item)| {
                    item == source.id.as_str() && index.parse::<usize>().is_ok()
                });
            Some(if summary { ItemId::from(id) } else { item })
        });
        #[allow(
            clippy::cast_possible_truncation,
            reason = "bounded DIP offset is stored at UI precision"
        )]
        let anchor = anchor_item.map(|item| hird_core::history::Anchor {
            item,
            offset: offset as f32,
        });
        app.ui.history.set_anchor(anchor);
        return Ok(());
    }
    if name != "transcript.action" {
        return Ok(());
    }
    let act = string(p, "action");
    let id = ItemId::from(string(p, "id"));
    if act == "clone:cancel" {
        let clone = app.client.state.transcripts.get(&k).and_then(|t| t.item(&id)).and_then(|item| match &item.body {
            ItemBody::MeshClone(c) if c.cancellable => Some(c.clone_id.clone()),
            _ => None,
        }).ok_or("This clone can no longer be cancelled.")?;
        app.apply(vec![Action::CancelClone(k, clone)]);
        return Ok(());
    }
    if act == "openSchedule" {
        let schedule = app.client.state.transcripts.get(&k).and_then(|t| t.item(&id)).and_then(|item| match wake::row(item, app.zone) {
            Some(wake::Row::ScheduleRun { schedule, .. }) => Some(hird_core::schedules::ScheduleKey { target: k.target.clone(), id: schedule }),
            _ => None,
        }).filter(|s| hird_core::schedules::find(&app.client.state, s).is_some());
        let schedule = schedule.ok_or("This schedule is no longer there.")?;
        app.apply(vec![Action::SidebarTab(hird_core::schedules::SidebarTab::Schedules), Action::OpenSchedule(schedule)]);
        return Ok(());
    }
    if act == "stopWakeSchedule" || act == "openWakeSchedule" {
        let state = &app.client.state;
        let action = if act == "stopWakeSchedule" {
            wake::sticky(state, &k)
                .filter(|schedule| wake::item_id(&schedule.id) == id && wake::can_stop(state, &k))
                .map(|schedule| Action::StopWake(k.clone(), schedule.id.clone()))
        } else {
            state.transcripts.get(&k).and_then(|t| t.item(&id))
                .and_then(|delivery| wake::destination(state, &k, delivery))
                .map(|destination| Action::GoToWakeSchedule(k, destination))
        };
        let action = action.ok_or("This wake schedule action is no longer available.")?;
        if matches!(&action, Action::GoToWakeSchedule(_, wake::Destination::Pinned { .. })) {
            app.ui.scroll_to = None;
        }
        app.apply(vec![action]);
        if act == "openWakeSchedule" {
            app.ui.focus_card = None;
            app.ui.transcript_focus_serial += 1;
        }
        return Ok(());
    }
    if act == "chooseExplanation" { app.apply(vec![Action::SettingsPage(hird_core::settings::Page::Approvals)]); return Ok(()); }
    if act.starts_with("artifact") {
        if let Some(card) = crate::artifacts::cards(&app.client.state, &k, &app.ui.dismissed_artifacts).into_iter().find(|card| card.id() == id.as_str()) {
            if let Some(source) = card.inline_image() {
                match act {
                    "artifactOpenImage" => { app.images.open(source,card.artifact.title); return Ok(()); }
                    "artifactPreviewImage" => { app.images.preview(source); return Ok(()); }
                    _ => {}
                }
            }
            let browser = app.browsers.reason(&app.client, Some(&k)).is_none();
            if let Some((mut command, _)) = card.actions(browser).into_iter().find(|(c,_)| format!("artifact{c:?}") == act) {
                if card.is_html() && app.ui.platform == hird_core::input::Platform::Android
                    && command == crate::artifacts::Command::Open
                {
                    if !android_html_available(app) {
                        return Err(HTML_UNAVAILABLE.into());
                    }
                    command = crate::artifacts::Command::Browser;
                }
                app.apply(vec![Action::Artifact(k, card, command)]);
                return Ok(());
            }
        }
        return unavailable(app);
    }
    let viewing = k.clone();
    let (k, item) = if let Some(copy) = hird_core::copies::find(&app.client.state, &k, &id) {
        if act == "openWorker" {
            app.apply(vec![Action::OpenAt(copy.worker, Some(copy.item))]);
            return Ok(());
        }
        if !matches!(act, "browser:allow" | "browser:deny" | "dashboard:allow" | "dashboard:deny" | "checkLatest" | "answerQuestions" | "dialogDismiss" | "dismissQuestion" | "cancelQuestionDismissal" | "confirmQuestionDismissal") && !act.starts_with("confirmQuestionDismissalAndStop:") && !act.starts_with("approval:") && !act.starts_with("permission:") && !act.starts_with("dialog:") && !act.starts_with("dialogFilePick:") && !act.starts_with("dialogFileRemove:") && !public_extension::is_action(act) {
            return unavailable(app);
        }
        (copy.worker, copy.item)
    } else if let Some(item) = selected_item(app, id.as_str()) {
        (k, item)
    } else { return unavailable(app) };
    if public_extension::is_action(act) {
        let state = &app.client.state;
        let Some(transcript) = state.transcripts.get(&k) else { return unavailable(app) };
        let Some(index) = transcript.index_of(&item) else { return unavailable(app) };
        let (variant, pending) = match &transcript.items()[index].body {
            ItemBody::Unknown(variant) => (variant, None),
            ItemBody::Request(r) => match &r.body {
                RequestBody::Unknown(variant) if r.state == RequestState::Pending => (variant, Some(r)),
                _ => return unavailable(app),
            },
            _ => return unavailable(app),
        };
        let response_revision = (pending.is_some() && state.may_answer(&k)).then(|| transcript.item_rev(index));
        let offered = public_extension::actions(variant, response_revision);
        let Some(chosen) = offered.into_iter().find(|action| action.id == act) else { return unavailable(app) };
        let action = match chosen.operation.ok_or_else(|| chosen.reason.unwrap_or("This action is unavailable."))? {
            public_extension::Operation::Refresh => Action::CheckLatest(k),
            public_extension::Operation::Respond(response) => Action::Respond {
                viewing, key: k, request: pending.ok_or("This answer is unavailable.")?.request_id.clone(),
                response, summary: chosen.label.to_owned(),
            },
        };
        app.apply(vec![action]);
        return Ok(());
    }
    if let Some((verb, index)) = act.split_once(':')
        && matches!(verb, "openImage" | "previewImage" | "openAttachment")
        && let Ok(index) = index.parse::<usize>()
        && let Some(entry) = app.client.state.transcripts.get(&k).and_then(|t| t.item(&item))
    {
        let image = match &entry.body {
            ItemBody::ToolCall(tool) if verb != "openAttachment" => tool.images.get(index)
                .map(|image| (image.upload_id.clone(), image.name.clone())),
            ItemBody::UserMessage(message) if verb == "openAttachment" => match message.parts.get(index) {
                Some(InputPart::Image(image)) => Some((image.upload_id.clone(), image.name.clone().unwrap_or_else(|| "Image attachment".to_owned()))),
                _ => None,
            },
            _ => None,
        };
        if let Some((id, label)) = image {
            let source = crate::images::ImageSource::Target(k.target.clone(), id);
            if verb == "previewImage" {
                app.images.preview(source);
            } else {
                app.images.open(source, label);
            }
        }
        return Ok(());
    }

    let action = match act {
        activity::RAW_ACTION => {
            if let Some(transcript) = app.client.state.transcripts.get(&k) {
                // A shell block's display row addresses the user's prompt while its raw
                // source is the backing command call. Resolve the relationship in Rust.
                let raw_item = transcript.index_of(&item)
                    .and_then(|index| hird_core::shell_block::block(transcript, index))
                    .and_then(|block| block.call).unwrap_or(item);
                if transcript.item(&raw_item).is_some_and(|entry|
                    matches!(&entry.body, ItemBody::ToolCall(tool) if activity::has_raw_tool_payload(tool)))
                {
                    app.ui.expansion.toggle_raw(&k, &raw_item);
                }
            }
            return Ok(());
        }
        "toggleRun" => {
            app.ui.expansion.toggle_run(&k, &item);
            return Ok(());
        }
        "toggleActivity" => {
            let reasoning = app.client.state.transcripts.get(&k).and_then(|t| t.item(&item))
                .is_some_and(|item| matches!(item.body, ItemBody::Reasoning(_)));
            if !reasoning {
                app.ui.expansion.toggle_line(&k, &item);
            }
            return Ok(());
        }
        "toggleWorked" | "toggleTurnChanges" => {
            let Some(t) = app.client.state.transcripts.get(&k) else { return Ok(()) };
            let Some(turn) = t.item(&item).map(|item| &item.turn_id) else { return Ok(()) };
            let files_open = app.ui.expansion.turns.contains(&(k.clone(), turn.clone()));
            let worked_open = if act == "toggleWorked" {
                let state = &app.client.state;
                let map = AttentionMap::compute(state);
                let blocks = if app.ui.platform == hird_core::input::Platform::Android {
                    activity::blocks_with_wakes(state, &map, &k, &app.ui.expansion)
                } else {
                    activity::blocks(state, &map, &k, &app.ui.expansion)
                };
                let Some(expanded) = turns::collapse(t, &k, &blocks, &app.ui.worked, &app.ui.expansion, work_focus(app, &k))
                    .into_iter().find_map(|block| match block {
                        Block::Worked { turn: id, expanded, .. } if &id == turn => Some(expanded),
                        _ => None,
                    })
                else { return Ok(()) };
                expanded
            } else {
                false
            };
            if act == "toggleTurnChanges" || (worked_open && files_open) {
                let items: Vec<_> = t.items().iter().filter(|item| &item.turn_id == turn)
                    .map(|item| item.id.clone()).collect();
                app.ui.expansion.toggle_turn(&k, turn, &items);
            }
            if act == "toggleWorked" {
                if app.ui.worked.is_open(&k, turn) == worked_open {
                    app.ui.worked.toggle(&k, turn);
                }
                if worked_open {
                    let in_turn = |id: &ItemId| t.item(id).is_some_and(|item| &item.turn_id == turn);
                    let scrolled = app.ui.scroll_to.as_ref().is_some_and(in_turn);
                    let focused = app.client.state.focus_item.as_ref().is_some_and(|(thread, item)| thread == &k && in_turn(item));
                    if scrolled {
                        app.ui.scroll_to = None;
                    }
                    if focused {
                        app.client.state.focus_item = None;
                    }
                }
            }
            return Ok(());
        }
        id if id.starts_with("toggleFile:") || id.starts_with("showDiffRest:") => {
            let (verb, index) = id.split_once(':').expect("file action");
            let Some(file) = index.parse::<usize>().ok().filter(|&file| {
                app.client.state.transcripts.get(&k).and_then(|t| t.item(&item))
                    .and_then(activity::file_stats).is_some_and(|files| file < files.len())
            }) else { return Ok(()); };
            if verb == "toggleFile" {
                app.ui.expansion.toggle_file(&k, &item, file);
            } else {
                app.ui.expansion.open_rest(&k, &item, file);
            }
            return Ok(());
        }
        "stopShell" => Action::Stop(k),
        "confirmWorkflowStop" => Action::WorkflowStopAsk(k, item),
        "cancelWorkflowStop" => Action::WorkflowStopCancel(k, item),
        "stopWorkflow" => Action::WorkflowStop(k, item),
        "retrySend" => Action::RetrySend(k, item),
        "editSend" => Action::EditSend(k, item),
        "dismissSend" => Action::DismissSend(k, item),
        "checkLatest" => Action::CheckLatest(k),
        act if matches!(act, "dismissQuestion" | "cancelQuestionDismissal" | "confirmQuestionDismissal")
            || act.starts_with("confirmQuestionDismissalAndStop:") => {
            let Some(request) = app.client.state.transcripts.get(&k).and_then(|t| t.item(&item)).and_then(|item| {
                if let ItemBody::Request(r) = &item.body { Some(r.request_id.clone()) } else { None }
            }) else { return unavailable(app) };
            match act {
                "dismissQuestion" => Action::DismissQuestionAsk(k, request),
                "cancelQuestionDismissal" => Action::DismissQuestionCancel(k, request),
                _ => Action::DismissQuestionConfirm { viewing, key: k, request,
                    stop_turn_id: act.strip_prefix("confirmQuestionDismissalAndStop:").map(TurnId::new),
                },
            }
        }
        "continueBudget" | "reviewWorkers" => {
            let state = &app.client.state;
            let notice = state.transcripts.get(&k).and_then(|t| t.item(&item))
                .is_some_and(|i| matches!(&i.body, ItemBody::Notice(n) if n.notice_kind == hird_protocol::NoticeKind::BudgetExhausted));
            let Some(root) = hird_core::agents::root_of(state, &k)
                .filter(|root| notice && state.budgets.get(root).is_some_and(|budget| budget.exhausted)) else { return Ok(()) };
            if act == "continueBudget" { Action::ContinueBudget(root) } else { Action::Panel(PanelInput::Dock) }
        }
        id if id.starts_with("openCall:") => {
            let state = &app.client.state;
            let Some((transcript, item, index)) = (|| {
                let transcript = state.transcripts.get(&k)?;
                Some((transcript, transcript.item(&item)?, id["openCall:".len()..].parse::<usize>().ok()?))
            })() else { return Ok(()); };
            let Some((_, call)) = agentcall::of(item) else { return Ok(()); };
            let line = agentcall::line(state, &AttentionMap::compute(state), &k, Some(transcript), item, call);
            let Some(pill) = line.pills.into_iter().nth(index) else { return Ok(()); };
            let Some(peer) = pill.key else { return Ok(()); };
            Action::OpenAt(peer, pill.at)
        }
        id if id.starts_with("openReference:") => {
            let Some(peer) = key(app, &id["openReference:".len()..]) else { return Ok(()) };
            Action::Open(peer)
        }
        id if id.starts_with("openPeer:") => {
            let state = &app.client.state;
            let Some(peer) = key(app, &id["openPeer:".len()..]) else { return Ok(()) };
            let address = peer.address();
            let Some(source) = state.transcripts.get(&k).and_then(|t| t.item(&item)) else { return Ok(()) };
            let message = match &source.body {
                ItemBody::MeshReceived(m) if m.from.address == address => Some(&m.message.id),
                ItemBody::MeshSent(m) if m.to.address == address => {
                    if m.receipt.status == hird_protocol::ReceiptStatus::Failed
                        && matches!(m.receipt.reason, Some(hird_protocol::ReceiptReason::ThreadDeleted | hird_protocol::ReceiptReason::UnknownAddress)) {
                        return Ok(());
                    }
                    Some(&m.message.id)
                }
                ItemBody::MeshSpawn(m) if m.threads.iter().any(|t| t.peer.address == address) => None,
                ItemBody::MeshWait(m) if m.targets.iter().any(|t| t.peer.address == address) => None,
                _ => return Ok(()),
            };
            let reciprocal = message.and_then(|id| {
                state.transcripts.get(&peer)?.items().iter().find_map(|i| match &i.body {
                    ItemBody::MeshReceived(m) if &m.message.id == id => Some(i.id.clone()),
                    ItemBody::MeshSent(m) if &m.message.id == id => Some(i.id.clone()),
                    _ => None,
                })
            });
            Action::OpenAt(peer, reciprocal)
        }
        id => {
            let state = &app.client.state;
            if !state.may_answer(&k) {
                return unavailable(app);
            }
            let Some(t) = state.transcripts.get(&k) else { return unavailable(app) };
            let Some(ItemBody::Request(r)) = t.item(&item).map(|i| &i.body) else { return unavailable(app) };
            if r.state != RequestState::Pending || t.dismissal(r).is_some() || requests::dismissal_waiting_for_stop(r) {
                return unavailable(app);
            }
            if matches!(r.body, RequestBody::ScheduleProposal(_)) && id == "proposal:edit" {
                let request = r.request_id.clone();
                app.apply(vec![Action::EditProposal(k, request)]);
                return Ok(());
            }
            if let RequestBody::Dialog(d) = &r.body {
                let (d, request) = (d.clone(), r.request_id.clone());
                if super::inbox::file_action(app, k.target.clone(), request.clone(), &d.layout, id) { return Ok(()); }
                let a = super::inbox::answer(app, (k.target.clone(), k.thread.clone(), request.clone()), &d, id, p)?;
                let summary = hird_core::dialogs::summary(&d, &a);
                app.apply(vec![Action::Respond { viewing, key: k, request, response: hird_core::dialogs::response(a), summary }]);
                return Ok(());
            }
            let Some(response) = answer(r, id, p) else {
                return if matches!(r.body, RequestBody::Form(_) | RequestBody::Unknown(_)) {
                    Err("This action is unavailable here. Answer this request in the harness or in a compatible HIRD client.".into())
                } else {
                    Err("Complete the request before submitting it.".into())
                };
            };
            let summary = requests::answer_summary(&r.body, &response);
            Action::Respond {
                viewing, key: k,
                request: r.request_id.clone(),
                response,
                summary,
            }
        }
    };
    app.apply(vec![action]);
    Ok(())
}

/// Only changed rows cross the pipe during a stream. A thread switch always supplies all
/// rows, so Android can discard its projection of the previous conversation.
pub(super) fn diff(old: &Value, new: &mut Value) {
    if old["threadId"] != new["threadId"] {
        return;
    }
    if old["timeline"] == new["timeline"] {
        new.as_object_mut().expect("transcript view").remove("timeline");
    }
    if old["prompts"] == new["prompts"] {
        new.as_object_mut().expect("transcript view").remove("prompts");
    }
    let (Some(older), Some(rows)) = (old["rows"].as_array(), new["rows"].as_array()) else {
        return;
    };
    let before: std::collections::HashMap<_, _> =
        older.iter().map(|row| (string(row, "id"), row)).collect();
    let changed: Vec<_> = rows
        .iter()
        .filter(|row| before.get(string(row, "id")) != Some(row))
        .collect();
    if !rows.is_empty() && changed.len() >= rows.len() {
        return;
    }
    let old_ids = older.iter().map(|row| string(row, "id"));
    let ids = rows.iter().map(|row| string(row, "id"));
    let order = (!ids.clone().eq(old_ids)).then(|| ids.collect::<Vec<_>>());
    let patch = json!({ "rows": changed, "order": order });
    new.as_object_mut().expect("transcript view").remove("rows");
    new["rowChanges"] = patch;
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::ToolKind;

    #[test]
    fn android_projects_a_browser_permission_card_and_answers_it() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "browser-permission");
        app.ui.platform = hird_core::input::Platform::Android;
        let key = selected_thread(&app).unwrap().clone();
        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let projected = view(&app, &map, &mut md);
        let rows = projected["rows"].as_array().unwrap();
        let card = rows.iter().find(|row| row["id"] == "request:bp-demo").expect("the card");
        assert_eq!(card["kind"], "permission");
        assert_eq!(card["title"], requests::BROWSER_PERMISSION_TITLE);
        let body = card.to_string();
        assert!(body.contains("Microsoft Edge · Work on devbox"), "{body}");
        assert!(body.contains("Open https://crm.contoso.example/customers in a new window"), "{body}");
        let ids: Vec<_> = card["actions"].as_array().unwrap().iter().map(|a| string(a, "id").to_owned()).collect();
        assert_eq!(ids, ["browser:allow", "browser:deny"]);
        let response = answer(
            &match &app.client.state.transcripts[&key].item(&ItemId::from("request:bp-demo")).unwrap().body {
                hird_protocol::ItemBody::Request(r) => r.clone(),
                _ => unreachable!(),
            },
            "browser:deny",
            &json!({}),
        );
        assert_eq!(response, Some(RequestResponse::BrowserPermission(hird_protocol::BrowserPermissionAnswer { allow: false })));
    }

    #[test]
    fn android_timeline_projects_and_opens_loaded_compaction_boundaries() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "feedback-960-compaction");
        app.ui.platform = hird_core::input::Platform::Android;
        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let projection = view(&app, &map, &mut md);
        let marks = projection["timeline"]["entries"].as_array().unwrap();
        let ids: Vec<_> = marks.iter().map(|mark| string(mark, "id")).collect();
        assert_eq!(ids, ["c-prompt-1", "compact-between", "c-prompt-2", "compact-mid"]);
        assert_eq!(marks[3]["rowId"], "compact-mid");
        assert_eq!(marks[3]["boundary"], true);

        command(&mut app, "transcript.prompt", &json!({ "id": "compact-mid" })).unwrap();
        assert_eq!(view(&app, &map, &mut md)["focusId"], "compact-mid");
        command(&mut app, "transcript.prompt", &json!({ "id": "c-prompt-1" })).unwrap();
        let first = view(&app, &map, &mut md);
        assert_eq!(first["focusId"], "c-prompt-1");
        command(&mut app, "transcript.prompt", &json!({ "id": "c-prompt-1" })).unwrap();
        let repeated = view(&app, &map, &mut md);
        assert_eq!(repeated["focusId"], first["focusId"]);
        assert_ne!(repeated["focusToken"], first["focusToken"]);
    }

    #[test]
    fn android_projects_wake_control_without_a_live_turn_and_preserves_delivery_and_outcome() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "wake-divider");
        app.ui.platform = hird_core::input::Platform::Android;
        let key = selected_thread(&app).unwrap().clone();
        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let projected = view(&app, &map, &mut md);
        let rows = projected["rows"].as_array().unwrap();
        assert!(app.client.state.transcripts[&key].active_turn.is_none());
        let schedule = "wake-schedule:fixture";
        let delivery = "m_wake_fixture_3";
        let active = &projected["pinnedWake"];
        assert_eq!(active["id"], schedule);
        assert!(rows.iter().any(|row| row == active));
        assert_eq!(active["fallback"]["summary"], "Wake in progress · 1 of 3");
        assert_eq!(active["fallback"]["state"], wake::DELAY_FROM_TURN_END);
        assert_eq!(active["actions"][0]["label"], "Stop");
        assert_eq!(active["actions"][0]["enabled"], true);
        let divider = rows.iter().find(|row| row["id"] == delivery).unwrap();
        assert_eq!(divider["kind"], "wakeDelivery");
        assert!(string(divider, "title").starts_with("Woken by HIRD · 1 of 3"));
        assert_eq!(divider["actions"][0]["id"], "openWakeSchedule");

        let jump = json!({ "id": delivery, "action": "openWakeSchedule", "threadId": key.address() });
        command(&mut app, "transcript.action", &jump).unwrap();
        let focused = view(&app, &map, &mut md);
        assert!(focused["focusId"].is_null());
        assert!(focused["pinnedWake"]["focusToken"].is_string());
        command(&mut app, "transcript.action", &jump).unwrap();
        assert_ne!(view(&app, &map, &mut md)["pinnedWake"]["focusToken"], focused["pinnedWake"]["focusToken"]);
        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        transcript.prompts = serde_json::from_value(json!([{"itemId":"wake-user","title":"Schedule the wake"}])).unwrap();
        command(&mut app, "transcript.prompt", &json!({ "id": "wake-user" })).unwrap();
        assert_eq!(view(&app, &map, &mut md)["focusId"], "wake-user");
        assert!(app.ui.focus_wake.is_none());
        command(&mut app, "transcript.action", &jump).unwrap();
        app.apply(vec![Action::OpenRequest(key.clone())]);
        assert!(app.ui.focus_wake.is_none());

        let now = app.now();
        app.client.state.threads.get_mut(&key).unwrap().summary.wake = None;
        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        transcript.upsert(crate::screenshot::wake_schedule_item("finished", now), transcript.revision + 1);
        let projected = view(&app, &map, &mut md);
        assert!(projected["pinnedWake"].is_null());
        let rows = projected["rows"].as_array().unwrap();
        let ended = rows.iter().position(|row| row["id"] == schedule).unwrap();
        let delivery = rows.iter().position(|row| row["id"] == delivery).unwrap();
        assert!(ended < delivery);
        assert_eq!(rows[ended]["kind"], "wakeOutcome");
        assert_eq!(rows[ended]["title"], "Wake schedule finished · 3 of 3");
        assert_eq!(rows[ended]["actions"], json!([]));
        command(&mut app, "transcript.action", &jump).unwrap();
        assert_eq!(view(&app, &map, &mut md)["focusId"], schedule);
    }

    #[test]
    fn android_wake_delivery_links_to_an_unloaded_outcome_but_a_legacy_orphan_is_plain() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "wake-divider-ended");
        app.ui.platform = hird_core::input::Platform::Android;
        let key = selected_thread(&app).unwrap().clone();
        let now = app.now();
        let delivery = crate::screenshot::wake_delivery_item(now);
        let mut orphan = delivery.clone();
        let ItemBody::Notice(notice) = &mut orphan.body else { unreachable!() };
        notice.details = None;
        orphan.id = "m_wake_unavailable_3".into();
        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        transcript.replace_all(vec![delivery.clone(), orphan.clone()], transcript.revision + 1);
        transcript.older_cursor = Some("history:m_wake_fixture_3".into());
        transcript.prompts = Some(Vec::new());

        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let projected = view(&app, &map, &mut md);
        assert!(projected["pinnedWake"].is_null());
        let rows = projected["rows"].as_array().unwrap();
        let linked = rows.iter().find(|row| row["id"] == delivery.id.as_str()).unwrap();
        let plain = rows.iter().find(|row| row["id"] == orphan.id.as_str()).unwrap();
        assert_eq!(linked["kind"], "wakeDelivery");
        assert_eq!(linked["actions"][0]["id"], "openWakeSchedule");
        assert_eq!(plain["kind"], "wakeDelivery");
        assert_eq!(plain["actions"], json!([]));

        let jump = |id: &ItemId| json!({ "id": id, "action": "openWakeSchedule", "threadId": key.address() });
        assert!(command(&mut app, "transcript.action", &jump(&orphan.id)).is_err());
        command(&mut app, "transcript.action", &jump(&delivery.id)).unwrap();
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(target, method, params)|
            target.as_ref() == Some(&key.target) && method == "thread/read" && params["around"] == "wake-schedule:fixture"));
        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        transcript.replace_all(vec![crate::screenshot::wake_schedule_item("finished", now)], transcript.revision + 1);
        assert_eq!(view(&app, &map, &mut md)["focusId"], "wake-schedule:fixture");
    }

    #[test]
    fn android_wake_stop_uses_the_current_schedule_and_waits_for_the_hub() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "wake-active");
        app.ui.platform = hird_core::input::Platform::Android;
        let key = selected_thread(&app).unwrap().clone();
        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let stop = |id: &str| json!({ "id": id, "action": "stopWakeSchedule", "threadId": key.address() });
        let id = "wake-schedule:fixture";

        app.client.state.hub.reconnecting = true;
        let offline = &view(&app, &map, &mut md)["pinnedWake"];
        assert_eq!(offline["actions"][0]["enabled"], false);
        assert_eq!(offline["actions"][0]["detail"], WAKE_STOP_OFFLINE);
        assert!(command(&mut app, "transcript.action", &stop(id)).is_err());
        app.client.state.hub.reconnecting = false;
        assert!(command(&mut app, "transcript.action", &stop("wake-schedule:previous")).is_err());
        command(&mut app, "transcript.action", &stop(id)).unwrap();
        let requests = app.demo.as_ref().unwrap().requests();
        let calls: Vec<_> = requests.iter().filter(|(_, method, _)| method == "thread/wakeStop").collect();
        assert_eq!(calls.len(), 1);
        let (target, _, params) = calls[0];
        assert_eq!(target.as_ref(), Some(&key.target));
        assert_eq!(params["wakeId"], "fixture");
        assert!(params["opId"].is_string());
        let waiting = &view(&app, &map, &mut md)["pinnedWake"];
        assert_eq!(waiting["id"], id);
        assert_eq!(waiting["title"], "Wake scheduled · in 10 min · 3 times");
        assert_eq!(waiting["status"], "next 16:42 · 1 of 3");
    }

    #[test]
    fn android_confirms_dismissal_and_keeps_the_composer_usable_with_an_orphaned_question() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        app.pump_demo();
        app.demo.as_ref().unwrap().ask_dismissible_question(&key, false);
        app.pump_demo();
        app.client.state.drafts.entry(key.clone()).or_default().text = "Separate message".into();
        let attention = |app: &HirdApp| AttentionMap::compute(&app.client.state);
        let composer = super::super::composer::view(&app, &attention(&app), None);
        assert_eq!(composer["editable"], true);
        assert_eq!(composer["send"]["enabled"], true);
        assert_eq!(composer["send"]["label"], "Send");
        assert!(attention(&app).of(&key).is_some());
        super::super::composer::command(&mut app, "composer.send", &json!({
            "key": hird_core::attachments::DraftRef::Thread(key.clone()).store_key(),
        })).unwrap();
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(_, method, params)|
            method == "turn/start" && params["input"][0]["text"] == "Separate message"));

        let row = |app: &HirdApp| {
            let mut md = super::super::markdown_view::MarkdownView::default();
            conversation(app, &attention(app), &mut md, &key, false)["rows"].as_array().unwrap()
                .iter().find(|row| row["id"] == "dismiss-question").unwrap().clone()
        };
        let click = |app: &mut HirdApp, action| command(app, "transcript.action",
            &json!({ "threadId": key.address(), "id": "dismiss-question", "action": action })).unwrap();
        let sent = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter()
            .filter(|(_, method, _)| method == hird_protocol::methods::names::REQUEST_DISMISS).count();
        let offered = row(&app);
        assert!(offered["actions"].as_array().unwrap().iter().any(|a| a["id"] == "dismissQuestion" && a["enabled"] == true));
        click(&mut app, "confirmQuestionDismissal");
        assert_eq!(sent(&app), 0, "stale or forged confirmation cannot send");
        click(&mut app, "dismissQuestion");
        assert_eq!(row(&app)["dismissalConfirmation"], requests::DISMISS_CONFIRM);
        click(&mut app, "cancelQuestionDismissal");
        assert_eq!(sent(&app), 0);
        assert!(row(&app)["dismissalConfirmation"].is_null());

        click(&mut app, "dismissQuestion");
        click(&mut app, "confirmQuestionDismissal");
        click(&mut app, "confirmQuestionDismissal");
        assert_eq!(sent(&app), 1);
        app.pump_demo();
        let settled = row(&app);
        assert_eq!(settled["kind"], "activity");
        assert_eq!(settled["lead"], requests::DISMISSED);
        assert!(settled["actions"].as_array().is_none_or(Vec::is_empty));
        assert!(attention(&app).of(&key).is_none());
    }

    #[test]
    fn android_stop_to_dismiss_requires_consent_for_the_exact_asking_turn() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        let key = hird_core::demo::threads::billing();
        app.apply(vec![Action::Open(key.clone())]);
        app.demo.as_ref().unwrap().play(hird_core::demo::Scene::QueueWhileRunning);
        app.pump_demo();
        app.demo.as_ref().unwrap().ask_dismissible_question(&key, true);
        app.pump_demo();
        let turn = app.client.state.transcripts[&key].active_turn.clone().unwrap();
        let click = |app: &mut HirdApp, action: &str| command(app, "transcript.action",
            &json!({ "threadId": key.address(), "id": "dismiss-question", "action": action })).unwrap();
        let sent = |app: &HirdApp| app.demo.as_ref().unwrap().requests().into_iter()
            .filter(|(_, method, _)| method == hird_protocol::methods::names::REQUEST_DISMISS)
            .map(|(_, _, params)| params).collect::<Vec<_>>();

        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        // The daemon has already accepted a stop in another window: this window still shows
        // the card until the turn ends, but must not offer its old answer or dismissal buttons.
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        let original = t.item(&"dismiss-question".into()).unwrap().clone();
        let mut waiting = original.clone();
        let ItemBody::Request(r) = &mut waiting.body else { panic!() };
        r.dismissible = Some(false);
        t.upsert(waiting, t.revision + 1);
        let view = conversation(&app, &map, &mut md, &key, false);
        let row = view["rows"].as_array().unwrap().iter().find(|row| row["id"] == "dismiss-question").unwrap();
        assert_eq!(row["status"], requests::DISMISS_STOP_PENDING);
        assert!(row["actions"].as_array().unwrap().is_empty());

        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.upsert(original, t.revision + 1);
        click(&mut app, "dismissQuestion");
        let view = conversation(&app, &map, &mut md, &key, false);
        let row = view["rows"].as_array().unwrap().iter().find(|row| row["id"] == "dismiss-question").unwrap();
        assert_eq!(row["dismissalConfirmation"], requests::DISMISS_STOP_CONFIRM);
        let action = row["actions"].as_array().unwrap().iter().find(|action| action["label"] == requests::DISMISS_AND_STOP).unwrap();
        click(&mut app, "confirmQuestionDismissal");
        click(&mut app, "confirmQuestionDismissalAndStop:another-turn");
        assert!(sent(&app).is_empty(), "a plain confirmation or the wrong turn cannot authorize a stop");
        click(&mut app, action["id"].as_str().unwrap());
        assert_eq!(sent(&app).len(), 1);
        assert_eq!(sent(&app)[0]["stopTurnId"], json!(turn));
    }

    #[test]
    fn android_projects_unknown_items_outside_folds_without_private_payload_fields() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "wake-ended");
        app.ui.platform = hird_core::input::Platform::Android;
        let key = selected_thread(&app).unwrap().clone();
        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        let item = serde_json::from_value(json!({
            "id":"future", "turnId":"wake-request", "status":"deferred",
            "kind":"futureFeature", "publicSummary":"Preparing a snapshot", "secret":"redact-me",
            "publicActions": [
                {"id":"update-42","label":"Update status","kind":"refresh","enabled":true},
                {"id":"choose-42","label":"Choose target","kind":"refresh","enabled":true,"input":"tree"},
            ],
        })).unwrap();
        transcript.upsert(item, transcript.revision + 1);
        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let projected = view(&app, &map, &mut md);
        let row = projected["rows"].as_array().unwrap().iter().find(|row| row["id"] == "future").unwrap();
        assert_eq!(row["fallback"]["summary"], "Preparing a snapshot");
        assert_eq!(row["fallback"]["state"], "deferred");
        assert_eq!(row["actions"][0]["id"], "public:update-42");
        assert_eq!(row["actions"][0]["enabled"], true);
        assert_eq!(row["actions"][1]["enabled"], false);
        assert!(row["actions"][1]["detail"].is_string());
        assert!(!row.to_string().contains("redact-me"));
        for (id, accepted) in [("public:update-42", true), ("public:choose-42", false), ("public:forged", false)] {
            assert_eq!(command(&mut app, "transcript.action", &json!({
                "id": "future", "action": id, "threadId": key.address(), "fallback": true,
            })).is_ok(), accepted);
        }
        assert!(command(&mut app, "transcript.action", &json!({
            "id": "future", "action": "futureUnavailable", "threadId": key.address(), "fallback": true,
        })).is_err());
    }

    #[test]
    fn android_projects_unknown_pending_request_actions_without_exposing_the_answer_payload() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "wake-ended");
        app.ui.platform = hird_core::input::Platform::Android;
        let key = selected_thread(&app).unwrap().clone();
        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        transcript.upsert(serde_json::from_value(json!({
            "id": "future-request-item", "turnId": "wake-request", "status": "inProgress", "kind": "request",
            "requestId": "future-request", "state": "pending", "requestKind": "futureDecision",
            "publicSummary": "Confirm rollout", "private": "hide-me",
            "publicActions": [
                {"id":"go-42","label":"Confirm","kind":"respond","enabled":true,
                    "response":{"requestKind":"futureDecision","token":"opaque-answer-data"}},
                {"id":"wrong-kind","label":"Wrong kind","kind":"respond","enabled":true,
                    "response":{"requestKind":"elsewhere","token":"other"}},
            ],
        })).unwrap(), transcript.revision + 1);
        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let frame = view(&app, &map, &mut md);
        let row = frame["rows"].as_array().unwrap().iter().find(|row| row["id"] == "future-request-item").unwrap();
        assert_eq!(row["fallback"]["summary"], "Confirm rollout");
        let id = string(&row["actions"][0], "id");
        assert!(public_extension::is_response(id));
        assert_eq!(row["actions"][0]["enabled"], true);
        assert_eq!(row["actions"][1]["enabled"], false);
        assert!(!row.to_string().contains("opaque-answer-data") && !row.to_string().contains("hide-me"));
        let action = |id| json!({
            "id": "future-request-item", "action": id, "threadId": key.address(), "fallback": true,
            "response": {"requestKind":"different-answer-from-renderer"},
        });
        assert!(command(&mut app, "transcript.action", &action("public:wrong-kind")).is_err());
        assert!(command(&mut app, "transcript.action", &action("public:go-42")).is_err());
        command(&mut app, "transcript.action", &action(id)).unwrap();
        assert_eq!(app.client.state.transcripts[&key].local_answers[&hird_protocol::RequestId::from("future-request")].summary, "Confirm");
        assert!(command(&mut app, "transcript.action", &action(id)).is_err());
    }

    #[test]
    fn a_click_on_a_superseded_public_response_requires_reviewing_the_new_request() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        crate::screenshot::setup(&mut app, "wake-ended");
        app.ui.platform = hird_core::input::Platform::Android;
        let key = selected_thread(&app).unwrap().clone();
        let request_id = hird_protocol::RequestId::from("fixed-response");
        let item_id = ItemId::from("response-item");
        let offer = |app: &mut HirdApp, label: &str, answer: &str| {
            let revision = app.client.state.next_stamp();
            app.client.state.transcripts.get_mut(&key).unwrap().upsert(serde_json::from_value(json!({
                "id": item_id, "turnId": "wake-request", "status": "inProgress", "kind": "request",
                "requestId": request_id, "state": "pending", "requestKind": "futureDecision",
                "publicSummary": "Review rollout",
                "publicActions": [
                    {"id":"accept","label":label,"kind":"respond","enabled":true,
                        "response":{"requestKind":"futureDecision","decision":answer}},
                    {"id":"refresh","label":"Refresh","kind":"refresh","enabled":true},
                ],
            })).unwrap(), revision);
        };
        let actions = |app: &HirdApp| {
            let map = AttentionMap::compute(&app.client.state);
            let mut md = super::super::markdown_view::MarkdownView::default();
            let frame = view(app, &map, &mut md);
            frame["rows"].as_array().unwrap().iter()
                .find(|row| row["id"] == item_id.as_str()).unwrap()["actions"].clone()
        };
        let click = |app: &mut HirdApp, id: &Value| command(app, "transcript.action", &json!({
            "id": item_id, "action": id, "threadId": key.address(), "fallback": true,
        }));
        offer(&mut app, "Approve rollout", "approve");
        let mut shown = actions(&app);
        for (new_label, new_answer) in [("Confirm rollout", "approve"), ("Confirm rollout", "hold")] {
            offer(&mut app, new_label, new_answer);
            let current = actions(&app);
            assert_ne!(shown[0]["id"], current[0]["id"]);
            assert_eq!(shown[1]["id"], current[1]["id"]);
            assert_eq!(click(&mut app, &shown[0]["id"]).unwrap_err(), STALE_PUBLIC_RESPONSE);
            assert_eq!(app.client.window_notice().unwrap().text, STALE_PUBLIC_RESPONSE);
            let transcript = &app.client.state.transcripts[&key];
            assert!(!transcript.local_answers.contains_key(&request_id));
            assert!(matches!(&transcript.item(&item_id).unwrap().body, ItemBody::Request(request) if request.state == RequestState::Pending));
            shown = current;
        }
        click(&mut app, &shown[0]["id"]).unwrap();
        assert_eq!(app.client.state.transcripts[&key].local_answers[&request_id].summary, "Confirm rollout");
    }

    #[test]
    fn known_form_keeps_its_source_and_message_on_android() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::orchestrator();
        app.apply(vec![Action::Open(key.clone())]);
        app.ui.platform = hird_core::input::Platform::Android;
        let transcript = &app.client.state.transcripts[&key];
        let item: Item = serde_json::from_value(json!({
            "id": "form-item", "kind": "request", "turnId": "turn", "status": "inProgress",
            "requestId": "form", "state": "pending", "requestKind": "form", "source": "Rollout integrator",
            "message": "Choose a region for the rollout",
        })).unwrap();
        let ItemBody::Request(request) = &item.body else { panic!("form fixture") };
        let row = card(&app, &key, &key, transcript, &item, request);
        assert_eq!(row["kind"], "form");
        assert_eq!(row["title"], "Rollout integrator");
        assert!(string(&row, "text").contains("Choose a region for the rollout"));
    }

    #[test]
    fn android_artifact_card_explains_missing_webview_isolation() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::orchestrator();
        app.apply(vec![Action::Open(key.clone())]);
        app.ui.platform = hird_core::input::Platform::Android;
        app.browsers.enable_external_host();
        app.client.state.threads.get_mut(&key).unwrap().summary.artifacts = Some(vec![hird_protocol::GeneratedArtifact {
            inline_preview: None, upload_id: "u_artifact_html_test".into(), size: 8, name: "report.html".into(),
            title: "Report".into(), published_at: None,
        }]);
        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let read = |app: &HirdApp, md: &mut super::super::markdown_view::MarkdownView| {
            view(app, &map, md)["rows"].as_array().unwrap().iter().find(|row| row["kind"] == "artifact").unwrap().clone()
        };
        let row = read(&app, &mut md);
        assert_eq!(row["status"], HTML_UNAVAILABLE);
        assert!(row["actions"].as_array().unwrap().iter().any(|a| a["id"] == "artifactOpen" && a["enabled"] == false));
        assert!(row["actions"].as_array().unwrap().iter().any(|a| a["id"] == "artifactDownload" && a["enabled"] == true));
        let id = string(&row, "id").to_owned();
        app.artifacts.status.insert(id.clone(), "Downloaded".into());
        assert_eq!(read(&app, &mut md)["status"], format!("Downloaded\n{HTML_UNAVAILABLE}"));
        app.artifacts.status.remove(&id);
        app.browsers.external.as_mut().unwrap().isolated_html = true;
        let row = read(&app, &mut md);
        assert!(row["status"].is_null());
        assert!(row["actions"].as_array().unwrap().iter().any(|a| a["id"] == "artifactOpen" && a["enabled"] == true));
    }

    #[test]
    fn artifact_cards_route_to_the_original_worker_from_each_ancestor() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let root = hird_core::demo::threads::orchestrator();
        let parent = hird_core::demo::threads::search();
        let worker = hird_core::demo::threads::index();
        app.apply(vec![Action::Open(root.clone())]);
        app.pump_demo();
        app.zone = hird_core::time::Zone::new(-3 * 3600);
        let artifact = hird_protocol::GeneratedArtifact {
            inline_preview: None,
            upload_id: "u_artifact_md_test".into(), size: 8, name: "report.md".into(), title: "Report".into(),
            published_at: Some("2026-11-25T18:34:00Z".into()),
        };
        app.client.state.threads.get_mut(&worker).unwrap().summary.artifacts = Some(vec![artifact]);
        let mut md = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let mut ids = Vec::new();
        for key in [&worker, &parent, &root] {
            let view = conversation(&app, &map, &mut md, key, false);
            let rows: Vec<_> = view["rows"].as_array().unwrap().iter().filter(|row| row["kind"] == "artifact").collect();
            assert_eq!(rows.len(), 1);
            let row = rows[0];
            assert_eq!(row["publishedAt"], "2026-11-25 · 15:34");
            ids.push(row["id"].clone());
            assert_eq!(row["actions"][0]["id"], "artifactDownload");
            assert_eq!(row["actions"][1]["id"], "artifactOpen");
            assert!(row["actions"].as_array().unwrap().iter().any(|a| a["id"] == "artifactMarkdown" && a["enabled"] == true));
            assert_eq!(row["actions"].as_array().unwrap().last().unwrap()["id"], "artifactDismiss");
            if key != &worker { assert!(row["text"].as_str().unwrap().contains("index-rebuild")); }
        }
        assert!(ids.windows(2).all(|pair| pair[0] == pair[1]));
        command(&mut app, "transcript.action", &json!({"threadId": root.address(), "id": ids[0], "action": "artifactDownload"})).unwrap();
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(target, method, p)| target.as_ref() == Some(&worker.target)
            && method == "upload/read" && p["uploadId"] == "u_artifact_md_test"));
        command(&mut app, "transcript.action", &json!({"threadId": root.address(), "id": ids[0], "action": "artifactDismiss"})).unwrap();
        for (key, visible) in [(&root, false), (&parent, true), (&worker, true)] {
            let view = conversation(&app, &map, &mut md, key, false);
            assert_eq!(view["rows"].as_array().unwrap().iter().any(|row| row["kind"] == "artifact"), visible);
        }
        let key = hird_core::prefs::keys::DISMISSED_ARTIFACTS;
        let mut stored = hird_core::prefs::UiPrefs::default();
        stored.load(key, &app.ui.prefs().value(key));
        assert_eq!(stored.dismissed_artifacts, app.ui.dismissed_artifacts);
    }

    #[test]
    fn android_answers_browser_permission_on_a_worker_copy() {
        let mut app = crate::app::tests::demo_app(&egui::Context::default());
        let root = hird_core::demo::threads::orchestrator();
        let worker = hird_core::demo::threads::users();
        app.ui.platform = hird_core::input::Platform::Android;
        app.apply(vec![Action::Scene(hird_core::demo::Scene::BrowserPermission)]);
        app.pump_demo();
        app.apply(vec![Action::Open(root.clone())]);
        app.client.set_showing(vec![root.clone()]);
        app.pump_demo();
        assert!(hird_core::queue::composer_guard(&app.client.state, &worker).is_none());
        let id = hird_core::copies::copy_id(&worker, &"u-browser".into());
        command(&mut app, "transcript.action", &json!({
            "threadId": root.address(), "id": id, "action": "browser:allow"
        })).unwrap();
        let request = app.client.state.transcripts[&worker].item(&"u-browser".into()).unwrap();
        assert!(matches!(&request.body, ItemBody::Request(r) if r.state == RequestState::Submitted || r.state == RequestState::Resolved));
        assert_eq!(app.client.state.selected_thread(), Some(&root));
    }

    #[test]
    fn mirrored_approval_action_uses_worker_and_returns_focus_to_copy() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let root = hird_core::demo::threads::orchestrator();
        let worker = hird_core::demo::threads::index();
        app.apply(vec![Action::Open(root.clone())]);
        app.client.set_showing(vec![root.clone()]);
        app.pump_demo();
        app.ui.platform = hird_core::input::Platform::Android;
        app.client.state.hub.thread_wake = true;
        app.client.state.threads.get_mut(&root).unwrap().summary.wake = Some(hird_protocol::ThreadWake {
            id: "schedule".into(), remaining: 1, total: 1, queued: false, next_fire_at: None, reason: None,
        });
        app.ui.focus_wake = Some((root.clone(), "schedule".into()));
        app.apply(vec![Action::OpenRequest(worker.clone())]);
        assert!(app.ui.focus_wake.is_none());
        let map = AttentionMap::compute(&app.client.state);
        let mut md = super::super::markdown_view::MarkdownView::default();
        let view = view(&app, &map, &mut md);
        let id = hird_core::copies::copy_id(&worker, &"i3".into());
        let row = view["rows"].as_array().unwrap().iter().find(|row| row["id"] == id.as_str()).unwrap();
        assert_eq!(row["requestLocation"]["target"], worker.target.as_str());
        assert_eq!(row["taskPeer"]["heading"], "From index-rebuild · Claude on gpu-box");
        assert_eq!(row["taskPeer"]["label"], "Open");
        assert_eq!(row["taskPeer"]["inlineName"], "index-rebuild");
        assert_eq!(row["taskPeer"]["suffix"], " · Claude on gpu-box");
        assert_eq!(view["focusId"], id.as_str());
        assert_eq!(app.ui.focus_card.as_ref(), Some(&id));
        command(&mut app, "transcript.action", &json!({"threadId":root.address(),"id":id,"action":"approval:allow"})).unwrap();
        let request = app.client.state.transcripts[&worker].item(&"i3".into()).unwrap();
        assert!(matches!(&request.body, ItemBody::Request(r) if r.state == RequestState::Submitted || r.state == RequestState::Resolved));
        assert_eq!(app.client.state.selected_thread(), Some(&root));
    }

    #[test]
    fn workflow_card_has_one_confirmed_action_at_the_tool_call() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::orchestrator();
        app.apply(vec![Action::Open(key.clone())]);
        app.pump_demo();
        let item: Item = serde_json::from_value(json!({
            "id": "workflow-tool", "turnId": "turn", "kind": "toolCall", "tool": "other",
            "title": "Workflow", "status": "completed", "workflow": {
                "name": "Verify", "description": "Run two checks", "state": "running", "canStop": true,
                "phases": [{"label": "Review", "agents": [{"label": "Check", "state": "done", "durationMs": 1200}]}],
            },
        })).unwrap();
        let mut md = super::super::markdown_view::MarkdownView::default();
        let present = |app: &HirdApp, md: &mut super::super::markdown_view::MarkdownView| {
            let view = conversation(app, &AttentionMap::compute(&app.client.state), md, &key, false);
            view["rows"].as_array().unwrap().iter().find(|row| row["id"] == "workflow-tool").unwrap().clone()
        };
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.control = Some(hird_protocol::Control::Free);
        t.effective = Some(serde_json::from_value(json!({"capabilities":["workflowCards"], "imageInput":"unknown"})).unwrap());
        t.replace_all(vec![item], 106);
        let initial = present(&app, &mut md);
        assert_eq!(initial["kind"], "workflow");
        assert_eq!(initial["title"], "Verify");
        assert_eq!(initial["phases"][0]["agents"][0]["summary"], "Done · 1.2 s");
        assert!(initial.get("copyText").is_none() && initial.get("pills").is_none());
        assert_eq!(initial["actions"].as_array().unwrap().len(), 1);
        assert_eq!(initial["actions"][0]["id"], "confirmWorkflowStop");
        let click = |app: &mut HirdApp, action| command(app, "transcript.action",
            &json!({"threadId": key.address(), "id": "workflow-tool", "action": action})).unwrap();
        click(&mut app, "stopWorkflow");
        assert!(!app.demo.as_ref().unwrap().requests().iter().any(|(_, method, _)| method == "workflow/stop"));
        click(&mut app, "confirmWorkflowStop");
        let confirm = present(&app, &mut md);
        assert_eq!(confirm["actions"][0]["id"], "stopWorkflow");
        click(&mut app, "stopWorkflow");
        assert!(app.demo.as_ref().unwrap().requests().iter().any(|(target, method, params)|
            target.as_ref() == Some(&key.target) && method == "workflow/stop" && params["itemId"] == "workflow-tool"));
    }

    #[test]
    fn streamed_item_patches_preserve_row_identity_and_order() {
        let old = json!({ "threadId": "local/a", "rows": [
            { "id": "user", "text": "hello" }, { "id": "agent", "text": "hel" },
        ] });
        let mut new = json!({ "threadId": "local/a", "rows": [
            { "id": "user", "text": "hello" }, { "id": "agent", "text": "hello" },
        ] });
        diff(&old, &mut new);
        assert_eq!(
            new["rowChanges"],
            json!({
                "rows": [{ "id": "agent", "text": "hello" }], "order": null,
            })
        );
        assert!(new.get("rows").is_none());
    }

    #[test]
    fn approval_cards_show_the_reason_and_an_automatic_approval_is_a_quiet_line() {
        use hird_protocol::{ApprovalAnswer, ApprovalDecision, ApprovalKind, ApprovalRequest, AnsweredBy, AutomaticResolution, DecisionKind, ModeId, RequestId, RequestResolution};
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let transcript = app.client.state.transcripts.get(&key).unwrap();
        let mut item = transcript.items()[0].clone();
        let mut request = RequestItem {
            dismiss_stops_turn: None,
            dismissible: None,
            request_id: RequestId::new("r-auto"),
            blocking: true,
            state: RequestState::Pending,
            resolution: None,
            body: RequestBody::Approval(ApprovalRequest {
                approval_kind: ApprovalKind::Command,
                command_explanation: Some("Starts a 30-second wait in the background.".into()),
                title: "Run `setsid sleep 30 &`".into(),
                command: Some("setsid sleep 30 &".into()),
                cwd: None,
                changes: vec![],
                scope: None,
                reason: Some("What 'setsid' starts can't be checked before it runs".into()),
                decisions: vec![ApprovalDecision { id: "allow".into(), label: "Allow once".into(), kind: DecisionKind::Allow, description: None, accepts_reason: false }],
                details: Some(json!({ "tool": "Bash" })),
            }),
        };
        item.body = ItemBody::Request(request.clone());
        let map = AttentionMap::compute(&app.client.state);
        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let card = render(&app, &map, &key, transcript, &item, &mut markdown, false).unwrap();
        assert_eq!(card["kind"], "approval");
        assert_eq!(card["title"], "Run a command");
        let lines = card["approval"]["lines"].as_array().unwrap();
        let command = lines.iter().find(|line| line["kind"] == "command").unwrap();
        assert_eq!(command["text"], "setsid sleep 30 &");
        assert!(command["fold"].is_null());
        let explanation = lines.iter().find(|line| line["kind"] == "explanation").unwrap();
        assert_eq!(explanation["label"], requests::EXPLANATION_LABEL);
        assert_eq!(explanation["text"], "Starts a 30-second wait in the background.");
        assert!(lines.iter().any(|line| line["text"].as_str().is_some_and(|text| text.contains("What 'setsid' starts can't be checked before it runs"))));


        request.state = RequestState::Resolved;
        request.resolution = Some(RequestResolution {
            by: AnsweredBy::Hirdd,
            client_id: None,
            client_host: None,
            answer: Some(RequestResponse::Approval(ApprovalAnswer { decision: "allow".into(), reason: None })),
            at: None,
            automatic: Some(AutomaticResolution { mode: ModeId::new("bypassPermissions"), mode_name: Some("Bypass permissions".into()) }),
        });
        item.body = ItemBody::Request(request);
        let row = render(&app, &map, &key, transcript, &item, &mut markdown, false).unwrap();
        assert_eq!(row["kind"], "activity");
        assert_eq!(row["lead"], "Approved automatically · thread in Bypass permissions: Bash setsid sleep 30 &");
        assert_eq!(row["detail"], "Reason: What 'setsid' starts can't be checked before it runs\nsetsid sleep 30 &");
        assert!(row.get("actions").is_none(), "no buttons");
    }

    #[test]
    fn command_header_is_one_line_and_details_keep_the_full_command() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let transcript = app.client.state.transcripts.get(&key).unwrap();
        let mut item = transcript.items().iter()
            .find(|item| matches!(&item.body, ItemBody::ToolCall(tool) if tool.tool == ToolKind::Command))
            .unwrap().clone();
        let command = "cat <<'EOF'\r\n\tHello\nEOF";
        let ItemBody::ToolCall(tool) = &mut item.body else { unreachable!() };
        tool.title = command.to_owned();
        tool.input = None;
        tool.cwd = None;
        tool.output.clear();
        tool.output_truncated = false;
        tool.exit_code = None;
        item.status = ItemStatus::Completed;

        let map = AttentionMap::compute(&app.client.state);
        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let row = render(&app, &map, &key, transcript, &item, &mut markdown, false).unwrap();
        assert_eq!(row["lead"], "cat <<'EOF' Hello EOF");
        assert_eq!(row["parts"], json!([{ "kind": "command", "text": command }]));

        let ItemBody::ToolCall(tool) = &mut item.body else { unreachable!() };
        tool.title = "Read skill instructions".to_owned();
        tool.input = Some(json!({ "command": command }));
        tool.output = "Hello\n".to_owned();
        tool.output_truncated = true;
        tool.output_bytes = Some(4096);
        tool.exit_code = Some(0);
        let row = render(&app, &map, &key, transcript, &item, &mut markdown, false).unwrap();
        assert_eq!(row["lead"], "Read skill instructions");
        assert_eq!(row["parts"][0]["text"], command);
        assert_eq!(row["parts"][1]["text"], "Hello\n");
        assert_eq!(row["parts"][2]["text"], "Output is longer (4096 bytes). The rest is on the target.");
        assert_eq!(row["parts"][3], json!({ "kind": "text", "text": "Success", "tone": "success" }));

        let ItemBody::ToolCall(tool) = &mut item.body else { unreachable!() };
        tool.exit_code = Some(2);
        tool.images.push(hird_protocol::ToolImage { upload_id: hird_protocol::UploadId::new("u_tool_image"), name: "Result image".into(), incidental: false });
        item.status = ItemStatus::Failed;
        let row = render(&app, &map, &key, transcript, &item, &mut markdown, false).unwrap();
        assert_eq!(row["parts"][3], json!({ "kind": "text", "text": "Failed (exit 2)", "tone": "error" }));
        assert_eq!(row["parts"][4]["kind"], "image");
        assert_eq!(row["parts"][4]["action"]["id"], "openImage:0");
        assert_eq!(row["parts"][4]["request"]["id"], "previewImage:0");
    }

    #[test]
    fn readable_thought_has_no_individual_disclosure() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let map = AttentionMap::compute(&app.client.state);
        command(&mut app, "transcript.action", &json!({ "id": "parser-1", "action": "toggleWorked" })).unwrap();
        command(&mut app, "transcript.action", &json!({ "id": "parser-3", "action": "toggleRun" })).unwrap();
        // A stale renderer command cannot close a readable thought.
        command(&mut app, "transcript.action", &json!({ "id": "parser-11", "action": "toggleActivity" })).unwrap();
        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let frame = view(&app, &map, &mut markdown);
        let row = frame["rows"].as_array().unwrap().iter().find(|row| row["id"] == "parser-11").unwrap();
        // Its words after the brain mark, no title (thoughts-split-groups).
        assert_eq!(row["thought"], true);
        assert_eq!(row["icon"], "brain");
        assert!(row["lead"].is_null());
        assert!(row["message"].as_str().is_some_and(|text| !text.is_empty()));
        assert!(row["activityToggle"].is_null());
        assert!(row["stepLabel"].is_null());
    }

    #[test]
    fn android_tool_frame_reveals_raw_only_after_the_menu_action() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.ui.platform = hird_core::input::Platform::Android;
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        command(&mut app, "transcript.action", &json!({ "id": "parser-1", "action": "toggleWorked" })).unwrap();

        command(&mut app, "transcript.action", &json!({ "id": "parser-3", "action": "toggleRun" })).unwrap();

        let mut raw = |app: &HirdApp| {
            let frame = view(app, &map, &mut markdown);
            let rows = frame["rows"].as_array().unwrap();
            assert!(rows.iter().any(|row| row["kind"] == "worked" && string(row, "lead").contains(" step")));
            let row = rows.iter().find(|row| row["id"] == "parser-3").unwrap();
            assert_eq!(row["stepLabel"], "3 lines");
            assert!(row["fallback"]["actions"].as_array().unwrap()
                .iter().any(|action| action == &row["rawTool"]["menu"][0]));
            row["rawTool"].clone()
        };
        let initial = raw(&app);
        assert_eq!(initial["menu"][0]["label"], "Show raw");
        assert_eq!(initial["menu"][0]["enabled"], true);
        assert!(initial["parts"].is_null());
        let action = json!({ "id": initial["itemId"], "action": initial["menu"][0]["id"] });
        command(&mut app, "transcript.action", &action).unwrap();
        let open = raw(&app);
        assert_eq!(open["menu"][0]["label"], "Hide raw");
        assert!(open["parts"].as_array().unwrap().iter().any(|part| part["text"] == "a.frm\nb.frm\nc.frm"));
        command(&mut app, "transcript.action", &action).unwrap();
        assert_eq!(raw(&app), initial);
    }

    #[test]
    fn file_diff_excerpt_reveals_only_the_requested_files_remaining_hunks() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let transcript = app.client.state.transcripts.get_mut(&key).unwrap();
        let mut item = transcript.items().iter()
            .find(|item| matches!(&item.body, ItemBody::ToolCall(tool) if tool.tool == ToolKind::Command))
            .unwrap().clone();
        let first = format!("--- a/first\n+++ b/first\n@@ -1,40 +1,40 @@\n{}@@ -50 +50 @@\n-before\n+after\n", " context\n".repeat(40));
        let second = "--- a/second\n+++ b/second\n@@ -1 +1 @@\n-second before\n+second after\n";
        let ItemBody::ToolCall(tool) = &mut item.body else { unreachable!() };
        tool.tool = ToolKind::FileChange;
        tool.output = format!("{first}{second}");
        tool.exit_code = None;
        item.status = ItemStatus::Completed;
        transcript.upsert(item.clone(), 99);
        transcript.active_turn = Some(item.turn_id.clone());

        let map = AttentionMap::compute(&app.client.state);
        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let action = |action_id| json!({ "id": item.id, "action": action_id });
        command(&mut app, "transcript.action", &action("toggleFile:0")).unwrap();
        let mut files = |app: &HirdApp| {
            let mut projection = view(app, &map, &mut markdown);
            projection["rows"].as_array_mut().unwrap().drain(..)
                .filter(|row| row["actionId"] == item.id.as_str() && row["kind"] == "tool")
                .collect::<Vec<_>>()
        };
        let initial = files(&app);
        assert_eq!(initial.len(), 2);
        let row = &initial[0];
        assert_eq!(row["lead"], "Edited first");
        assert_eq!(row["added"], "+1");
        assert_eq!(row["removed"], "−1");
        assert_eq!(row["activityOpen"], true);
        assert_eq!(initial[1]["lead"], "Edited second");
        assert_ne!(row["id"], initial[1]["id"]);
        assert_eq!(row["restAction"]["label"], "Show the rest (3 more lines)");
        assert_eq!(row["parts"][0]["blocks"]["copyText"], first.strip_suffix('\n').unwrap());
        assert!(!string(&row["parts"][0], "text").contains("+after"));
        assert_eq!(initial[1]["activityOpen"], false);

        command(&mut app, "transcript.action", &action("showDiffRest:0")).unwrap();
        let revealed = files(&app);
        let row = &revealed[0];
        assert!(row.get("restAction").is_none());
        assert!(string(&row["parts"][0], "text").contains("+after"));
        assert_eq!(revealed[1]["activityOpen"], false);

        let second_action = string(&revealed[1]["activityToggle"], "id");
        command(&mut app, "transcript.action", &action(second_action)).unwrap();
        let both = files(&app);
        assert_eq!(both[0]["activityOpen"], true);
        assert_eq!(both[1]["activityOpen"], true);
        assert!(string(&both[1]["parts"][0], "text").contains("+second after"));
    }

    #[test]
    fn a_script_group_row_has_the_prompt_and_its_failures_apart() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        let mut items = t.items().to_vec();
        if let Some(item) = items.iter_mut().find(|item| item.id.as_str() == "parser-6") {
            item.status = ItemStatus::Failed;
        }
        t.replace_all(items, 99);
        t.active_turn = Some(TurnId::from("p-t1"));
        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let view = view(&app, &map, &mut markdown);
        let ids: Vec<_> = view["rows"].as_array().unwrap().iter().map(|row| format!("{} {}", row["id"], row["lead"])).collect();
        let row = view["rows"].as_array().unwrap().iter().find(|row| row["id"] == "~run:parser-3").cloned().unwrap_or_else(|| panic!("{ids:#?}"));
        // The silent 6 s pause is no line, so it no longer splits the scripts: all five.
        assert_eq!(row["lead"], "Ran 5 bash scripts");
        assert_eq!(row["failures"], "1 failed");
        assert_eq!(row["icon"], "terminal");
        assert_eq!(row["tone"], "muted");
        assert_eq!(row["copyText"], "Ran 5 bash scripts · 1 failed");
        assert_eq!(row["groupOpen"], false);
    }

    #[test]
    fn failed_tool_calls_stay_visible_between_independently_folded_groups() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        let mut items = t.items().to_vec();
        let command_index = items.iter().position(|item| matches!(&item.body,
            ItemBody::ToolCall(tool) if tool.tool == hird_protocol::ToolKind::Command)).unwrap();
        let commands: Vec<_> = (0..17).map(|n| {
            let mut item = items[command_index].clone();
            item.id = format!("command-{n}").into();
            if n == 0 || n == 8 {
                item.status = ItemStatus::Failed;
            }
            // Not shell commands, which would fold as one script group (P752): only the
            // failed one at 8 is.
            if n != 8 && let ItemBody::ToolCall(tool) = &mut item.body {
                tool.tool = ToolKind::Other;
            }
            if n == 0 {
                let ItemBody::ToolCall(tool) = &mut item.body else { unreachable!() };
                tool.tool = ToolKind::Other;
                tool.title = "node_repl.js".into();
                tool.exit_code = None;
                tool.output = "JavaScript error".into();
            }
            item
        }).collect();
        items.splice(command_index..command_index, commands);
        t.replace_all(items, 99);
        t.active_turn = Some(TurnId::from("p-t1"));

        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let initial = view(&app, &map, &mut markdown);
        let rows = initial["rows"].as_array().unwrap();
        let node_error = rows.iter().position(|row| row["id"] == "command-0").unwrap();
        let error = rows.iter().position(|row| row["id"] == "command-8").unwrap();
        assert_eq!(rows[node_error]["tone"], "error");
        assert_eq!(rows[node_error]["activityToggle"]["enabled"], true);
        assert!(rows[node_error]["foldRun"].is_null());
        assert_eq!(error, node_error + 2);
        assert_eq!(rows[error]["tone"], "error");
        assert_eq!(rows[error - 1]["actionId"], "command-1");
        assert_eq!(rows[error - 1]["lead"], "7 steps · 7 tools");
        assert_eq!(rows[error - 1]["tone"], "muted");
        assert_eq!(rows[error + 1]["actionId"], "command-9");
        assert_eq!(rows[error - 1]["groupOpen"], false);
        assert_eq!(rows[error + 1]["groupOpen"], false);

        command(&mut app, "transcript.action", &json!({ "id": "command-1", "action": "toggleRun" })).unwrap();
        let open = view(&app, &map, &mut markdown);
        let rows = open["rows"].as_array().unwrap();
        assert!(rows.iter().any(|row| row["id"] == "command-7"));
        assert!(rows.iter().any(|row| row["id"] == "command-8"));
        assert!(!rows.iter().any(|row| row["id"] == "command-10"));
        assert!(rows.iter().filter(|row| row["id"] == "command-0" || row["id"] == "command-8")
            .all(|row| row["foldRun"].is_null()));
    }

    #[test]
    fn finished_turn_keeps_errors_and_file_summary_and_restores_hidden_anchor() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let key = hird_core::demo::threads::parser();
        app.apply(vec![Action::Open(key.clone())]);
        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        let mut items = t.items().to_vec();
        let file_change = items.iter_mut().find(|item| item.id.as_str() == "parser-3").unwrap();
        let ItemBody::ToolCall(tool) = &mut file_change.body else { unreachable!() };
        tool.tool = ToolKind::FileChange;
        tool.exit_code = None;
        tool.output = ["first", "second"].map(|path| {
            format!("--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-before\n+after\n")
        }).concat();
        let failed_tool = items.iter_mut().find(|item| item.id.as_str() == "parser-4").unwrap();
        failed_tool.status = ItemStatus::Failed;
        let ItemBody::ToolCall(tool) = &mut failed_tool.body else { unreachable!() };
        tool.tool = ToolKind::Other;
        tool.exit_code = None;
        t.replace_all(items, 99);

        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let map = AttentionMap::compute(&app.client.state);
        let act = |id, action| json!({ "threadId": key.address(), "id": id, "action": action });
        let read = |app: &HirdApp, markdown: &mut super::super::markdown_view::MarkdownView| view(app, &map, markdown);
        app.ui.restore = Some(hird_core::history::Anchor { item: ItemId::from("parser-6"), offset: 12.0 });
        let initial = read(&app, &mut markdown);
        let rows = initial["rows"].as_array().unwrap();
        let ids: Vec<_> = rows.iter().map(|row| string(row, "id")).collect();
        assert_eq!(ids, ["parser-1", "~worked:p-t1", "parser-4", "parser-12", "~changes:p-t1"]);
        assert!(string(&rows[1], "lead").starts_with("Worked for "));
        assert_eq!(rows[2]["tone"], "error");
        assert_eq!(rows[4]["lead"], "Changed 2 files");
        assert_eq!(rows[4]["tail"], "show all");
        assert_eq!(initial["anchor"], json!({ "id": "~worked:p-t1", "offset": 0 }));

        command(&mut app, "transcript.action", &act("parser-3", "toggleTurnChanges")).unwrap();
        let opened = read(&app, &mut markdown);
        let rows = opened["rows"].as_array().unwrap();
        assert_eq!(rows[1]["groupOpen"], true);
        for id in ["parser-3", "~file:1:parser-3"] {
            assert!(rows.iter().any(|row| row["id"] == id && row["activityOpen"] == true));
        }
        assert_eq!(rows.last().unwrap()["tail"], "hide all");
        command(&mut app, "transcript.action", &act("parser-3", "toggleTurnChanges")).unwrap();
        assert_eq!(read(&app, &mut markdown)["rows"], initial["rows"]);

        app.apply(vec![Action::OpenAt(key.clone(), Some(ItemId::from("parser-6")))]);
        let focused = read(&app, &mut markdown);
        assert_eq!(focused["focusId"], "parser-6");
        assert!(focused["rows"].as_array().unwrap().iter().any(|row| row["id"] == "parser-6"));
        command(&mut app, "transcript.action", &act("parser-1", "toggleWorked")).unwrap();
        assert_eq!(read(&app, &mut markdown)["rows"], initial["rows"]);
        command(&mut app, "transcript.action", &act("parser-1", "toggleWorked")).unwrap();
        let reopened = read(&app, &mut markdown);
        let reopened_rows = reopened["rows"].as_array().unwrap();
        assert_eq!(reopened_rows[1]["groupOpen"], true);
        assert!(reopened_rows.iter().any(|row| row["id"] == "parser-3" && row["workedGroup"] == "~worked:p-t1"),
            "work rows carry their open workedGroup id");
        assert!(reopened_rows.iter().any(|row| row["id"] == "parser-12" && row["workedGroup"].is_null()),
            "the final prose sits outside the workedGroup");
        assert!(reopened_rows.iter().any(|row| row["id"] == "~changes:p-t1" && row["workedGroup"].is_null()),
            "the turn changes footer sits outside the workedGroup");

        let t = app.client.state.transcripts.get_mut(&key).unwrap();
        t.turns.entry(TurnId::from("p-t1")).or_default().ended = Some(turns::TurnEnd {
            status: hird_protocol::TurnStatus::Failed,
            at: None,
            error: Some("Turn failed".to_owned()),
        });
        command(&mut app, "transcript.action", &act("parser-1", "toggleWorked")).unwrap();
        let failed = read(&app, &mut markdown);
        assert_eq!(failed["rows"][1]["groupOpen"], false);
        assert_eq!(failed["rows"][1]["tone"], "error");
        assert_eq!(failed["rows"][1]["groupError"], "Turn failed");
    }

    #[test]
    fn prose_agent_references_resolve_to_their_target_and_open_it() {
        use hird_core::demo::threads;
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        let caller = threads::parser();
        let source = threads::index();
        let thread_id = "hird-938d6e2c-6036-81e8-859f-147ae73249e8";
        let peer = ThreadKey::new(source.target.clone(), thread_id);
        let record = app.client.state.threads[&source].clone();
        app.client.state.threads.insert(peer.clone(), record);
        app.apply(vec![Action::Open(caller.clone())]);
        let text = format!("Endereço `{}` e `{thread_id}`, depois.", peer.address());
        let mut markdown = super::super::markdown_view::MarkdownView::default();
        let mut blocks = markdown.blocks(&"prose".into(), "text", &text, false, true);
        prose_references(&app, &AttentionMap::compute(&app.client.state), &caller, &mut blocks);
        let spans = blocks[0]["spans"].as_array().unwrap();
        let references: Vec<_> = spans.iter().filter_map(|span| span["pill"]["id"].as_str()).collect();
        let action = format!("openReference:{}", peer.address());
        assert_eq!(references, [action.as_str(), action.as_str()]);
        assert!(agentcall::references(&app.client.state, &caller, &format!("missing/{thread_id}")).is_empty());
        assert!(agentcall::references(&app.client.state, &caller, &format!("{thread_id}extra")).is_empty());
        let item = app.client.state.transcripts[&caller].items()[0].id.clone();
        command(&mut app, "transcript.action", &json!({ "threadId": caller.address(), "id": item, "action": action })).unwrap();
        assert_eq!(app.client.state.selected_thread(), Some(&peer));
    }

    #[test]
    fn changed_conversations_send_a_full_transcript() {
        let old = json!({ "threadId": "local/a", "rows": [{ "id": "item", "text": "first" }] });
        let mut new =
            json!({ "threadId": "local/b", "rows": [{ "id": "item", "text": "second" }] });
        diff(&old, &mut new);
        assert!(new.get("rowChanges").is_none());
        assert_eq!(new["rows"][0]["text"], "second");
    }
}

#[cfg(test)]
pub(super) fn render_for_tests(app: &HirdApp, map: &AttentionMap, key: &ThreadKey, transcript: &Transcript, item: &Item, markdown: &mut super::markdown_view::MarkdownView) -> Option<Value> {
    render(app, map, key, transcript, item, markdown, false)
}
