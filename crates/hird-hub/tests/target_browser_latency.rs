//! The browser on the target, end to end, for measuring (P622, P732): a real Edge/Chromium with
//! HIRD's extension and a throwaway profile → the real `hirdd` → the real hub → a viewer, on an
//! unshaped or a shaped link. Wall-clock, so ignored; run on demand:
//!
//! ```text
//! HIRD_TEST_BROWSER=/usr/bin/microsoft-edge-stable HIRD_CAST_LINK=mobile HIRD_CAST_OUT=/tmp/cast \
//!   cargo test -p hird-hub --test target_browser_latency -- --ignored --nocapture
//! ```
//!
//! `HIRD_CAST_LINK` is `lan` (unshaped), `mobile` (1 Mbit/s each way, 75–105 ms one way) or
//! `wan` (50 Mbit/s, 80–90 ms one way);
//! `HIRD_CAST_VIEWPORT` is `desktop` (1280×800 @1), `phone` (412×860 @3) or `phonepx` (1080×1700
//! @1, the phone's own pixels as Android casts now); `HIRD_CAST_ARGS`
//! adds browser switches (default `--headless=new`). The viewer sends a mouse move every 16 ms
//! for 4 s and acknowledges each frame as it arrives (plus `HIRD_CAST_DRAW_MS`, default 8). The
//! page paints a marker whose colour encodes the newest move; every JPEG and `frames.json` go to
//! `HIRD_CAST_OUT`, read by `docs/research/browser-cast-latency/analyze.py`. With
//! `HIRD_CAST_PICTURES=1` the viewer takes the cast on the desktop picture path (P748): it decodes
//! each tile picture as a viewer does, saves the screen as a lossless PNG and records the bytes the
//! link carried.

mod support;

#[allow(unexpected_cfgs, unreachable_pub, missing_debug_implementations, dead_code)]
#[rustfmt::skip]
#[path = "../../hird-app/tests/support/link.rs"]
mod link;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use hird_hub::client::HubClient;
use hird_hub::{DefaultConnectors, HubConfig};
use hird_protocol::attach::{self, ConnectionStatus};
use hird_protocol::methods::names;
use hird_protocol::rpc::{Message, RpcId};
use hird_transport::LocalConfig;
use serde_json::{Value, json};
use support::{BUILD, Home, wait_until};

const PAGE: &str = r#"<!doctype html><title>mark</title><body style="margin:0;background:#fff;font:20px sans-serif;height:3000px">
<div id=m style="position:fixed;left:0;top:0;width:60px;height:60px;background:#000"></div>
<div id=b style="position:absolute;left:0;top:250px;width:80px;height:80px;background:#36c;border-radius:40px"></div>
<p style="margin-top:400px">Lorem ipsum dolor sit amet, consectetur adipiscing elit. Integer nec odio. Praesent libero.</p>
<script>
const at=x=>{const i=Math.round((x-20)/4);document.getElementById('m').style.background=`rgb(${i&255},${(i*37)&255},0)`;document.getElementById('b').style.left=(x-40)+'px'};
addEventListener('mousemove',e=>at(e.clientX));
addEventListener('touchmove',e=>{at(e.touches[0].clientX);e.preventDefault()},{passive:false});
addEventListener('mousedown',e=>{window.__clicks=(window.__clicks||0)+1;window.__trusted=e.isTrusted});
if(location.search.includes('blink')){const k=document.createElement('div');k.style.cssText='position:fixed;right:40px;bottom:40px;width:2px;height:18px;background:#000';document.body.appendChild(k);setInterval(()=>k.style.visibility=k.style.visibility?'':'hidden',300)}
if(location.search.includes('video')||location.search.includes('spin')){const v=location.search.includes('video'),[w,h]=v?[256,192]:[24,24],c=document.createElement('canvas');c.width=w;c.height=h;c.style.cssText=`position:fixed;right:40px;bottom:40px;width:${w}px;height:${h}px`;document.body.appendChild(c);const g=c.getContext('2d');let n=0;const f=()=>{n++;if(v){for(let y=0;y<h;y+=16)for(let x=0;x<w;x+=16){g.fillStyle=`rgb(${(x*7+n*13)&255},${(y*5+n*29)&255},${(x+y+n*41)&255})`;g.fillRect(x,y,16,16)}}else{g.fillStyle=`hsl(${n*12%360},80%,50%)`;g.fillRect(0,0,w,h)}requestAnimationFrame(f)};f()}
</script>"#;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A one-page HTTP server on loopback.
fn serve_page() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = write!(s, "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{PAGE}", PAGE.len());
        }
    });
    port
}

fn kill_profile(udd: &Path) {
    let needle = format!("--user-data-dir={}", udd.display());
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(cmd) = std::fs::read(entry.path().join("cmdline")) else { continue };
        if String::from_utf8_lossy(&cmd).contains(&needle)
            && let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>()
        {
            let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
    }
}

/// CPU seconds by thread of this process: thread id → (name, seconds).
fn threads_cpu() -> std::collections::HashMap<u32, (String, f64)> {
    let mut out = std::collections::HashMap::new();
    for e in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        let Some((head, rest)) = stat.rsplit_once(") ") else { continue };
        let name = head.split_once(" (").map_or("", |(_, n)| n).to_owned();
        let f: Vec<&str> = rest.split_whitespace().collect();
        let ticks: f64 = f[11].parse::<f64>().unwrap_or(0.) + f[12].parse::<f64>().unwrap_or(0.);
        let Ok(tid) = e.file_name().to_string_lossy().parse() else { continue };
        out.insert(tid, (name, ticks / 100.));
    }
    out
}

/// Bytes written so far by the `hirdd` serving `work` (its socket is there).
fn hirdd_written(work: &Path) -> Option<u64> {
    let sock = work.join("d.sock").display().to_string();
    for e in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(env) = std::fs::read(e.path().join("environ")) else { continue };
        let Ok(cmd) = std::fs::read_to_string(e.path().join("cmdline")) else { continue };
        if !cmd.contains("hirdd") || !env.split(|b| *b == 0).any(|v| v == format!("HIRD_SOCKET={sock}").as_bytes()) { continue }
        let io = std::fs::read_to_string(e.path().join("io")).ok()?;
        return io.lines().find_map(|l| l.strip_prefix("wchar: ")).and_then(|v| v.trim().parse().ok());
    }
    None
}

struct Viewer {
    link: HubClient,
    next: i64,
}

impl Viewer {
    fn send(&mut self, method: &str, target: &Value, params: Value) {
        self.next += 1;
        let _ = self.link.send(Message::Request {
            id: RpcId::Number(1_000_000 + self.next),
            method: attach::names::REQUEST.into(),
            params: json!({ "target": target, "method": method, "params": params }),
        });
    }
}

#[test]
#[ignore = "wall-clock measurement with a real browser"]
fn cast_latency_through_the_real_hub() {
    let Some(browser) = std::env::var_os("HIRD_TEST_BROWSER") else {
        eprintln!("SKIPPED: set HIRD_TEST_BROWSER to an Edge or Chromium executable");
        return;
    };
    let bundle = LocalConfig::default_bundle(&root());
    assert!(bundle.is_file(), "build the daemon first (daemon/dist/hirdd.mjs)");
    let link_kind = std::env::var("HIRD_CAST_LINK").unwrap_or_else(|_| "lan".into());
    let phone = std::env::var("HIRD_CAST_VIEWPORT").is_ok_and(|v| v == "phone");
    let pictures = std::env::var("HIRD_CAST_PICTURES").is_ok_and(|v| v == "1");
    // `HIRD_CAST_BLINK`: `1`, a caret-sized mark blinking every 300 ms in a corner; `video`, a
    // 256×192 area changing every frame; `spin`, a 24×24 one. The rest of a still page must
    // still become exact (decision `cast-slow-link`).
    let anim = std::env::var("HIRD_CAST_BLINK").ok().filter(|v| matches!(v.as_str(), "1" | "video" | "spin"));
    let blink = anim.is_some();
    // `HIRD_CAST_PACED=0` takes the pictures without fragment credits, to compare.
    let paced = !std::env::var("HIRD_CAST_PACED").is_ok_and(|v| v == "0");
    let draw_ms: u64 = std::env::var("HIRD_CAST_DRAW_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
    let out = PathBuf::from(std::env::var("HIRD_CAST_OUT").unwrap_or_else(|_| "/tmp/hird-cast-latency".into()));
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();

    let home = Home::new();
    let work = home.dir.path();
    let daemon_home = work.join("target-home");
    let udd = work.join("profile");
    let ext = work.join("extension");
    std::fs::create_dir_all(&daemon_home).unwrap();
    // The extension as the release builds it.
    let built = std::process::Command::new("node")
        .current_dir(root())
        .args(["-e", &format!(
            "import('./scripts/build-extension.mjs').then(b => {{ const fs = require('fs'), path = require('path'); for (const [n, d] of b.extensionFiles().entries) {{ const p = path.join({:?}, n); fs.mkdirSync(path.dirname(p), {{ recursive: true }}); fs.writeFileSync(p, d); }} }})",
            ext.display().to_string()
        )])
        .status()
        .unwrap();
    assert!(built.success(), "the extension did not build");
    let extra = std::env::var("HIRD_CAST_ARGS").unwrap_or_else(|_| "--headless=new".into());
    let mut args: Vec<String> = vec![
        "--no-first-run".into(), "--no-default-browser-check".into(),
        format!("--user-data-dir={}", udd.display()), format!("--load-extension={}", ext.display()),
    ];
    args.extend(extra.split_whitespace().map(str::to_owned));
    let browsers = json!([{ "id": "edge", "name": "Test browser", "userDataDir": udd, "executable": browser.to_string_lossy(), "args": args }]);
    let local = LocalConfig { runtime: "node".into(), bundle, env: vec![], inherit_stderr: false, build: None, install_files: vec![] }
        .with_env("HIRD_FAKE_PROVIDER", "1")
        .with_env("HIRD_CODEX_PROVIDER", "0")
        .with_env("HIRD_CLAUDE_PROVIDER", "0")
        .with_env("HIRD_AGY_PROVIDER", "0")
        .with_env("HIRD_HOME", daemon_home.join(".hird"))
        .with_env("HIRD_SOCKET", work.join("d.sock"))
        .with_env("HIRD_IDLE_TIMEOUT_MS", "3000")
        .with_env("HOME", &daemon_home)
        .with_env("HIRDD_TARGET_BROWSERS", browsers.to_string());
    // `HIRDD_CAST_WINDOW` compares picture windows; unset, hirdd uses its own.
    let local = match std::env::var("HIRDD_CAST_WINDOW") { Ok(w) => local.with_env("HIRDD_CAST_WINDOW", w), Err(_) => local };
    let mut config = HubConfig::new(BUILD, home.paths(), Arc::new(DefaultConnectors { local, wsl: Default::default() }));
    config.seed_local_target = false;
    config.handle_signals = false;
    let hub = home.start_with(config);
    let setup = hub.client();
    let target = setup.add_target("local").id;
    setup.wait_status(&target, ConnectionStatus::Connected);
    let t = json!(target);

    // Pair a profile through the test hook, open it, give a thread its browser, open the page.
    let code = setup.routed(&target, names::TARGET_BROWSER_PAIR, json!({ "opId": "pair-1" })).expect("pair")["code"].as_str().unwrap().to_owned();
    std::fs::write(ext.join("test-pairing.json"), json!({ "code": code }).to_string()).unwrap();
    setup.routed(&target, names::TARGET_BROWSER_OPEN, json!({ "opId": "open-1", "browser": "edge", "profileDir": "Default" })).expect("open");
    let mut pairing = String::new();
    wait_until("the profile to pair", || {
        let l = setup.routed(&target, names::TARGET_BROWSER_LIST, json!({})).unwrap_or_default();
        let found = l["browsers"].as_array().into_iter().flatten().flat_map(|b| b["profiles"].as_array().cloned().unwrap_or_default())
            .find(|p| p["connected"] == true && p["pairing"].is_object());
        if let Some(p) = found { pairing = p["pairing"]["id"].as_str().unwrap().to_owned(); }
        !pairing.is_empty()
    });
    let thread = "latency-thread";
    setup.routed(&target, names::TARGET_BROWSER_USE, json!({ "opId": "use-1", "threadId": thread, "pairing": pairing })).expect("use");
    let port = serve_page();
    let opened = setup.routed(&target, names::TARGET_BROWSER_TAB, json!({ "opId": "tab-1", "threadId": thread,
        "action": { "kind": "open", "url": format!("http://127.0.0.1:{port}/{}", match anim.as_deref() { Some("1") => "?blink", Some("video") => "?video", Some("spin") => "?spin", _ => "" }) } })).expect("tab");
    let tab = opened["tabs"][0]["tab"].as_str().unwrap().to_owned();
    std::thread::sleep(Duration::from_secs(2));

    // The viewer, on the chosen link.
    let _proxy;
    let link = if link_kind == "mobile" || link_kind == "wan" {
        let l = link::Link::start(hub.socket.clone(), if link_kind == "wan" { link::Shape::wan() } else { link::Shape::mobile() });
        let c = HubClient::connect_tcp(l.address.parse().unwrap(), || {}).unwrap();
        _proxy = Some(l);
        c
    } else {
        _proxy = None;
        HubClient::connect(&hub.socket).unwrap()
    };
    link.request_blocking(attach::names::HELLO, json!({ "build": BUILD }), Duration::from_secs(30)).expect("hello");
    let mut v = Viewer { link, next: 0 };
    let phonepx = std::env::var("HIRD_CAST_VIEWPORT").is_ok_and(|v| v == "phonepx");
    let viewport = if phonepx {
        // The phone as Android casts now: the pane's own pixels at scale 1 (P748).
        json!({ "width": 1080, "height": 1700, "scale": 1.0, "mobile": true, "touch": false })
    } else if phone {
        json!({ "width": 412, "height": 860, "scale": 3.0, "mobile": true, "touch": false })
    } else {
        json!({ "width": 1280, "height": 800, "scale": 1.0, "mobile": false, "touch": false })
    };
    let origin = Instant::now();
    let ms = |at: Instant| at.duration_since(origin).as_secs_f64() * 1000.;
    v.send(names::TARGET_BROWSER_CAST, &t, json!({ "cast": "lat-1", "threadId": thread, "tab": tab, "viewport": viewport }));

    let mut frames = Vec::new();
    let mut sends = Vec::new();
    let mut acks: Vec<(Instant, u64)> = Vec::new();
    // Control traffic beside the pictures: a hub/ping every 100 ms during the motion.
    let pings: std::cell::RefCell<std::collections::HashMap<i64, Instant>> = Default::default();
    let rtts: std::cell::RefCell<Vec<f64>> = Default::default();
    // The picture path: its stream, the pieces of the picture coming in, the decoded screen.
    let stream: std::cell::Cell<Option<hird_protocol::StreamId>> = Default::default();
    let tiles: std::cell::RefCell<(Vec<u8>, hird_desktop_codec::Decoder, Vec<u8>, (u16, u16))> = Default::default();
    let take = |v: &mut Viewer, frames: &mut Vec<Value>, acks: &mut Vec<(Instant, u64)>, keep: bool| {
        while let Some(m) = v.link.try_recv() {
            if let Message::Response { id: RpcId::Number(n), .. } = &m
                && let Some(at) = pings.borrow_mut().remove(n)
            {
                rtts.borrow_mut().push(at.elapsed().as_secs_f64() * 1000.);
                continue;
            }
            if let Message::Response { id: RpcId::Number(3_000_000), result, .. } = &m {
                let s: hird_protocol::StreamId = serde_json::from_value(result["stream"].clone()).expect("a picture stream");
                if paced { v.link.pace_stream(s, true); }
                stream.set(Some(s));
                continue;
            }
            let Message::Notification { method, params } = m else { continue };
            if method != attach::names::NOTIFICATION || params["method"] != names::TARGET_BROWSER_FRAME { continue }
            let p = &params["params"];
            let now = Instant::now();
            let seq = p["seq"].as_u64().unwrap();
            let data = p["data"].as_str().unwrap_or_default();
            if keep {
                let jpeg = base64::engine::general_purpose::STANDARD.decode(data).unwrap_or_default();
                std::fs::write(out.join(format!("{:05}.jpg", frames.len() + 1)), &jpeg).unwrap();
                frames.push(json!({ "seq": seq, "arrive": ms(now), "bytes": data.len(), "w": p["width"], "h": p["height"] }));
            }
            acks.push((now + Duration::from_millis(draw_ms), seq));
        }
        while let Some((s, bytes)) = v.link.try_recv_data() {
            if Some(s) != stream.get() || bytes.is_empty() { continue }
            let mut g = tiles.borrow_mut();
            let (payload, decoder, screen, size) = &mut *g;
            payload.extend_from_slice(&bytes[1..]);
            if bytes[0] != attach::DesktopFrame::TILES_END { continue }
            let now = Instant::now();
            let len = payload.len();
            let patch = decoder.decode(payload).expect("a desktop picture");
            payload.clear();
            if (patch.width, patch.height) != *size {
                *size = (patch.width, patch.height);
                *screen = vec![0; usize::from(patch.width) * usize::from(patch.height) * 4];
            }
            let (w, a) = (usize::from(patch.width), patch.area);
            let aw = usize::from(a.right - a.left) * 4;
            for (row, y) in (a.top..a.bottom).enumerate() {
                let at = (usize::from(y) * w + usize::from(a.left)) * 4;
                screen[at..at + aw].copy_from_slice(&patch.rgba[row * aw..(row + 1) * aw]);
            }
            if keep {
                // The marker's colour, read where analyze.py reads it in a JPEG; a picture now and then for the eye.
                let m = (20. * f64::from(patch.width) / viewport["width"].as_f64().unwrap()) as usize;
                let px = (m * w + m) * 4;
                if frames.len() % 60 == 0 {
                    let img = image::RgbaImage::from_raw(u32::from(patch.width), u32::from(patch.height), screen.clone()).unwrap();
                    img.save(out.join(format!("{:05}.png", frames.len() + 1))).unwrap();
                }
                // Every tile as the hub's screen holds it (none left from a JPEG), but those of an
                // area that keeps changing (in the bottom right corner, 40 px in, up to 256×192).
                let (vw, vh) = (usize::from(patch.width), usize::from(patch.height));
                let moving = hird_desktop_codec::Rect {
                    left: u16::try_from(vw.saturating_sub(40 + 256)).unwrap_or(0),
                    top: u16::try_from(vh.saturating_sub(40 + 192)).unwrap_or(0),
                    right: u16::try_from(vw).unwrap_or(u16::MAX),
                    bottom: u16::try_from(vh).unwrap_or(u16::MAX),
                };
                let exact = if blink { decoder.approximate_outside(moving) == 0 } else { decoder.approximate() == 0 };
                // The marker as the page draws it (one flat colour, pure white beside it): only a
                // lossless picture of the page shows it so (decision `cast-lossless-at-rest`).
                let flat = {
                    let px = |x: usize, y: usize| screen[(y * w + x) * 4..(y * w + x) * 4 + 3].to_vec();
                    let c = px(m, m);
                    (0..m * 2).all(|y| (0..m * 2).all(|x| px(x, y) == c)) && px(m * 3 + 2, m) == [255, 255, 255]
                };
                frames.push(json!({ "seq": 0, "arrive": ms(now), "bytes": len, "w": patch.width, "h": patch.height, "exact": exact, "flat": flat,
                    "area": [a.left, a.top, a.right, a.bottom], "rgb": [screen[px], screen[px + 1], screen[px + 2]] }));
            }
            acks.push((now + Duration::from_millis(draw_ms), u64::MAX));
        }
        let now = Instant::now();
        while let Some(&(at, seq)) = acks.first() {
            if at > now { break }
            acks.remove(0);
            if seq == u64::MAX {
                let _ = v.link.send(Message::Request { id: v.link.next_id(), method: attach::names::DESKTOP_FRAME_ACK.into(),
                    params: json!({ "stream": stream.get() }) });
            } else {
                v.send(names::TARGET_BROWSER_FRAME_ACK, &t, json!({ "cast": "lat-1", "seq": seq }));
            }
        }
    };
    // Warm up: let the first pictures come and go.
    let warm = Instant::now();
    let mut asked = !pictures;
    while warm.elapsed() < Duration::from_secs(3) {
        if !asked && warm.elapsed() > Duration::from_millis(800) {
            asked = true;
            let _ = v.link.send(Message::Request { id: RpcId::Number(3_000_000), method: attach::names::TARGET_BROWSER_PICTURES.into(),
                params: json!({ "target": target, "cast": "lat-1", "pacedPictures": paced }) });
        }
        take(&mut v, &mut frames, &mut acks, false);
        std::thread::sleep(Duration::from_millis(1));
    }
    let cpu0 = threads_cpu();
    let wchar0 = hirdd_written(work);
    let motion = Instant::now();
    // 250 moves, 16 ms apart, one per message (as a client sends once per pass).
    let x = |i: usize| 20 + (i % 250) as u32 * 4;
    let mut next_move = Instant::now();
    let mut i = 0;
    while i < 250 {
        take(&mut v, &mut frames, &mut acks, true);
        if Instant::now() >= next_move {
            let at = Instant::now();
            sends.push(json!({ "i": i, "t": ms(at), "x": x(i) }));
            v.send(names::TARGET_BROWSER_INPUT, &t, json!({ "cast": "lat-1", "samples": [{ "kind": "mouse",
                "mouse": { "t": ms(at), "kind": "move", "x": x(i), "y": 300, "buttons": 0, "clickCount": 0, "deltaX": 0, "deltaY": 0, "modifiers": 0 } }] }));
            if i % 6 == 0 {
                let id = 2_000_000 + i as i64;
                pings.borrow_mut().insert(id, Instant::now());
                let _ = v.link.send(Message::Request { id: RpcId::Number(id), method: attach::names::PING.into(), params: json!({}) });
            }
            i += 1;
            next_move += Duration::from_millis(16);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let tail = Instant::now();
    while tail.elapsed() < Duration::from_secs(4) {
        take(&mut v, &mut frames, &mut acks, true);
        std::thread::sleep(Duration::from_millis(1));
    }
    // CPU by thread over the motion and its tail (the hub runs in this process), and what hirdd
    // wrote (its pictures to the hub, mostly).
    let secs = motion.elapsed().as_secs_f64();
    let cpu1 = threads_cpu();
    let mut used: std::collections::BTreeMap<String, f64> = Default::default();
    for (tid, (name, t)) in &cpu1 {
        let before = cpu0.get(tid).map_or(0., |(_, b)| *b);
        *used.entry(name.clone()).or_default() += t - before;
    }
    let total: f64 = used.values().sum();
    eprintln!("cpu over {secs:.1} s: whole process {:.0}% of a core", total / secs * 100.);
    for (name, t) in used.iter().filter(|(_, t)| **t > 0.01) {
        eprintln!("  {name:>16}: {:.0}% ({:.2} s)", t / secs * 100., t);
    }
    if let (Some(a), Some(b)) = (wchar0, hirdd_written(work)) {
        eprintln!("hirdd wrote {:.1} KB/s", (b - a) as f64 / secs / 1024.);
    }
    let mut r = rtts.borrow().clone();
    r.sort_by(|a, b| a.total_cmp(b));
    let q = |f: f64| r.get(((r.len() as f64 * f) as usize).min(r.len().saturating_sub(1))).copied().unwrap_or(f64::NAN);
    eprintln!("control ping during the cast: p50 {:.0} ms, p95 {:.0} ms, n {}", q(0.5), q(0.95), r.len());
    std::fs::write(out.join("frames.json"), json!({
        "sends": sends, "frames": frames, "viewport": viewport, "link": link_kind, "state": if pictures { "tiles" } else { "hub" },
    }).to_string()).unwrap();
    eprintln!("frames {} → {}", frames.len(), out.display());
    if pictures && let Some(last) = sends.last().and_then(|s| s["t"].as_f64()) {
        let settled = frames.iter().find(|f| f["arrive"].as_f64().unwrap_or(0.) > last && f["exact"] == true);
        match settled {
            Some(f) => eprintln!("screen exact {:.0} ms after the last move", f["arrive"].as_f64().unwrap() - last),
            None => eprintln!("screen never exact after the last move"),
        }
        let flat = frames.iter().find(|f| f["arrive"].as_f64().unwrap_or(0.) > last && f["flat"] == true);
        match flat {
            Some(f) => eprintln!("page lossless {:.0} ms after the last move ({} bytes after it)", f["arrive"].as_f64().unwrap() - last,
                frames.iter().filter(|g| g["arrive"].as_f64().unwrap_or(0.) > last).map(|g| g["bytes"].as_u64().unwrap_or(0)).sum::<u64>()),
            None => eprintln!("page never lossless after the last move"),
        }
    }
    v.send(names::TARGET_BROWSER_UNCAST, &t, json!({ "cast": "lat-1" }));
    drop(v);
    drop(setup);
    hub.shutdown();
    kill_profile(&udd);
}

/// A private hub for a phone (an emulator) to attach to over this machine's Tailscale address, on
/// port `HIRD_PHONE_PORT` (default 47390, beside a live hub's 47380), with the same real chain:
/// a headed browser (on `DISPLAY`) with the extension → the real `hirdd` → this hub. A fake-agent
/// thread "Cast check" uses the paired profile and has the marker page open. It runs for
/// `HIRD_PHONE_MINUTES` (default 30) and prints the thread and tab, then stops everything.
#[test]
#[ignore = "a hub for a manual phone check"]
fn private_hub_for_a_phone() {
    let Some(browser) = std::env::var_os("HIRD_TEST_BROWSER") else {
        eprintln!("SKIPPED: set HIRD_TEST_BROWSER");
        return;
    };
    let build = std::env::var("HIRD_PHONE_BUILD").unwrap_or_else(|_| "0.1.0+9999".into());
    let port: u16 = std::env::var("HIRD_PHONE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(47390);
    let minutes: u64 = std::env::var("HIRD_PHONE_MINUTES").ok().and_then(|p| p.parse().ok()).unwrap_or(30);
    let bundle = LocalConfig::default_bundle(&root());
    let home = Home::new();
    let work = home.dir.path();
    let daemon_home = work.join("target-home");
    let udd = work.join("profile");
    let ext = work.join("extension");
    std::fs::create_dir_all(&daemon_home).unwrap();
    let built = std::process::Command::new("node").current_dir(root())
        .args(["-e", &format!(
            "import('./scripts/build-extension.mjs').then(b => {{ const fs = require('fs'), path = require('path'); for (const [n, d] of b.extensionFiles().entries) {{ const p = path.join({:?}, n); fs.mkdirSync(path.dirname(p), {{ recursive: true }}); fs.writeFileSync(p, d); }} }})",
            ext.display().to_string())]).status().unwrap();
    assert!(built.success());
    let mut args: Vec<String> = vec!["--no-first-run".into(), "--no-default-browser-check".into(),
        format!("--user-data-dir={}", udd.display()), format!("--load-extension={}", ext.display()),
        "--window-size=1000,700".into(), "--window-position=0,0".into()];
    args.extend(std::env::var("HIRD_CAST_ARGS").unwrap_or_default().split_whitespace().map(str::to_owned));
    let browsers = json!([{ "id": "edge", "name": "Test browser", "userDataDir": udd, "executable": browser.to_string_lossy(), "args": args }]);
    let mut local = LocalConfig { runtime: "node".into(), bundle, env: vec![], inherit_stderr: false, build: None, install_files: vec![] }
        .with_env("HIRD_FAKE_PROVIDER", "1").with_env("HIRD_CODEX_PROVIDER", "0").with_env("HIRD_CLAUDE_PROVIDER", "0").with_env("HIRD_AGY_PROVIDER", "0")
        .with_env("HIRD_HOME", daemon_home.join(".hird")).with_env("HIRD_SOCKET", work.join("d.sock"))
        .with_env("HIRD_IDLE_TIMEOUT_MS", "3000").with_env("HOME", &daemon_home)
        .with_env("HIRDD_TARGET_BROWSERS", browsers.to_string());
    for k in ["DISPLAY", "LD_LIBRARY_PATH", "PATH", "HIRDD_CAST_WINDOW"] {
        if let Ok(v) = std::env::var(k) { local = local.with_env(k, v); }
    }
    let mut config = HubConfig::new(&build, home.paths(), Arc::new(DefaultConnectors { local, wsl: Default::default() }));
    config.seed_local_target = false;
    config.handle_signals = false;
    config.tailscale_port = port;
    let hub = home.start_with(config);
    let link = HubClient::connect(&hub.socket).unwrap();
    link.request_blocking(attach::names::HELLO, json!({ "build": build }), Duration::from_secs(30)).expect("hello");
    let setup = support::Client { link };
    setup.call("hub/settings/update", json!({ "tailscaleAttach": true })).expect("allow attaching over Tailscale");
    let target = setup.add_target("local").id;
    setup.wait_status(&target, ConnectionStatus::Connected);
    let code = setup.routed(&target, names::TARGET_BROWSER_PAIR, json!({ "opId": "pair-1" })).expect("pair")["code"].as_str().unwrap().to_owned();
    std::fs::write(ext.join("test-pairing.json"), json!({ "code": code }).to_string()).unwrap();
    setup.routed(&target, names::TARGET_BROWSER_OPEN, json!({ "opId": "open-1", "browser": "edge", "profileDir": "Default" })).expect("open");
    let mut pairing = String::new();
    wait_until("the profile to pair", || {
        let l = setup.routed(&target, names::TARGET_BROWSER_LIST, json!({})).unwrap_or_default();
        let found = l["browsers"].as_array().into_iter().flatten().flat_map(|b| b["profiles"].as_array().cloned().unwrap_or_default())
            .find(|p| p["connected"] == true && p["pairing"].is_object());
        if let Some(p) = found { pairing = p["pairing"]["id"].as_str().unwrap().to_owned(); }
        !pairing.is_empty()
    });
    let providers = setup.routed(&target, "provider/list", json!({})).expect("provider/list");
    let instance = providers["providers"][0]["instance"].as_str().unwrap().to_owned();
    let started = setup.routed(&target, "thread/start", json!({ "opId": "t-1", "instance": instance,
        "cwd": daemon_home.display().to_string(), "input": [{ "type": "text", "text": "Cast check" }] })).expect("thread/start");
    let thread = started["threadId"].as_str().unwrap().to_owned();
    setup.routed(&target, names::TARGET_BROWSER_USE, json!({ "opId": "use-1", "threadId": thread, "pairing": pairing })).expect("use");
    let page = serve_page();
    let opened = setup.routed(&target, names::TARGET_BROWSER_TAB, json!({ "opId": "tab-1", "threadId": thread,
        "action": { "kind": "open", "url": format!("http://127.0.0.1:{page}/") } })).expect("tab");
    // `HIRD_PHONE_LINK=wan|mobile`: also a shaped link to this hub, for a window on this machine
    // (`hird --hub <address>`), to try a remote desktop or a cast over such a link.
    let _shaped = std::env::var("HIRD_PHONE_LINK").ok().map(|kind| {
        let l = link::Link::start(hub.socket.clone(), if kind == "wan" { link::Shape::wan() } else { link::Shape::mobile() });
        eprintln!("SHAPED {kind} link to the hub at {}", l.address);
        l
    });
    eprintln!("READY hub build {build} on Tailscale port {port}; thread {thread}; tab {}", opened["tabs"][0]["tab"]);
    std::fs::write(work.join("ready"), "1").ok();
    if let Ok(f) = std::env::var("HIRD_PHONE_READY") { std::fs::write(f, format!("{thread}\n")).ok(); }
    let end = Instant::now() + Duration::from_secs(minutes * 60);
    let stop = std::env::var("HIRD_PHONE_STOP").ok();
    while Instant::now() < end && !stop.as_ref().is_some_and(|f| Path::new(f).exists()) {
        std::thread::sleep(Duration::from_secs(1));
    }
    drop(setup);
    hub.shutdown();
    kill_profile(&udd);
}
