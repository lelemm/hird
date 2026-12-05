//! Themes and fonts imported through the hub (P445), from any client: the hub validates and
//! stores them where an import on its own computer goes, so every client sees them.
//!
//! - A theme's text goes in one `hub/themes/import`; the hub answers the stored `theme` choice
//!   and tells every client (`hub/uiState/changed`).
//! - A font's bytes go to the draft blob store first, under `import/<opId>`, as a pasted
//!   image's do (`hub/drafts/blob/*`), then `hub/fonts/import` stores them. `hub/fonts/changed`
//!   then has every client list the fonts again and copy the ones it lacks
//!   (`hub/fonts/list`, `hub/fonts/read`).
//!
//! Each import carries an operation id and ends in exactly one [`ImportOutcome`]. One whose
//! answer was lost with the connection is [`ImportFailure::uncertain`]: shown, never sent again
//! by HIRD (invariant 10). A failure before the final request is certain: nothing was stored.

use serde_json::{Value, json};
use hird_protocol::rpc::{ErrorCode, ErrorObject};

use super::{Call, Client, hub_names};

/// What an import came to.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportOutcome {
    /// The token [`Client::import_theme`] or [`Client::import_font`] returned.
    pub token: u64,
    /// The hub's answer: the stored `theme` choice (`{key, value}`) or the stored font
    /// (`{id, file, size}`).
    pub result: Result<Value, ImportFailure>,
}

/// Why an import did not complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportFailure {
    /// To show as-is.
    pub message: String,
    /// The connection went before the hub answered: it may have been stored.
    pub uncertain: bool,
}

/// A font the hub keeps (`hub/fonts/list`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct HubFont {
    /// Its folder: the file's SHA-256.
    pub id: String,
    /// Its file in the folder.
    pub file: String,
    /// Bytes.
    pub size: u64,
    /// The families in it, for a client that lists it without copying it.
    #[serde(default)]
    pub families: Vec<String>,
}

#[derive(Debug, Default)]
pub(super) struct Imports {
    next: u64,
    /// Imports that have their outcome: each gets exactly one, and a font's later steps are
    /// then ignored (its blob dropped).
    ended: std::collections::HashSet<u64>,
    done: Vec<ImportOutcome>,
    /// The hub's font list, once asked and answered.
    fonts: Option<Result<Vec<HubFont>, String>>,
    /// Font pieces read: `(id, offset, bytes or why not)`.
    pieces: Vec<(String, u64, Result<Value, String>)>,
    /// The hub's fonts may have changed since they were last listed (attached, or
    /// `hub/fonts/changed`).
    fonts_changed: bool,
}

/// The message for a lost answer to the request that stores the import.
fn uncertain(what: &str) -> String {
    format!("The connection to the hub was lost before it confirmed the {what}. It may have been imported: check the list before importing it again.")
}

impl Client {
    fn next_import(&mut self) -> u64 {
        self.imports.next += 1;
        self.imports.next
    }

    /// Import a theme file's text through the hub. Returns the token its outcome carries.
    pub fn import_theme(&mut self, json: &str) -> u64 {
        let token = self.next_import();
        let op = self.op_id();
        self.request(hub_names::THEMES_IMPORT, json!({ "opId": op, "json": json }), Call::ImportTheme(token));
        token
    }

    /// Import a font file through the hub: `name` is its file name (the extension counts),
    /// `chunks` its bytes in base64 pieces of at most
    /// [`crate::attachments::BLOB_CHUNK_MAX`] bytes (made off the UI thread).
    pub fn import_font(&mut self, name: &str, size: u64, chunks: Vec<String>) -> u64 {
        let token = self.next_import();
        let op = self.op_id();
        let params = json!({ "draft": format!("import/{}", op.as_str()), "name": name, "size": size });
        self.request(hub_names::BLOB_BEGIN, params, Call::ImportBlobBegin { token, op, chunks });
        token
    }

    /// Finished imports, oldest first.
    pub fn take_import_outcomes(&mut self) -> Vec<ImportOutcome> {
        std::mem::take(&mut self.imports.done)
    }

    /// Whether the hub's fonts may have changed since [`Self::list_hub_fonts`] last ran.
    pub fn hub_fonts_changed(&mut self) -> bool {
        std::mem::take(&mut self.imports.fonts_changed)
    }

    /// Ask the hub which fonts it keeps; the answer comes from [`Self::take_hub_fonts`].
    pub fn list_hub_fonts(&mut self) {
        if !self.pending.values().any(|c| *c == Call::FontsList) {
            self.request(hub_names::FONTS_LIST, json!({}), Call::FontsList);
        }
    }

    /// The hub's font list, once it has answered.
    pub fn take_hub_fonts(&mut self) -> Option<Result<Vec<HubFont>, String>> {
        self.imports.fonts.take()
    }

    /// Read the piece of a hub font that starts at `offset`; it comes from
    /// [`Self::take_font_pieces`].
    pub fn read_hub_font(&mut self, font: &HubFont, offset: u64) {
        let params = json!({ "id": font.id, "file": font.file, "offset": offset });
        self.request(hub_names::FONTS_READ, params, Call::FontRead { id: font.id.clone(), offset });
    }

    /// Font pieces read: `(id, offset, {dataBase64, size} or why not)`.
    pub fn take_font_pieces(&mut self) -> Vec<(String, u64, Result<Value, String>)> {
        std::mem::take(&mut self.imports.pieces)
    }

    pub(super) fn hub_fonts_may_have_changed(&mut self) {
        self.imports.fonts_changed = true;
    }

    fn import_done(&mut self, token: u64, result: Result<Value, ImportFailure>) {
        if self.imports.ended.insert(token) {
            self.imports.done.push(ImportOutcome { token, result });
        }
    }

    /// A step of a font's blob failed: the import ends here, certain (nothing was stored).
    fn import_step_failed(&mut self, token: u64, error: &ErrorObject) {
        let message = if error.code == ErrorCode::OutcomeUnknown {
            "The connection to the hub was lost while the font was sent. It was not imported.".to_owned()
        } else {
            error.message.clone()
        };
        self.import_done(token, Err(ImportFailure { message, uncertain: false }));
    }

    pub(super) fn on_import_result(&mut self, call: Call, result: Value) {
        match call {
            Call::ImportTheme(token) | Call::ImportFont(token) => self.import_done(token, Ok(result)),
            Call::ImportBlobBegin { token, op, chunks } => {
                let Some(blob_id) = result.get("blobId").and_then(Value::as_str).map(str::to_owned) else {
                    let error = ErrorObject::new(ErrorCode::InternalError, "The hub did not start storing the font.");
                    return self.import_step_failed(token, &error);
                };
                let mut offset = 0u64;
                for chunk in chunks {
                    let len = super::uploads::decoded_len(&chunk);
                    let params = json!({ "blobId": blob_id, "offset": offset, "dataBase64": chunk });
                    self.request(hub_names::BLOB_APPEND, params, Call::ImportBlobStep(token));
                    offset += len;
                }
                self.request(hub_names::BLOB_END, json!({ "blobId": blob_id }), Call::ImportBlobEnd { token, op });
            }
            Call::ImportBlobStep(_) => {}
            Call::ImportBlobEnd { token, op } => {
                let Some(blob_id) = result.get("blobId").and_then(Value::as_str) else { return };
                if self.imports.ended.contains(&token) {
                    // A piece was refused (and said so): drop what was stored.
                    self.request(hub_names::BLOB_DELETE, json!({ "blobId": blob_id }), Call::Ignore);
                    return;
                }
                self.request(hub_names::FONTS_IMPORT, json!({ "opId": op, "blobId": blob_id }), Call::ImportFont(token));
            }
            Call::FontsList => {
                let fonts = result.get("fonts").cloned().map(serde_json::from_value::<Vec<HubFont>>);
                self.imports.fonts = Some(match fonts {
                    Some(Ok(fonts)) => Ok(fonts),
                    _ => Err("The hub's font list could not be read.".into()),
                });
            }
            Call::FontRead { id, offset } => self.imports.pieces.push((id, offset, Ok(result))),
            _ => {}
        }
    }

    pub(super) fn on_import_error(&mut self, call: Call, error: &ErrorObject) {
        match call {
            Call::ImportTheme(token) | Call::ImportFont(token) => {
                let what = if matches!(call, Call::ImportTheme(_)) { "theme" } else { "font" };
                let failure = if error.code == ErrorCode::OutcomeUnknown {
                    ImportFailure { message: uncertain(what), uncertain: true }
                } else {
                    ImportFailure { message: error.message.clone(), uncertain: false }
                };
                self.import_done(token, Err(failure));
            }
            Call::ImportBlobBegin { token, .. } | Call::ImportBlobStep(token) | Call::ImportBlobEnd { token, .. } => {
                self.import_step_failed(token, error);
            }
            Call::FontsList => self.imports.fonts = Some(Err(error.message.clone())),
            Call::FontRead { id, offset } => self.imports.pieces.push((id, offset, Err(error.message.clone()))),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use hird_protocol::ClientId;
    use hird_protocol::rpc::{Message, RpcId};

    use super::*;
    use crate::link::HubLink;

    struct Mock(Rc<RefCell<Vec<Message>>>);

    impl HubLink for Mock {
        fn send(&mut self, message: Message) {
            self.0.borrow_mut().push(message);
        }
        fn poll(&mut self) -> Option<Message> {
            None
        }
    }

    fn client() -> (Client, Rc<RefCell<Vec<Message>>>) {
        let wire = Rc::new(RefCell::new(Vec::new()));
        (Client::new(Box::new(Mock(wire.clone())), "b", ClientId::new("w")), wire)
    }

    /// Every request named `method` sent so far: `(id, params)`.
    fn sent(wire: &Rc<RefCell<Vec<Message>>>, method: &str) -> Vec<(RpcId, Value)> {
        wire.borrow()
            .iter()
            .filter_map(|m| match m {
                Message::Request { id, method: m, params } if m == method => Some((id.clone(), params.clone())),
                _ => None,
            })
            .collect()
    }

    fn last(wire: &Rc<RefCell<Vec<Message>>>, method: &str) -> (RpcId, Value) {
        sent(wire, method).pop().unwrap_or_else(|| panic!("{method} was not sent"))
    }

    fn answer(c: &mut Client, id: RpcId, result: Value) {
        c.handle(Message::Response { id, result });
    }

    fn fail(c: &mut Client, id: RpcId, error: ErrorObject) {
        c.handle(Message::Error { id: Some(id), error });
    }

    #[test]
    fn a_font_goes_through_a_blob_then_one_import_and_a_lost_answer_is_uncertain() {
        let (mut c, wire) = client();
        let token = c.import_font("Mono.ttf", 5, vec!["aGVsbG8=".into()]);
        let (id, begin) = last(&wire, hub_names::BLOB_BEGIN);
        let op = begin["draft"].as_str().unwrap().strip_prefix("import/").expect("an import's blob key").to_owned();
        assert_eq!(begin["name"], "Mono.ttf");
        answer(&mut c, id, json!({ "blobId": "b_1" }));
        let (id, append) = last(&wire, hub_names::BLOB_APPEND);
        assert_eq!(append, json!({ "blobId": "b_1", "offset": 0, "dataBase64": "aGVsbG8=" }));
        answer(&mut c, id, json!({ "received": 5 }));
        let (id, _) = last(&wire, hub_names::BLOB_END);
        answer(&mut c, id, json!({ "blobId": "b_1", "size": 5 }));
        let (_, import) = last(&wire, hub_names::FONTS_IMPORT);
        assert_eq!(import, json!({ "opId": op, "blobId": "b_1" }));
        assert!(c.take_import_outcomes().is_empty());
        c.connection_lost();
        let outcome = c.take_import_outcomes();
        assert_eq!(outcome.len(), 1);
        assert_eq!(outcome[0].token, token);
        assert!(outcome[0].result.as_ref().unwrap_err().uncertain);
        // Shown, never sent again by itself (invariant 10).
        c.pump();
        assert_eq!(sent(&wire, hub_names::FONTS_IMPORT).len(), 1);
    }

    #[test]
    fn a_refused_piece_ends_the_import_once_certain_and_drops_the_blob() {
        let (mut c, wire) = client();
        let token = c.import_font("Mono.ttf", 10, vec!["aGVsbG8=".into(), "aGVsbG8=".into()]);
        let (id, _) = last(&wire, hub_names::BLOB_BEGIN);
        answer(&mut c, id, json!({ "blobId": "b_2" }));
        let appends = sent(&wire, hub_names::BLOB_APPEND);
        assert_eq!(appends.len(), 2);
        assert_eq!(appends[1].1["offset"], 5);
        fail(&mut c, appends[0].0.clone(), ErrorObject::new(ErrorCode::InvalidParams, "too big"));
        fail(&mut c, appends[1].0.clone(), ErrorObject::new(ErrorCode::InvalidParams, "no blob"));
        let (id, _) = last(&wire, hub_names::BLOB_END);
        answer(&mut c, id, json!({ "blobId": "b_2" }));
        assert!(sent(&wire, hub_names::FONTS_IMPORT).is_empty());
        assert_eq!(last(&wire, hub_names::BLOB_DELETE).1, json!({ "blobId": "b_2" }));
        let failure = ImportFailure { message: "too big".into(), uncertain: false };
        assert_eq!(c.take_import_outcomes(), vec![ImportOutcome { token, result: Err(failure) }]);
    }

    #[test]
    fn a_connection_lost_while_a_font_is_sent_is_a_certain_failure() {
        let (mut c, wire) = client();
        c.import_font("Mono.ttf", 5, vec!["aGVsbG8=".into()]);
        let (id, _) = last(&wire, hub_names::BLOB_BEGIN);
        answer(&mut c, id, json!({ "blobId": "b_3" }));
        c.connection_lost();
        let outcome = c.take_import_outcomes();
        assert_eq!(outcome.len(), 1, "{outcome:?}");
        assert!(!outcome[0].result.as_ref().unwrap_err().uncertain);
    }

    #[test]
    fn a_theme_is_one_request_and_its_refusal_is_shown_as_the_hub_wrote_it() {
        let (mut c, wire) = client();
        let token = c.import_theme("{\"name\":\"Harbor\",\"colors\":{}}");
        let (id, request) = last(&wire, hub_names::THEMES_IMPORT);
        assert_eq!(request["json"], "{\"name\":\"Harbor\",\"colors\":{}}");
        assert!(request["opId"].is_string());
        fail(&mut c, id, ErrorObject::new(ErrorCode::InvalidParams, "A theme with this name already exists."));
        let failure = ImportFailure { message: "A theme with this name already exists.".into(), uncertain: false };
        assert_eq!(c.take_import_outcomes(), vec![ImportOutcome { token, result: Err(failure) }]);
    }

    #[test]
    fn fonts_are_listed_again_after_attaching_and_when_the_hub_says_they_changed() {
        let (mut c, _wire) = client();
        assert!(!c.hub_fonts_changed());
        c.handle(Message::notification(hub_names::FONTS_CHANGED, json!({})));
        assert!(c.hub_fonts_changed());
        assert!(!c.hub_fonts_changed());
    }
}
