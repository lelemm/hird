//! "Tell me when it finishes" (P629): the thread menu's submenu and the view preference.

mod common;

use common::{NOW, boot, settle};
use hird_core::demo::threads;
use hird_core::thread_menu::{CALL_ME_OFF, MenuAction, MenuItem, thread_menu};
use hird_protocol::attach::FinishNotice;

fn entry(c: &hird_core::client::Client, k: &hird_core::ThreadKey) -> Option<MenuItem> {
    thread_menu(&c.state, k, NOW).iter().filter_map(|e| e.item()).find(|i| i.action == MenuAction::FinishNotice).cloned()
}

fn child(item: &MenuItem, action: MenuAction) -> Option<&MenuItem> {
    item.children.iter().find(|c| c.action == action)
}

#[test]
fn the_menu_offers_notify_and_call_me_and_turn_off_while_on() {
    let (mut c, hub) = boot();
    let k = threads::handshake();
    settle(&mut c, &hub);
    // What `hub/hello` says when the hub keeps it (the demo's hello says nothing of it).
    c.state.hub.finish_notice = true;

    let e = entry(&c, &k).expect("offered when the hub keeps it");
    assert_eq!(e.label, "Tell me when it finishes");
    let notify = child(&e, MenuAction::FinishNotify).unwrap();
    assert!(notify.enabled && notify.checked == Some(false));
    // Calls from agents is off by default: Call me says why.
    let call = child(&e, MenuAction::FinishCall).unwrap();
    assert!(!call.enabled);
    assert_eq!(call.reason, Some(CALL_ME_OFF));
    assert!(child(&e, MenuAction::FinishOff).is_none(), "nothing to turn off yet");

    c.set_finish_notice(&k, Some(FinishNotice::Notify));
    settle(&mut c, &hub);
    assert_eq!(c.state.finish_notice(&k), Some(&FinishNotice::Notify));
    let e = entry(&c, &k).unwrap();
    assert_eq!(child(&e, MenuAction::FinishNotify).unwrap().checked, Some(true));
    assert!(child(&e, MenuAction::FinishOff).is_some());

    c.set_finish_notice(&k, None);
    settle(&mut c, &hub);
    assert_eq!(c.state.finish_notice(&k), None);
}

#[test]
fn an_older_hub_gets_no_entry_and_no_request() {
    let (mut c, hub) = boot();
    let k = threads::handshake();
    settle(&mut c, &hub);
    c.state.hub.finish_notice = false;
    assert!(entry(&c, &k).is_none());
    c.set_finish_notice(&k, Some(FinishNotice::Call));
    assert_eq!(c.state.finish_notice(&k), None, "not kept where the hub cannot keep it");
}
