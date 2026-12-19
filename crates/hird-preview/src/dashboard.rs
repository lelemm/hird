//! The bundled dashboard renderer (docs/19-dashboards.md): plain files, no build step.
use crate::wire::{DASHBOARD_FILES, DashboardFile};

pub const INDEX_HTML: &str = include_str!("../dashboard/index.html");
pub const DASHBOARD_JS: &str = include_str!("../dashboard/dashboard.js");
pub const DASHBOARD_CSS: &str = include_str!("../dashboard/dashboard.css");

/// The renderer's files, in the order of [`DASHBOARD_FILES`].
pub fn files() -> Vec<DashboardFile> {
    let bodies = [
        ("text/html", INDEX_HTML),
        ("text/javascript", DASHBOARD_JS),
        ("text/css", DASHBOARD_CSS),
    ];
    DASHBOARD_FILES
        .iter()
        .zip(bodies)
        .map(|(name, (mime, body))| DashboardFile {
            name: (*name).into(),
            mime: mime.into(),
            body: body.into(),
        })
        .collect()
}

/// The CSS variable names the window must send (docs/19, Theme).
pub const THEME_VARIABLES: [&str; 14] = [
    "--hird-bg",
    "--hird-surface",
    "--hird-fg",
    "--hird-muted",
    "--hird-accent",
    "--hird-border",
    "--hird-ok",
    "--hird-warn",
    "--hird-error",
    "--hird-info",
    "--hird-font",
    "--hird-font-size",
    "--hird-mono",
    "--hird-radius",
];

/// The fixture dashboard of `dashboard/test/fixture.json` as a `state` message, with times
/// made absolute against `now` (Unix ms) and synthetic series, for probes and `--demo`.
pub fn fixture_state(now: i64, dark: bool) -> serde_json::Value {
    use serde_json::{Value, json};
    let mut fixture: Value = serde_json::from_str(include_str!("../dashboard/test/fixture.json"))
        .expect("fixture.json is valid");
    let abs = |v: &mut Value| {
        if let Some(n) = v.as_i64().filter(|n| *n <= 0) {
            *v = json!(now + n);
        }
    };
    if let Some(values) = fixture["values"].as_object_mut() {
        for entry in values.values_mut() {
            abs(&mut entry["updatedAt"]);
            if let Some(items) = entry["value"].as_array_mut() {
                for item in items {
                    if item.get("at").is_some() {
                        abs(&mut item["at"]);
                    }
                }
            }
        }
    }
    let build: Vec<Value> = (0..=144i64).rev().map(|i| {
        let x = i as f64;
        json!({ "t": now - i * 20 * 60_000, "values": {
            "linux": (410.0 + 60.0 * (x / 9.0).sin() + (i % 7) as f64 * 6.0).round(),
            "windows": (720.0 + 90.0 * (x / 11.0).cos() + (i % 5) as f64 * 11.0).round() } })
    }).collect();
    let deploys: Vec<Value> = (0..=23i64).rev().map(|i| {
        json!({ "t": now - i * 3_600_000, "v": (3.0 + 2.5 * (i as f64 / 3.0).sin() + (i % 4) as f64).round().max(0.0) })
    }).collect();
    fixture["values"]["build_secs"] = json!({ "value": build, "updatedAt": now - 30_000,
        "updatedBy": { "title": "build-bot", "machine": "windows11-pro" } });
    fixture["values"]["deploys"] = json!({ "value": deploys, "updatedAt": now - 1_200_000,
        "updatedBy": { "title": "deployer", "machine": "devbox" } });
    json!({
        "kind": "state",
        "spec": fixture["spec"],
        "values": fixture["values"],
        "published": true,
        "rev": 1,
        "theme": fixture["theme"][if dark { "dark" } else { "light" }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_is_plain_and_self_contained() {
        let files = files();
        assert_eq!(files.len(), 3);
        // Only its own two files, by relative name; nothing remote.
        assert!(INDEX_HTML.contains(r#"src="dashboard.js""#));
        assert!(INDEX_HTML.contains(r#"href="dashboard.css""#));
        for file in &files {
            // The SVG namespace is a name, not a request.
            let body = file.body.replace("\"http://www.w3.org/2000/svg\"", "");
            for remote in ["http://", "https://", "//cdn", "import ", "fetch(", "XMLHttpRequest", "WebSocket"] {
                assert!(!body.contains(remote), "{} contains {remote}", file.name);
            }
        }
        // Agent text never becomes markup in the page itself.
        assert!(!DASHBOARD_JS.contains(".innerHTML"));
        assert!(!DASHBOARD_JS.contains(".outerHTML"));
        assert!(!DASHBOARD_JS.contains("insertAdjacentHTML"));
        assert!(!DASHBOARD_JS.contains("document.write"));
        // The html widget's frame keeps an opaque origin.
        assert!(DASHBOARD_JS.contains(r#"setAttribute("sandbox", "allow-scripts")"#));
        assert!(!DASHBOARD_JS.contains("allow-same-origin"));
    }

    #[test]
    fn colours_come_only_from_the_theme_variables() {
        let hex = regex_free_hex(DASHBOARD_CSS);
        assert!(hex.is_empty(), "literal colours in dashboard.css: {hex:?}");
        for name in ["rgb(", "hsl(", ": white", ": black", " white;", " black;"] {
            assert!(!DASHBOARD_CSS.contains(name), "{name}");
        }
        for var in THEME_VARIABLES {
            assert!(DASHBOARD_CSS.contains(var) || DASHBOARD_JS.contains(var), "{var} unused");
        }
    }

    fn regex_free_hex(css: &str) -> Vec<String> {
        let bytes = css.as_bytes();
        let mut found = Vec::new();
        for (i, b) in bytes.iter().enumerate() {
            if *b == b'#' {
                let run = bytes[i + 1..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
                let next = bytes.get(i + 1 + run).copied().unwrap_or(b' ');
                if matches!(run, 3 | 4 | 6 | 8) && !next.is_ascii_alphanumeric() && next != b'-' {
                    found.push(css[i..i + 1 + run].to_owned());
                }
            }
        }
        found
    }
}
