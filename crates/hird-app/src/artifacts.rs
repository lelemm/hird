//! P358. A card identifies a snapshot on its publisher's target. Its host action starts
//! only on a click, reads through upload/read, and materializes bytes off the UI thread.
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempPath};
use hird_core::{ThreadKey, client::Client, state::AppState};
use hird_protocol::GeneratedArtifact;

use crate::preview_controller::Browsers;

#[derive(Clone, Debug)]
pub(crate) struct ArtifactCard {
    pub worker: ThreadKey,
    pub artifact: GeneratedArtifact,
}

impl ArtifactCard {
    pub(crate) fn inline_image(&self) -> Option<crate::images::ImageSource> {
        (self.artifact.inline_preview == Some(true) && matches!(self.extension(), Ok("png" | "jpg" | "jpeg" | "gif" | "webp"))).then(||
            crate::images::ImageSource::Target(self.worker.target.clone(), self.artifact.upload_id.clone()))
    }

    pub(crate) fn publication_time(&self, zone: hird_core::time::Zone) -> Option<String> {
        use hird_core::time::{clock_in, date_in, secs};
        let at = secs(self.artifact.published_at.as_ref()?)?;
        Some(format!("{} · {}", date_in(at, zone), clock_in(at, zone)))
    }

    pub(crate) fn id(&self) -> String {
        format!(
            "artifact:{}:{}",
            self.worker.address(),
            self.artifact.upload_id
        )
    }

    pub(crate) fn dismissal_key(&self, viewing: &ThreadKey) -> String {
        format!("{}:{}", viewing.address(), self.id())
    }

    fn extension(&self) -> Result<&str, String> {
        let ext = self
            .artifact
            .name
            .rsplit_once('.')
            .map(|(_, s)| s)
            .unwrap_or("");
        [
            "docx", "xlsx", "pptx", "csv", "svg", "md", "markdown", "txt", "mmd", "mermaid", "pdf",
            "png", "jpg", "jpeg", "gif", "webp", "html", "htm",
        ]
        .into_iter()
        .find(|e| ext.eq_ignore_ascii_case(e))
        .ok_or_else(|| "Unsupported artifact format".into())
    }

    pub(crate) fn is_html(&self) -> bool {
        matches!(self.extension(), Ok("html" | "htm"))
    }

    pub(crate) fn actions(&self, browser: bool) -> Vec<(Command, &'static str)> {
        let mut actions = vec![(Command::Download, "Download…"), (Command::Open, "Open")];
        if browser
            && matches!(
                self.extension(),
                Ok("md"
                    | "markdown"
                    | "txt"
                    | "csv"
                    | "mmd"
                    | "mermaid"
                    | "pdf"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "webp"
                    | "html"
                    | "htm")
            )
        {
            actions.push((Command::Browser, "Open in integrated browser"));
        }
        if matches!(self.extension(), Ok("md" | "markdown")) {
            actions.push((Command::Markdown, "Open Markdown reader"));
        }
        if self.artifact.size <= 64 * 1024 && matches!(self.extension(), Ok("mmd" | "mermaid")) {
            actions.push((Command::Diagram, "Preview diagram"));
        }
        actions.push((Command::Dismiss, "Dismiss"));
        actions
    }
}

pub(crate) fn cards(state: &AppState, viewing: &ThreadKey, dismissed: &BTreeSet<String>) -> Vec<ArtifactCard> {
    state
        .threads
        .iter()
        .filter(|(key, rec)| {
            rec.summary
                .artifacts
                .as_ref()
                .is_some_and(|a| !a.is_empty())
                && (*key == viewing
                    || hird_core::copies::depth_below(state, key, viewing).is_some())
        })
        .flat_map(|(key, rec)| {
            rec.summary
                .artifacts
                .iter()
                .flatten()
                .cloned()
                .map(|artifact| ArtifactCard {
                    worker: key.clone(),
                    artifact,
                })
        })
        .filter(|card| !dismissed.contains(&card.dismissal_key(viewing)))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Command {
    Download,
    Open,
    Browser,
    Markdown,
    Diagram,
    Dismiss,
}

/// A verified immutable document, parsed off the UI thread.
pub(crate) struct MarkdownDocument {
    pub(crate) text: String,
    pub(crate) blocks: Vec<crate::markdown::Block>,
}

struct Transfer {
    token: u64,
    viewing: ThreadKey,
    card: ArtifactCard,
    command: Command,
    bytes: Vec<u8>,
    deadline: Instant,
}
enum ResultFile {
    Saved,
    Cancelled,
    Opened(NamedTempFile),
    Browser(ThreadKey, NamedTempFile, String),
    Diagram(String),
    Markdown(ThreadKey, String, MarkdownDocument),
}

pub(crate) struct Artifacts {
    serial: u64,
    transfer: Option<Transfer>,
    tx: mpsc::Sender<(String, Result<ResultFile, String>)>,
    rx: mpsc::Receiver<(String, Result<ResultFile, String>)>,
    pub status: BTreeMap<String, String>,
    pub diagrams: BTreeMap<String, String>,
    // Keep open documents available to their viewer for the lifetime of the window.
    opened: Vec<TempPath>,
}

impl Default for Artifacts {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            serial: 0,
            transfer: None,
            tx,
            rx,
            status: Default::default(),
            diagrams: Default::default(),
            opened: Vec::new(),
        }
    }
}

const TIMEOUT: Duration = Duration::from_secs(30);

impl Artifacts {
    pub(crate) fn start(
        &mut self,
        ctx: &egui::Context,
        client: &mut Client,
        viewing: ThreadKey,
        card: ArtifactCard,
        command: Command,
    ) {
        if self.transfer.is_some() {
            self.status
                .insert(card.id(), "A download is already in progress".into());
            return;
        }
        self.serial += 1;
        self.status.insert(card.id(), "Reading file…".into());
        client.read_artifact_chunk(
            self.serial,
            &card.worker.target,
            &card.artifact.upload_id,
            0,
        );
        self.transfer = Some(Transfer {
            token: self.serial,
            viewing,
            card,
            command,
            bytes: Vec::new(),
            deadline: Instant::now() + TIMEOUT,
        });
        ctx.request_repaint_after(TIMEOUT);
    }

    pub(crate) fn pump(
        &mut self,
        ctx: &egui::Context,
        client: &mut Client,
        browsers: &mut Browsers,
    ) {
        for (id, result) in self.rx.try_iter() {
            let message = match result {
                Err(e) => e,
                Ok(ResultFile::Cancelled) => String::new(),
                Ok(ResultFile::Saved) => "Downloaded".into(),
                Ok(ResultFile::Markdown(key, name, source)) => {
                    browsers.open_markdown(&key, name, source);
                    String::new()
                }
                Ok(ResultFile::Diagram(source)) => {
                    self.diagrams.insert(id.clone(), source);
                    String::new()
                }
                Ok(ResultFile::Opened(file)) => {
                    self.opened.push(file.into_temp_path());
                    "Opened".into()
                }
                Ok(ResultFile::Browser(key, file, name)) => {
                    match browsers.artifact(client, &key, file.path(), name) {
                        Ok(()) => {
                            self.opened.push(file.into_temp_path());
                            String::new()
                        }
                        Err(e) => e,
                    }
                }
            };
            self.status.insert(id, message);
        }
        for (token, reply) in std::mem::take(&mut client.artifact_chunks) {
            if !self.transfer.as_ref().is_some_and(|t| t.token == token) {
                continue;
            }
            let mut t = self.transfer.take().expect("matched transfer");
            match reply.and_then(|r| {
                if r.present && r.size != t.card.artifact.size {
                    return Err("The snapshot size does not match its card".into());
                }
                crate::images::append_chunk(r, &mut t.bytes)
            }) {
                Err(e) => {
                    self.status.insert(t.card.id(), e);
                }
                Ok(true) => {
                    client.read_artifact_chunk(
                        token,
                        &t.card.worker.target,
                        &t.card.artifact.upload_id,
                        t.bytes.len() as u64,
                    );
                    t.deadline = Instant::now() + TIMEOUT;
                    self.transfer = Some(t);
                    ctx.request_repaint_after(TIMEOUT);
                }
                Ok(false) => {
                    let tx = self.tx.clone();
                    let wake = ctx.clone();
                    let id = t.card.id();
                    let error_id = id.clone();
                    if let Err(e) = std::thread::Builder::new()
                        .name("hird-artifact".into())
                        .spawn(move || {
                            let _ = tx.send((id, materialize(t)));
                            wake.request_repaint();
                        })
                    {
                        self.status.insert(error_id, e.to_string());
                    }
                }
            }
        }
        if self
            .transfer
            .as_ref()
            .is_some_and(|t| t.deadline <= Instant::now())
            && let Some(t) = self.transfer.take()
        {
            self.status
                .insert(t.card.id(), "Timed out reading the file".into());
        }
    }
}

fn materialize(t: Transfer) -> Result<ResultFile, String> {
    let ext = t.card.extension()?;
    let expected = format!("u_artifact_{ext}_{:x}", Sha256::digest(&t.bytes));
    if t.card.artifact.upload_id.as_str() != expected {
        return Err("Artifact checksum mismatch".into());
    }
    if t.command == Command::Markdown {
        return String::from_utf8(t.bytes)
            .map(|text| {
                let blocks = crate::markdown::parse(&text);
                ResultFile::Markdown(t.viewing, t.card.artifact.name, MarkdownDocument { text, blocks })
            })
            .map_err(|e| e.to_string());
    }
    if t.command == Command::Diagram {
        return String::from_utf8(t.bytes)
            .map(ResultFile::Diagram)
            .map_err(|e| e.to_string());
    }
    let name = t.card.artifact.name.split(['/', '\\']).next_back().unwrap_or("artifact");
    if t.command == Command::Download {
        let saved = crate::platform::save_with(name, None, |path| {
            let parent = path.parent().ok_or_else(|| std::io::Error::other("Missing destination directory"))?;
            let mut file = NamedTempFile::new_in(parent)?;
            file.write_all(&t.bytes)?;
            file.persist(path)?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        return Ok(if saved { ResultFile::Saved } else { ResultFile::Cancelled });
    }
    let suffix = if t.command == Command::Browser
        && matches!(ext, "md" | "markdown" | "mmd" | "mermaid" | "csv")
    {
        "txt"
    } else {
        ext
    };
    let mut file = tempfile::Builder::new()
        .prefix("HIRD-document-")
        .suffix(&format!(".{suffix}"))
        .tempfile()
        .map_err(|e| e.to_string())?;
    file.write_all(&t.bytes).map_err(|e| e.to_string())?;
    if t.command == Command::Browser {
        return Ok(ResultFile::Browser(t.viewing, file, name.to_owned()));
    }
    open(file.path()).map_err(|e| e.to_string())?;
    Ok(ResultFile::Opened(file))
}

#[cfg(not(feature = "desktop"))]
fn open(file: &Path) -> std::io::Result<()> {
    crate::platform::open_document(file)
}

#[cfg(all(windows, feature = "desktop"))]
fn open(file: &Path) -> std::io::Result<()> {
    hird_winsys::open_document(file)
}

#[cfg(all(not(windows), feature = "desktop"))]
fn open(file: &Path) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if std::process::Command::new(opener)
        .arg(file)
        .status()?
        .success()
    {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "The host could not open this document",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_browser_and_diagram_actions_follow_format_and_size() {
        let mut card = ArtifactCard {
            worker: hird_core::demo::threads::index(),
            artifact: GeneratedArtifact {
                inline_preview: None,
                name: "sample.md".into(),
                upload_id: "test".into(),
                title: "Report".into(),
                size: 10,
                published_at: None,
            },
        };
        for (name, size, browser, diagram) in [
            ("diagram.mmd", 65_536, true, true),
            ("diagram.MERMAID", 65_537, true, false),
            ("report.md", 300, true, false),
            ("report.MARKDOWN", 300, true, false),
            ("runbook.html", 300, true, false),
            ("runbook.HTM", 300, true, false),
            ("data.csv", 10, true, false),
            ("plot.SVG", 10, false, false),
            ("report.docx", 100, false, false),
        ] {
            card.artifact.name = name.into();
            card.artifact.size = size;
            let has = |command| {
                card.actions(true)
                    .iter()
                    .any(|(action, _)| *action == command)
            };
            assert_eq!(has(Command::Browser), browser);
            assert_eq!(has(Command::Diagram), diagram);
            assert_eq!(has(Command::Markdown), name.to_ascii_lowercase().ends_with(".md") || name.to_ascii_lowercase().ends_with(".markdown"));
            assert_eq!(card.actions(false).iter().any(|(c, _)| *c == Command::Markdown), has(Command::Markdown));
            assert!(
                !card
                    .actions(false)
                    .iter()
                    .any(|(action, _)| *action == Command::Browser)
            );
        }
    }

    #[test]
    fn markdown_snapshot_opens_a_local_read_only_tab() {
        let key = hird_core::demo::threads::notes();
        let source = "# Report\n\n**Verified**";
        let bytes = source.as_bytes().to_vec();
        let card = ArtifactCard {
            worker: hird_core::demo::threads::index(),
            artifact: GeneratedArtifact {
                inline_preview: None,
                upload_id: format!("u_artifact_md_{:x}", Sha256::digest(&bytes)).into(),
                name: "report.md".into(),
                title: "Report".into(),
                size: bytes.len() as u64,
                published_at: None,
            },
        };
        let transfer = |bytes| Transfer {
            token: 1,
            viewing: key.clone(),
            card: card.clone(),
            command: Command::Markdown,
            bytes,
            deadline: Instant::now(),
        };
        assert!(materialize(transfer(vec![1])).is_err());
        let Ok(ResultFile::Markdown(viewing, name, text)) = materialize(transfer(bytes)) else {
            panic!("expected verified markdown");
        };
        assert_eq!(viewing, key);
        let mut browsers = Browsers::default();
        let id = browsers.open_markdown(&viewing, name, text);
        let tab = browsers.tab(&viewing, id).unwrap();
        assert_eq!(tab.kind, crate::file_pane::TabKind::Markdown);
        assert_eq!(tab.title, "report.md");
        assert_eq!(tab.markdown.as_ref().map(|doc| doc.text.as_str()), Some(source));
        assert_eq!(tab.markdown.as_ref().unwrap().blocks.len(), 2);
        assert!(!tab.markdown_raw);
        assert_eq!(browsers.areas[&viewing].active, id);
        browsers.close(&viewing, id);
        assert!(browsers.tab(&viewing, id).is_none());
    }

    #[test]
    fn artifact_snapshot_verification_precedes_materialization() {
        let key = hird_core::demo::threads::notes();
        let bytes = "<p>Relatório</p>".as_bytes().to_vec();
        for (ext, suffix) in [("md", "txt"), ("html", "html"), ("htm", "htm")] {
            let artifact = GeneratedArtifact {
                inline_preview: None,
                upload_id: format!("u_artifact_{ext}_{:x}", Sha256::digest(&bytes)).into(),
                title: "Report".into(),
                name: format!("report.{ext}"),
                size: bytes.len() as u64,
                published_at: None,
            };
            let transfer = |bytes| Transfer {
                token: 1,
                viewing: key.clone(),
                card: ArtifactCard { worker: key.clone(), artifact: artifact.clone() },
                command: Command::Browser,
                bytes,
                deadline: Instant::now(),
            };
            assert!(materialize(transfer(vec![1])).is_err());
            let Ok(ResultFile::Browser(_, file, name)) = materialize(transfer(bytes.clone())) else {
                panic!("expected browser document");
            };
            assert_eq!(name, artifact.name);
            assert_eq!(file.path().extension().unwrap(), suffix);
            assert_eq!(std::fs::read(file.path()).unwrap(), bytes);
        }
    }
}

#[cfg(test)]
mod stored_dismissal_tests {
    /// What the phone gets from `hub/uiState/get` after a restart is applied like the cache
    /// file's: a card dismissed before stays dismissed.
    #[test]
    fn stored_dismissals_hide_their_cards_after_a_restart() {
        let ctx = egui::Context::default();
        let mut app = crate::app::tests::demo_app(&ctx);
        app.apply(vec![crate::app::Action::Scene(hird_core::demo::Scene::SidePanes)]);
        app.pump_demo();
        let users = hird_core::demo::threads::users();
        let shown = super::cards(&app.client.state, &users, &app.ui.dismissed_artifacts);
        assert_eq!(shown.len(), 2);
        let key = shown[0].dismissal_key(&users);
        // A fresh window, as after reopening HIRD: nothing dismissed until the stored choices arrive.
        let mut app = crate::app::tests::demo_app(&ctx);
        app.apply(vec![crate::app::Action::Scene(hird_core::demo::Scene::SidePanes)]);
        app.pump_demo();
        assert_eq!(super::cards(&app.client.state, &users, &app.ui.dismissed_artifacts).len(), 2);
        app.apply_stored_prefs(&[(hird_core::prefs::keys::DISMISSED_ARTIFACTS.to_owned(), serde_json::json!([key]))]);
        let left = super::cards(&app.client.state, &users, &app.ui.dismissed_artifacts);
        assert_eq!(left.len(), 1);
        assert_ne!(left[0].dismissal_key(&users), key);
    }
}
