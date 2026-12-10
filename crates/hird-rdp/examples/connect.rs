//! Connects a [`hird_rdp::Session`] to an RDP server over a plain socket and reports what
//! happens: for trying the client by hand, outside the app.
//!
//! ```text
//! HIRD_RDP_PASSWORD=… cargo run -p hird-rdp --example connect -- <host:port> <user> [seconds]
//! ```
//! Without `HIRD_RDP_PASSWORD` it signs in with an empty password, which still exercises the
//! negotiation, TLS and the start of CredSSP.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(addr), Some(user)) = (args.next(), args.next()) else {
        eprintln!("usage: connect <host:port> <user> [seconds]");
        std::process::exit(2);
    };
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(15);
    let host = addr.rsplit_once(':').map_or(addr.as_str(), |(h, _)| h).to_owned();
    let socket = TcpStream::connect(&addr).expect("connect");
    let mut reader = socket.try_clone().expect("clone");
    let mut writer = socket;
    let password = std::env::var("HIRD_RDP_PASSWORD").unwrap_or_default();
    let options = hird_rdp::Options { server_name: host, width: 1280, height: 800, client_name: "hird-example".into() };
    let mut session = hird_rdp::Session::start(options, hird_rdp::Credentials { username: user, password }, Arc::new(|| {}));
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
}
