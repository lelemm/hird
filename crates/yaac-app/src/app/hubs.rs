//! Saved hubs on the desktop (P412, docs/15-hub-transfer.md, docs/07-ui.md#several-hubs-on-desktop).
//!
//! The window keeps a list of hubs it can attach to: **This PC** (the local hub, over the local
//! socket) and any number of hubs on other machines by their Tailscale address. One is attached
//! at a time. The list is the host's own (`hubs.json` in the config dir, next to `display.json`),
//! never the hub cache: it says which hub to attach to, so it cannot live in a hub.
//!
//! A hub that moved (`hub/moved`, or the tombstone `moved.json` the old hub left in its data
//! dir) keeps its entry and `hubId`; only how it is reached changes. The window reaches a hub
//! that moved to one of its targets the way it reached that target, without Tailscale
//! (`via`: `wsl.exe` or `ssh` to `yaac hub-bridge` there); its Tailscale `address` is the
//! phones' way in. A hub that moved back to the PC's Windows is This PC again.
//!
//! The list can be empty (P435): a fresh install has no hub until the user chooses one on the
//! first-run page, and This PC can be removed. An empty list is that page.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use yaac_protocol::attach::TargetTransport;

/// The port a hub's Tailscale attach listener uses when an address names none.
pub(crate) const DEFAULT_PORT: u16 = 47380;

/// The file, in the host's config dir.
pub(crate) const FILE: &str = "hubs.json";

/// The key of This PC in the file's `selected`.
const LOCAL_KEY: &str = "local";

/// One saved hub.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedHub {
    /// `host:port` of a hub on another machine; `None` is This PC (the local hub).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// What the user called it when adding it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The hub's stable id, from its last `hub/hello`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_id: Option<String>,
    /// The hub's machine name, from its last `hub/hello`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    /// The build it last reported in hello, kept when another hub is selected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// A hub that moved to one of the PC's targets: how this window reaches it without
    /// Tailscale (`hub/moved`'s `via`: `wsl` or `ssh`). Then `address` is only shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<TargetTransport>,
}

/// What [`SavedHubs::current`] answers for an empty list. Never attached: an empty list is the
/// first-run page.
static NO_HUB: SavedHub = SavedHub { address: None, label: None, hub_id: None, host_name: None, build: None, via: None };

impl SavedHub {
    fn local() -> Self {
        Self::default()
    }

    /// This PC: the local hub over the local socket.
    pub(crate) fn is_local(&self) -> bool {
        self.address.is_none() && self.bridge().is_none()
    }

    /// The target a moved hub is reached through (`wsl`, `ssh`), when this window reaches it
    /// that way.
    pub(crate) fn bridge(&self) -> Option<&TargetTransport> {
        self.via.as_ref().filter(|v| matches!(v, TargetTransport::Wsl(_) | TargetTransport::Ssh(_)))
    }

    pub(crate) fn key(&self) -> String {
        match self.bridge() {
            Some(TargetTransport::Wsl(w)) => format!("wsl:{}", w.distro.to_lowercase()),
            Some(TargetTransport::Ssh(s)) if s.via.is_some() => {
                use sha2::{Digest as _, Sha256};
                let route = serde_json::to_vec(s).expect("SSH transport serializes");
                format!("ssh-wsl:{:x}", Sha256::digest(route))
            }
            Some(TargetTransport::Ssh(s)) => format!("ssh:{}", yaac_hub::ssh::Ident::from_transport(s).label()),
            _ => self.address.clone().unwrap_or_else(|| LOCAL_KEY.to_owned()),
        }
    }

    /// A live hello can prove an existing identity or an address recorded by the transfer.
    pub(super) fn matches_hello(&self, hello: &yaac_protocol::attach::HelloResult) -> bool {
        let Some(id) = hello.hub_id.as_deref().filter(|id| !id.is_empty()) else { return false };
        match &self.hub_id {
            Some(expected) => expected == id,
            None => self.bridge().is_none() && self.address.as_ref().is_some_and(|address|
                hello.moved_from.iter().filter_map(|a| normalize(a)).any(|a| a.eq_ignore_ascii_case(address))),
        }
    }

    /// The label the user gave it (Add a hub, Rename…), when there is one.
    pub(crate) fn label(&self) -> Option<&str> {
        self.label.as_deref().map(str::trim).filter(|l| !l.is_empty())
    }

    /// The name shown: the label the user gave it, else [`Self::own_name`].
    pub(crate) fn name(&self) -> String {
        self.label().map_or_else(|| self.own_name(), str::to_owned)
    }

    /// The hub's own name, without the label: This PC (also when its hub lives in one of its
    /// WSL distros), else the hub's machine name from `hub/hello`, else the address's machine.
    pub(crate) fn own_name(&self) -> String {
        let named = || self.host_name.clone().filter(|n| !n.is_empty());
        match (self.bridge(), &self.address) {
            (Some(TargetTransport::Wsl(w)), _) => format!("This PC (in WSL: {})", w.distro),
            (Some(TargetTransport::Ssh(s)), _) => named().unwrap_or_else(|| s.host.clone()),
            (_, None) => "This PC".to_owned(),
            (_, Some(address)) => named().unwrap_or_else(|| crate::attach::machine_name(address).to_owned()),
        }
    }

    /// The line under the name: the hub's own name when a label is shown instead (unless they
    /// read the same), then how it is reached.
    pub(crate) fn detail(&self) -> String {
        let own = self.own_name();
        match self.label() {
            Some(l) if !l.eq_ignore_ascii_case(&own) => format!("{own} · {}", self.address_text()),
            _ => self.address_text(),
        }
    }

    /// How it is reached, shown under the name (and the phones' Tailscale address).
    pub(crate) fn address_text(&self) -> String {
        let phones = |text: String| match &self.address {
            Some(a) => format!("{text} · phones: {a}"),
            None => format!("{text} · phones: no Tailscale there yet"),
        };
        match self.bridge() {
            Some(TargetTransport::Wsl(w)) => phones(format!("In WSL ({})", w.distro)),
            Some(TargetTransport::Ssh(s)) => phones(format!("Over SSH ({})", yaac_hub::ssh::Ident::from_transport(s).label())),
            _ => self.address.clone().unwrap_or_else(|| "This computer's hub".to_owned()),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    hubs: Vec<SavedHub>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected: Option<String>,
}

/// Writes go off the UI thread, newest wins.
#[derive(Default)]
struct Writer {
    lock: Arc<Mutex<()>>,
    generation: Arc<AtomicU64>,
}

#[derive(Debug)]
struct LaunchSelection {
    saved: Option<String>,
    previous: Option<String>,
    temporary: Option<String>,
}

/// The saved hubs and which one the window attaches to.
pub(crate) struct SavedHubs {
    pub hubs: Vec<SavedHub>,
    pub selected: usize,
    path: Option<PathBuf>,
    /// `hubs.json` was there and could be read (an existing install, P435).
    existed: bool,
    /// The selected hub was added on the first-run page and is kept only once it answers:
    /// nothing is written until then.
    pending: bool,
    /// Tests write synchronously.
    sync_writes: bool,
    writer: Writer,
    /// Exact persisted key, including profiles whose selection was implicit.
    stored_selection: Option<String>,
    launch: Option<LaunchSelection>,
}

impl std::fmt::Debug for SavedHubs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedHubs").field("hubs", &self.hubs).field("selected", &self.selected).finish_non_exhaustive()
    }
}

/// `host`, `host:port` or `[v6]:port` with the default port added when there is none; `None`
/// for an empty or malformed address.
pub(crate) fn normalize(address: &str) -> Option<String> {
    let a = address.trim();
    if a.is_empty() || a.contains(char::is_whitespace) || a.contains('/') {
        return None;
    }
    if let Some(rest) = a.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        return match tail {
            "" => Some(format!("[{host}]:{DEFAULT_PORT}")),
            t => t.strip_prefix(':').filter(|p| p.parse::<u16>().is_ok()).map(|p| format!("[{host}]:{p}")),
        };
    }
    // A bare IPv6 address has several colons and no port.
    if a.matches(':').count() > 1 {
        return a.parse::<std::net::Ipv6Addr>().ok().map(|ip| format!("[{ip}]:{DEFAULT_PORT}"));
    }
    match a.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && port.parse::<u16>().is_ok() => Some(format!("{host}:{port}")),
        Some(_) => None,
        None => Some(format!("{a}:{DEFAULT_PORT}")),
    }
}

fn remote_address(address: &str) -> Result<String, String> {
    normalize(address).ok_or_else(|| "Enter the hub's Tailscale name or address, like desk or desk.tailnet.ts.net:47380.".to_owned())
}

impl SavedHubs {
    /// The list in `config_dir` (This PC alone when there is no file or it cannot be read; see
    /// [`Self::existed`]).
    pub(crate) fn load(config_dir: &Path) -> Self {
        let path = config_dir.join(FILE);
        let file: Option<File> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let existed = file.is_some();
        Self::from_file(file.unwrap_or_default(), existed, Some(path))
    }

    /// Whether `hubs.json` was there: an install that already chose its hubs.
    pub(crate) fn existed(&self) -> bool {
        self.existed
    }

    /// A fresh install: no hub until the user chooses one (P435).
    pub(crate) fn start_empty(&mut self) {
        self.hubs.clear();
        self.selected = 0;
    }

    /// A list kept in memory only (tests).
    #[cfg(test)]
    pub(crate) fn in_memory(hubs: Vec<SavedHub>, selected: usize) -> Self {
        let mut s = Self::from_file(File { hubs, selected: None }, true, None);
        s.selected = selected.min(s.hubs.len().saturating_sub(1));
        s
    }

    fn from_file(file: File, existed: bool, path: Option<PathBuf>) -> Self {
        let mut hubs: Vec<SavedHub> = Vec::new();
        for h in file.hubs {
            let h = match &h.address {
                None => h,
                Some(a) => match normalize(a) {
                    Some(address) => SavedHub { address: Some(address), ..h },
                    None => continue,
                },
            };
            if !hubs.iter().any(|o| o.key() == h.key()) {
                hubs.push(h);
            }
        }
        // No file: This PC, until the window knows whether this is a fresh install. A file
        // with no hubs is a choice (This PC was removed): the first-run page.
        if hubs.is_empty() && !existed {
            hubs.push(SavedHub::local());
        }
        let stored_selection = file.selected;
        let selected = stored_selection.as_ref().and_then(|k| hubs.iter().position(|h| h.key() == *k));
        let saved_remote = hubs.iter().position(|h| !h.is_local());
        let selected = selected.or_else(|| cfg!(target_os = "linux").then_some(saved_remote).flatten()).unwrap_or(0);
        Self { hubs, selected, existed, pending: false, path, sync_writes: cfg!(test), writer: Writer::default(), stored_selection, launch: None }
    }

    /// The hub the window attaches to (an unattached placeholder when the list is empty).
    pub(crate) fn current(&self) -> &SavedHub {
        self.hubs.get(self.selected).unwrap_or(&NO_HUB)
    }

    /// Where This PC is in the list, when it is there.
    pub(crate) fn local_index(&self) -> Option<usize> {
        self.hubs.iter().position(SavedHub::is_local)
    }

    /// Whether the badge and the drop-down are shown.
    pub(crate) fn several(&self) -> bool {
        self.hubs.len() > 1
    }

    /// No hub is chosen: the first-run page asks where the hub runs, before any connection
    /// (P435). A hub being tried from that page is not a choice yet either.
    pub(crate) fn needs_choice(&self) -> bool {
        self.hubs.is_empty()
    }

    /// The selected hub was added on the first-run page and has not answered yet.
    pub(crate) fn pending(&self) -> bool {
        self.pending
    }

    fn file(&self) -> File {
        match &self.launch {
            None => File { hubs: self.hubs.clone(), selected: self.hubs.get(self.selected).map(SavedHub::key) },
            Some(launch) => File {
                hubs: self.hubs.iter().filter(|h| launch.temporary.as_ref() != Some(&h.key())).cloned().collect(),
                selected: launch.saved.clone(),
            },
        }
    }

    fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(bytes)?;
        tmp.persist(path)?;
        Ok(())
    }

    fn save(&mut self) {
        if self.pending {
            return;
        }
        let file = self.file();
        self.stored_selection.clone_from(&file.selected);
        let Some(path) = self.path.clone() else { return };
        let Ok(bytes) = serde_json::to_vec_pretty(&file) else { return };
        let generation = self.writer.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let write = {
            let lock = self.writer.lock.clone();
            let latest = self.writer.generation.clone();
            move || {
                let _guard = lock.lock();
                if latest.load(Ordering::SeqCst) != generation {
                    return;
                }
                let _ = Self::write(&path, &bytes);
            }
        };
        if self.sync_writes {
            write();
        } else {
            let _ = std::thread::Builder::new().name("yaac-hubs-save".into()).spawn(write);
        }
    }

    #[cfg(all(target_os = "linux", feature = "desktop"))]
    pub(super) fn restart_save(&self) -> impl FnOnce() -> Result<(), String> + use<> {
        let path = self.path.clone();
        let file = self.file();
        let lock = self.writer.lock.clone();
        let generation = self.writer.generation.clone();
        move || {
            let Some(path) = path else { return Ok(()) };
            let _guard = lock.lock().map_err(|e| e.to_string())?;
            generation.fetch_add(1, Ordering::SeqCst);
            let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
            Self::write(&path, &bytes).map_err(|e| format!("Could not save {}: {e}", path.display()))
        }
    }

    /// Adds a hub on another machine. Returns its index, or why it cannot be added.
    pub(crate) fn add(&mut self, address: &str, label: &str, select: bool) -> Result<usize, String> {
        let address = remote_address(address)?;
        if self.hubs.iter().any(|h| h.address.as_deref() == Some(address.as_str())) {
            return Err(format!("{address} is already saved."));
        }
        let label = label.trim();
        self.hubs.push(SavedHub { address: Some(address), label: (!label.is_empty()).then(|| label.to_owned()), ..Default::default() });
        let index = self.hubs.len() - 1;
        if select {
            self.selected = index;
        }
        self.save();
        Ok(index)
    }

    /// The first-run page's **Connect**: the hub is selected and tried, and kept (written) only
    /// once it answers ([`Self::keep_pending`]); [`Self::drop_pending`] forgets it.
    pub(crate) fn add_pending(&mut self, address: &str, label: &str) -> Result<usize, String> {
        self.drop_pending();
        let address = remote_address(address)?;
        let label = label.trim();
        self.hubs.push(SavedHub { address: Some(address), label: (!label.is_empty()).then(|| label.to_owned()), ..Default::default() });
        self.selected = self.hubs.len() - 1;
        self.pending = true;
        Ok(self.selected)
    }

    /// The hub tried from the first-run page answered: keep it.
    pub(crate) fn keep_pending(&mut self) {
        if std::mem::take(&mut self.pending) {
            self.save();
        }
    }

    /// The hub tried from the first-run page did not answer: forget it.
    pub(crate) fn drop_pending(&mut self) {
        if std::mem::take(&mut self.pending) && self.selected < self.hubs.len() {
            self.hubs.remove(self.selected);
            self.selected = 0;
        }
    }

    /// This PC comes back (first run's **On this computer**, Settings → Hubs → **Run a hub on
    /// this computer**): first in the list, selected when `select` or when it is the only hub.
    pub(crate) fn add_local(&mut self, select: bool) -> usize {
        self.drop_pending();
        let index = match self.local_index() {
            Some(i) => i,
            None => {
                self.hubs.insert(0, SavedHub::local());
                if self.hubs.len() > 1 {
                    self.selected += 1;
                }
                0
            }
        };
        if select || self.hubs.len() == 1 {
            self.selected = index;
        }
        self.save();
        index
    }

    /// This PC is removed (its hub was retired): `switch_to` is the hub selected instead when
    /// This PC was. Removing the only hub leaves the list empty: the first-run page.
    pub(crate) fn remove_local(&mut self, switch_to: Option<usize>) -> bool {
        let Some(index) = self.local_index() else { return false };
        let key = match (index == self.selected, switch_to) {
            (true, Some(to)) if to != index => self.hubs.get(to).map(SavedHub::key),
            (true, _) => None,
            (false, _) => Some(self.current().key()),
        };
        self.hubs.remove(index);
        self.selected = key.and_then(|k| self.hubs.iter().position(|h| h.key() == k)).unwrap_or(0);
        self.save();
        true
    }

    /// Selects a direct Tailscale address for this launch.
    #[cfg(feature = "desktop")]
    pub(crate) fn select_remote_for_launch(&mut self, address: &str) -> Result<(), String> {
        let address = remote_address(address)?;
        let saved = self.stored_selection.clone();
        let previous = self.hubs.get(self.selected).map(SavedHub::key);
        let mut temporary = None;
        self.selected = self.hubs.iter().position(|h| h.bridge().is_none() && h.address.as_deref() == Some(&address)).unwrap_or_else(|| {
            temporary = Some(address.clone());
            self.hubs.push(SavedHub { address: Some(address), ..Default::default() });
            self.hubs.len() - 1
        });
        self.launch = Some(LaunchSelection { saved, previous, temporary });
        Ok(())
    }

    /// Keep probing read-only until a different saved route proves it is the same hub.
    pub(super) fn accept_candidate(&mut self, key: &str, hello: &yaac_protocol::attach::HelloResult) -> bool {
        let old = self.current();
        let Some(index) = self.hubs.iter().position(|h| h.key() == key) else { return false };
        if index == self.selected || !old.matches_hello(hello)
            || self.hubs[index].hub_id.as_ref().is_some_and(|id| Some(id) != hello.hub_id.as_ref())
        {
            return false;
        }
        let old_key = old.key();
        let old_label = old.label.clone();
        // Remember the identity at the retired address as well, including for stale launch flags.
        self.hubs[self.selected].hub_id.clone_from(&hello.hub_id);
        self.selected = index;
        self.hubs[index].hub_id.clone_from(&hello.hub_id);
        self.hubs[index].host_name.clone_from(&hello.host_name);
        if self.hubs[index].label.is_none() {
            self.hubs[index].label = old_label;
        }
        if let Some(launch) = &mut self.launch
            && launch.previous.as_ref() == Some(&old_key)
        {
            launch.saved = Some(key.to_owned());
            launch.previous.clone_from(&launch.saved);
        }
        self.save();
        true
    }

    /// Renames the saved hub with this [`SavedHub::key`]: `label`, trimmed; empty goes back to
    /// the hub's own name. Saved; `false` when no such hub is saved.
    pub(crate) fn rename(&mut self, key: &str, label: &str) -> bool {
        let Some(h) = self.hubs.iter_mut().find(|h| h.key() == key) else { return false };
        let label = label.trim();
        let label = (!label.is_empty()).then(|| label.to_owned());
        if h.label != label {
            h.label = label;
            self.save();
        }
        true
    }

    /// Whether `index` can be removed: not the attached hub (switch away first), never the last.
    /// This PC always can, through [`Self::remove_local`] (its hub is retired first).
    pub(crate) fn removable(&self, index: usize) -> bool {
        index < self.hubs.len() && (self.hubs[index].is_local() || (index != self.selected && self.hubs.len() > 1))
    }

    /// Removes a saved hub on another computer (the hub itself is never touched).
    pub(crate) fn remove(&mut self, index: usize) -> bool {
        if !self.removable(index) || self.hubs[index].is_local() {
            return false;
        }
        self.hubs.remove(index);
        if index < self.selected {
            self.selected -= 1;
        }
        self.save();
        true
    }

    /// Selects a hub; `true` when that changed which hub the window attaches to.
    pub(crate) fn select(&mut self, index: usize) -> bool {
        if index >= self.hubs.len() || (index == self.selected && self.launch.is_none()) {
            return false;
        }
        let key = self.hubs[index].key();
        self.drop_pending();
        if let Some(launch) = self.launch.take()
            && let Some(temporary) = launch.temporary.filter(|temp| temp != &key)
        {
            self.hubs.retain(|hub| hub.key() != temporary);
        }
        self.selected = self.hubs.iter().position(|hub| hub.key() == key).unwrap_or(0);
        self.save();
        true
    }

    /// The attached hub answered `hub/hello`: remember its id and machine name.
    pub(crate) fn hello(&mut self, hub_id: Option<&str>, host_name: Option<&str>) {
        let Some(h) = self.hubs.get_mut(self.selected) else { return };
        let id = hub_id.map(str::to_owned).or_else(|| h.hub_id.clone());
        let name = host_name.map(str::to_owned).or_else(|| h.host_name.clone());
        if h.hub_id != id || h.host_name != name {
            h.hub_id = id;
            h.host_name = name;
            if self.launch.as_ref().and_then(|launch| launch.temporary.as_ref()) != Some(&h.key()) {
                self.save();
            }
        }
    }

    /// Remember a build observed on a verified attach route.
    pub(crate) fn record_build(&mut self, key: &str, build: &str) {
        let Some(hub) = self.hubs.iter_mut().find(|h| h.key() == key) else { return };
        if hub.build.as_deref() != Some(build) {
            hub.build = Some(build.to_owned());
            self.save();
        }
    }

    /// A hub moved (`hub/moved`, or the tombstone): the entry with that `hubId` (else This
    /// PC, else the selected one) takes the new way in. `via`: how this window reaches it
    /// (`wsl`, `ssh`: through that target; `local`: it is This PC again); without one, the
    /// Tailscale `address` (older hubs). Any other entry for the same hub or way in is dropped.
    /// The moved hub is selected when its entry was. Returns whether the attached hub changed
    /// where it is reached.
    pub(crate) fn moved(&mut self, hub_id: &str, address: &str, host_name: &str, via: Option<&TargetTransport>) -> bool {
        if self.hubs.is_empty() {
            return false;
        }
        let address = normalize(address);
        let index = self.hubs.iter().position(|h| h.hub_id.as_deref() == Some(hub_id))
            .or_else(|| self.hubs.iter().position(|h| h.is_local() && h.hub_id.is_none()));
        index.is_some_and(|index| self.move_entry(index, hub_id, address.as_deref(), host_name, via))
    }

    pub(super) fn moved_current(&mut self, hub_id: &str, address: &str, host_name: &str, via: Option<&TargetTransport>) -> bool {
        if self.current().hub_id.as_deref().is_some_and(|id| id != hub_id)
            || self.hubs.is_empty()
        {
            return false;
        }
        let address = normalize(address);
        self.move_entry(self.selected, hub_id, address.as_deref(), host_name, via)
    }

    fn move_entry(&mut self, index: usize, hub_id: &str, address: Option<&str>, host_name: &str, via: Option<&TargetTransport>) -> bool {
        if address.is_none() && !matches!(via, Some(TargetTransport::Wsl(_) | TargetTransport::Ssh(_) | TargetTransport::Local(_))) {
            return false;
        }
        let address = address.map(str::to_owned);
        let was_selected = index == self.selected;
        let before = self.hubs[index].clone();
        let mut entry = before.clone();
        entry.hub_id = Some(hub_id.to_owned());
        if matches!(via, Some(TargetTransport::Local(_))) {
            // Back on this PC's Windows: the local socket again.
            // The label stays: it is the user's name for this hub, wherever it runs (P412).
            (entry.address, entry.via, entry.host_name) = (None, None, None);
        } else {
            entry.via = via.filter(|v| matches!(v, TargetTransport::Wsl(_) | TargetTransport::Ssh(_))).cloned();
            entry.address = address.clone();
            if !host_name.is_empty() {
                entry.host_name = Some(host_name.to_owned());
            }
        }
        let keep = entry;
        let keep_key = keep.key();
        let old_key = before.key();
        let selected_key = self.current().key();
        let conflict = self.hubs.iter().enumerate().any(|(other, h)|
            other != index && h.key() == keep_key && h.hub_id.as_deref().is_some_and(|id| id != hub_id));
        if conflict {
            return false;
        }
        self.hubs[index] = keep.clone();
        if let Some(launch) = &mut self.launch {
            if launch.temporary.as_ref() == Some(&old_key) {
                if let Some(other) = self.hubs.iter().enumerate().position(|(i, h)| i != index && h.key() == keep_key) {
                    self.hubs[other].hub_id = keep.hub_id.clone();
                    self.hubs.remove(index);
                    self.selected = if other > index { other - 1 } else { other };
                    launch.temporary = None;
                } else {
                    launch.temporary = Some(keep_key);
                }
                return before.address != keep.address || before.via != keep.via;
            }
            if launch.previous.as_ref() == Some(&old_key) || self.hubs.iter().any(|h|
                launch.previous.as_ref() == Some(&h.key()) && h.hub_id.as_deref() == Some(hub_id))
            {
                launch.saved = Some(keep_key.clone());
                launch.previous.clone_from(&launch.saved);
            }
        }
        let mut i = 0;
        self.hubs.retain(|h| {
            let this = i;
            i += 1;
            this == index || !(h.hub_id.as_deref() == Some(hub_id) || h.key() == keep_key || (h.hub_id.is_none() && address.is_some() && h.address == address))
        });
        self.selected = if was_selected {
            self.hubs.iter().position(|h| *h == keep).unwrap_or(0)
        } else {
            self.hubs.iter().position(|h| h.key() == selected_key).unwrap_or(0)
        };
        self.save();
        was_selected && (before.address != keep.address || before.via != keep.via)
    }

    /// Start the hub here again: the moved hub's entry becomes This PC again, selected.
    pub(crate) fn reclaim(&mut self, hub_id: &str) {
        if let Some(temporary) = self.launch.take().and_then(|launch| launch.temporary) {
            let active = self.current().key();
            self.hubs.retain(|hub| hub.key() != temporary);
            self.selected = self.hubs.iter().position(|hub| hub.key() == active).unwrap_or(0);
        }
        if self.hubs.is_empty() {
            self.hubs.push(SavedHub { hub_id: Some(hub_id.to_owned()), ..SavedHub::local() });
        }
        let index = self.hubs.iter().position(|h| h.hub_id.as_deref() == Some(hub_id)).unwrap_or(self.selected.min(self.hubs.len() - 1));
        let entry = &mut self.hubs[index];
        entry.address = None;
        entry.via = None;
        entry.host_name = None;
        let keep = entry.clone();
        let mut i = 0;
        self.hubs.retain(|h| {
            let this = i;
            i += 1;
            this == index || !h.is_local()
        });
        self.selected = self.hubs.iter().position(|h| *h == keep).unwrap_or(0);
        self.save();
    }
}

/// The initial on the badge: from the name, two letters when another hub's initial is the same
/// (docs/07-ui.md#several-hubs-on-android).
pub(crate) fn initial(hubs: &[SavedHub], index: usize) -> String {
    let first = |n: &str| n.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into());
    let two = |n: &str| {
        let words: Vec<&str> = n.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let s: String = match words.as_slice() {
            [a, b, ..] => a.chars().take(1).chain(b.chars().take(1)).collect(),
            [a] => a.chars().take(2).collect(),
            [] => "?".into(),
        };
        s.to_uppercase()
    };
    let names: Vec<String> = hubs.iter().map(SavedHub::name).collect();
    let mine = first(&names[index]);
    if names.iter().enumerate().any(|(i, n)| i != index && first(n) == mine) {
        let mine2 = two(&names[index]);
        if names.iter().enumerate().any(|(i, n)| i != index && two(n) == mine2) {
            return format!("{}{}", mine, index + 1);
        }
        return mine2;
    }
    mine
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(address: &str, id: Option<&str>) -> SavedHub {
        SavedHub { address: Some(address.into()), hub_id: id.map(Into::into), ..Default::default() }
    }

    #[test]
    fn addresses_get_the_default_port() {
        assert_eq!(normalize("desk").as_deref(), Some("desk:47380"));
        assert_eq!(normalize(" desk.tailnet.ts.net:5000 ").as_deref(), Some("desk.tailnet.ts.net:5000"));
        assert_eq!(normalize("100.64.0.7").as_deref(), Some("100.64.0.7:47380"));
        assert_eq!(normalize("fd7a:115c::1").as_deref(), Some("[fd7a:115c::1]:47380"));
        assert_eq!(normalize("[fd7a:115c::1]:9").as_deref(), Some("[fd7a:115c::1]:9"));
        assert_eq!(normalize(""), None);
        assert_eq!(normalize("desk:port"), None);
        assert_eq!(normalize("a b"), None);
    }

    #[test]
    fn a_missing_file_is_this_pc_alone_and_add_remove_select_persist() {
        let dir = tempfile::tempdir().unwrap();
        let mut hubs = SavedHubs::load(dir.path());
        assert_eq!(hubs.hubs, vec![SavedHub::local()]);
        assert!(!hubs.several());
        assert_eq!(hubs.add("desk", "Work", false).unwrap(), 1);
        assert!(hubs.add("desk:47380", "", false).is_err(), "the same address twice");
        assert!(hubs.add("", "", false).is_err());
        assert!(hubs.several());
        assert!(hubs.select(1));
        assert!(!hubs.select(1), "already selected");
        assert!(!hubs.removable(1), "the attached hub is not removed");
        let again = SavedHubs::load(dir.path());
        assert_eq!(again.selected, 1);
        assert_eq!(again.current().address.as_deref(), Some("desk:47380"));
        assert_eq!(again.current().name(), "Work");
        assert!(!hubs.remove(0), "This PC goes only through remove_local (its hub is retired)");
        assert!(hubs.remove_local(None));
        assert_eq!(hubs.selected, 0);
        assert!(!hubs.remove(0), "never the last one");
        assert_eq!(SavedHubs::load(dir.path()).hubs.len(), 1);
    }

    #[test]
    fn this_pc_can_be_removed_to_an_empty_list_and_added_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut hubs = SavedHubs::load(dir.path());
        assert!(!hubs.existed());
        hubs.hello(Some("h-pc"), Some("PC"));
        assert!(hubs.existed() || SavedHubs::load(dir.path()).existed(), "written once named");
        // The attached This PC, no other hub: nothing is left, and that is a choice.
        assert!(hubs.removable(0));
        assert!(hubs.remove_local(None));
        assert!(hubs.needs_choice());
        assert_eq!(hubs.current(), &NO_HUB);
        hubs.hello(Some("x"), None);
        assert!(!hubs.moved("x", "a", "b", None), "nothing to move");
        let again = SavedHubs::load(dir.path());
        assert!(again.existed() && again.needs_choice(), "an empty hubs.json is the first-run page, not This PC");
        // Back: This PC, selected as the only hub.
        let mut again = again;
        assert_eq!(again.add_local(false), 0);
        assert!(again.current().is_local() && !again.needs_choice());
        // With a remote hub attached, This PC comes back first and the selection stays.
        let mut two = SavedHubs::in_memory(vec![remote("desk:47380", None)], 0);
        assert_eq!(two.add_local(false), 0);
        assert_eq!(two.current().address.as_deref(), Some("desk:47380"));
        // Removing the attached This PC switches to the hub picked.
        assert!(two.select(0));
        assert!(two.remove_local(Some(1)));
        assert_eq!((two.hubs.len(), two.current().address.as_deref()), (1, Some("desk:47380")));
    }

    #[test]
    fn a_hub_tried_from_the_first_run_page_is_written_only_once_it_answers() {
        let dir = tempfile::tempdir().unwrap();
        let mut hubs = SavedHubs::load(dir.path());
        hubs.start_empty();
        assert!(hubs.needs_choice());
        assert!(hubs.add_pending("", "").is_err());
        hubs.add_pending("desk", "Work").unwrap();
        assert!(hubs.pending() && !hubs.needs_choice());
        hubs.hello(Some("h"), Some("DESK"));
        assert!(!dir.path().join(FILE).exists(), "nothing is written while it is tried");
        hubs.drop_pending();
        assert!(hubs.needs_choice());
        hubs.add_pending("desk", "Work").unwrap();
        hubs.keep_pending();
        let again = SavedHubs::load(dir.path());
        assert_eq!((again.hubs.len(), again.current().name().as_str()), (1, "Work"));
        assert!(again.local_index().is_none(), "no This PC");
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn a_cli_address_selects_an_existing_entry_without_losing_its_label() {
        let dir = tempfile::tempdir().unwrap();
        let mut hubs = SavedHubs::load(dir.path());
        hubs.add("desk", "Work", false).unwrap();
        hubs.add("other", "", false).unwrap();
        assert!(hubs.select(2));

        hubs.select_remote_for_launch("desk:47380").unwrap();
        assert_eq!(hubs.current().name(), "Work");
        hubs.hello(Some("h-desk"), Some("DESK"));
        let saved = SavedHubs::load(dir.path());
        assert_eq!(saved.hubs.len(), 3);
        assert_eq!(saved.current().key(), "other:47380");
        assert_eq!(saved.hubs[1].hub_id.as_deref(), Some("h-desk"));

        let mut next = SavedHubs::load(dir.path());
        let before = std::fs::read(dir.path().join(FILE)).unwrap();
        next.select_remote_for_launch("one-off").unwrap();
        next.hello(Some("h-one-off"), Some("One off"));
        assert_eq!(std::fs::read(dir.path().join(FILE)).unwrap(), before);
        next.rename("desk:47380", "Office");
        let again = SavedHubs::load(dir.path());
        assert_eq!(again.current().key(), "other:47380");
        assert!(!again.hubs.iter().any(|h| h.key() == "one-off:47380"));
    }

    #[test]
    fn hello_names_the_attached_hub() {
        let mut hubs = SavedHubs::in_memory(vec![SavedHub::local(), remote("desk:47380", None)], 1);
        hubs.hello(Some("h-desk"), Some("DESK"));
        assert_eq!(hubs.current().hub_id.as_deref(), Some("h-desk"));
        assert_eq!(hubs.current().name(), "DESK");
        hubs.hello(None, None);
        assert_eq!(hubs.current().hub_id.as_deref(), Some("h-desk"), "an older hub's hello keeps what is known");
    }

    #[test]
    fn hub_moved_replaces_this_pc_by_the_remote_entry() {
        let mut hubs = SavedHubs::in_memory(vec![
            SavedHub { hub_id: Some("h-pc".into()), host_name: Some("PC".into()), ..Default::default() },
            remote("lab:47380", Some("h-lab")),
        ], 0);
        assert!(hubs.moved("h-pc", "100.64.0.9:47380", "box", None));
        assert_eq!(hubs.hubs.len(), 2);
        assert_eq!(hubs.selected, 0);
        let c = hubs.current();
        assert_eq!((c.address.as_deref(), c.hub_id.as_deref(), c.name().as_str()), (Some("100.64.0.9:47380"), Some("h-pc"), "box"));
        assert!(!hubs.hubs.iter().any(SavedHub::is_local), "the old This PC entry is gone");
        assert!(!hubs.moved("h-pc", "100.64.0.9:47380", "box", None), "the same move again changes nothing");
    }

    #[test]
    fn hub_moved_drops_another_entry_for_the_same_address() {
        let mut hubs = SavedHubs::in_memory(vec![remote("old:47380", Some("h")), remote("new:47380", None), SavedHub::local()], 2);
        assert!(!hubs.moved("h", "new", "new", None), "the attached hub (This PC) did not move");
        assert_eq!(hubs.hubs.len(), 2);
        assert_eq!(hubs.hubs[0].address.as_deref(), Some("new:47380"));
        assert!(hubs.current().is_local(), "the selection stays on This PC");
    }

    #[test]
    fn a_hub_in_this_pcs_wsl_stays_this_pc_reached_through_wsl() {
        let dir = tempfile::tempdir().unwrap();
        let mut hubs = SavedHubs::load(dir.path());
        hubs.hello(Some("h-pc"), Some("PC"));
        let wsl: TargetTransport = serde_json::from_value(serde_json::json!({ "kind": "wsl", "distro": "Ubuntu" })).unwrap();
        // No Tailscale in the distro: the window still follows it.
        assert!(hubs.moved("h-pc", "", "ubuntu", Some(&wsl)));
        let c = hubs.current();
        assert!(!c.is_local() && c.address.is_none() && c.bridge() == Some(&wsl));
        assert_eq!(c.name(), "This PC (in WSL: Ubuntu)");
        assert_eq!(c.address_text(), "In WSL (Ubuntu) · phones: no Tailscale there yet");
        // Saved and read back, still selected.
        let again = SavedHubs::load(dir.path());
        assert_eq!(again.current().bridge(), Some(&wsl));
        // Tailscale came up there later and the hub moved on to a server: SSH, with its address.
        let ssh: TargetTransport = serde_json::from_value(serde_json::json!({ "kind": "ssh", "host": "box", "user": "me" })).unwrap();
        assert!(hubs.moved("h-pc", "100.64.0.9", "box", Some(&ssh)));
        assert_eq!(hubs.current().name(), "box");
        assert_eq!(hubs.current().address_text(), "Over SSH (me@box:22) · phones: 100.64.0.9:47380");
        assert_eq!(hubs.hubs.len(), 1);
        // And back to this PC's Windows: This PC on the local socket.
        assert!(hubs.moved("h-pc", "100.91.112.95:47380", "PC", Some(&TargetTransport::Local(yaac_protocol::attach::LocalTransport {}))));
        assert!(hubs.current().is_local());
        assert_eq!(hubs.current().name(), "This PC");
        assert_eq!(hubs.current().hub_id.as_deref(), Some("h-pc"));
    }

    #[test]
    fn reclaim_turns_the_moved_entry_back_into_this_pc() {
        let mut hubs = SavedHubs::in_memory(vec![remote("box:47380", Some("h-pc")), remote("lab:47380", Some("h-lab"))], 1);
        hubs.reclaim("h-pc");
        assert_eq!(hubs.selected, 0);
        assert!(hubs.current().is_local());
        assert_eq!(hubs.current().hub_id.as_deref(), Some("h-pc"));
        assert_eq!(hubs.current().name(), "This PC");
    }

    #[test]
    fn a_label_wins_over_the_hubs_own_name() {
        let mut hubs = SavedHubs::in_memory(vec![SavedHub::local(), SavedHub { label: Some("Home".into()), ..remote("100.68.99.0:47380", None) }], 1);
        assert_eq!(hubs.current().name(), "Home");
        hubs.hello(Some("h-home"), Some("CPC-leand-G6SKX"));
        let c = hubs.current();
        assert_eq!((c.name().as_str(), c.own_name().as_str()), ("Home", "CPC-leand-G6SKX"), "the hub's hello does not replace the label");
        assert_eq!(c.detail(), "CPC-leand-G6SKX · 100.68.99.0:47380");
        assert_eq!(initial(&hubs.hubs, 1), "H", "the badge follows the label");
        // No label: the hub's own name, and the detail is the address alone.
        let plain = SavedHub { host_name: Some("DESK".into()), ..remote("desk:47380", None) };
        assert_eq!((plain.name().as_str(), plain.detail().as_str()), ("DESK", "desk:47380"));
        // A blank label is no label; one that reads as the hub's own name is not repeated.
        assert_eq!(SavedHub { label: Some("  ".into()), ..plain.clone() }.name(), "DESK");
        assert_eq!(SavedHub { label: Some("desk".into()), ..plain }.detail(), "desk:47380");
        // This PC can be labelled too.
        assert_eq!(SavedHub { label: Some("Office".into()), ..SavedHub::local() }.detail(), "This PC · This computer's hub");
    }

    #[test]
    fn rename_is_saved_and_survives_a_restart_and_a_move() {
        let dir = tempfile::tempdir().unwrap();
        let mut hubs = SavedHubs::load(dir.path());
        hubs.add("box", "", false).unwrap();
        assert!(hubs.select(1));
        hubs.hello(Some("h-box"), Some("BOX-PC"));
        assert_eq!(hubs.current().name(), "BOX-PC");
        assert!(hubs.rename("box:47380", "  Work  "));
        assert!(!hubs.rename("gone:47380", "x"), "no such hub");
        let mut again = SavedHubs::load(dir.path());
        assert_eq!((again.current().label.as_deref(), again.current().name().as_str()), (Some("Work"), "Work"));
        // It moves: the entry keeps its label, here and back on this PC's Windows.
        assert!(again.moved("h-box", "100.64.0.9", "newbox", None));
        assert_eq!((again.current().name().as_str(), again.current().own_name().as_str()), ("Work", "newbox"));
        assert!(again.moved("h-box", "100.64.0.9:47380", "PC", Some(&TargetTransport::Local(yaac_protocol::attach::LocalTransport {}))));
        assert_eq!(SavedHubs::load(dir.path()).current().name(), "Work");
        // Empty: the hub's own name again.
        let key = again.current().key();
        assert!(again.rename(&key, ""));
        assert_eq!(SavedHubs::load(dir.path()).current().name(), "This PC");
    }

    #[test]
    fn initials_take_two_letters_when_they_collide() {
        let hubs = vec![SavedHub::local(), remote("tower:47380", None), SavedHub { host_name: Some("work box".into()), ..remote("w:1", None) }];
        assert_eq!(initial(&hubs, 0), "TP");
        assert_eq!(initial(&hubs, 1), "TO");
        assert_eq!(initial(&hubs, 2), "W");
    }
}
