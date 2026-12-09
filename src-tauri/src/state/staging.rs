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

use crate::staging::import::{import_dir, index_library};
use crate::staging::pipeline::{adopt, prepare_entry};
use crate::staging::plan::{plan, Decision, ItemStatus, Quality, ReviewReason};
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
}

impl std::fmt::Debug for StagingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagingConfig")
            .field("dir", &self.dir)
            .field("target", &self.target)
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
        Ok(Some(Self {
            dir,
            target: PathBuf::from(&root.path),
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

fn reason_code(reason: &ReviewReason) -> (&'static str, Option<String>) {
    match reason {
        ReviewReason::DuplicateTracklistsDiffer => ("duplicate-tracklists-differ", None),
        ReviewReason::DestinationExists => ("destination-exists", None),
        ReviewReason::NoArtist => ("no-artist", None),
        ReviewReason::UnparseableTrackList => ("unparseable-track-list", None),
        ReviewReason::PasswordRequired => ("password-required", None),
        ReviewReason::UpgradesLibrary => ("upgrades-library", None),
        ReviewReason::UnsupportedInput(detail) => ("unsupported-input", Some(detail.clone())),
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

fn release_can_approve(record: &ReleaseRecord) -> bool {
    matches!(record.status, ItemStatus::Review(_)) && record.artist.is_some()
}

fn item_can_retry(item: &Item) -> bool {
    matches!(
        item.status,
        ItemStatus::Failed(_) | ItemStatus::Review(ReviewReason::PasswordRequired)
    )
}

fn view_of(id: &str, item: &Item) -> ItemView {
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
                status: {
                    let mut status = status_parts(&record.status);
                    if status.detail.is_none() {
                        status.detail = record.detail.clone();
                    }
                    status
                },
                can_approve: release_can_approve(record),
            })
            .collect(),
    }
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
            .map(|(id, item)| view_of(id, item))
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
            let view = view_of(id, item);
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

        // Imports and reviews first: a duplicate points at the release that
        // won, which must be settled before the loser is parked.
        let mut settled: HashMap<PathBuf, PathBuf> = HashMap::new();
        let mut duplicates = Vec::new();
        for decision in decisions {
            match decision {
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
                            let detail = format!(
                                "{} already exists and holds a different album.",
                                dest.display()
                            );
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
            self.park_release(id, host, &release, ItemStatus::Duplicate { kept }, None)
                .await;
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

    /// Imports a release that waits in `_review`. `folder` names it when the
    /// item holds several. A destination that already exists is refused and
    /// the release stays where it is.
    pub async fn approve(
        &self,
        id: &str,
        folder: Option<&str>,
        host: &StagingHost<'_>,
    ) -> Result<PathBuf, String> {
        let (name, dest) = {
            let inner = self.inner.lock().expect("staging ledger lock");
            let item = inner
                .ledger
                .items
                .get(id)
                .ok_or_else(|| format!("unknown staging item {id}"))?;
            if item.status == ItemStatus::Preparing {
                return Err("this item is still being prepared".into());
            }
            let waiting: Vec<_> = item
                .releases
                .iter()
                .filter(|record| release_can_approve(record))
                .collect();
            let record = match (folder, waiting.as_slice()) {
                (Some(folder), waiting) => waiting
                    .iter()
                    .find(|record| record.name == folder)
                    .ok_or_else(|| format!("no release {folder:?} is waiting for approval"))?,
                (None, [only]) => only,
                (None, []) => return Err("nothing in this item can be approved".into()),
                (None, _) => {
                    return Err("this item holds several releases; say which with `folder`".into())
                }
            };
            let artist = record.artist.as_deref().expect("approvable has an artist");
            (
                record.name.clone(),
                self.config
                    .target
                    .join(sanitize_component(artist))
                    .join(sanitize_component(&record.folder)),
            )
        };
        let parked = self.dir(REVIEW, id).join(&name);
        if !parked.is_dir() {
            return Err(format!(
                "the parked release is missing on disk: {}",
                parked.display()
            ));
        }
        match self.import(host, &parked, &dest).await {
            Ok(()) => {}
            Err(ImportFailure::Exists) => {
                return Err(format!("destination already exists: {}", dest.display()))
            }
            Err(ImportFailure::Other(message)) => return Err(message),
        }
        self.update(id, host, |item| {
            if let Some(record) = item.releases.iter_mut().find(|r| r.name == name) {
                record.status = ItemStatus::Imported { dest: dest.clone() };
            }
            if let Some(status) = aggregate(&item.releases) {
                item.status = status;
            }
        });
        let leftover = self.dir(ORIGINALS, id).join(REVIEW).join(&name);
        let swept = Self::blocking(move || merge_move(&parked, &leftover))
            .await
            .and_then(|result| result.map_err(|error| error.to_string()));
        if let Err(message) = swept {
            tracing::warn!(%message, id, "left-behind files could not be moved to _originals");
        }
        (host.on_imported)(&dest);
        Ok(dest)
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
        fake_lsar, single_image_entry, tools, touch, tree, write_script, TempDir,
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
            let config =
                StagingConfig::from_sources(Some(self.staging.clone()), None, &self.library)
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
            "out=\npw=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) out=\"$2\"; shift;; -p) pw=\"$2\"; shift;; esac; shift; done\n\
if [ \"$pw\" = hunter2 ]; then mkdir -p \"$out/George Michael/1987 - Faith\"; echo a > \"$out/George Michael/1987 - Faith/01.flac\"; echo b > \"$out/George Michael/1987 - Faith/02.flac\"; exit 0; fi\n\
echo \"This archive requires a password (tried [$pw])\" >&2\nexit 1\n",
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

    fn zip_of(path: &Path, entries: &[(&str, &str)]) {
        use std::io::Write;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, body) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body.as_bytes()).unwrap();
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
        zip_of(
            &rig.staging.join("Faith.zip"),
            &[("George Michael/1987 - Faith/01.flac", "a")],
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
            &[("Someone Else/Other/01.flac", "b")],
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
}
