//! The short SSH session that adds a machine of the tailnet as a target
//! (docs/decisions/tailnet-transport.md#adding-a-target, docs/02-architecture.md#tailnet).
//!
//! ```text
//! ssh (Tailscale SSH / the user's own setup, or a password / key file once, via askpass)
//!   └─ stage 0 → hirdd connect → initialize → tailnet/enroll { opId, hub } → close
//! ```
//!
//! It runs only while the hub holds the server's setup token (no live connection to it,
//! invariant 1). No key is generated or installed, nothing is written to `authorized_keys`, and
//! nothing is recorded as a HIRD SSH key (invariant 12): the secret lives in the askpass helper
//! for the sign-in and is wiped when it ends.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use hird_protocol::methods::{Method, TailnetEnroll};
use hird_protocol::session::{ClientSession, SessionEvent};
use hird_protocol::{Capability, ClientInfo, OpId, TailnetEnrollHub, TailnetEnrollParams, TailnetEnrollResult};
use hird_transport::{ConnectCtx, Connector, SshConfig, SshConnector, SshSignIn};

use super::askpass::Askpass;
use super::setup::{Credential, Fail, classify};
use super::{Ident, SshDefaults};
use crate::protocol::codes;

/// How long stage 0 (which may install the runtime and `hirdd`) may take.
const CONNECT: Duration = Duration::from_secs(300);
/// How long `initialize` and `tailnet/enroll` may take once `hirdd connect` runs (enroll
/// installs and starts a user service).
const ENROLL: Duration = Duration::from_secs(120);

fn fail(code: &'static str, message: impl Into<String>) -> Fail {
    Fail { code, message: message.into() }
}

/// Whether `ssh` was refused the sign-in (as opposed to never reaching the server).
fn refused(text: &str) -> bool {
    text.contains("Permission denied") || text.contains("refused the sign-in") || text.contains("Too many authentication failures")
}

/// Who the hub is on the target's connection.
pub(crate) struct Client {
    pub(crate) build: String,
    pub(crate) host: String,
    pub(crate) id: Option<hird_protocol::ClientId>,
}

/// Signs in once, runs stage 0 and `hirdd connect`, asks it to serve `hub` over Tailscale,
/// and closes. `credential` empty: Tailscale SSH or the user's own `ssh` setup, never
/// prompting; refused then → [`codes::SSH_SIGN_IN_NEEDED`].
pub(crate) async fn enroll(d: &SshDefaults, id: &Ident, credential: Credential, client: Client, op: OpId, hub: TailnetEnrollHub) -> Result<TailnetEnrollResult, Fail> {
    let mut config = SshConfig::new(d.target(id), d.bundle.clone());
    config.shell.clone_from(&d.shell);
    config.env.clone_from(&d.env);
    config.runtime.clone_from(&d.runtime);
    let Credential { password, key_file, passphrase } = credential;
    let typed = password.is_some() || key_file.is_some();
    let askpass = if typed {
        let secret = match (&key_file, password) {
            (Some(file), _) => {
                if !file.is_file() {
                    return Err(fail(codes::SSH_FAILED, format!("the key file {} does not exist", file.display())));
                }
                passphrase.unwrap_or_default()
            }
            (None, Some(password)) => password,
            (None, None) => unreachable!("typed"),
        };
        let askpass = Askpass::start(secret, &d.socket_dir).map_err(|e| fail(codes::SSH_FAILED, format!("cannot start the password prompt: {e}")))?;
        let helper = match &d.askpass_exe {
            Some(p) => p.clone(),
            None => std::env::current_exe().map_err(|e| fail(codes::SSH_FAILED, format!("cannot find this program for the password prompt: {e}")))?,
        };
        let askpass_env = askpass.env(&helper).into_iter().map(|(k, v)| (k.into(), v)).collect();
        config.sign_in = Some(SshSignIn { key_file: key_file.clone(), askpass_env });
        Some(askpass)
    } else {
        None
    };
    let connector = SshConnector::new(config);
    let attempt = tokio::time::timeout(CONNECT, connector.connect(&ConnectCtx::default())).await;
    // The sign-in is over either way: the secret goes now.
    let asked = askpass.as_ref().is_some_and(Askpass::used);
    drop(askpass);
    let stream = match attempt {
        Err(_) => return Err(fail(codes::SSH_UNREACHABLE, format!("setting up HIRD on {} did not finish within {CONNECT:?}", id.label()))),
        Ok(Err(e)) => {
            let text = e.to_string();
            if refused(&text) {
                return Err(match (typed, key_file.is_some()) {
                    (false, _) => fail(codes::SSH_SIGN_IN_NEEDED, format!("{} needs a password or a key file to sign in", id.label())),
                    (true, true) => fail(codes::SSH_FAILED, "the server did not accept the key file"),
                    (true, false) if !asked => fail(codes::SSH_FAILED, "the server did not ask for a password (it may accept only keys: use your own setup or a key file)"),
                    (true, false) => fail(codes::SSH_FAILED, "the server did not accept the password"),
                });
            }
            return Err(classify(text.as_bytes(), "the server refused the sign-in"));
        }
        Ok(Ok(stream)) => stream,
    };
    match tokio::time::timeout(ENROLL, talk(stream, client, op, hub)).await {
        Ok(outcome) => outcome,
        Err(_) => Err(fail(codes::TAILNET_NOT_ENROLLED, format!("the machine's HIRD did not answer within {ENROLL:?}; it may have been set up (check Settings → Targets)"))),
    }
}

/// `initialize`, then `tailnet/enroll`, over the stream; the stream (and the `ssh` child) is
/// dropped on return.
async fn talk(stream: hird_transport::Stream, client: Client, op: OpId, hub: TailnetEnrollHub) -> Result<TailnetEnrollResult, Fail> {
    let hird_transport::Stream { mut reader, mut writer, child } = stream;
    let _child = child;
    let info = ClientInfo { name: "hird".into(), version: client.build, host: Some(client.host), id: client.id };
    // No extensions offered: plain frames, no compression, on this one short session.
    let mut session = ClientSession::with_range(hird_protocol::dialect::SUPPORTED, info);
    let broken = |e: &dyn std::fmt::Display| fail(codes::TAILNET_NOT_ENROLLED, format!("the session with the machine's HIRD broke: {e}"));
    let mut enroll = None;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        while let Some(frame) = session.poll_transmit() {
            writer.write_all(&frame).await.map_err(|e| broken(&e))?;
        }
        writer.flush().await.map_err(|e| broken(&e))?;
        let n = reader.read(&mut buf).await.map_err(|e| broken(&e))?;
        if n == 0 {
            return Err(fail(codes::TAILNET_NOT_ENROLLED, "the machine's HIRD closed the session before answering"));
        }
        for event in session.receive(&buf[..n]).map_err(|e| broken(&e))? {
            match event {
                SessionEvent::Ready(_) => {
                    if !session.features().is_some_and(|f| f.allows(&Capability::TailnetEnroll)) {
                        return Err(fail(codes::TAILNET_NOT_ENROLLED, "the HIRD on that machine cannot serve over Tailscale yet (update HIRD there)"));
                    }
                    let params = TailnetEnrollParams { op_id: op.clone(), hub: hub.clone() };
                    enroll = Some(session.request::<TailnetEnroll>(&params).map_err(|e| broken(&e))?);
                }
                SessionEvent::NegotiationFailed { error, .. } => {
                    return Err(fail(codes::TAILNET_NOT_ENROLLED, format!("HIRD on that machine could not agree on a protocol: {}", error.message)));
                }
                SessionEvent::Response { id, outcome, .. } if Some(&id) == enroll.as_ref() => {
                    let wire = outcome.map_err(|e| fail(codes::TAILNET_NOT_ENROLLED, format!("{} failed: {}", TailnetEnroll::NAME, e.message)))?;
                    return session.decode::<TailnetEnroll>(wire).map_err(|e| broken(&e));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::refused;

    #[test]
    fn a_refused_sign_in_is_told_apart_from_an_unreachable_server() {
        assert!(refused("SSH server box: the server refused the sign-in: password-less access is not set up (use Setup in Settings) (dev@box: Permission denied (publickey).)"));
        assert!(!refused("ssh: connect to host box port 22: Connection refused"));
    }
}
