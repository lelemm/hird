//! A headless hub with an isolated profile and the daemon bundle on its fake provider.
//! Run after building daemon/dist/hirdd.mjs.
#![cfg(all(unix, feature = "hub"))]

use hird_hub::{HubPaths, client::HubClient};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(60);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn runnable() -> bool {
    if !root().join("daemon/dist/hirdd.mjs").is_file() {
        eprintln!("SKIPPED: daemon/dist/hirdd.mjs does not exist (build the daemon to run this test)");
        return false;
    }
    let runtime = std::env::var_os("HIRD_RUNTIME").unwrap_or_else(|| "node".into());
    if Command::new(&runtime).arg("--version").output().is_err() {
        eprintln!("SKIPPED: the runtime {runtime:?} does not run");
        return false;
    }
    true
}

struct Hub {
    child: Child,
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_turn_is_searchable_from_the_window_and_the_agents_tool() {
    if !runnable() {
        return;
    }
    // Under /tmp, so the socket paths stay short.
    let dir = tempfile::Builder::new().prefix("fts").tempdir_in("/tmp").expect("temp dir");
    let var = |n: &str| dir.path().join(n);
    for d in ["home", "tmp"] {
        std::fs::create_dir_all(var(d)).unwrap();
    }
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_hird"));
    // No settings file: the hub seeds this computer as its one target.
    let child = Command::new(&exe)
        .arg("hub")
        .env("HIRD_CONFIG_DIR", var("config"))
        .env("HIRD_DATA_DIR", var("data"))
        .env("HIRD_RUNTIME_DIR", var("run"))
        .env("HIRD_ROOT", root())
        // The daemon inherits these: the fake provider only, its own home, socket and temp.
        .env("HIRD_FAKE_PROVIDER", "1")
        .env("HIRD_CODEX_PROVIDER", "0")
        .env("HIRD_CLAUDE_PROVIDER", "0")
        .env("HIRD_AGY_PROVIDER", "0")
        .env("HIRD_HOME", var("home").join(".hird"))
        .env("HIRD_SOCKET", var("d.sock"))
        .env("HIRD_IDLE_TIMEOUT_MS", "1000")
        .env("TMPDIR", var("tmp"))
        .env("HOME", var("home"))
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("hird hub");
    let _hub = Hub { child };
    let paths = {
        let (c, d, r) = (var("config"), var("data"), var("run"));
        HubPaths::from_lookup(move |k| match k {
            "HIRD_CONFIG_DIR" => Some(c.clone().into_os_string()),
            "HIRD_DATA_DIR" => Some(d.clone().into_os_string()),
            "HIRD_RUNTIME_DIR" => Some(r.clone().into_os_string()),
            _ => None,
        })
        .expect("paths")
    };
    let deadline = Instant::now() + WAIT;
    while !paths.socket().exists() {
        assert!(Instant::now() < deadline, "the hub did not listen");
        std::thread::sleep(Duration::from_millis(20));
    }
    let c = HubClient::connect(&paths.socket()).unwrap();
    let call = |method: &str, params: Value| c.request_blocking(method, params, WAIT).unwrap();
    call("hub/hello", json!({"build":hird_app::BUILD}));
    let target = call("hub/targets/list", json!({}))["targets"][0]["id"].clone();
    assert!(target.is_string());
    let deadline = Instant::now() + WAIT;
    let instance = loop {
        let request = json!({"target":target,"method":"provider/list","params":{}});
        if let Ok(p) = c.request_blocking("hub/request", request, WAIT)
            && let Some(i) = p["providers"][0]["instance"].as_str()
        {
            break i.to_owned();
        }
        assert!(Instant::now() < deadline, "fake provider unavailable");
        std::thread::sleep(Duration::from_millis(100));
    };
    let routed = |method: &str, params: Value| call("hub/request", json!({"target":target,"method":method,"params":params}));
    let start = |op: &str, text: &str| {
        let params = json!({"opId":op, "instance":instance,"cwd":var("home"),"input":[{"type":"text","text":text}]});
        routed("thread/start", params)["threadId"].as_str().unwrap().to_owned()
    };
    // The fake's reply has neither word. Keep them beyond the title, too.
    let thread = start(
        "op-fts-user",
        &format!(
            "{}\nÀ noite, jabuticabeira e coração azul.\n/fake say ok",
            "Quiet orchard ".repeat(20)
        ),
    );
    let find = |query: &str, prefix: bool| call("hub/threads/findText", json!({"query":query,"prefix":prefix,"target":target}));
    let deadline = Instant::now() + WAIT;
    let hit = loop {
        let page = find("coracao", false);
        assert_eq!(page["notSearched"], json!([]), "{page}");
        if let Some(hit) = page["hits"].as_array().unwrap().first() {
            break hit.clone();
        }
        assert!(Instant::now() < deadline, "turn never indexed: {page}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(hit["target"], target);
    assert_eq!(hit["thread"]["id"], thread);
    assert_eq!(hit["kind"], "user");
    assert!(hit["item"].is_string());
    let snippet = hit["snippet"].as_str().unwrap();
    assert!(snippet.contains("coração"));
    let range = &hit["ranges"][0];
    let start_byte = usize::try_from(range["start"].as_u64().unwrap()).unwrap();
    let end_byte = usize::try_from(range["end"].as_u64().unwrap()).unwrap();
    assert_eq!(&snippet[start_byte..end_byte], "coração");
    assert_eq!(find("jabutic", false)["hits"], json!([]));
    assert_eq!(find("jabutic", true)["hits"][0]["thread"]["id"], thread);

    // Only the original turn contains the accented spelling and its own address is
    // absent from the tool arguments. Read the completed MCP call from a second thread.
    let caller = start("op-fts-caller", r#"/fake mesh search_threads {"query":"coracao"}"#);
    let deadline = Instant::now() + WAIT;
    loop {
        let page = routed("thread/read", json!({"threadId":caller}));
        if let Some(item) = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["title"] == "hird.search_threads" && i["status"] != "inProgress")
        {
            let output = item["output"].as_str().unwrap();
            assert!(
                output.contains(&format!("{}/{thread}", target.as_str().unwrap())) && output.contains("coração"),
                "{output}"
            );
            break;
        }
        assert!(Instant::now() < deadline, "no search tool reply: {page}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = c.request_blocking("hub/shutdown", json!({}), WAIT);
}
