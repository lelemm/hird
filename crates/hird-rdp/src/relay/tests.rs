//! Synthetic peer over MCS and the real IronRDP active stage, without a socket.
use super::*;
use ironrdp_dvc::pdu::{ClosePdu, CreateRequestPdu, DataFirstCompressedPdu, DataFirstPdu, DataPdu, DrdynvcClientPdu};
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::{find_size, mcs::McsMessage, x224::X224};
use ironrdp_session::{ActiveStageBuilder, image::DecodedImage};
use ironrdp_svc::{StaticChannelSet, server_encode_svc_messages};
use std::any::TypeId;

const NAME: &str = "synthetic-relay";
const ID: u32 = 0x10203;
const SVC: u16 = 1004;
const CAP: usize = 64 * 1024;

struct Peer {
    stage: ActiveStage,
    guard: ReassemblyGuard,
    sent: Vec<u8>,
}

impl Peer {
    fn new() -> (RelayHandle, Self) {
        let (handle, endpoint) = relay_pair(NAME, CAP);
        let endpoint = Arc::new(endpoint);
        let client = endpoint.register(DrdynvcClient::new(), Arc::new(|| {}));
        let mut static_channels = StaticChannelSet::new();
        static_channels.insert(client);
        static_channels.attach_channel_id(TypeId::of::<DrdynvcClient>(), SVC);
        let stage = ActiveStageBuilder {
            static_channels, user_channel_id: 1002, io_channel_id: 1003, message_channel_id: None, share_id: 1,
            compression_type: None, enable_server_pointer: false, pointer_software_rendering: false,
        }.build();
        (handle, Self { stage, guard: ReassemblyGuard::new(SVC, endpoint), sent: Vec::new() })
    }

    fn send(&mut self, pdu: DrdynvcServerPdu) {
        let bytes = server_encode_svc_messages(vec![pdu.into()], SVC, 1001).unwrap();
        let mut image = DecodedImage::new(PixelFormat::RgbA32, 1, 1);
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            let size = find_size(rest).unwrap().unwrap().length;
            let (frame, remaining) = rest.split_at(size);
            rest = remaining;
            if self.guard.check(&self.stage, Action::X224, frame).unwrap() {
                self.drain();
            }
            self.stage.process(&mut image, Action::X224, frame, None).unwrap();
        }
    }

    fn open(&mut self, handle: &RelayHandle) -> u64 {
        self.send(DrdynvcServerPdu::Create(CreateRequestPdu::new(ID, NAME.into())));
        let Some(RelayEvent::Opened { channel_id: ID, generation }) = handle.try_recv() else { panic!("expected open") };
        generation
    }

    fn data(&mut self, bytes: Vec<u8>) {
        self.send(DrdynvcServerPdu::Data(DrdynvcDataPdu::Data(DataPdu::new(ID, bytes))));
    }

    fn drain(&mut self) {
        self.guard.endpoint.drain(&mut self.stage, |frame| {
            self.sent.extend_from_slice(frame);
            Ok(())
        }).unwrap();
    }

    fn receive(&mut self) -> Vec<DrdynvcClientPdu> {
        self.drain();
        let mut result = Vec::new();
        let mut rest = &self.sent[..];
        while !rest.is_empty() {
            let size = find_size(rest).unwrap().unwrap().length;
            let (frame, remaining) = rest.split_at(size);
            rest = remaining;
            let X224(McsMessage::SendDataRequest(request)) = decode(frame).unwrap() else { panic!("expected data") };
            assert_eq!(request.channel_id, SVC);
            let mut cursor = ReadCursor::new(&request.user_data);
            let _: ChannelPduHeader = decode_cursor(&mut cursor).unwrap();
            result.push(decode(cursor.remaining()).unwrap());
        }
        self.sent.clear();
        result
    }

    fn expect_close(&mut self) {
        assert!(matches!(&self.receive()[..], [DrdynvcClientPdu::Close(close)] if close.channel_id() == ID));
        self.data(vec![1]); // Already in flight when the local close crossed the wire.
    }
}

fn send(generation: u64, data: Vec<u8>) -> RelayCommand {
    RelayCommand::Send { channel_id: ID, generation, data }
}

#[test]
fn ordered_whole_messages_in_both_directions() {
    let (hub, mut peer) = Peer::new();
    let generation = peer.open(&hub);
    peer.send(DrdynvcServerPdu::Data(DrdynvcDataPdu::DataFirst(DataFirstPdu::new(ID, 65536, vec![1; 2000]))));
    assert_eq!(hub.try_recv(), None);
    peer.data(vec![2; CAP - 2000]);
    peer.data(vec![3]);
    let full = [vec![1; 2000], vec![2; CAP - 2000]].concat();
    for data in [full.clone(), vec![3]] {
        assert_eq!(hub.try_recv(), Some(RelayEvent::Message { channel_id: ID, generation, data: data.clone() }));
        assert!(hub.try_send(send(generation, data)));
    }
    let frames = peer.receive();
    let mut joined = Vec::new();
    for frame in &frames[..frames.len() - 1] {
        let DrdynvcClientPdu::Data(data) = frame else { panic!("expected data") };
        assert_eq!(data.channel_id(), ID);
        match data {
            DrdynvcDataPdu::DataFirst(first) => {
                assert!(joined.is_empty());
                assert_eq!(first.length(), 65536);
                joined.extend_from_slice(first.data());
            }
            DrdynvcDataPdu::Data(chunk) => joined.extend_from_slice(chunk.data()),
            _ => panic!("unexpected compression"),
        }
    }
    assert_eq!(joined, full);
    assert!(matches!(frames.last(), Some(DrdynvcClientPdu::Data(DrdynvcDataPdu::Data(chunk))) if chunk.data() == [3]));
}

#[test]
fn remote_close_then_id_reuse_fences_previous_generation() {
    let (hub, mut peer) = Peer::new();
    let old = peer.open(&hub);
    peer.send(DrdynvcServerPdu::Create(CreateRequestPdu::new(ID + 1, NAME.into())));
    assert_eq!(hub.try_recv(), None);
    assert!(hub.try_send(send(old, vec![1])));
    peer.send(DrdynvcServerPdu::Close(ClosePdu::new(ID)));
    assert_eq!(hub.try_recv(), Some(RelayEvent::Closed { channel_id: ID, generation: old }));
    let generation = peer.open(&hub);
    assert_ne!(old, generation);
    assert!(!hub.try_send(send(old, vec![1])));
    assert!(!hub.try_send(RelayCommand::Close { channel_id: ID, generation: old }));
    assert!(peer.receive().is_empty());
    assert!(hub.try_send(send(generation, vec![1])));
    assert!(hub.try_send(RelayCommand::Close { channel_id: ID, generation }));
    peer.expect_close();
    assert_eq!(hub.try_recv(), Some(RelayEvent::Closed { channel_id: ID, generation }));
}

#[test]
fn oversized_declarations_close_before_reassembly_even_across_static_chunks() {
    for pdu in [
        DrdynvcDataPdu::DataFirst(DataFirstPdu::new(ID, u32::MAX, vec![1; 2000])),
        DrdynvcDataPdu::DataFirstCompressed(DataFirstCompressedPdu::new(ID, u32::MAX, vec![1])),
    ] {
        let (hub, mut peer) = Peer::new();
        let generation = peer.open(&hub);
        peer.send(DrdynvcServerPdu::Data(pdu));
        peer.expect_close();
        assert_eq!(hub.try_recv(), Some(RelayEvent::Oversized { channel_id: ID, generation, length: u32::MAX }));
        assert_eq!(hub.try_recv(), Some(RelayEvent::Closed { channel_id: ID, generation }));
    }
}

#[test]
fn queue_overflow_cancels_pending_data_and_closes() {
    let (hub, mut peer) = Peer::new();
    let generation = peer.open(&hub);
    for _ in 0..DEPTH {
        assert!(hub.try_send(send(generation, vec![1])));
    }
    assert!(!hub.try_send(send(generation, vec![2])));
    peer.expect_close();
    assert_eq!(hub.try_recv(), Some(RelayEvent::Closed { channel_id: ID, generation }));
    let generation = peer.open(&hub);
    for _ in 0..=DEPTH {
        peer.data(vec![1]);
    }
    peer.expect_close();
    assert_eq!(hub.try_recv(), Some(RelayEvent::Closed { channel_id: ID, generation }));
    let generation = peer.open(&hub);
    assert!(!hub.try_send(send(generation, vec![1; CAP + 1])));
    peer.expect_close();
}

#[test]
fn dropping_hub_interrupts_worker_and_revokes_future_opens() {
    let (hub, mut peer) = Peer::new();
    let (tx, rx) = std::sync::mpsc::channel();
    peer.guard.endpoint.bind(tx);
    let generation = peer.open(&hub);
    assert!(hub.try_send(send(generation, vec![1])));
    assert!(matches!(rx.try_recv(), Ok(ToWorker::Control(Control::Relay))));
    drop(hub);
    assert!(matches!(rx.try_recv(), Ok(ToWorker::Control(Control::Relay))));
    peer.expect_close();
    peer.send(DrdynvcServerPdu::Create(CreateRequestPdu::new(ID, NAME.into())));
    assert!(peer.stage.get_dvc_by_channel_id::<Channel>(ID).is_none());
}

#[test]
fn diagnostic_output_omits_payloads() {
    let command = send(1, vec![91, 92, 93]);
    let event = RelayEvent::Message { channel_id: ID, generation: 1, data: vec![91, 92, 93] };
    assert_eq!(format!("{command:?} {event:?}"), "Send(..) Message(..)");
}
