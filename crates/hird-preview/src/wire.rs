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
    /// A dashboard view (docs/19): the renderer's files, served only from
    /// `hird-dashboard://app/` in an isolated context with no network.
    OpenDashboard {
        files: Vec<DashboardFile>,
    },
    /// A message for the renderer's `hirdDashboard.receive`, as JSON text.
    DashboardPush(String),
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
    Dashboard(DashboardEvent),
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

/// One file of the bundled dashboard renderer. The window supplies them; the browser host
/// serves nothing else.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DashboardFile {
    pub name: String,
    pub mime: String,
    pub body: String,
}

/// The only three things a dashboard page can tell the window (docs/19).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DashboardEvent {
    OpenChat,
    Copy(String),
    Size(u32),
}

pub const DASHBOARD_SCHEME: &str = "hird-dashboard";
pub const DASHBOARD_HOST: &str = "app";
pub const DASHBOARD_ORIGIN: &str = "hird-dashboard://app/";
pub const DASHBOARD_URL: &str = "hird-dashboard://app/index.html";
/// The renderer's own script: page messages are accepted only from it.
pub const DASHBOARD_SCRIPT: &str = "hird-dashboard://app/dashboard.js";
pub const DASHBOARD_FILES: [&str; 3] = ["index.html", "dashboard.js", "dashboard.css"];
const DASHBOARD_PREFIX: &str = "hird-dashboard:";
const DASHBOARD_MAX_MESSAGE: usize = 300 * 1024;
const DASHBOARD_MAX_COPY: usize = 256 * 1024;

/// The renderer page's policy. Inline scripts stay allowed only because a `srcdoc` frame
/// inherits its parent's policy and the `html` widget runs inline script there; the page
/// itself never inserts agent text as markup.
pub const DASHBOARD_CSP: &str = "default-src 'none'; script-src 'self' 'unsafe-inline'; \
    style-src 'self' 'unsafe-inline'; img-src data:; font-src 'none'; connect-src 'none'; \
    media-src 'none'; object-src 'none'; worker-src 'none'; frame-src 'self' about: data:; \
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The renderer file a dashboard URL names, if it names one.
pub fn dashboard_file(url: &str) -> Option<&'static str> {
    let path = url.strip_prefix(DASHBOARD_ORIGIN)?;
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let path = if path.is_empty() { "index.html" } else { path };
    DASHBOARD_FILES.into_iter().find(|file| *file == path)
}

/// What a dashboard browser may load: its own page in the main frame, `about:srcdoc` frames
/// for the `html` widget, its own files and `data:` images. Nothing from the network or disk.
pub fn dashboard_allows_request(url: &str, navigation: bool, main_frame: bool) -> bool {
    if navigation {
        return if main_frame {
            dashboard_file(url) == Some("index.html")
        } else {
            url == "about:srcdoc" || url == "about:blank"
        };
    }
    dashboard_file(url).is_some() || url.starts_with("data:")
}

/// A console line from the dashboard page, if it is one of the three page messages.
/// The caller checks that it came from [`DASHBOARD_SCRIPT`] in the main frame.
pub fn dashboard_message(line: &str) -> Option<DashboardEvent> {
    let body = line.strip_prefix(DASHBOARD_PREFIX)?;
    if body.len() > DASHBOARD_MAX_MESSAGE {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    match value.get("kind")?.as_str()? {
        "openChat" => Some(DashboardEvent::OpenChat),
        "copy" => {
            let text = value.get("text")?.as_str()?;
            (text.len() <= DASHBOARD_MAX_COPY).then(|| DashboardEvent::Copy(text.to_owned()))
        }
        "size" => {
            let height = value.get("height").and_then(|h| h.as_u64()).unwrap_or(0);
            Some(DashboardEvent::Size(height.min(1 << 20) as u32))
        }
        _ => None,
    }
}

/// The script that hands `message` (JSON) to the page.
pub fn dashboard_push_script(message: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(message).ok()?;
    value.is_object().then(|| {
        format!("window.hirdDashboard && window.hirdDashboard.receive({value})")
    })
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
    fn dashboard_serves_only_its_files_and_no_network() {
        assert!(dashboard_allows_request(DASHBOARD_URL, true, true));
        assert!(dashboard_allows_request("hird-dashboard://app/", true, true));
        assert!(!dashboard_allows_request("hird-dashboard://app/dashboard.js", true, true));
        assert!(dashboard_allows_request("about:srcdoc", true, false));
        assert!(!dashboard_allows_request("about:srcdoc", true, true));
        assert!(dashboard_allows_request(DASHBOARD_SCRIPT, false, true));
        assert!(dashboard_allows_request("hird-dashboard://app/dashboard.css?x", false, true));
        assert!(dashboard_allows_request("data:image/png;base64,AA", false, false));
        for url in [
            "https://example.org/", "http://127.0.0.1:8080/", "ws://localhost/", "file:///etc/passwd",
            "hird-dashboard://app/../secret", "hird-dashboard://other/index.html",
            "hird-dashboard://app/test/fixture.html", "chrome://settings", "blob:null/1",
        ] {
            assert!(!dashboard_allows_request(url, false, false), "{url}");
            assert!(!dashboard_allows_request(url, true, true), "{url}");
            assert!(!dashboard_allows_request(url, true, false), "{url}");
        }
        assert!(DASHBOARD_CSP.contains("connect-src 'none'"));
        assert!(!DASHBOARD_CSP.contains("http"));
    }

    #[test]
    fn dashboard_page_says_only_three_things() {
        assert_eq!(dashboard_message(r#"hird-dashboard:{"kind":"openChat"}"#), Some(DashboardEvent::OpenChat));
        assert_eq!(dashboard_message(r#"hird-dashboard:{"kind":"copy","text":"a\tb"}"#), Some(DashboardEvent::Copy("a\tb".into())));
        assert_eq!(dashboard_message(r#"hird-dashboard:{"kind":"size","height":900}"#), Some(DashboardEvent::Size(900)));
        for line in [r#"hird-dashboard:{"kind":"navigate","url":"https://x"}"#, r#"{"kind":"openChat"}"#,
            "hird-dashboard:not json", r#"hird-dashboard:{"kind":"copy"}"#] {
            assert_eq!(dashboard_message(line), None, "{line}");
        }
        let big = format!(r#"hird-dashboard:{{"kind":"copy","text":"{}"}}"#, "x".repeat(DASHBOARD_MAX_COPY + 1));
        assert_eq!(dashboard_message(&big), None);
        let script = dashboard_push_script(r#"{"kind":"delta","values":{"a":{"value":"</script>"}}}"#).unwrap();
        assert!(script.starts_with("window.hirdDashboard && window.hirdDashboard.receive({"));
        assert!(dashboard_push_script("[1]").is_none());
        assert!(dashboard_push_script("1); alert(1").is_none());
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
