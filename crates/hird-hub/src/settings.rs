//! The hub's settings file (`<config>/hub.json`): target definitions and hub settings.
//!
//! The hub is the file's only writer; the window changes it through the attach protocol.
//! Writes are atomic (temporary file, then rename) and user-only. Unknown fields are kept, so
//! a newer build's additions survive an older build rewriting the file.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use hird_protocol::attach::{LocalTransport, TargetTransport};
use hird_protocol::{ClientId, TargetId, TargetName};

use crate::paths::make_private_file;

/// A target as the settings file stores it. `id` is assigned by the hub and never changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetDef {
    /// Immutable id, assigned by the hub.
    pub id: TargetId,
    /// The user's label; unique.
    pub name: TargetName,
    /// How it is reached.
    pub transport: TargetTransport,
    /// Whether the hub keeps it connected.
    pub enabled: bool,
    /// The permission tier its new threads start in (target-default-tier); none: the harness
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tier: Option<hird_protocol::attach::TargetDefaultTier>,
    /// Fields this build does not know.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Hub behaviour settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSettings {
    /// Keep running even when idle with no window attached, started at login. **The
    /// default** (owner decision); `false` selects the idle-exit mode.
    #[serde(default = "default_always")]
    pub always: bool,
    /// How long the hub waits, idle and with no window attached, before exiting.
    #[serde(default = "default_idle_exit_secs")]
    pub idle_exit_secs: u64,
    #[serde(default)]
    pub explanations: hird_protocol::ExplanationModels,
    #[serde(default)]
    pub notifications: hird_protocol::attach::NotificationSettings,
    /// Accept attaches over Tailscale from this host's own Tailscale login ("Allow the Android
    /// client over Tailscale"). Off by default.
    #[serde(default)]
    pub tailscale_attach: bool,
    /// Allow capable clients to upload connection diagnostics (P701).
    #[serde(default)]
    pub diagnostic_telemetry: bool,
    /// Automatically settle after a newly observed PR merge; off by default.
    #[serde(default)]
    pub auto_settle_on_pr_merge: bool,
    #[serde(default)]
    pub agent_call_policy: hird_protocol::AgentCallPolicy,
    /// How long an agent call waits/rings for the user to answer (seconds, 60..=3600; default 900).
    #[serde(default = "default_agent_call_ring_secs")]
    pub agent_call_ring_secs: u32,
    #[serde(default)]
    pub agent_call_quiet_periods: Vec<hird_protocol::AgentCallQuietPeriod>,
    #[serde(default)]
    pub time_zone: Option<String>,
    /// Durable observation generation, replaced each time monitoring is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_settle_epoch: Option<String>,
    /// Fields this build does not know.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl HubSettings {
    pub fn effective_time_zone(&self) -> String {
        self.time_zone.clone().filter(|id| id.parse::<chrono_tz::Tz>().is_ok())
            .or_else(|| iana_time_zone::get_timezone().ok().filter(|id| id.parse::<chrono_tz::Tz>().is_ok()))
            .unwrap_or_else(|| "UTC".into())
    }

    pub fn effective_agent_call_ring_secs(&self) -> u32 {
        self.agent_call_ring_secs.clamp(MIN_AGENT_CALL_RING_SECS, MAX_AGENT_CALL_RING_SECS)
    }
}

/// The default idle period before an unattended, idle hub exits.
pub const DEFAULT_IDLE_EXIT_SECS: u64 = 300;
/// Bounds and default for how long an agent call waits/rings (1 minute .. 1 hour, default 15 min).
pub const MIN_AGENT_CALL_RING_SECS: u32 = 60;
pub const MAX_AGENT_CALL_RING_SECS: u32 = 3600;
pub const DEFAULT_AGENT_CALL_RING_SECS: u32 = 900;

fn default_always() -> bool {
    true
}

fn default_idle_exit_secs() -> u64 {
    DEFAULT_IDLE_EXIT_SECS
}

fn default_agent_call_ring_secs() -> u32 {
    DEFAULT_AGENT_CALL_RING_SECS
}

impl Default for HubSettings {
    fn default() -> Self {
        Self { always: true, idle_exit_secs: DEFAULT_IDLE_EXIT_SECS, explanations: Default::default(), notifications: Default::default(), tailscale_attach: false, diagnostic_telemetry: false, auto_settle_on_pr_merge: false, agent_call_policy: Default::default(), agent_call_ring_secs: DEFAULT_AGENT_CALL_RING_SECS, agent_call_quiet_periods: vec![], time_zone: None, auto_settle_epoch: None, extra: Map::new() }
    }
}

/// The whole file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Targets, in the user's order.
    #[serde(default)]
    pub targets: Vec<TargetDef>,
    /// Hub settings.
    #[serde(default)]
    pub hub: HubSettings,
    /// This host's stable client id, sent to every `hirdd` in `initialize`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<ClientId>,
    /// This hub install's stable id, made on its first start and reported in `hub/hello`
    /// (`hubId`) so a client can tell two addresses of one hub apart from two hubs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_id: Option<String>,
    /// Tailscale listener addresses recorded on previous hosts during transfer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_from: Vec<String>,
    /// What HIRD did on each SSH server during setup (docs/02-architecture.md#setting-up-an-ssh-connection),
    /// by *user@host:port*. Never a password; HIRD's own keys are files beside this one's data.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh: Vec<crate::protocol::SshRecordEntry>,
    /// Fields this build does not know.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Reading or writing the settings file failed.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// I/O.
    #[error("settings file {path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// Not valid settings JSON. The file is left untouched.
    #[error("settings file {path} is not valid: {source}")]
    Invalid {
        /// The file.
        path: String,
        /// Cause.
        #[source]
        source: serde_json::Error,
    },
}

impl Settings {
    /// Loads the file. `Ok(None)` when it does not exist yet.
    pub fn load(path: &Path) -> Result<Option<Self>, SettingsError> {
        let text = match std::fs::read(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(SettingsError::Io { path: path.display().to_string(), source }),
        };
        serde_json::from_slice(&text)
            .map(Some)
            .map_err(|source| SettingsError::Invalid { path: path.display().to_string(), source })
    }

    /// Writes the file atomically, user-only.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        let io = |source| SettingsError::Io { path: path.display().to_string(), source };
        let mut text = serde_json::to_vec_pretty(self).map_err(|e| io(std::io::Error::other(e)))?;
        text.push(b'\n');
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &text).map_err(io)?;
        make_private_file(&tmp).map_err(io)?;
        std::fs::rename(&tmp, path).map_err(io)
    }

    /// A first-run file: one enabled local target named `local`, when `seed_local` is set;
    /// `always` seeds the lifecycle setting.
    pub fn first_run(seed_local: bool, always: bool) -> Self {
        let hub = HubSettings { always, ..HubSettings::default() };
        let mut settings = Self { targets: Vec::new(), hub, client_id: None, hub_id: None, moved_from: Vec::new(), ssh: Vec::new(), extra: Map::new() };
        if seed_local {
            settings.ensure_local_target();
        }
        settings
    }

    /// Add the built-in target to settings from Windows releases that did not register it.
    pub(crate) fn ensure_local_target(&mut self) {
        if self.targets.iter().any(|t| matches!(t.transport, TargetTransport::Local(_))) {
            return;
        }
        let name = std::iter::once("local".to_owned())
            .chain((2..).map(|n| format!("local ({n})")))
            .find(|name| self.name_is_free(name, None))
            .expect("a unique local target name");
        self.targets.insert(0, TargetDef {
            id: TargetId::new(new_id("t")),
            name: TargetName::new(name),
            transport: TargetTransport::Local(LocalTransport {}),
            enabled: true,
            default_tier: None,
            extra: Map::new(),
        });
    }

    /// Names this PC's Windows target, seen from a hub that moved into its WSL (P429): a
    /// `windowsInterop` target still named as [`Settings::ensure_local_target`] seeded it on
    /// Windows (`local`, `local (2)`, …) becomes [`WINDOWS_TARGET_NAME`] — there `local` is the
    /// distro itself. A name the user chose is kept. Whether anything changed.
    pub(crate) fn name_windows_target(&mut self) -> bool {
        let mut changed = false;
        for i in 0..self.targets.len() {
            let t = &self.targets[i];
            if !matches!(t.transport, TargetTransport::WindowsInterop(_)) || !seeded_local_name(t.name.as_str()) {
                continue;
            }
            let id = t.id.clone();
            let name = std::iter::once(WINDOWS_TARGET_NAME.to_owned())
                .chain((2..).map(|n| format!("{WINDOWS_TARGET_NAME} ({n})")))
                .find(|name| self.name_is_free(name, Some(&id)))
                .expect("a unique name");
            self.targets[i].name = TargetName::new(name);
            changed = true;
        }
        changed
    }

    /// The target with this id.
    pub fn target(&self, id: &TargetId) -> Option<&TargetDef> {
        self.targets.iter().find(|t| &t.id == id)
    }

    /// Whether `name` is free (ignoring `except`). Names compare trimmed and case-insensitively.
    pub fn name_is_free(&self, name: &str, except: Option<&TargetId>) -> bool {
        let wanted = name.trim().to_lowercase();
        !self.targets.iter().any(|t| Some(&t.id) != except && t.name.as_str().trim().to_lowercase() == wanted)
    }
}

/// The name of this PC's Windows target in a hub that moved into its WSL (P429).
pub const WINDOWS_TARGET_NAME: &str = "This PC (Windows)";

/// A name [`Settings::ensure_local_target`] gives: `local`, `local (2)`, ….
fn seeded_local_name(name: &str) -> bool {
    let name = name.trim();
    name == "local"
        || name.strip_prefix("local (").and_then(|r| r.strip_suffix(')')).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A new opaque id: `<prefix>` followed by 24 hex digits. Contains no `/`, so it is safe in
/// mesh addresses (`<target>/<thread>`).
pub fn new_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    // `RandomState` is seeded randomly per process; hashing time, pid, and a counter with it
    // gives ids that do not collide across processes or restarts.
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    hasher.write_u64(count);
    let high = hasher.finish();
    hasher.write_u8(0x5a);
    let low = hasher.finish() & 0xffff_ffff;
    format!("{prefix}{high:016x}{low:08x}")
}

#[cfg(test)]
mod tests {
    use hird_protocol::attach::{TargetTransport, WindowsInteropTransport, WslTransport};
    use hird_protocol::{TargetId, TargetName};

    use super::{Settings, TargetDef, WINDOWS_TARGET_NAME};

    fn def(id: &str, name: &str, transport: TargetTransport) -> TargetDef {
        TargetDef { id: TargetId::new(id), name: TargetName::new(name), transport, enabled: true, default_tier: None, extra: serde_json::Map::new() }
    }

    #[test]
    fn the_pcs_windows_target_loses_its_seeded_local_name_but_keeps_one_the_user_chose() {
        let windows = || TargetTransport::WindowsInterop(WindowsInteropTransport { exe: "/mnt/c/HIRD/hird.exe".into() });
        let mut s = Settings::first_run(false, false);
        s.targets = vec![
            def("t1", "local", windows()),
            def("t2", "Ubuntu", TargetTransport::Local(super::LocalTransport {})),
            def("t3", "local (2)", windows()),
            def("t4", "My desktop", windows()),
            def("t5", "local", TargetTransport::Wsl(WslTransport { distro: "Debian".into(), user: None })),
        ];
        assert!(s.name_windows_target());
        let names: Vec<&str> = s.targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, [WINDOWS_TARGET_NAME, "Ubuntu", "This PC (Windows) (2)", "My desktop", "local"]);
        assert!(!s.name_windows_target(), "once named, nothing changes again");
    }
}
