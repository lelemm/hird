//! The source PC prepares a pinned WSL SSH route before the destination takes the hub.
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hird_protocol::TargetId;
use hird_protocol::attach::{SshTransport, SshWslHop, SshWslVia, TargetTransport, WindowsInteropTransport, WslTransport};
use hird_transport::ssh::remote_exec;
use hird_transport::wsl::{console_text, exec_argv, list_distros, wsl_command};

use crate::settings::Settings;
use crate::transfer::{MovedFile, op_id_ok};

pub(crate) type Routes = BTreeMap<TargetId, Result<TargetTransport, String>>;
pub(crate) const RETURN_TRANSPORT: &str = "returnTransport";

/// Inputs for the preparation on the source PC. Only the selected distro is modified.
#[derive(Clone, Debug)]
pub struct JumpSetup {
    pub identity: String,
    pub ssh_dir: PathBuf,
    pub keygen: std::ffi::OsString,
    pub distros: Vec<WslTransport>,
    pub addresses: Vec<IpAddr>,
    /// The destination-verified listener, or the default distro when there was none.
    pub selected: Option<JumpCandidate>,
}

#[derive(Clone, Debug)]
pub struct JumpCandidate {
    pub distro: String,
    pub addresses: Vec<IpAddr>,
    pub host_key: String,
}

/// Source-side facts, including a host key read directly from the distro.
#[derive(Clone, Debug)]
pub struct PreparedJump {
    pub distro: String,
    pub user: String,
    pub default_user: bool,
    pub addresses: Vec<IpAddr>,
}

pub(crate) fn key_dir(ssh: &Path, identity: &str) -> Option<PathBuf> {
    (identity.starts_with("jump-") && op_id_ok(identity)).then(|| ssh.join("keys").join(identity))
}

pub(crate) fn files(ssh: &Path, identity: &str) -> impl Iterator<Item = MovedFile> {
    key_dir(ssh, identity).into_iter().flat_map(move |dir| {
        ["known_hosts", "id_ed25519.pub", "id_ed25519"].into_iter().map(move |file| MovedFile {
            path: dir.join(file),
            name: format!("data/ssh/keys/{identity}/{file}"),
        })
    })
}

pub(crate) fn jump_routes(targets: &[(TargetId, SshWslHop)], jump: &PreparedJump, identity: &str, host: IpAddr) -> Routes {
    targets
        .iter()
        .map(|(id, hop)| {
            let hop = match hop {
                SshWslHop::WslExec(w) if w.distro.eq_ignore_ascii_case(&jump.distro) && w.user.as_ref().map_or(jump.default_user, |u| u == &jump.user) => {
                    SshWslHop::Direct
                }
                hop => hop.clone(),
            };
            (
                id.clone(),
                Ok(TargetTransport::Ssh(SshTransport {
                    host: host.to_string(),
                    port: None,
                    user: Some(jump.user.clone()),
                    via: Some(SshWslVia {
                        identity: identity.into(),
                        distro: jump.distro.clone(),
                        hop,
                    }),
                })),
            )
        })
        .collect()
}

/// Short commands that exercise the same user and interop path without starting another hirdd.
pub(crate) fn probe_command(hop: &SshWslHop) -> String {
    let command = match hop {
        SshWslHop::Direct => return "printf '%s\\n' hird-route-ok".into(),
        SshWslHop::WslExec(w) => exec_argv(&w.distro, w.user.as_deref(), &["true".into()]),
        SshWslHop::WindowsInterop(w) => vec![w.exe.clone(), "hub-info".into()],
    };
    format!("({}) >/dev/null && printf '%s\\n' hird-route-ok", remote_exec(&command))
}

pub(crate) fn return_route(transport: &TargetTransport) -> Option<&SshWslVia> {
    let TargetTransport::Ssh(ssh) = transport else { return None };
    ssh.via.as_ref()
}

/// Native routes for targets on the same PC as a destination reached through a jump.
pub(crate) fn native_routes(settings: &Settings, dest: &TargetTransport) -> Routes {
    let Some(via) = return_route(dest) else { return Routes::new() };
    let windows = matches!(via.hop, SshWslHop::WindowsInterop(_));
    settings
        .targets
        .iter()
        .filter_map(|t| {
            let route = return_route(&t.transport)?;
            if route.identity != via.identity {
                return None;
            }
            let transport = match &route.hop {
                SshWslHop::Direct => {
                    let TargetTransport::Ssh(s) = &t.transport else { return None };
                    TargetTransport::Wsl(WslTransport {
                        distro: route.distro.clone(),
                        user: s.user.clone(),
                    })
                }
                SshWslHop::WslExec(w) => TargetTransport::Wsl(w.clone()),
                SshWslHop::WindowsInterop(w) if !windows => TargetTransport::WindowsInterop(w.clone()),
                SshWslHop::WindowsInterop(_) => return None,
            };
            Some((t.id.clone(), Ok(transport)))
        })
        .collect()
}

pub(crate) fn wsl_targets(settings: &Settings, exe: Option<&str>, local: Option<&WslTransport>) -> Vec<(TargetId, SshWslHop)> {
    settings
        .targets
        .iter()
        .filter(|t| t.enabled)
        .filter_map(|t| {
            let hop = match &t.transport {
                TargetTransport::Local(_) if let Some(wsl) = local => SshWslHop::WslExec(wsl.clone()),
                TargetTransport::Local(_) if let Some(exe) = exe => SshWslHop::WindowsInterop(WindowsInteropTransport { exe: exe.into() }),
                TargetTransport::Wsl(w) => SshWslHop::WslExec(w.clone()),
                TargetTransport::WindowsInterop(w) => SshWslHop::WindowsInterop(w.clone()),
                _ => return None,
            };
            Some((t.id.clone(), hop))
        })
        .collect()
}

const LISTENING: &str = "command -v ss >/dev/null && ss -ltnH 'sport = :22' | grep -q .";

const START_SSH: &str = r#"
set -eu
[ -d /run/systemd/system ] || { echo 'Enable systemd in this WSL distro first.' >&2; exit 1; }
if ! command -v sshd >/dev/null && [ ! -x /usr/sbin/sshd ]; then
  if command -v apt-get >/dev/null; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y openssh-server
  elif command -v pacman >/dev/null; then
    pacman -S --noconfirm --needed openssh
  elif command -v dnf >/dev/null; then
    dnf -y install openssh-server
  elif command -v zypper >/dev/null; then
    zypper --non-interactive install openssh
  else
    echo 'Install openssh-server in this WSL distro first.' >&2
    exit 1
  fi
fi
if [ "$(systemctl show -p LoadState --value ssh.service)" = loaded ]; then
  systemctl enable --now ssh.service
else
  systemctl enable --now sshd.service
fi
"#;

const AUTHORIZE: &str = r#"
set -eu
umask 077
dir="$HOME/.ssh"
file="$dir/authorized_keys"
mkdir -p "$dir"
touch "$file"
entry="restrict $1"
if ! grep -Fqx -- "$entry" "$file"; then
  printf '\n%s\n' "$entry" >> "$file"
fi
"#;

async fn run_wsl(wsl: &OsStr, distro: &str, user: Option<&str>, script: &str, args: &[String]) -> Result<String, String> {
    let mut argv = vec!["sh".into(), "-c".into(), script.into(), "hird-jump".into()];
    argv.extend_from_slice(args);
    let out = tokio::time::timeout(Duration::from_secs(180), wsl_command(wsl, distro, user, &argv).output())
        .await
        .map_err(|_| format!("Timed out preparing SSH in {distro}."))?
        .map_err(|e| format!("Could not run wsl.exe for {distro}: {e}"))?;
    if !out.status.success() {
        let why = console_text(&out.stderr);
        let why = why
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("the command exited without an explanation");
        return Err(format!("{distro}: {why}"));
    }
    Ok(console_text(&out.stdout).trim().to_owned())
}

fn wsl_exe() -> &'static OsStr {
    if cfg!(windows) {
        OsStr::new("wsl.exe")
    } else {
        OsStr::new("/mnt/c/Windows/System32/wsl.exe")
    }
}

async fn ensure_sshd<Run, Job>(mut run: Run) -> Result<(), String>
where
    Run: FnMut(Option<&'static str>, &'static str) -> Job,
    Job: Future<Output = Result<String, String>>,
{
    if run(None, LISTENING).await.is_err() {
        run(Some("root"), START_SSH).await?;
    }
    Ok(())
}

fn host_key_blob(public: &str) -> Option<&str> {
    let mut fields = public.split_whitespace();
    let (Some("ssh-ed25519"), Some(blob)) = (fields.next(), fields.next()) else {
        return None;
    };
    (blob.len() == 68 && blob.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))).then_some(blob)
}

async fn jump_addresses(wsl: &OsStr, distro: &str, known_addresses: &[IpAddr]) -> Vec<IpAddr> {
    let mut addresses = known_addresses.to_vec();
    for command in ["tailscale ip", "'/mnt/c/Program Files/Tailscale/tailscale.exe' ip"] {
        if let Ok(addrs) = run_wsl(wsl, distro, None, command, &[]).await {
            for ip in addrs.lines().filter_map(|ip| ip.trim().parse().ok()) {
                if !addresses.contains(&ip) {
                    addresses.push(ip);
                }
            }
        }
    }
    addresses.sort_by_key(|ip| !ip.is_ipv4());
    addresses
}

pub(crate) async fn discover(setup: JumpSetup) -> Result<Vec<JumpCandidate>, String> {
    let wsl = wsl_exe();
    let installed = list_distros(wsl).await.map_err(|e| e.to_string())?;
    let mut running: Vec<_> = installed.into_iter().filter(|d| d.running).collect();
    running.sort_by_key(|d| !(d.default || setup.distros.iter().any(|target| target.distro.eq_ignore_ascii_case(&d.name))));
    let mut candidates = Vec::new();
    for distro in running {
        if run_wsl(wsl, &distro.name, None, LISTENING, &[]).await.is_err() {
            continue;
        }
        let Ok(public) = run_wsl(wsl, &distro.name, None, "cat /etc/ssh/ssh_host_ed25519_key.pub", &[]).await else {
            continue;
        };
        let Some(host_key) = host_key_blob(&public) else { continue };
        let addresses = jump_addresses(wsl, &distro.name, &setup.addresses).await;
        if !addresses.is_empty() {
            candidates.push(JumpCandidate {
                distro: distro.name,
                addresses,
                host_key: host_key.into(),
            });
        }
    }
    Ok(candidates)
}

pub(crate) async fn prepare(setup: JumpSetup) -> Result<PreparedJump, String> {
    let wsl = wsl_exe();
    let (distro, addresses, host_key) = if let Some(candidate) = setup.selected {
        (candidate.distro, candidate.addresses, candidate.host_key)
    } else {
        let installed = list_distros(wsl).await.map_err(|e| e.to_string())?;
        let distro = installed
            .into_iter()
            .find(|d| d.default)
            .ok_or("This PC has no default WSL distro for SSH.")?
            .name;
        let addresses = jump_addresses(wsl, &distro, &setup.addresses).await;
        if addresses.is_empty() {
            return Err(format!("{distro} and its Windows PC have no Tailscale address for SSH."));
        }
        ensure_sshd(|user, script| run_wsl(wsl, &distro, user, script, &[])).await?;
        let public = run_wsl(wsl, &distro, None, "cat /etc/ssh/ssh_host_ed25519_key.pub", &[]).await?;
        let host_key = host_key_blob(&public).ok_or_else(|| format!("{distro} did not provide its Ed25519 SSH host key."))?;
        (distro, addresses, host_key.to_owned())
    };
    let default_user = run_wsl(wsl, &distro, None, "id -un", &[]).await?;
    let use_default_user = default_user != "root";
    let user = if !use_default_user {
        if let Some(user) = setup
            .distros
            .iter()
            .filter(|w| w.distro.eq_ignore_ascii_case(&distro))
            .find_map(|w| w.user.as_deref().filter(|user| *user != "root"))
        {
            run_wsl(wsl, &distro, Some(user), "id -un", &[]).await?
        } else {
            default_user
        }
    } else {
        default_user
    };
    if user == "root" || user.is_empty() {
        return Err(format!("{distro} needs a non-root user for HIRD's SSH route."));
    }
    let pin = addresses.iter().map(|ip| format!("{ip} ssh-ed25519 {host_key}\n")).collect::<String>();
    let dir = key_dir(&setup.ssh_dir, &setup.identity).ok_or("Invalid jump identity.")?;
    crate::paths::ensure_private_dir(dir.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let result = async {
        crate::paths::ensure_private_dir(&dir).map_err(|e| e.to_string())?;
        let key = dir.join("id_ed25519");
        let mut cmd = tokio::process::Command::new(&setup.keygen);
        cmd.kill_on_drop(true)
            .args(["-q", "-t", "ed25519", "-N", "", "-C", &format!("hird:{}", setup.identity), "-f"])
            .arg(&key);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = cmd.output().await.map_err(|e| format!("Could not run ssh-keygen: {e}"))?;
        if !out.status.success() {
            return Err(format!("ssh-keygen: {}", console_text(&out.stderr).trim()));
        }
        crate::paths::make_private_file(&key).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("known_hosts"), pin).map_err(|e| e.to_string())?;
        let public = std::fs::read_to_string(dir.join("id_ed25519.pub")).map_err(|e| e.to_string())?;
        run_wsl(wsl, &distro, Some(&user), AUTHORIZE, &[public.trim().to_owned()]).await?;
        Ok(PreparedJump {
            distro,
            user,
            default_user: use_default_user,
            addresses,
        })
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_dir_all(dir);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preparation_uses_root_only_to_start_a_missing_listener_and_reports_failure() {
        let mut calls = Vec::new();
        ensure_sshd(|user, script| {
            calls.push((user, script));
            std::future::ready(Ok(String::new()))
        })
        .await
        .unwrap();
        assert_eq!(calls, [(None, LISTENING)]);

        calls.clear();
        let error = ensure_sshd(|user, script| {
            calls.push((user, script));
            let message = if user.is_none() { "no listener" } else { "package manager unavailable" };
            std::future::ready(Err(message.into()))
        })
        .await
        .unwrap_err();
        assert_eq!(calls, [(None, LISTENING), (Some("root"), START_SSH)]);
        assert_eq!(error, "package manager unavailable");
        for manager in ["apt-get", "pacman", "dnf", "zypper"] {
            assert!(calls[1].1.contains(manager));
        }
    }

    #[test]
    fn probes_quote_posix_arguments_through_both_hops() {
        let wsl = probe_command(&SshWslHop::WslExec(WslTransport {
            distro: "a' b".into(),
            user: Some("work".into()),
        }));
        assert!(wsl.contains("'a'\\'' b'"));
        assert!(wsl.contains("'-u' 'work' '--exec' 'true'"));
        let windows = probe_command(&SshWslHop::WindowsInterop(WindowsInteropTransport {
            exe: "/mnt/c/Program Files/HIRD/hird.exe".into(),
        }));
        assert!(windows.contains("'/mnt/c/Program Files/HIRD/hird.exe' 'hub-info'"));
    }
}
