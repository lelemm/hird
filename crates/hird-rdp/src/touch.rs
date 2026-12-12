//! Translate desktop contacts to MS-RDPEI frames on the session thread.

use std::time::Instant;

use ironrdp_rdpei::contact::TouchFrameBuilder;
pub use ironrdp_rdpei::contact::TouchPhase;
use ironrdp_rdpei::pdu::{CsReadyFlags, RdpInputProtocolVersion, TouchEventPdu};
use ironrdp_rdpei::{RdpeiClient, RdpeiInputState};

use crate::Input;

/// Maximum simultaneous fingers advertised to the desktop.
pub const MAX_TOUCH_CONTACTS: u16 = 10;

/// A finger in desktop pixels. Keep its id stable from Started to Ended or Canceled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchContact {
    pub id: u64,
    pub x: u16,
    pub y: u16,
    pub phase: TouchPhase,
}

pub(crate) struct Touch {
    start: Instant,
    frames: TouchFrameBuilder,
    state: RdpeiInputState,
}

impl Touch {
    pub(crate) fn client() -> RdpeiClient {
        RdpeiClient::new(MAX_TOUCH_CONTACTS, CsReadyFlags::empty(), RdpInputProtocolVersion::V200)
    }

    pub(crate) fn new() -> Self {
        Self { start: Instant::now(), frames: TouchFrameBuilder::new(MAX_TOUCH_CONTACTS), state: RdpeiInputState::default() }
    }

    fn now_us(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_micros()).unwrap_or(u64::MAX)
    }

    pub(crate) fn available(&self) -> bool {
        self.state.touch && !self.state.suspended
    }

    pub(crate) fn channel(&mut self, state: RdpeiInputState) -> Option<TouchEventPdu> {
        if state == self.state {
            return None;
        }
        if !state.touch {
            self.frames.reset();
        } else if self.available() && state.suspended {
            // A lift during suspension will be dropped. Cancel previously sent fingers
            // at resume so none stays down. Never replay a gesture.
            self.frames.cancel_all(self.now_us());
        }
        self.state = state;
        if self.available() && self.frames.has_pending_frames() {
            return self.frames.take_event(self.now_us());
        }
        None
    }

    pub(crate) fn input(&mut self, input: &Input) -> Option<TouchEventPdu> {
        if !self.available() {
            return None;
        }
        let now = self.now_us();
        match input {
            Input::Touch { contacts } => {
                for c in contacts {
                    self.frames.push(c.id, c.phase, i32::from(c.x), i32::from(c.y), None, now);
                }
            }
            Input::ReleaseAll => self.frames.cancel_all(now),
            _ => return None,
        }
        self.frames.take_event(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_rdpei::pdu::TouchContactFlags as Flags;

    fn ready() -> RdpeiInputState {
        RdpeiInputState { touch: true, ..Default::default() }
    }

    fn contact(id: u64, phase: TouchPhase, x: u16) -> TouchContact {
        TouchContact { id, x, y: 90, phase }
    }

    #[test]
    fn a_frame_keeps_still_fingers_and_lifts_at_the_last_position() {
        let mut touch = Touch::new();
        touch.channel(ready());
        let down = touch
            .input(&Input::Touch {
                contacts: vec![contact(800, TouchPhase::Started, 12), contact(900, TouchPhase::Started, 47)],
            })
            .unwrap();
        assert_eq!(down.frames.len(), 1);
        let fingers = &down.frames[0].contacts;
        assert_eq!(fingers.len(), 2);
        assert_ne!(fingers[0].contact_id, fingers[1].contact_id);
        assert!(fingers.iter().all(|c| c.contact_flags == Flags::DOWN | Flags::INRANGE | Flags::INCONTACT));

        let moved = touch.input(&Input::Touch { contacts: vec![contact(900, TouchPhase::Moved, 101)] }).unwrap();
        let updates = &moved.frames[0].contacts;
        assert_eq!(updates.len(), 2);
        assert!(updates.iter().all(|c| c.contact_flags.contains(Flags::UPDATE)));
        for (finger, x) in fingers.iter().zip([12, 101]) {
            let update = updates.iter().find(|u| u.contact_id == finger.contact_id).unwrap();
            assert_eq!((update.x, update.y), (x, 90));
        }
        let end = touch
            .input(&Input::Touch {
                contacts: vec![contact(800, TouchPhase::Canceled, 0), contact(900, TouchPhase::Ended, 0)],
            })
            .unwrap();
        let lifts = &end.frames[0].contacts;
        assert_eq!((lifts[0].x, lifts[0].contact_flags), (12, Flags::UP | Flags::CANCELED));
        assert_eq!((lifts[1].x, lifts[1].contact_flags), (101, Flags::UP));
        assert!(touch.input(&Input::ReleaseAll).is_none());
    }

    #[test]
    fn suspension_drops_new_input_and_only_cancels_existing_contacts_on_resume() {
        let mut touch = Touch::new();
        use ironrdp_core::encode_vec;
        use ironrdp_dvc::DvcProcessor;
        use ironrdp_rdpei::pdu::{RdpeiPdu, ScReadyPdu};
        let mut client = Touch::client();
        let mut receive = |pdu: RdpeiPdu| {
            client.process(1, &encode_vec(&pdu).unwrap()).unwrap();
            client.input_state()
        };

        let down = Input::Touch { contacts: vec![contact(10, TouchPhase::Started, 80)] };
        assert!(touch.input(&down).is_none());
        let ready = RdpeiPdu::ScReady(ScReadyPdu::new(RdpInputProtocolVersion::V200));
        assert!(touch.channel(receive(ready)).is_none());
        assert!(touch.available());
        assert!(touch.input(&down).is_some());
        assert!(touch.channel(receive(RdpeiPdu::SuspendInput)).is_none());
        assert!(!touch.available());
        assert!(touch.input(&Input::Touch { contacts: vec![contact(20, TouchPhase::Started, 90)] }).is_none());
        let resume = touch.channel(receive(RdpeiPdu::ResumeInput)).unwrap();
        assert!(touch.available());
        assert_eq!(resume.frames.len(), 1);
        let cancels = &resume.frames[0].contacts;
        assert_eq!(cancels.len(), 1);
        assert_eq!((cancels[0].x, cancels[0].contact_flags), (80, Flags::UP | Flags::CANCELED));
        assert!(touch.input(&Input::Touch { contacts: vec![contact(10, TouchPhase::Moved, 85)] }).is_none());
        assert!(touch.input(&down).is_some());
        assert!(touch.input(&Input::ReleaseAll).unwrap().frames[0].contacts[0].contact_flags.contains(Flags::CANCELED));
        assert!(touch.input(&Input::ReleaseAll).is_none());
    }

    #[test]
    fn channel_closure_forgets_held_fingers() {
        let mut touch = Touch::new();
        touch.channel(ready());
        assert!(touch.input(&Input::Touch { contacts: vec![contact(1, TouchPhase::Started, 1)] }).is_some());
        assert!(touch.channel(RdpeiInputState::default()).is_none());
        assert!(touch.channel(ready()).is_none());
        assert!(touch.input(&Input::ReleaseAll).is_none());
    }
}
