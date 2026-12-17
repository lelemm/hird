//! What egui and Android show of the saved hubs (P412) and
//! of moving the hub (docs/15-hub-transfer.md): computed once here, drawn by each.

use hird_core::state::HubTransferPhase;
use hird_protocol::TargetId;

use super::{RECLAIM_AFTER, HirdApp};
use crate::attach::LinkStatus;

pub(crate) use hird_core::settings::hubs::{HubRow, TransferChoice, TransferProgress, TransferView};
use hird_core::settings::hubs::{MoveKind, confirm_text};

/// Why a tailnet machine cannot open the SSH form now.
pub(crate) const TAILNET_BUSY: &str = "Finish the SSH setup or Revoke that is running first.";

/// Settings → Advanced → Hub → **Update HIRD on <pc>** (P403, P453): a window newer than the
/// hub on another computer brings it to the window's build, the way the phone does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PcUpdate {
    /// `Update HIRD on <pc> to build <n>`, shown when it can be asked.
    pub button: Option<String>,
    /// What the hub runs and what this window runs.
    pub detail: String,
    /// How the update this window asked for stands.
    pub status: Option<String>,
    /// Percent while downloading, when known.
    pub percent: Option<f64>,
    pub failed: bool,
    /// The confirmation: title, text.
    pub confirm: (String, String),
}

/// [`PcUpdate`] for the hub on `pc`, from this window's build and the hub's state. `None`:
/// nothing to offer or show (the same or a newer hub, a development build, no update asked).
pub(crate) fn pc_update(pc: &str, own: &str, hub: &hird_core::state::HubState) -> Option<PcUpdate> {
    use hird_core::state::HostUpdatePhase as P;
    let offered = hird_core::update::offers_host_update(own, hub.build.as_deref());
    let update = hub.host_update.as_ref().filter(|u| u.requested_here || matches!(u.phase, P::Failed(_) | P::Succeeded(_)));
    if !offered && update.is_none() {
        return None;
    }
    let number = |b: &str| hird_core::update::build_number(b).map_or_else(|| b.to_owned(), |n| n.to_string());
    let target = update.map_or(own, |u| u.build.as_str());
    let button = format!("Update HIRD on {pc} to build {}", number(own));
    let mut view = PcUpdate {
        button: None,
        detail: format!("{pc} runs HIRD {}; this window runs {own}.", hub.build.as_deref().unwrap_or("?")),
        status: None,
        percent: None,
        failed: false,
        confirm: (
            format!("Update HIRD on {pc}?"),
            crate::updater::hub_update_confirmation(pc, own, hub.hub_kind),
        ),
    };
    match update.map(|u| &u.phase) {
        None => view.button = Some(button),
        Some(P::Requesting) => view.status = Some(format!("Asking {pc} to update…")),
        Some(P::Downloading { done, total }) => {
            view.status = Some(format!("{pc} is downloading HIRD {target}…"));
            view.percent = (*total > 0).then(|| (100.0 * *done as f64 / *total as f64).min(100.0));
        }
        Some(P::Installing) => view.status = Some(format!("{pc} is installing HIRD {target} and restarting its hub.")),
        Some(P::Restarting) => view.status = Some(format!("{pc} is restarting its hub… This window reconnects when it is back.")),
        Some(P::Other(phase)) => view.status = Some(format!("{pc}: {phase}")),
        Some(P::Succeeded(message)) => view.status = Some(message.clone()),
        Some(P::Failed(why)) => {
            view.status = Some(why.clone());
            view.failed = true;
            // Never asked again by itself (invariant 10): the user may ask once more.
            view.button = offered.then_some(button);
        }
    }
    Some(view)
}

impl HirdApp {
    /// **Update HIRD on <pc>** for the currently selected attach route.
    pub(crate) fn pc_update_view(&self) -> Option<PcUpdate> {
        pc_update(&self.update_hub_name()?, self.client.build(), &self.client.state.hub)
    }

    /// The exact hub the current link can update, for both Settings and the mismatch screen.
    pub(crate) fn pc_update_identity(&self) -> Result<&str, &'static str> {
        let hub = &self.client.state.hub;
        const WRONG_HUB: &str = "This address answered as a different hub.";
        if hub.last_error.as_deref() == Some(WRONG_HUB) {
            return Err(WRONG_HUB);
        }
        let older = matches!(&hub.outcome, hird_core::state::HelloOutcome::HubOutdated { hub_build }
            if !hub_build.is_empty() && hub.build.as_ref() == Some(hub_build));
        if hub.reconnecting || !hub.attached && !older {
            return Err("Reconnect to this hub first.");
        }
        if self.hub.as_ref().is_some_and(|hub| {
            !hub.attach.lock().is_ok_and(|link| link.status() == LinkStatus::Connected)
        }) {
            return Err("Reconnect to this hub first.");
        }
        self.client.expected_hub_id().or_else(|| self.hub_address())
            .ok_or("Wait for the hub to identify itself.")
    }

    /// The label for an update to the current hub, local socket or bridge included.
    pub(crate) fn update_hub_name(&self) -> Option<String> {
        if self.hub.is_none() && self.client.state.hub.build.is_none() {
            return None;
        }
        self.desk_hubs.as_ref().map(|d| d.saved.current().name())
            .or_else(|| self.client.state.hub.host_name.clone())
            .or_else(|| self.remote_pc())
            .or_else(|| self.client.expected_hub_id().map(str::to_owned))
    }

    /// A desktop attaches to one hub at a time. Selecting an inactive hub opens its own
    /// confirmation and update progress on that route.
    pub(crate) fn other_hub_updates(&self) -> Vec<(usize, String)> {
        let Some(desk) = &self.desk_hubs else { return Vec::new() };
        self.update_offers().hubs.into_iter().enumerate()
            .filter(|(index, _)| *index != desk.saved.selected)
            .filter_map(|(index, offer)| {
                let build = hird_core::update::build_number(offer.offer.as_deref()?)?;
                let name = offer.hub.name?;
                Some((index, format!("Update HIRD on {name} to build {build}")))
            }).collect()
    }

    /// The saved hubs, for the drop-down and Settings → Hubs (empty outside a desktop window).
    pub(crate) fn hub_rows(&self) -> Vec<HubRow> {
        let Some(d) = &self.desk_hubs else { return Vec::new() };
        let status = self.hub.as_ref().and_then(|h| h.attach.lock().ok().map(|a| a.status()));
        let attached = self.client.state.hub.attached;
        let reclaim = self.reclaim_offered();
        d.saved.hubs.iter().enumerate().map(|(index, h)| {
            let selected = index == d.saved.selected;
            let (status, retry) = if !selected {
                ("Not attached".to_owned(), false)
            } else {
                match &status {
                    _ if attached => ("Connected".to_owned(), false),
                    Some(LinkStatus::Connecting) | Some(LinkStatus::Connected) => ("Connecting…".to_owned(), false),
                    _ => (hird_core::settings::hubs::NOT_REACHABLE.to_owned(), true),
                }
            };
            HubRow {
                index,
                key: h.key(),
                name: h.name(),
                label: h.label().unwrap_or_default().to_owned(),
                own_name: h.own_name(),
                initial: super::hubs::initial(&d.saved.hubs, index),
                detail: h.detail(),
                status,
                selected,
                local: h.is_local(),
                removable: d.saved.removable(index),
                retry,
                reclaim: selected && reclaim,
            }
        }).collect()
    }

    /// The badge left of the HIRD mark: the selected hub's initial, only when more than one
    /// hub is saved.
    pub(crate) fn hub_badge(&self) -> Option<String> {
        let d = self.desk_hubs.as_ref().filter(|d| d.saved.several())?;
        Some(super::hubs::initial(&d.saved.hubs, d.saved.selected))
    }

    /// Why the last Add a hub was refused.
    pub(crate) fn hub_add_error(&self) -> Option<&str> {
        self.desk_hubs.as_ref()?.add_error.as_deref()
    }

    /// The line shown when the selected hub moved away and does not answer.
    pub(crate) fn reclaim_line(&self) -> Option<String> {
        if !self.reclaim_offered() {
            return None;
        }
        let d = self.desk_hubs.as_ref()?;
        if let Some(distro) = d.moved_here.as_ref().and_then(|t| t.wsl_distro.as_deref())
            && d.reclaiming.is_some()
        {
            return Some(format!("Stopping the hub in WSL ({distro})…"));
        }
        let name = d.saved.current().name();
        Some(format!(
            "The hub moved to {name}, which has not answered for {} seconds. You can start the hub on this computer again, from the data it had when it moved.",
            RECLAIM_AFTER.as_secs()
        ))
    }

    /// What **Start the hub here again** asks before it does anything.
    pub(crate) fn reclaim_confirm_text(&self) -> String {
        let wsl = self.desk_hubs.as_ref().and_then(|d| d.moved_here.as_ref()).and_then(|t| t.wsl_distro.clone());
        match wsl {
            Some(distro) => format!(
                "The hub's system service in WSL ({distro}) is stopped and removed first. Then the hub starts here from the data it had when it moved: what changed on the hub in WSL since then stays there."
            ),
            None => "The hub starts here from the data it had when it moved. If the hub on the other machine is still running, the two will differ: stop it there first.".to_owned(),
        }
    }

    /// Settings → Advanced → Hub → Transfer hub to….
    pub(crate) fn transfer_view(&self) -> TransferView {
        let hub = &self.client.state.hub;
        let choices = match &hub.transfer_candidates {
            None if hub.attached => Err("Looking for machines that can take the hub…".to_owned()),
            None => Err("Attach to the hub first.".to_owned()),
            Some(Err(e)) => Err(format!("The machines could not be listed: {e}")),
            Some(Ok(list)) if list.is_empty() => Err("No targets. Add a WSL distro or an SSH target first.".to_owned()),
            Some(Ok(list)) => Ok(list.iter().map(|c| TransferChoice {
                target: c.target_id.clone(), label: c.label.clone(), eligible: c.eligible, reason: c.reason.clone(), warning: c.warning.clone(),
            }).collect()),
        };
        let running = hub.transfer.as_ref().is_some_and(|t| t.phase.active());
        let picked = self.ui.transfer_target.clone()
            .filter(|t| choices.as_ref().is_ok_and(|list: &Vec<TransferChoice>| list.iter().any(|c| &c.target == t)));
        let picked_choice = picked.as_ref().and_then(|t| choices.as_ref().ok()?.iter().find(|c| &c.target == t));
        let can_start = hub.attached && !running && picked_choice.is_some_and(|c| c.eligible);
        let progress = hub.transfer.as_ref().map(|t| {
            let to = choices.as_ref().ok().and_then(|l| l.iter().find(|c| c.target == t.target_id)).map_or_else(|| t.target_id.to_string(), |c| c.label.clone());
            let percent = match (t.phase.clone(), t.done, t.total) {
                (HubTransferPhase::Copying, Some(done), Some(total)) if total > 0 => Some((100.0 * done as f64 / total as f64).min(100.0)),
                _ => None,
            };
            TransferProgress {
                label: format!("{} · {to}", t.phase.label()),
                percent,
                message: t.message.clone(),
                failed: t.phase == HubTransferPhase::Failed,
                running: t.phase.active(),
                confirm_routes: t.phase == HubTransferPhase::ConfirmRoutes,
            }
        });
        let kind = |t: &TargetId| match self.client.state.target(t).map(|t| &t.entry.transport) {
            Some(hird_protocol::attach::TargetTransport::Wsl(_)) => MoveKind::IntoWsl,
            Some(hird_protocol::attach::TargetTransport::WindowsInterop(_)) => MoveKind::ToWindows,
            _ => MoveKind::Server,
        };
        let confirm = picked_choice.map(|c| confirm_text(&c.label, kind(&c.target), c.warning.as_deref()));
        let tailnet = hub.transfer_tailnet.as_ref().filter(|_| hub.tailnet_machines && hub.attached)
            .map(hird_core::settings::hubs::tailnet_view);
        TransferView { choices, picked, can_start, progress, confirm, tailnet }
    }

    /// **Other machines on your tailnet** → a machine (P632): opens **Add an SSH connection**
    /// with its name and host filled in, on Settings → Targets. Nothing is contacted until the
    /// user presses Setup; the host must be one the hub listed.
    pub(crate) fn open_tailnet_machine(&mut self, host: &str) -> Result<(), String> {
        let hub = &self.client.state.hub;
        let machine = hub.transfer_tailnet.as_ref().filter(|_| hub.tailnet_machines)
            .and_then(|g| g.machines.iter().find(|m| m.host == host))
            .ok_or("This machine is no longer listed. Refresh and try again.")?;
        // A running setup or Revoke keeps its panel: replacing it would lose its outcome.
        if crate::settings::targets::ssh_busy(self) {
            return Err(TAILNET_BUSY.into());
        }
        let mut panel = crate::settings::SshPanel::new(self.now(), None);
        panel.name = machine.name.clone();
        panel.host = machine.host.clone();
        crate::settings::targets::cancel_import(self);
        self.ui.set.ssh = Some(panel);
        self.ui.set.revoke = None;
        self.ui.transfer_confirm = None;
        self.apply(vec![super::Action::SettingsPage(hird_core::settings::Page::Targets)]);
        Ok(())
    }

    /// While Settings → Advanced is shown, the hub is asked once where it could move.
    pub(crate) fn transfer_upkeep(&mut self) {
        let shown = self.ui.settings && self.ui.settings_page == hird_core::settings::Page::Advanced;
        if !shown {
            self.ui.transfer_asked = false;
        } else if !self.ui.transfer_asked && self.client.state.hub.attached && self.demo.is_none() {
            self.ui.transfer_asked = true;
            self.client.load_transfer_candidates();
        }
    }
}

#[cfg(test)]
mod pc_update_tests {
    use hird_core::state::{HostUpdate, HostUpdatePhase, HubState};

    use super::pc_update;

    fn hub(build: &str) -> HubState {
        HubState { build: Some(build.into()), ..HubState::default() }
    }

    #[test]
    fn a_newer_window_offers_to_update_the_pc_and_shows_how_it_stands() {
        let own = "0.1.0+1066";
        assert!(pc_update("arch", own, &hub(own)).is_none(), "the same build");
        assert!(pc_update("arch", own, &hub("0.1.0+1070")).is_none(), "a newer hub: the window updates itself");
        assert!(pc_update("arch", "0.1.0+dev.ab", &hub("0.1.0+1063")).is_none(), "a development window");
        assert!(pc_update("arch", own, &HubState::default()).is_none(), "the hub's build unknown");

        let view = pc_update("arch", own, &hub("0.1.0+1063")).unwrap();
        assert_eq!(view.button.as_deref(), Some("Update HIRD on arch to build 1066"));
        assert_eq!(view.detail, "arch runs HIRD 0.1.0+1063; this window runs 0.1.0+1066.");
        let windows = HubState { hub_kind: Some(hird_protocol::attach::HubKind::Windows), ..hub("0.1.0+1063") };
        let text = pc_update("desk", own, &windows).unwrap().confirm.1;
        assert!(text.contains("Windows Setup replaces the shared Windows window and hub executable."));
        assert!(!text.contains("restores"));
        assert!(!view.failed && view.status.is_none());

        let mut state = hub("0.1.0+1063");
        let at = |phase| HostUpdate { build: own.into(), phase, requested_here: true };
        state.host_update = Some(at(HostUpdatePhase::Downloading { done: 1, total: 4 }));
        let view = pc_update("arch", own, &state).unwrap();
        assert_eq!((view.button.as_deref(), view.percent), (None, Some(25.0)));
        state.host_update = Some(at(HostUpdatePhase::Restarting));
        assert!(pc_update("arch", own, &state).unwrap().status.unwrap().contains("reconnects"));

        // Rolled back: said, and offered again only on a new click.
        state.host_update = Some(at(HostUpdatePhase::Failed("HIRD build 1066 did not answer, so the hub went back to build 1063.".into())));
        let view = pc_update("arch", own, &state).unwrap();
        assert!(view.failed && view.status.unwrap().contains("went back"));
        assert_eq!(view.button.as_deref(), Some("Update HIRD on arch to build 1066"));

        // Updated: the hub is this window's build, nothing more to show.
        let mut state = hub(own);
        state.host_update = None;
        assert!(pc_update("arch", own, &state).is_none());
        // Another client's update is that client's to show.
        let mut state = hub("0.1.0+1063");
        state.host_update = Some(HostUpdate { build: own.into(), phase: HostUpdatePhase::Installing, requested_here: false });
        assert!(pc_update("arch", own, &state).unwrap().button.is_some());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use hird_protocol::frame::{Frame, FrameDecoder, encode_message_frame};
    use hird_protocol::rpc::Message;

    use super::super::hubs::SavedHub;
    use super::super::{Action, RECLAIM_AFTER, HirdApp};
    use crate::attach::AttachConfig;

    /// A hub on `listener` for one connection: answers `hub/hello` with `hello`, then sends
    /// `after_hello`; every other request gets `{}`.
    fn fake_hub(listener: TcpListener, hello: Value, after_hello: Vec<Message>) {
        fake_hub_accepts(listener, hello, after_hello, 1);
    }

    fn fake_hub_accepts(listener: TcpListener, hello: Value, after_hello: Vec<Message>, accepts: usize) {
        std::thread::spawn(move || {
            for _ in 0..accepts {
                let Ok((stream, _)) = listener.accept() else { return };
                let (hello, after_hello) = (hello.clone(), after_hello.clone());
                std::thread::spawn(move || answer_hello(stream, hello, after_hello, None, false));
            }
        });
    }

    fn answer_hello(mut stream: std::net::TcpStream, hello: Value, after_hello: Vec<Message>, prefs: Option<Value>, stall_after_hello: bool) {
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut decoder = FrameDecoder::new();
        let mut buf = [0; 8192];
        let send = |stream: &mut std::net::TcpStream, m: &Message| {
            let mut bytes = Vec::new();
            encode_message_frame(&serde_json::to_vec(m).unwrap(), &mut bytes).unwrap();
            stream.write_all(&bytes).is_ok()
        };
        loop {
            let Ok(size) = stream.read(&mut buf) else { return };
            if size == 0 { return }
            let Ok(frames) = decoder.decode(&buf[..size]) else { return };
            for frame in frames {
                let Frame::Message(bytes) = frame else { continue };
                let Ok(Message::Request { id, method, .. }) = serde_json::from_slice(&bytes) else { continue };
                let hello_now = method == hird_protocol::attach::names::HELLO;
                if stall_after_hello && !hello_now { continue; }
                let result = if hello_now {
                    hello.clone()
                } else if method == hird_hub::protocol::names::UI_STATE_GET {
                    prefs.clone().unwrap_or_else(|| json!({}))
                } else {
                    json!({})
                };
                let reply = if hello_now && result.get("hubMoved").is_some() {
                    Message::Error { id: Some(id), error: hird_protocol::rpc::ErrorObject::new(
                        hird_protocol::rpc::ErrorCode::from_wire(hird_protocol::attach::HUB_MOVED), "The hub moved."
                    ).with_data(result["hubMoved"].clone()) }
                } else {
                    Message::Response { id, result }
                };
                if !send(&mut stream, &reply) { return }
                if hello_now {
                    for m in &after_hello {
                        if !send(&mut stream, m) { return }
                    }
                }
            }
        }
    }

    pub(crate) fn local(dir: &std::path::Path) -> AttachConfig {
        AttachConfig { paths: hird_hub::HubPaths::under(dir), exe: PathBuf::new(), autostart: None, start_timeout: Duration::from_millis(200), remote: None, bridge: None, expected_hub_id: None, client_hostname: None, startup_dir: None }
    }

    pub(crate) fn window(config: AttachConfig) -> HirdApp {
        let launch = crate::Launch {
            demo: None,
            theme: crate::theme::ThemeChoice::Dark,
            shots: None,
            host_windows: false,
            attach: Some(config),
            desk_hubs: None,
            display: crate::display::DisplayState::default(),
            shell: crate::tray::Shell::new(),
            tray: false,
            updater: crate::updater::Updater::off("tests"),
        };
        HirdApp::from_ctx(&egui::Context::default(), launch)
    }

    fn wait(app: &mut HirdApp, what: &str, ready: impl Fn(&HirdApp) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready(app) {
            assert!(Instant::now() < deadline, "{what}");
            app.client.pump();
            app.hub_upkeep();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn attached_to(app: &HirdApp) -> Option<String> {
        app.hub.as_ref().and_then(|h| h.config.remote.clone())
    }

    fn save_hubs(config_dir: &std::path::Path, hubs: Value) {
        std::fs::create_dir_all(config_dir).unwrap();
        std::fs::write(config_dir.join(super::super::hubs::FILE), serde_json::to_vec(&hubs).unwrap()).unwrap();
    }

    /// Starts and retirements of the hub on this computer, recorded instead of done.
    #[derive(Default)]
    pub(crate) struct FakeLocalHub {
        pub activated: std::sync::Mutex<usize>,
        pub retired: std::sync::Mutex<usize>,
        pub refuse: std::sync::Mutex<Option<String>>,
        pub usage: std::sync::Mutex<crate::local_hub::LocalHubUsage>,
    }

    impl crate::app::local_choice::LocalHubOps for FakeLocalHub {
        fn activate(&self, _: &AttachConfig) -> Result<(), String> {
            *self.activated.lock().unwrap() += 1;
            Ok(())
        }
        fn retire(&self, _: &hird_hub::HubPaths, _: &str) -> Result<(), String> {
            if let Some(why) = self.refuse.lock().unwrap().clone() {
                return Err(why);
            }
            *self.retired.lock().unwrap() += 1;
            Ok(())
        }
        fn usage(&self, _: &hird_hub::HubPaths, _: &str) -> Result<crate::local_hub::LocalHubUsage, String> {
            Ok(*self.usage.lock().unwrap())
        }
    }

    fn with_fake(app: &mut HirdApp) -> std::sync::Arc<FakeLocalHub> {
        let fake = std::sync::Arc::new(FakeLocalHub::default());
        app.desk_hubs.as_mut().unwrap().local_ops = Some(fake.clone());
        fake
    }

    fn settled(app: &mut HirdApp) {
        wait(app, "the hub on this computer was not started or stopped", |a| a.desk_hubs.as_ref().unwrap().local_job.is_none());
    }

    #[test]
    fn a_fresh_install_asks_where_the_hub_runs_and_starts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        let mut app = window(config.clone());
        let fake = with_fake(&mut app);

        assert!(app.choosing_hub(), "the first-run page");
        assert!(app.desk_hubs.as_ref().unwrap().saved.hubs.is_empty(), "no This PC before it is chosen");
        assert!(app.hub.is_none(), "even an attempt to start This PC would create a HubConn");
        app.hub_upkeep();
        assert!(app.hub.is_none());
        assert_eq!(*fake.activated.lock().unwrap(), 0);
        assert!(!config.paths.config_dir.join(super::super::hubs::FILE).exists());
        assert!(!config.paths.settings_file().exists());
        let reopened = window(config);
        assert!(reopened.choosing_hub() && reopened.hub.is_none(), "still a fresh install");
    }

    #[test]
    fn an_existing_install_skips_the_page() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        std::fs::create_dir_all(&config.paths.config_dir).unwrap();
        std::fs::write(config.paths.settings_file(), b"{}").unwrap();
        let app = window(config);
        assert!(!app.choosing_hub());
        assert!(app.hub.as_ref().is_some_and(|h| !h.config.is_remote()), "This PC, as before");
    }

    #[test]
    fn choosing_another_computer_tests_it_saves_it_and_never_starts_a_hub_here() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let hello = json!({ "build": crate::BUILD, "targets": [], "hubId": "h-remote", "hostName": "laptop" });
        fake_hub(listener, hello, Vec::new());
        let mut app = window(config.clone());
        let fake = with_fake(&mut app);

        app.apply(vec![Action::TryHub(address.clone(), "Laptop".into())]);
        assert_eq!(attached_to(&app).as_deref(), Some(address.as_str()));
        assert!(app.choosing_hub(), "the page stays until it answers");
        assert!(app.hub_trying().unwrap().contains(&address));
        assert!(!config.paths.config_dir.join(super::super::hubs::FILE).exists(), "not saved before it answers");
        wait(&mut app, "the hub did not answer", |app| !app.choosing_hub());
        let saved = super::super::hubs::SavedHubs::load(&config.paths.config_dir);
        assert_eq!((saved.hubs.len(), saved.current().address.as_deref()), (1, Some(address.as_str())));
        assert_eq!(saved.current().name(), "Laptop");
        assert!(saved.local_index().is_none(), "no This PC");
        assert_eq!(*fake.activated.lock().unwrap(), 0, "no hub was started here");
        assert!(!config.paths.settings_file().exists());
        let reopened = window(config);
        assert_eq!(attached_to(&reopened).as_deref(), Some(address.as_str()));
        assert!(!reopened.choosing_hub());
    }

    #[test]
    fn a_computer_that_does_not_answer_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        // Nothing listens there.
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let mut app = window(config.clone());
        app.apply(vec![Action::TryHub(address.clone(), String::new())]);
        wait(&mut app, "the attempt did not fail", |app| app.hub.is_none());
        assert!(app.choosing_hub());
        assert!(app.hub_add_error().unwrap().contains("Could not reach"), "{:?}", app.hub_add_error());
        assert_eq!(app.ui.hub_add.0, address, "the address stays typed");
        assert!(!config.paths.config_dir.join(super::super::hubs::FILE).exists());
    }

    #[test]
    fn choosing_this_computer_starts_the_hub_here() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        let mut app = window(config.clone());
        let fake = with_fake(&mut app);

        app.apply(vec![Action::UseThisComputer]);
        assert!(app.local_hub_busy().is_some());
        settled(&mut app);
        assert_eq!(*fake.activated.lock().unwrap(), 1);
        assert!(!app.choosing_hub());
        assert!(app.hub.as_ref().is_some_and(|h| !h.config.is_remote()), "attached to the local hub");
        let saved = super::super::hubs::SavedHubs::load(&config.paths.config_dir);
        assert!(saved.current().is_local() && !saved.needs_choice());
    }

    #[test]
    fn this_pc_is_removed_after_switching_and_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        fake_hub(listener, json!({ "build": crate::BUILD, "targets": [], "hubId": "h-lab", "hostName": "lab" }), vec![]);
        save_hubs(&config.paths.config_dir, json!({ "hubs": [{}, { "address": address, "label": "Lab" }], "selected": "local" }));
        std::fs::create_dir_all(&config.paths.data_dir).unwrap();
        std::fs::write(config.paths.data_dir.join("kept"), b"x").unwrap();
        let mut app = window(config.clone());
        let fake = with_fake(&mut app);
        *fake.usage.lock().unwrap() = crate::local_hub::LocalHubUsage { tailscale_enabled: true, remote_clients: 1 };
        assert_eq!(attached_to(&app), None, "This PC is attached");
        assert!(app.hub_rows()[0].removable);

        app.apply(vec![Action::RemoveHub(0)]);
        assert!(app.ui.remove_local.is_some(), "a confirmation first");
        assert_eq!(*fake.retired.lock().unwrap(), 0);
        wait(&mut app, "who uses the hub was not asked", |a| a.desk_hubs.as_ref().unwrap().usage.is_some());
        let v = app.remove_local_view().unwrap();
        assert!(v.text.contains("stops coordinating") && v.text.contains("will not start at login") && v.text.contains("keeps its data"), "{}", v.text);
        assert!(v.text.contains("1 client"), "the phones are warned: {}", v.text);
        assert!(!v.text.contains("agents run"), "never 'agents run here'");
        assert!(v.switch_needed);
        assert_eq!((v.switch_choices.clone(), v.switch_to), (vec![(1, "Lab".to_owned())], Some(1)));

        app.apply(vec![Action::RemoveLocalConfirm]);
        assert_eq!(attached_to(&app).as_deref(), Some(address.as_str()), "switched before the hub here stops");
        settled(&mut app);
        assert_eq!(*fake.retired.lock().unwrap(), 1, "the hub here was retired: stopped, no start at login");
        let saved = super::super::hubs::SavedHubs::load(&config.paths.config_dir);
        assert_eq!((saved.hubs.len(), saved.current().name().as_str()), (1, "Lab"));
        assert!(config.paths.data_dir.join("kept").exists(), "its data stays");
        assert!(app.can_run_hub_here());

        // Run a hub on this computer: back, first in the list; the window stays on Lab.
        app.apply(vec![Action::UseThisComputer]);
        settled(&mut app);
        assert_eq!(*fake.activated.lock().unwrap(), 1);
        let d = app.desk_hubs.as_ref().unwrap();
        assert_eq!(d.saved.local_index(), Some(0));
        assert_eq!(d.saved.current().name(), "Lab");
        assert_eq!(attached_to(&app).as_deref(), Some(address.as_str()));
        assert!(!app.can_run_hub_here());
    }

    #[test]
    fn removing_the_only_hub_goes_back_to_the_first_run_page() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        save_hubs(&config.paths.config_dir, json!({ "hubs": [{}], "selected": "local" }));
        let mut app = window(config.clone());
        let fake = with_fake(&mut app);
        app.apply(vec![Action::RemoveHub(0)]);
        let v = app.remove_local_view().unwrap();
        assert!(v.switch_needed && v.switch_choices.is_empty());
        app.apply(vec![Action::RemoveLocalConfirm]);
        assert!(app.hub.is_none(), "detached before the hub here stops");
        settled(&mut app);
        assert_eq!(*fake.retired.lock().unwrap(), 1);
        assert!(app.choosing_hub());
        let reopened = window(config);
        assert!(reopened.choosing_hub() && reopened.hub.is_none(), "an empty list stays a choice");
    }

    #[test]
    fn a_refused_removal_keeps_this_pc_and_attaches_again() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        save_hubs(&config.paths.config_dir, json!({ "hubs": [{}], "selected": "local" }));
        let mut app = window(config);
        let fake = with_fake(&mut app);
        *fake.refuse.lock().unwrap() = Some("a transfer is running".into());
        app.apply(vec![Action::RemoveHub(0), Action::RemoveLocalConfirm]);
        settled(&mut app);
        assert!(app.local_hub_error().unwrap().contains("a transfer is running"));
        assert_eq!(app.desk_hubs.as_ref().unwrap().saved.local_index(), Some(0));
        assert!(app.hub.as_ref().is_some_and(|h| !h.config.is_remote()), "attached to This PC again");
    }

    #[test]
    fn a_remote_move_uses_its_tailscale_address_even_when_the_hub_says_local() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let old = listener.local_addr().unwrap().to_string();
        let next_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let next = next_listener.local_addr().unwrap().to_string();
        save_hubs(&config.paths.config_dir, json!({ "selected": old, "hubs": [{}, { "address": old }] }));
        let hello = json!({ "build": crate::BUILD, "targets": [], "hubId": "h-remote", "hostName": "laptop" });
        let moved = Message::notification(hird_protocol::attach::names::MOVED,
            json!({ "hubId": "h-remote", "hostName": "laptop", "address": next, "via": { "kind": "local" } }));
        fake_hub(listener, hello.clone(), vec![moved]);
        fake_hub(next_listener, hello, Vec::new());
        let mut app = window(config);

        wait(&mut app, "the window did not follow the Tailscale address", |app| {
            attached_to(app).as_deref() == Some(next.as_str()) && app.client.state.hub.attached
        });
    }

    #[test]
    fn a_tombstone_attaches_to_the_new_address_instead_of_starting_the_local_hub() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        fake_hub(listener, json!({ "build": crate::BUILD, "targets": [], "hubId": "h-pc", "hostName": "box" }), vec![]);
        save_hubs(&config.paths.config_dir, json!({ "hubs": [{ "hubId": "h-pc", "hostName": "PC" }] }));
        std::fs::create_dir_all(&config.paths.data_dir).unwrap();
        let tombstone = hird_hub::paths::MovedTombstone { hub_id: "h-pc".into(), address: address.clone(), host_name: "box".into(), at_ms: 1, wsl_distro: None, via: None };
        hird_hub::paths::write_moved_tombstone(&config.paths, &tombstone).unwrap();

        let mut app = window(config.clone());
        assert_eq!(attached_to(&app).as_deref(), Some(address.as_str()), "never the local socket");
        let d = app.desk_hubs.as_ref().unwrap();
        assert_eq!(d.saved.hubs.len(), 1, "This PC became the moved hub");
        assert_eq!(d.saved.current().hub_id.as_deref(), Some("h-pc"));
        assert!(d.on_moved_hub());
        wait(&mut app, "the moved hub did not answer", |a| a.client.state.hub.attached);
        assert_eq!(app.desk_hubs.as_ref().unwrap().saved.current().name(), "box");
        assert!(!app.reclaim_offered(), "it answers");
        // Kept for the next start.
        let again = super::super::hubs::SavedHubs::load(&config.paths.config_dir);
        assert_eq!(again.current().address.as_deref(), Some(address.as_str()));
    }

    #[test]
    fn screen_wake_replaces_a_silent_socket_without_showing_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let hello = json!({ "build": crate::BUILD, "targets": [], "hubId": "sleeping" });
            let (old, _) = listener.accept().unwrap();
            let first = hello.clone();
            std::thread::spawn(move || answer_hello(old, first, vec![], None, true));
            let (mut candidate, _) = listener.accept().unwrap();
            candidate.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut buf = [0; 8192];
            let mut decoder = FrameDecoder::new();
            let id = loop {
                let n = candidate.read(&mut buf).unwrap();
                assert_ne!(n, 0);
                if let Some(Frame::Message(bytes)) = decoder.decode(&buf[..n]).unwrap().first() {
                    let Message::Request { method, id, .. } = serde_json::from_slice(bytes).unwrap() else { panic!() };
                    assert_eq!(method, hird_protocol::attach::names::PING, "do not take over an unproven path");
                    break id;
                }
            };
            let mut bytes = Vec::new();
            encode_message_frame(&serde_json::to_vec(&Message::Response { id, result: json!({}) }).unwrap(), &mut bytes).unwrap();
            candidate.write_all(&bytes).unwrap();
            answer_hello(candidate, hello, vec![], None, false);
        });
        let mut app = window(AttachConfig { remote: Some(address), ..local(dir.path()) });
        wait(&mut app, "first hello", |a| a.client.state.hub.attached);
        app.shell.hidden = true;
        app.client.set_background(true);
        let old = std::sync::Arc::downgrade(&app.hub.as_ref().unwrap().attach);
        app.screen_woke();
        wait(&mut app, "wake candidate hello", |a| old.upgrade().is_none() && a.client.state.hub.attached);
        assert!(app.client.background());
        assert_eq!(app.client.state.hub.hub_id.as_deref(), Some("sleeping"));
        assert!(!app.client.state.hub.offer_recovery);
        drop(app);
        server.join().unwrap();
    }

    #[test]
    fn coming_back_into_view_reattaches_a_lost_remote_hub_at_once() {
        // The phone, in the background, lost its hub; the backoff grew to its cap. Coming back
        // to the front must not leave the user waiting out the rest of it (nor a network change).
        let dir = tempfile::tempdir().unwrap();
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let mut app = window(AttachConfig { remote: Some(address), ..local(dir.path()) });
        wait(&mut app, "the attempt did not fail", |a| a.hub.as_ref().unwrap().next_reattach.is_some());
        for network_changed in [false, true] {
            let h = app.hub.as_mut().unwrap();
            h.reattach_delay = super::super::REATTACH_MAX;
            h.next_reattach = Some(Instant::now() + super::super::REATTACH_MAX);
            app.check_hub_link(network_changed);
            let h = app.hub.as_ref().unwrap();
            assert!(h.next_reattach.is_some_and(|at| at <= Instant::now()), "reattach goes now ({network_changed})");
            assert_eq!(h.reattach_delay, super::super::REATTACH_FIRST, "from the first delay again ({network_changed})");
        }
        // So does Try again (the chat's, while the hub is away).
        let h = app.hub.as_mut().unwrap();
        h.reattach_delay = super::super::REATTACH_MAX;
        h.next_reattach = Some(Instant::now() + super::super::REATTACH_MAX);
        app.apply(vec![Action::RetryHub]);
        let h = app.hub.as_ref().unwrap();
        assert!(h.next_reattach.is_some_and(|at| at <= Instant::now()), "Try again goes now");
        assert_eq!(h.reattach_delay, super::super::REATTACH_FIRST, "Try again starts from the first delay");
    }

    #[test]
    fn a_network_change_replaces_an_attempt_stuck_on_the_old_network() {
        let dir = tempfile::tempdir().unwrap();
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let mut app = window(AttachConfig { remote: Some(address), ..local(dir.path()) });
        wait(&mut app, "the attempt did not fail", |a| a.hub.as_ref().unwrap().next_reattach.is_some());
        // An attempt is in flight (its connect waits on a path that is gone).
        let stuck = std::sync::Arc::new(std::sync::Mutex::new(crate::attach::HubAttach::stuck()));
        let h = app.hub.as_mut().unwrap();
        h.next_reattach = None;
        h.attach = stuck.clone();
        app.check_hub_link(false);
        assert!(std::sync::Arc::ptr_eq(&app.hub.as_ref().unwrap().attach, &stuck), "back in view: the attempt goes on");
        app.check_hub_link(true);
        assert!(!std::sync::Arc::ptr_eq(&app.hub.as_ref().unwrap().attach, &stuck), "a network change starts a new one");
    }

    #[test]
    fn automatic_recovery_keeps_the_retry_surface_hidden_until_the_grace_ends() {
        let dir = tempfile::tempdir().unwrap();
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let mut app = window(AttachConfig { remote: Some(address), ..local(dir.path()) });
        wait(&mut app, "the attempt did not fail", |a| a.hub.as_ref().unwrap().next_reattach.is_some());
        assert!(app.client.state.hub.offer_recovery, "first connection failed");
        let h = app.hub.as_mut().unwrap();
        h.established = true;
        h.mobile_vpn = true;
        h.lost_since = Some(Instant::now());
        h.next_reattach = Some(Instant::now() + Duration::from_secs(60));
        app.hub_upkeep();
        assert!(!app.client.state.hub.offer_recovery);
        assert!(app.client.state.hub.connection_hint().is_some());
        app.hub.as_mut().unwrap().lost_since = Some(Instant::now() - super::super::QUIET_RECONNECT);
        app.hub_upkeep();
        assert!(app.client.state.hub.offer_recovery);
        assert!(app.client.state.hub.connection_hint().is_none());
    }

    #[test]
    fn failed_attempts_right_after_a_network_change_do_not_stretch_the_wait() {
        use super::super::{NETWORK_SETTLE, REATTACH_SETTLING_MAX};
        let dir = tempfile::tempdir().unwrap();
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let mut app = window(AttachConfig { remote: Some(address), ..local(dir.path()) });
        let mut attempt = |app: &mut HirdApp, changed: Option<Instant>| {
            wait(app, "the attempt did not fail", |a| a.hub.as_ref().unwrap().next_reattach.is_some());
            let h = app.hub.as_mut().unwrap();
            h.network_changed_at = changed;
            h.reattach_delay = Duration::from_millis(800);
            h.next_reattach = Some(Instant::now());
            app.hub_upkeep();
            app.hub.as_ref().unwrap().reattach_delay
        };
        assert_eq!(attempt(&mut app, Some(Instant::now())), REATTACH_SETTLING_MAX, "capped while the network settles");
        assert_eq!(attempt(&mut app, Instant::now().checked_sub(NETWORK_SETTLE)), Duration::from_millis(1600), "doubling again after");
        assert_eq!(attempt(&mut app, None), Duration::from_millis(1600));
    }

    #[test]
    fn a_moved_hub_that_does_not_answer_can_be_started_here_again() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        // Nothing listens there.
        let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        std::fs::create_dir_all(&config.paths.data_dir).unwrap();
        let tombstone = hird_hub::paths::MovedTombstone { hub_id: "h-pc".into(), address: address.clone(), host_name: "box".into(), at_ms: 1, wsl_distro: None, via: None };
        hird_hub::paths::write_moved_tombstone(&config.paths, &tombstone).unwrap();
        let mut app = window(config.clone());
        assert_eq!(attached_to(&app).as_deref(), Some(address.as_str()));
        wait(&mut app, "the attempt did not fail", |a| a.hub.as_ref().unwrap().lost_since.is_some());
        assert!(!app.reclaim_offered(), "not at the first failed attempt");
        app.apply(vec![Action::ReclaimHub]);
        assert!(hird_hub::paths::moved_tombstone(&config.paths).unwrap().is_some(), "nothing happens before it is offered");
        app.hub.as_mut().unwrap().lost_since = Some(Instant::now() - RECLAIM_AFTER);
        assert!(app.reclaim_offered());
        assert!(app.reclaim_line().unwrap().contains("box"));
        assert!(app.hub_rows()[0].reclaim);
        app.apply(vec![Action::ReclaimHub]);
        assert!(hird_hub::paths::moved_tombstone(&config.paths).unwrap().is_none(), "the tombstone is gone");
        let d = app.desk_hubs.as_ref().unwrap();
        assert!(d.saved.current().is_local());
        assert_eq!(d.saved.current().hub_id.as_deref(), Some("h-pc"));
        assert!(d.moved_here.is_none());
        assert_eq!(attached_to(&app), None, "attached to the local hub again");
    }

    #[test]
    fn switching_hubs_attaches_to_the_chosen_one_and_hub_moved_follows_the_hub() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        let (a_addr, b_addr) = (a.local_addr().unwrap().to_string(), b.local_addr().unwrap().to_string());
        let moved = Message::notification(hird_protocol::attach::names::MOVED, json!({ "hubId": "h-a", "address": b_addr, "hostName": "newbox" }));
        fake_hub(a, json!({ "build": crate::BUILD, "targets": [], "hubId": "h-a", "hostName": "oldbox" }), vec![moved]);
        fake_hub(b, json!({ "build": crate::BUILD, "targets": [], "hubId": "h-a", "hostName": "newbox" }), vec![]);
        save_hubs(&config.paths.config_dir, json!({ "hubs": [{}, { "address": a_addr, "label": "Lab" }], "selected": "local" }));

        let mut app = window(config.clone());
        assert_eq!(attached_to(&app), None, "This PC is selected");
        assert_eq!(app.hub_badge().as_deref(), Some("T"), "two hubs: the badge shows");
        let rows = app.hub_rows();
        assert_eq!((rows[1].name.as_str(), rows[1].status.as_str(), rows[1].selected), ("Lab", "Not attached", false));
        assert!(rows[0].removable && rows[1].removable, "This PC through its own confirmation (P435)");

        app.apply(vec![Action::SelectHub(1)]);
        assert_eq!(attached_to(&app).as_deref(), Some(a_addr.as_str()));
        // Its hello names it; then it moves, and the window follows to the same entry.
        wait(&mut app, "the window did not follow the hub", |app| attached_to(app).as_deref() == Some(b_addr.as_str()));
        let d = app.desk_hubs.as_ref().unwrap();
        assert_eq!(d.saved.hubs.len(), 2);
        assert_eq!(d.saved.selected, 1);
        let entry: &SavedHub = d.saved.current();
        assert_eq!((entry.address.as_deref(), entry.hub_id.as_deref(), entry.label.as_deref()), (Some(b_addr.as_str()), Some("h-a"), Some("Lab")));
        assert!(d.moved_here.is_none(), "it was not this PC's hub");
        wait(&mut app, "the moved hub did not answer", |a| a.client.state.hub.attached);
        assert_eq!(app.hub_rows()[1].status, "Connected");

        // Add and remove through the actions.
        app.apply(vec![Action::AddHub("desk".into(), String::new())]);
        assert_eq!(app.desk_hubs.as_ref().unwrap().saved.hubs.len(), 3);
        app.apply(vec![Action::AddHub("desk:47380".into(), String::new())]);
        assert!(app.hub_add_error().unwrap().contains("already saved"));
        app.apply(vec![Action::RemoveHub(2)]);
        app.apply(vec![Action::RemoveHub(1)]);
        assert_eq!(app.desk_hubs.as_ref().unwrap().saved.hubs.len(), 2, "the attached hub is not removed");
    }

    #[test]
    fn switching_hubs_never_carries_over_the_old_theme() {
        use crate::theme::{Palette, ThemeChoice};
        use hird_core::prefs::keys::THEME;
        use hird_core::themes::Theme;

        let harbor = Theme::parse(br##"{"name":"Harbor","colors":{"bg":"#131F2B"}}"##).unwrap();
        let dawn = Theme::parse(br##"{"name":"Dawn","base":"light","colors":{"bg":"#FAF0E0"}}"##).unwrap();
        let stored = |theme: &Theme| json!({ "mode": "custom", "catalog": {
            "selected": theme.name, "entries": { (&theme.name): theme }
        }});
        let harbor_state = stored(&harbor);
        for (destination, mode) in [
            (json!({}), ThemeChoice::System),
            (json!({ (THEME): "light" }), ThemeChoice::Light),
            (json!({ (THEME): stored(&dawn) }), ThemeChoice::Custom),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let config = local(dir.path());
            let fixture = |id: &'static str, prefs: Value, accepts| {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let address = listener.local_addr().unwrap().to_string();
                std::thread::spawn(move || {
                    let hello = json!({ "build": crate::BUILD, "targets": [], "hubId": id });
                    for _ in 0..accepts {
                        let (stream, _) = listener.accept().unwrap();
                        let (hello, prefs) = (hello.clone(), prefs.clone());
                        std::thread::spawn(move || answer_hello(stream, hello, Vec::new(), Some(prefs), false));
                    }
                });
                address
            };
            let a = fixture("theme-a", json!({ "values": { (THEME): &harbor_state } }), 2);
            let b = fixture("theme-b", json!({ "values": destination }), 1);
            save_hubs(&config.paths.config_dir, json!({
                "hubs": [{ "address": a }, { "address": b }], "selected": a
            }));
            let mut app = window(config);
            let ready = |a: &HirdApp| a.hub.as_ref().unwrap().prefs_loaded;
            let assert_default = |app: &HirdApp| {
                assert_eq!(app.ui.theme, ThemeChoice::System);
                assert!(app.ui.themes.entries.is_empty());
                assert_ne!(app.palette_for(&app.ctx), Palette::custom(&harbor));
            };

            wait(&mut app, "hub A did not load its theme", ready);
            assert_eq!(app.ui.theme, ThemeChoice::Custom);
            assert_eq!(app.palette_for(&app.ctx), Palette::custom(&harbor));

            app.apply(vec![Action::SelectHub(1)]);
            assert_default(&app);
            wait(&mut app, "hub B did not load preferences", ready);
            assert_eq!(app.ui.theme, mode);
            if mode == ThemeChoice::Custom {
                assert_eq!(app.palette_for(&app.ctx), Palette::custom(&dawn));
                assert_eq!(app.ui.themes.entries.len(), 1);
            } else {
                assert!(app.ui.themes.entries.is_empty());
            }

            app.apply(vec![Action::SelectHub(0)]);
            assert_default(&app);
            wait(&mut app, "hub A did not restore its theme", ready);
            assert_eq!(app.ui.theme, ThemeChoice::Custom);
            assert_eq!(app.palette_for(&app.ctx), Palette::custom(&harbor));
            assert_eq!(app.ui.themes.entries.len(), 1);
        }
    }

    #[test]
    fn a_refused_address_follows_only_a_verified_saved_hub() {
        for remember_old_id in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let config = local(dir.path());
            let old = TcpListener::bind("127.0.0.1:0").unwrap();
            let wrong = TcpListener::bind("127.0.0.1:0").unwrap();
            let destination = TcpListener::bind("127.0.0.1:0").unwrap();
            let old = {
                let address = old.local_addr().unwrap().to_string();
                drop(old);
                address
            };
            let wrong_address = wrong.local_addr().unwrap().to_string();
            let new_address = destination.local_addr().unwrap().to_string();
            fake_hub(wrong, json!({ "build": crate::BUILD, "targets": [], "hubId": "h-unrelated" }), vec![]);
            fake_hub_accepts(destination, json!({
                "build": crate::BUILD, "targets": [], "hubId": "h-kept", "hostName": "newbox",
                "movedFrom": if remember_old_id { vec![] } else { vec![old.clone()] }
            }), vec![], 2);
            let old_id = remember_old_id.then_some("h-kept");
            save_hubs(&config.paths.config_dir, json!({
                "hubs": [{ "address": old, "hubId": old_id, "hostName": "oldbox" },
                         { "address": wrong_address }, { "address": new_address }],
                "selected": old,
            }));
            let mut app = window(config.clone());
            wait(&mut app, "the window did not follow the matching hub", |a|
                a.client.state.hub.attached && attached_to(a).as_deref() == Some(new_address.as_str()));
            assert!(app.client.errors.iter().any(|e| e.text == "Switched to newbox after oldbox moved."));
            let saved = super::super::hubs::SavedHubs::load(&config.paths.config_dir);
            assert_eq!(saved.current().address.as_deref(), Some(new_address.as_str()));
            assert_eq!(saved.current().hub_id.as_deref(), Some("h-kept"));
        }
    }

    #[test]
    fn a_stale_address_can_answer_hello_with_its_move_record() {
        let dir = tempfile::tempdir().unwrap();
        let config = local(dir.path());
        let stale = TcpListener::bind("127.0.0.1:0").unwrap();
        let arrival = TcpListener::bind("127.0.0.1:0").unwrap();
        let old_address = stale.local_addr().unwrap().to_string();
        let new_address = arrival.local_addr().unwrap().to_string();
        fake_hub(stale, json!({ "hubMoved": {
            "hubId": "h-kept", "address": new_address, "hostName": "destination",
            "via": { "kind": "local" }
        } }), vec![]);
        fake_hub(arrival, json!({ "build": crate::BUILD, "targets": [], "hubId": "h-kept" }), vec![]);
        save_hubs(&config.paths.config_dir, json!({
            "hubs": [{ "address": old_address }], "selected": old_address,
        }));
        let mut app = window(config);
        wait(&mut app, "the window did not follow the redirect", |a|
            a.client.state.hub.attached && attached_to(a).as_deref() == Some(new_address.as_str()));
    }

    #[test]
    fn the_phone_has_no_saved_hubs_and_shows_where_the_hub_moved() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let moved = Message::notification(hird_protocol::attach::names::MOVED, json!({ "hubId": "h", "address": "100.64.0.9:47380", "hostName": "box" }));
        fake_hub(listener, json!({ "build": crate::BUILD, "targets": [], "hubId": "h", "hostName": "PC" }), vec![moved]);
        let mut app = window(AttachConfig::remote(address.clone(), hird_hub::HubPaths::under(dir.path())));
        assert!(app.desk_hubs.is_none());
        assert!(app.hub_badge().is_none() && app.hub_rows().is_empty());
        wait(&mut app, "hub/moved did not arrive", |a| a.client.state.hub.moved.is_some());
        assert_eq!(attached_to(&app).as_deref(), Some(address.as_str()), "the phone's controller does not move itself");
    }

    #[test]
    fn background_offline_pauses_reattach_until_network_returns() {
        let dir = tempfile::tempdir().unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = closed.local_addr().unwrap().to_string();
        drop(closed);
        let mut app = window(AttachConfig::remote(address, hird_hub::HubPaths::under(dir.path())));
        app.shell.hidden = true;
        app.hub.as_mut().unwrap().network_offline = true;
        wait(&mut app, "background offline did not pause reattach", |a| {
            a.hub.as_ref().is_some_and(|h| {
                h.offline_paused
                    && h.next_reattach.is_some_and(|at| at.saturating_duration_since(Instant::now()) > Duration::from_secs(1200))
            })
        });
        // Screen-on while still offline must not turn off the offline pause.
        app.screen_woke();
        let h = app.hub.as_ref().unwrap();
        assert!(h.network_offline);
        assert!(h.offline_paused);
        // Network coming back (shell.networkState online: true + shell.network) resumes immediately.
        app.hub.as_mut().unwrap().network_offline = false;
        app.check_hub_link(true);
        let h = app.hub.as_ref().unwrap();
        assert!(!h.network_offline);
        assert!(!h.offline_paused);
        assert!(h.next_reattach.is_some_and(|at| at <= Instant::now() + Duration::from_secs(1)));
    }
}
