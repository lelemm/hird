//! The in-app updater's decisions (D136, D145, docs/install.md#updating): what a manifest
//! says, whether a release is newer, what to do with a downloaded update at start, when to
//! check again, and how often to show download progress. The window's updater handles
//! network and file work.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The manifest format this build reads. A manifest of another schema is ignored (no update
/// is offered), so a format change must bump it only when old readers cannot use the new one.
pub const MANIFEST_SCHEMA: u32 = 1;

/// The manifest's asset name in every release.
pub const MANIFEST_NAME: &str = "manifest.json";

/// A release's `manifest.json`, written by `scripts/make-manifest.mjs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub schema: u32,
    /// The app's version, without the build id (`0.1.0`).
    pub version: String,
    /// The build id every artefact of the release carries (D135).
    pub build: u64,
    /// The release's git tag.
    pub tag: String,
    /// When the release was made (ISO 8601, UTC).
    pub released_at: String,
    pub artifacts: Vec<Artifact>,
}

/// One file of a release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    /// Its asset name in the release.
    pub name: String,
    /// The release component, such as `installer`, `android` or `hub-linux-x86_64`.
    pub component: String,
    /// Its own version with the build id: `<version>+<build>`.
    pub version: String,
    pub size: u64,
    /// SHA-256 of its bytes, lower-case hex.
    pub sha256: String,
    pub url: String,
}

/// The component name of the installer in a manifest.
pub const INSTALLER: &str = "installer";

impl Manifest {
    /// Parses and checks a manifest: the schema this build reads, a build number,
    /// and well-formed sizes and hashes. Callers require their own component.
    pub fn parse(text: &str) -> Result<Self, String> {
        let m: Self = serde_json::from_str(text).map_err(|e| format!("not a release manifest: {e}"))?;
        if m.schema != MANIFEST_SCHEMA {
            return Err(format!("manifest schema {} is not one this build reads ({MANIFEST_SCHEMA})", m.schema));
        }
        if m.build == 0 {
            return Err("the manifest has no build number".into());
        }
        for a in &m.artifacts {
            if !is_sha256(&a.sha256) {
                return Err(format!("{}: not a SHA-256", a.name));
            }
            if a.size == 0 {
                return Err(format!("{}: empty", a.name));
            }
            if a.name.is_empty() || a.name.contains(['/', '\\']) || a.name.starts_with('.') {
                return Err(format!("{:?}: not a file name", a.name));
            }
        }
        Ok(m)
    }

    /// The installer artefact.
    pub fn installer(&self) -> Option<&Artifact> {
        self.component(INSTALLER)
    }

    /// The unique artifact for a component.
    pub fn component(&self, component: &str) -> Option<&Artifact> {
        let mut entries = self.artifacts.iter().filter(|a| a.component == component);
        let entry = entries.next()?;
        entries.next().is_none().then_some(entry)
    }

    /// Looks up a release asset by its file name, including the architecture for Linux hubs.
    pub fn asset(&self, name: &str) -> Option<&Artifact> {
        self.artifacts.iter().find(|a| a.name == name)
    }

    /// `<version>+<build>`, as builds are shown everywhere.
    pub fn label(&self) -> String {
        format!("{}+{}", self.version, self.build)
    }
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The part of GitHub's `GET /repos/{owner}/{repo}/releases/latest` answer the updater reads.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

/// One asset of a GitHub release.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

impl Release {
    pub fn parse(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("not a GitHub release: {e}"))
    }

    /// The download URL of the asset called `name`.
    pub fn asset_url(&self, name: &str) -> Option<&str> {
        self.assets.iter().find(|a| a.name == name).map(|a| a.browser_download_url.as_str())
    }
}

/// The exact build's workflow tag. Build labels must be safe to use in a URL.
pub fn release_tag(build: &str) -> Option<String> {
    let (version, id) = build.split_once('+')?;
    let plain = version.starts_with(|c: char| c.is_ascii_digit())
        && version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    (plain && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n > 0))
        .then(|| format!("v{version}-build.{id}"))
}

pub const GITHUB_JSON: &str = "application/vnd.github+json";

/// Release metadata fetched by the caller. Missing is an HTTP 404; `has_next` comes from
/// GitHub's Link header and applies to release lists.
#[derive(Debug)]
pub struct ReleasePage {
    pub body: String,
    pub has_next: bool,
}

fn release_manifest<E: From<String>>(
    release: &Release,
    get: &mut impl FnMut(&str, &str) -> Result<Option<ReleasePage>, E>,
) -> Result<Result<Manifest, String>, E> {
    let missing = || format!("release {} has no manifest", release.tag_name);
    let Some(url) = release.asset_url(MANIFEST_NAME) else { return Ok(Err(missing())) };
    let Some(page) = get(url, "application/json")? else { return Ok(Err(missing())) };
    Ok(Manifest::parse(&page.body))
}

/// Finds the exact build using both release tag forms and the paginated published release
/// list. Only the manifest can establish the build's identity.
pub fn resolve_exact<E: From<String>>(
    latest_url: &str,
    build: &str,
    mut get: impl FnMut(&str, &str) -> Result<Option<ReleasePage>, E>,
) -> Result<(Release, Manifest), E> {
    let tag = release_tag(build).ok_or_else(|| format!("{build} is not a HIRD release build."))?;
    let (version, _) = build.split_once('+').expect("validated by release_tag");
    let plain = format!("v{version}");
    let base = latest_url.strip_suffix("/latest").ok_or_else(|| "invalid release endpoint".to_owned())?;
    let title = format!("HIRD {build}");
    let mut seen = std::collections::HashSet::new();
    let mut mismatch = None;
    // Try both known tag forms first. Repository lists also find explicitly named custom tags.
    // Keep the same fetch callback for metadata and manifests.
    for wanted in [&tag, &plain] {
        if let Some(page) = get(&format!("{base}/tags/{wanted}"), GITHUB_JSON)?
            && let Some(found) = inspect_release(Release::parse(&page.body)?, build, &mut seen, &mut mismatch, &mut get)?
        {
            return Ok(found);
        }
    }
    for page in 1.. {
        let Some(list) = get(&format!("{base}?per_page=100&page={page}"), GITHUB_JSON)? else { break };
        let releases: Vec<Release> = serde_json::from_str(&list.body).map_err(|e| format!("not a GitHub release list: {e}"))?;
        for release in releases {
            if (release.tag_name == tag || release.tag_name == plain || release.name.as_deref() == Some(&title))
                && let Some(found) = inspect_release(release, build, &mut seen, &mut mismatch, &mut get)?
            {
                return Ok(found);
            }
        }
        if !list.has_next {
            break;
        }
    }
    Err(mismatch.unwrap_or_else(|| format!("There is no published release of HIRD {build}.")).into())
}

fn inspect_release<E: From<String>>(
    release: Release,
    build: &str,
    seen: &mut std::collections::HashSet<String>,
    mismatch: &mut Option<String>,
    get: &mut impl FnMut(&str, &str) -> Result<Option<ReleasePage>, E>,
) -> Result<Option<(Release, Manifest)>, E> {
    if release.draft || !seen.insert(release.tag_name.clone()) {
        return Ok(None);
    }
    match release_manifest(&release, get)? {
        Ok(manifest) if manifest.label() == build => return Ok(Some((release, manifest))),
        Ok(manifest) => mismatch.get_or_insert_with(|| format!("release {} is HIRD {}, expected {build}", release.tag_name, manifest.label())),
        Err(why) => mismatch.get_or_insert(why),
    };
    Ok(None)
}

/// Reads the latest published release and its manifest using the same validation as exact lookup.
pub fn resolve_latest<E: From<String>>(
    latest_url: &str,
    mut get: impl FnMut(&str, &str) -> Result<Option<ReleasePage>, E>,
) -> Result<(Release, Manifest), E> {
    let page = get(latest_url, GITHUB_JSON)?.ok_or_else(|| "no release has been published yet".to_owned())?;
    let release = Release::parse(&page.body)?;
    if release.draft {
        return Err("the latest release is a draft".to_owned().into());
    }
    let manifest = release_manifest(&release, &mut get)??;
    Ok((release, manifest))
}

/// A build's number: the `<id>` of `<version>+<id>` when it is a number. `None` for a
/// development build (`+dev…`), which has no order and never updates itself.
pub fn build_number(build: &str) -> Option<u64> {
    build.split_once('+').and_then(|(_, id)| id.trim().parse().ok())
}

/// Older hubs identify their build in the frozen hello refusal's message.
pub fn refused_by_build(message: &str) -> Option<String> {
    let (_, rest) = message.split_once("running hub (")?;
    let (build, _) = rest.split_once(')')?;
    (!build.is_empty() && !build.contains(char::is_whitespace)).then(|| build.to_owned())
}

/// Build observations for saved hubs. The controller may keep the last confirmed build
/// while disconnected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubBuild {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub build: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BuildRelation {
    UiBehind,
    HubBehind,
    Equal,
    Unknown,
}

fn release_number(build: &str) -> Option<u64> {
    release_tag(build)?;
    build_number(build)
}

fn relation(own: &str, hub: Option<&str>) -> BuildRelation {
    use std::cmp::Ordering;
    match (release_number(own), hub.and_then(release_number)) {
        (Some(own), Some(hub)) => match own.cmp(&hub) {
            Ordering::Less => BuildRelation::UiBehind,
            Ordering::Greater => BuildRelation::HubBehind,
            Ordering::Equal => BuildRelation::Equal,
        },
        _ => BuildRelation::Unknown,
    }
}

/// Whether the client can offer its exact build to this hub. The route does not affect
/// eligibility. The hub itself answers whether its host supports updating.
pub fn offers_host_update(own: &str, hub: Option<&str>) -> bool {
    relation(own, hub) == BuildRelation::HubBehind
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateSource {
    Hub,
    Github,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UiOffer {
    pub build: String,
    pub source: UpdateSource,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HubOffer {
    #[serde(flatten)]
    pub hub: HubBuild,
    pub relation: BuildRelation,
    pub offer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UpdateOffers {
    pub ui: Option<UiOffer>,
    pub hubs: Vec<HubOffer>,
}

/// The newest observed hub takes precedence over GitHub. Check GitHub only for a further
/// update once the installed client and all saved hubs have reached the same build.
pub fn coordinate(own: &str, hubs: impl IntoIterator<Item = HubBuild>, latest: Option<&str>) -> UpdateOffers {
    let hubs: Vec<_> = hubs.into_iter().map(|hub| {
        let relation = relation(own, hub.build.as_deref());
        let offer = (relation == BuildRelation::HubBehind).then(|| own.to_owned());
        HubOffer { hub, relation, offer }
    }).collect();
    let newest = hubs.iter().filter(|h| h.relation == BuildRelation::UiBehind)
        .filter_map(|h| h.hub.build.as_deref()).max_by_key(|b| build_number(b));
    let ui = if let Some(build) = newest {
        Some(UiOffer { build: build.to_owned(), source: UpdateSource::Hub })
    } else if hubs.iter().all(|h| h.relation == BuildRelation::Equal)
        && let Some(build) = latest.filter(|b| relation(own, Some(b)) == BuildRelation::UiBehind)
    {
        Some(UiOffer { build: build.to_owned(), source: UpdateSource::Github })
    } else {
        None
    };
    UpdateOffers { ui, hubs }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonOffer {
    pub id: hird_protocol::TargetId,
    pub name: String,
    pub status: String,
    pub can_update_now: bool,
    /// Turns are running on the target: **Update now** interrupts them, so it asks first,
    /// with [`confirm`](Self::confirm)'s words (`components::update_now_dialog`).
    pub requires_confirmation: bool,
    pub confirm: Option<DaemonConfirm>,
}

/// The question **Update now** asks while turns run on the target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DaemonConfirm {
    pub title: String,
    pub text: String,
}

pub fn daemon_offers(state: &crate::state::AppState) -> Vec<DaemonOffer> {
    use crate::header::{Banner, daemon_banner};
    state.targets.iter().filter_map(|t| {
        let entry = &t.entry;
        let name = entry.name.as_str();
        let Banner::OlderDaemon { text, update_now } = daemon_banner(&entry.id, &entry.state, name)? else { return None };
        let can_update_now = update_now.is_some();
        let confirm = can_update_now.then(|| crate::components::update_now_dialog(state, &entry.id)).flatten()
            .map(|d| DaemonConfirm { title: d.title, text: d.body });
        Some(DaemonOffer {
            id: entry.id.clone(), name: name.to_owned(), status: text,
            can_update_now, requires_confirmation: confirm.is_some(), confirm,
        })
    }).collect()
}

/// Time between release checks while the window runs (D145).
pub const CHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckSchedule {
    Paused,
    Due,
    Wait(Duration),
}

/// Schedules the next check using elapsed time. A download, a verified installer waiting
/// for restart, or installation pauses checks. Rate-limit delays are relative to the last
/// check's completion, like the regular interval.
pub fn next_check(
    running: &str,
    now: Instant,
    last_check: Option<Instant>,
    update_in_progress: bool,
    rate_limit: Duration,
) -> CheckSchedule {
    if update_in_progress || build_number(running).is_none() {
        return CheckSchedule::Paused;
    }
    let Some(last_check) = last_check else { return CheckSchedule::Due };
    let remaining = CHECK_INTERVAL.max(rate_limit).saturating_sub(now.saturating_duration_since(last_check));
    if remaining.is_zero() {
        CheckSchedule::Due
    } else {
        CheckSchedule::Wait(remaining)
    }
}

/// The latest release against the running build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// The release is newer: offer it.
    Newer,
    /// This is the release's build.
    Same,
    /// This build is newer than the latest release.
    Ahead,
    /// A development build: never updated from releases.
    Dev,
}

/// Compares the running build (`<version>+<id>`) with a release's build number. Build ids
/// are shared by every artefact of a build and only grow (release ids come from CI), so the
/// number alone orders them.
pub fn offer(running: &str, release_build: u64) -> Offer {
    match build_number(running) {
        None => Offer::Dev,
        Some(n) if release_build > n => Offer::Newer,
        Some(n) if release_build == n => Offer::Same,
        Some(_) => Offer::Ahead,
    }
}

/// A downloaded and verified update, `pending.json` in the updates folder. Written only after
/// the installer's size and SHA-256 matched the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub build: u64,
    /// `<version>+<build>`.
    pub version: String,
    /// The installer.
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
    /// The installer was started for it. Set before starting it: if HIRD then starts and is
    /// still older, the installer failed, and it is not run again (no loop).
    #[serde(default)]
    pub attempted: bool,
}

/// What was found in the updates folder at start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingRead {
    Missing,
    /// There, but unreadable.
    Invalid(String),
    Found(Pending),
}

/// What HIRD does with a pending update as the window starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartDecision {
    /// Start as usual.
    Start,
    /// Delete the pending update (and its installer), then start as usual.
    Discard(String),
    /// Run this installer (marked attempted first) and exit without starting.
    Install(Pending),
    /// The installer ran and this build is still the older one: delete the pending update,
    /// start, and show this once.
    Failed(String),
}

/// The decision table for a pending update at start. `verified` checks the installer on disk
/// against the pending file's size and SHA-256; it is called only for an update that would be
/// installed.
pub fn decide_start(running: &str, pending: PendingRead, verified: impl FnOnce(&Pending) -> bool) -> StartDecision {
    let p = match pending {
        PendingRead::Missing => return StartDecision::Start,
        PendingRead::Invalid(why) => return StartDecision::Discard(why),
        PendingRead::Found(p) => p,
    };
    match offer(running, p.build) {
        // A development build never installs a release; the update is left for a release build.
        Offer::Dev => StartDecision::Start,
        Offer::Same | Offer::Ahead => StartDecision::Discard(format!("{} is installed already", p.version)),
        Offer::Newer if p.attempted => StartDecision::Failed(format!("The update to HIRD {} could not be installed; HIRD {running} started instead.", p.version)),
        Offer::Newer if !verified(&p) => StartDecision::Discard(format!("the downloaded installer for {} does not match its hash", p.version)),
        Offer::Newer => StartDecision::Install(p),
    }
}

/// How often a download's progress is drawn: when the bar moves by a visible step, at most
/// every [`Throttle::MIN_INTERVAL`] seconds, and always at the end.
#[derive(Clone, Debug, Default)]
pub struct Throttle {
    shown_at: Option<f64>,
    shown_step: Option<u32>,
    finished: bool,
}

impl Throttle {
    /// Steps across the whole bar (it is a few dozen pixels wide).
    pub const STEPS: u32 = 50;
    /// The shortest time between two repaints for progress, in seconds.
    pub const MIN_INTERVAL: f64 = 0.1;

    /// Whether `done` of `total` bytes at `now` (seconds) is worth a repaint.
    pub fn should_show(&mut self, done: u64, total: u64, now: f64) -> bool {
        if self.finished {
            return false;
        }
        if total > 0 && done >= total {
            self.finished = true;
            self.shown_at = Some(now);
            return true;
        }
        let step = done.saturating_mul(u64::from(Self::STEPS)).checked_div(total).map_or(0, |s| u32::try_from(s).unwrap_or(Self::STEPS));
        let due = self.shown_at.is_none_or(|t| now - t >= Self::MIN_INTERVAL);
        if self.shown_step != Some(step) && due {
            self.shown_at = Some(now);
            self.shown_step = Some(step);
            return true;
        }
        false
    }
}

/// What the window knows about the latest release, for Settings → About → Components.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseCheck {
    /// Not checked, and why (not Windows, a development build, …).
    Off(String),
    Checking,
    /// The check did not get an answer (offline, rate limited, …).
    Unavailable(String),
    /// The latest release.
    Latest { version: String, build: u64 },
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const SAMPLE: &str = include_str!("../../../scripts/testdata/manifest.sample.json");

    #[test]
    fn the_sample_manifest_from_make_manifest_parses() {
        let m = Manifest::parse(SAMPLE).unwrap();
        assert_eq!(m.build, 1005);
        assert_eq!(m.label(), "0.1.0+1005");
        let i = m.installer().unwrap();
        assert_eq!(i.name, "hird-setup.exe");
        assert_eq!(i.version, "0.1.0+1005");
        assert_eq!(m.artifacts.iter().map(|a| a.component.as_str()).collect::<Vec<_>>(), ["installer", "app", "daemon", "daemon-mcp"]);
    }

    #[test]
    fn an_older_release_can_still_name_its_installer_by_version() {
        let legacy = SAMPLE.replace("hird-setup.exe", "HIRD-Setup-0.1.0-build.1005.exe");
        let manifest = Manifest::parse(&legacy).unwrap();
        let installer = manifest.installer().unwrap();
        assert_eq!(installer.name, "HIRD-Setup-0.1.0-build.1005.exe");
        assert!(installer.url.ends_with(&installer.name));
    }

    #[test]
    fn bad_manifests_are_refused() {
        let edit = |f: &dyn Fn(&mut serde_json::Value)| {
            let mut v: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
            f(&mut v);
            Manifest::parse(&v.to_string())
        };
        assert!(edit(&|_| {}).is_ok());
        // The Android APK is listed too; the desktop updater only reads the installer.
        let with_apk = edit(&|v| {
            let mut apk = v["artifacts"][0].clone();
            apk["name"] = "hird-android-0.1.0-build.1005.apk".into();
            apk["component"] = "android".into();
            v["artifacts"].as_array_mut().unwrap().push(apk);
        }).unwrap();
        assert_eq!(with_apk.installer().unwrap().name, "hird-setup.exe");
        assert!(edit(&|v| v["schema"] = 2.into()).unwrap_err().contains("schema"));
        assert!(edit(&|v| v["build"] = 0.into()).is_err());
        assert!(edit(&|v| v["artifacts"][0]["sha256"] = "abc".into()).unwrap_err().contains("SHA-256"));
        assert!(edit(&|v| v["artifacts"][0]["name"] = "../evil.exe".into()).is_err());
        assert!(edit(&|v| v["artifacts"][0]["component"] = "app".into()).unwrap().installer().is_none());
        assert!(Manifest::parse("<html>").is_err());
        // Fields added later are ignored.
        assert!(edit(&|v| v["notes"] = "new".into()).is_ok());
    }

    fn candidate(tag: &str, build: Option<&str>, manifest: &str) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag, "name": build.map(|b| format!("HIRD {b}")),
            "assets": [{"name": "manifest.json", "browser_download_url": manifest}]
        })
    }

    #[test]
    fn resolves_workflow_and_plain_tags_using_the_manifest() {
        const BASE: &str = "https://example.org/releases";
        let latest = format!("{BASE}/latest");
        for tag in ["v0.1.0-build.1005", "v0.1.0"] {
            let release = candidate(tag, None, "/matching-manifest");
            let resolved = resolve_exact::<String>(&latest, "0.1.0+1005", |url, _| {
                let body = if url == "/matching-manifest" {
                    SAMPLE.to_owned()
                } else if url == format!("{BASE}/tags/{tag}") {
                    release.to_string()
                } else {
                    return Ok(None);
                };
                Ok(Some(ReleasePage { body, has_next: false }))
            }).unwrap();
            assert_eq!(resolved.0.tag_name, tag);
            assert_eq!(resolved.1.label(), "0.1.0+1005");
        }
    }

    #[test]
    fn exact_lookup_follows_pages_and_refuses_a_manifest_for_a_different_build() {
        const BASE: &str = "https://example.org/releases";
        let latest = format!("{BASE}/latest");
        let build = "0.1.0+1005";
        let direct = candidate("v0.1.0-build.1005", Some(build), "/wrong-manifest");
        let page1 = serde_json::json!([candidate("v0.2.0", None, "/unrelated")]);
        let page2 = serde_json::json!([candidate("v0.1.0", None, "/matching-manifest")]);
        let wrong = SAMPLE.replace("1005", "1004");
        let mut requested = Vec::new();
        for expected in [false, true] {
            requested.clear();
            let result = resolve_exact::<String>(&latest, build, |url, _| {
                requested.push(url.to_owned());
                let body = match url {
                    "/wrong-manifest" => wrong.clone(),
                    "/matching-manifest" => SAMPLE.to_owned(),
                    _ if url.ends_with("/tags/v0.1.0-build.1005") => direct.to_string(),
                    _ if url.ends_with("page=1") => page1.to_string(),
                    _ if expected && url.ends_with("page=2") => page2.to_string(),
                    _ => return Ok(None),
                };
                Ok(Some(ReleasePage { body, has_next: url.ends_with("page=1") }))
            });
            assert!(requested.iter().any(|url| url.ends_with("page=2")));
            if expected {
                assert_eq!(result.unwrap().1.label(), build);
            } else {
                assert!(result.unwrap_err().contains("HIRD 0.1.0+1004, expected 0.1.0+1005"));
            }
        }
    }

    #[test]
    fn coordinator_chooses_an_exact_hub_first_then_updates_older_hubs() {
        let hub = |id: &str, build: Option<&str>| HubBuild { id: id.into(), name: None, build: build.map(str::to_owned) };
        let routes = [
            hub("local", Some("0.1.0+1004")),
            hub("wsl", Some("0.1.0+1008")),
            hub("tailscale", Some("0.1.0+1007")),
        ];
        let latest = Some("0.1.0+1009");
        let offers = coordinate("0.1.0+1005", routes.clone(), latest);
        assert_eq!(offers.ui.unwrap(), UiOffer { build: "0.1.0+1008".into(), source: UpdateSource::Hub });
        assert_eq!(offers.hubs.iter().map(|h| h.relation).collect::<Vec<_>>(), [BuildRelation::HubBehind, BuildRelation::UiBehind, BuildRelation::UiBehind]);
        assert_eq!(offers.hubs[0].offer.as_deref(), Some("0.1.0+1005"));

        assert!(coordinate("0.1.0+1008", routes.clone(), latest).ui.is_none());
        let offers = coordinate("0.1.0+1009", routes.clone(), latest);
        assert!(offers.hubs.iter().all(|h| h.offer.as_deref() == Some("0.1.0+1009")));

        let equal = routes.clone().map(|h| hub(&h.id, Some("0.1.0+1008")));
        assert_eq!(coordinate("0.1.0+1008", equal.clone(), latest).ui.unwrap().source, UpdateSource::Github);
        assert!(coordinate("0.1.0+1008", equal, Some("0.1.0+1008")).ui.is_none());
        let unknown = coordinate("0.1.0+1008", [hub("unknown", None)], latest);
        assert!(unknown.ui.is_none() && unknown.hubs[0].relation == BuildRelation::Unknown);
        assert!(coordinate("0.1.0+dev", routes, latest).ui.is_none());
    }

    #[test]
    fn a_github_release_gives_the_manifest_url() {
        let r = Release::parse(r#"{"tag_name":"v0.1.0","name":"x","assets":[{"name":"manifest.json","browser_download_url":"https://github.com/o/r/releases/download/v0.1.0/manifest.json","size":9}]}"#).unwrap();
        assert_eq!(r.tag_name, "v0.1.0");
        assert_eq!(r.asset_url(MANIFEST_NAME), Some("https://github.com/o/r/releases/download/v0.1.0/manifest.json"));
        assert_eq!(r.asset_url("other"), None);
        assert!(Release::parse(r#"{"message":"Not Found"}"#).is_err());
    }

    #[test]
    fn builds_compare_by_number_and_development_builds_never_update() {
        assert_eq!(build_number("0.1.0+1005"), Some(1005));
        assert_eq!(build_number("0.1.0+dev.ab12"), None);
        assert_eq!(build_number("0.1.0"), None);
        assert_eq!(offer("0.1.0+1004", 1005), Offer::Newer);
        assert_eq!(offer("0.1.0+1005", 1005), Offer::Same);
        assert_eq!(offer("0.2.0+1006", 1005), Offer::Ahead);
        assert_eq!(offer("0.1.0+dev.ab12", 1005), Offer::Dev);
        assert_eq!(offer("0.1.0+dev", 1), Offer::Dev);
    }

    #[test]
    fn checks_immediately_then_ten_minutes_after_completion() {
        let build = "0.1.0+1005";
        let last = Instant::now();
        let second = Duration::from_secs(1);
        assert_eq!(next_check(build, last, None, false, Duration::ZERO), CheckSchedule::Due);
        assert_eq!(next_check(build, last, Some(last), false, Duration::ZERO), CheckSchedule::Wait(CHECK_INTERVAL));
        assert_eq!(next_check(build, last + CHECK_INTERVAL - second, Some(last), false, Duration::ZERO), CheckSchedule::Wait(second));
        assert_eq!(next_check(build, last + CHECK_INTERVAL, Some(last), false, Duration::ZERO), CheckSchedule::Due);
    }

    #[test]
    fn checks_pause_for_a_download_pending_installation_or_development_build() {
        let last = Instant::now();
        let due = last + CHECK_INTERVAL;
        let build = "0.1.0+1005";
        // The worker treats downloading, waiting for restart, and installing as in progress.
        assert_eq!(next_check(build, due, Some(last), true, Duration::ZERO), CheckSchedule::Paused);
        assert_eq!(next_check(build, due, Some(last), false, Duration::ZERO), CheckSchedule::Due);
        assert_eq!(next_check("0.1.0+dev.ab", due, None, false, Duration::ZERO), CheckSchedule::Paused);
    }

    #[test]
    fn rate_limits_extend_the_wait_without_shortening_the_interval() {
        let last = Instant::now();
        let reset = 2 * CHECK_INTERVAL;
        let build = "0.1.0+1005";
        assert_eq!(next_check(build, last, Some(last), false, CHECK_INTERVAL / 2), CheckSchedule::Wait(CHECK_INTERVAL));
        assert_eq!(next_check(build, last + CHECK_INTERVAL, Some(last), false, reset), CheckSchedule::Wait(CHECK_INTERVAL));
        assert_eq!(next_check(build, last + reset, Some(last), false, reset), CheckSchedule::Due);
    }

    fn pending(build: u64, attempted: bool) -> Pending {
        Pending { build, version: format!("0.1.0+{build}"), path: "/u/HIRD-Setup.exe".into(), sha256: "0".repeat(64), size: 10, attempted }
    }

    #[test]
    fn the_pending_update_decision_table() {
        use StartDecision as D;
        let ok = |_: &Pending| true;
        // Nothing there.
        assert_eq!(decide_start("0.1.0+10", PendingRead::Missing, ok), D::Start);
        // Unreadable: deleted.
        assert!(matches!(decide_start("0.1.0+10", PendingRead::Invalid("bad json".into()), ok), D::Discard(_)));
        // A verified newer update: installed.
        assert_eq!(decide_start("0.1.0+10", PendingRead::Found(pending(11, false)), ok), D::Install(pending(11, false)));
        // The file on disk no longer matches: deleted, never run.
        assert!(matches!(decide_start("0.1.0+10", PendingRead::Found(pending(11, false)), |_| false), D::Discard(_)));
        // Older than, or the same as, the running build (the update went in): deleted.
        assert!(matches!(decide_start("0.1.0+11", PendingRead::Found(pending(11, true)), ok), D::Discard(_)));
        assert!(matches!(decide_start("0.1.0+12", PendingRead::Found(pending(11, false)), ok), D::Discard(_)));
        // The installer already ran and this is still the older build: start, say so once.
        let D::Failed(msg) = decide_start("0.1.0+10", PendingRead::Found(pending(11, true)), ok) else { panic!("failed") };
        assert!(msg.contains("0.1.0+11") && msg.contains("0.1.0+10"), "{msg}");
        // A development build leaves it alone.
        assert_eq!(decide_start("0.1.0+dev.ab", PendingRead::Found(pending(11, false)), ok), D::Start);
    }

    #[test]
    fn verification_runs_only_for_an_update_that_would_be_installed() {
        let calls = Cell::new(0);
        let count = |_: &Pending| {
            calls.set(calls.get() + 1);
            true
        };
        let _ = decide_start("0.1.0+12", PendingRead::Found(pending(11, false)), count);
        let _ = decide_start("0.1.0+10", PendingRead::Found(pending(11, true)), count);
        assert_eq!(calls.get(), 0);
        let _ = decide_start("0.1.0+10", PendingRead::Found(pending(11, false)), count);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn progress_is_shown_by_visible_steps_at_most_ten_times_a_second() {
        let mut t = Throttle::default();
        let total = 1000;
        assert!(t.should_show(0, total, 0.0), "the first report");
        assert!(!t.should_show(5, total, 0.5), "less than a step");
        assert!(t.should_show(25, total, 0.5), "one step");
        assert!(!t.should_show(100, total, 0.55), "too soon after the last");
        assert!(t.should_show(100, total, 0.7));
        assert!(t.should_show(total, total, 0.71), "the end is always shown");
        assert!(!t.should_show(total, total, 2.0), "once");
        // Many small chunks, fast: no more repaints than steps, and none closer than the interval.
        let mut t = Throttle::default();
        let shown = (0..=10_000u64).filter(|i| t.should_show(i * 100, 1_000_000, *i as f64 * 0.0001)).count();
        assert!(shown <= 11, "{shown} repaints for 1 s of chunks");
        let mut t = Throttle::default();
        let shown = (0..=10_000u64).filter(|i| t.should_show(i * 100, 1_000_000, *i as f64 * 0.01)).count();
        assert!(shown <= Throttle::STEPS as usize + 2, "{shown} repaints for 100 s of chunks");
    }
}

#[cfg(test)]
mod host_update_tests {
    use super::offers_host_update;

    #[test]
    fn the_pc_is_offered_only_a_newer_release_build() {
        assert!(offers_host_update("0.1.0+1060", Some("0.1.0+1050")));
        assert!(offers_host_update("0.2.0+1060", Some("0.1.0+1050")));
        assert!(!offers_host_update("0.1.0+1050", Some("0.1.0+1050")), "the same build");
        assert!(!offers_host_update("0.1.0+1049", Some("0.1.0+1050")), "never a downgrade");
        assert!(!offers_host_update("0.1.0+dev.ab", Some("0.1.0+1050")), "a development phone");
        assert!(!offers_host_update("0.1.0+1060", Some("0.1.0+dev.cd")), "a development hub");
        assert!(!offers_host_update("0.1.0+1060", None), "the hub's build is not known");
    }
}
