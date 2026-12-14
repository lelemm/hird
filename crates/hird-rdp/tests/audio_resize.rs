//! Run against an isolated server playing a continuous synthetic tone.
//! The test discards all audio and tracks only packet times and dimensions.
use hird_rdp::{Credentials, Method, Options, Playback, Session, Status, Wave};
use std::env;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires an RDP test server with continuous stereo playback"]
fn playback_survives_display_control() {
    let var = |name| env::var(name).expect(name);
    let server_name = var("HIRD_RDP_HOST");
    let mut socket = TcpStream::connect((server_name.as_str(), 3389)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(2)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket.set_nodelay(true).unwrap();
    let options = Options {
        server_name,
        width: 1280,
        height: 800,
        scale: None,
        client_name: "hird-test".into(),
        certificate: Some(var("HIRD_RDP_PIN")),
    };
    let method = Method::Password(Credentials {
        username: var("HIRD_RDP_USER"),
        password: var("HIRD_RDP_PASSWORD"),
    });
    let (tx, rx) = mpsc::sync_channel(64);
    let callback = Box::new(move |w: Wave| {
        let _ = tx.try_send(w.received);
    });
    let playback = if env::var_os("HIRD_RDP_SLOW").is_some() {
        Playback::LocalSlow(callback)
    } else {
        Playback::Local(callback)
    };
    let mut session =
        Session::start_with_channels(options, method, Arc::new(|| {}), None, playback);
    let mut buf = vec![0; 65536];
    let mut last = None;
    let mut count = 0;
    let mut worst = Duration::ZERO;
    let mut dimensions = (1280, 800);
    let mut changes = 0;
    let mut confirmed = false;
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        assert!(
            Instant::now() < deadline,
            "only {changes} resizes and {count} recent packets"
        );
        for bytes in session.take_outgoing() {
            socket.write_all(&bytes).unwrap();
        }
        match socket.read(&mut buf) {
            Ok(0) => panic!("server disconnected"),
            Ok(n) => session.feed(buf[..n].to_vec()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => panic!("{e}"),
        }
        session.take_consumed();
        session.with_screen(|s| s.take_dirty());
        match session.status() {
            Status::Closed(_) => panic!("session ended"),
            Status::Connected {
                width,
                height,
                resizable: true,
                ..
            } => {
                if !confirmed && (width, height) == dimensions {
                    confirmed = true;
                    count = 0;
                    eprintln!("display {width}x{height}");
                }
            }
            _ => {}
        }
        for at in rx.try_iter() {
            if let Some(previous) = last.replace(at) {
                let gap = at.duration_since(previous);
                if gap > Duration::from_millis(500) {
                    count = 0;
                }
                if changes > 0 {
                    worst = worst.max(gap);
                }
            }
            if confirmed {
                count += 1;
            }
        }
        if count >= 100 {
            if changes == 4 {
                break;
            }
            changes += 1;
            dimensions = if changes == 1 {
                (1080, 2090)
            } else if changes == 2 {
                (2268, 1080)
            } else if changes == 3 {
                (1080, 2090)
            } else {
                (1280, 800)
            };
            session.resize(dimensions.0, dimensions.1);
            confirmed = false;
            count = 0;
        }
    }
    session.close();
    eprintln!("{changes} resizes, largest gap {worst:?}");
}
