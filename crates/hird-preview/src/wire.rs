//! Private controller/browser-host pipe protocol. Coordinates are CEF device-independent pixels.
use serde::{Deserialize, Serialize};

pub const ARTIFACT_URL: &str = "https://artifact.invalid/document";

pub fn snapshot_url(url: &str) -> bool {
    url.split('#').next() == Some(ARTIFACT_URL)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub tab: u64,
    pub action: Action,
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Action {
    Open {
        url: String,
        socks: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<std::path::PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        html: Option<HtmlOptions>,
    },
    Close,
    Shutdown,
    OpenCall,
    CallAnswer(String),
    CallMute(bool),
    Navigate(String),
    Back,
    Forward,
    Reload,
    Stop,
    Bounds {
        width: i32,
        height: i32,
        scale: f32,
    },
    Hidden(bool),
    Focus(bool),
    Inspect {
        title: String,
        at: Option<[i32; 2]>,
    },
    Pointer {
        x: i32,
        y: i32,
        flags: u32,
        kind: Pointer,
    },
    Key {
        vk: i32,
        flags: u32,
        pressed: bool,
    },
    Text(String),
    Compose(String),
    Commit(String),
    CancelComposition,
    Invalidate,
    FileDialog(Option<Vec<String>>),
    Consumed {
        popup: bool,
    },
    Menu(Option<i32>),
    Dialog {
        accept: bool,
        text: String,
    },
    DevTools {
        id: i32,
        method: String,
        params: serde_json::Value,
    },
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct HtmlOptions {
    pub javascript: bool,
    pub network: bool,
    pub scroll: Option<[f64; 2]>,
}

impl HtmlOptions {
    pub fn content_security_policy(self) -> String {
        let scripts = if self.javascript { " allow-scripts" } else { "" };
        let remote = if self.network { " http: https:" } else { "" };
        let script_src = if self.javascript {
            format!("'unsafe-inline' 'unsafe-eval' data: blob:{remote}")
        } else {
            "'none'".into()
        };
        let connect_src = if self.network { "http: https: ws: wss:" } else { "'none'" };
        let media_src = if self.network { "data: http: https:" } else { "'none'" };
        // The sandbox omits allow-same-origin even when JavaScript is enabled. Frame, worker,
        // object and manifest sources inherit default-src 'none'.
        format!("sandbox allow-popups{scripts}; default-src 'none'; script-src {script_src}; \
            style-src 'unsafe-inline'{remote}; img-src data:{remote}; font-src data:{remote}; \
            media-src {media_src}; connect-src {connect_src}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'")
    }

    pub fn allows_request(self, url: &str, navigation: bool) -> bool {
        if navigation { return snapshot_url(url) || url == "about:blank"; }
        url.starts_with("data:") || url.starts_with("blob:")
            || (self.network && ["http://", "https://", "ws://", "wss://"]
                .iter().any(|prefix| url.starts_with(prefix)))
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Pointer {
    Move,
    Leave,
    Button { button: u8, up: bool, count: i32 },
    Wheel(i32, i32),
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Notice {
    pub tab: u64,
    pub event: Event,
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Event {
    Paint {
        popup: bool,
        size: [usize; 2],
        dirty: Vec<[usize; 4]>,
    },
    Popup(Option<[i32; 4]>),
    Favicon(Vec<u8>),
    FileDialog {
        mode: u32,
        title: String,
        default_path: String,
        filters: Vec<String>,
    },
    Url(String),
    ScrollOffset([f64; 2]),
    ExternalLink(String),
    ConfirmExternalLink(String),
    Title(String),
    Loading {
        busy: bool,
        back: bool,
        forward: bool,
    },
    Cursor(u32),
    CustomCursor {
        rgba: Vec<u8>,
        size: [u16; 2],
        hotspot: [u16; 2],
    },
    CompositionCaret([i32; 4]),
    DismissDialog,
    DismissMenu,
    Menu {
        at: [i32; 2],
        items: Vec<(i32, String, bool)>,
    },
    Dialog {
        kind: u32,
        message: String,
        text: String,
    },
    DevTools(serde_json::Value),
    Call(CallEvent),
    Error(String),
    Closed,
}

/// The pipe distinguishes a snapshot's user gesture from a regular external link.
pub fn ctrl_click_event(isolated_html: bool, url: String) -> Option<Event> {
    if !isolated_html {
        return Some(Event::ExternalLink(url));
    }
    (url.starts_with("https://") || url.starts_with("http://"))
        .then_some(Event::ConfirmExternalLink(url))
}

#[derive(Debug, Serialize, Deserialize)]
pub enum CallEvent {
    Offer(String),
    Ready,
    Lost,
    Failed(String),
}

/// Proxy preference for a tab's request context (P323): every host, loopback included, goes
/// through the hub's SOCKS proxy for the thread's target, which resolves names there.
/// `<-loopback>` removes Chromium's implicit loopback bypass; no other entry, so nothing is
/// fetched DIRECT from the host.
pub fn proxy_settings(socks: u16) -> [(&'static str, String); 3] {
    [
        ("mode", "fixed_servers".into()),
        ("server", format!("socks5://127.0.0.1:{socks}")),
        ("bypass_list", "<-loopback>".into()),
    ]
}
/// WebRTC must not open UDP sockets that bypass the proxy from the host (P323).
pub const WEBRTC_POLICY: (&str, &str) = ("webrtc.ip_handling_policy", "disable_non_proxied_udp");

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_ctrl_click_requests_confirmation_and_rejects_other_schemes() {
        let url = "https://example.org/outside";
        assert!(matches!(ctrl_click_event(true, url.into()), Some(Event::ConfirmExternalLink(value)) if value == url));
        assert!(matches!(ctrl_click_event(false, url.into()), Some(Event::ExternalLink(value)) if value == url));
        for url in ["file:///tmp/other", "mailto:user@example.org", "javascript:alert(1)"] {
            assert!(ctrl_click_event(true, url.into()).is_none());
        }
    }

    #[test]
    fn html_permissions_default_off_and_never_remove_the_origin_sandbox() {
        let old: Request = serde_json::from_value(serde_json::json!({
            "tab": 1,
            "action": { "Open": { "url": ARTIFACT_URL, "socks": 1234, "snapshot": "page.htm" } }
        })).unwrap();
        assert!(matches!(old.action, Action::Open { html: None, .. }));
        let default = HtmlOptions::default();
        assert!(!default.javascript);
        assert!(!default.network);
        for javascript in [false, true] {
            for network in [false, true] {
                let permissions = HtmlOptions { javascript, network, scroll: None };
                let csp = permissions.content_security_policy();
                assert_eq!(csp.contains("allow-scripts"), javascript);
                assert_eq!(csp.contains("https:"), network);
                assert!(!csp.contains("allow-same-origin"));
                assert!(csp.contains("form-action 'none'"));
                assert!(permissions.allows_request(ARTIFACT_URL, true));
                assert!(permissions.allows_request("data:image/png;base64,", false));
                assert_eq!(permissions.allows_request("https://example.org/style.css", false), network);
                assert!(!permissions.allows_request("https://example.org/other", true));
                for url in ["file:///tmp/other", "chrome://settings", "devtools://devtools/"] {
                    assert!(!permissions.allows_request(url, false));
                }
            }
        }
    }

    #[test]
    fn every_host_goes_through_the_target_proxy() {
        let settings = proxy_settings(4321);
        assert_eq!(
            settings,
            [
                ("mode", "fixed_servers".to_owned()),
                ("server", "socks5://127.0.0.1:4321".to_owned()),
                ("bypass_list", "<-loopback>".to_owned())
            ]
        );
        // No bypass entry other than removing the implicit loopback bypass.
        let bypass = &settings[2].1;
        assert!(
            bypass
                .split([';', ','])
                .all(|rule| rule.trim() == "<-loopback>"),
            "{bypass}"
        );
        assert_eq!(WEBRTC_POLICY.1, "disable_non_proxied_udp");
    }
}
