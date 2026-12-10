//! Remote desktop (docs/18-desktop.md): where this machine's graphical desktop accepts RDP.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::macros::open_enum;

open_enum! {
    /// Whose desktop the endpoint shows.
    pub enum DesktopEndpointKind fallback Unknown {
        /// The Windows host of the WSL distribution `hirdd` runs in, reached on the distribution's
        /// own virtual network (its default gateway with NAT, loopback when mirrored).
        WindowsHost = "windowsHost",
        /// This machine's own RDP server, on loopback.
        ThisMachine = "thisMachine",
    }
}

/// An RDP server `tunnel/open` can reach from this target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEndpoint {
    /// Host name or address for `tunnel/open`.
    pub host: String,
    /// TCP port for `tunnel/open`.
    pub port: u16,
    /// Whose desktop it is.
    pub kind: DesktopEndpointKind,
}

/// `desktop/endpoint`: the endpoint that answered as an RDP server, or why none did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEndpointResult {
    /// The endpoint found; absent when none answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<DesktopEndpoint>,
    /// Why no endpoint was found, for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
