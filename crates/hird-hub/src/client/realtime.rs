//! Deadline-sensitive DATA bypasses the UI inbox. The reader invokes only
//! registered nonblocking handlers and reconstructs paced picture frames.
use super::{HubClient, RealtimeSender};
use hird_protocol::{
    StreamId,
    attach::{
        MAX_REALTIME_FRAME, PICTURE_FRAGMENT_BIT, PICTURE_FRAGMENT_BYTES, REALTIME_BIT, STREAM_MASK,
    },
};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

type Handler = Mutex<Box<dyn FnMut(Vec<u8>) + Send>>;
type Listener = (StreamId, Weak<Handler>);

/// Keep this guard while receiving the stream. Dropping it unregisters
/// the handler. A dispatch already in progress can finish.
#[must_use]
pub struct RealtimeListener(Arc<Handler>);

impl std::fmt::Debug for RealtimeListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RealtimeListener")
            .field(&Arc::strong_count(&self.0))
            .finish()
    }
}

#[derive(Default, Clone)]
pub(super) struct Routes {
    listeners: Arc<Mutex<Vec<Listener>>>,
    /// Paced picture streams: the desktop's (`true`, at most one) and others such as browser
    /// casts (P748).
    picture: Arc<Mutex<Vec<(StreamId, RealtimeSender, bool)>>>,
}

pub(super) struct Reader {
    pieces: crate::attach_writer::Pieces,
    pub routes: Routes,
    /// A picture being reassembled, per stream: pieces of two streams may interleave.
    partial: Vec<(StreamId, Vec<u8>)>,
}

impl HubClient {
    pub fn realtime(
        &self,
        stream: StreamId,
        capacity: usize,
        max_age: Option<Duration>,
    ) -> RealtimeSender {
        self.outgoing.realtime(stream, capacity, max_age)
    }

    /// Called on the attach reader. Do not block or hold the UI lock here.
    pub fn listen_realtime(
        &self,
        stream: StreamId,
        handler: impl FnMut(Vec<u8>) + Send + 'static,
    ) -> RealtimeListener {
        let handler: Arc<Handler> = Arc::new(Mutex::new(Box::new(handler)));
        let mut entries = self
            .routes
            .listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        entries.retain(|(s, w)| *s != stream && w.strong_count() > 0);
        entries.push((stream, Arc::downgrade(&handler)));
        RealtimeListener(handler)
    }

    /// A shared client has one visible desktop. Grant initial credit only
    /// after the open reply installs the route and retire it on hide.
    pub fn pace_pictures(&self, stream: Option<StreamId>) -> bool {
        let Ok(mut routes) = self.routes.picture.lock() else {
            return false;
        };
        routes.retain(|(_, _, desktop)| !desktop);
        match stream {
            Some(s) => Self::add_picture_route(&mut routes, s, true, self),
            None => true,
        }
    }

    /// Paces another picture stream beside the desktop's (a browser cast, P748), or stops.
    pub fn pace_stream(&self, stream: StreamId, on: bool) -> bool {
        let Ok(mut routes) = self.routes.picture.lock() else {
            return false;
        };
        let id = StreamId(stream.0 | PICTURE_FRAGMENT_BIT);
        routes.retain(|(s, _, _)| *s != id);
        !on || Self::add_picture_route(&mut routes, stream, false, self)
    }

    fn add_picture_route(routes: &mut Vec<(StreamId, RealtimeSender, bool)>, s: StreamId, desktop: bool, client: &Self) -> bool {
        if s.0 & !STREAM_MASK != 0 {
            return false;
        }
        let id = StreamId(s.0 | PICTURE_FRAGMENT_BIT);
        let tx = client.realtime(id, 64, None);
        if tx.send(vec![0]).is_err() {
            return false;
        }
        routes.retain(|(r, _, _)| *r != id);
        routes.push((id, tx, desktop));
        true
    }
}

impl Reader {
    pub(super) fn new(tx: &crate::attach_writer::Sender) -> Self {
        Self { pieces: tx.pieces(), routes: Routes::default(), partial: Vec::new() }
    }

    pub(super) fn receive(
        &mut self,
        stream: StreamId,
        bytes: Vec<u8>,
    ) -> Result<Option<(StreamId, Vec<u8>)>, ()> {
        let Some((stream, bytes)) = self.pieces.receive(stream, bytes)? else {
            return Ok(None);
        };
        let class = stream.0 & !STREAM_MASK;
        if class == 0 {
            return Ok(Some((stream, bytes)));
        }
        if class & REALTIME_BIT != 0 {
            if bytes.len() > MAX_REALTIME_FRAME {
                return Err(());
            }
            let handler = self
                .routes
                .listeners
                .lock()
                .map_err(|_| ())?
                .iter()
                .find(|(s, _)| *s == stream)
                .and_then(|(_, weak)| weak.upgrade());
            if let Some(h) = handler {
                (h.lock().map_err(|_| ())?)(bytes);
            }
            return Ok(None);
        }
        if class != PICTURE_FRAGMENT_BIT {
            return Ok(None);
        }
        let routes = self.routes.picture.lock().map_err(|_| ())?;
        let Some((_, tx, _)) = routes.iter().find(|(s, _, _)| *s == stream) else {
            return Ok(None);
        };
        // Pieces of a stream no longer paced are forgotten.
        self.partial.retain(|(id, _)| routes.iter().any(|(s, _, _)| s == id));
        let at = match self.partial.iter().position(|(id, _)| *id == stream) {
            Some(at) => at,
            None => {
                self.partial.push((stream, Vec::new()));
                self.partial.len() - 1
            }
        };
        let data = &mut self.partial[at].1;
        let (&last, part) = bytes.split_first().ok_or(())?;
        if last > 1
            || part.is_empty()
            || part.len() > 32 * 1024
            || (last == 0 && ![PICTURE_FRAGMENT_BYTES, 32 * 1024].contains(&part.len()))
            || data.len() + part.len() > hird_protocol::frame::MAX_DATA_PAYLOAD
        {
            return Err(());
        }
        data.extend_from_slice(part);
        tx.send(vec![1]).map_err(|_| ())?;
        if last == 0 {
            return Ok(None);
        }
        let whole = std::mem::take(data);
        self.partial.remove(at);
        Ok(Some((StreamId(stream.0 & STREAM_MASK), whole)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragments_never_escape_as_terminal_or_partial_data() {
        let (tx, mut rx) = crate::attach_writer::channel();
        let mut reader = Reader::new(&tx);
        let id = StreamId(PICTURE_FRAGMENT_BIT | 1);
        let other = StreamId(PICTURE_FRAGMENT_BIT | 2);
        let first = vec![0; PICTURE_FRAGMENT_BYTES + 1];
        *reader.routes.picture.lock().unwrap() = vec![(id, tx.realtime(id, 4, None), true)];
        assert_eq!(reader.receive(id, first.clone()), Ok(None));
        assert_eq!(reader.receive(other, vec![1, 2]), Ok(None));
        assert_eq!(
            reader.receive(StreamId(REALTIME_BIT | 1), vec![1]),
            Ok(None)
        );
        let mut expected = vec![0; PICTURE_FRAGMENT_BYTES];
        expected.push(5);
        assert_eq!(
            reader.receive(id, vec![1, 5]),
            Ok(Some((StreamId(1), expected)))
        );
        assert!(rx.try_recv().is_some());
        assert!(rx.try_recv().is_some());
        assert!(rx.try_recv().is_none());
        for malformed in [
            vec![],
            vec![1],
            vec![0, 1],
            vec![2, 1],
            vec![1; 32 * 1024 + 2],
        ] {
            assert!(reader.receive(id, malformed).is_err());
        }
        reader.receive(id, first).unwrap();
        *reader.routes.picture.lock().unwrap() = vec![(other, tx.realtime(other, 4, None), true)];
        assert_eq!(
            reader.receive(other, vec![1, 7]),
            Ok(Some((StreamId(2), vec![7])))
        );
    }

    #[test]
    fn two_paced_streams_interleave_without_mixing() {
        let (tx, _rx) = crate::attach_writer::channel();
        let mut reader = Reader::new(&tx);
        let a = StreamId(PICTURE_FRAGMENT_BIT | 1);
        let b = StreamId(PICTURE_FRAGMENT_BIT | 2);
        *reader.routes.picture.lock().unwrap() = vec![(a, tx.realtime(a, 8, None), true), (b, tx.realtime(b, 8, None), false)];
        let mut half = vec![0u8];
        half.extend(std::iter::repeat_n(7, PICTURE_FRAGMENT_BYTES));
        assert_eq!(reader.receive(a, half.clone()), Ok(None));
        assert_eq!(reader.receive(b, vec![1, 9]), Ok(Some((StreamId(2), vec![9]))));
        let whole = reader.receive(a, vec![1, 8]).unwrap().unwrap();
        assert_eq!(whole.0, StreamId(1));
        assert_eq!(whole.1.len(), PICTURE_FRAGMENT_BYTES + 1);
        assert_eq!(*whole.1.last().unwrap(), 8);
    }
}
