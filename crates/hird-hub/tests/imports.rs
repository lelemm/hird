//! Imports from a client that is not on the hub's computer (P445): a theme and a font sent over
//! the attach link are validated as the desktop validates them, stored where an import on the
//! hub's computer is stored, and announced to every attached client.

mod support;

use serde_json::{Value, json};
use support::{Client, Home, wait_until};
use hird_hub::protocol::{BlobAppendParams, names as ext};
use hird_protocol::OpId;
use hird_protocol::rpc::Message;

const FONT: &[u8] = include_bytes!("../../hird-app/assets/fonts/CaskaydiaCoveNerdFontMono-Regular.ttf");

/// The notifications named `method` that `c` has received so far.
fn heard(c: &Client, seen: &mut Vec<(String, Value)>, method: &str) -> Vec<Value> {
    for m in c.drain() {
        if let Message::Notification { method, params } = m {
            seen.push((method, params));
        }
    }
    seen.iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
}

/// Sends `bytes` as an import blob for `op`, as the phone does; answers the blob id.
fn blob(c: &Client, op: &str, name: &str, bytes: &[u8]) -> String {
    let key = hird_hub::protocol::import_blob_key(&OpId::new(op));
    let begun = c.call(ext::BLOB_BEGIN, json!({ "draft": key, "name": name, "size": bytes.len() })).expect("begin");
    let id = begun["blobId"].as_str().unwrap().to_owned();
    for chunk in BlobAppendParams::chunks(&id, bytes) {
        c.call(ext::BLOB_APPEND, serde_json::to_value(chunk).unwrap()).expect("append");
    }
    c.call(ext::BLOB_END, json!({ "blobId": id })).expect("end");
    id
}

#[test]
fn a_theme_imported_from_another_device_is_stored_as_the_desktops_and_every_client_hears_it() {
    let home = Home::new();
    let hub = home.start();
    let phone = hub.client();
    let window = hub.client();
    let mut seen = Vec::new();
    let harbor = r##"{"name":"Harbor","base":"dark","colors":{"bg":"#131F2B","primary":"#8ADACE"}}"##;
    let stored = phone.call(ext::THEMES_IMPORT, json!({ "opId": "op-1", "json": harbor })).expect("import");
    assert_eq!(stored["key"], "theme");
    assert_eq!(stored["value"]["mode"], "custom");
    assert_eq!(stored["value"]["catalog"]["selected"], "Harbor");
    // Where the desktop keeps its library: the `theme` window choice.
    let saved = home.cache().ui_state("theme").unwrap().unwrap();
    assert_eq!(saved, stored["value"]);
    wait_until("the window hears of it", || heard(&window, &mut seen, ext::UI_STATE_CHANGED).iter().any(|p| p == &stored));
    // The desktop's rules: a different theme with a taken name, bad colours, too large.
    let clash = r##"{"name":"Harbor","colors":{"bg":"#000000"}}"##;
    let refused = phone.call(ext::THEMES_IMPORT, json!({ "opId": "op-2", "json": clash })).unwrap_err();
    assert!(refused.message.contains("already exists"), "{}", refused.message);
    let bad = r#"{"name":"Odd","colors":{"bg":"teal"}}"#;
    assert!(phone.call(ext::THEMES_IMPORT, json!({ "opId": "op-3", "json": bad })).is_err());
    assert_eq!(home.cache().ui_state("theme").unwrap().unwrap(), saved, "a refused import changes nothing");
    drop((phone, window));
    hub.shutdown();
}

#[test]
fn a_font_sent_from_another_device_is_validated_stored_like_the_desktops_and_can_be_copied() {
    let home = Home::new();
    let hub = home.start();
    let phone = hub.client();
    let window = hub.client();
    let mut seen = Vec::new();
    let id = blob(&phone, "op-font", "Caskaydia.ttf", FONT);
    let font = phone.call(ext::FONTS_IMPORT, json!({ "opId": "op-font", "blobId": id })).expect("import");
    let folder = font["id"].as_str().unwrap().to_owned();
    assert_eq!(font["file"], "font.ttf");
    // The desktop's Import font… layout, in the hub's data folder.
    let path = home.paths().data_dir.join("fonts").join(&folder).join("font.ttf");
    assert_eq!(std::fs::read(&path).unwrap(), FONT);
    wait_until("the window hears of it", || !heard(&window, &mut seen, ext::FONTS_CHANGED).is_empty());
    // The blob is gone once imported.
    let blobs = phone.call(ext::BLOB_LIST, json!({})).unwrap();
    assert_eq!(blobs["blobs"], json!([]), "{blobs}");
    // Another client lists it and copies it in bounded pieces.
    let list = window.call(ext::FONTS_LIST, json!({})).unwrap();
    assert_eq!(list["fonts"], json!([font]));
    let mut bytes = Vec::new();
    loop {
        let read = window.call(ext::FONTS_READ, json!({ "id": folder, "file": "font.ttf", "offset": bytes.len() })).unwrap();
        use base64::Engine as _;
        let chunk = base64::engine::general_purpose::STANDARD.decode(read["dataBase64"].as_str().unwrap()).unwrap();
        if chunk.is_empty() {
            break;
        }
        bytes.extend(chunk);
    }
    assert_eq!(bytes, FONT);
    // Not a font: refused with the desktop's words, nothing stored, the blob gone all the same.
    let id = blob(&phone, "op-bad", "fake.otf", b"definitely not a font");
    let refused = phone.call(ext::FONTS_IMPORT, json!({ "opId": "op-bad", "blobId": id })).unwrap_err();
    assert_eq!(refused.message, "HIRD could not read a font in this file.");
    let id = blob(&phone, "op-txt", "notes.txt", FONT);
    let refused = phone.call(ext::FONTS_IMPORT, json!({ "opId": "op-txt", "blobId": id })).unwrap_err();
    assert_eq!(refused.message, "Choose a TTF, OTF, TTC or OTC font file.");
    // A blob stored for another operation is not this import's.
    let id = blob(&phone, "op-a", "a.ttf", FONT);
    assert!(phone.call(ext::FONTS_IMPORT, json!({ "opId": "op-b", "blobId": id })).is_err());
    assert_eq!(phone.call(ext::BLOB_LIST, json!({})).unwrap()["blobs"], json!([]));
    assert_eq!(window.call(ext::FONTS_LIST, json!({})).unwrap()["fonts"].as_array().unwrap().len(), 1);
    // Reading outside the store is refused.
    assert!(window.call(ext::FONTS_READ, json!({ "id": "..", "file": "font.ttf", "offset": 0 })).is_err());
    drop((phone, window));
    hub.shutdown();
}
