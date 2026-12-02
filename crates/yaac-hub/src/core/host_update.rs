//! `hub/update/request` (frozen; [`crate::host_update`], docs/install.md#updating-from-the-phone):
//! a phone newer than this hub asks for its build to be installed on this computer.
//!
//! Accepted after any `hub/hello` on every attach route, for a released build newer than this hub's. One request is one
//! attempt (invariant 10): the hub never tries again by itself, and a second request while one
//! runs is refused. The work runs on a thread of its own, never on the I/O thread; every
//! step is reported to every client as `hub/update/progress`, so the window on this computer
//! says what is about to happen before the installer closes it.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use yaac_protocol::OpId;
use yaac_protocol::attach::host_update::{CHECKING, CLEARED, DOWNLOADING, FAILED, INSTALLING, SUCCEEDED, codes};
use yaac_protocol::attach::{ConnectionStatus, HostUpdateParams, HostUpdateProgress, HostUpdateResult, TargetTransport};

use super::{ClientKey, Core, CoreEvent, ErrorObject, Hello, Message, RpcId, Value, attach, build_number, hub_err, parse, to_value};
use crate::host_update::HostRelease;

/// Progress is reported at most this often while downloading (and at the end).
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(500);

/// Recheck an outstanding warning while an About view can still be open.
const REPORT_CHECK_EVERY: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct PlatformReports {
    last: Option<HostUpdateProgress>,
    waiting: HashSet<ClientKey>,
    generation: u64,
    checking: bool,
    next: Option<Instant>,
}

/// The update under way. Cleared when it fails; kept once the installer is started, so no
/// other request is taken before the installer stops this hub.
#[derive(Debug)]
pub(super) struct Running {
    op: OpId,
    build: String,
    phase: &'static str,
    wsl: bool,
    /// The hub exits once the installer succeeds (WSL, a Linux service).
    restarts: bool,
    done: u64,
    total: u64,
    /// The request, answered once the release is found (or not).
    request: Option<(ClientKey, RpcId)>,
}

/// What the update thread reports.
#[derive(Debug)]
pub(crate) enum Event {
    Report { generation: u64, progress: Option<HostUpdateProgress> },
    Found { op: OpId, result: Result<(String, u64), String> },
    Progress { op: OpId, done: u64, total: u64 },
    Failed { op: OpId, message: String },
    Installing { op: OpId, ready: Option<std::sync::mpsc::Sender<()>> },
    /// Installed; the hub exits for its service to start the new binary.
    Installed { op: OpId },
}

/// `<version>+<id>` with a numeric id and a version of digits, letters, `.` and `-` only: it
/// becomes part of a release tag in a URL.
pub(crate) fn is_release_build(build: &str) -> bool {
    let Some((version, id)) = build.split_once('+') else { return false };
    version.starts_with(|c: char| c.is_ascii_digit())
        && version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
}

impl Core {
    pub(super) fn wsl_update_running(&self) -> bool {
        self.host_update.as_ref().is_some_and(|r| r.wsl)
    }

    pub(super) fn installing_wsl_update(&self) -> bool {
        self.host_update.as_ref().is_some_and(|r| (r.wsl || r.restarts) && r.phase == INSTALLING)
    }

    fn windows_targets(&self) -> Vec<yaac_protocol::TargetId> {
        self.targets.values().filter(|t| t.def.enabled && matches!(t.def.transport, TargetTransport::WindowsInterop(_)))
            .map(|t| t.def.id.clone()).collect()
    }

    pub(super) fn host_update_request(&mut self, client: ClientKey, id: &RpcId, params: Value) -> Option<Result<Value, ErrorObject>> {
        let c = self.clients.get(&client)?;
        if c.hello == Hello::None {
            return Some(Err(hub_err(super::ext::codes::HELLO_REQUIRED, "send hub/hello first")));
        }
        let p: HostUpdateParams = match parse(params) {
            Ok(p) => p,
            Err(e) => return Some(Err(e)),
        };
        let mine = &self.cfg.build;
        let Some(hub_number) = build_number(mine) else {
            return Some(Err(hub_err(codes::NOT_NEWER, format!("This computer runs a development build of YAAC ({mine}); it is not updated from releases."))));
        };
        let wanted = p.build.trim();
        if !is_release_build(wanted) {
            return Some(Err(hub_err(codes::NOT_NEWER, format!("{wanted} is not a YAAC release build."))));
        }
        if build_number(wanted).is_none_or(|n| n <= hub_number) {
            return Some(Err(hub_err(codes::NOT_NEWER, format!("This computer already runs YAAC {mine}; it is never moved to an older or the same build ({wanted})."))));
        }
        let Some(installer) = self.cfg.host_installer.clone() else {
            return Some(Err(hub_err(codes::UNSUPPORTED, "Updating YAAC is not supported on this host. Update it using its installation method.")));
        };
        if let Some(r) = &self.host_update {
            return Some(Err(hub_err(codes::IN_PROGRESS, format!("YAAC {} is already being installed on this computer ({}).", r.build, r.phase))));
        }
        let wsl = installer.updates_wsl_hub();
        let restarts = installer.restarts_hub();
        if (wsl || restarts) && self.transfer.is_some() {
            return Some(Err(hub_err(codes::IN_PROGRESS, "Wait for the hub move to finish before installing an update.")));
        }
        let op = p.op_id;
        let build = wanted.to_owned();
        let generation = self.platform_reports.generation.wrapping_add(1);
        self.platform_reports = PlatformReports { generation, ..PlatformReports::default() };
        self.host_update = Some(Running { op: op.clone(), build: build.clone(), phase: CHECKING, wsl, restarts, done: 0, total: 0, request: Some((client, id.clone())) });
        self.host_update_announce();
        let tx = self.tx.clone();
        let send = move |e: Event| {
            tx.send(CoreEvent::HostUpdate(e)).is_ok()
        };
        let started = std::thread::Builder::new().name("yaac-hub-update".into()).spawn(move || run(installer.as_ref(), wsl, restarts, &op, &build, &send));
        if let Err(e) = started {
            self.host_update = None;
            return Some(Err(hub_err(codes::UNAVAILABLE, format!("Could not start the update: {e}"))));
        }
        None
    }

    pub(super) fn host_update_event(&mut self, event: Event) {
        if let Event::Report { generation, progress } = event {
            self.platform_update_report_ready(generation, progress);
            return;
        }
        let Some(r) = self.host_update.as_mut() else { return };
        match event {
            Event::Found { op, result } if op == r.op => {
                let request = r.request.take();
                match result {
                    Ok((build, size)) => {
                        (r.phase, r.done, r.total) = (DOWNLOADING, 0, size);
                        if let Some((client, id)) = request {
                            self.reply(client, id, Ok(to_value(&HostUpdateResult { build, size })));
                        }
                        self.host_update_announce();
                    }
                    Err(message) => {
                        self.host_update = None;
                        if let Some((client, id)) = request {
                            self.reply(client, id, Err(hub_err(codes::UNAVAILABLE, message)));
                        }
                    }
                }
            }
            Event::Progress { op, done, total } if op == r.op => {
                (r.done, r.total) = (done, total);
                self.host_update_announce();
            }
            Event::Failed { op, message } if op == r.op => {
                let build = r.build.clone();
                let installing = r.phase == INSTALLING;
                let resume = r.wsl && installing;
                self.host_update = None;
                if resume {
                    for id in self.windows_targets() {
                        self.start_target(&id);
                    }
                }
                crate::core::log(format!("the update to {build} failed: {message}"));
                let progress = HostUpdateProgress { op_id: op, build, phase: FAILED.into(), done: 0, total: 0, message: Some(message) };
                if installing && self.cfg.platform_update_report.is_some() {
                    self.platform_reports.last = Some(progress.clone());
                }
                self.host_update_notify(&progress);
            }
            Event::Installing { op, ready } if op == r.op => {
                r.phase = INSTALLING;
                self.host_update_announce();
                if let Some(ready) = ready {
                    let supervisors: Vec<_> = self.windows_targets().iter().filter_map(|id| {
                        self.stop_target(id, super::state(ConnectionStatus::Offline, Some("YAAC is updating on Windows.".into())))
                    }).collect();
                    tokio::spawn(async move {
                        for supervisor in supervisors {
                            let _ = supervisor.await;
                        }
                        let _ = ready.send(());
                    });
                }
            }
            Event::Installed { op } if op == r.op => self.exit = Some(super::ExitReason::HostUpdated),
            _ => {}
        }
    }

    /// After a client's `hub/hello`: how the last update of this hub's binary ended, when it
    /// failed or was rolled back a short while ago ([`crate::service_update::report`]).
    pub(super) fn host_update_report(&mut self, client: ClientKey) {
        if self.host_update.is_some() || !self.clients.get(&client).is_some_and(|c| c.hello != Hello::None) {
            return;
        }
        if self.cfg.platform_update_report.is_some() {
            self.platform_reports.waiting.insert(client);
            self.poll_platform_update_report(Instant::now());
        } else if let Some(progress) = self.current_service_update_report() {
            self.send_update_report(client, &progress);
        }
    }

    fn current_service_update_report(&self) -> Option<HostUpdateProgress> {
        let progress = self.cfg.host_update_report.as_ref()?;
        let record = crate::service_update::read_record(&self.cfg.paths.data_dir).ok().flatten()?;
        if record.op_id != progress.op_id {
            return None;
        }
        let mut progress = crate::service_update::report(&record, crate::service_update::now_ms())?;
        if self.cfg.hub_kind != Some(attach::HubKind::Wsl)
            && build_number(&self.cfg.build).zip(build_number(&progress.build)).is_some_and(|(running, wanted)| running >= wanted)
        {
            progress.phase = SUCCEEDED.into();
            progress.message = Some(format!("The hub is running YAAC {}.", self.cfg.build));
        }
        Some(progress)
    }

    pub(super) fn poll_platform_update_report(&mut self, now: Instant) {
        let Some(read) = self.cfg.platform_update_report.as_ref() else { return };
        let state = &mut self.platform_reports;
        let has_warning = state.last.as_ref().is_some_and(|p| p.phase == FAILED);
        if self.host_update.is_some() || state.checking || self.clients.is_empty()
            || (state.waiting.is_empty() && (!has_warning || state.next.is_some_and(|next| now < next)))
        {
            return;
        }
        let read = read.clone();
        let tx = self.tx.clone();
        let generation = state.generation;
        state.next = Some(now + REPORT_CHECK_EVERY);
        state.checking = std::thread::Builder::new().name("yaac-update-report".into()).spawn(move || {
            let _ = tx.send(CoreEvent::HostUpdate(Event::Report { generation, progress: read() }));
        }).is_ok();
        if !state.checking {
            state.waiting.clear();
        }
    }

    fn platform_update_report_ready(&mut self, generation: u64, progress: Option<HostUpdateProgress>) {
        if self.platform_reports.generation != generation {
            return;
        }
        let progress = progress.or_else(|| self.current_service_update_report());
        let state = &mut self.platform_reports;
        state.checking = false;
        let waiting = std::mem::take(&mut state.waiting);
        let previous = std::mem::replace(&mut state.last, progress.clone());
        match progress {
            Some(progress) if previous.as_ref() != Some(&progress) => self.host_update_notify(&progress),
            Some(progress) => {
                for client in waiting {
                    self.send_update_report(client, &progress);
                }
            }
            None => {
                if let Some(mut previous) = previous {
                    previous.phase = CLEARED.into();
                    previous.message = None;
                    self.host_update_notify(&previous);
                }
            }
        }
    }

    fn send_update_report(&self, client: ClientKey, progress: &HostUpdateProgress) {
        if let Some(c) = self.clients.get(&client).filter(|c| c.hello != Hello::None) {
            let _ = c.tx.send(Message::notification(attach::names::UPDATE_PROGRESS, to_value(progress)));
        }
    }

    /// Tells every client how the update stands.
    fn host_update_announce(&self) {
        let Some(r) = &self.host_update else { return };
        let progress = HostUpdateProgress { op_id: r.op.clone(), build: r.build.clone(), phase: r.phase.into(), done: r.done, total: r.total, message: None };
        self.host_update_notify(&progress);
    }

    /// To every client that said hello, whatever its build: the phone that asked is of another
    /// build, and the window here must hear it before the installer closes it.
    fn host_update_notify(&self, progress: &HostUpdateProgress) {
        let message = Message::notification(attach::names::UPDATE_PROGRESS, to_value(progress));
        for c in self.clients.values().filter(|c| c.hello != Hello::None) {
            let _ = c.tx.send(message.clone());
        }
    }
}

/// The update thread: find, download and verify, start the installer. Each step once.
fn run(installer: &dyn crate::host_update::HostInstaller, wsl: bool, restarts: bool, op: &OpId, build: &str, send: &dyn Fn(Event) -> bool) {
    let release: HostRelease = match installer.find(build) {
        Ok(r) if r.build == build => r,
        Ok(r) => {
            let message = format!("GitHub answered with YAAC {} instead of {build}.", r.build);
            send(Event::Found { op: op.clone(), result: Err(message) });
            return;
        }
        Err(message) => {
            send(Event::Found { op: op.clone(), result: Err(message) });
            return;
        }
    };
    send(Event::Found { op: op.clone(), result: Ok((release.build.clone(), release.size)) });
    let mut last: Option<std::time::Instant> = None;
    let downloaded = installer.download(&release, &mut |done, total| {
        let now = std::time::Instant::now();
        if done >= total || last.is_none_or(|at| now.duration_since(at) >= PROGRESS_EVERY) {
            last = Some(now);
            send(Event::Progress { op: op.clone(), done, total });
        }
    });
    if let Err(message) = downloaded {
        send(Event::Failed { op: op.clone(), message });
        return;
    }
    // Said before the installer starts: it closes the window here within seconds.
    let (ready, paused) = if wsl {
        let (tx, rx) = std::sync::mpsc::channel();
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    if !send(Event::Installing { op: op.clone(), ready }) {
        return;
    }
    if paused.is_some_and(|rx| rx.recv().is_err()) {
        return;
    }
    match installer.install_op(&release, op) {
        Err(message) => { send(Event::Failed { op: op.clone(), message }); }
        Ok(()) if wsl || restarts => { send(Event::Installed { op: op.clone() }); }
        Ok(()) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::is_release_build;

    #[test]
    fn only_release_builds_become_tags() {
        assert!(is_release_build("0.1.0+1060"));
        assert!(is_release_build("0.2.0-rc.1+1061"));
        for bad in ["0.1.0+dev.ab", "0.1.0", "+1060", "0.1.0+", "0.1.0/../x+1060", "v0.1.0+1060", "0.1.0+10 60", "0.1.0+1060+1"] {
            assert!(!is_release_build(bad), "{bad}");
        }
    }
}
