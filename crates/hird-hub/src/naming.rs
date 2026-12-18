//! Targets are named by their machine (P441): this PC's Windows by its host name
//! (`LAPTOP-LEANDRO`), a WSL distro as `<distro> on <host>` (`Ubuntu on laptop-leandro`). The
//! hub's own target is never called `local` and no name says "the hub": the hub moves, a
//! stored name does not. Which target hosts the hub is its transport (`local`), shown as a
//! badge by the window.
//!
//! Only names HIRD made up itself are replaced: `local` (`local (2)`, any case) from first runs
//! before P441, `This PC (Windows)` from P429, and the Add-WSL default `wsl: <distro>` /
//! `wsl: <distro> (<user>)`. A name the user chose is kept. SSH targets keep their label.

use hird_protocol::TargetName;
use hird_protocol::attach::TargetTransport;

use crate::settings::{Settings, WINDOWS_TARGET_NAME};

/// Why a target is off after the hub moved (hub.json, written by the old hub): a sentence.
pub const UNREACHABLE_FIELD: &str = crate::transfer::UNREACHABLE_FIELD;
/// Where the hub moved when it turned the target off (its host name). Absent from older hubs:
/// the hub that reads the file is where it moved.
pub const MOVED_TO_FIELD: &str = "movedTo";

/// The name a target gets from its machine's host name, or `None` when it keeps its own
/// (SSH, unknown transports). A tailnet target's name is kept too ([`generated`]); this is
/// the name its machine would give it. `hub_distro` is the WSL distro this hub runs in, if any: the
/// hub's own target is then that distro.
pub fn by_host(transport: &TargetTransport, host: &str, hub_distro: Option<&str>) -> Option<String> {
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    match transport {
        TargetTransport::Local(_) => Some(match hub_distro.map(str::trim).filter(|d| !d.is_empty()) {
            Some(distro) => format!("{distro} on {host}"),
            None => host.to_owned(),
        }),
        // The machine itself over Tailscale, and Windows behind a distro's node (`windows: {}`):
        // `host` is then the PC's Windows host name, as for this PC's Windows over interop.
        TargetTransport::WindowsInterop(_) | TargetTransport::Tailnet(hird_protocol::attach::TailnetTransport { wsl: None, .. }) => Some(host.to_owned()),
        TargetTransport::Wsl(w) | TargetTransport::Tailnet(hird_protocol::attach::TailnetTransport { wsl: Some(w), .. }) => Some(match w.user.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
            Some(user) => format!("{} ({user}) on {host}", w.distro),
            None => format!("{} on {host}", w.distro),
        }),
        TargetTransport::Ssh(_) | TargetTransport::Unknown(_) => None,
    }
}

/// `name`, or `name (2)`, `name (3)`, … — the first that `free` accepts.
fn numbered(base: &str, free: impl Fn(&str) -> bool) -> String {
    std::iter::once(base.to_owned()).chain((2..).map(|n| format!("{base} ({n})"))).find(|n| free(n)).expect("a free name")
}

/// `base` itself or `base (N)`.
fn is_numbered(name: &str, base: &str) -> bool {
    let name = name.trim();
    if name.eq_ignore_ascii_case(base) {
        return true;
    }
    name.get(..base.len()).is_some_and(|head| head.eq_ignore_ascii_case(base))
        && name[base.len()..].strip_prefix(" (").and_then(|r| r.strip_suffix(')')).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `name` is one HIRD made up for a target of this transport, not one the user chose.
pub fn generated(name: &str, transport: &TargetTransport) -> bool {
    match transport {
        TargetTransport::Local(_) | TargetTransport::WindowsInterop(_) => is_numbered(name, "local") || is_numbered(name, WINDOWS_TARGET_NAME),
        TargetTransport::Wsl(w) => {
            let plain = format!("wsl: {}", w.distro);
            let with_user = w.user.as_deref().map(|u| format!("wsl: {} ({u})", w.distro));
            is_numbered(name, "local") || is_numbered(name, &plain) || with_user.is_some_and(|n| is_numbered(name, &n))
        }
        // Tailnet targets are named when they are added; the name is the user's.
        TargetTransport::Ssh(_) | TargetTransport::Tailnet(_) | TargetTransport::Unknown(_) => false,
    }
}

impl Settings {
    /// Renames target `index` after its machine when its name is one HIRD made up
    /// ([`generated`]). Whether it changed.
    pub fn name_by_host(&mut self, index: usize, host: &str, hub_distro: Option<&str>) -> bool {
        let Some(t) = self.targets.get(index) else { return false };
        if !generated(t.name.as_str(), &t.transport) {
            return false;
        }
        let Some(base) = by_host(&t.transport, host, hub_distro) else { return false };
        let id = t.id.clone();
        let name = numbered(&base, |n| self.name_is_free(n, Some(&id)));
        if name == self.targets[index].name.as_str() {
            return false;
        }
        self.targets[index].name = TargetName::new(name);
        true
    }

    /// Names this hub's own targets (transport `local`) after this machine, at start: what a
    /// first run seeded as `local`, and what an older build left so. Whether anything changed.
    pub fn name_own_targets(&mut self, host: &str, hub_distro: Option<&str>) -> bool {
        let mut changed = false;
        for i in 0..self.targets.len() {
            if matches!(self.targets[i].transport, TargetTransport::Local(_)) {
                changed |= self.name_by_host(i, host, hub_distro);
            }
        }
        changed
    }
}

/// What a target that the hub's move turned off says, everywhere it appears (P441):
/// "Turned off when the hub moved to box: <reason>. Turn it back on, or set a route to it."
/// `None` when it was not turned off by a move. `here` is this hub's host name, for files from
/// hubs that did not record where they moved.
pub fn moved_off_detail(extra: &serde_json::Map<String, serde_json::Value>, here: &str) -> Option<String> {
    let reason = extra.get(UNREACHABLE_FIELD)?.as_str()?.trim();
    let to = extra.get(MOVED_TO_FIELD).and_then(|v| v.as_str()).map(str::trim).filter(|h| !h.is_empty()).unwrap_or(here);
    let reason = reason.trim_end_matches('.');
    Some(if reason.is_empty() {
        format!("Turned off when the hub moved to {to}. Turn it back on, or set a route to it.")
    } else {
        format!("Turned off when the hub moved to {to}: {reason}. Turn it back on, or set a route to it.")
    })
}

/// The WSL distro this process runs in, when it does: `WSL_DISTRO_NAME`, else (a system service
/// does not get that variable) the distro's own name from `/etc/os-release`.
pub fn this_wsl_distro() -> Option<String> {
    if !crate::transfer::running_in_wsl() {
        return None;
    }
    std::env::var("WSL_DISTRO_NAME").ok().map(|d| d.trim().to_owned()).filter(|d| !d.is_empty()).or_else(|| {
        let release = std::fs::read_to_string("/etc/os-release").ok()?;
        release.lines().find_map(|l| l.strip_prefix("NAME=")).map(|v| v.trim().trim_matches('"').to_owned()).filter(|v| !v.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use hird_protocol::attach::{LocalTransport, TargetTransport, WindowsInteropTransport, WslTransport};
    use hird_protocol::{TargetId, TargetName};

    use super::*;
    use crate::settings::TargetDef;

    fn def(id: &str, name: &str, transport: TargetTransport) -> TargetDef {
        TargetDef { id: TargetId::new(id), name: TargetName::new(name), transport, enabled: true, default_tier: None, extra: serde_json::Map::new() }
    }
    fn wsl(distro: &str, user: Option<&str>) -> TargetTransport {
        TargetTransport::Wsl(WslTransport { distro: distro.into(), user: user.map(Into::into) })
    }
    fn windows() -> TargetTransport {
        TargetTransport::WindowsInterop(WindowsInteropTransport { exe: "/mnt/c/HIRD/hird.exe".into() })
    }
    fn ssh() -> TargetTransport {
        serde_json::from_value(json!({ "kind": "ssh", "host": "box" })).unwrap()
    }
    fn names(s: &Settings) -> Vec<&str> {
        s.targets.iter().map(|t| t.name.as_str()).collect()
    }

    #[test]
    fn every_target_is_named_by_its_machine() {
        let local = TargetTransport::Local(LocalTransport {});
        assert_eq!(by_host(&local, "LAPTOP-LEANDRO", None).as_deref(), Some("LAPTOP-LEANDRO"));
        assert_eq!(by_host(&local, "laptop-leandro", Some("Ubuntu")).as_deref(), Some("Ubuntu on laptop-leandro"), "a hub in WSL is that distro");
        assert_eq!(by_host(&windows(), "LAPTOP-LEANDRO", Some("Ubuntu")).as_deref(), Some("LAPTOP-LEANDRO"));
        assert_eq!(by_host(&wsl("Debian", None), "laptop-leandro", None).as_deref(), Some("Debian on laptop-leandro"));
        assert_eq!(by_host(&wsl("Debian", Some("dev")), "laptop-leandro", None).as_deref(), Some("Debian (dev) on laptop-leandro"));
        assert_eq!(by_host(&ssh(), "box", None), None, "SSH keeps the user's label");
        assert_eq!(by_host(&local, " ", None), None);
    }

    #[test]
    fn only_names_hird_made_up_are_replaced() {
        let local = TargetTransport::Local(LocalTransport {});
        for name in ["local", "Local", "LOCAL", "local (2)", "This PC (Windows)", "This PC (Windows) (3)"] {
            assert!(generated(name, &local), "{name}");
            assert!(generated(name, &windows()), "{name}");
        }
        for name in ["wsl: Ubuntu", "wsl: Ubuntu (2)", "local"] {
            assert!(generated(name, &wsl("Ubuntu", None)), "{name}");
        }
        assert!(generated("wsl: Ubuntu (dev)", &wsl("Ubuntu", Some("dev"))));
        for name in ["My desktop", "locally", "local (x)", "LAPTOP-LEANDRO", "Ubuntu on laptop-leandro"] {
            assert!(!generated(name, &local), "{name}");
        }
        assert!(!generated("wsl: Debian", &wsl("Ubuntu", None)), "another distro's default is a name the user kept");
        assert!(!generated("local", &ssh()), "an SSH label is always the user's");
    }

    #[test]
    fn migration_renames_seeded_names_and_keeps_the_users() {
        let local = || TargetTransport::Local(LocalTransport {});
        let mut s = Settings::first_run(true, true);
        assert_eq!(names(&s), ["local"], "a first run still seeds before the hub names it");
        assert!(s.name_own_targets("LAPTOP-LEANDRO", None));
        assert_eq!(names(&s), ["LAPTOP-LEANDRO"]);
        assert!(!s.name_own_targets("LAPTOP-LEANDRO", None), "once named it stays, wherever the hub goes");
        assert!(!s.name_own_targets("OTHER-PC", None), "a host name is the user's now: a move does not rename it");

        s.targets = vec![def("a", "Local", local()), def("b", "My PC", local()), def("c", "Ubuntu on pc", wsl("Ubuntu", None))];
        assert!(s.name_own_targets("pc", Some("Ubuntu")));
        assert_eq!(names(&s), ["Ubuntu on pc (2)", "My PC", "Ubuntu on pc"], "unique, the user's name kept");
    }

    #[test]
    fn a_connected_target_takes_the_host_it_reports() {
        let mut s = Settings::first_run(false, true);
        s.targets = vec![def("w", "This PC (Windows)", windows()), def("d", "wsl: Debian", wsl("Debian", None)), def("x", "box", ssh())];
        assert!(s.name_by_host(0, "LAPTOP-LEANDRO", Some("Ubuntu")));
        assert!(s.name_by_host(1, "laptop-leandro", None));
        assert!(!s.name_by_host(2, "box.example", None));
        assert_eq!(names(&s), ["LAPTOP-LEANDRO", "Debian on laptop-leandro", "box"]);
    }

    #[test]
    fn a_target_the_move_turned_off_says_so() {
        let extra = |v: serde_json::Value| v.as_object().unwrap().clone();
        let off = extra(json!({ UNREACHABLE_FIELD: "On my-pc: reachable only by a hub on that PC." }));
        assert_eq!(
            moved_off_detail(&off, "box").as_deref(),
            Some("Turned off when the hub moved to box: On my-pc: reachable only by a hub on that PC. Turn it back on, or set a route to it.")
        );
        let to = extra(json!({ UNREACHABLE_FIELD: "the route through WSL failed", MOVED_TO_FIELD: "tower" }));
        assert_eq!(moved_off_detail(&to, "box").as_deref(), Some("Turned off when the hub moved to tower: the route through WSL failed. Turn it back on, or set a route to it."));
        assert_eq!(moved_off_detail(&serde_json::Map::new(), "box"), None);
    }
}
