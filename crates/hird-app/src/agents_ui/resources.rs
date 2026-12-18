//! Hardware for the selected target and its Windows host, when the configured route identifies one.
use super::*;
use hird_core::state::{AppState, TargetRecord};
use hird_protocol::attach::{HubKind, SshWslHop, TargetTransport};
use serde_json::{Value, json};

fn platform<'a>(state: &AppState, target: &'a TargetRecord) -> &'a str {
    let sample = target.telemetry.as_ref().map(|(_, s)| s);
    match &target.entry.transport {
        TargetTransport::WindowsInterop(_) => "windows",
        TargetTransport::Wsl(_) => "wsl",
        TargetTransport::Tailnet(t) if t.wsl.is_some() => "wsl",
        TargetTransport::Tailnet(t) if t.windows.is_some() => "windows",
        TargetTransport::Ssh(s) if let Some(via) = &s.via => match &via.hop {
            SshWslHop::WindowsInterop(_) => "windows",
            _ => "wsl",
        },
        TargetTransport::Local(_) if state.hub.hub_kind == Some(HubKind::Windows) => "windows",
        TargetTransport::Local(_)
            if state.hub.hub_kind == Some(HubKind::Wsl)
                || state
                    .targets
                    .iter()
                    .any(|t| matches!(t.entry.transport, TargetTransport::WindowsInterop(_))) =>
        {
            "wsl"
        }
        _ => sample
            .and_then(|s| s.platform.as_deref())
            .unwrap_or_else(|| match sample.map(|s| s.cpu_kind.as_str()) {
                Some("queueEstimate") => "windows",
                Some("psi") => "linux",
                _ => "unknown",
            }),
    }
}

fn windows_host<'a>(state: &'a AppState, target: &TargetRecord) -> Option<&'a TargetRecord> {
    if platform(state, target) != "wsl" {
        return None;
    }
    state.targets.iter().find(|candidate| {
        match (&target.entry.transport, &candidate.entry.transport) {
            (
                TargetTransport::Wsl(_) | TargetTransport::Local(_),
                TargetTransport::WindowsInterop(_),
            ) => true,
            (TargetTransport::Wsl(_), TargetTransport::Local(_)) => {
                platform(state, candidate) == "windows"
            }
            // A distro and its PC over Tailscale share the PC's node.
            (TargetTransport::Tailnet(guest), TargetTransport::Tailnet(host)) => {
                guest.wsl.is_some() && !host.behind_node() && guest.node == host.node
            }
            (TargetTransport::Ssh(guest), TargetTransport::Ssh(host)) => guest
                .via
                .as_ref()
                .zip(host.via.as_ref())
                .is_some_and(|(g, h)| {
                    guest.host == host.host
                        && guest.port == host.port
                        && g.identity == h.identity
                        && matches!(h.hop, SshWslHop::WindowsInterop(_))
                }),
            _ => false,
        }
    })
}

pub(crate) fn telemetry_view(app: &HirdApp, key: &hird_core::ThreadKey) -> Value {
    let state = &app.client.state;
    let Some(target) = state.target(&key.target) else {
        return Value::Null;
    };
    let summary = state.summary(key);
    let project = summary
        .and_then(|s| s.project.as_ref())
        .map(|p| p.path.as_str())
        .or_else(|| summary.map(|s| s.cwd.as_str()))
        .unwrap_or("");
    let worktree = summary
        .and_then(|s| s.worktree.as_ref())
        .map(|w| w.path.as_str());
    let mut view = snapshot(app, target, project, worktree);
    view["targetId"] = json!(target.entry.id);
    if let Some(host) = windows_host(state, target) {
        view["host"] = snapshot(app, host, "", None);
    }
    view
}

fn snapshot(
    app: &HirdApp,
    target: &TargetRecord,
    project_path: &str,
    worktree_path: Option<&str>,
) -> Value {
    let name = target.entry.name.as_str();
    let platform = platform(&app.client.state, target);
    let Some((received, sample)) = target.telemetry.as_ref().filter(|(received, _)| {
        target.connected()
            && app.client.state.hub.attached
            && !app.client.state.hub.reconnecting
            && received.elapsed() < hird_protocol::attach::TELEMETRY_STALE
    }) else {
        return json!({"name":name,"platform":platform,"available":false,"cpu":"—","ram":"—","disk":"—","volumes":[]});
    };
    app.ctx.request_repaint_after(
        hird_protocol::attach::TELEMETRY_STALE.saturating_sub(received.elapsed()),
    );
    let percent = |n: u64, total: u64| {
        if total > 0 {
            100.0 * n as f64 / total as f64
        } else {
            0.0
        }
    };
    let capacity = |n: u64| format!("{:.1} GiB", n as f64 / 1073741824.0);

    let normalized = |path: &str| {
        if path.contains(':') || path.starts_with('\\') {
            path.replace('\\', "/").to_lowercase()
        } else {
            path.to_owned()
        }
    };
    let locate = |location: &str| {
        let cwd = normalized(location);
        sample
            .volumes
            .iter()
            .enumerate()
            .flat_map(|(i, v)| v.paths.iter().map(move |p| (i, p)))
            .filter_map(|(i, p)| {
                let path = normalized(p);
                let prefix = path.trim_end_matches('/');
                (!cwd.is_empty() && (cwd == prefix || cwd.starts_with(&format!("{prefix}/"))))
                    .then_some((prefix.len(), i))
            })
            .max()
            .map(|(_, i)| i)
    };
    let project = locate(project_path);
    let worktree = worktree_path
        .and_then(locate)
        .filter(|i| Some(*i) != project);
    let mut volumes: Vec<_> = sample.volumes.iter().enumerate().map(|(i,v)| json!({
        "label":v.paths.first().cloned().unwrap_or_default(), "free": capacity(v.available),
        "used":percent(v.total.saturating_sub(v.available), v.total), "project":project==Some(i), "worktree":worktree==Some(i),
        "critical":v.total>0 && percent(v.available,v.total)<=5.0
    })).collect();
    volumes.sort_by_key(|v| {
        if v["project"] == true {
            0
        } else if v["worktree"] == true {
            1
        } else {
            2
        }
    });
    let memory = sample
        .memory_used
        .zip(sample.memory_total)
        .filter(|(_, t)| *t > 0);
    let level = |value: Option<f64>, warn: f64, critical: f64| match value {
        Some(n) if n >= critical => "critical",
        Some(n) if n >= warn => "warning",
        _ => "normal",
    };
    let disk_pressure = sample
        .disk_pressure
        .filter(|n| n.is_finite() && (0.0..=100.0).contains(n));
    let estimated_disk = sample.disk_kind.as_deref() == Some("busyEstimate");
    json!({"name":name,"platform":platform,"cpuPercent":sample.cpu_pressure,"ramPercent":memory.map(|(u,t)|percent(u,t)),"diskPercent":disk_pressure,"diskKind":sample.disk_kind,"available":true,"cpu":sample.cpu_pressure.map(|v|format!("{v:.0}%")).unwrap_or("—".into()),
        "cpuKind":sample.cpu_kind,"ram":memory.map(|(u,t)|format!("{:.0}%",percent(u,t))).unwrap_or("—".into()),
        "ramDetail":memory.map(|(u,t)|format!("{} / {}",capacity(u),capacity(t))).unwrap_or("—".into()),
        "cpuLevel":level(sample.cpu_pressure,10.0,50.0),"ramLevel":level(memory.map(|(u,t)|percent(u,t)),80.0,95.0),
        "diskLevel":if estimated_disk { level(disk_pressure,80.0,95.0) } else { level(disk_pressure,5.0,25.0) },
        "disk":disk_pressure.map(|v|format!("{v:.0}%")).unwrap_or("—".into()),
        "extra":sample.volumes.len().saturating_sub(1),"critical":volumes.iter().any(|v|v["critical"].as_bool()==Some(true)),"volumes":volumes})
}

const FIELDS: [(&str, &str, &str); 3] = [
    ("cpu", "CPU", "C"),
    ("ram", "Memory", "R"),
    ("disk", "Disk", "D"),
];

fn systems(view: &Value) -> impl Iterator<Item = &Value> {
    std::iter::once(view).chain(view.get("host"))
}

pub(super) fn rail_height(view: &Value) -> f32 {
    SEP_H + systems(view).count() as f32 * 64.0 + space::S
}
pub(super) fn detail_height(view: &Value) -> f32 {
    if systems(view).all(|s| s["available"] != true) {
        40.0 * systems(view).count() as f32 + 10.0
    } else {
        208.0
    }
}

fn glyph(system: &Value) -> char {
    match system["platform"].as_str() {
        Some("windows") => icon::WINDOWS,
        Some("linux" | "wsl") => icon::LINUX,
        Some("macos") => icon::MACOS,
        _ => icon::TERMINAL,
    }
}

fn ink(p: &Palette, level: &Value) -> egui::Color32 {
    match level.as_str() {
        Some("critical") => p.failed,
        Some("warning") => p.needs,
        _ => p.text2,
    }
}

// Earlier cells establish the scale. Only the last occupied cell carries the reading's colour.
fn meter(
    painter: &egui::Painter,
    p: &Palette,
    rect: Rect,
    percent: Option<f64>,
    color: egui::Color32,
    cells: usize,
) {
    let gap = 2.0;
    let width = (rect.width() - (cells - 1) as f32 * gap) / cells as f32;
    if width <= 0.0 {
        return;
    }
    let filled = percent.map(|n| (n.clamp(0.0, 100.0) * cells as f64 / 100.0).ceil() as usize);
    for i in 0..cells {
        let r = Rect::from_min_size(
            rect.min + vec2(i as f32 * (width + gap), 0.0),
            vec2(width, rect.height()),
        );
        match filled {
            None => {
                painter.rect_stroke(r, 0.0, Stroke::new(0.7, p.border), egui::StrokeKind::Inside);
            }
            Some(n) => {
                painter.rect_filled(
                    r,
                    0.0,
                    if i + 1 == n {
                        color
                    } else if i < n {
                        p.text2.gamma_multiply(0.65)
                    } else {
                        p.border
                    },
                );
            }
        }
    }
}

fn mini(painter: &egui::Painter, p: &Palette, system: &Value, field: &str, rect: Rect) {
    meter(
        painter,
        p,
        rect,
        system[format!("{field}Percent")].as_f64(),
        ink(p, &system[format!("{field}Level")]),
        5,
    );
}

fn disk_label(s: &Value) -> &'static str {
    if s["diskKind"] == "busyEstimate" {
        "Disk busy (est.)"
    } else {
        "Disk pressure"
    }
}

fn description(s: &Value) -> String {
    let text = |k: &str| s[k].as_str().unwrap_or("—");
    if s["available"] != true {
        return format!("{} · Telemetry unavailable", text("name"));
    }
    let cpu = if text("cpuKind") == "queueEstimate" {
        "CPU (est.)"
    } else {
        "CPU pressure"
    };
    let disk = disk_label(s);
    format!(
        "{} · {cpu} {} · Memory {} · {disk} {}",
        text("name"),
        text("cpu"),
        text("ram"),
        text("disk")
    )
}

pub(super) fn rail(ui: &mut egui::Ui, p: &Palette, view: &Value) {
    for s in systems(view) {
        let (r, resp) = ui.allocate_exact_size(vec2(32.0, 64.0), Sense::hover());
        ux::glyph(
            ui.painter(),
            pos2(r.center().x, r.top() + 10.0),
            18.0,
            glyph(s),
            p.text2,
        );
        for (i, (field, label, _)) in FIELDS.iter().enumerate() {
            let y = r.top() + 28.0 + i as f32 * 14.0;
            let resource_icon = match *field {
                "cpu" => icon::CPU,
                "ram" => icon::MEMORY,
                _ => icon::DISK,
            };
            ux::glyph(
                ui.painter(),
                pos2(r.left() + 5.0, y),
                10.0,
                resource_icon,
                p.text2,
            );
            let percent = s[format!("{field}Percent")].as_f64().map_or_else(
                || "—".to_owned(),
                |v| format!("{:.0}%", v.clamp(0.0, 100.0)),
            );
            let color = ink(p, &s[format!("{field}Level")]);
            let number = ui
                .painter()
                .layout_no_wrap(percent.clone(), theme::ui(10.0), color);
            ui.painter().galley(
                pos2(r.right() - number.size().x, y - number.size().y / 2.0),
                number,
                color,
            );
            let row = Rect::from_center_size(pos2(r.center().x, y), vec2(r.width(), 14.0));
            let label = if *field == "disk" {
                disk_label(s)
            } else {
                *label
            };
            ui.interact(
                row,
                ui.id().with(("resource", s["name"].as_str(), field)),
                Sense::hover(),
            )
            .on_hover_text(format!("{label} · {percent}"));
        }
        resp.on_hover_text(description(s));
    }
    ui.add_space(space::S);
}

pub(crate) fn summary(ui: &mut egui::Ui, p: &Palette, view: &Value) {
    for s in systems(view) {
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 21.0), Sense::hover());
        let y = r.center().y;
        ux::glyph(
            ui.painter(),
            pos2(r.left() + 9.0, y),
            13.0,
            glyph(s),
            p.text2,
        );
        let col = ((r.width() - 22.0) / 3.0).min(95.0);
        for (i, (field, label, letter)) in FIELDS.iter().enumerate() {
            let x = r.left() + 22.0 + i as f32 * col;
            let compact = col < 54.0;
            let caption = if compact { *letter } else { *label };
            let g = ui
                .painter()
                .layout_no_wrap(caption.into(), theme::ui(10.0), p.text2);
            let start = x + g.size().x + 3.0;
            ui.painter()
                .galley(pos2(x, y - g.size().y * 0.5), g, p.text2);
            mini(
                ui.painter(),
                p,
                s,
                field,
                Rect::from_min_size(
                    pos2(start, y - 2.0),
                    vec2((x + col - start - 3.0).min(32.0), 4.0),
                ),
            );
        }
        resp.on_hover_text(description(s));
    }
}

fn caption(ui: &mut egui::Ui, text: &str, color: egui::Color32) -> egui::Response {
    ui.add(
        egui::Label::new(egui::RichText::new(text).font(theme::ui(11.0)).color(color)).truncate(),
    )
}

fn volume(ui: &mut egui::Ui, p: &Palette, v: &Value) {
    let used = v["used"].as_f64();
    let color = if v["critical"] == true {
        p.failed
    } else if used.is_some_and(|n| n >= 90.0) {
        p.needs
    } else {
        p.text2
    };
    let label = v["label"].as_str().unwrap_or("—");
    let (line, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::hover());
    let amount = used.map_or_else(|| "—".to_owned(), |n| format!("{n:.0}% used"));
    let value = ui.painter().layout_no_wrap(amount, theme::ui(11.0), color);
    let left = line.right() - value.size().x;
    let name = ux_side::elided(
        ui,
        label,
        &theme::ui(11.0),
        p.text2,
        (left - line.left() - 4.0).max(0.0),
    );
    ux_side::put(
        ui.painter(),
        name,
        line.left(),
        line.top(),
        line.height(),
        p.text2,
    );
    ux_side::put(ui.painter(), value, left, line.top(), line.height(), color);
    resp.on_hover_text(label);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    meter(
        ui.painter(),
        p,
        r,
        used,
        color,
        ((r.width() / 8.0) as usize).clamp(5, 48),
    );
    let free = format!("{} free", v["free"].as_str().unwrap_or("—"));
    let location = if v["project"] == true {
        "Project location"
    } else if v["worktree"] == true {
        "Worktree location"
    } else {
        ""
    };
    ui.horizontal(|ui| {
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::hover());
        let loc = ux_side::elided(ui, location, &theme::ui(11.0), p.text2, line.width());
        let right = line.right() - loc.size().x;
        let free = ux_side::elided(
            ui,
            &free,
            &theme::ui(11.0),
            p.text2,
            (right - line.left() - 4.0).max(0.0),
        );
        ux_side::put(
            ui.painter(),
            free,
            line.left(),
            line.top(),
            line.height(),
            p.text2,
        );
        ux_side::put(ui.painter(), loc, right, line.top(), line.height(), p.text2);
    });
}

fn system_detail(ui: &mut egui::Ui, p: &Palette, s: &Value) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
        ux::glyph(ui.painter(), r.center(), 14.0, glyph(s), p.text2);
        caption(ui, s["name"].as_str().unwrap_or("Target"), p.text);
    });
    if s["available"] != true {
        caption(ui, "Telemetry unavailable", p.text2);
        return;
    }
    ui.add_space(4.0);
    ui.columns(3, |cols| {
        for (col, (field, label)) in cols.iter_mut().zip([
            (
                "cpu",
                if s["cpuKind"] == "queueEstimate" {
                    "CPU (est.)"
                } else {
                    "CPU pressure"
                },
            ),
            ("ram", "Memory"),
            ("disk", disk_label(s)),
        ]) {
            col.vertical_centered(|col| {
                let short = if col.available_width() < 90.0 {
                    match field {
                        "cpu" if s["cpuKind"] == "queueEstimate" => "CPU (est.)",
                        "cpu" => "CPU",
                        "disk" if s["diskKind"] == "busyEstimate" => "I/O (est.)",
                        "disk" => "I/O",
                        _ => label,
                    }
                } else {
                    label
                };
                caption(col, short, p.text2).on_hover_text(label);
                let color = ink(p, &s[format!("{field}Level")]);
                col.label(
                    egui::RichText::new(s[field].as_str().unwrap_or("—"))
                        .font(theme::ui(17.0))
                        .color(color),
                );
                let (r, _) = col.allocate_exact_size(vec2(32.0, 4.0), Sense::hover());
                mini(col.painter(), p, s, field, r);
                if field == "ram" {
                    caption(col, s["ramDetail"].as_str().unwrap_or(""), p.text2);
                }
            });
        }
    });
    if let Some(volumes) = s["volumes"].as_array().filter(|v| !v.is_empty()) {
        ui.add_space(6.0);
        let primary = volumes
            .iter()
            .take_while(|v| v["project"] == true || v["worktree"] == true)
            .count()
            .max(1);
        let (visible, rest) = volumes.split_at(primary);
        for v in visible {
            volume(ui, p, v);
        }
        if !rest.is_empty() {
            let id = ui.make_persistent_id(("volumes", s["name"].as_str()));
            let open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
            if open {
                for v in rest {
                    volume(ui, p, v);
                }
            }
            let label = if open {
                "Show fewer volumes".to_owned()
            } else {
                format!(
                    "Show {} more volume{}",
                    rest.len(),
                    if rest.len() == 1 { "" } else { "s" }
                )
            };
            disclosure(ui, p, id, open, &label);
        }
    }
}

// Match the Related agents fold: a text action, with hover and keyboard focus, no glyph.
fn disclosure(ui: &mut egui::Ui, p: &Palette, id: egui::Id, open: bool, label: &str) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), rowm::ONE));
    let resp = ux::interact(ui, rect, id, Sense::click());
    let mut st = ux::interaction(&resp);
    st.open = open;
    ux::disclosure_line(ui, p, rect, st, label);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, label));
    if resp.clicked() {
        ui.data_mut(|d| d.insert_temp(id, !open));
    }
}

fn storage_open_id(view: &Value) -> egui::Id {
    egui::Id::unique(("resources-fold", view["targetId"].as_str()))
}

fn narrow(view: &Value, width: f32) -> bool {
    width
        < if view.get("host").is_some() {
            360.0
        } else {
            215.0
        }
}

// Width is part of the measurement: a narrow card lays out the same systems differently.
fn card_height_id(view: &Value, width: f32) -> egui::Id {
    egui::Id::unique((
        "agents-card-resources-height",
        view["targetId"].as_str(),
        width.round() as i32,
    ))
}

pub(super) fn card_height(ctx: &egui::Context, view: &Value, width: f32) -> f32 {
    ctx.data(|d| d.get_temp(card_height_id(view, width)))
        .unwrap_or_else(|| detail_height(view))
}

pub(super) fn card_detail(ui: &mut egui::Ui, p: &Palette, view: &Value, width: f32, limit: f32) {
    if limit <= 0.0 {
        return;
    }
    // Measure the natural content, not the old card height. The scroll area constrains
    // it only if even the whole window cannot fit the expanded telemetry.
    let shown = egui::ScrollArea::vertical()
        .id_salt("agents-card-resources")
        .max_height(limit)
        .min_scrolled_height(0.0)
        .auto_shrink([false, true])
        .show(ui, |ui| detail(ui, p, view, limit));
    let actual = shown.content_size.y;
    let previous = card_height(ui.ctx(), view, width);
    if (actual - previous).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(card_height_id(view, width), actual));
        ui.ctx()
            .request_discard("the floating target resources changed height");
        if !ui.ctx().will_discard() {
            ui.ctx().request_repaint();
        }
    }
    crate::anchors::record_visible(
        ui.ctx(),
        ui.clip_rect(),
        "agents.card.resources",
        crate::anchors::Anchor {
            visual: shown.inner_rect,
            hit: None,
            text: None,
        },
    );
}

/// Measure the footer's natural height and anchor it to the panel's lower edge.
/// The worker viewport gives up space as volumes expand. Scrolling is only needed
/// when the content exceeds the available panel height.
pub(super) fn footer(
    ui: &mut egui::Ui,
    p: &Palette,
    view: &Value,
    bounds: Rect,
    reserve: f32,
    name: &str,
) -> f32 {
    let limit = (bounds.height() - reserve).max(0.0);
    if limit <= 0.0 {
        return bounds.bottom();
    }
    let id = ui.id().with((name, view["targetId"].as_str()));
    let measured = ui
        .data(|data| data.get_temp::<f32>(id))
        .unwrap_or_else(|| detail_height(view));
    let height = measured.min(limit);
    let footer = bounds.with_min_y(bounds.bottom() - height);
    let measurement_room = footer.with_max_y(footer.top() + limit);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(name)
            .max_rect(measurement_room),
    );
    child.set_clip_rect(footer.intersect(ui.clip_rect()));
    let shown = egui::ScrollArea::vertical()
        .id_salt(name)
        .max_height(limit)
        .min_scrolled_height(0.0)
        .auto_shrink([false, true])
        .show(&mut child, |ui| detail(ui, p, view, limit));
    let actual = shown.content_size.y.min(limit);
    if (actual - height).abs() > 0.5 {
        ui.data_mut(|data| data.insert_temp(id, actual));
        ui.ctx()
            .request_discard("the target resources footer changed height");
        if !ui.ctx().will_discard() {
            ui.ctx().request_repaint();
        }
    }
    crate::anchors::record(
        ui.ctx(),
        name,
        crate::anchors::Anchor {
            visual: footer,
            hit: None,
            text: None,
        },
    );
    footer.top()
}

pub(super) fn detail(ui: &mut egui::Ui, p: &Palette, view: &Value, height: f32) {
    let compact = height < 105.0 || narrow(view, ui.available_width());
    egui::Frame::new()
        .fill(p.faint)
        .inner_margin(5)
        .corner_radius(5)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
            if systems(view).all(|s| s["available"] != true) && height >= detail_height(view) - 6.0
            {
                for s in systems(view) {
                    system_detail(ui, p, s);
                }
            } else if compact {
                summary(ui, p, view);
                if height >= 62.0 {
                    let id = storage_open_id(view);
                    let open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
                    let label = if open {
                        "Hide target resources"
                    } else {
                        "Show target resources"
                    };
                    disclosure(ui, p, id, open, label);
                    if open {
                        for s in systems(view) {
                            system_detail(ui, p, s);
                        }
                    }
                }
            } else if let Some(host) = view.get("host") {
                if host["available"] != true {
                    system_detail(ui, p, view);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                        ux::glyph(ui.painter(), r.center(), 12.0, glyph(host), p.text2);
                        caption(ui, &description(host), p.text2);
                    });
                    return;
                }
                ui.columns(2, |cols| {
                    system_detail(&mut cols[0], p, view);
                    system_detail(&mut cols[1], p, host);
                });
            } else {
                system_detail(ui, p, view);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_protocol::attach::TargetEntry;

    #[test]
    fn footer_grows_upward_when_volumes_expand_and_keeps_the_last_volume_visible() {
        for name in ["agents.dock.resources"] {
            let ctx = egui::Context::default();
            let app = crate::app::tests::demo_app(&ctx);
            ctx.global_style_mut(|style| style.animation_time = 0.0);
            let view = json!({
                "targetId":"arch", "name":"Arch", "platform":"linux", "available":true,
                "cpu":"0%", "cpuPercent":0, "ram":"25%", "ramPercent":25, "ramDetail":"8 / 32 GiB",
                "volumes":[
                    {"label":"/", "free":"125 GiB", "used":75, "project":true},
                    {"label":"/boot", "free":"1.9 GiB", "used":7}
                ]
            });
            let bounds = Rect::from_min_max(pos2(10.0, 10.0), pos2(510.0, 610.0));
            let frame = |events, time| {
                let mut top = 0.0;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(600.0, 640.0),
                        )),
                        events,
                        time: Some(time),
                        ..Default::default()
                    },
                    |ui| {
                        top = footer(ui, &app.p, &view, bounds, 100.0, name);
                    },
                );
                output.textures_delta.clear();
                (top, output)
            };
            for i in 0..4 {
                frame(vec![], i as f64 * 0.1);
            }
            let (closed, output) = frame(vec![], 0.5);
            let at = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == "Show 1 more volume" => {
                        Some(t.pos + t.galley.size() / 2.0)
                    }
                    _ => None,
                })
                .expect("volume disclosure is visible");
            frame(vec![egui::Event::PointerMoved(at)], 0.6);
            for (i, pressed) in [true, false].into_iter().enumerate() {
                frame(
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    0.7 + i as f64 * 0.1,
                );
            }
            for i in 0..4 {
                frame(vec![], 1.0 + i as f64 * 0.1);
            }
            let (expanded, output) = frame(vec![], 1.5);
            assert!(
                output.shapes.iter().any(|shape| match &shape.shape {
                    egui::Shape::Rect(rect)
                        if rect.fill == app.p.faint && rect.rect.width() > 400.0 =>
                        (rect.rect.bottom() - bounds.bottom()).abs() < 0.5,
                    _ => false,
                }),
                "resource group must remain pinned to the bottom edge"
            );
            assert!(expanded < closed - 20.0, "expanded footer must grow upward");
            assert!(
                output.shapes.iter().any(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == "/boot" => {
                        let ink = t.visual_bounding_rect();
                        bounds.contains_rect(ink) && shape.clip_rect.contains_rect(ink)
                    }
                    _ => false,
                }),
                "expanded volume must fit without scrolling"
            );
        }
    }

    fn target(id: &str, route: Value) -> TargetRecord {
        let entry: TargetEntry = serde_json::from_value(json!({
            "id":id, "name":id, "transport":route, "enabled":true, "state":{"status":"connected"}
        }))
        .unwrap();
        TargetRecord::new(entry)
    }

    #[test]
    fn a_windows_target_is_always_solo_and_only_related_hosts_accompany_wsl() {
        let mut state = AppState::new();
        let wsl = target("guest", json!({"kind":"wsl","distro":"Ubuntu"}));
        let windows = target("host", json!({"kind":"windowsInterop","exe":"hird.exe"}));
        state
            .targets
            .push(target("other", json!({"kind":"ssh","host":"other"})));
        assert!(windows_host(&state, &wsl).is_none());
        state.targets.push(windows);
        assert_eq!(
            windows_host(&state, &wsl).unwrap().entry.id.as_str(),
            "host"
        );
        assert!(windows_host(&state, &state.targets[1]).is_none());
        assert!(windows_host(&state, &state.targets[0]).is_none());
        state.targets = vec![target("pc", json!({"kind":"local"}))];
        state.hub.hub_kind = Some(HubKind::Windows);
        assert_eq!(windows_host(&state, &wsl).unwrap().entry.id.as_str(), "pc");
        assert!(windows_host(&state, &state.targets[0]).is_none());
    }

    #[test]
    fn a_snapshot_keeps_zero_missing_and_stale_readings_distinct() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.client.state.hub.attached = true;
        app.client.state.hub.reconnecting = false;
        let mut guest = target("guest", json!({"kind":"wsl","distro":"Ubuntu"}));
        let sample = serde_json::from_value(json!({
            "sampledAt":1, "cpuKind":"psi", "cpuPressure":0.0, "diskKind":"psi", "diskPressure":12.5,
            "volumes":[{"paths":["/boot"],"total":100,"available":95},
                       {"paths":["/"],"total":100,"available":7}]
        }))
        .unwrap();
        guest.telemetry = Some((std::time::Instant::now(), sample));
        let v = snapshot(&app, &guest, "/work/project", None);
        assert_eq!(v["cpuPercent"], 0.0);
        assert!(v["ramPercent"].is_null());
        assert_eq!(v["diskPercent"], 12.5);
        assert_eq!(v["diskLevel"], "warning");
        assert_eq!(v["volumes"][0]["used"], 93.0);
        assert_eq!(v["volumes"][0]["label"], "/");
        assert_eq!(v["volumes"][0]["project"], true);
        let split = snapshot(&app, &guest, "/work/project", Some("/boot/checkout"));
        assert_eq!(split["volumes"][0]["project"], true);
        assert_eq!(split["volumes"][1]["worktree"], true);
        assert_eq!(split["diskPercent"], 12.5);
        let same = snapshot(&app, &guest, "/work/project", Some("/work/checkout"));
        assert_eq!(same["volumes"][0]["worktree"], false);
        guest.telemetry.as_mut().unwrap().1.disk_pressure = None;
        assert!(snapshot(&app, &guest, "/work", None)["diskPercent"].is_null());
        guest.telemetry.as_mut().unwrap().0 -= hird_protocol::attach::TELEMETRY_STALE + std::time::Duration::from_secs(1);
        assert_eq!(snapshot(&app, &guest, "/work", None)["available"], false);
    }

    #[test]
    fn transferred_routes_pair_by_machine_and_identity() {
        let via = |machine: &str, identity: &str, hop: Value| {
            json!({
                "kind":"ssh","host":machine,"via":{"identity":identity,"distro":"Ubuntu","hop":hop}
            })
        };
        let win = json!({"kind":"windowsInterop","exe":"hird.exe"});
        let mut state = AppState::new();
        let guest = target("guest", via("old-pc", "jump-a", json!({"kind":"direct"})));
        state.targets = vec![
            target("other", via("other-pc", "jump-a", win.clone())),
            target("other-route", via("old-pc", "jump-b", win.clone())),
        ];
        assert!(windows_host(&state, &guest).is_none());
        state
            .targets
            .push(target("windows", via("old-pc", "jump-a", win)));
        assert_eq!(
            windows_host(&state, &guest).unwrap().entry.id.as_str(),
            "windows"
        );
    }
}
