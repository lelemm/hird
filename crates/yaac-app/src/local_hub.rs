//! stub: replaced by local-hub-lifecycle
//!
//! Whether this profile wants a hub on this computer, and starting or retiring it (P435). The
//! window calls these on a worker thread (they block), except [`wanted`], which only reads
//! files and is called once at the window's start.

use yaac_hub::HubPaths;

use crate::attach::AttachConfig;

/// Who would lose the local hub if it stopped (Settings → Hubs → Remove This PC).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalHubUsage {
    /// The hub accepts clients over Tailscale (Settings → Android).
    pub tailscale_enabled: bool,
    /// Clients on other devices attached now.
    pub remote_clients: usize,
}

/// Whether a hub on this computer is wanted. An existing profile (hub settings or stores, or
/// `config`'s login entry) is.
pub(crate) fn wanted(config: &AttachConfig) -> Result<bool, String> {
    let paths = &config.paths;
    Ok(paths.settings_file().exists() || paths.cache_file().exists())
}

/// Wants the hub on this computer, turns on its start at login and starts it.
pub(crate) fn activate(config: &AttachConfig) -> Result<(), String> {
    let _ = config;
    Ok(())
}

/// Stops the hub on this computer, turns off its start at login and stops wanting it. Its data
/// stays.
pub(crate) fn retire(paths: &HubPaths, build: &str) -> Result<(), String> {
    let _ = (paths, build);
    Ok(())
}

/// Who uses the hub on this computer.
pub(crate) fn usage(paths: &HubPaths, build: &str) -> Result<LocalHubUsage, String> {
    let _ = (paths, build);
    Ok(LocalHubUsage::default())
}
