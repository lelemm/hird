use super::*;

const PING: &[u8] = br#"{"contentType":"scpie","messageName":"Ping","requestId":1,"timestamp":42}"#;
const HELLO: &[u8] = br#"{"contentType":"scpie","messageName":"VMHello","requestId":7,"version":"2026.47.1.10","loadTimeoutMs":5000}"#;

fn f(generation: u64, event: Event) -> Frame {
    Frame { channel_id: 4, generation, event }
}

fn closed(generation: u64) -> Frame {
    f(generation, Event::Closed)
}

fn opened(now: Instant) -> Caller {
    let mut c = Caller::default();
    assert!(c.receive(&f(1, Event::Opened), now).is_empty());
    c
}

#[test]
fn ping_is_answered_and_vmhello_closes_cleanly_without_claiming_a_call() {
    let t = Instant::now();
    let mut c = opened(t);
    let out = c.receive(&f(1, Event::Data(PING.to_vec())), t);
    assert_eq!(out.len(), 1);
    let Event::Data(pong) = &out[0].event else { panic!("pong expected") };
    assert!(std::str::from_utf8(pong).unwrap().contains("Pong"));
    assert_eq!(c.status(), "Ping answered. Waiting for VMHello.");
    let out = c.receive(&f(1, Event::Data(HELLO.to_vec())), t + Duration::from_millis(5));
    assert_eq!(out, [closed(1)]);
    assert!(c.status().starts_with("Ping answered. Teams offer received; HIRD's engine cannot answer it yet (EngineStartBlocked). No successful ClientHello."), "{}", c.status());
    assert!(!c.audio_active());
    assert_eq!(c.codec(), None);
    assert_eq!(c.deadline(), None, "no renewals after the close");
    // Teams' fallback is timed from our close to the channel's close.
    assert!(c.receive(&closed(1), t + Duration::from_millis(45)).is_empty());
    assert!(c.status().ends_with("The channel closed 40 ms later."));
    let trace = c.trace().export();
    assert!(trace.contains("engine-start-blocked"));
    for row in ["\tEngine\tPing\t", "\tEngine\tPong\t", "\tEngine\tVmHello\t", "\tEngine\tEngineStartBlocked\t", "\tEngine\tCloseRequested\t", "\tEngine\tClosed\t", "\tOut\tClosed\t", "\tIn\tClosed\t"] {
        assert_eq!(trace.matches(row).count(), 1, "{row} once in\n{trace}");
    }
}

#[test]
fn renews_every_second_and_fails_closed_without_an_echo() {
    let t = Instant::now();
    let mut c = opened(t);
    assert!(c.poll(t + Duration::from_millis(999)).is_empty());
    let s1 = t + RENEW_EVERY;
    assert_eq!(c.poll(s1), [f(1, Event::Renew(1))]);
    // Echoed: the next request starts a fresh three seconds.
    assert!(c.receive(&f(1, Event::Renew(1)), s1).is_empty());
    let s2 = s1 + RENEW_EVERY;
    assert_eq!(c.poll(s2), [f(1, Event::Renew(2))]);
    assert_eq!(c.poll(s2 + RENEW_EVERY), [f(1, Event::Renew(3))]);
    assert!(c.receive(&f(1, Event::Renew(9)), s2).is_empty(), "a nonce never sent proves nothing");
    assert!(c.deadline().unwrap() <= s2 + RENEW_TIMEOUT);
    assert!(c.poll(s2 + RENEW_TIMEOUT - Duration::from_millis(1)).iter().all(|f| matches!(f.event, Event::Renew(_))));
    assert_eq!(c.poll(s2 + RENEW_TIMEOUT), [closed(1)]);
    assert!(c.status().contains("stopped confirming"));
    assert!(c.poll(s2 + RENEW_TIMEOUT * 2).is_empty(), "one close only");
    assert!(c.trace().export().contains("renewal-timeout"));
}

#[test]
fn a_later_echo_covers_the_earlier_unechoed_request() {
    let t = Instant::now();
    let mut c = opened(t);
    c.poll(t + RENEW_EVERY);
    c.poll(t + RENEW_EVERY * 2);
    c.receive(&f(1, Event::Renew(2)), t + RENEW_EVERY * 2);
    assert!(c.poll(t + RENEW_EVERY + RENEW_TIMEOUT).iter().all(|f| matches!(f.event, Event::Renew(_))));
}

#[test]
fn every_fatal_path_sends_exactly_one_close() {
    let t = Instant::now();
    let goodbye = br#"{"contentType":"scpie","messageName":"VMGoodbye"}"#.to_vec();
    type Path = Box<dyn Fn(&mut Caller) -> Vec<Frame>>;
    let cases: Vec<(Path, &str)> = vec![
        (Box::new(move |c| c.receive(&f(1, Event::Data(b"opaque".to_vec())), t)), "unexpected-message"),
        (Box::new(move |c| c.receive(&f(1, Event::Data(br#"{"contentType":"scpie","messageName":"Ping","timestamp":false}"#.to_vec())), t)), "malformed"),
        (Box::new(move |c| c.receive(&f(1, Event::Data(goodbye.clone())), t)), "peer-goodbye"),
        (Box::new(move |c| c.receive(&f(1, Event::Data(br#"{"contentType":"scpie","messageName":"VMHello","version":"2024.1.0.0","requestId":1}"#.to_vec())), t)), "unsupported-version"),
        (Box::new(move |c| c.receive(&f(1, Event::Oversized(70_000)), t)), "oversized"),
        (Box::new(move |c| c.poll(t + HELLO_TIMEOUT)), "hello-timeout"),
        (Box::new(move |c| c.stop(t).into_iter().collect()), "stopped"),
    ];
    for (run, name) in cases {
        let mut c = opened(t);
        // Keep ownership confirmed so only the path under test can end the opening.
        let mut out = Vec::new();
        for frame in run(&mut c) {
            if !matches!(frame.event, Event::Renew(_)) {
                out.push(frame);
            }
        }
        assert_eq!(out, [closed(1)], "{name}");
        assert!(c.stop(t).is_none(), "{name}: closed twice");
        assert!(c.poll(t + HELLO_TIMEOUT * 2).is_empty(), "{name}");
        assert!(c.trace().export().contains(name), "{name}");
    }
    let mut c = opened(t);
    assert!(c.receive(&f(1, Event::Oversized(70_000)), t)[0] == closed(1));
    assert!(c.status().contains("70000 bytes"));
}

#[test]
fn teams_closing_first_needs_no_reply_and_stale_generations_are_ignored() {
    let t = Instant::now();
    let mut c = opened(t);
    assert!(c.receive(&f(0, Event::Opened), t).is_empty());
    assert!(c.receive(&f(0, Event::Data(PING.to_vec())), t).is_empty());
    assert!(c.receive(&Frame { channel_id: 5, ..f(1, Event::Data(PING.to_vec())) }, t).is_empty());
    assert!(c.receive(&closed(1), t).is_empty());
    assert!(c.status().contains("closed its media channel before VMHello"));
    assert_eq!(c.stop(t), None);
    assert_eq!(c.deadline(), None);
    // A newer opening starts afresh, with its own renewals.
    assert!(c.receive(&f(2, Event::Opened), t).is_empty());
    assert_eq!(c.poll(t + RENEW_EVERY), [f(2, Event::Renew(1))]);
    assert_eq!(c.stop(t + RENEW_EVERY), Some(closed(2)));
}

#[test]
fn trace_and_status_never_hold_payload_bytes() {
    const CANARY: &str = "CANARY-7f3e9c";
    let t = Instant::now();
    let mut c = opened(t);
    let secret = format!(
        r#"{{"contentType":"scpie","messageName":"VMHello","requestId":7,"version":"2026.47.1.10","peer":"10.1.2.3","user":"{CANARY}","key":"{CANARY}"}}"#
    );
    c.receive(&f(1, Event::Data(format!(r#"{{"contentType":"scpie","messageName":"Ping","requestId":1,"timestamp":42,"x":"{CANARY}"}}"#).into_bytes())), t);
    c.receive(&f(1, Event::Data(secret.into_bytes())), t);
    c.receive(&f(1, Event::Data(CANARY.as_bytes().to_vec())), t);
    for text in [c.trace().export(), c.status().to_owned(), c.diagnostics(), format!("{c:?}"), format!("{:?}", c.trace())] {
        assert!(!text.contains(CANARY), "{text}");
        assert!(!text.contains("10.1.2.3"), "{text}");
        assert!(!text.contains("2026.47"), "{text}");
    }
}
