//! A single bounded observer per viewer. The reader hands it whole binary
//! frames. Its deadline, parsing and replies never run on the UI or hub loop.
use super::{HubClient, RealtimeListener, RealtimeSender};
use hird_protocol::{
    StreamId,
    attach::{DesktopRelayEvent as Event, DesktopRelayFrame as Frame},
};
use std::{
    sync::{Arc, Mutex, Weak, mpsc},
    time::Instant,
};

pub(super) type Wake = Arc<dyn Fn() + Send + Sync>;

pub(super) struct Route {
    stream: StreamId,
    status: Arc<Mutex<String>>,
    _listener: RealtimeListener,
}

impl HubClient {
    pub fn start_relay(&self, stream: StreamId) -> bool {
        let Ok(mut route) = self.observer.lock() else {
            return false;
        };
        if !self.is_connected() {
            return false;
        }
        let outbound = self.realtime(stream, 16, None);
        let (tx, rx) = mpsc::sync_channel(8);
        let listener = self.listen_realtime(stream, move |bytes| {
            // One send per hub credit. A conforming peer cannot exceed the
            // window because ACKs are returned only after dispatch.
            let _ = tx.try_send((Instant::now(), bytes));
        });
        let status = Arc::new(Mutex::new(String::new()));
        let active = Arc::downgrade(&status);
        let wake = self.relay_wake.clone();
        let activity = self.liveness.clone();
        let worker = std::thread::Builder::new()
            .name("desktop-observer".into())
            .spawn(move || {
                let _ = observe(&rx, &outbound, &active, &wake, activity.as_deref());
            });
        if worker.is_err() {
            return false;
        }
        *route = Some(Route {
            stream,
            status,
            _listener: listener,
        });
        true
    }

    pub fn stop_relay(&self, stream: StreamId) {
        if let Ok(mut route) = self.observer.lock()
            && route.as_ref().is_some_and(|r| r.stream == stream)
        {
            *route = None;
        }
    }

    pub fn relay_status(&self, stream: StreamId) -> Option<String> {
        let route = self.observer.lock().ok()?;
        let status = route
            .as_ref()
            .filter(|r| r.stream == stream)?
            .status
            .lock()
            .ok()?;
        (!status.is_empty()).then(|| status.clone())
    }
}

fn observe(
    rx: &mpsc::Receiver<(Instant, Vec<u8>)>,
    tx: &RealtimeSender,
    active: &Weak<Mutex<String>>,
    wake: &Wake,
    activity: Option<&crate::liveness::Liveness>,
) -> Result<(), ()> {
    let send = |frame: Frame| tx.send(frame.encode().ok_or(())?).map_err(|_| ());
    let mut observer = hird_core::desktop_relay::Observer::default();
    send(Frame {
        channel_id: 0,
        generation: 0,
        event: Event::Ready,
    })?;
    loop {
        let input = match observer.deadline() {
            None => Some(rx.recv().map_err(|_| ())?),
            Some(deadline) => {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(data) => Some(data),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        };
        let Some(status) = active.upgrade() else {
            break;
        };
        if let Some((received, bytes)) = input {
            let frame = Frame::decode(&bytes).ok_or(())?;
            if let Some(reply) = observer.receive(&frame) {
                send(reply)?;
            }
            send(Frame {
                event: Event::Ack,
                ..frame
            })?;
            if let Some(l) = activity {
                l.relay_dispatch(bytes.len(), received.elapsed());
            }
        } else if let Some(close) = observer.expire(Instant::now()) {
            send(close)?;
        }
        let mut current = status.lock().map_err(|_| ())?;
        if *current != observer.status() {
            *current = observer.status().to_owned();
            drop(current);
            wake();
        }
    }
    Ok(())
}
