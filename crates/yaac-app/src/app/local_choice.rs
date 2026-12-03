//! The hub on this computer is a choice (P435, docs/07-ui.md#where-the-hub-runs-p435-proposed).
//!
//! A fresh install shows the first-run page **Where should YAAC coordinate your agents?** before
//! any connection is made: **On this computer** starts a hub here ([`crate::local_hub::activate`]),
//! **On another computer** tries the hub at a Tailscale address and saves it once it answers.
//! Settings → Hubs can remove This PC (its hub is retired: stopped, no start at login, data
//! kept) and bring it back (**Run a hub on this computer**). The calls that start or stop the
//! hub block, so they run on a thread of their own and [`YaacApp::local_hub_upkeep`] carries on
//! when they answer.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use yaac_core::link::DetachedLink;
use yaac_protocol::ClientId;

use super::{Client, DeskHubs, HubSshPending, YaacApp};
use crate::attach::AttachConfig;
use crate::local_hub::LocalHubUsage;

/// What starts and retires the hub on this computer: the system's ([`crate::local_hub`]), or a
/// test's.
pub(crate) trait LocalHubOps: Send + Sync {
    fn activate(&self, config: &AttachConfig) -> Result<(), String>;
    fn retire(&self, paths: &yaac_hub::HubPaths, build: &str) -> Result<(), String>;
    fn usage(&self, paths: &yaac_hub::HubPaths, build: &str) -> Result<LocalHubUsage, String>;
}

/// [`crate::local_hub`] itself.
pub(crate) struct SystemLocalHub;

impl LocalHubOps for SystemLocalHub {
    fn activate(&self, config: &AttachConfig) -> Result<(), String> {
        crate::local_hub::activate(config)
    }
    fn retire(&self, paths: &yaac_hub::HubPaths, build: &str) -> Result<(), String> {
        crate::local_hub::retire(paths, build)
    }
    fn usage(&self, paths: &yaac_hub::HubPaths, build: &str) -> Result<LocalHubUsage, String> {
        crate::local_hub::usage(paths, build)
    }
}

/// A start or a retirement of the hub on this computer, running.
pub(crate) enum LocalJob {
    /// **On this computer** (`select`: from the first-run page) or **Run a hub on this computer**.
    Activate { select: bool, rx: Receiver<Result<(), String>> },
    /// **Remove This PC**: the window has already switched to `switch_to` (or detached).
    Retire { rx: Receiver<Result<(), String>> },
}

/// Settings → Hubs → Remove This PC, open: the hub picked to switch to when This PC is the
/// attached hub (`None`: no hub, back to the first-run page).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RemoveLocal {
    pub switch_to: Option<String>,
}

use yaac_core::settings::hubs::{RemoveLocalView, RetireDestination};

/// The first-run page's text (P435): the owner's words. Agents run on targets; the hub is
/// where they are coordinated.
pub(crate) mod copy {
    pub(crate) const TITLE: &str = "Where should YAAC coordinate your agents?";
    pub(crate) const INTRO: &str = "Your agents run on your targets — this computer, WSL, SSH servers. The hub is the one place that connects to all of them and relays their work and messages.";
    pub(crate) const HERE: &str = "On this computer";
    pub(crate) const HERE_DETAIL: &str = "This computer becomes the hub. It connects to your targets and must stay on for your other devices (phone, other computers) to reach it.";
    pub(crate) const HERE_HINT: &str = "Recommended for the computer you use most.";
    pub(crate) const HERE_BUTTON: &str = "Use this computer";
    pub(crate) const ELSEWHERE: &str = "On another computer";
    pub(crate) const ELSEWHERE_DETAIL: &str = "Use a hub you already run elsewhere. This window connects to it; your agents keep running on that hub's targets.";
    pub(crate) const TAILSCALE: &str = "Both computers must be on the same Tailscale network, and the hub there must allow clients over Tailscale (Settings → Android on that computer). The connection is tested before it is saved.";
    pub(crate) const ELSEWHERE_BUTTON: &str = "Connect";
    pub(crate) const RUN_HERE: &str = "Run a hub on this computer";
    pub(crate) const RUN_HERE_DETAIL: &str = "This computer becomes a hub again, from the data it kept, and starts at login.";
}

impl DeskHubs {
    /// The ops in use.
    pub(crate) fn local_ops(&self) -> Arc<dyn LocalHubOps> {
        self.local_ops.clone().unwrap_or_else(|| Arc::new(SystemLocalHub))
    }
}

impl YaacApp {
    /// The window attaches to no hub (This PC is being retired with nothing to switch to).
    pub(crate) fn detach_from_hub(&mut self) {
        self.client.flush_drafts();
        self.keep_device_drafts(true);
        self.hub = None;
        self.client = Client::new(Box::new(DetachedLink), crate::BUILD, ClientId::new("window"));
        self.ssh = Box::new(HubSshPending::default());
        self.browsers = Default::default();
        self.preview_ui = Default::default();
        self.browser_agent = Default::default();
        self.ui.composer_history_loading = None;
        self.ui.hubs_menu = false;
    }

    /// The first-run page is shown: no hub is chosen (or the one being tried has not answered).
    pub(crate) fn choosing_hub(&self) -> bool {
        self.desk_hubs.as_ref().is_some_and(|d| d.saved.needs_choice() || d.saved.pending())
    }

    /// The hub on this computer is being started or stopped: what to say meanwhile.
    pub(crate) fn local_hub_busy(&self) -> Option<&'static str> {
        match self.desk_hubs.as_ref()?.local_job.as_ref()? {
            LocalJob::Activate { .. } => Some("Starting the hub on this computer…"),
            LocalJob::Retire { .. } => Some("Stopping the hub on this computer…"),
        }
    }

    /// Settings → Hubs offers **Run a hub on this computer**: This PC is not in the list and its
    /// hub did not move away (that one has **Start the hub here again**).
    pub(crate) fn can_run_hub_here(&self) -> bool {
        self.desk_hubs.as_ref().is_some_and(|d| d.saved.local_index().is_none() && d.moved_here.is_none() && d.local_job.is_none())
    }

    /// Why the last start or removal of the hub on this computer failed.
    pub(crate) fn local_hub_error(&self) -> Option<&str> {
        self.desk_hubs.as_ref()?.local_error.as_deref()
    }

    /// The hub being tried from the first-run page, while it has not answered.
    pub(crate) fn hub_trying(&self) -> Option<String> {
        let d = self.desk_hubs.as_ref().filter(|d| d.saved.pending())?;
        Some(format!("Connecting to {}…", d.saved.current().address.clone().unwrap_or_default()))
    }

    /// **On this computer** / **Run a hub on this computer**: start the hub here (off the UI
    /// thread), then add This PC.
    pub(crate) fn use_this_computer(&mut self) {
        let Some(d) = &mut self.desk_hubs else { return };
        if d.local_job.is_some() || d.saved.local_index().is_some() || d.moved_here.is_some() {
            return;
        }
        let select = d.saved.needs_choice() || d.saved.pending();
        if d.saved.pending() {
            // A hub being tried from the first-run page is given up.
            d.saved.drop_pending();
            self.detach_from_hub();
        }
        let Some(d) = &mut self.desk_hubs else { return };
        let (ops, config, ctx) = (d.local_ops(), d.local.clone(), self.ctx.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let started = std::thread::Builder::new().name("yaac-local-hub".into()).spawn(move || {
            let _ = tx.send(ops.activate(&config));
            ctx.request_repaint();
        });
        d.add_error = None;
        match started {
            Ok(_) => {
                d.local_error = None;
                d.local_job = Some(LocalJob::Activate { select, rx });
            }
            Err(e) => d.local_error = Some(format!("Could not start the hub on this computer: {e}")),
        }
    }

    /// The first-run page's **Connect**: try that hub; it is saved once it answers.
    pub(crate) fn try_remote_hub(&mut self, address: String, label: String) {
        let Some(d) = &mut self.desk_hubs else { return };
        if d.local_job.is_some() {
            return;
        }
        d.local_error = None;
        match d.saved.add_pending(&address, &label) {
            Ok(_) => {
                d.add_error = None;
                self.attach_selected_hub();
            }
            Err(e) => {
                d.add_error = Some(e);
                self.ui.hub_add = (address, label);
            }
        }
    }

    /// The hub tried from the first-run page answered (kept) or could not be reached (forgotten,
    /// and why is shown on the page).
    pub(crate) fn pending_hub_upkeep(&mut self) {
        let Some(d) = &mut self.desk_hubs else { return };
        if !d.saved.pending() {
            return;
        }
        let hub = &self.client.state.hub;
        if let yaac_core::state::HelloOutcome::WindowOutdated { message } = &hub.outcome {
            if self.updater.follow_hub(hub.build.as_deref(), false) {
                // The hub answered. Keep its address so the updated window can connect.
                d.saved.keep_pending();
                return;
            }
            let message = message.clone();
            #[cfg(all(target_os = "linux", feature = "desktop"))]
            let message = if self.updater.package_managed() {
                format!("{message} {}", crate::updater::PACKAGE_MANAGED)
            } else {
                message
            };
            d.saved.drop_pending();
            d.add_error = Some(message);
            self.detach_from_hub();
            return;
        }
        if let yaac_core::state::HelloOutcome::HubOutdated { hub_build } = &hub.outcome
            && yaac_core::update::offers_host_update(crate::BUILD, Some(hub_build))
        {
            d.saved.keep_pending();
            return;
        }
        #[cfg(all(target_os = "linux", feature = "desktop"))]
        if let yaac_core::state::HelloOutcome::HubOutdated { hub_build } = &hub.outcome
            && !hub_build.is_empty()
        {
            let message = crate::updater::older_hub_message(hub_build);
            self.ui.hub_add = (
                d.saved.current().address.clone().unwrap_or_default(),
                d.saved.current().label.clone().unwrap_or_default(),
            );
            d.saved.drop_pending();
            d.add_error = Some(message);
            self.detach_from_hub();
            return;
        }
        if hub.attached {
            d.saved.keep_pending();
            return;
        }
        let failed = self.hub.as_ref().and_then(|h| h.attach.lock().ok().map(|a| a.status())).and_then(|s| match s {
            crate::attach::LinkStatus::Failed(e) => Some(e),
            crate::attach::LinkStatus::Closed => Some("the connection closed".to_owned()),
            _ => None,
        });
        if let Some(e) = failed {
            let address = d.saved.current().address.clone().unwrap_or_default();
            let label = d.saved.current().label.clone().unwrap_or_default();
            d.saved.drop_pending();
            d.add_error = Some(format!(
                "Could not reach {address}: {e}. Check that both computers are on Tailscale and that the hub there allows clients over Tailscale."
            ));
            self.ui.hub_add = (address, label);
            self.detach_from_hub();
        }
    }

    /// Settings → Hubs → Remove on This PC: open the confirmation, and ask who uses the hub.
    pub(crate) fn remove_local_open(&mut self) {
        let Some(d) = &mut self.desk_hubs else { return };
        let Some(local) = d.saved.local_index() else { return };
        let switch_to = (local == d.saved.selected)
            .then(|| d.saved.hubs.iter().find(|hub| !hub.is_local()).map(|hub| hub.key()))
            .flatten();
        self.ui.remove_local = Some(RemoveLocal { switch_to });
        d.usage = None;
        let (ops, paths, ctx) = (d.local_ops(), d.local.paths.clone(), self.ctx.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        if std::thread::Builder::new().name("yaac-local-usage".into()).spawn(move || {
            let _ = tx.send(ops.usage(&paths, crate::BUILD));
            ctx.request_repaint();
        }).is_ok() {
            d.usage_rx = Some(rx);
        }
    }

    /// What the confirmation says, and whether it can go ahead.
    pub(crate) fn remove_local_view(&self) -> Option<RemoveLocalView> {
        let panel = self.ui.remove_local.as_ref()?;
        let d = self.desk_hubs.as_ref()?;
        let local = d.saved.local_index()?;
        let phones = match &d.usage {
            Some(Ok(u)) if u.remote_clients > 0 => {
                let n = u.remote_clients;
                let (clients, are) = if n == 1 { ("client", "is") } else { ("clients", "are") };
                format!("{n} {clients} on other devices {are} attached to it now and will lose it, as will phones that reach it over Tailscale.")
            }
            Some(Ok(u)) if u.tailscale_enabled => "It accepts clients over Tailscale: phones and other computers that use it lose it.".to_owned(),
            Some(Ok(_)) => "No phone or other computer can reach it now.".to_owned(),
            _ => "Phones and other computers that use it lose it.".to_owned(),
        };
        let text = format!(
            "The hub on this computer stops coordinating: its connections to your targets close. Turns keep running on the targets; nothing is lost. \
             It will not start at login. {phones} YAAC keeps its data on this computer: “{}” brings it back.",
            copy::RUN_HERE
        );
        let switch_needed = local == d.saved.selected;
        let switch_choices = if switch_needed {
            d.saved.hubs.iter().filter(|hub| !hub.is_local())
                .map(|hub| RetireDestination { key: hub.key(), name: hub.name() }).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let switch_to = panel.switch_to.clone().filter(|_| switch_needed);
        let blocked = if d.local_job.is_some() {
            Some("The hub on this computer is being started or stopped.".to_owned())
        } else if matches!(self.updater.phase, crate::updater::Phase::StoppingHub { .. }) {
            Some("YAAC is being updated.".to_owned())
        } else if switch_to.as_ref().is_some_and(|key| !switch_choices.iter().any(|hub| &hub.key == key)) {
            Some("The selected destination is no longer saved. Choose another hub or cancel.".into())
        } else {
            None
        };
        Some(RemoveLocalView {
            title: format!("Remove {}?", d.saved.hubs[local].name()),
            text,
            switch_choices,
            switch_needed,
            switch_to,
            blocked,
        })
    }

    /// The confirmation's **Remove**: switch away (or detach), then retire the hub here.
    pub(crate) fn remove_local_confirm(&mut self) {
        let Some(view) = self.remove_local_view() else { return };
        if view.blocked.is_some() {
            return;
        }
        if view.switch_needed {
            if let Some(key) = view.switch_to {
                let Some(desk) = &mut self.desk_hubs else { return };
                let Some(index) = desk.saved.hubs.iter().position(|hub| !hub.is_local() && hub.key() == key) else { return };
                if !desk.saved.select(index) {
                    return;
                }
                self.attach_selected_hub();
            } else if view.switch_choices.is_empty() {
                self.detach_from_hub();
            } else {
                return;
            }
        }
        self.ui.remove_local = None;
        let Some(d) = &mut self.desk_hubs else { return };
        let (ops, paths, ctx) = (d.local_ops(), d.local.paths.clone(), self.ctx.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        let started = std::thread::Builder::new().name("yaac-local-hub".into()).spawn(move || {
            let _ = tx.send(ops.retire(&paths, crate::BUILD));
            ctx.request_repaint();
        });
        match started {
            Ok(_) => {
                d.local_error = None;
                d.local_job = Some(LocalJob::Retire { rx });
            }
            Err(e) => {
                d.local_error = Some(format!("This PC was not removed: {e}"));
                self.reattach_after_failed_retire();
            }
        }
    }

    /// The window detached from This PC to remove it, and it was not removed: attach again.
    fn reattach_after_failed_retire(&mut self) {
        if self.hub.is_none() && self.desk_hubs.as_ref().is_some_and(|d| !d.saved.needs_choice()) {
            self.attach_selected_hub();
        }
    }

    /// A start or retirement of the hub here answered; who uses it was found out.
    pub(crate) fn local_hub_upkeep(&mut self) {
        self.pending_hub_upkeep();
        let Some(d) = &mut self.desk_hubs else { return };
        if let Some(rx) = &d.usage_rx {
            match rx.try_recv() {
                Ok(u) => {
                    d.usage = Some(u);
                    d.usage_rx = None;
                }
                Err(TryRecvError::Disconnected) => d.usage_rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let result = match &d.local_job {
            None => return,
            Some(LocalJob::Activate { rx, .. } | LocalJob::Retire { rx }) => match rx.try_recv() {
                Ok(r) => r,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err("it stopped without an answer".into()),
            },
        };
        match d.local_job.take() {
            Some(LocalJob::Activate { select, .. }) => match result {
                Ok(()) => {
                    let first = d.saved.needs_choice();
                    d.saved.add_local(select);
                    if first || select {
                        self.attach_selected_hub();
                    }
                }
                Err(e) => d.local_error = Some(format!("Could not start the hub on this computer: {e}")),
            },
            Some(LocalJob::Retire { .. }) => match result {
                Ok(()) => {
                    let selected = d.saved.selected;
                    d.saved.remove_local(Some(selected));
                    d.usage = None;
                    // Detached from This PC with another hub left: attach to that one.
                    if self.hub.is_none() && !d.saved.needs_choice() {
                        self.attach_selected_hub();
                    }
                }
                Err(e) => {
                    d.local_error = Some(format!("This PC was not removed: {e}"));
                    self.reattach_after_failed_retire();
                }
            },
            None => {}
        }
    }
}
