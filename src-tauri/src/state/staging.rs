//! Server staging service: turns raw downloads dropped in a staging folder into
//! imported library releases, in the background.
//!
//! The pure planning and the idempotent executors live in `crate::staging`.
//! This module owns what is specific to the server: the inbox scan, the
//! ledger of item statuses, the moves into `_review` and `_duplicates`, and
//! the import through the shared `WriteQueue`. The ledger holds statuses only;
//! the files themselves are the state, so a restart re-derives the rest.
//!
//! Layout under `<staging>`:
//!
//! ```text
//! <entry>                  inbox: anything dropped (folder, archive, iso, image)
//! .work/<id>/              preparation in progress
//! _review/<id>/<name>      prepared releases waiting for approval
//! _duplicates/<id>/<name>  losing editions, parked and never deleted
//! _originals/<id>/         consumed inputs and left-behind files
//! ```

use crate::staging::copies::{describe, find_copies};
use crate::staging::duplicates::{judge, Evidence, Held, Verdict};
use crate::staging::import::{import_dir, index_library};
use crate::staging::pipeline::{adopt, prepare_entry, scan_dir};
use crate::staging::plan::{
    destination, detect_releases, plan, release_key, Decision, ItemStatus, LibraryRelease, Quality,
    Release, ReleaseKey, ReviewReason,
};
use crate::staging::{move_path, sanitize_component, Passwords, StagingError, Tools};
use crate::state::events::EventBus;
use crate::state::library::discover_library_roots;
use crate::state::library_authority::AuthorityError;
use crate::state::write_queue::{spawn_write_blocking, WriteQueue};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use time::format_description::well_known::Rfc3339;

pub const EVENT_CHANNEL: &str = "staging:event";

const WORK: &str = ".work";
const REVIEW: &str = "_review";
const DUPLICATES: &str = "_duplicates";
const ORIGINALS: &str = "_originals";
/// Top-level names the scan never treats as inbox entries.
const RESERVED: [&str; 4] = [WORK, REVIEW, DUPLICATES, ORIGINALS];

/// What the operator configured; `None` of this means the feature is off.
#[derive(Clone)]
pub struct StagingConfig {
    pub dir: PathBuf,
    /// Library root releases import into, as a canonical path.
    pub target: PathBuf,
    /// Experimental: import clean releases without asking. Off by default,
    /// so every release waits on the Staging page for approval.
    pub auto_import: bool,
}

impl std::fmt::Debug for StagingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagingConfig")
            .field("dir", &self.dir)
            .field("target", &self.target)
            .field("auto_import", &self.auto_import)
            .finish()
    }
}

impl StagingConfig {
    /// Validates the `SOUNDROBE_STAGING_*` settings against the library base. Every failure is a startup error:
    /// a staging folder under the library base would become a library root,
    /// and an ambiguous target would import into a guess.
    pub fn from_sources(
        dir: Option<PathBuf>,
        target: Option<&str>,
        auto_import: Option<&str>,
        library_root_dir: &Path,
    ) -> anyhow::Result<Option<Self>> {
        let Some(dir) = dir.filter(|dir| !dir.as_os_str().is_empty()) else {
            return Ok(None);
        };
        anyhow::ensure!(
            dir.is_absolute(),
            "SOUNDROBE_STAGING_DIR must be an absolute path"
        );
        std::fs::create_dir_all(&dir)
            .map_err(|error| anyhow::anyhow!("SOUNDROBE_STAGING_DIR is unusable: {error}"))?;
        let dir = dir.canonicalize()?;
        let libraries = discover_library_roots(library_root_dir).map_err(|error| {
            anyhow::anyhow!("SOUNDROBE_LIBRARY_ROOT_DIR is unusable for staging: {error}")
        })?;
        let base = library_root_dir.canonicalize()?;
        anyhow::ensure!(
            !dir.starts_with(&base) && !base.starts_with(&dir),
            "SOUNDROBE_STAGING_DIR must not overlap SOUNDROBE_LIBRARY_ROOT_DIR, \
             or the staging folder would be mounted as a library"
        );

        let roots = libraries.roots();
        let target_id = target.map(str::trim).filter(|id| !id.is_empty());
        let root = match (target_id, roots.as_slice()) {
            (Some(id), roots) => roots.iter().find(|root| root.id == id).ok_or_else(|| {
                anyhow::anyhow!(
                    "SOUNDROBE_STAGING_TARGET {id:?} is not a library root ({})",
                    root_ids(roots)
                )
            })?,
            (None, [only]) => only,
            (None, []) => anyhow::bail!(
                "staging needs a library root to import into, but SOUNDROBE_LIBRARY_ROOT_DIR has none"
            ),
            (None, roots) => anyhow::bail!(
                "SOUNDROBE_STAGING_TARGET is required when several library roots are mounted ({})",
                root_ids(roots)
            ),
        };
        let auto_import = match auto_import.map(|value| value.trim().to_ascii_lowercase()) {
            None => false,
            Some(value) => match value.as_str() {
                "" | "0" | "false" | "no" => false,
                "1" | "true" | "yes" => true,
                _ => anyhow::bail!(
                    "SOUNDROBE_STAGING_AUTO_IMPORT must be true or false, not {value:?}"
                ),
            },
        };
        Ok(Some(Self {
            dir,
            target: PathBuf::from(&root.path),
            auto_import,
        }))
    }
}

fn root_ids(roots: &[crate::state::library::LibraryRoot]) -> String {
    roots
        .iter()
        .map(|root| root.id.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// What one release of an entry came to. Only statuses are kept; the release
/// itself is re-found on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseRecord {
    /// Unique within the item; also the folder name under `_review/<id>` or
    /// `_duplicates/<id>` the release was parked in.
    name: String,
    artist: Option<String>,
    folder: String,
    tracks: u32,
    quality: Option<Quality>,
    status: ItemStatus,
    /// Why it waits, in the terms the operator decides by.
    #[serde(default)]
    detail: Option<String>,
    /// For a duplicate release: the copy that stays, a library album or the
    /// path of another release waiting in `_review`.
    #[serde(default)]
    kept: Option<PathBuf>,
    /// Copies the operator said this release is no duplicate of, so the same
    /// copy is not flagged again.
    #[serde(default)]
    different_from: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    entry: String,
    status: ItemStatus,
    updated_at: String,
    detail: Option<String>,
    #[serde(default)]
    releases: Vec<ReleaseRecord>,
    /// Set once the inbox entry has moved into the work dir. From then on the
    /// inbox is never read for this item: a same-named file there is a
    /// different download.
    #[serde(default)]
    adopted: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Ledger {
    items: BTreeMap<String, Item>,
}

/// Extensions download clients give a file until it is complete. A paused or
/// pre-allocated download stops changing yet is not finished, so the size and
/// time check alone cannot tell it from a finished one.
const IN_PROGRESS_EXTENSIONS: [&str; 7] = [
    "part",
    "!qb",
    "crdownload",
    "aria2",
    "tmp",
    "download",
    "opdownload",
];

fn is_in_progress_file(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| IN_PROGRESS_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Size and newest modification time of an entry's whole tree. A download is
/// finished once this stops changing between two polls and no file in it still
/// carries a download client's temporary name.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fingerprint {
    bytes: u64,
    newest: Option<SystemTime>,
    in_progress: bool,
}

fn fingerprint(path: &Path) -> std::io::Result<Fingerprint> {
    fn walk(path: &Path, print: &mut Fingerprint) -> std::io::Result<()> {
        let meta = std::fs::symlink_metadata(path)?;
        if let Ok(modified) = meta.modified() {
            print.newest = print.newest.max(Some(modified));
        }
        if meta.is_dir() {
            for child in std::fs::read_dir(path)? {
                walk(&child?.path(), print)?;
            }
        } else {
            print.bytes += meta.len();
            print.in_progress |= path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_in_progress_file);
        }
        Ok(())
    }
    let mut print = Fingerprint {
        bytes: 0,
        newest: None,
        in_progress: false,
    };
    walk(path, &mut print)?;
    Ok(print)
}

fn list_entries(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            tracing::warn!(dir = %dir.display(), "staging entry with a non-UTF-8 name is ignored");
            continue;
        };
        // A link could lead the pipeline, which moves what it prepares, out of
        // the staging folder.
        if entry.file_type()?.is_symlink() {
            tracing::warn!(%name, "staging entry that is a symbolic link is ignored");
            continue;
        }
        if !name.starts_with('.') && !RESERVED.contains(&name.as_str()) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

/// Moves every file under `from` into `to`, mirroring relative paths, then
/// removes `from`. Safe to repeat: a file moves once and leaves nothing behind.
fn merge_move(from: &Path, to: &Path) -> crate::staging::Result<()> {
    fn walk(dir: &Path, root: &Path, to: &Path) -> crate::staging::Result<()> {
        let io = |source| StagingError::Io {
            op: "read",
            path: dir.to_path_buf(),
            source,
        };
        for entry in std::fs::read_dir(dir).map_err(io)? {
            let path = entry.map_err(io)?.path();
            if std::fs::symlink_metadata(&path)
                .map_err(io)?
                .file_type()
                .is_dir()
            {
                walk(&path, root, to)?;
            } else {
                let rel = path.strip_prefix(root).expect("under root");
                move_path(&path, &to.join(rel))?;
            }
        }
        Ok(())
    }
    if !from.exists() {
        return Ok(());
    }
    walk(from, from, to)?;
    std::fs::remove_dir_all(from).map_err(|source| StagingError::Io {
        op: "remove",
        path: from.to_path_buf(),
        source,
    })
}

/// A name not yet used by `taken` and, when `dir` is given, not yet in it.
fn unique_name(wanted: &str, taken: &HashSet<String>, dir: Option<&Path>) -> String {
    let mut candidate = wanted.to_string();
    let mut attempt = 1;
    while taken.contains(&candidate) || dir.is_some_and(|dir| dir.join(&candidate).exists()) {
        attempt += 1;
        candidate = format!("{wanted} ({attempt})");
    }
    candidate
}

fn ready_detail(dest: &Path) -> String {
    format!("Approve to import it to {}.", dest.display())
}

fn exists_detail(dest: &Path) -> String {
    format!(
        "{} already exists and holds a different album.",
        dest.display()
    )
}

fn evidence_detail(evidence: Evidence) -> String {
    format!("Evidence: {}.", evidence.describe())
}

/// Moves the worse copy of each pair in `parked` to the same relative path
/// under `aside`, and returns those paths. Looks at the files now, so a
/// request drawn from a stale page moves nothing. Never overwrites: a clash
/// refuses the whole move before any file goes.
fn move_copies_aside(parked: &Path, aside: &Path) -> Result<Vec<String>, String> {
    let mut removals: Vec<String> = find_copies(parked)
        .map_err(|error| error.to_string())?
        .into_iter()
        .flat_map(|group| group.remove)
        .collect();
    removals.sort();
    if removals.is_empty() {
        return Err("this release no longer holds a copy to remove".into());
    }
    if let Some(taken) = removals
        .iter()
        .find(|file| std::fs::symlink_metadata(aside.join(file)).is_ok())
    {
        return Err(format!("{taken} is already set aside in _duplicates"));
    }
    for file in &removals {
        move_path(&parked.join(file), &aside.join(file))
            .map_err(|error| format!("could not move {file}: {error}"))?;
    }
    Ok(removals)
}

/// The parked release as the planner sees it: scanned in place and filed under
/// the artist and folder recorded when it was parked, which the flat parked
/// path no longer shows.
fn rescan(parked: &Path, record: &ReleaseRecord) -> Result<Release, String> {
    let root = parked.parent().expect("parked releases have a parent");
    let files = scan_dir(parked).map_err(|error| error.to_string())?;
    let scan = detect_releases(root, &files);
    let mut release = scan
        .releases
        .into_iter()
        .find(|release| release.dir == parked)
        .ok_or_else(|| "it no longer reads as one release".to_string())?;
    release.key.artist = release_key(record.artist.as_deref().unwrap_or(""), "").artist;
    release.artist = record.artist.clone();
    release.folder = record.folder.clone();
    Ok(release)
}

fn reason_code(reason: &ReviewReason) -> (&'static str, Option<String>) {
    match reason {
        ReviewReason::DuplicateTracklistsDiffer => ("duplicate-tracklists-differ", None),
        ReviewReason::DestinationExists => ("destination-exists", None),
        ReviewReason::NoArtist => ("no-artist", None),
        ReviewReason::UnparseableTrackList => ("unparseable-track-list", None),
        ReviewReason::PasswordRequired => ("password-required", None),
        ReviewReason::UpgradesLibrary => ("upgrades-library", None),
        ReviewReason::UnsupportedInput(detail) => ("unsupported-input", Some(detail.clone())),
        ReviewReason::ReadyToImport => ("ready-to-import", None),
        ReviewReason::DamagedAudio => ("damaged-audio", None),
        ReviewReason::DuplicateTracks => ("duplicate-tracks", None),
        ReviewReason::DuplicateRelease => ("duplicate-release", None),
    }
}

/// An item or release status flattened for the renderer.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusParts {
    status: &'static str,
    reason: Option<&'static str>,
    detail: Option<String>,
    destination: Option<String>,
    kept: Option<String>,
}

fn status_parts(status: &ItemStatus) -> StatusParts {
    let mut parts = StatusParts {
        status: "queued",
        reason: None,
        detail: None,
        destination: None,
        kept: None,
    };
    match status {
        ItemStatus::Queued => {}
        ItemStatus::Preparing => parts.status = "preparing",
        ItemStatus::Review(reason) => {
            let (code, detail) = reason_code(reason);
            parts.status = "review";
            parts.reason = Some(code);
            parts.detail = detail;
        }
        ItemStatus::Failed(message) => {
            parts.status = "failed";
            parts.detail = Some(message.clone());
        }
        ItemStatus::Imported { dest } => {
            parts.status = "imported";
            parts.destination = Some(dest.to_string_lossy().into_owned());
        }
        ItemStatus::Duplicate { kept } => {
            parts.status = "duplicate";
            parts.kept = Some(kept.to_string_lossy().into_owned());
        }
    }
    parts
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseView {
    name: String,
    artist: Option<String>,
    folder: String,
    tracks: u32,
    bits: Option<u16>,
    sample_rate: Option<u32>,
    #[serde(flatten)]
    status: StatusParts,
    can_approve: bool,
    /// Where it waits in `_review`, which a duplicate's `kept` names when the
    /// copy that stays is another waiting release.
    path: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    id: String,
    entry: String,
    #[serde(flatten)]
    status: StatusParts,
    updated_at: String,
    can_retry: bool,
    releases: Vec<ReleaseView>,
}

/// A duplicate release is settled with Keep both, Keep this or Remove duplicate:
/// approving it would import the copy beside the one that stays.
fn release_can_approve(record: &ReleaseRecord) -> bool {
    matches!(record.status, ItemStatus::Review(ref reason) if *reason != ReviewReason::DuplicateRelease)
        && record.artist.is_some()
}

fn item_can_retry(item: &Item) -> bool {
    matches!(
        item.status,
        ItemStatus::Failed(_) | ItemStatus::Review(ReviewReason::PasswordRequired)
    )
}

fn view_of(review: &Path, id: &str, item: &Item) -> ItemView {
    let mut status = status_parts(&item.status);
    if status.detail.is_none() {
        status.detail = item.detail.clone();
    }
    ItemView {
        id: id.to_string(),
        entry: item.entry.clone(),
        status,
        updated_at: item.updated_at.clone(),
        can_retry: item_can_retry(item),
        releases: item
            .releases
            .iter()
            .map(|record| ReleaseView {
                name: record.name.clone(),
                artist: record.artist.clone(),
                folder: record.folder.clone(),
                tracks: record.tracks,
                bits: record.quality.map(|q| q.bits).filter(|bits| *bits > 0),
                sample_rate: record
                    .quality
                    .map(|q| q.sample_rate)
                    .filter(|rate| *rate > 0),
                status: release_status(record),
                can_approve: release_can_approve(record),
                path: matches!(record.status, ItemStatus::Review(_)).then(|| {
                    review
                        .join(id)
                        .join(&record.name)
                        .to_string_lossy()
                        .into_owned()
                }),
            })
            .collect(),
    }
}

/// A release's status for the renderer: its own detail, and the copy that
/// stays when it waits as a duplicate.
fn release_status(record: &ReleaseRecord) -> StatusParts {
    let mut status = status_parts(&record.status);
    if status.detail.is_none() {
        status.detail = record.detail.clone();
    }
    if status.kept.is_none() {
        status.kept = record
            .kept
            .as_ref()
            .map(|kept| kept.to_string_lossy().into_owned());
    }
    status
}

/// The status an item shows once every release has an outcome: anything that
/// failed first, then anything waiting for a person, then what was done.
fn aggregate(releases: &[ReleaseRecord]) -> Option<ItemStatus> {
    let pick = |matches: fn(&ItemStatus) -> bool| {
        releases
            .iter()
            .map(|record| &record.status)
            .find(|status| matches(status))
            .cloned()
    };
    pick(|s| matches!(s, ItemStatus::Failed(_)))
        .or_else(|| pick(|s| matches!(s, ItemStatus::Review(_))))
        .or_else(|| pick(|s| matches!(s, ItemStatus::Imported { .. })))
        .or_else(|| pick(|s| matches!(s, ItemStatus::Duplicate { .. })))
}

/// What Remove copies did: the files it moved aside and where the release
/// stands now.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopiesRemoved {
    removed: Vec<String>,
    #[serde(flatten)]
    status: StatusParts,
}

/// Where a duplicate-release command left the release.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateResolved {
    #[serde(flatten)]
    status: StatusParts,
}

/// What the audio says about a release the tags call new.
enum AudioVerdict {
    /// A held copy stays: a library album, or a release waiting in `_review`.
    Duplicate { kept: PathBuf, evidence: Evidence },
    /// Nothing held is the same, or this release replaces waiting copies,
    /// named by item id, release name and evidence.
    Keep {
        beaten: Vec<(String, String, Evidence)>,
    },
}

/// A copy a release is compared with. `waiting` names where it waits in
/// staging, as item id and release name; a library album has none.
struct Candidate {
    held: Held,
    waiting: Option<(String, String)>,
}

/// What the service needs from the process that hosts it.
pub struct StagingHost<'a> {
    pub write_queue: &'a WriteQueue,
    pub events: &'a EventBus,
    /// Called with the destination of every release imported into the library.
    pub on_imported: &'a (dyn Fn(&Path) + Send + Sync),
}

enum ImportFailure {
    /// The destination folder already holds something; never merged into.
    Exists,
    Other(String),
}

struct Inner {
    ledger: Ledger,
    seen: HashMap<String, Fingerprint>,
    /// Passwords typed for one waiting archive, by item id. Held in memory
    /// only until that item's next pass ends; never saved.
    typed: HashMap<String, String>,
}

/// Forgets a typed password when the pass that used it ends, however it ends.
struct ForgetTyped<'a> {
    service: &'a StagingService,
    id: &'a str,
}

impl Drop for ForgetTyped<'_> {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.service.inner.lock() {
            inner.typed.remove(self.id);
        }
    }
}

pub struct StagingService {
    config: StagingConfig,
    ledger_path: PathBuf,
    tools: Tools,
    inner: Mutex<Inner>,
    /// Held for the length of one scan, so passes never overlap.
    pass: tokio::sync::Mutex<()>,
}

impl StagingService {
    pub fn new(config: StagingConfig, data_dir: &Path, tools: Tools) -> Self {
        let ledger_path = data_dir.join("staging.json");
        let mut ledger = match std::fs::read(&ledger_path) {
            Ok(bytes) => serde_json::from_slice::<Ledger>(&bytes).unwrap_or_else(|error| {
                let aside = ledger_path.with_extension(format!("corrupt-{}", now()));
                tracing::error!(%error, aside = %aside.display(), "staging ledger is unreadable and was set aside");
                let _ = std::fs::rename(&ledger_path, aside);
                Ledger::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ledger::default(),
            Err(error) => {
                tracing::error!(%error, "staging ledger could not be read");
                Ledger::default()
            }
        };
        // A restart interrupts preparing; the work dir holds the state, so the
        // item simply runs again.
        for (id, item) in ledger.items.iter_mut() {
            if item.status == ItemStatus::Preparing {
                item.status = ItemStatus::Queued;
            }
            // Ledgers from before the flag: whatever has produced anything or
            // has a work dir already took its entry.
            item.adopted |= !item.releases.is_empty()
                || !matches!(item.status, ItemStatus::Queued | ItemStatus::Failed(_))
                || config.dir.join(WORK).join(id).exists();
        }
        Self {
            config,
            ledger_path,
            tools,
            inner: Mutex::new(Inner {
                ledger,
                seen: HashMap::new(),
                typed: HashMap::new(),
            }),
            pass: tokio::sync::Mutex::new(()),
        }
    }

    pub fn config(&self) -> &StagingConfig {
        &self.config
    }

    pub fn is_scanning(&self) -> bool {
        self.pass.try_lock().is_err()
    }

    pub fn list(&self) -> Vec<ItemView> {
        let inner = self.inner.lock().expect("staging ledger lock");
        let mut items: Vec<_> = inner.ledger.items.iter().collect();
        items.sort_by(|(_, a), (_, b)| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.entry.cmp(&b.entry))
        });
        items
            .into_iter()
            .map(|(id, item)| view_of(&self.config.dir.join(REVIEW), id, item))
            .collect()
    }

    fn dir(&self, kind: &str, id: &str) -> PathBuf {
        self.config.dir.join(kind).join(id)
    }

    fn persist(&self, inner: &Inner) {
        let result = serde_json::to_vec_pretty(&inner.ledger)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let temp = self.ledger_path.with_extension("json.tmp");
                std::fs::write(&temp, bytes)?;
                std::fs::rename(&temp, &self.ledger_path)
            });
        if let Err(error) = result {
            tracing::error!(%error, path = %self.ledger_path.display(), "staging ledger could not be saved");
        }
    }

    /// Changes one item, saves the ledger and tells the browser.
    fn update<R>(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        change: impl FnOnce(&mut Item) -> R,
    ) -> Option<R> {
        let (result, view) = {
            let mut inner = self.inner.lock().expect("staging ledger lock");
            let typed = inner.typed.get(id).cloned();
            let item = inner.ledger.items.get_mut(id)?;
            let result = change(item);
            item.updated_at = now();
            Self::redact(item, typed.as_deref());
            let view = view_of(&self.config.dir.join(REVIEW), id, item);
            self.persist(&inner);
            (result, view)
        };
        let _ = host
            .events
            .publish(EVENT_CHANNEL, &serde_json::json!({ "item": view }));
        Some(result)
    }

    /// A typed password never reaches the ledger or the browser, even if a
    /// tool echoes it back in an error.
    fn redact(item: &mut Item, typed: Option<&str>) {
        let Some(password) = typed.filter(|password| !password.is_empty()) else {
            return;
        };
        let scrub = |text: &mut String| *text = text.replace(password, "***");
        if let Some(detail) = &mut item.detail {
            scrub(detail);
        }
        for status in std::iter::once(&mut item.status)
            .chain(item.releases.iter_mut().map(|record| &mut record.status))
        {
            if let ItemStatus::Failed(message) = status {
                scrub(message);
            }
        }
    }

    fn record_release(item: &mut Item, record: ReleaseRecord) {
        match item.releases.iter_mut().find(|r| r.name == record.name) {
            Some(existing) => *existing = record,
            None => item.releases.push(record),
        }
    }

    fn taken_names(&self, id: &str) -> HashSet<String> {
        let inner = self.inner.lock().expect("staging ledger lock");
        inner
            .ledger
            .items
            .get(id)
            .map(|item| item.releases.iter().map(|r| r.name.clone()).collect())
            .unwrap_or_default()
    }

    /// Looks at the inbox once. An entry is ready when its fingerprint matches
    /// the previous look, so a download still growing is left alone.
    async fn observe(&self, names: Vec<String>) -> HashSet<String> {
        let dir = self.config.dir.clone();
        let looked = tokio::task::spawn_blocking(move || {
            names
                .into_iter()
                .map(|name| {
                    let print = fingerprint(&dir.join(&name)).ok();
                    (name, print)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let mut inner = self.inner.lock().expect("staging ledger lock");
        let present: HashSet<_> = looked.iter().map(|(name, _)| name.clone()).collect();
        inner.seen.retain(|name, _| present.contains(name));
        let mut ready = HashSet::new();
        for (name, print) in looked {
            let Some(print) = print else { continue };
            if !print.in_progress && inner.seen.get(&name) == Some(&print) {
                ready.insert(name);
            } else {
                inner.seen.insert(name, print);
            }
        }
        ready
    }

    /// One pass: find finished downloads, then prepare every queued item.
    /// Returns `false` when another pass is already running. `settle` waits
    /// that long and looks again, for an operator who does not want to wait a
    /// poll for entries seen for the first time.
    pub async fn scan(&self, host: &StagingHost<'_>, settle: Option<Duration>) -> bool {
        let Ok(_pass) = self.pass.try_lock() else {
            return false;
        };
        let dir = self.config.dir.clone();
        let names = match tokio::task::spawn_blocking(move || list_entries(&dir)).await {
            Ok(Ok(names)) => names,
            Ok(Err(error)) => {
                tracing::error!(%error, dir = %self.config.dir.display(), "staging folder cannot be read");
                return true;
            }
            Err(_) => return true,
        };
        let mut ready = self.observe(names.clone()).await;
        if let Some(settle) = settle {
            if names.iter().any(|name| !ready.contains(name)) {
                tokio::time::sleep(settle).await;
                ready = self.observe(names.clone()).await;
            }
        }
        for name in names.iter().filter(|name| ready.contains(*name)) {
            self.admit(name, host);
        }
        let queued: Vec<String> = {
            let inner = self.inner.lock().expect("staging ledger lock");
            let mut queued: Vec<_> = inner
                .ledger
                .items
                .iter()
                .filter(|(_, item)| item.status == ItemStatus::Queued)
                .map(|(id, item)| (item.updated_at.clone(), id.clone()))
                .collect();
            queued.sort();
            queued.into_iter().map(|(_, id)| id).collect()
        };
        for id in queued {
            self.process(&id, host).await;
        }
        true
    }

    /// Gives a finished inbox entry a queued item, unless it already has one.
    fn admit(&self, name: &str, host: &StagingHost<'_>) {
        let id = {
            let mut inner = self.inner.lock().expect("staging ledger lock");
            // An item that has not taken its entry yet (queued, preparing, or
            // failed before adoption) already owns it. Without this an entry
            // that cannot be adopted would get a new item every poll.
            if inner
                .ledger
                .items
                .values()
                .any(|item| item.entry == name && !item.adopted)
            {
                return;
            }
            let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
            inner.ledger.items.insert(
                id.clone(),
                Item {
                    entry: name.to_string(),
                    status: ItemStatus::Queued,
                    updated_at: now(),
                    detail: None,
                    releases: Vec::new(),
                    adopted: false,
                },
            );
            self.persist(&inner);
            id
        };
        self.update(&id, host, |_| ());
    }

    async fn blocking<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| error.to_string())
    }

    async fn process(&self, id: &str, host: &StagingHost<'_>) {
        let _forget = ForgetTyped { service: self, id };
        let Some((entry, adopted)) = self.update(id, host, |item| {
            item.status = ItemStatus::Preparing;
            item.detail = None;
            (item.entry.clone(), item.adopted)
        }) else {
            return;
        };
        let work = self.dir(WORK, id);
        let originals = self.dir(ORIGINALS, id);
        if adopted && !work.exists() {
            // A crash after the sweep emptied the work dir but before the
            // status was saved: the recorded outcomes are the whole result.
            return self.finish(id, host, &work, &originals).await;
        }
        if !adopted {
            let (inbox, into) = (self.config.dir.join(&entry), work.clone());
            // Present already means a crash after the move and before the flag
            // below; never delete from the inbox on a guess.
            let taken = work.join(&entry).exists();
            let moved =
                Self::blocking(move || if taken { Ok(()) } else { adopt(&inbox, &into) }).await;
            match moved {
                Ok(Ok(())) => {
                    self.update(id, host, |item| item.adopted = true);
                }
                Ok(Err(error)) => return self.fail(id, host, error.to_string()),
                Err(message) => return self.fail(id, host, message),
            }
        }
        // Adopted: the entry lives in the work dir. This path does not exist,
        // so preparing never looks at the inbox again.
        let entry_path = work.join(".resume").join(&entry);
        let typed = self
            .inner
            .lock()
            .expect("staging ledger lock")
            .typed
            .get(id)
            .cloned();
        let mut tools = self.tools.clone();
        if let Some(password) = &typed {
            tools.passwords = Passwords::new(vec![password.clone()]);
        }
        let (prepare_work, prepare_originals) = (work.clone(), originals.clone());
        let prepared = Self::blocking(move || {
            prepare_entry(&entry_path, &prepare_work, &prepare_originals, &tools)
        })
        .await;
        let prepared = match prepared {
            Ok(Ok(prepared)) => prepared,
            // The archive is fine; it waits for a password the operator adds.
            Ok(Err(StagingError::PasswordRequired(_))) => {
                self.update(id, host, |item| {
                    item.status = ItemStatus::Review(ReviewReason::PasswordRequired);
                    item.detail = typed
                        .is_some()
                        .then(|| "The password you entered did not open it.".to_string());
                });
                return;
            }
            Ok(Err(error)) => return self.fail(id, host, error.to_string()),
            Err(message) => return self.fail(id, host, message),
        };

        let target = self.config.target.clone();
        let artists = prepared
            .releases
            .iter()
            .map(|release| release.key.artist.clone())
            .collect();
        let index = Self::blocking(move || index_library(&target, &artists)).await;
        let index = match index {
            Ok(Ok(index)) => index,
            Ok(Err(error)) => return self.fail(id, host, error.to_string()),
            Err(error) => return self.fail(id, host, error),
        };
        let decisions = plan(prepared.releases, &index, &self.config.target);

        // A damaged release is never planned or imported on its own. It keeps
        // its artist, so Approve imports it: the operator's "keep anyway".
        for (release, detail) in &prepared.damaged {
            self.park_release(
                id,
                host,
                release,
                ItemStatus::Review(ReviewReason::DamagedAudio),
                Some(detail.clone()),
            )
            .await;
        }

        // A release holding two copies of a track would import the copy as an
        // extra track, so it waits for Remove copies, or Approve to keep them.
        for (release, groups) in &prepared.copies {
            self.park_release(
                id,
                host,
                release,
                ItemStatus::Review(ReviewReason::DuplicateTracks),
                Some(describe(groups)),
            )
            .await;
        }

        // Imports and reviews first: a duplicate points at the release that
        // won, which must be settled before the loser is parked.
        let mut settled: HashMap<PathBuf, PathBuf> = HashMap::new();
        let mut duplicates = Vec::new();
        let mut replacing = Vec::new();
        for decision in decisions {
            // The audio has the last word on a release the tags call new: it
            // may be a copy of one already held, or a better copy of one that
            // waits.
            let decision = match decision {
                Decision::Import { release, dest } => {
                    match self.audio_verdict(&release, &index, &[]).await {
                        AudioVerdict::Duplicate { kept, evidence } => {
                            let parked = self
                                .park_duplicate(id, host, &release, kept, evidence)
                                .await;
                            if let Some(path) = parked {
                                settled.insert(release.dir.clone(), path);
                            }
                            continue;
                        }
                        AudioVerdict::Keep { beaten } => {
                            replacing.push((release.dir.clone(), beaten));
                            Decision::Import { release, dest }
                        }
                    }
                }
                other => other,
            };
            match decision {
                Decision::Import { release, dest } if !self.config.auto_import => {
                    let detail = ready_detail(&dest);
                    let parked = self
                        .park_release(
                            id,
                            host,
                            &release,
                            ItemStatus::Review(ReviewReason::ReadyToImport),
                            Some(detail),
                        )
                        .await;
                    if let Some(path) = parked {
                        settled.insert(release.dir.clone(), path);
                    }
                }
                Decision::Import { release, dest } => {
                    match self.import(host, &release.dir, &dest).await {
                        Ok(()) => {
                            self.record_outcome(
                                id,
                                host,
                                &release,
                                ItemStatus::Imported { dest: dest.clone() },
                            );
                            settled.insert(release.dir.clone(), dest.clone());
                            (host.on_imported)(&dest);
                        }
                        Err(ImportFailure::Exists) => {
                            let detail = exists_detail(&dest);
                            let parked = self
                                .park_release(
                                    id,
                                    host,
                                    &release,
                                    ItemStatus::Review(ReviewReason::DestinationExists),
                                    Some(detail),
                                )
                                .await;
                            if let Some(path) = parked {
                                settled.insert(release.dir.clone(), path);
                            }
                        }
                        Err(ImportFailure::Other(message)) => {
                            self.record_outcome(id, host, &release, ItemStatus::Failed(message));
                        }
                    }
                }
                Decision::Review {
                    release,
                    reason,
                    detail,
                } => {
                    let parked = self
                        .park_release(id, host, &release, ItemStatus::Review(reason), Some(detail))
                        .await;
                    if let Some(path) = parked {
                        settled.insert(release.dir.clone(), path);
                    }
                }
                Decision::Duplicate { release, kept } => duplicates.push((release, kept)),
            }
        }
        for (release, kept) in duplicates {
            // A library copy is already settled. A winner that failed to
            // import stays put, and so does its loser, so a retry plans the
            // pair again.
            let kept = if kept.starts_with(&self.config.target) {
                kept
            } else if let Some(kept) = settled.get(&kept) {
                kept.clone()
            } else {
                continue;
            };
            self.park_duplicate(id, host, &release, kept, Evidence::SameAlbum)
                .await;
        }
        for (dir, beaten) in replacing {
            if let Some(kept) = settled.get(&dir) {
                self.replace_copies(host, &beaten, kept);
            }
        }
        for (path, reason) in prepared.review {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "unknown".into());
            self.park_dir(
                id,
                host,
                path,
                name,
                None,
                0,
                None,
                ItemStatus::Review(reason),
                None,
                None,
            )
            .await;
        }
        self.finish(id, host, &work, &originals).await;
    }

    fn fail(&self, id: &str, host: &StagingHost<'_>, message: String) {
        self.update(id, host, |item| item.status = ItemStatus::Failed(message));
    }

    fn record_outcome(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        release: &crate::staging::plan::Release,
        status: ItemStatus,
    ) {
        let name = unique_name(&release.folder, &self.taken_names(id), None);
        self.update(id, host, |item| {
            Self::record_release(
                item,
                ReleaseRecord {
                    name,
                    artist: release.artist.clone(),
                    folder: release.folder.clone(),
                    tracks: release.tracks,
                    quality: Some(release.quality),
                    status,
                    detail: None,
                    kept: None,
                    different_from: Vec::new(),
                },
            )
        });
    }

    async fn park_release(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        release: &crate::staging::plan::Release,
        status: ItemStatus,
        detail: Option<String>,
    ) -> Option<PathBuf> {
        self.park_dir(
            id,
            host,
            release.dir.clone(),
            release.folder.clone(),
            release.artist.clone(),
            release.tracks,
            Some(release.quality),
            status,
            detail,
            None,
        )
        .await
    }

    /// Files a release that another copy holds. It waits in `_review` for the
    /// operator to choose which copy stays, unless auto import is on, which
    /// parks it in `_duplicates` as it always did.
    async fn park_duplicate(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        release: &Release,
        kept: PathBuf,
        evidence: Evidence,
    ) -> Option<PathBuf> {
        let status = if self.config.auto_import {
            ItemStatus::Duplicate { kept: kept.clone() }
        } else {
            ItemStatus::Review(ReviewReason::DuplicateRelease)
        };
        self.park_dir(
            id,
            host,
            release.dir.clone(),
            release.folder.clone(),
            release.artist.clone(),
            release.tracks,
            Some(release.quality),
            status,
            Some(evidence_detail(evidence)),
            Some(kept),
        )
        .await
    }

    /// Records the outcome, then moves the folder into `_review/<id>` or
    /// `_duplicates/<id>` by the status. The record comes first so a crash
    /// between the two leaves a release the next pass finds and parks again.
    #[allow(clippy::too_many_arguments)]
    async fn park_dir(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        source: PathBuf,
        wanted: String,
        artist: Option<String>,
        tracks: u32,
        quality: Option<Quality>,
        status: ItemStatus,
        detail: Option<String>,
        kept: Option<PathBuf>,
    ) -> Option<PathBuf> {
        let kind = if matches!(status, ItemStatus::Duplicate { .. }) {
            DUPLICATES
        } else {
            REVIEW
        };
        let group = self.dir(kind, id);
        // A record whose folder was never moved is what a crash between the
        // record and the move leaves; this run takes it over instead of
        // adding a second row for the same release.
        let unmoved = {
            let inner = self.inner.lock().expect("staging ledger lock");
            inner.ledger.items.get(id).and_then(|item| {
                item.releases
                    .iter()
                    .find(|r| {
                        r.folder == wanted
                            && matches!(
                                r.status,
                                ItemStatus::Review(_) | ItemStatus::Duplicate { .. }
                            )
                            && !group.join(&r.name).exists()
                    })
                    .map(|r| r.name.clone())
            })
        };
        let name = unmoved.unwrap_or_else(|| {
            unique_name(
                &sanitize_component(&wanted),
                &self.taken_names(id),
                Some(&group),
            )
        });
        let target = group.join(&name);
        self.update(id, host, |item| {
            Self::record_release(
                item,
                ReleaseRecord {
                    name: name.clone(),
                    artist: artist.clone(),
                    folder: wanted.clone(),
                    tracks,
                    quality,
                    status: status.clone(),
                    detail: detail.clone(),
                    kept: kept.clone(),
                    different_from: Vec::new(),
                },
            )
        });
        let (from, to) = (source, target.clone());
        let moved = Self::blocking(move || move_path(&from, &to))
            .await
            .and_then(|result| result.map_err(|error| error.to_string()));
        match moved {
            Ok(()) => Some(target),
            Err(message) => {
                self.update(id, host, |item| {
                    if let Some(record) = item.releases.iter_mut().find(|r| r.name == name) {
                        record.status = ItemStatus::Failed(format!("could not park: {message}"));
                    }
                });
                None
            }
        }
    }

    /// Settles the item once every release has an outcome. With no failure the
    /// work dir holds only what the import left behind, which moves to
    /// `_originals`; a failure keeps the work dir for a retry.
    async fn finish(&self, id: &str, host: &StagingHost<'_>, work: &Path, originals: &Path) {
        let status = {
            let inner = self.inner.lock().expect("staging ledger lock");
            inner
                .ledger
                .items
                .get(id)
                .and_then(|item| aggregate(&item.releases))
        };
        let status = status.unwrap_or_else(|| {
            ItemStatus::Failed("no importable release was found in this entry".into())
        });
        if !matches!(status, ItemStatus::Failed(_)) {
            let (from, to) = (work.to_path_buf(), originals.to_path_buf());
            let swept = Self::blocking(move || merge_move(&from, &to))
                .await
                .and_then(|result| result.map_err(|error| error.to_string()));
            if let Err(message) = swept {
                tracing::warn!(%message, id, "leftover files could not be moved to _originals");
            }
        }
        self.update(id, host, |item| {
            item.detail = match &status {
                ItemStatus::Failed(message) => Some(message.clone()),
                _ => None,
            };
            item.status = status;
        });
    }

    async fn import(
        &self,
        host: &StagingHost<'_>,
        source: &Path,
        dest: &Path,
    ) -> Result<(), ImportFailure> {
        // A folder that is already there is a name clash, not a write target:
        // library authority refuses an existing directory outright, which
        // would turn every clash into a failure no retry can fix.
        if std::fs::symlink_metadata(dest).is_ok() {
            return Err(ImportFailure::Exists);
        }
        let _lease =
            host.write_queue
                .admit_write_target(dest, true)
                .map_err(|error| match error {
                    AuthorityError::NotEnrolled => ImportFailure::Other(format!(
                        "the library is not nominated for writing; run \
                     `soundrobe-server --nominate-library {}` on the server, then retry",
                        self.config.target.display()
                    )),
                    error => ImportFailure::Other(format!("library is not writable: {error}")),
                })?;
        let (source, target) = (source.to_path_buf(), dest.to_path_buf());
        let result = host
            .write_queue
            .run_for_folder_checked(dest, async move {
                spawn_write_blocking(move || import_dir(&source, &target)).await
            })
            .await;
        match result {
            Err(error) => Err(ImportFailure::Other(format!(
                "write queue unavailable: {error}"
            ))),
            Ok(Err(error)) => Err(ImportFailure::Other(error.to_string())),
            Ok(Ok(Err(StagingError::DestinationExists(_)))) => Err(ImportFailure::Exists),
            Ok(Ok(Err(error))) => Err(ImportFailure::Other(error.to_string())),
            Ok(Ok(Ok(_))) => Ok(()),
        }
    }

    /// The release of item `id` that a command acts on: the one `folder`
    /// names, or the only one `wanted` accepts.
    fn pick_release(
        &self,
        id: &str,
        folder: Option<&str>,
        wanted: fn(&ReleaseRecord) -> bool,
        waiting_for: &str,
        nothing: &str,
    ) -> Result<ReleaseRecord, String> {
        let inner = self.inner.lock().expect("staging ledger lock");
        let item = inner
            .ledger
            .items
            .get(id)
            .ok_or_else(|| format!("unknown staging item {id}"))?;
        if item.status == ItemStatus::Preparing {
            return Err("this item is still being prepared".into());
        }
        let waiting: Vec<_> = item.releases.iter().filter(|r| wanted(r)).collect();
        let record = match (folder, waiting.as_slice()) {
            (Some(folder), waiting) => waiting
                .iter()
                .find(|record| record.name == folder)
                .ok_or_else(|| format!("no release {folder:?} is {waiting_for}"))?,
            (None, [only]) => only,
            (None, []) => return Err(nothing.into()),
            (None, _) => {
                return Err("this item holds several releases; say which with `folder`".into())
            }
        };
        Ok((*record).clone())
    }

    /// Imports the release parked as `name` and records it. A destination
    /// that already exists is never merged into.
    async fn import_parked(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        name: &str,
        dest: &Path,
    ) -> Result<(), ImportFailure> {
        let parked = self.dir(REVIEW, id).join(name);
        if !parked.is_dir() {
            return Err(ImportFailure::Other(format!(
                "the parked release is missing on disk: {}",
                parked.display()
            )));
        }
        self.import(host, &parked, dest).await?;
        self.update(id, host, |item| {
            if let Some(record) = item.releases.iter_mut().find(|r| r.name == name) {
                record.status = ItemStatus::Imported {
                    dest: dest.to_path_buf(),
                };
            }
            if let Some(status) = aggregate(&item.releases) {
                item.status = status;
            }
        });
        let leftover = self.dir(ORIGINALS, id).join(REVIEW).join(name);
        let swept = Self::blocking(move || merge_move(&parked, &leftover))
            .await
            .and_then(|result| result.map_err(|error| error.to_string()));
        if let Err(message) = swept {
            tracing::warn!(%message, id, "left-behind files could not be moved to _originals");
        }
        // What waited as a copy of this release now has the library album to
        // be a copy of.
        self.repoint(&self.dir(REVIEW, id).join(name), dest, host);
        (host.on_imported)(dest);
        Ok(())
    }

    /// Imports a release that waits in `_review`. `folder` names it when the
    /// item holds several. A destination that already exists is refused and
    /// the release stays where it is.
    pub async fn approve(
        &self,
        id: &str,
        folder: Option<&str>,
        host: &StagingHost<'_>,
    ) -> Result<PathBuf, String> {
        let record = self.pick_release(
            id,
            folder,
            release_can_approve,
            "waiting for approval",
            "nothing in this item can be approved",
        )?;
        let artist = record.artist.as_deref().expect("approvable has an artist");
        let dest = destination(&self.config.target, artist, &record.folder);
        match self.import_parked(id, host, &record.name, &dest).await {
            Ok(()) => Ok(dest),
            Err(ImportFailure::Exists) => {
                Err(format!("destination already exists: {}", dest.display()))
            }
            Err(ImportFailure::Other(message)) => Err(message),
        }
    }

    /// Moves the worse copy of each pair of a release that waits as
    /// `duplicate-tracks` to `_duplicates/<id>/<name>/`, never deleting, then
    /// decides the release again as `process` would have: it is ready to
    /// import, imported when auto import is on, a duplicate of a library
    /// edition, or waiting on whatever else the planner finds. `folder` names
    /// the release when the item holds several.
    pub async fn remove_copies(
        &self,
        id: &str,
        folder: Option<&str>,
        host: &StagingHost<'_>,
    ) -> Result<CopiesRemoved, String> {
        let record = self.pick_release(
            id,
            folder,
            |record| record.status == ItemStatus::Review(ReviewReason::DuplicateTracks),
            "waiting on copies of a track",
            "nothing in this item has copies to remove",
        )?;
        let parked = self.dir(REVIEW, id).join(&record.name);
        if !parked.is_dir() {
            return Err(format!(
                "the parked release is missing on disk: {}",
                parked.display()
            ));
        }
        let aside = self.dir(DUPLICATES, id).join(&record.name);
        let (from, to, filed) = (parked.clone(), aside, record.clone());
        let moved = host
            .write_queue
            .run_for_folder_checked(&parked, async move {
                spawn_write_blocking(move || {
                    let removed = move_copies_aside(&from, &to)?;
                    let release = rescan(&from, &filed)
                        .map_err(|error| format!("moved {} aside, but {error}", removed.len()))?;
                    Ok::<_, String>((removed, release))
                })
                .await
            })
            .await
            .map_err(|error| format!("write queue unavailable: {error}"))?
            .map_err(|error| error.to_string())??;
        let (removed, release) = moved;

        let (target, artists) = (
            self.config.target.clone(),
            [release.key.artist.clone()].into(),
        );
        let index = Self::blocking(move || index_library(&target, &artists))
            .await?
            .map_err(|error| format!("moved the copies aside, but {error}"))?;
        let decision = plan(vec![release], &index, &self.config.target)
            .pop()
            .expect("one release, one decision");
        // The release was held back for its copies, so the audio has not yet
        // been compared with what else waits.
        let (decision, evidence, beaten) = match decision {
            Decision::Import { release, dest } => {
                match self
                    .audio_verdict(&release, &index, &record.different_from)
                    .await
                {
                    AudioVerdict::Duplicate { kept, evidence } => {
                        (Decision::Duplicate { release, kept }, evidence, Vec::new())
                    }
                    AudioVerdict::Keep { beaten } => (
                        Decision::Import { release, dest },
                        Evidence::SameAlbum,
                        beaten,
                    ),
                }
            }
            other => (other, Evidence::SameAlbum, Vec::new()),
        };
        let name = self
            .settle_parked(id, host, &record.name, decision, evidence)
            .await;
        if let Some(kept) = self.stands_at(id, &name) {
            self.replace_copies(host, &beaten, &kept);
        }
        let status = self
            .release_state(id, &name)
            .ok_or_else(|| "the release is no longer listed".to_string())?;
        Ok(CopiesRemoved { removed, status })
    }

    fn release_state(&self, id: &str, name: &str) -> Option<StatusParts> {
        let inner = self.inner.lock().expect("staging ledger lock");
        let item = inner.ledger.items.get(id)?;
        item.releases
            .iter()
            .find(|record| record.name == name)
            .map(release_status)
    }

    /// Where the release `name` of item `id` is now, for a copy to name as the
    /// one that stays: its library folder once imported, its place in
    /// `_review` while it waits, `None` once it is set aside.
    fn stands_at(&self, id: &str, name: &str) -> Option<PathBuf> {
        let inner = self.inner.lock().expect("staging ledger lock");
        let record = inner
            .ledger
            .items
            .get(id)?
            .releases
            .iter()
            .find(|record| record.name == name)?;
        match &record.status {
            ItemStatus::Imported { dest } => Some(dest.clone()),
            ItemStatus::Review(_) => Some(self.dir(REVIEW, id).join(name)),
            _ => None,
        }
    }

    /// Records what the planner decided about the release parked as `name`,
    /// the way `process` does for one fresh from preparation but in place: it
    /// stays in `_review` unless it imports (auto import) or is a duplicate of
    /// a library edition. Returns the release's name, which changes only when
    /// `_duplicates` already holds that one.
    async fn settle_parked(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        name: &str,
        decision: Decision,
        evidence: Evidence,
    ) -> String {
        let record = |change: Box<dyn FnOnce(&mut ReleaseRecord) + Send>| {
            self.update(id, host, |item| {
                if let Some(record) = item.releases.iter_mut().find(|r| r.name == name) {
                    change(record);
                }
                if let Some(status) = aggregate(&item.releases) {
                    item.status = status;
                }
            });
        };
        let wait = |reason: ReviewReason, detail: String| {
            record(Box::new(move |record| {
                record.status = ItemStatus::Review(reason);
                record.detail = Some(detail);
            }));
        };
        match decision {
            Decision::Import { dest, .. } => {
                wait(ReviewReason::ReadyToImport, ready_detail(&dest));
                if self.config.auto_import {
                    match self.import_parked(id, host, name, &dest).await {
                        Ok(()) => {}
                        Err(ImportFailure::Exists) => {
                            wait(ReviewReason::DestinationExists, exists_detail(&dest))
                        }
                        Err(ImportFailure::Other(message)) => record(Box::new(move |record| {
                            record.status = ItemStatus::Failed(message);
                        })),
                    }
                }
                name.to_string()
            }
            Decision::Review { reason, detail, .. } => {
                wait(reason, detail);
                name.to_string()
            }
            Decision::Duplicate { kept, .. } if !self.config.auto_import => {
                self.mark_duplicate(id, host, name, &kept, evidence_detail(evidence));
                name.to_string()
            }
            Decision::Duplicate { kept, .. } => {
                let mut taken = self.taken_names(id);
                taken.remove(name);
                let group = self.dir(DUPLICATES, id);
                let filed = unique_name(name, &taken, Some(&group));
                let (from, to) = (self.dir(REVIEW, id).join(name), group.join(&filed));
                let moved = Self::blocking(move || move_path(&from, &to))
                    .await
                    .and_then(|result| result.map_err(|error| error.to_string()));
                match moved {
                    Ok(()) => {
                        let filed_as = filed.clone();
                        record(Box::new(move |record| {
                            record.name = filed_as;
                            record.status = ItemStatus::Duplicate { kept };
                            record.detail = None;
                        }));
                        filed
                    }
                    Err(message) => {
                        record(Box::new(move |record| {
                            record.status =
                                ItemStatus::Failed(format!("could not park: {message}"));
                        }));
                        name.to_string()
                    }
                }
            }
        }
    }

    /// The copies held that `release` is compared with: albums the library
    /// lists for the same artist, and releases ready to import that wait in
    /// staging. A copy in `apart` is one the operator said is no duplicate.
    fn candidates(
        &self,
        release: &Release,
        index: &HashMap<ReleaseKey, LibraryRelease>,
        apart: &[PathBuf],
    ) -> Vec<Candidate> {
        if release.key.artist.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        let mut library: Vec<&LibraryRelease> = index
            .iter()
            .filter(|(key, _)| key.artist == release.key.artist)
            .map(|(_, held)| held)
            .filter(|held| !apart.contains(&held.dir))
            .collect();
        library.sort_by(|a, b| a.dir.cmp(&b.dir));
        found.extend(library.into_iter().map(|held| Candidate {
            held: Held {
                path: held.dir.clone(),
                quality: held.quality,
                tracks: held.tracks,
                waiting: false,
            },
            waiting: None,
        }));
        let inner = self.inner.lock().expect("staging ledger lock");
        for (other, item) in &inner.ledger.items {
            for record in &item.releases {
                let (Some(artist), Some(quality)) = (&record.artist, record.quality) else {
                    continue;
                };
                if record.status != ItemStatus::Review(ReviewReason::ReadyToImport)
                    || release_key(artist, "").artist != release.key.artist
                {
                    continue;
                }
                let path = self.dir(REVIEW, other).join(&record.name);
                if path == release.dir || apart.contains(&path) || !path.is_dir() {
                    continue;
                }
                found.push(Candidate {
                    held: Held {
                        path,
                        quality,
                        tracks: record.tracks,
                        waiting: true,
                    },
                    waiting: Some((other.clone(), record.name.clone())),
                });
            }
        }
        found
    }

    /// Compares a release with every copy held for its artist. A release that
    /// cannot be compared (no `fpcalc`, an unreadable folder) is no duplicate:
    /// nothing is flagged on a guess.
    async fn audio_verdict(
        &self,
        release: &Release,
        index: &HashMap<ReleaseKey, LibraryRelease>,
        apart: &[PathBuf],
    ) -> AudioVerdict {
        let candidates = self.candidates(release, index, apart);
        let nothing = AudioVerdict::Keep { beaten: Vec::new() };
        if candidates.is_empty() {
            return nothing;
        }
        let held: Vec<Held> = candidates.iter().map(|c| c.held.clone()).collect();
        let (release, fpcalc) = (release.clone(), self.tools.fpcalc.clone());
        match Self::blocking(move || judge(&release, &held, &fpcalc)).await {
            Ok(Ok(Verdict::Duplicate { kept, evidence })) => AudioVerdict::Duplicate {
                kept: candidates[kept].held.path.clone(),
                evidence,
            },
            Ok(Ok(Verdict::Keep { beaten })) => AudioVerdict::Keep {
                beaten: beaten
                    .into_iter()
                    .filter_map(|(index, evidence)| {
                        let (id, name) = candidates[index].waiting.clone()?;
                        Some((id, name, evidence))
                    })
                    .collect(),
            },
            Ok(Err(error)) => {
                tracing::warn!(%error, "a release could not be compared with held copies");
                nothing
            }
            Err(error) => {
                tracing::warn!(%error, "comparing a release with held copies failed");
                nothing
            }
        }
    }

    /// Makes the release `name` wait as a duplicate of `kept`, but only while
    /// it still waits: a pass judges copies minutes before it marks them, and
    /// the operator may have approved one in between. An import stands, and
    /// its destination comes back so the caller can defer to it.
    fn mark_duplicate(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        name: &str,
        kept: &Path,
        detail: String,
    ) -> Option<PathBuf> {
        self.update(id, host, |item| {
            let record = item.releases.iter_mut().find(|r| r.name == name)?;
            match &record.status {
                ItemStatus::Review(_) => {
                    record.status = ItemStatus::Review(ReviewReason::DuplicateRelease);
                    record.kept = Some(kept.to_path_buf());
                    record.detail = Some(detail);
                }
                ItemStatus::Imported { dest } => return Some(dest.clone()),
                _ => return None,
            }
            if let Some(status) = aggregate(&item.releases) {
                item.status = status;
            }
            None
        })
        .flatten()
    }

    /// A new release is the better copy: the waiting copies it replaces now
    /// wait as duplicates of it, along with every copy that waited on them.
    fn replace_copies(
        &self,
        host: &StagingHost<'_>,
        beaten: &[(String, String, Evidence)],
        kept: &Path,
    ) {
        for (id, name, evidence) in beaten {
            let replaced = self.dir(REVIEW, id).join(name);
            let detail = evidence_detail(*evidence);
            match self.mark_duplicate(id, host, name, kept, detail.clone()) {
                None => self.repoint(&replaced, kept, host),
                // Approved meanwhile: the library copy stays, and the new
                // download waits as its duplicate instead.
                Some(dest) => {
                    self.repoint(&replaced, &dest, host);
                    if let (Some(new_id), Some(new_name)) =
                        (kept.parent().and_then(Path::file_name), kept.file_name())
                    {
                        self.mark_duplicate(
                            &new_id.to_string_lossy(),
                            host,
                            &new_name.to_string_lossy(),
                            &dest,
                            detail,
                        );
                    }
                }
            }
        }
    }

    /// Points every release that waits as a copy of `from` at `to`.
    fn repoint(&self, from: &Path, to: &Path, host: &StagingHost<'_>) {
        let ids: Vec<String> = {
            let inner = self.inner.lock().expect("staging ledger lock");
            inner
                .ledger
                .items
                .iter()
                .filter(|(_, item)| {
                    item.releases
                        .iter()
                        .any(|record| record.kept.as_deref() == Some(from))
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in ids {
            self.update(&id, host, |item| {
                for record in &mut item.releases {
                    if record.kept.as_deref() == Some(from) {
                        record.kept = Some(to.to_path_buf());
                    }
                }
            });
        }
    }

    fn waiting_as_duplicate(record: &ReleaseRecord) -> bool {
        record.status == ItemStatus::Review(ReviewReason::DuplicateRelease)
    }

    fn pick_duplicate(&self, id: &str, folder: Option<&str>) -> Result<ReleaseRecord, String> {
        self.pick_release(
            id,
            folder,
            Self::waiting_as_duplicate,
            "waiting as a duplicate",
            "nothing in this item waits as a duplicate",
        )
    }

    fn parked_dir(&self, id: &str, record: &ReleaseRecord) -> Result<PathBuf, String> {
        let parked = self.dir(REVIEW, id).join(&record.name);
        if parked.is_dir() {
            Ok(parked)
        } else {
            Err(format!(
                "the parked release is missing on disk: {}",
                parked.display()
            ))
        }
    }

    /// Sets a duplicate aside in `_duplicates/<id>/<name>`, never deleting and
    /// never overwriting, so the copy that stays is the only one left in the
    /// queue. Refused when the copy that stays is no longer there, since the
    /// page that offered this may be out of date.
    pub async fn remove_duplicate(
        &self,
        id: &str,
        folder: Option<&str>,
        host: &StagingHost<'_>,
    ) -> Result<DuplicateResolved, String> {
        let record = self.pick_duplicate(id, folder)?;
        let kept = record
            .kept
            .clone()
            .filter(|kept| kept.is_dir())
            .ok_or_else(|| {
                "the copy it duplicates is no longer there, so this one stays; keep both or refresh"
                    .to_string()
            })?;
        let parked = self.parked_dir(id, &record)?;
        let mut taken = self.taken_names(id);
        taken.remove(&record.name);
        let group = self.dir(DUPLICATES, id);
        let filed = unique_name(&record.name, &taken, Some(&group));
        let (from, to) = (parked.clone(), group.join(&filed));
        host.write_queue
            .run_for_folder_checked(&parked, async move {
                spawn_write_blocking(move || {
                    move_path(&from, &to)
                        .map_err(|error| format!("could not move it aside: {error}"))
                })
                .await
            })
            .await
            .map_err(|error| format!("write queue unavailable: {error}"))?
            .map_err(|error| error.to_string())??;
        self.update(id, host, |item| {
            if let Some(found) = item.releases.iter_mut().find(|r| r.name == record.name) {
                found.name = filed.clone();
                found.status = ItemStatus::Duplicate { kept };
            }
            if let Some(status) = aggregate(&item.releases) {
                item.status = status;
            }
        });
        let status = self
            .release_state(id, &filed)
            .ok_or_else(|| "the release is no longer listed".to_string())?;
        Ok(DuplicateResolved { status })
    }

    /// The operator heard a different recording: the release is no duplicate.
    /// It becomes ready to import (imported when auto import is on), and it
    /// and the copy it was flagged against remember each other.
    pub async fn keep_both(
        &self,
        id: &str,
        folder: Option<&str>,
        host: &StagingHost<'_>,
    ) -> Result<DuplicateResolved, String> {
        let record = self.pick_duplicate(id, folder)?;
        let parked = self.parked_dir(id, &record)?;
        let artist = record
            .artist
            .clone()
            .ok_or_else(|| "this release names no artist, so it cannot be imported".to_string())?;
        let dest = destination(&self.config.target, &artist, &record.folder);
        let release = rescan(&parked, &record)?;
        let kept = record.kept.clone();
        self.update(id, host, |item| {
            if let Some(found) = item.releases.iter_mut().find(|r| r.name == record.name) {
                found.different_from.extend(kept.clone());
                found.different_from.dedup();
                found.kept = None;
            }
        });
        if let Some(kept) = &kept {
            if let Some((other, name)) = self.waiting_at(kept) {
                self.update(&other, host, |item| {
                    if let Some(found) = item.releases.iter_mut().find(|r| r.name == name) {
                        found.different_from.push(parked.clone());
                    }
                });
            }
        }
        // Not planned again: the tags may be what made it look like a copy.
        let name = self
            .settle_parked(
                id,
                host,
                &record.name,
                Decision::Import { release, dest },
                Evidence::SameAlbum,
            )
            .await;
        let status = self
            .release_state(id, &name)
            .ok_or_else(|| "the release is no longer listed".to_string())?;
        Ok(DuplicateResolved { status })
    }

    /// Makes this release the copy that stays, when the one that stays is
    /// another release waiting in staging: this one becomes ready to import,
    /// and the old keeper and every copy that waited on it wait on this one.
    pub async fn keep_this(
        &self,
        id: &str,
        folder: Option<&str>,
        host: &StagingHost<'_>,
    ) -> Result<DuplicateResolved, String> {
        let record = self.pick_duplicate(id, folder)?;
        let kept = record
            .kept
            .clone()
            .ok_or_else(|| "it names no copy that stays".to_string())?;
        if kept.starts_with(&self.config.target) {
            return Err(
                "the copy that stays is a library album; replacing a library album is for the \
                 upgrade review, not for this button"
                    .into(),
            );
        }
        let (old_id, old_name) = self.waiting_at(&kept).ok_or_else(|| {
            "the copy that stays is no longer waiting, so this one cannot replace it".to_string()
        })?;
        let parked = self.parked_dir(id, &record)?;
        let artist = record
            .artist
            .clone()
            .ok_or_else(|| "this release names no artist, so it cannot be imported".to_string())?;
        let dest = destination(&self.config.target, &artist, &record.folder);
        let release = rescan(&parked, &record)?;
        let detail = record.detail.clone().unwrap_or_default();
        self.update(id, host, |item| {
            if let Some(found) = item.releases.iter_mut().find(|r| r.name == record.name) {
                found.kept = None;
            }
        });
        let name = self
            .settle_parked(
                id,
                host,
                &record.name,
                Decision::Import { release, dest },
                Evidence::SameAlbum,
            )
            .await;
        let stands = self.stands_at(id, &name).unwrap_or(parked);
        self.repoint(&kept, &stands, host);
        self.mark_duplicate(&old_id, host, &old_name, &stands, detail);
        let status = self
            .release_state(id, &name)
            .ok_or_else(|| "the release is no longer listed".to_string())?;
        Ok(DuplicateResolved { status })
    }

    /// The item and release name of the release waiting at `path`.
    fn waiting_at(&self, path: &Path) -> Option<(String, String)> {
        let inner = self.inner.lock().expect("staging ledger lock");
        inner.ledger.items.iter().find_map(|(id, item)| {
            item.releases
                .iter()
                .find(|record| {
                    matches!(record.status, ItemStatus::Review(_))
                        && self.dir(REVIEW, id).join(&record.name) == path
                })
                .map(|record| (id.clone(), record.name.clone()))
        })
    }

    /// Queues a failed item (or one waiting for a password) to be prepared
    /// again on the next pass. What it already imported or parked is kept.
    /// A `password` is tried on that archive only, first, during that pass.
    pub fn retry(
        &self,
        id: &str,
        password: Option<&str>,
        host: &StagingHost<'_>,
    ) -> Result<(), String> {
        {
            let mut inner = self.inner.lock().expect("staging ledger lock");
            let item = inner
                .ledger
                .items
                .get(id)
                .ok_or_else(|| format!("unknown staging item {id}"))?;
            if !item_can_retry(item) {
                return Err(
                    "only a failed item or one waiting for a password can be retried".into(),
                );
            }
            if let Some(password) = password {
                if item.status != ItemStatus::Review(ReviewReason::PasswordRequired) {
                    return Err("a password can only be given to an archive waiting for one".into());
                }
                if password.is_empty() {
                    return Err("enter the archive's password".into());
                }
                inner.typed.insert(id.to_string(), password.to_string());
            }
        }
        self.update(id, host, |item| {
            item.status = ItemStatus::Queued;
            item.detail = None;
            item.releases
                .retain(|record| !matches!(record.status, ItemStatus::Failed(_)));
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::staging::test_support::{
        fake_lsar, real_flac, single_image_entry, tools, touch, tree, write_script, TempDir,
    };
    use std::sync::Mutex as StdMutex;

    struct Rig {
        dir: TempDir,
        staging: PathBuf,
        data: PathBuf,
        music: PathBuf,
        library: PathBuf,
    }

    fn rig() -> Rig {
        let dir = TempDir::new();
        let library = dir.join("libraries");
        let music = library.join("music");
        std::fs::create_dir_all(&music).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        Rig {
            staging: dir.join("staging"),
            data: dir.join("data"),
            music: music.canonicalize().unwrap(),
            library,
            dir,
        }
    }

    impl Rig {
        fn service(&self, tools: Tools) -> StagingService {
            self.service_importing(tools, true)
        }

        fn service_importing(&self, tools: Tools, auto_import: bool) -> StagingService {
            let config = StagingConfig::from_sources(
                Some(self.staging.clone()),
                None,
                Some(if auto_import { "true" } else { "false" }),
                &self.library,
            )
            .unwrap()
            .unwrap();
            StagingService::new(config, &self.data, tools)
        }
    }

    /// Runs `pass` with a host that records what was imported.
    async fn scan(service: &StagingService, imported: &StdMutex<Vec<PathBuf>>) {
        let record = |dest: &Path| imported.lock().unwrap().push(dest.to_path_buf());
        let queue = WriteQueue::default();
        let events = EventBus::default();
        let host = StagingHost {
            write_queue: &queue,
            events: &events,
            on_imported: &record,
        };
        assert!(service.scan(&host, None).await);
    }

    fn host_for<R>(use_host: impl FnOnce(&StagingHost<'_>) -> R) -> R {
        let queue = WriteQueue::default();
        let events = EventBus::default();
        let noop = |_: &Path| {};
        use_host(&StagingHost {
            write_queue: &queue,
            events: &events,
            on_imported: &noop,
        })
    }

    /// A `7z` that cannot read RAR5 and a `unar` that opens the archive only
    /// with `hunter2`, as the real tools behave on the operator's downloads.
    fn rar5_tools(dir: &TempDir) -> Tools {
        let seven = dir.join("fake7z");
        write_script(
            &seven,
            "echo \"ERROR: Unsupported Method $*\" >&2\nexit 2\n",
        );
        let unar = dir.join("fakeunar");
        write_script(
            &unar,
            &"out=\npw=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) out=\"$2\"; shift;; -p) pw=\"$2\"; shift;; esac; shift; done\n\
if [ \"$pw\" = hunter2 ]; then mkdir -p \"$out/George Michael/1987 - Faith\"; cp '{sample}' \"$out/George Michael/1987 - Faith/01.flac\"; cp '{sample}' \"$out/George Michael/1987 - Faith/02.flac\"; exit 0; fi\n\
echo \"This archive requires a password (tried [$pw])\" >&2\nexit 1\n"
            .replace("{sample}", &real_flac(dir.path()).to_string_lossy()),
        );
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.unar = Some(unar);
        tools.lsar = Some(fake_lsar(&dir.join("fakelsar"), "[]"));
        tools
    }

    #[tokio::test]
    async fn a_locked_archive_waits_for_its_password_across_a_restart_and_opens_with_it() {
        let rig = rig();
        touch(&rig.staging.join("Faith.rar"), "Rar!");
        let imported = StdMutex::new(Vec::new());

        let service = rig.service(rar5_tools(&rig.dir));
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let id = serde_json::to_value(&service.list()[0]).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        host_for(|host| service.retry(&id, Some("wrong-one"), host)).unwrap();
        scan(&service, &imported).await;
        let items = service.list();
        assert_eq!(items.len(), 1);
        let item = serde_json::to_value(&items[0]).unwrap();
        assert_eq!(item["status"], "review");
        assert_eq!(item["reason"], "password-required");
        assert_eq!(item["canRetry"], true);
        let text = item.to_string();
        assert!(
            !text.contains("wrong-one"),
            "the tool echoed the password but the renderer must not see it: {text}"
        );
        assert!(
            rig.staging
                .join(".work")
                .join(&id)
                .join("Faith.rar")
                .exists(),
            "the archive waits in the work dir"
        );
        drop(service);

        // The server restarts; the item still waits, and the operator types it.
        let service = rig.service(rar5_tools(&rig.dir));
        assert_eq!(service.list().len(), 1, "statuses survive a restart");
        host_for(|host| service.retry(&id, Some("hunter2"), host)).unwrap();
        scan(&service, &imported).await;
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["status"], "imported", "{item}");
        assert!(rig
            .music
            .join("George Michael/1987 - Faith/01.flac")
            .exists());
        assert_eq!(imported.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_second_download_of_an_album_already_imported_is_parked_not_imported_again() {
        let rig = rig();
        let imported = StdMutex::new(Vec::new());
        let service = rig.service(tools());
        single_image_entry(&rig.staging.join("Faith (web rip)"));
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let kept = rig.music.join("George Michael/1987 - Faith");
        assert_eq!(
            imported.lock().unwrap().as_slice(),
            std::slice::from_ref(&kept)
        );

        single_image_entry(&rig.staging.join("George Michael - Faith [EAC]"));
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let items = serde_json::to_value(service.list()).unwrap();
        let second = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["entry"] == "George Michael - Faith [EAC]")
            .unwrap();
        assert_eq!(second["status"], "duplicate", "{second}");
        assert_eq!(second["kept"], kept.to_string_lossy().as_ref());
        assert_eq!(
            imported.lock().unwrap().len(),
            1,
            "the library holds one Faith"
        );
        let artist_dirs: Vec<_> = std::fs::read_dir(rig.music.join("George Michael"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(artist_dirs, ["1987 - Faith"]);

        // A better edition waits, and says which library copy it would replace.
        let better = rig.staging.join("Faith (with rip log)");
        single_image_entry(&better);
        touch(
            &better.join("1987 - Faith/Faith.log"),
            "EAC extraction logfile",
        );
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let items = serde_json::to_value(service.list()).unwrap();
        let waiting = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["entry"] == "Faith (with rip log)")
            .unwrap();
        let release = &waiting["releases"][0];
        assert_eq!(release["reason"], "upgrades-library", "{waiting}");
        let detail = release["detail"].as_str().unwrap();
        assert!(
            detail.contains(&kept.to_string_lossy().into_owned()),
            "{detail}"
        );
        assert!(detail.contains("with a rip log"), "{detail}");
    }

    #[tokio::test]
    async fn a_password_typed_for_one_archive_opens_it_and_is_never_written_down() {
        let rig = rig();
        touch(&rig.staging.join("Faith.rar"), "Rar!");
        let imported = StdMutex::new(Vec::new());
        let service = rig.service(rar5_tools(&rig.dir));
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["reason"], "password-required");
        let id = item["id"].as_str().unwrap().to_string();

        // A wrong guess sends it back to wait, saying so without echoing it.
        host_for(|host| service.retry(&id, Some("letmein"), host)).unwrap();
        scan(&service, &imported).await;
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["reason"], "password-required", "{item}");
        assert!(
            item["detail"].as_str().unwrap().contains("did not open"),
            "{item}"
        );

        host_for(|host| service.retry(&id, Some("hunter2"), host)).unwrap();
        scan(&service, &imported).await;
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["status"], "imported", "{item}");
        assert_eq!(imported.lock().unwrap().len(), 1);

        let ledger = std::fs::read_to_string(rig.data.join("staging.json")).unwrap();
        for typed in ["letmein", "hunter2"] {
            assert!(
                !ledger.contains(typed),
                "typed passwords stay out of the ledger"
            );
            assert!(!item.to_string().contains(typed));
        }
    }

    #[tokio::test]
    async fn a_password_is_only_taken_for_an_archive_waiting_for_one() {
        let rig = rig();
        touch(&rig.staging.join("Broken.rar"), "not a rar");
        let imported = StdMutex::new(Vec::new());
        let service = rig.service(tools());
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["status"], "failed", "{item}");
        let id = item["id"].as_str().unwrap().to_string();
        let refused = host_for(|host| service.retry(&id, Some("hunter2"), host)).unwrap_err();
        assert!(refused.contains("password"), "{refused}");
        host_for(|host| service.retry(&id, None, host)).unwrap();
    }

    #[tokio::test]
    async fn an_interrupted_item_resumes_from_its_work_dir_after_a_restart() {
        let rig = rig();
        // A previous run adopted the entry, then died while preparing.
        let work = rig.staging.join(".work/abc123abc123");
        single_image_entry(&work.join("George Michael"));
        std::fs::write(
            rig.data.join("staging.json"),
            serde_json::json!({"items": {"abc123abc123": {
                "entry": "George Michael", "status": "Preparing",
                "updatedAt": "2026-12-08T00:00:00Z", "detail": null, "releases": []
            }}})
            .to_string(),
        )
        .unwrap();
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        // One pass is enough: the item is already past its two-poll wait.
        scan(&service, &imported).await;
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["status"], "imported", "{item}");
        assert!(
            tree(&rig.music).contains(&"George Michael/1987 - Faith/01 - Song 1.flac".to_string())
        );
        assert!(!work.exists());
        assert_eq!(service.list().len(), 1, "no second item for the same entry");
    }

    #[tokio::test]
    async fn without_auto_import_a_clean_release_waits_for_approval_then_imports() {
        // Nothing reaches the library until the operator approves it.
        let rig = rig();
        let config =
            StagingConfig::from_sources(Some(rig.staging.clone()), None, None, &rig.library)
                .unwrap()
                .unwrap();
        let service = StagingService::new(config, &rig.data, tools());
        let imported = StdMutex::new(Vec::new());
        single_image_entry(&rig.staging.join("Faith (web rip)"));
        scan(&service, &imported).await;
        scan(&service, &imported).await;

        assert!(imported.lock().unwrap().is_empty());
        assert!(!rig.music.join("George Michael").exists());
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        let release = &item["releases"][0];
        assert_eq!(release["reason"], "ready-to-import", "{item}");
        assert_eq!(release["canApprove"], true, "{item}");
        let dest = rig.music.join("George Michael/1987 - Faith");
        assert!(
            release["detail"]
                .as_str()
                .unwrap()
                .contains(&dest.to_string_lossy().into_owned()),
            "{item}"
        );

        let id = item["id"].as_str().unwrap().to_string();
        let (queue, events) = (WriteQueue::default(), EventBus::default());
        let record = |dest: &Path| imported.lock().unwrap().push(dest.to_path_buf());
        let host = StagingHost {
            write_queue: &queue,
            events: &events,
            on_imported: &record,
        };
        assert_eq!(service.approve(&id, None, &host).await.unwrap(), dest);
        assert_eq!(
            imported.lock().unwrap().as_slice(),
            std::slice::from_ref(&dest)
        );
        assert!(
            tree(&rig.music).contains(&"George Michael/1987 - Faith/01 - Song 1.flac".to_string())
        );
    }

    #[test]
    fn a_copy_approved_while_a_pass_judged_it_stays_imported_and_the_new_copy_defers_to_it() {
        // A pass decided a new download beats a waiting copy; before it marked
        // that copy, the operator approved it. The import must stand, and the
        // new download must not become a second copy waiting to import.
        let rig = rig();
        let dest = rig.music.join("A/Album");
        let record = |status: serde_json::Value| {
            serde_json::json!({"name": "Album", "artist": "A", "folder": "Album", "tracks": 2,
                "quality": null, "status": status, "detail": null})
        };
        let imported = serde_json::json!({"Imported": {"dest": dest}});
        let ready = serde_json::json!({"Review": "ReadyToImport"});
        std::fs::write(
            rig.data.join("staging.json"),
            serde_json::json!({"items": {
                "w0": {"entry": "W", "status": imported, "updatedAt": "2026-12-11T00:00:00Z",
                       "detail": null, "releases": [record(imported.clone())], "adopted": true},
                "n0": {"entry": "N", "status": ready, "updatedAt": "2026-12-11T00:00:01Z",
                       "detail": null, "releases": [record(ready.clone())], "adopted": true}
            }})
            .to_string(),
        )
        .unwrap();
        let service = rig.service(tools());
        let new_copy = service.dir(REVIEW, "n0").join("Album");
        host_for(|host| {
            service.replace_copies(
                host,
                &[("w0".into(), "Album".into(), Evidence::IdenticalFiles)],
                &new_copy,
            )
        });

        let items = serde_json::to_value(service.list()).unwrap();
        let release = |id: &str| {
            items
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["id"] == id)
                .unwrap()["releases"][0]
                .clone()
        };
        assert_eq!(release("w0")["status"], "imported", "{items}");
        assert_eq!(release("n0")["reason"], "duplicate-release", "{items}");
        assert_eq!(
            release("n0")["kept"],
            dest.to_string_lossy().as_ref(),
            "{items}"
        );
    }

    #[tokio::test]
    async fn a_release_with_the_same_name_dropped_again_is_a_new_item() {
        let rig = rig();
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        single_image_entry(&rig.staging.join("George Michael"));
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        single_image_entry(&rig.staging.join("George Michael"));
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let items = service.list();
        assert_eq!(items.len(), 2);
        let statuses: Vec<_> = items
            .iter()
            .map(|item| serde_json::to_value(item).unwrap()["status"].clone())
            .collect();
        assert!(statuses.contains(&serde_json::json!("imported")));
        assert!(
            statuses.contains(&serde_json::json!("duplicate")),
            "the library already holds it, so the second drop is parked: {statuses:?}"
        );
    }

    fn zip_of(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, body) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body).unwrap();
        }
        writer.finish().unwrap();
    }

    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn status_of(item: &ItemView) -> String {
        serde_json::to_value(item).unwrap()["status"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[tokio::test]
    async fn a_same_named_download_that_arrives_before_a_retry_is_not_swallowed_by_the_old_item() {
        // After an archive's first step the work dir no longer holds the file
        // by its name, so the retry used to look for it in the inbox and adopt
        // whatever was there, including a download that was still growing.
        let rig = rig();
        let sample = std::fs::read(real_flac(rig.dir.path())).unwrap();
        zip_of(
            &rig.staging.join("Faith.zip"),
            &[("George Michael/1987 - Faith/01.flac", &sample)],
        );
        set_mode(&rig.music, 0o555);
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let failed = service.list().remove(0);
        assert_eq!(status_of(&failed), "failed", "the library is read-only");
        set_mode(&rig.music, 0o755);

        zip_of(
            &rig.staging.join("Faith.zip"),
            &[("Someone Else/Other/01.flac", &sample)],
        );
        let new_download = std::fs::read(rig.staging.join("Faith.zip")).unwrap();
        let id = serde_json::to_value(&failed).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        host_for(|host| service.retry(&id, None, host)).unwrap();
        scan(&service, &imported).await;

        let items = service.list();
        let old = items
            .iter()
            .find(|item| serde_json::to_value(item).unwrap()["id"] == id.as_str())
            .unwrap();
        assert_eq!(
            status_of(old),
            "imported",
            "the retry finishes its own archive"
        );
        assert!(rig
            .music
            .join("George Michael/1987 - Faith/01.flac")
            .exists());
        assert_eq!(
            std::fs::read(rig.staging.join("Faith.zip")).unwrap(),
            new_download,
            "the new download is still in the inbox, untouched"
        );
        assert!(!rig.music.join("Someone Else").exists());

        scan(&service, &imported).await;
        assert_eq!(service.list().len(), 2, "it becomes an item of its own");
        assert!(rig.music.join("Someone Else/Other/01.flac").exists());
    }

    #[tokio::test]
    async fn a_crash_after_the_work_dir_was_swept_but_before_the_status_was_saved_converges() {
        let rig = rig();
        single_image_entry(&rig.staging.join("George Michael"));
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        assert_eq!(status_of(&service.list()[0]), "imported");
        drop(service);

        // The state a crash between the sweep and the final ledger write leaves.
        let ledger_path = rig.data.join("staging.json");
        let mut ledger: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&ledger_path).unwrap()).unwrap();
        let (id, item) = ledger["items"]
            .as_object_mut()
            .unwrap()
            .iter_mut()
            .next()
            .unwrap();
        assert!(!rig.staging.join(".work").join(id).exists());
        item["status"] = "Preparing".into();
        std::fs::write(&ledger_path, ledger.to_string()).unwrap();

        let service = rig.service(tools());
        scan(&service, &imported).await;
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["status"], "imported", "not 'is gone': {item}");
        assert_eq!(service.list().len(), 1);
    }

    #[tokio::test]
    async fn an_entry_that_cannot_be_adopted_stays_one_failed_item_instead_of_one_per_poll() {
        let rig = rig();
        single_image_entry(&rig.staging.join("George Michael"));
        // The work area is not writable, so adoption fails every time.
        std::fs::create_dir_all(rig.staging.join(".work")).unwrap();
        set_mode(&rig.staging.join(".work"), 0o555);
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        for _ in 0..5 {
            scan(&service, &imported).await;
        }
        let items = service.list();
        assert_eq!(items.len(), 1, "one item per entry, not one per poll");
        assert_eq!(status_of(&items[0]), "failed");
        assert!(rig.staging.join("George Michael").exists());
        set_mode(&rig.staging.join(".work"), 0o755);
    }

    #[tokio::test]
    async fn a_crash_between_recording_a_parked_release_and_moving_it_leaves_one_row_not_two() {
        let rig = rig();
        let work = rig.staging.join(".work/abc123abc123/George Michael");
        crate::staging::test_support::track_folder(&work.join("1987 - Faith"), 2, 16);
        crate::staging::test_support::track_folder(&work.join("1987 - Faith [SACD]"), 3, 16);
        // The record was saved, the move never happened.
        std::fs::write(
            rig.data.join("staging.json"),
            serde_json::json!({"items": {"abc123abc123": {
                "entry": "George Michael", "status": "Preparing", "adopted": true,
                "updatedAt": "2026-12-08T00:00:00Z", "detail": null,
                "releases": [{
                    "name": "1987 - Faith", "artist": "George Michael",
                    "folder": "1987 - Faith", "tracks": 2, "quality": null,
                    "status": {"Review": "DuplicateTracklistsDiffer"}
                }]
            }}})
            .to_string(),
        )
        .unwrap();
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        scan(&service, &imported).await;

        let item = serde_json::to_value(&service.list()[0]).unwrap();
        let rows: Vec<_> = item["releases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            rows.len(),
            2,
            "a ghost row would point at nothing: {rows:?}"
        );
        for name in &rows {
            assert!(
                rig.staging.join("_review/abc123abc123").join(name).is_dir(),
                "{name} has its files"
            );
        }
        assert!(rows.contains(&"1987 - Faith".to_string()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_nested_in_a_dropped_folder_fails_the_item_and_names_the_link() {
        let rig = rig();
        let outside = rig.dir.join("elsewhere/Artist/Album");
        touch(&outside.join("01.flac"), "outside the staging folder");
        let entry = rig.staging.join("George Michael");
        single_image_entry(&entry);
        std::os::unix::fs::symlink(&outside, entry.join("pointer")).unwrap();
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["status"], "failed", "{item}");
        assert!(
            item["detail"].as_str().unwrap().contains("pointer"),
            "{item}"
        );
        assert_eq!(item["canRetry"], true);
        assert_eq!(tree(&outside), ["01.flac"], "the link target is untouched");
        assert!(tree(&rig.music).is_empty());
        assert!(imported.lock().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symbolic_link_in_the_inbox_is_ignored_so_nothing_outside_it_is_moved() {
        let rig = rig();
        let outside = rig.dir.join("elsewhere/George Michael");
        single_image_entry(&outside);
        std::fs::create_dir_all(&rig.staging).unwrap();
        std::os::unix::fs::symlink(&outside, rig.staging.join("George Michael")).unwrap();
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        assert!(service.list().is_empty(), "{:?}", service.list().len());
        assert!(
            outside.join("1987 - Faith").exists(),
            "the target is untouched"
        );
    }
    /// `George Michael/1987 - Faith/` with `count` finished tracks, `damage`
    /// applied to each track's path before the service sees the entry.
    fn faith_entry(rig: &Rig, count: u32) -> PathBuf {
        let album = rig.staging.join("George Michael/1987 - Faith");
        crate::staging::test_support::track_folder(&album, count, 16);
        album
    }

    fn truncate(path: &Path) {
        let bytes = std::fs::read(path).unwrap();
        std::fs::write(path, &bytes[..bytes.len() * 6 / 10]).unwrap();
    }

    async fn settle(
        service: &StagingService,
        imported: &StdMutex<Vec<PathBuf>>,
    ) -> serde_json::Value {
        scan(service, imported).await;
        scan(service, imported).await;
        serde_json::to_value(&service.list()[0]).unwrap()
    }

    #[tokio::test]
    async fn a_truncated_track_waits_for_the_operator_even_with_auto_import_on() {
        // Auto import is the strongest path into the library; damaged audio
        // must still stop there.
        let rig = rig();
        let album = faith_entry(&rig, 2);
        truncate(&album.join("02.flac"));
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());

        let item = settle(&service, &imported).await;

        let release = &item["releases"][0];
        assert_eq!(release["reason"], "damaged-audio", "{item}");
        assert_eq!(release["canApprove"], true, "{item}");
        let detail = release["detail"].as_str().unwrap();
        assert!(detail.contains("02.flac stops at"), "{detail}");
        assert!(imported.lock().unwrap().is_empty());
        assert!(tree(&rig.music).is_empty(), "{:?}", tree(&rig.music));
        assert!(
            rig.staging.join("_review").exists(),
            "the release is parked with its files"
        );
    }

    #[tokio::test]
    async fn an_undecodable_track_waits_for_the_operator_with_the_flac_error() {
        let rig = rig();
        let album = faith_entry(&rig, 2);
        std::fs::write(album.join("01.flac"), b"not a flac file at all").unwrap();
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());

        let item = settle(&service, &imported).await;

        let release = &item["releases"][0];
        assert_eq!(release["reason"], "damaged-audio", "{item}");
        assert!(
            release["detail"]
                .as_str()
                .unwrap()
                .contains("01.flac cannot be decoded"),
            "{item}"
        );
        assert!(tree(&rig.music).is_empty());
    }

    #[tokio::test]
    async fn a_track_with_only_stray_bytes_is_repaired_and_the_release_imports() {
        let rig = rig();
        let album = faith_entry(&rig, 2);
        let mut bytes = std::fs::read(album.join("01.flac")).unwrap();
        bytes.extend((0..3000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8));
        std::fs::write(album.join("01.flac"), &bytes).unwrap();
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());

        let item = settle(&service, &imported).await;

        assert_eq!(item["status"], "imported", "{item}");
        let landed = rig.music.join("George Michael/1987 - Faith/01.flac");
        assert_eq!(
            crate::staging::audio_check::check_file(&landed, &tools()).unwrap(),
            crate::staging::audio_check::AudioCheck::Sound
        );
        let kept: Vec<_> = tree(&rig.staging)
            .into_iter()
            .filter(|path| {
                path.starts_with("_originals/") && path.ends_with("1987 - Faith/01.flac")
            })
            .collect();
        assert_eq!(kept.len(), 1, "the damaged original is kept: {kept:?}");
        assert_eq!(std::fs::read(rig.staging.join(&kept[0])).unwrap(), bytes);
    }

    #[tokio::test]
    async fn approving_a_damaged_release_imports_it_anyway() {
        let rig = rig();
        let album = faith_entry(&rig, 2);
        truncate(&album.join("02.flac"));
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        let item = settle(&service, &imported).await;
        let id = item["id"].as_str().unwrap().to_string();
        assert!(tree(&rig.music).is_empty());

        let (queue, events) = (WriteQueue::default(), EventBus::default());
        let record = |dest: &Path| imported.lock().unwrap().push(dest.to_path_buf());
        let host = StagingHost {
            write_queue: &queue,
            events: &events,
            on_imported: &record,
        };
        let dest = service.approve(&id, None, &host).await.unwrap();

        assert_eq!(dest, rig.music.join("George Michael/1987 - Faith"));
        assert!(
            dest.join("02.flac").exists(),
            "the damaged track comes along"
        );
        assert_eq!(imported.lock().unwrap().len(), 1);
    }

    /// `faith_entry` plus a second take of track 2 named `02 (1).flac`.
    fn faith_with_a_copy(rig: &Rig) -> PathBuf {
        let album = faith_entry(rig, 2);
        std::fs::copy(album.join("02.flac"), album.join("02 (1).flac")).unwrap();
        album
    }

    #[tokio::test]
    async fn a_release_with_two_copies_of_a_track_waits_even_with_auto_import_on() {
        // Importing it would add the copy as a third track.
        let rig = rig();
        faith_with_a_copy(&rig);
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());

        let item = settle(&service, &imported).await;

        let release = &item["releases"][0];
        assert_eq!(release["reason"], "duplicate-tracks", "{item}");
        assert_eq!(release["canApprove"], true, "{item}");
        assert_eq!(
            release["detail"], "02 (1).flac duplicates 02.flac",
            "{item}"
        );
        assert!(imported.lock().unwrap().is_empty());
        assert!(tree(&rig.music).is_empty(), "{:?}", tree(&rig.music));
    }

    async fn remove_copies_of(
        service: &StagingService,
        id: &str,
        imported: &StdMutex<Vec<PathBuf>>,
    ) -> Result<serde_json::Value, String> {
        let (queue, events) = (WriteQueue::default(), EventBus::default());
        let record = |dest: &Path| imported.lock().unwrap().push(dest.to_path_buf());
        let host = StagingHost {
            write_queue: &queue,
            events: &events,
            on_imported: &record,
        };
        service
            .remove_copies(id, None, &host)
            .await
            .map(|done| serde_json::to_value(done).unwrap())
    }

    #[tokio::test]
    async fn removing_copies_moves_the_worse_one_aside_and_the_clean_release_waits_for_approval() {
        let rig = rig();
        let album = faith_with_a_copy(&rig);
        let service = rig.service_importing(tools(), false);
        let imported = StdMutex::new(Vec::new());
        let item = settle(&service, &imported).await;
        let id = item["id"].as_str().unwrap().to_string();
        let name = item["releases"][0]["name"].as_str().unwrap().to_string();
        assert_eq!(item["releases"][0]["reason"], "duplicate-tracks", "{item}");
        assert!(
            !album.exists(),
            "the release is parked, not left in the inbox"
        );

        let done = remove_copies_of(&service, &id, &imported).await.unwrap();

        assert_eq!(done["removed"], serde_json::json!(["02 (1).flac"]));
        assert_eq!(done["reason"], "ready-to-import", "{done}");
        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["releases"][0]["reason"], "ready-to-import", "{item}");
        assert_eq!(item["status"], "review", "{item}");
        let review = rig.staging.join("_review").join(&id).join(&name);
        assert_eq!(tree(&review), ["01.flac", "02.flac"]);
        let aside = rig.staging.join("_duplicates").join(&id).join(&name);
        assert_eq!(tree(&aside), ["02 (1).flac"], "moved, never deleted");
        assert!(tree(&rig.music).is_empty());
        assert!(imported.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn removing_copies_imports_the_release_when_auto_import_is_on() {
        let rig = rig();
        faith_with_a_copy(&rig);
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        let item = settle(&service, &imported).await;
        let id = item["id"].as_str().unwrap().to_string();

        let done = remove_copies_of(&service, &id, &imported).await.unwrap();

        assert_eq!(done["status"], "imported", "{done}");
        let dest = rig.music.join("George Michael/1987 - Faith");
        assert_eq!(tree(&dest), ["01.flac", "02.flac"], "the copy stays out");
        assert_eq!(imported.lock().unwrap().as_slice(), [dest]);
    }

    #[tokio::test]
    async fn removing_copies_of_an_edition_the_library_holds_waits_as_a_duplicate_of_it() {
        let rig = rig();
        crate::staging::test_support::track_folder(
            &rig.music.join("George Michael/1987 - Faith"),
            2,
            16,
        );
        faith_with_a_copy(&rig);
        let service = rig.service_importing(tools(), false);
        let imported = StdMutex::new(Vec::new());
        let item = settle(&service, &imported).await;
        let id = item["id"].as_str().unwrap().to_string();

        let done = remove_copies_of(&service, &id, &imported).await.unwrap();

        // With auto import off nothing is parked on its own: the operator
        // chooses which copy stays.
        assert_eq!(done["reason"], "duplicate-release", "{done}");
        assert_eq!(
            done["kept"],
            rig.music
                .join("George Michael/1987 - Faith")
                .to_string_lossy()
                .as_ref()
        );
        let waiting = tree(&rig.staging.join("_review").join(&id));
        assert!(
            waiting.iter().any(|path| path.ends_with("01.flac")),
            "{waiting:?}"
        );
        let aside = tree(&rig.staging.join("_duplicates").join(&id));
        assert!(
            aside.iter().any(|path| path.ends_with("02 (1).flac")),
            "{aside:?}"
        );
        assert!(
            !aside.iter().any(|path| path.ends_with("01.flac")),
            "{aside:?}"
        );
    }

    #[tokio::test]
    async fn removing_copies_of_an_edition_the_library_holds_parks_it_when_auto_import_is_on() {
        let rig = rig();
        crate::staging::test_support::track_folder(
            &rig.music.join("George Michael/1987 - Faith"),
            2,
            16,
        );
        faith_with_a_copy(&rig);
        let service = rig.service(tools());
        let imported = StdMutex::new(Vec::new());
        let item = settle(&service, &imported).await;
        let id = item["id"].as_str().unwrap().to_string();

        let done = remove_copies_of(&service, &id, &imported).await.unwrap();

        assert_eq!(done["status"], "duplicate", "{done}");
        assert_eq!(
            done["kept"],
            rig.music
                .join("George Michael/1987 - Faith")
                .to_string_lossy()
                .as_ref()
        );
        let parked = tree(&rig.staging.join("_duplicates").join(&id));
        assert!(
            parked.iter().any(|path| path.ends_with("01.flac")),
            "{parked:?}"
        );
        assert!(
            parked.iter().any(|path| path.ends_with("02 (1).flac")),
            "{parked:?}"
        );
    }

    #[tokio::test]
    async fn a_stale_remove_copies_is_refused_and_moves_nothing() {
        let rig = rig();
        let album = faith_with_a_copy(&rig);
        let service = rig.service_importing(tools(), false);
        let imported = StdMutex::new(Vec::new());
        let item = settle(&service, &imported).await;
        let id = item["id"].as_str().unwrap().to_string();
        let name = item["releases"][0]["name"].as_str().unwrap().to_string();
        // The operator tidied the folder by hand since the page was drawn.
        std::fs::remove_file(
            rig.staging
                .join("_review")
                .join(&id)
                .join(&name)
                .join("02 (1).flac"),
        )
        .unwrap();
        let before = tree(&rig.staging);

        let refused = remove_copies_of(&service, &id, &imported).await;

        assert!(
            refused.unwrap_err().contains("no longer holds a copy"),
            "a stale request says why"
        );
        assert_eq!(tree(&rig.staging), before, "nothing moved");
        let _ = album;
    }

    #[tokio::test]
    async fn remove_copies_never_overwrites_a_file_already_set_aside() {
        let rig = rig();
        faith_with_a_copy(&rig);
        let service = rig.service_importing(tools(), false);
        let imported = StdMutex::new(Vec::new());
        let item = settle(&service, &imported).await;
        let id = item["id"].as_str().unwrap().to_string();
        let name = item["releases"][0]["name"].as_str().unwrap().to_string();
        let taken = rig
            .staging
            .join("_duplicates")
            .join(&id)
            .join(&name)
            .join("02 (1).flac");
        touch(&taken, "an earlier copy");

        let refused = remove_copies_of(&service, &id, &imported).await;

        assert!(refused.unwrap_err().contains("already"), "names the clash");
        assert_eq!(std::fs::read(&taken).unwrap(), b"an earlier copy");
        assert!(rig
            .staging
            .join("_review")
            .join(&id)
            .join(&name)
            .join("02 (1).flac")
            .exists());
    }

    #[tokio::test]
    async fn approving_a_release_with_copies_keeps_them_all() {
        let rig = rig();
        faith_with_a_copy(&rig);
        let service = rig.service_importing(tools(), false);
        let imported = StdMutex::new(Vec::new());
        let item = settle(&service, &imported).await;
        let id = item["id"].as_str().unwrap().to_string();
        let (queue, events) = (WriteQueue::default(), EventBus::default());
        let record = |dest: &Path| imported.lock().unwrap().push(dest.to_path_buf());
        let host = StagingHost {
            write_queue: &queue,
            events: &events,
            on_imported: &record,
        };

        let dest = service.approve(&id, None, &host).await.unwrap();

        assert_eq!(tree(&dest), ["01.flac", "02 (1).flac", "02.flac"]);
    }

    // ---------------------------------------------------------------- duplicate releases

    impl StagingService {
        /// The copies the operator said a release is no duplicate of.
        fn remembered_different(&self, id: &str, name: &str) -> Vec<PathBuf> {
            let inner = self.inner.lock().unwrap();
            inner.ledger.items[id]
                .releases
                .iter()
                .find(|r| r.name == name)
                .map(|r| r.different_from.clone())
                .unwrap()
        }

        fn remember_different_for_test(&self, id: &str, name: &str, copy: &Path) {
            let mut inner = self.inner.lock().unwrap();
            let record = inner
                .ledger
                .items
                .get_mut(id)
                .unwrap()
                .releases
                .iter_mut()
                .find(|r| r.name == name)
                .unwrap();
            record.different_from.push(copy.to_path_buf());
        }
    }

    /// Owns a write queue and event bus for the commands a test runs.
    struct Hosting {
        queue: WriteQueue,
        events: EventBus,
    }

    impl Hosting {
        fn new() -> Self {
            Self {
                queue: WriteQueue::default(),
                events: EventBus::default(),
            }
        }

        fn host<'a>(&'a self, on_imported: &'a (dyn Fn(&Path) + Send + Sync)) -> StagingHost<'a> {
            StagingHost {
                write_queue: &self.queue,
                events: &self.events,
                on_imported,
            }
        }
    }

    fn copy_files(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let path = entry.unwrap().path();
            std::fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
        }
    }

    /// Drops `George Michael/<album>` with `tracks` tracks at `bits`.
    fn drop_album(rig: &Rig, album: &str, tracks: u32, bits: u16) -> PathBuf {
        let dir = rig.staging.join("George Michael").join(album);
        crate::staging::test_support::track_folder(&dir, tracks, bits);
        dir
    }

    /// Drops `George Michael/<album>` as a byte copy of the release waiting as `from`.
    fn drop_copy_of(rig: &Rig, from: &Path, album: &str) -> PathBuf {
        let dir = rig.staging.join("George Michael").join(album);
        copy_files(from, &dir);
        dir
    }

    /// The release whose folder is `folder`, wherever it sits.
    fn release_named(service: &StagingService, folder: &str) -> serde_json::Value {
        let items = serde_json::to_value(service.list()).unwrap();
        items
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|item| item["releases"].as_array().unwrap().clone())
            .find(|release| release["folder"] == folder)
            .unwrap_or_else(|| panic!("no release {folder}: {items}"))
    }

    fn item_of(service: &StagingService, folder: &str) -> String {
        let items = serde_json::to_value(service.list()).unwrap();
        items
            .as_array()
            .unwrap()
            .iter()
            .find(|item| {
                item["releases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|release| release["folder"] == folder)
            })
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// Where the release `folder` waits in `_review`.
    fn parked_at(rig: &Rig, service: &StagingService, folder: &str) -> PathBuf {
        let release = release_named(service, folder);
        PathBuf::from(
            release["path"]
                .as_str()
                .unwrap_or_else(|| panic!("{release}")),
        )
        .starts_with(&rig.staging)
        .then(|| PathBuf::from(release["path"].as_str().unwrap()))
        .unwrap()
    }

    /// Two scans of whatever was dropped, as the poll finds a finished download.
    async fn pass(service: &StagingService) {
        let imported = StdMutex::new(Vec::new());
        scan(service, &imported).await;
        scan(service, &imported).await;
    }

    fn fingerprinting(rig: &Rig, names: &[&str]) -> Tools {
        let prints: Vec<(&str, f64, Vec<u32>)> = names
            .iter()
            .enumerate()
            .map(|(n, name)| {
                (
                    *name,
                    1.0,
                    crate::staging::test_support::noise_frames(30 + n as u32, 400),
                )
            })
            .collect();
        let mut tools = tools();
        tools.fpcalc = crate::staging::test_support::fake_fpcalc(rig.dir.path(), &prints);
        tools
    }

    #[tokio::test]
    async fn an_identical_download_waits_as_a_duplicate_of_the_release_already_waiting_and_nothing_is_parked(
    ) {
        // Why it matters: the server only has the audio's word for it, so the
        // operator, not the server, decides which copy stays.
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let first = parked_at(&rig, &service, "1987 - Faith");
        drop_copy_of(&rig, &first, "Faith (another rip)");
        pass(&service).await;

        let kept = release_named(&service, "1987 - Faith");
        assert_eq!(kept["reason"], "ready-to-import", "{kept}");
        let copy = release_named(&service, "Faith (another rip)");
        assert_eq!(copy["status"], "review", "{copy}");
        assert_eq!(copy["reason"], "duplicate-release", "{copy}");
        assert_eq!(copy["kept"], first.to_string_lossy().as_ref(), "{copy}");
        assert_eq!(
            copy["canApprove"], false,
            "approving would import the copy: {copy}"
        );
        let detail = copy["detail"].as_str().unwrap();
        assert!(detail.contains("identical files"), "{detail}");
        assert!(
            !rig.staging.join("_duplicates").exists(),
            "nothing is parked on its own"
        );
        assert!(tree(&rig.music).is_empty());
    }

    #[tokio::test]
    async fn the_same_flac_audio_with_other_tags_is_flagged_as_the_same_audio() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let first = parked_at(&rig, &service, "1987 - Faith");
        let copy = drop_copy_of(&rig, &first, "Faith (retagged)");
        crate::staging::test_support::tag_flac(&copy.join("01.flac"), &[("TITLE", "Retagged")]);
        pass(&service).await;

        let copy = release_named(&service, "Faith (retagged)");
        assert_eq!(copy["reason"], "duplicate-release", "{copy}");
        assert!(
            copy["detail"].as_str().unwrap().contains("same FLAC audio"),
            "{copy}"
        );
    }

    #[tokio::test]
    async fn another_rip_of_the_same_recording_is_flagged_by_fingerprint() {
        let rig = rig();
        let service = rig.service_importing(fingerprinting(&rig, &["01", "02"]), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        drop_album(&rig, "Faith (24-bit rip)", 2, 24);
        pass(&service).await;

        // Same quality would keep the first; here the 24-bit rip is better, so it
        // is the one that stays and the 16-bit one waits as its duplicate.
        let better = release_named(&service, "Faith (24-bit rip)");
        assert_eq!(better["reason"], "ready-to-import", "{better}");
        let worse = release_named(&service, "1987 - Faith");
        assert_eq!(worse["reason"], "duplicate-release", "{worse}");
        assert!(
            worse["detail"]
                .as_str()
                .unwrap()
                .contains("same performance by fingerprint"),
            "{worse}"
        );
        assert_eq!(worse["kept"], better["path"], "{worse}");
    }

    #[tokio::test]
    async fn a_duet_over_the_album_backing_track_is_not_flagged() {
        // Why it matters: measured on a real album, a duet matches the album
        // version as well as two rips do except where the guest sings.
        let rig = rig();
        let mut prints: Vec<(&str, f64, Vec<u32>)> = vec![
            (
                "01",
                1.0,
                crate::staging::test_support::noise_frames(40, 400),
            ),
            (
                "02",
                1.0,
                crate::staging::test_support::noise_frames(41, 400),
            ),
        ];
        prints.push((
            "Faith (duet)@02",
            1.0,
            crate::staging::test_support::flip_frames(
                &crate::staging::test_support::noise_frames(41, 400),
                200..232,
                10,
            ),
        ));
        let mut tools = tools();
        tools.fpcalc = crate::staging::test_support::fake_fpcalc(rig.dir.path(), &prints);
        let service = rig.service_importing(tools, false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        drop_album(&rig, "Faith (duet)", 2, 24);
        pass(&service).await;

        for folder in ["1987 - Faith", "Faith (duet)"] {
            let release = release_named(&service, folder);
            assert_eq!(release["reason"], "ready-to-import", "{release}");
        }
    }

    #[tokio::test]
    async fn a_release_only_partly_held_elsewhere_is_not_flagged() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let first = parked_at(&rig, &service, "1987 - Faith");
        // A compilation: one track the album holds, one it does not.
        let compilation = rig.staging.join("George Michael/Greatest Hits");
        std::fs::create_dir_all(&compilation).unwrap();
        std::fs::copy(first.join("01.flac"), compilation.join("01.flac")).unwrap();
        crate::staging::test_support::track_folder(&rig.dir.join("elsewhere"), 2, 24);
        std::fs::copy(
            rig.dir.join("elsewhere/02.flac"),
            compilation.join("02.flac"),
        )
        .unwrap();
        pass(&service).await;

        for folder in ["1987 - Faith", "Greatest Hits"] {
            assert_eq!(
                release_named(&service, folder)["reason"],
                "ready-to-import",
                "{folder}"
            );
        }
    }

    // The place shown before approval, the place it goes, and the place later
    // copies are compared with have to be one place.
    #[tokio::test]
    async fn a_compilation_imports_under_compilations_and_its_next_copy_is_recognised() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let drop_mix = |entry: &str, tags: &[(&str, &str)]| {
            let folder = rig.staging.join(entry);
            crate::staging::test_support::track_folder(&folder, 1, 16);
            crate::staging::test_support::tag_flac(&folder.join("01.flac"), tags);
        };
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        let listed = |folder: &str| release_named(&service, folder)["detail"].to_string();

        drop_mix("first", &[("ALBUMARTIST", "Various Artists"), ("ALBUM", "Cafe Mix")]);
        pass(&service).await;
        let dest = rig.music.join("Compilations/Cafe Mix");
        assert!(listed("Cafe Mix").contains(&*dest.to_string_lossy()), "{}", listed("Cafe Mix"));
        let id = item_of(&service, "Cafe Mix");
        assert_eq!(service.approve(&id, None, &hosting.host(&noop)).await.unwrap(), dest);

        drop_mix("second", &[("ALBUMARTIST", "VA"), ("ALBUM", "Cafe Mix"), ("DATE", "2001")]);
        pass(&service).await;
        let copy = release_named(&service, "2001 - Cafe Mix");
        assert_eq!(copy["reason"], "duplicate-release", "{copy}");
        assert_eq!(copy["kept"], dest.to_string_lossy().as_ref(), "{copy}");

        let id = item_of(&service, "2001 - Cafe Mix");
        service.keep_both(&id, None, &hosting.host(&noop)).await.unwrap();
        let dest = rig.music.join("Compilations/2001 - Cafe Mix");
        assert!(listed("2001 - Cafe Mix").contains(&*dest.to_string_lossy()));
        assert_eq!(service.approve(&id, None, &hosting.host(&noop)).await.unwrap(), dest);
        assert!(!rig.music.join("Various Artists").exists() && !rig.music.join("VA").exists());
    }

    #[tokio::test]
    async fn with_auto_import_on_a_duplicate_of_a_library_album_is_still_parked_automatically() {
        let rig = rig();
        let service = rig.service(tools());
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let library = rig.music.join("George Michael/1987 - Faith");
        assert_eq!(tree(&library), ["01.flac", "02.flac"]);
        // A different name, so the tags do not make it a duplicate: only the audio does.
        drop_copy_of(&rig, &library, "Faith (another rip)");
        pass(&service).await;

        let copy = release_named(&service, "Faith (another rip)");
        assert_eq!(copy["status"], "duplicate", "{copy}");
        assert_eq!(copy["kept"], library.to_string_lossy().as_ref(), "{copy}");
        let id = item_of(&service, "Faith (another rip)");
        assert_eq!(
            tree(&rig.staging.join("_duplicates").join(id)),
            ["Faith (another rip)/01.flac", "Faith (another rip)/02.flac"]
        );
    }

    #[tokio::test]
    async fn with_auto_import_off_a_duplicate_of_a_library_album_waits_naming_that_album() {
        let rig = rig();
        crate::staging::test_support::track_folder(
            &rig.music.join("George Michael/1987 - Faith"),
            2,
            16,
        );
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;

        let copy = release_named(&service, "1987 - Faith");
        assert_eq!(copy["reason"], "duplicate-release", "{copy}");
        assert_eq!(
            copy["kept"],
            rig.music
                .join("George Michael/1987 - Faith")
                .to_string_lossy()
                .as_ref()
        );
        assert!(!rig.staging.join("_duplicates").exists());
    }

    #[tokio::test]
    async fn two_editions_in_one_download_leave_the_loser_waiting_beside_the_winner() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        drop_album(&rig, "1987 - Faith [24bit]", 2, 24);
        pass(&service).await;

        let winner = release_named(&service, "1987 - Faith [24bit]");
        assert_eq!(winner["reason"], "ready-to-import", "{winner}");
        let loser = release_named(&service, "1987 - Faith");
        assert_eq!(loser["reason"], "duplicate-release", "{loser}");
        assert_eq!(loser["kept"], winner["path"]);
        assert!(
            loser["detail"]
                .as_str()
                .unwrap()
                .contains("same album and track count"),
            "{loser}"
        );
        assert!(!rig.staging.join("_duplicates").exists());
    }

    /// A waiting copy and a second download of it, flagged against the first.
    async fn a_waiting_copy_and_its_duplicate(
        rig: &Rig,
        service: &StagingService,
    ) -> (PathBuf, String, String) {
        drop_album(rig, "1987 - Faith", 2, 16);
        pass(service).await;
        let first = parked_at(rig, service, "1987 - Faith");
        drop_copy_of(rig, &first, "Faith (another rip)");
        pass(service).await;
        let id = item_of(service, "Faith (another rip)");
        (first, id, "Faith (another rip)".to_string())
    }

    #[tokio::test]
    async fn removing_a_duplicate_moves_it_under_duplicates_and_never_deletes_it() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let (first, id, name) = a_waiting_copy_and_its_duplicate(&rig, &service).await;
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        let done = service
            .remove_duplicate(&id, Some(&name), &hosting.host(&noop))
            .await
            .unwrap();

        let done = serde_json::to_value(done).unwrap();
        assert_eq!(done["status"], "duplicate", "{done}");
        assert_eq!(done["kept"], first.to_string_lossy().as_ref());
        assert_eq!(
            tree(&rig.staging.join("_duplicates").join(&id).join(&name)),
            ["01.flac", "02.flac"]
        );
        assert!(!rig.staging.join("_review").join(&id).join(&name).exists());
        assert_eq!(
            tree(&first),
            ["01.flac", "02.flac"],
            "the kept copy is untouched"
        );
        let record = release_named(&service, &name);
        assert_eq!(record["status"], "duplicate", "{record}");
    }

    #[tokio::test]
    async fn removing_a_duplicate_is_refused_when_its_kept_copy_is_gone_or_it_is_no_duplicate() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let (first, id, name) = a_waiting_copy_and_its_duplicate(&rig, &service).await;
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        // The page was drawn before the kept copy went away: moving the only
        // copy aside would lose the album.
        std::fs::remove_dir_all(&first).unwrap();
        let error = service
            .remove_duplicate(&id, Some(&name), &hosting.host(&noop))
            .await
            .unwrap_err();
        assert!(error.contains("no longer"), "{error}");
        assert_eq!(
            tree(&rig.staging.join("_review").join(&id).join(&name)),
            ["01.flac", "02.flac"]
        );
        assert!(!rig.staging.join("_duplicates").exists());

        // A release that is no duplicate is not moved either.
        let other = item_of(&service, "1987 - Faith");
        let error = service
            .remove_duplicate(&other, Some("1987 - Faith"), &hosting.host(&noop))
            .await
            .unwrap_err();
        assert!(error.contains("no release"), "{error}");
    }

    #[tokio::test]
    async fn removing_a_duplicate_never_overwrites_what_is_already_set_aside() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let (_first, id, name) = a_waiting_copy_and_its_duplicate(&rig, &service).await;
        touch(
            &rig.staging
                .join("_duplicates")
                .join(&id)
                .join(&name)
                .join("old.flac"),
            "earlier",
        );
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        service
            .remove_duplicate(&id, Some(&name), &hosting.host(&noop))
            .await
            .unwrap();

        assert_eq!(
            tree(&rig.staging.join("_duplicates").join(&id).join(&name)),
            ["old.flac"],
            "the earlier removal is untouched"
        );
        let record = serde_json::to_value(&service.list()[0]).unwrap();
        let filed = record["releases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["status"] == "duplicate")
            .unwrap();
        assert_eq!(
            tree(
                &rig.staging
                    .join("_duplicates")
                    .join(&id)
                    .join(filed["name"].as_str().unwrap())
            ),
            ["01.flac", "02.flac"]
        );
    }

    #[tokio::test]
    async fn keeping_both_makes_the_release_ready_and_remembers_the_pair() {
        // Why it matters: the operator heard a different recording, so the
        // server must not flag the pair again.
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let (first, id, name) = a_waiting_copy_and_its_duplicate(&rig, &service).await;
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        let done = service
            .keep_both(&id, Some(&name), &hosting.host(&noop))
            .await
            .unwrap();

        let done = serde_json::to_value(done).unwrap();
        assert_eq!(done["reason"], "ready-to-import", "{done}");
        let release = release_named(&service, &name);
        assert_eq!(release["canApprove"], true, "{release}");
        assert!(
            tree(&rig.music).is_empty(),
            "keeping both imports nothing while auto import is off"
        );
        assert_eq!(
            service.remembered_different(&id, &name),
            vec![first.clone()]
        );
        assert_eq!(
            service.remembered_different(&item_of(&service, "1987 - Faith"), "1987 - Faith"),
            vec![rig.staging.join("_review").join(&id).join(&name)],
            "the copy it was kept beside remembers it too"
        );
    }

    #[tokio::test]
    async fn keeping_both_imports_at_once_when_auto_import_is_on_and_refuses_what_is_no_duplicate()
    {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let (_first, id, name) = a_waiting_copy_and_its_duplicate(&rig, &service).await;
        let first_id = item_of(&service, "1987 - Faith");
        drop(service);
        // The server restarts with auto import on while the duplicate still waits.
        let service = rig.service(tools());
        let hosting = Hosting::new();
        let imported = StdMutex::new(Vec::new());
        let record = |dest: &Path| imported.lock().unwrap().push(dest.to_path_buf());

        let error = service
            .keep_both(&first_id, Some("1987 - Faith"), &hosting.host(&record))
            .await
            .unwrap_err();
        assert!(error.contains("no release"), "{error}");

        let done = service
            .keep_both(&id, Some(&name), &hosting.host(&record))
            .await
            .unwrap();

        assert_eq!(serde_json::to_value(done).unwrap()["status"], "imported");
        assert_eq!(imported.lock().unwrap().len(), 1);
        assert!(rig
            .music
            .join("George Michael/Faith (another rip)/01.flac")
            .exists());
    }

    #[tokio::test]
    async fn keeping_this_copy_swaps_which_one_the_group_keeps() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let (first, id, name) = a_waiting_copy_and_its_duplicate(&rig, &service).await;
        // A third download of the same album, flagged against the first.
        drop_copy_of(&rig, &first, "Faith (third rip)");
        pass(&service).await;
        assert_eq!(
            release_named(&service, "Faith (third rip)")["kept"],
            first.to_string_lossy().as_ref()
        );
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        let done = service
            .keep_this(&id, Some(&name), &hosting.host(&noop))
            .await
            .unwrap();

        assert_eq!(
            serde_json::to_value(done).unwrap()["reason"],
            "ready-to-import"
        );
        let chosen = release_named(&service, &name);
        assert_eq!(chosen["reason"], "ready-to-import", "{chosen}");
        let chosen_path = chosen["path"].as_str().unwrap();
        let former = release_named(&service, "1987 - Faith");
        assert_eq!(former["reason"], "duplicate-release", "{former}");
        assert_eq!(former["kept"], chosen_path, "{former}");
        let third = release_named(&service, "Faith (third rip)");
        assert_eq!(third["reason"], "duplicate-release", "{third}");
        assert_eq!(
            third["kept"], chosen_path,
            "every copy that pointed at the old keeper follows: {third}"
        );
        assert!(first.is_dir(), "no media moves when the keeper changes");
    }

    #[tokio::test]
    async fn keeping_this_copy_is_refused_when_the_kept_copy_is_a_library_album() {
        // Replacing a library album is the upgrade review's job, not this button's.
        let rig = rig();
        crate::staging::test_support::track_folder(
            &rig.music.join("George Michael/1987 - Faith"),
            2,
            16,
        );
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let id = item_of(&service, "1987 - Faith");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        let error = service
            .keep_this(&id, Some("1987 - Faith"), &hosting.host(&noop))
            .await
            .unwrap_err();

        assert!(error.contains("library"), "{error}");
        assert_eq!(
            release_named(&service, "1987 - Faith")["reason"],
            "duplicate-release"
        );
    }

    #[tokio::test]
    async fn a_better_new_copy_takes_the_place_of_the_waiting_one() {
        let rig = rig();
        let service = rig.service_importing(fingerprinting(&rig, &["01", "02"]), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        assert_eq!(
            release_named(&service, "1987 - Faith")["reason"],
            "ready-to-import"
        );
        drop_album(&rig, "Faith (24-bit rip)", 2, 24);
        pass(&service).await;

        let new = release_named(&service, "Faith (24-bit rip)");
        assert_eq!(new["reason"], "ready-to-import", "{new}");
        let old = release_named(&service, "1987 - Faith");
        assert_eq!(old["reason"], "duplicate-release", "{old}");
        assert_eq!(old["kept"], new["path"], "{old}");
        assert_eq!(old["canApprove"], false);
        assert!(!rig.staging.join("_duplicates").exists());
    }

    #[tokio::test]
    async fn approving_the_kept_copy_points_its_duplicates_at_the_library_album() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let (first, id, name) = a_waiting_copy_and_its_duplicate(&rig, &service).await;
        let first_id = item_of(&service, "1987 - Faith");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        let dest = service
            .approve(&first_id, None, &hosting.host(&noop))
            .await
            .unwrap();

        assert!(!first.exists(), "the kept copy moved into the library");
        assert_eq!(
            release_named(&service, &name)["kept"],
            dest.to_string_lossy().as_ref()
        );
        // The duplicate can still be set aside: its kept copy is now the library album.
        service
            .remove_duplicate(&id, Some(&name), &hosting.host(&noop))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn removing_copies_checks_the_release_against_what_waits_and_honours_a_pair_kept_apart() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let first = parked_at(&rig, &service, "1987 - Faith");
        let with_copy = drop_copy_of(&rig, &first, "Faith (with a copy)");
        std::fs::copy(with_copy.join("02.flac"), with_copy.join("02 (1).flac")).unwrap();
        pass(&service).await;
        let id = item_of(&service, "Faith (with a copy)");
        assert_eq!(
            release_named(&service, "Faith (with a copy)")["reason"],
            "duplicate-tracks"
        );
        // The operator already decided this one is no duplicate of the first.
        service.remember_different_for_test(&id, "Faith (with a copy)", &first);
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        service
            .remove_copies(&id, None, &hosting.host(&noop))
            .await
            .unwrap();
        assert_eq!(
            release_named(&service, "Faith (with a copy)")["reason"],
            "ready-to-import"
        );

        // Without that memory the same release is flagged once its copies are gone.
        let again = drop_copy_of(&rig, &first, "Faith (again)");
        std::fs::copy(again.join("02.flac"), again.join("02 (1).flac")).unwrap();
        pass(&service).await;
        let id = item_of(&service, "Faith (again)");
        service
            .remove_copies(&id, None, &hosting.host(&noop))
            .await
            .unwrap();
        let flagged = release_named(&service, "Faith (again)");
        assert_eq!(flagged["reason"], "duplicate-release", "{flagged}");
    }
}
