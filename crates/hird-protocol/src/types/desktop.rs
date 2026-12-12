//! Remote desktop (docs/18-desktop.md): where a graphical desktop accepts RDP, as `tunnel/open`
//! reaches it from the target, and what the server there accepts.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::macros::open_enum;

open_enum! {
    /// Whose desktop the endpoint shows (P690).
    pub enum DesktopEndpointKind fallback Unknown {
        /// The Windows host of the WSL distribution `hirdd` runs in, reached on the distribution's
        /// own virtual network (its default gateway with NAT, loopback when mirrored).
        WindowsHost = "windowsHost",
        /// This machine's own RDP server, on loopback.
        ThisMachine = "thisMachine",
        /// An address the user typed, reached from the target.
        Typed = "typed",
    }
}

open_enum! {
    /// The remote desktop protocol an endpoint speaks. Only RDP exists; VNC would be a new value.
    pub enum DesktopProtocol fallback Unknown {
        Rdp = "rdp",
    }
}

open_enum! {
    /// What answered at an endpoint.
    pub enum DesktopReach fallback Unknown {
        /// An RDP server (it answered an X.224 Connection Request).
        Rdp = "rdp",
        /// Something that is not an RDP server.
        NotRdp = "notRdp",
        /// Nothing listens there.
        Refused = "refused",
        /// No answer in time (a firewall may drop it).
        Timeout = "timeout",
        /// The host cannot be resolved or reached.
        Unreachable = "unreachable",
    }
}

open_enum! {
    /// A way to sign in to an RDP server (P691, P692).
    pub enum DesktopMethod fallback Unknown {
        /// User name and password, checked before the session (NLA: CredSSP, `PROTOCOL_HYBRID_EX`).
        Nla = "nla",
        /// Microsoft Entra ID (RDS AAD Auth, `PROTOCOL_RDSAAD`).
        Entra = "entra",
        /// TLS only: the server's own logon screen, in the session (`PROTOCOL_SSL`).
        Tls = "tls",
    }
}

/// The server's answer when offered one method alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopMethodAnswer {
    pub method: DesktopMethod,
    /// The server selected it.
    pub accepted: bool,
    /// The RDP Negotiation Failure code when it refused (MS-RDPBCGR 2.2.1.2.2; 5 is
    /// `HYBRID_REQUIRED_BY_SERVER`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<u32>,
}

/// The server's TLS certificate, as the probe saw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopCertificate {
    /// The subject's common name: for Windows, its computer name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The DNS names it lists, if any.
    #[serde(default)]
    pub dns_names: Vec<String>,
    /// SHA-256 of the DER certificate, `AB:CD:…`.
    pub sha256: String,
    /// When it expires (RFC 3339), if it could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_after: Option<String>,
}

/// `desktop/probe` params: the server to ask, as `tunnel/open` reaches it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopProbeParams {
    pub host: String,
    pub port: u16,
}

/// What an endpoint is and what it accepts. Nothing was signed in to learn it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopProbeResult {
    pub reach: DesktopReach,
    /// One answer per method offered alone, when `reach` is `rdp`.
    #[serde(default)]
    pub methods: Vec<DesktopMethodAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<DesktopCertificate>,
    /// What the user can do about it, when it is not usable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A candidate RDP server `tunnel/open` can reach from this target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEndpoint {
    /// Host name or address for `tunnel/open`.
    pub host: String,
    /// TCP port for `tunnel/open`.
    pub port: u16,
    /// Whose desktop it is.
    pub kind: DesktopEndpointKind,
    pub protocol: DesktopProtocol,
    pub probe: DesktopProbeResult,
    /// SHA-256 of the desktop machine's identity (Windows' `MachineGuid`, or `/etc/machine-id`),
    /// so the hub can tell two targets reach the same machine (docs/18-desktop.md, P698).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
}

/// `desktop/endpoints`: every candidate, probed; `reason` when there is none to try.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEndpointsResult {
    pub endpoints: Vec<DesktopEndpoint>,
    /// Entra join of the Windows host running the sign-in page, if known. Informational only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entra_joined: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// P693. The hub decides when the RDP server needs Entra and supplies that
/// server's resource. The target hosts the page even for a different machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEntraSignInParams {
    pub resource: String,
    /// Public confirmation of the hub's ephemeral PoP key.
    pub req_cnf: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_hint: Option<String>,
}

/// One sign-in only. Never persist or forward to the window.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEntraSignInResult {
    pub access_token: String,
    pub aad_nonce: String,
    pub resource: String,
}

impl std::fmt::Debug for DesktopEntraSignInResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopEntraSignInResult").finish_non_exhaustive()
    }
}

/// Remove the per-user SDK cache and sign-in profiles, even after eligibility changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEntraSignInRemoveParams {
    pub op_id: super::OpId,
}
