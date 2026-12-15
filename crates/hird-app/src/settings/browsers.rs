//! Settings → Browsers (P638): the user's own browsers on each machine, the profiles where HIRD's
//! extension is installed, and pairing them. A profile is paired by pasting a one-time code into
//! the extension's popup there. Agents may list a profile's tabs; anything more needs the user's
//! permission, asked in the agent's thread (P680); here each paired profile lists the threads
//! holding one, with Revoke.
use egui::Ui;
use hird_protocol::TargetBrowserExtension;

use crate::app::HirdApp;

pub(crate) const INTRO: &str = "HIRD reaches the browsers on your machines through its extension, in the profiles you pair. \
While HIRD shows or drives a tab, the browser shows a bar saying the extension started debugging it; Cancel on that bar stops it.";

pub(crate) fn show(ui: &mut Ui, app: &mut HirdApp) {
    let p = app.p;
    ui.label(egui::RichText::new(INTRO).color(p.text2));
    ui.add_space(8.);
    let targets: Vec<_> = app.client.state.targets.iter().filter(|t| t.connected()).map(|t| (t.entry.id.clone(), t.entry.name.clone())).collect();
    let mut any = false;
    for (id, name) in targets {
        if !app.client.target_browser_supported(&id) {
            continue;
        }
        any = true;
        app.client.target_browser_refresh(&id);
        ui.add_space(10.);
        ui.heading(name.to_string());
        let list = app.client.state.target_browser.lists.get(&id).cloned();
        let Some(list) = list else {
            ui.label("Reading the browsers on this machine…");
            continue;
        };
        let listen = &list.listener;
        let line = listener(listen);
        ui.label(egui::RichText::new(line).color(p.text2));
        // Pairing.
        if ui.button("Pair a browser profile").clicked() {
            app.client.target_browser_pair(&id);
        }
        if let Some((code, expires)) = app.client.state.target_browser.codes.get(&id).cloned() {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
            if expires > now {
                ui.horizontal(|ui| {
                    ui.label("Pairing code:");
                    ui.monospace(&code);
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(code.clone());
                    }
                });
                ui.label(egui::RichText::new(format!(
                    "Paste it into the HIRD extension's popup in the profile to pair. It works once, for {} more minutes.",
                    (expires - now).div_ceil(60_000))).color(p.text2));
            }
        }
        for b in &list.browsers {
            ui.add_space(6.);
            let title = match &b.side { Some(side) if side == "windows" => format!("{} (Windows)", b.name), _ => b.name.clone() };
            ui.label(egui::RichText::new(title).strong());
            if b.profiles.is_empty() {
                ui.label(egui::RichText::new("No profiles found.").color(p.text2));
            }
            for prof in &b.profiles {
                ui.horizontal(|ui| {
                    ui.add_space(12.);
                    ui.label(&prof.name);
                    let status = status(prof);
                    ui.label(egui::RichText::new(status).color(p.text2));
                    if let Some(pairing) = &prof.pairing {
                        if !prof.connected && b.can_open && !prof.dir.is_empty() && ui.button("Open").clicked() {
                            app.client.target_browser_open_profile(&id, &b.id, &prof.dir);
                        }
                        if ui.button("Forget").clicked() {
                            app.client.target_browser_unpair(&id, &pairing.id);
                        }
                    }
                });
                // The threads whose agents the user allowed to use this profile (P680).
                if let Some(pairing) = &prof.pairing {
                    for g in &pairing.grants {
                        let key = hird_core::key::ThreadKey::new(id.clone(), g.thread_id.clone());
                        let title = app.client.state.summary(&key).map_or_else(|| g.thread_id.to_string(), |s| s.title.clone());
                        ui.horizontal(|ui| {
                            ui.add_space(28.);
                            ui.label(egui::RichText::new(format!("Agents of “{title}” may use it")).color(p.text2));
                            if ui.button("Revoke").clicked() {
                                app.client.target_browser_revoke(&id, &pairing.id, &g.thread_id);
                            }
                        });
                    }
                }
            }
        }
    }
    if !any {
        ui.label(egui::RichText::new("No connected machine can reach its browsers yet: its hirdd needs updating.").color(p.text2));
    }
}

pub(crate) fn listener(listen: &hird_protocol::TargetBrowserListener) -> String {
    match (&listen.error, listen.listening, listen.port) {
        (Some(e), _, _) => format!("HIRD cannot listen for the extension: {e}"),
        (None, true, Some(port)) => format!("Listening for the extension on this machine's loopback, port {port}."),
        _ => "Not listening: nothing is paired yet.".to_owned(),
    }
}

pub(crate) fn status(prof: &hird_protocol::TargetBrowserProfile) -> &'static str {
    match (&prof.pairing, prof.connected, &prof.extension) {
        (Some(_), true, _) => "Paired · connected",
        (Some(_), false, _) => "Paired · not running",
        (None, _, TargetBrowserExtension::Installed) => "Extension installed · not paired",
        _ => "Extension not installed",
    }
}
