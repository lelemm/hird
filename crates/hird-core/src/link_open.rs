//! "Open in …" on a link in a transcript (P747): the places an `http(s)` link can open, as
//! egui and Android list them under **Copy link**. Built from what the thread's machine
//! reports (its paired browser profiles) and what this client has (its own browser, the
//! device's default browser); nothing here knows a provider or a platform.

use crate::pane_view::TargetPane;

/// Where a link opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkOpenChoice {
    /// A new tab of the thread's browser on its machine, in this paired profile (`targetBrowser`).
    Profile(String),
    /// A new tab of this client's own browser in the thread's browser area (CEF, WebView).
    Here,
    /// The device's default browser, outside HIRD.
    Default,
}

/// One menu row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkOpenRow {
    /// Stable id: `link.open.profile.<n>`, `link.open.here`, `link.open.default`.
    pub id: String,
    pub label: String,
    pub choice: LinkOpenChoice,
}

pub const OPEN_HERE: &str = "Open in HIRD's browser";
pub const OPEN_DEFAULT: &str = "Open in default browser";

/// Only `http` and `https` links open anywhere; others keep **Copy link** alone.
pub fn openable(url: &str) -> bool {
    let lower = url.get(..8).map(str::to_ascii_lowercase).unwrap_or_default();
    (lower.starts_with("https://") || lower.starts_with("http://")) && !url.chars().any(char::is_control)
}

/// The rows for `url`. `target` is the thread's machine when its `hirdd` can reach browsers
/// (an older one cannot, and lists nothing); a profile is listed only when it is connected or
/// HIRD can start it. `here` when this client's own browser can serve the thread now;
/// `default` when the device has a default browser to hand the link to.
pub fn link_open_rows(url: &str, target: Option<&TargetPane>, here: bool, default: bool) -> Vec<LinkOpenRow> {
    let mut rows = Vec::new();
    if !openable(url) {
        return rows;
    }
    if let Some(t) = target {
        let usable: Vec<_> = t.profiles.iter().enumerate().filter(|(_, p)| p.connected || p.can_open).collect();
        let several = usable.len() > 1;
        for (i, p) in usable {
            let label = if several { format!("Open in {} · {}", t.machine, p.label) } else { format!("Open in {}", t.machine) };
            rows.push(LinkOpenRow { id: format!("link.open.profile.{i}"), label, choice: LinkOpenChoice::Profile(p.pairing.clone()) });
        }
    }
    if here {
        rows.push(LinkOpenRow { id: "link.open.here".into(), label: OPEN_HERE.into(), choice: LinkOpenChoice::Here });
    }
    if default {
        rows.push(LinkOpenRow { id: "link.open.default".into(), label: OPEN_DEFAULT.into(), choice: LinkOpenChoice::Default });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target_browser::PairedProfile;

    fn profile(pairing: &str, label: &str, connected: bool, can_open: bool) -> PairedProfile {
        PairedProfile { pairing: pairing.into(), label: label.into(), connected, browser: "edge".into(), dir: "Default".into(), can_open }
    }

    #[test]
    fn one_profile_names_the_machine_several_name_the_profile_and_unusable_ones_are_hidden() {
        let one = TargetPane { machine: "Cloud PC".into(), profiles: vec![profile("p1", "Microsoft Edge · Work", true, true)], using: None, serves_agents: false };
        let rows = link_open_rows("https://example.com/a", Some(&one), true, true);
        let labels: Vec<_> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Open in Cloud PC", OPEN_HERE, OPEN_DEFAULT]);
        assert_eq!(rows[0].choice, LinkOpenChoice::Profile("p1".into()));

        let several = TargetPane { machine: "Cloud PC".into(), profiles: vec![
            profile("p1", "Microsoft Edge · Work", true, false),
            profile("p2", "Google Chrome · Default", false, false),
            profile("p3", "Microsoft Edge · Personal", false, true),
        ], using: None, serves_agents: false };
        let rows = link_open_rows("http://intranet.local/", Some(&several), false, true);
        let labels: Vec<_> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Open in Cloud PC · Microsoft Edge · Work", "Open in Cloud PC · Microsoft Edge · Personal", OPEN_DEFAULT]);
    }

    #[test]
    fn only_http_links_open_and_no_target_lists_no_profile() {
        assert!(link_open_rows("mailto:a@b.c", None, true, true).is_empty());
        assert!(link_open_rows("file:///etc/passwd", None, true, true).is_empty());
        assert!(link_open_rows("https://a/\u{7}", None, true, true).is_empty());
        assert_eq!(link_open_rows("HTTPS://example.com", None, false, true).len(), 1);
        assert!(link_open_rows("https://example.com", None, false, false).is_empty());
    }
}
