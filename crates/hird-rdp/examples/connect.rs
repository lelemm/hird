//! Connects a [`hird_rdp::Session`] to an RDP server over a plain socket and reports what
//! happens: for trying the client by hand, outside the app.
//!
//! ```text
//! HIRD_RDP_PASSWORD=… cargo run -p hird-rdp --example connect -- password <host:port> <user> [seconds]
//! cargo run -p hird-rdp --example connect -- entra <host:port> <computer-name> <redirect-uri> <dir> [seconds]
//! ```
//!
//! `entra` keeps the proof-of-possession key in this process and exchanges the rest through
//! files in `<dir>`, so the sign-in and the token requests can happen elsewhere (on the managed
//! machine itself): it writes `authorize-url`, waits for `redirect` (the URL the browser was sent
//! back to), writes `token-request` (a form body for the token endpoint), waits for `token.json`
//! and `nonce.json` (the authority's answers), then connects and writes `screen.png`.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hird_rdp::entra::{Authorization, EntraLogin, PopKey, resource_for_name};

fn wait_for(path: &Path) -> String {
    eprintln!("waiting for {}", path.display());
    loop {
        if let Ok(s) = std::fs::read_to_string(path)
            && !s.trim().is_empty()
        {
            return s.trim().to_owned();
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("write");
    eprintln!("wrote {}", path.display());
}

fn json_field(text: &str, field: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{field}: not JSON ({e}): {text}"));
    match v.get(field).and_then(|f| f.as_str()) {
        Some(s) => s.to_owned(),
        None => panic!("no {field} in the answer: {}", v.get("error_description").and_then(|d| d.as_str()).unwrap_or(text)),
    }
}

fn entra(host: &str, dir: &Path) -> hird_rdp::Auth {
    let resource = resource_for_name(host);
    let key = PopKey::generate().expect("key");
    let redirect = std::env::args().nth(4).unwrap_or_else(|| hird_rdp::entra::NATIVE_CLIENT_REDIRECT.to_owned());
    let auth = Authorization::begin(&resource, &redirect, None).expect("authorization");
    write(dir, "authorize-url", &auth.url);
    let back = url::Url::parse(&wait_for(&dir.join("redirect"))).expect("redirect url");
    let q: std::collections::HashMap<_, _> = back.query_pairs().into_owned().collect();
    if let Some(e) = q.get("error") {
        panic!("sign-in refused: {e}: {}", q.get("error_description").map_or("", String::as_str));
    }
    assert_eq!(q.get("state"), Some(&auth.state), "state does not match");
    let code = q.get("code").expect("no code in the redirect");
    write(dir, "token-request", &auth.token_form(code, &key));
    let token = wait_for(&dir.join("token.json"));
    let access_token = json_field(&token, "access_token");
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&token) {
        eprintln!("token: type {:?}, scope {:?}, expires_in {:?}", v.get("token_type"), v.get("scope"), v.get("expires_in"));
    }
    let aad_nonce = json_field(&wait_for(&dir.join("nonce.json")), "Nonce");
    hird_rdp::Auth::Entra(Box::new(EntraLogin { access_token, resource, aad_nonce, key }))
}

fn save_png(path: &Path, w: u16, h: u16, rgba: &[u8]) {
    let file = std::fs::File::create(path).expect("png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), u32::from(w), u32::from(h));
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut wr| wr.write_image_data(rgba)).expect("png");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: connect password <host:port> <user> [seconds] | connect entra <host:port> <computer-name> <redirect-uri> <dir> [seconds]";
    let (Some(mode), Some(addr), Some(who)) = (args.first(), args.get(1), args.get(2)) else {
        eprintln!("{usage}");
        std::process::exit(2);
    };
    let (auth, seconds, dir) = match mode.as_str() {
        "password" => {
            let password = std::env::var("HIRD_RDP_PASSWORD").unwrap_or_default();
            (hird_rdp::Auth::Password(hird_rdp::Credentials { username: who.clone(), password }), args.get(3), None)
        }
        "entra" => {
            let dir = PathBuf::from(args.get(4).expect(usage));
            (entra(who, &dir), args.get(5), Some(dir))
        }
        _ => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    };
    let seconds: u64 = seconds.and_then(|s| s.parse().ok()).unwrap_or(15);
    let host = addr.rsplit_once(':').map_or(addr.as_str(), |(h, _)| h).to_owned();
    let socket = TcpStream::connect(addr).expect("connect");
    let mut reader = socket.try_clone().expect("clone");
    let mut writer = socket;
    let options = hird_rdp::Options { server_name: host, width: 1280, height: 800, client_name: "hird-example".into() };
    let mut session = hird_rdp::Session::start(options, auth, Arc::new(|| {}));
    let (tx, rx) = std::sync::mpsc::channel::<Option<Vec<u8>>>();
    std::thread::spawn(move || {
        let mut buf = vec![0; 64 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(None);
                    return;
                }
                Ok(n) => {
                    let _ = tx.send(Some(buf[..n].to_vec()));
                }
            }
        }
    });
    let started = Instant::now();
    let mut frames = 0u64;
    let mut last = hird_rdp::Status::Connecting;
    while started.elapsed() < Duration::from_secs(seconds) {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Some(bytes) => session.feed(bytes),
                None => session.end_of_stream(),
            }
        }
        for chunk in session.take_outgoing() {
            writer.write_all(&chunk).expect("write");
        }
        session.take_consumed();
        if session.with_screen(|s| s.take_dirty()).is_some() {
            frames += 1;
        }
        let status = session.status();
        if status != last {
            println!("{:>6} ms  {status:?}", started.elapsed().as_millis());
            last = status.clone();
        }
        if matches!(status, hird_rdp::Status::Closed(_)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("{frames} screen updates");
    if let Some(dir) = dir {
        let (w, h, rgba) = session.with_screen(|s| (s.width, s.height, s.rgba.clone()));
        if w > 0 {
            let lit = rgba.as_chunks::<4>().0.iter().filter(|p| p[0] | p[1] | p[2] > 16).count();
            println!("screen {w}x{h}, {:.1}% of pixels lit", lit as f64 * 100.0 / f64::from(u32::from(w) * u32::from(h)));
            save_png(&dir.join("screen.png"), w, h, &rgba);
        }
    }
}
