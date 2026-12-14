//! A single bounded relay endpoint per viewer: the observer for an observe grant, the calls
//! preflight for a confirmed calls grant (P726). The reader hands it whole binary frames. Its
//! deadlines, parsing and replies never run on the UI or hub loop.
use super::{HubClient, RealtimeListener, RealtimeSender};
use hird_protocol::{
    StreamId,
    attach::{DesktopRelayEvent as Event, DesktopRelayFrame as Frame},
};
use hird_core::desktop_relay::{Endpoint, RelayView};
use std::{
    sync::{Arc, Mutex, Weak, mpsc},
    time::Instant,
};

/// How long a stopping worker waits for its final Closed to reach the writer.
const FLUSH: std::time::Duration = std::time::Duration::from_secs(2);

pub(super) type Wake = Arc<dyn Fn() + Send + Sync>;

pub(super) struct Route {
    stream: StreamId,
    view: Arc<Mutex<RelayView>>,
    _listener: RealtimeListener,
}

impl HubClient {
    /// `calls`: the hub confirmed a calls grant (`teamsCalls` in the open result).
    pub fn start_relay(&self, stream: StreamId, calls: bool) -> bool {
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
        let view = Arc::new(Mutex::new(RelayView::default()));
        let active = Arc::downgrade(&view);
        let wake = self.relay_wake.clone();
        let activity = self.liveness.clone();
        let worker = std::thread::Builder::new()
            .name("desktop-observer".into())
            .spawn(move || {
                let _ = serve(Endpoint::new(calls), &rx, &outbound, &active, &wake, activity.as_deref());
            });
        if worker.is_err() {
            return false;
        }
        *route = Some(Route {
            stream,
            view,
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

    pub fn relay_view(&self, stream: StreamId) -> Option<RelayView> {
        let route = self.observer.lock().ok()?;
        let view = route.as_ref().filter(|r| r.stream == stream)?.view.lock().ok()?;
        (!view.status.is_empty()).then(|| view.clone())
    }
}


/// Every hub frame is acknowledged after its replies. When the route ends here (hidden,
/// driver change, consent withdrawn, link loss) a held calls opening is closed, best effort,
/// so Teams can fall back; the hub's own close and the viewer's renewal timeout cover a close
/// that cannot be sent.
pub(super) fn serve(
    mut endpoint: Endpoint,
    rx: &mpsc::Receiver<(Instant, Vec<u8>)>,
    tx: &RealtimeSender,
    active: &Weak<Mutex<RelayView>>,
    wake: &Wake,
    activity: Option<&crate::liveness::Liveness>,
) -> Result<(), ()> {
    let send = |frame: Frame| tx.send(frame.encode().ok_or(())?).map_err(|_| ());
    // Dropping the last sender cancels what it queued, so the final Closed is kept alive
    // until the writer has taken it (bounded, on this worker thread) and Teams can fall back.
    let stop = |endpoint: &mut Endpoint| {
        if let Some(close) = endpoint.stop(Instant::now())
            && send(close).is_ok()
        {
            let end = Instant::now() + FLUSH;
            while !tx.drained() && Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    };
    send(Frame {
        channel_id: 0,
        generation: 0,
        event: Event::Ready,
    })?;
    let mut shown = RelayView::default();
    loop {
        let input = match endpoint.deadline() {
            None => rx.recv().ok(),
            Some(deadline) => {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(data) => Some(data),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        stop(&mut endpoint);
                        break;
                    }
                }
            }
        };
        let Some(view) = active.upgrade() else {
            stop(&mut endpoint);
            break;
        };
        if endpoint.deadline().is_none() && input.is_none() {
            // The listener is gone: the route was dropped.
            stop(&mut endpoint);
            break;
        }
        let result = (|| {
            if let Some((received, bytes)) = input {
                let Some(frame) = Frame::decode(&bytes) else {
                    stop(&mut endpoint);
                    return Err(());
                };
                for reply in endpoint.receive(&frame, Instant::now()) {
                    send(reply)?;
                }
                send(Frame {
                    event: Event::Ack,
                    ..frame
                })?;
                endpoint.acked(&frame, Instant::now());
                if let Some(l) = activity {
                    l.relay_dispatch(bytes.len(), received.elapsed());
                }
            }
            for frame in endpoint.poll(Instant::now()) {
                send(frame)?;
            }
            Ok(())
        })();
        let next = endpoint.view();
        if next != shown {
            shown = next.clone();
            if let Ok(mut current) = view.lock() {
                *current = next;
            }
            drop(view);
            wake();
        }
        result?;
    }
    Ok(())
}
