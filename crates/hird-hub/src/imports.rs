//! Themes and fonts imported from any client, stored by the hub exactly as an import on the
//! hub's own computer stores them, so every client sees them (P445).
//!
//! The validation here is the desktop's: [`store_font`] is what the window's **Import font…**
//! runs too, and [`import_theme`] uses the theme rules in `hird_protocol::themes`. Skill folders
//! need nothing here: a client sends the bundle with `hub/catalog/skill/save`, which the hub
//! already validates (P370).
//!
//! | What | Where | Every client |
//! | --- | --- | --- |
//! | Theme | the `theme` window choice in the cache's `ui_state` | `hub/uiState/changed` |
//! | Font | `<data>/fonts/<sha256>/font.<ext>` | `hub/fonts/changed`; a client on another computer copies it with `hub/fonts/read` |

use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;

use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use hird_protocol::themes::{Catalog, Theme};

use crate::protocol::{BLOB_CHUNK_MAX, FontReadParams, FontReadResult, HubFont};

/// The window choice a theme import changes.
pub const THEME_KEY: &str = "theme";

/// The largest font file (as the desktop's Import font…).
pub const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;

/// The files a font folder may hold. An OpenType collection (`.otc`) is stored as `.ttc`:
/// Android finds collections by that extension.
const FONT_FILES: [&str; 3] = ["font.ttf", "font.otf", "font.ttc"];

/// The extension a font named `name` is stored under, or the desktop's refusal.
pub fn font_extension(name: &str) -> Result<&'static str, String> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "ttf" => Ok("ttf"),
        "otf" => Ok("otf"),
        "ttc" | "otc" => Ok("ttc"),
        _ => Err("Choose a TTF, OTF, TTC or OTC font file.".into()),
    }
}

/// Validates a font file and keeps it in `root` as `<sha256>/font.<ext>`. Importing the same
/// bytes again answers the same font and writes nothing.
pub fn store_font(root: &Path, name: &str, bytes: &[u8]) -> Result<HubFont, String> {
    let ext = font_extension(name)?;
    if bytes.len() as u64 > MAX_FONT_BYTES {
        return Err("Font files can be up to 64 MiB.".into());
    }
    let families = families(bytes);
    if families.is_empty() {
        return Err("HIRD could not read a font in this file.".into());
    }
    let id = format!("{:x}", Sha256::digest(bytes));
    let folder = root.join(&id);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let file = format!("font.{ext}");
    let dest = folder.join(&file);
    if !dest.is_file() {
        let mut temporary = tempfile::NamedTempFile::new_in(&folder).map_err(|e| e.to_string())?;
        temporary.write_all(bytes).map_err(|e| e.to_string())?;
        temporary.persist(&dest).map_err(|e| e.to_string())?;
    }
    Ok(HubFont { id, file, size: bytes.len() as u64, families })
}

/// The families in a font file, as the window's font list names them (each face's first
/// family, once each); empty when it holds no font.
fn families(bytes: &[u8]) -> Vec<String> {
    let mut db = fontdb::Database::new();
    db.load_font_source(fontdb::Source::Binary(std::sync::Arc::new(bytes.to_vec())));
    let mut names: Vec<String> = Vec::new();
    for face in db.faces() {
        if let Some((name, _)) = face.families.first()
            && !names.contains(name)
        {
            names.push(name.clone());
        }
    }
    names
}

fn font_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The fonts in `root`, by id. Anything else in it is ignored.
pub fn list_fonts(root: &Path) -> Vec<HubFont> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut fonts: Vec<HubFont> = entries
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok().filter(|id| font_id(id))?;
            FONT_FILES.iter().find_map(|file| {
                let bytes = std::fs::read(entry.path().join(file)).ok()?;
                Some(HubFont { id: id.clone(), file: (*file).to_owned(), size: bytes.len() as u64, families: families(&bytes) })
            })
        })
        .collect();
    fonts.sort_by(|a, b| a.id.cmp(&b.id));
    fonts
}

/// At most [`BLOB_CHUNK_MAX`] bytes of an imported font from `offset`. Only a listed font's
/// file can be read.
pub fn read_font(root: &Path, p: &FontReadParams) -> Result<FontReadResult, String> {
    if !font_id(&p.id) || !FONT_FILES.contains(&p.file.as_str()) {
        return Err("No such font.".into());
    }
    let mut file = std::fs::File::open(root.join(&p.id).join(&p.file)).map_err(|_| "No such font.".to_owned())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    file.seek(SeekFrom::Start(p.offset.min(size))).map_err(|e| e.to_string())?;
    let mut chunk = Vec::new();
    file.take(BLOB_CHUNK_MAX as u64).read_to_end(&mut chunk).map_err(|e| e.to_string())?;
    Ok(FontReadResult { data_base64: base64::engine::general_purpose::STANDARD.encode(chunk), size })
}

/// The stored `theme` choice after importing `json` into it, selected, as the desktop's
/// **Import JSON…** does. `stored` is the current value (absent, a mode name, or
/// `{mode, catalog}`). A theme with the name of a different stored one is refused and the
/// stored one kept; the same theme again (an import sent twice) is only selected.
pub fn import_theme(stored: Option<&Value>, json: &str) -> Result<Value, String> {
    let theme = Theme::parse(json.as_bytes())?;
    let mut catalog = stored
        .and_then(|v| v.get("catalog"))
        .and_then(|c| serde_json::from_value::<Catalog>(c.clone()).ok())
        .unwrap_or_default();
    let name = theme.name.clone();
    if catalog.entries.get(&name) != Some(&theme) {
        catalog.import(theme, false)?;
    }
    catalog.selected = name;
    Ok(json!({ "mode": "custom", "catalog": catalog }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] = include_bytes!("../../hird-app/assets/fonts/CaskaydiaCoveNerdFontMono-Regular.ttf");

    #[test]
    fn a_font_is_validated_like_the_desktop_and_stored_once_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("fonts");
        assert_eq!(store_font(&root, "notes.txt", FONT).unwrap_err(), "Choose a TTF, OTF, TTC or OTC font file.");
        assert_eq!(store_font(&root, "fake.ttf", b"not a font").unwrap_err(), "HIRD could not read a font in this file.");
        let font = store_font(&root, "Mono.TTF", FONT).unwrap();
        assert_eq!(font.file, "font.ttf");
        assert_eq!(font.families.len(), 1);
        assert!(font.families[0].contains("Caskaydia"), "{:?}", font.families);
        assert_eq!(font.size, FONT.len() as u64);
        assert_eq!(std::fs::read(root.join(&font.id).join("font.ttf")).unwrap(), FONT);
        assert_eq!(store_font(&root, "again.ttf", FONT).unwrap(), font);
        assert_eq!(font_extension("Set.otc").unwrap(), "ttc");
        std::fs::create_dir_all(root.join("not-a-font")).unwrap();
        assert_eq!(list_fonts(&root), vec![font]);
        assert!(list_fonts(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn a_font_larger_than_the_desktop_accepts_is_refused_before_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![0u8; usize::try_from(MAX_FONT_BYTES).unwrap() + 1];
        assert_eq!(store_font(dir.path(), "big.otf", &big).unwrap_err(), "Font files can be up to 64 MiB.");
        assert!(list_fonts(dir.path()).is_empty());
    }

    #[test]
    fn reading_a_font_goes_in_bounded_chunks_and_only_inside_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let font = store_font(dir.path(), "a.ttf", FONT).unwrap();
        let mut bytes = Vec::new();
        loop {
            let read = read_font(dir.path(), &FontReadParams { id: font.id.clone(), file: font.file.clone(), offset: bytes.len() as u64 }).unwrap();
            let chunk = base64::engine::general_purpose::STANDARD.decode(read.data_base64).unwrap();
            assert!(chunk.len() <= BLOB_CHUNK_MAX);
            assert_eq!(read.size, FONT.len() as u64);
            if chunk.is_empty() {
                break;
            }
            bytes.extend(chunk);
        }
        assert_eq!(bytes, FONT);
        for (id, file) in [("../etc", "font.ttf"), (font.id.as_str(), "../../x"), (font.id.as_str(), "font.otf")] {
            let p = FontReadParams { id: id.into(), file: file.into(), offset: 0 };
            assert!(read_font(dir.path(), &p).is_err(), "{id} {file}");
        }
    }

    #[test]
    fn a_theme_import_is_validated_selected_and_never_replaces_another() {
        let harbor = r##"{"name":"Harbor","colors":{"bg":"#131F2B"}}"##;
        let first = import_theme(None, harbor).unwrap();
        assert_eq!(first["mode"], "custom");
        assert_eq!(first["catalog"]["selected"], "Harbor");
        // Sent twice (the first answer was lost): the same library.
        assert_eq!(import_theme(Some(&first), harbor).unwrap(), first);
        let dawn = r##"{"name":"Dawn","base":"light","colors":{}}"##;
        let both = import_theme(Some(&json!("dark")), dawn).and_then(|_| import_theme(Some(&first), dawn)).unwrap();
        assert_eq!(both["catalog"]["selected"], "Dawn");
        assert_eq!(both["catalog"]["entries"].as_object().unwrap().len(), 2);
        let other = r##"{"name":"Harbor","colors":{"bg":"#000000"}}"##;
        assert!(import_theme(Some(&both), other).unwrap_err().contains("already exists"));
        for bad in [r#"{"name":"Dark","colors":{}}"#, r##"{"name":"X","colors":{"nope":"#000000"}}"##, r#"{"name":"X","colors":{"bg":"red"}}"#, "not json"] {
            assert!(import_theme(None, bad).is_err(), "{bad}");
        }
        let huge = format!(r#"{{"name":"Big","colors":{{}},"pad":"{}"}}"#, "x".repeat(17 * 1024));
        assert_eq!(import_theme(None, &huge).unwrap_err(), "Theme JSON exceeds 16 KiB.");
    }
}
