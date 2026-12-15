//! Connects a [`hird_rdp::Session`] to an RDP server over a plain socket and reports what
//! happens: for trying the client by hand, outside the app.
//!
//! ```text
//! HIRD_RDP_PASSWORD=… cargo run -p hird-rdp --example connect -- password <host:port> <user> [seconds]
//! cargo run -p hird-rdp --example connect -- screen <host:port> - [seconds]
//! cargo run -p hird-rdp --example connect -- entra <host:port> <computer-name> <redirect-uri> <dir> [seconds]
//! ```
//!
//! `HIRD_RDP_PIN` is the certificate SHA-256 to require; `HIRD_RDP_RESIZE=<w>x<h>` asks for that
//! size once the server's Display Control channel is up and reports how long the first frame at
//! the new size took; `HIRD_RDP_PNG` saves the last screen there. `HIRD_RDP_SCRIPT` runs input
//! once connected, `;`-separated: `click:<x>,<y>`, `wait:<ms>`, `type:<ascii>` (US layout),
//! `tap:<x>,<y>`, `swipe:<x1>,<y1>,<x2>,<y2>,<ms>` (real touch only),
//! `enter`, `type-env:<VAR>` (types that variable's value, so a password stays out of argv).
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

fn entra(host: &str, dir: &Path) -> hird_rdp::Method {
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
    hird_rdp::Method::Entra(Box::new(EntraLogin { access_token, resource, aad_nonce, key }))
}

fn save_png(path: &Path, w: u16, h: u16, rgba: &[u8]) {
    let file = std::fs::File::create(path).expect("png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), u32::from(w), u32::from(h));
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut wr| wr.write_image_data(rgba)).expect("png");
}

/// Set-1 scancode and shift for a US-layout ASCII character.
fn scancode(c: char) -> Option<(u16, bool)> {
    const ROW1: &str = "1234567890-=";
    const ROW1S: &str = "!@#$%^&*()_+";
    const Q: &str = "qwertyuiop";
    const A: &str = "asdfghjkl";
    const Z: &str = "zxcvbnm";
    let lower = c.to_ascii_lowercase();
    let shift = c.is_ascii_uppercase();
    if let Some(i) = ROW1.find(c) {
        return Some((0x02 + u16::try_from(i).ok()?, false));
    }
    if let Some(i) = ROW1S.find(c) {
        return Some((0x02 + u16::try_from(i).ok()?, true));
    }
    if let Some(i) = Q.find(lower) {
        return Some((0x10 + u16::try_from(i).ok()?, shift));
    }
    if let Some(i) = A.find(lower) {
        return Some((0x1E + u16::try_from(i).ok()?, shift));
    }
    if let Some(i) = Z.find(lower) {
        return Some((0x2C + u16::try_from(i).ok()?, shift));
    }
    None
}

/// The script's input, each batch with the pause before it.
fn parse_script(script: &str) -> std::collections::VecDeque<(Duration, Vec<hird_rdp::Input>)> {
    use hird_rdp::{Input, TouchContact, TouchPhase};
    let finger = |x, y, phase| vec![Input::Touch { contacts: vec![TouchContact { id: 0, x, y, phase }] }];
    let key = |code: u16, down: bool| Input::Key { scancode: code, down };
    let mut out = std::collections::VecDeque::new();
    let mut pause = Duration::ZERO;
    let typed = |text: &str, out: &mut std::collections::VecDeque<(Duration, Vec<Input>)>, pause: &mut Duration| {
        for c in text.chars() {
            let Some((code, shift)) = scancode(c) else { continue };
            let mut batch = Vec::new();
            if shift {
                batch.push(key(0x2A, true));
            }
            batch.extend([key(code, true), key(code, false)]);
            if shift {
                batch.push(key(0x2A, false));
            }
            out.push_back((std::mem::replace(pause, Duration::from_millis(30)), batch));
        }
    };
    for step in script.split(';') {
        let (verb, arg) = step.split_once(':').unwrap_or((step, ""));
        match verb {
            "click" => {
                let (x, y) = arg.split_once(',').expect("click:x,y");
                let (x, y) = (x.parse().expect("x"), y.parse().expect("y"));
                let batch = vec![Input::Move { x, y }, Input::Button { button: hird_rdp::Button::Left, down: true }, Input::Button { button: hird_rdp::Button::Left, down: false }];
                out.push_back((std::mem::take(&mut pause), batch));
            }
            "tap" => {
                let (x, y) = arg.split_once(',').expect("tap:x,y");
                let (x, y) = (x.parse().expect("x"), y.parse().expect("y"));
                out.push_back((std::mem::take(&mut pause), finger(x, y, TouchPhase::Started)));
                out.push_back((Duration::from_millis(60), finger(x, y, TouchPhase::Ended)));
            }
            "swipe" => {
                let [x1, y1, x2, y2, ms]: [u16; 5] = arg.split(',').map(|n| n.parse().expect("number")).collect::<Vec<_>>().try_into().expect("swipe:x1,y1,x2,y2,ms");
                let steps = u32::from(ms.div_ceil(16).max(1));
                let interval = Duration::from_millis(u64::from(ms)) / steps;
                out.push_back((std::mem::take(&mut pause), finger(x1, y1, TouchPhase::Started)));
                for i in 1..=steps {
                    let lerp = |a: u16, b: u16| u16::try_from((u32::from(a) * (steps - i) + u32::from(b) * i) / steps).expect("coordinate");
                    out.push_back((interval, finger(lerp(x1, x2), lerp(y1, y2), TouchPhase::Moved)));
                }
                // RDPEI lifts at the last engaged position, so move all the way first.
                out.push_back((Duration::ZERO, finger(x2, y2, TouchPhase::Ended)));
            }
            "wait" => pause += Duration::from_millis(arg.parse().expect("ms")),
            "type" => typed(arg, &mut out, &mut pause),
            "type-env" => typed(&std::env::var(arg).unwrap_or_default(), &mut out, &mut pause),
            "enter" => out.push_back((std::mem::take(&mut pause), vec![key(0x1C, true), key(0x1C, false)])),
            other => eprintln!("unknown step {other}"),
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: connect password <host:port> <user> [seconds] | connect screen <host:port> - [seconds] | connect entra <host:port> <computer-name> <redirect-uri> <dir> [seconds]";
    let (Some(mode), Some(addr), Some(who)) = (args.first(), args.get(1), args.get(2)) else {
        eprintln!("{usage}");
        std::process::exit(2);
    };
    let (method, seconds) = match mode.as_str() {
        "password" => {
            let password = std::env::var("HIRD_RDP_PASSWORD").unwrap_or_default();
            (hird_rdp::Method::Password(hird_rdp::Credentials { username: who.clone(), password }), args.get(3))
        }
        "screen" => (hird_rdp::Method::RemoteScreen, args.get(3)),
        "entra" => {
            let dir = PathBuf::from(args.get(4).expect(usage));
            (entra(who, &dir), args.get(5))
        }
        _ => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    };
    let seconds: u64 = seconds.and_then(|s| s.parse().ok()).unwrap_or(15);
    let resize: Option<(u16, u16)> = std::env::var("HIRD_RDP_RESIZE").ok().and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    });
    let host = addr.rsplit_once(':').map_or(addr.as_str(), |(h, _)| h).to_owned();
    let socket = TcpStream::connect(addr).expect("connect");
    let mut reader = socket.try_clone().expect("clone");
    let mut writer = socket;
    let options = hird_rdp::Options { server_name: host, width: 1280, height: 800, client_name: "hird-example".into(), time_zone: None, certificate: std::env::var("HIRD_RDP_PIN").ok(), scale: std::env::var("HIRD_RDP_SCALE").ok().and_then(|s| s.parse().ok()) };
    let mut session = hird_rdp::Session::start(options, method, Arc::new(|| {}));
    let mut script = std::env::var("HIRD_RDP_SCRIPT").map(|s| parse_script(&s)).unwrap_or_default();
    let mut next_at: Option<Instant> = None;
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
    let mut asked: Option<Instant> = None;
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
        if let Some(dirty) = session.with_screen(|s| s.take_dirty()) {
            frames += 1;
            if let (Some(at), Some((w, h))) = (asked, resize) {
                let size = session.with_screen(|s| (s.width, s.height));
                if size.0 == w && size.1 == h && dirty.right > 0 {
                    println!("{:>6} ms  first frame at {w}x{h}, {} ms after the request", started.elapsed().as_millis(), at.elapsed().as_millis());
                    asked = None;
                }
            }
        }
        let status = session.status();
        if status != last {
            println!("{:>6} ms  {status:?}", started.elapsed().as_millis());
            if let (hird_rdp::Status::Connected { resizable: true, .. }, Some((w, h)), None) = (&status, resize, asked)
                && !matches!(last, hird_rdp::Status::Connected { resizable: true, .. })
            {
                session.resize(w, h);
                asked = Some(Instant::now());
                println!("{:>6} ms  asked for {w}x{h}", started.elapsed().as_millis());
            }
            last = status.clone();
        }
        session.take_consumed();
        if matches!(status, hird_rdp::Status::Connected { .. }) && started.elapsed() > Duration::from_secs(3) && !script.is_empty() {
            let at = *next_at.get_or_insert_with(|| Instant::now() + script[0].0);
            if Instant::now() >= at {
                let (_, batch) = script.pop_front().expect("step");
                for input in batch {
                    session.input(input);
                }
                println!("{:>6} ms  script step", started.elapsed().as_millis());
                // Advance from the scheduled time so polling delay does not accumulate across a swipe.
                next_at = script.front().map(|(pause, _)| at + *pause);
            }
        }
        if matches!(status, hird_rdp::Status::Closed(_)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("{frames} screen updates");
    if let Ok(path) = std::env::var("HIRD_RDP_PNG") {
        let (w, h, rgba) = session.with_screen(|s| (s.width, s.height, s.rgba.clone()));
        if w > 0 {
            let lit = rgba.as_chunks::<4>().0.iter().filter(|p| p[0] | p[1] | p[2] > 16).count();
            println!("screen {w}x{h}, {:.1}% of pixels lit", lit as f64 * 100.0 / f64::from(u32::from(w) * u32::from(h)));
            save_png(Path::new(&path), w, h, &rgba);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hird_rdp::{Input, TouchContact, TouchPhase};

    #[test]
    fn tap_and_swipe_only_enqueue_touch_and_arrive_before_lifting() {
        let script = parse_script("wait:120;tap:11,12;swipe:15,60,5,20,32");
        let frames: Vec<_> = script.into_iter().map(|(pause, batch)| {
            let [Input::Touch { contacts }] = batch.as_slice() else { panic!("expected one touch frame") };
            let [TouchContact { x, y, phase, .. }] = contacts.as_slice() else { panic!("expected one finger") };
            (pause.as_millis(), *x, *y, *phase)
        }).collect();
        assert_eq!(frames, [
            (120, 11, 12, TouchPhase::Started),
            (60, 11, 12, TouchPhase::Ended),
            (0, 15, 60, TouchPhase::Started),
            (16, 10, 40, TouchPhase::Moved),
            (16, 5, 20, TouchPhase::Moved),
            (0, 5, 20, TouchPhase::Ended),
        ]);
    }
}
