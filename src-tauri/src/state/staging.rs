//! Server staging service: turns raw downloads dropped in a staging folder into
//! imported library releases, in the background.
//!
//! The pure planning and the idempotent executors live in `crate::staging`.
//! This module owns what is specific to the server: the inbox scan, the
//! ledger of item statuses, where releases wait and the moves to `.duplicates`,
//! and the import through the shared `WriteQueue`. The ledger holds statuses
//! (and where each release waits); the files themselves are the state, so a
//! restart re-derives the rest.
//!
//! Staging shares the library's folder structure, so a release waiting for
//! approval already sits at the relative path it will have in the library.
//! Layout under `<staging>`:
//!
//! ```text
//! _inbox/<entry>               raw downloads: the only place scanned for new entries
//! <Artist>/<Album>/            a release waiting for approval
//! Compilations/<Album>/        the same, for albums that belong to no single artist
//! .unsorted/<id>/<name>        a waiting release with no known artist
//! .work/<id>/                  preparation in progress
//! .duplicates/<id>/<name>      losing editions, set aside and never deleted
//! .originals/<id>/             consumed inputs and left-behind files
//! ```
//!
//! Folders the operator puts at `<Artist>/<Album>` are never adopted, moved,
//! merged into or overwritten: a waiting release that wants such a path takes
//! the next free name instead. Ledgers written before this layout record no
//! path, and read it as `_review/<id>/<name>`.

use crate::staging::audio_check::check_release;
use crate::staging::copies::{describe, find_copies};
use crate::staging::duplicates::{judge, Evidence, Held, Verdict};
use crate::staging::import::{import_dir, index_library};
use crate::staging::pipeline::{adopt, prepare_entry, refuse_links, scan_dir};
use crate::staging::plan::{
    destination, detect_releases, plan, release_key, Decision, ItemStatus, LibraryRelease, Quality,
    Release, ReleaseKey, ReviewReason,
};
use crate::staging::{move_path, sanitize_component, Passwords, StagingError, Tools};
use crate::state::events::EventBus;
use crate::state::library::LibrarySource;
use crate::state::library_authority::AuthorityError;
use crate::state::notices::{StateFile, StateNotice};
use crate::state::write_queue::{spawn_write_blocking, WriteQueue};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};
use time::format_description::well_known::Rfc3339;

pub const EVENT_CHANNEL: &str = "staging:event";

/// Where raw downloads go; the only folder scanned for new entries.
const INBOX: &str = "_inbox";
const WORK: &str = ".work";
const DUPLICATES: &str = ".duplicates";
const ORIGINALS: &str = ".originals";
/// A waiting release with no artist to file it under.
const UNSORTED: &str = ".unsorted";
/// Where releases waited before they were filed like the library; a ledger
/// record with no `path` is read as being here.
const LEGACY_REVIEW: &str = "_review";

/// Under `.originals/<id>`, where the files an import left behind go, apart
/// from anything the preparation swept there.
const LEFT_BEHIND: &str = ".imported";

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
    /// Validates the `SOUNDROBE_STAGING_*` settings against the libraries. Every
    /// failure is a startup error: a staging folder inside, or around, what
    /// the libraries claim would be scanned as music or hold it as inbox, and
    /// an ambiguous target would import into a guess.
    pub fn from_sources(
        dir: Option<PathBuf>,
        target: Option<&str>,
        auto_import: Option<&str>,
        library: LibrarySource<'_>,
    ) -> anyhow::Result<Option<Self>> {
        let Some(dir) = dir.filter(|dir| !dir.as_os_str().is_empty()) else {
            return Ok(None);
        };
        let variable = library.variable();
        anyhow::ensure!(
            dir.is_absolute(),
            "SOUNDROBE_STAGING_DIR must be an absolute path"
        );
        std::fs::create_dir_all(&dir)
            .map_err(|error| anyhow::anyhow!("SOUNDROBE_STAGING_DIR is unusable: {error}"))?;
        let dir = dir.canonicalize()?;
        let libraries = library
            .roots()
            .map_err(|error| anyhow::anyhow!("{variable} is unusable for staging: {error}"))?;
        let claimed = library
            .claimed()
            .map_err(|error| anyhow::anyhow!("{variable} is unusable for staging: {error}"))?;
        anyhow::ensure!(
            !dir.starts_with(&claimed) && !claimed.starts_with(&dir),
            "SOUNDROBE_STAGING_DIR must not overlap {variable}, \
             or the staging folder would be mounted as a library"
        );
        // The pipeline moves whatever it finds here, so a link could lead it
        // out of the staging folder.
        let inbox = dir.join(INBOX);
        match std::fs::symlink_metadata(&inbox) {
            Ok(meta) => anyhow::ensure!(
                meta.is_dir(),
                "{} must be a folder, not a link or a file",
                inbox.display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&inbox).map_err(|error| {
                    anyhow::anyhow!("{} could not be created: {error}", inbox.display())
                })?
            }
            Err(error) => anyhow::bail!("{} is unusable: {error}", inbox.display()),
        }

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
                "staging needs a library root to import into, but {variable} has none"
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
    /// Unique within the item: what commands call the release. It is no longer
    /// where the release is; `path` is.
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
    /// path of another release waiting in staging.
    #[serde(default)]
    kept: Option<PathBuf>,
    /// Copies the operator said this release is no duplicate of, so the same
    /// copy is not flagged again.
    #[serde(default)]
    different_from: Vec<PathBuf>,
    /// Where the release is, relative to the staging folder. A ledger written
    /// before releases were filed like the library has none, and its releases
    /// wait in `_review/<id>/<name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
}

/// Where the release `record` of item `id` is on disk.
fn release_dir(staging: &Path, id: &str, record: &ReleaseRecord) -> PathBuf {
    match &record.path {
        Some(path) => staging.join(path),
        None => staging.join(LEGACY_REVIEW).join(id).join(&record.name),
    }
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
    /// Found on disk after its record was lost, so nobody knows what it is or
    /// whether the operator had held it back. It never imports without them.
    #[serde(default)]
    recovered: bool,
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
        if !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The folders of `dir` by name; none when it does not exist. One that cannot
/// be read is logged and passed over, so it does not hide the others.
fn list_folders(dir: &Path) -> Vec<String> {
    match list_entries(dir) {
        Ok(mut names) => {
            names.retain(|name| dir.join(name).is_dir());
            names
        }
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::error!(%error, dir = %dir.display(), "staging folder cannot be read; what waits in it is not listed");
            }
            Vec::new()
        }
    }
}

/// What the staging folder holds that the ledger does not name: interrupted
/// preparations and waiting releases, each as an item for the operator to
/// check. `ids` and `paths` are what the ledger names. Folders at
/// `<Artist>/<Album>` count only when `filed`. Reads, and changes nothing.
/// Fails when the staging folder itself cannot be read.
fn unlisted(
    staging: &Path,
    ids: &HashSet<String>,
    paths: &HashSet<PathBuf>,
    filed: bool,
) -> std::io::Result<Vec<(String, Item)>> {
    list_entries(staging)?;
    let item = |entry: String, releases: Vec<ReleaseRecord>| Item {
        entry,
        status: ItemStatus::Review(ReviewReason::Recovered),
        updated_at: now(),
        detail: None,
        releases,
        adopted: true,
        recovered: true,
    };
    let mut found = Vec::new();
    for id in list_folders(&staging.join(WORK)) {
        let entry = list_entries(&staging.join(WORK).join(&id))
            .ok()
            .and_then(|names| names.into_iter().next());
        if let Some(entry) = entry.filter(|_| !ids.contains(&id)) {
            found.push((id, item(entry, Vec::new())));
        }
    }
    let mut homes: Vec<PathBuf> = [UNSORTED, LEGACY_REVIEW]
        .into_iter()
        .flat_map(|kind| {
            list_folders(&staging.join(kind))
                .into_iter()
                .map(move |id| Path::new(kind).join(id))
        })
        .collect();
    if filed {
        homes.extend(
            list_folders(staging)
                .into_iter()
                .filter(|name| !name.eq_ignore_ascii_case(INBOX) && name != LEGACY_REVIEW)
                .map(PathBuf::from),
        );
    }
    for home in homes {
        for name in list_folders(&staging.join(&home)) {
            let path = home.join(&name);
            if paths.contains(&staging.join(&path)) {
                continue;
            }
            if let Some(record) = recovered_release(staging, &path) {
                let entry = path.to_string_lossy().into_owned();
                found.push((new_id(), item(entry, vec![record])));
            }
        }
    }
    Ok(found)
}

/// The release at `path` under the staging folder, as its files describe it.
/// `None` for a folder that holds nothing a release would.
fn recovered_release(staging: &Path, path: &Path) -> Option<ReleaseRecord> {
    let dir = staging.join(path);
    let by_id = path.starts_with(UNSORTED) || path.starts_with(LEGACY_REVIEW);
    let files = match scan_dir(&dir) {
        Ok(files) => files,
        Err(error) => {
            tracing::error!(%error, "a staged folder cannot be read, so it is not listed");
            return None;
        }
    };
    if files.is_empty() || (!by_id && files.iter().all(|file| file.audio.is_none())) {
        return None;
    }
    // Filed like the library, the folder above names the artist of a release
    // without tags. Under an item's id it names nobody.
    let root = if by_id { dir.parent()? } else { staging };
    let release = detect_releases(root, &files)
        .releases
        .into_iter()
        .find(|release| release.dir == dir);
    let name = dir.file_name()?.to_string_lossy().into_owned();
    Some(ReleaseRecord {
        artist: release.as_ref().and_then(|r| r.artist.clone()),
        folder: release
            .as_ref()
            .map_or_else(|| name.clone(), |r| r.folder.clone()),
        tracks: release.as_ref().map_or(0, |r| r.tracks),
        quality: release.as_ref().map(|r| r.quality),
        name,
        status: ItemStatus::Review(ReviewReason::Recovered),
        detail: None,
        kept: None,
        different_from: Vec::new(),
        path: Some(path.to_path_buf()),
    })
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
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
    // A link counts as taken even when it points nowhere: renaming over it
    // would replace it.
    while taken.contains(&candidate)
        || dir.is_some_and(|dir| std::fs::symlink_metadata(dir.join(&candidate)).is_ok())
    {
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
        return Err(format!("{taken} is already set aside in .duplicates"));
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

/// Looks at a release where it waits as `prepare_entry` looks at a fresh one.
/// The inner error is why it must wait for the operator, with the details.
#[allow(clippy::type_complexity)]
fn check_in_place(
    parked: &Path,
    record: &ReleaseRecord,
    originals: &Path,
    tools: &Tools,
) -> Result<Result<Release, (ReviewReason, Option<String>)>, String> {
    refuse_links(parked).map_err(|error| error.to_string())?;
    let release = match rescan(parked, record) {
        Ok(release) => release,
        Err(message) => return Ok(Err((ReviewReason::UnsupportedInput(message), None))),
    };
    let root = parked.parent().expect("parked releases have a parent");
    if let Some(detail) =
        check_release(parked, originals, root, tools).map_err(|error| error.to_string())?
    {
        return Ok(Err((ReviewReason::DamagedAudio, Some(detail))));
    }
    let copies = find_copies(parked).map_err(|error| error.to_string())?;
    if !copies.is_empty() {
        return Ok(Err((
            ReviewReason::DuplicateTracks,
            Some(describe(&copies)),
        )));
    }
    Ok(Ok(release))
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
        ReviewReason::Recovered => ("recovered", None),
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
    /// Where it waits, which a duplicate's `kept` names when the copy that
    /// stays is another waiting release.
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
/// approving it would import the copy beside the one that stays. A recovered
/// one may be such a copy, or damaged, until it is checked.
fn release_can_approve(record: &ReleaseRecord) -> bool {
    matches!(record.status, ItemStatus::Review(ref reason)
        if !matches!(reason, ReviewReason::DuplicateRelease | ReviewReason::Recovered))
        && record.artist.is_some()
}

/// A release the operator can name the artist of. A damaged one with no artist
/// could otherwise never be approved.
fn release_needs_artist(record: &ReleaseRecord) -> bool {
    match &record.status {
        ItemStatus::Review(ReviewReason::NoArtist) => true,
        ItemStatus::Review(ReviewReason::DamagedAudio) => record.artist.is_none(),
        _ => false,
    }
}

fn item_can_retry(item: &Item) -> bool {
    matches!(
        item.status,
        ItemStatus::Failed(_)
            | ItemStatus::Review(ReviewReason::PasswordRequired | ReviewReason::Recovered)
    )
}

fn view_of(staging: &Path, id: &str, item: &Item) -> ItemView {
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
                    release_dir(staging, id, record)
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

/// Where Set artist left the release.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistSet {
    #[serde(flatten)]
    status: StatusParts,
}

/// What the audio says about a release the tags call new.
enum AudioVerdict {
    /// A held copy stays: a library album, or a release waiting in staging.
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
    /// Whether this process has listed again what the ledger does not name.
    recovered: bool,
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
    /// Why the ledger could not be read at startup. While set, nothing saves
    /// over it, so the next start can read it again.
    ledger_held: Option<crate::infra::fs::HeldFile>,
    /// The ledger was lost, so a folder at `<Artist>/<Album>` may be a release
    /// that waits. Otherwise one no item names is the operator's.
    ledger_lost: bool,
    tools: Tools,
    inner: Mutex<Inner>,
    /// Held for the length of one scan, so passes never overlap.
    pass: tokio::sync::Mutex<()>,
    /// Held while a waiting path is chosen and recorded, so a scan and a
    /// command never pick the same one.
    placing: Mutex<()>,
}

impl StagingService {
    pub fn new(config: StagingConfig, data_dir: &Path, tools: Tools) -> Self {
        let ledger_path = data_dir.join("staging.json");
        let loaded = crate::infra::fs::load_state::<Ledger>(&ledger_path);
        // Set aside by this start, or by one that ended before it saved a new
        // ledger.
        let ledger_lost = match &loaded {
            Ok(Some(_)) => false,
            Ok(None) => crate::infra::fs::newest_set_aside(&ledger_path).is_some(),
            Err(_) => true,
        };
        let (mut ledger, ledger_held) = match loaded {
            Ok(ledger) => (ledger.unwrap_or_default(), None),
            Err(unusable) => {
                tracing::error!(path = %ledger_path.display(), "staging ledger cannot be used: {unusable}");
                let held = match unusable {
                    crate::infra::fs::Unusable::Held(held) => Some(held),
                    crate::infra::fs::Unusable::SetAside { .. } => None,
                };
                (Ledger::default(), held)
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
            ledger_held,
            ledger_lost,
            tools,
            inner: Mutex::new(Inner {
                ledger,
                recovered: false,
                seen: HashMap::new(),
                typed: HashMap::new(),
            }),
            pass: tokio::sync::Mutex::new(()),
            placing: Mutex::new(()),
        }
    }

    pub fn config(&self) -> &StagingConfig {
        &self.config
    }

    /// What the user must know when the ledger was reset or is held.
    pub fn notice(&self) -> Option<StateNotice> {
        StateNotice::of(
            StateFile::Staging,
            &self.ledger_path,
            self.ledger_held.as_ref(),
        )
    }

    /// Why staging does nothing for now: the ledger is held, so nothing it
    /// does could be recorded.
    pub fn paused(&self) -> Option<String> {
        self.ledger_held.as_ref().map(|held| {
            format!(
                "staging is paused: {} cannot be used ({}); fix it, then restart the server",
                self.ledger_path.display(),
                held.kind
            )
        })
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
            .map(|(id, item)| self.view(id, item))
            .collect()
    }

    fn view(&self, id: &str, item: &Item) -> ItemView {
        let mut view = view_of(&self.config.dir, id, item);
        view.can_retry &= self.ledger_held.is_none();
        view
    }

    fn dir(&self, kind: &str, id: &str) -> PathBuf {
        self.config.dir.join(kind).join(id)
    }

    fn inbox(&self) -> PathBuf {
        self.config.dir.join(INBOX)
    }

    /// Where the release `name` of item `id` is on disk.
    fn path_of(&self, id: &str, name: &str) -> PathBuf {
        let inner = self.inner.lock().expect("staging ledger lock");
        inner
            .ledger
            .items
            .get(id)
            .and_then(|item| item.releases.iter().find(|record| record.name == name))
            .map(|record| release_dir(&self.config.dir, id, record))
            .unwrap_or_else(|| self.dir(LEGACY_REVIEW, id).join(name))
    }

    /// Removes the folder a release left, when the move left it empty: an
    /// artist folder with no other release, or a spent `.unsorted/<id>`. A
    /// folder holding anything is the operator's and stays; nothing is
    /// deleted, and the staging folder itself is never touched.
    fn tidy(&self, left: &Path) {
        if let Some(parent) = left.parent() {
            if parent != self.config.dir && parent.starts_with(&self.config.dir) {
                let _ = std::fs::remove_dir(parent);
            }
        }
    }

    fn persist(&self, inner: &Inner) {
        if let Some(held) = &self.ledger_held {
            tracing::error!(path = %self.ledger_path.display(), reason = %held.reason, "staging ledger could not be read when the server started; not saving over it until it restarts");
            return;
        }
        let result = serde_json::to_vec_pretty(&inner.ledger)
            .map_err(std::io::Error::other)
            .and_then(|bytes| crate::infra::fs::replace_file(&self.ledger_path, &bytes, 0o666));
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
            let view = self.view(id, item);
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
        let dir = self.inbox();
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
        if !self.recover(host).await || self.ledger_held.is_some() {
            return true;
        }
        let dir = self.inbox();
        let names = match tokio::task::spawn_blocking(move || list_entries(&dir)).await {
            Ok(Ok(names)) => names,
            Ok(Err(error)) => {
                tracing::error!(%error, dir = %self.inbox().display(), "staging inbox cannot be read");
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

    /// Lists again, once per process, what waits in the staging folder and no
    /// item names: everything there after the ledger was lost, and what an
    /// interrupted save left out otherwise. Moves nothing and decides nothing.
    /// Returns `false` when the folder cannot be read yet: the pass must save
    /// nothing, or a lost ledger would count as whole on the next start.
    async fn recover(&self, host: &StagingHost<'_>) -> bool {
        let (ids, paths) = {
            let inner = self.inner.lock().expect("staging ledger lock");
            if inner.recovered {
                return true;
            }
            let items = &inner.ledger.items;
            let paths = items
                .iter()
                .flat_map(|(id, item)| {
                    item.releases
                        .iter()
                        .map(move |record| release_dir(&self.config.dir, id, record))
                })
                .collect();
            (items.keys().cloned().collect(), paths)
        };
        let (dir, lost) = (self.config.dir.clone(), self.ledger_lost);
        let listed = Self::blocking(move || unlisted(&dir, &ids, &paths, lost))
            .await
            .and_then(|found| found.map_err(|error| error.to_string()));
        let found = match listed {
            Ok(found) => found,
            Err(error) => {
                tracing::error!(%error, dir = %self.config.dir.display(), "staging folder cannot be read; trying again on the next pass");
                return false;
            }
        };
        let views: Vec<ItemView> = {
            let mut inner = self.inner.lock().expect("staging ledger lock");
            inner.recovered = true;
            let views = found.iter().map(|(id, item)| self.view(id, item)).collect();
            // All in one save: a crash before it finds the ledger still lost,
            // and so does a start on a folder that turns out empty.
            if !found.is_empty() {
                inner.ledger.items.extend(found);
                self.persist(&inner);
            }
            views
        };
        if !views.is_empty() {
            tracing::warn!(
                count = views.len(),
                "staged releases missing from the ledger were listed again"
            );
        }
        for view in views {
            let _ = host
                .events
                .publish(EVENT_CHANNEL, &serde_json::json!({ "item": view }));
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
            let id = new_id();
            inner.ledger.items.insert(
                id.clone(),
                Item {
                    entry: name.to_string(),
                    status: ItemStatus::Queued,
                    updated_at: now(),
                    detail: None,
                    releases: Vec::new(),
                    adopted: false,
                    recovered: false,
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
        if let Err(message) = self.recheck(id, host).await {
            return self.fail(id, host, message);
        }
        let work = self.dir(WORK, id);
        let originals = self.dir(ORIGINALS, id);
        if adopted && !work.exists() {
            // A crash after the sweep emptied the work dir but before the
            // status was saved: the recorded outcomes are the whole result.
            return self.finish(id, host, &work, &originals).await;
        }
        if !adopted {
            let (inbox, into) = (self.inbox().join(&entry), work.clone());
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
                Decision::Import { release, dest } if !self.imports_unasked(id) => {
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

    /// Whether a clean release of this item imports without the operator.
    fn imports_unasked(&self, id: &str) -> bool {
        let inner = self.inner.lock().expect("staging ledger lock");
        let recovered = inner.ledger.items.get(id).is_some_and(|i| i.recovered);
        self.config.auto_import && !recovered
    }

    /// Decides each recovered release of the item as `process` does one fresh
    /// from preparation, but where it waits: its audio and its copies are
    /// checked before it is compared with what the library and staging hold.
    async fn recheck(&self, id: &str, host: &StagingHost<'_>) -> Result<(), String> {
        let recovered: Vec<ReleaseRecord> = {
            let inner = self.inner.lock().expect("staging ledger lock");
            let item = inner.ledger.items.get(id);
            item.into_iter()
                .flat_map(|item| &item.releases)
                .filter(|record| record.status == ItemStatus::Review(ReviewReason::Recovered))
                .cloned()
                .collect()
        };
        for record in recovered {
            let parked = self.parked_dir(id, &record)?;
            let (from, filed) = (parked.clone(), record.clone());
            let (originals, tools) = (self.dir(ORIGINALS, id), self.tools.clone());
            let checked = host
                .write_queue
                .run_for_folder_checked(&parked, async move {
                    spawn_write_blocking(move || check_in_place(&from, &filed, &originals, &tools))
                        .await
                })
                .await
                .map_err(|error| format!("write queue unavailable: {error}"))?
                .map_err(|error| error.to_string())??;
            match checked {
                Ok(release) => {
                    self.redecide(id, host, &record.name, release, &[], "")
                        .await?;
                }
                Err((reason, detail)) => {
                    self.update(id, host, |item| {
                        if let Some(found) =
                            item.releases.iter_mut().find(|r| r.name == record.name)
                        {
                            found.status = ItemStatus::Review(reason);
                            found.detail = detail;
                        }
                    });
                }
            }
        }
        Ok(())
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
                    path: None,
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

    /// Files a release that another copy holds. It waits where its library
    /// path is for the operator to choose which copy stays, unless auto import
    /// is on, which sets it aside in `.duplicates` as it always did.
    async fn park_duplicate(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        release: &Release,
        kept: PathBuf,
        evidence: Evidence,
    ) -> Option<PathBuf> {
        let status = if self.imports_unasked(id) {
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

    /// Records the outcome, then moves the folder to where it waits: its
    /// library path under the staging folder (`.unsorted/<id>` with no
    /// artist), or `.duplicates/<id>` for a duplicate set aside. The record
    /// comes first so a crash between the two leaves a release the next pass
    /// finds and parks again.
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
        let (name, target) = self.claim(
            id,
            host,
            ReleaseRecord {
                name: String::new(),
                artist,
                folder: wanted,
                tracks,
                quality,
                status,
                detail,
                kept,
                different_from: Vec::new(),
                path: None,
            },
        );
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

    /// Chooses where `record` goes and records it, in one step no other scan
    /// or command can interleave with. Returns the name it got and the path.
    /// A record whose folder was never moved is what a crash between the
    /// record and the move leaves; this run takes it over, at the path it
    /// already holds, instead of adding a second row for the same release.
    fn claim(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        mut record: ReleaseRecord,
    ) -> (String, PathBuf) {
        let _placing = self.placing.lock().expect("staging placement lock");
        let unmoved = {
            let inner = self.inner.lock().expect("staging ledger lock");
            inner.ledger.items.get(id).and_then(|item| {
                item.releases
                    .iter()
                    .find(|r| {
                        r.folder == record.folder
                            && r.artist == record.artist
                            && matches!(
                                r.status,
                                ItemStatus::Review(_) | ItemStatus::Duplicate { .. }
                            )
                            && (r.path.is_some() || matches!(r.status, ItemStatus::Review(_)))
                            && !release_dir(&self.config.dir, id, r).exists()
                    })
                    .cloned()
            })
        };
        let duplicate = matches!(record.status, ItemStatus::Duplicate { .. });
        let wanted = sanitize_component(&record.folder);
        let (name, rel) = match unmoved {
            Some(found) if duplicate || found.path.is_some() => {
                let rel = found
                    .path
                    .clone()
                    .unwrap_or_else(|| Path::new(DUPLICATES).join(id).join(&found.name));
                (found.name, rel)
            }
            Some(found) => {
                // Written before releases were filed like the library, and
                // never moved: it waits in its library place from now on.
                let rel =
                    self.waiting_path(id, &found.name, record.artist.as_deref(), &record.folder);
                (found.name, rel)
            }
            None if duplicate => {
                let group = self.dir(DUPLICATES, id);
                let name = unique_name(&wanted, &self.taken_names(id), Some(&group));
                let rel = Path::new(DUPLICATES).join(id).join(&name);
                (name, rel)
            }
            None => {
                let taken = self.taken_names(id);
                let unsorted = self.dir(UNSORTED, id);
                let name = unique_name(&wanted, &taken, Some(&unsorted));
                let rel = self.waiting_path(id, &name, record.artist.as_deref(), &record.folder);
                (name, rel)
            }
        };
        record.name = name.clone();
        record.path = Some(rel.clone());
        self.update(id, host, |item| Self::record_release(item, record));
        (name, self.config.dir.join(rel))
    }

    /// Where a release of `artist` named `folder` waits, relative to the
    /// staging folder: the library's own path for it, the next free name if
    /// that is taken on disk or by another waiting release, and under
    /// `.unsorted/<id>/<name>` when there is no artist to file it under.
    fn waiting_path(&self, id: &str, name: &str, artist: Option<&str>, folder: &str) -> PathBuf {
        artist
            .and_then(|artist| self.library_path(artist, folder, None))
            .unwrap_or_else(|| Path::new(UNSORTED).join(id).join(name))
    }

    /// The staging-relative path the library would file a release at, made
    /// free. `None` when the artist's folder would be the inbox itself. `own`
    /// is the release being placed, by item id and name, which does not stand
    /// in its own way.
    fn library_path(
        &self,
        artist: &str,
        folder: &str,
        own: Option<(&str, &str)>,
    ) -> Option<PathBuf> {
        let wanted = destination(&self.config.dir, artist, folder);
        let home = wanted.parent()?;
        let album = wanted.file_name()?.to_str()?;
        let relative = home.strip_prefix(&self.config.dir).ok()?;
        if relative
            .components()
            .next()
            .is_some_and(|first| first.as_os_str().eq_ignore_ascii_case(INBOX))
        {
            return None;
        }
        let taken: HashSet<String> = {
            let inner = self.inner.lock().expect("staging ledger lock");
            inner
                .ledger
                .items
                .iter()
                .flat_map(|(id, item)| {
                    item.releases
                        .iter()
                        .filter(move |record| {
                            matches!(record.status, ItemStatus::Review(_))
                                && own != Some((id.as_str(), record.name.as_str()))
                        })
                        .map(move |record| release_dir(&self.config.dir, id, record))
                })
                .filter(|path| path.parent() == Some(home))
                .filter_map(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                .collect()
        };
        Some(relative.join(unique_name(album, &taken, Some(home))))
    }

    /// Settles the item once every release has an outcome. With no failure the
    /// work dir holds only what the import left behind, which moves to
    /// `.originals`; a failure keeps the work dir for a retry.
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
                tracing::warn!(%message, id, "leftover files could not be moved to .originals");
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
        let parked = self.path_of(id, name);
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
        // Beside what the preparation swept into `.originals/<id>`, never over
        // it: a move replaces a file already there.
        let left_behind = self.dir(ORIGINALS, id).join(LEFT_BEHIND);
        let leftover = left_behind.join(unique_name(name, &HashSet::new(), Some(&left_behind)));
        let (from, to) = (parked.clone(), leftover);
        let swept = Self::blocking(move || merge_move(&from, &to))
            .await
            .and_then(|result| result.map_err(|error| error.to_string()));
        if let Err(message) = swept {
            tracing::warn!(%message, id, "left-behind files could not be moved to .originals");
        }
        self.tidy(&parked);
        // What waited as a copy of this release now has the library album to
        // be a copy of.
        self.repoint(&parked, dest, host);
        (host.on_imported)(dest);
        Ok(())
    }

    /// Imports a release that waits in staging. `folder` names it when the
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
    /// `duplicate-tracks` to `.duplicates/<id>/<name>/`, never deleting, then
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
        let parked = self.path_of(id, &record.name);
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
        let status = self
            .redecide(
                id,
                host,
                &record.name,
                release,
                &record.different_from,
                "moved the copies aside, but ",
            )
            .await?;
        Ok(CopiesRemoved { removed, status })
    }

    /// Decides a release that waits in place again, as `process` would have
    /// when it was fresh from preparation: ready to import, imported when auto
    /// import is on, a duplicate of an edition held, or waiting on whatever
    /// else the planner finds. `apart` holds copies the operator said it is
    /// no duplicate of; `context` leads the error of a library that cannot be
    /// read, saying what was already done.
    async fn redecide(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        name: &str,
        release: Release,
        apart: &[PathBuf],
        context: &str,
    ) -> Result<StatusParts, String> {
        let (target, artists) = (
            self.config.target.clone(),
            [release.key.artist.clone()].into(),
        );
        let index = Self::blocking(move || index_library(&target, &artists))
            .await?
            .map_err(|error| format!("{context}{error}"))?;
        let decision = plan(vec![release], &index, &self.config.target)
            .pop()
            .expect("one release, one decision");
        // The release was held back, so the audio has not yet been compared
        // with what else waits.
        let (decision, evidence, beaten) = match decision {
            Decision::Import { release, dest } => {
                match self.audio_verdict(&release, &index, apart).await {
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
        let name = self.settle_parked(id, host, name, decision, evidence).await;
        if let Some(kept) = self.stands_at(id, &name) {
            self.replace_copies(host, &beaten, &kept);
        }
        self.release_state(id, &name)
            .ok_or_else(|| "the release is no longer listed".to_string())
    }

    /// Files a release that waits with no artist under the one the operator
    /// names: moves it from `.unsorted` to its place beside the library's
    /// layout, then decides it again as `remove_copies` does. `folder` names
    /// the release when the item holds several.
    pub async fn set_artist(
        &self,
        id: &str,
        folder: Option<&str>,
        artist: &str,
        host: &StagingHost<'_>,
    ) -> Result<ArtistSet, String> {
        let artist = artist.trim();
        if artist.is_empty() {
            return Err("enter the artist's name".into());
        }
        let record = self.pick_release(
            id,
            folder,
            release_needs_artist,
            "waiting for an artist",
            "no release in this item is waiting for an artist",
        )?;
        // A crash after the new place was recorded and before the move leaves
        // the files where a release with no artist waits; this finishes it.
        let recorded = self.path_of(id, &record.name);
        let from = [
            recorded.clone(),
            self.dir(UNSORTED, id).join(&record.name),
            self.dir(LEGACY_REVIEW, id).join(&record.name),
        ]
        .into_iter()
        .find(|place| place.is_dir())
        .ok_or_else(|| {
            format!(
                "the parked release is missing on disk: {}",
                recorded.display()
            )
        })?;
        let to = self.relocate(id, host, &record, artist)?;
        let (source, target) = (from.clone(), to.clone());
        let moved: Result<(), String> = async {
            host.write_queue
                .run_for_folder_checked(&from, async move {
                    spawn_write_blocking(move || {
                        move_path(&source, &target).map_err(|error| error.to_string())
                    })
                    .await
                })
                .await
                .map_err(|error| format!("write queue unavailable: {error}"))?
                .map_err(|error| error.to_string())??;
            Ok(())
        }
        .await;
        if let Err(message) = moved {
            self.update(id, host, |item| {
                if let Some(found) = item.releases.iter_mut().find(|r| r.name == record.name) {
                    found.artist = record.artist.clone();
                    found.path = record.path.clone();
                }
            });
            return Err(format!("could not move it: {message}"));
        }
        self.tidy(&from);
        self.repoint(&from, &to, host);
        // Deciding again would lose the damage and could import it.
        if record.status == ItemStatus::Review(ReviewReason::DamagedAudio) {
            let status = self
                .release_state(id, &record.name)
                .ok_or_else(|| "the release is no longer listed".to_string())?;
            return Ok(ArtistSet { status });
        }
        let filed = ReleaseRecord {
            artist: Some(artist.to_string()),
            ..record.clone()
        };
        let release = rescan(&to, &filed)?;
        let status = self
            .redecide(
                id,
                host,
                &record.name,
                release,
                &record.different_from,
                "moved it, but ",
            )
            .await?;
        Ok(ArtistSet { status })
    }

    /// Records the artist and the new waiting path of a release, which is
    /// about to move there, and returns that path.
    fn relocate(
        &self,
        id: &str,
        host: &StagingHost<'_>,
        record: &ReleaseRecord,
        artist: &str,
    ) -> Result<PathBuf, String> {
        let _placing = self.placing.lock().expect("staging placement lock");
        let rel = self
            .library_path(artist, &record.folder, Some((id, &record.name)))
            .ok_or_else(|| format!("{artist:?} cannot name a folder in staging"))?;
        let (artist, path) = (artist.to_string(), rel.clone());
        self.update(id, host, |item| {
            if let Some(found) = item.releases.iter_mut().find(|r| r.name == record.name) {
                found.artist = Some(artist);
                found.path = Some(path);
            }
        });
        Ok(self.config.dir.join(rel))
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
    /// staging while it waits, `None` once it is set aside.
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
            ItemStatus::Review(_) => Some(release_dir(&self.config.dir, id, record)),
            _ => None,
        }
    }

    /// Records what the planner decided about the release parked as `name`,
    /// the way `process` does for one fresh from preparation but in place: it
    /// stays where it waits unless it imports (auto import) or is a duplicate
    /// of a library edition. Returns the release's name, which changes only
    /// when `.duplicates` already holds that one.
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
                if self.imports_unasked(id) {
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
            Decision::Duplicate { kept, .. } if !self.imports_unasked(id) => {
                self.mark_duplicate(id, host, name, &kept, evidence_detail(evidence));
                name.to_string()
            }
            Decision::Duplicate { kept, .. } => {
                let mut taken = self.taken_names(id);
                taken.remove(name);
                let group = self.dir(DUPLICATES, id);
                let filed = unique_name(name, &taken, Some(&group));
                let from = self.path_of(id, name);
                let (source, to) = (from.clone(), group.join(&filed));
                let moved = Self::blocking(move || move_path(&source, &to))
                    .await
                    .and_then(|result| result.map_err(|error| error.to_string()));
                match moved {
                    Ok(()) => {
                        let (filed_as, aside) =
                            (filed.clone(), Path::new(DUPLICATES).join(id).join(&filed));
                        record(Box::new(move |record| {
                            record.name = filed_as;
                            record.path = Some(aside);
                            record.status = ItemStatus::Duplicate { kept };
                            record.detail = None;
                        }));
                        self.tidy(&from);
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
                let path = release_dir(&self.config.dir, other, record);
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
            let replaced = self.path_of(id, name);
            let detail = evidence_detail(*evidence);
            match self.mark_duplicate(id, host, name, kept, detail.clone()) {
                None => self.repoint(&replaced, kept, host),
                // Approved meanwhile: the library copy stays, and the new
                // download waits as its duplicate instead.
                Some(dest) => {
                    self.repoint(&replaced, &dest, host);
                    if let Some((new_id, new_name)) = self.waiting_at(kept) {
                        self.mark_duplicate(&new_id, host, &new_name, &dest, detail);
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
        let parked = release_dir(&self.config.dir, id, record);
        if parked.is_dir() {
            Ok(parked)
        } else {
            Err(format!(
                "the parked release is missing on disk: {}",
                parked.display()
            ))
        }
    }

    /// Sets a duplicate aside in `.duplicates/<id>/<name>`, never deleting and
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
        self.tidy(&parked);
        let aside = Path::new(DUPLICATES).join(id).join(&filed);
        self.update(id, host, |item| {
            if let Some(found) = item.releases.iter_mut().find(|r| r.name == record.name) {
                found.name = filed.clone();
                found.path = Some(aside);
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
                        && release_dir(&self.config.dir, id, record) == path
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
                    "only a failed item, a recovered one or one waiting for a password can be retried".into(),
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
            // One that failed where it waits is checked again. Dropping it
            // would leave its folder with no row.
            for record in &mut item.releases {
                if matches!(record.status, ItemStatus::Failed(_))
                    && release_dir(&self.config.dir, id, record).is_dir()
                {
                    record.status = ItemStatus::Review(ReviewReason::Recovered);
                    record.detail = None;
                }
            }
            item.releases
                .retain(|record| !matches!(record.status, ItemStatus::Failed(_)));
        });
        Ok(())
    }
}

#[cfg(all(test, unix))]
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

        /// Where raw downloads are dropped.
        fn inbox(&self) -> PathBuf {
            self.staging.join(INBOX)
        }

        fn source(&self) -> LibrarySource<'_> {
            LibrarySource::Each(&self.library)
        }

        fn service_importing(&self, tools: Tools, auto_import: bool) -> StagingService {
            let config = StagingConfig::from_sources(
                Some(self.staging.clone()),
                None,
                Some(if auto_import { "true" } else { "false" }),
                self.source(),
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
        touch(&rig.inbox().join("Faith.rar"), "Rar!");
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
        single_image_entry(&rig.inbox().join("Faith (web rip)"));
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        let kept = rig.music.join("George Michael/1987 - Faith");
        assert_eq!(
            imported.lock().unwrap().as_slice(),
            std::slice::from_ref(&kept)
        );

        single_image_entry(&rig.inbox().join("George Michael - Faith [EAC]"));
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
        let better = rig.inbox().join("Faith (with rip log)");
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
        touch(&rig.inbox().join("Faith.rar"), "Rar!");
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
        touch(&rig.inbox().join("Broken.rar"), "not a rar");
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
            StagingConfig::from_sources(Some(rig.staging.clone()), None, None, rig.source())
                .unwrap()
                .unwrap();
        let service = StagingService::new(config, &rig.data, tools());
        let imported = StdMutex::new(Vec::new());
        single_image_entry(&rig.inbox().join("Faith (web rip)"));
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
                       "detail": null, "adopted": true,
                       "releases": [{"name": "Album", "artist": "A", "folder": "Album",
                           "tracks": 2, "quality": null, "status": ready, "detail": null,
                           "path": "A/Album (2)"}]}
            }})
            .to_string(),
        )
        .unwrap();
        let service = rig.service(tools());
        // The new copy waits beside the operator's own `A/Album`, which it
        // never touches, so its folder is not its item id.
        let new_copy = rig.staging.join("A/Album (2)");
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
        single_image_entry(&rig.inbox().join("George Michael"));
        scan(&service, &imported).await;
        scan(&service, &imported).await;
        single_image_entry(&rig.inbox().join("George Michael"));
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
            &rig.inbox().join("Faith.zip"),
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
            &rig.inbox().join("Faith.zip"),
            &[("Someone Else/Other/01.flac", &sample)],
        );
        let new_download = std::fs::read(rig.inbox().join("Faith.zip")).unwrap();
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
            std::fs::read(rig.inbox().join("Faith.zip")).unwrap(),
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
        single_image_entry(&rig.inbox().join("George Michael"));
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
        single_image_entry(&rig.inbox().join("George Michael"));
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
        assert!(rig.inbox().join("George Michael").exists());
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
                rig.staging.join("George Michael").join(name).is_dir(),
                "{name} has its files"
            );
        }
        assert!(rows.contains(&"1987 - Faith".to_string()));
    }

    #[tokio::test]
    async fn a_crash_after_choosing_a_waiting_path_resumes_at_that_path_with_one_row() {
        // Why it matters: the ledger names where the release will wait before
        // the move, so the next run must finish that move, not file a second
        // copy under a suffixed name beside a row that points at nothing.
        let rig = rig();
        let work = rig.staging.join(".work/abc123abc123/George Michael");
        crate::staging::test_support::track_folder(&work.join("1987 - Faith"), 2, 16);
        std::fs::write(
            rig.data.join("staging.json"),
            serde_json::json!({"items": {"abc123abc123": {
                "entry": "George Michael", "status": "Preparing", "adopted": true,
                "updatedAt": "2026-12-08T00:00:00Z", "detail": null,
                "releases": [{
                    "name": "1987 - Faith", "artist": "George Michael",
                    "folder": "1987 - Faith", "tracks": 2, "quality": null,
                    "status": {"Review": "ReadyToImport"},
                    "path": "George Michael/1987 - Faith"
                }]
            }}})
            .to_string(),
        )
        .unwrap();
        let service = rig.service_importing(tools(), false);
        scan(&service, &StdMutex::new(Vec::new())).await;

        let item = serde_json::to_value(&service.list()[0]).unwrap();
        assert_eq!(item["releases"].as_array().unwrap().len(), 1, "{item}");
        assert_eq!(
            tree(&rig.staging.join("George Michael")),
            ["1987 - Faith/01.flac", "1987 - Faith/02.flac"],
            "no `(2)` folder"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_nested_in_a_dropped_folder_fails_the_item_and_names_the_link() {
        let rig = rig();
        let outside = rig.dir.join("elsewhere/Artist/Album");
        touch(&outside.join("01.flac"), "outside the staging folder");
        let entry = rig.inbox().join("George Michael");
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
        std::fs::create_dir_all(rig.inbox()).unwrap();
        std::os::unix::fs::symlink(&outside, rig.inbox().join("George Michael")).unwrap();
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
        let album = rig.inbox().join("George Michael/1987 - Faith");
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
            rig.staging
                .join("George Michael/1987 - Faith/01.flac")
                .exists(),
            "the release waits at its library path with its files"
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
                path.starts_with(".originals/") && path.ends_with("1987 - Faith/01.flac")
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
        let review = rig.staging.join("George Michael/1987 - Faith");
        assert_eq!(
            item["releases"][0]["path"],
            review.to_string_lossy().as_ref()
        );
        assert_eq!(tree(&review), ["01.flac", "02.flac"]);
        let aside = rig.staging.join(".duplicates").join(&id).join(&name);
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
        let waiting = tree(&rig.staging.join("George Michael"));
        assert!(
            waiting.iter().any(|path| path.ends_with("01.flac")),
            "{waiting:?}"
        );
        let aside = tree(&rig.staging.join(".duplicates").join(&id));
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
        let parked = tree(&rig.staging.join(".duplicates").join(&id));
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
        // The operator tidied the folder by hand since the page was drawn.
        std::fs::remove_file(rig.staging.join("George Michael/1987 - Faith/02 (1).flac")).unwrap();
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
            .join(".duplicates")
            .join(&id)
            .join(&name)
            .join("02 (1).flac");
        touch(&taken, "an earlier copy");

        let refused = remove_copies_of(&service, &id, &imported).await;

        assert!(refused.unwrap_err().contains("already"), "names the clash");
        assert_eq!(std::fs::read(&taken).unwrap(), b"an earlier copy");
        assert!(rig
            .staging
            .join("George Michael/1987 - Faith/02 (1).flac")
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
        let dir = rig.inbox().join("George Michael").join(album);
        crate::staging::test_support::track_folder(&dir, tracks, bits);
        dir
    }

    /// Drops `George Michael/<album>` as a byte copy of the release waiting as `from`.
    fn drop_copy_of(rig: &Rig, from: &Path, album: &str) -> PathBuf {
        let dir = rig.inbox().join("George Michael").join(album);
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

    /// Where the release `folder` waits.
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
            !rig.staging.join(".duplicates").exists(),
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
        let compilation = rig.inbox().join("George Michael/Greatest Hits");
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
            let folder = rig.inbox().join(entry);
            crate::staging::test_support::track_folder(&folder, 1, 16);
            crate::staging::test_support::tag_flac(&folder.join("01.flac"), tags);
        };
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        let listed = |folder: &str| release_named(&service, folder)["detail"].to_string();

        drop_mix(
            "first",
            &[("ALBUMARTIST", "Various Artists"), ("ALBUM", "Cafe Mix")],
        );
        pass(&service).await;
        let dest = rig.music.join("Compilations/Cafe Mix");
        assert!(
            listed("Cafe Mix").contains(&*dest.to_string_lossy()),
            "{}",
            listed("Cafe Mix")
        );
        let id = item_of(&service, "Cafe Mix");
        assert_eq!(
            service
                .approve(&id, None, &hosting.host(&noop))
                .await
                .unwrap(),
            dest
        );

        drop_mix(
            "second",
            &[
                ("ALBUMARTIST", "VA"),
                ("ALBUM", "Cafe Mix"),
                ("DATE", "2001"),
            ],
        );
        pass(&service).await;
        let copy = release_named(&service, "2001 - Cafe Mix");
        assert_eq!(copy["reason"], "duplicate-release", "{copy}");
        assert_eq!(copy["kept"], dest.to_string_lossy().as_ref(), "{copy}");

        let id = item_of(&service, "2001 - Cafe Mix");
        service
            .keep_both(&id, None, &hosting.host(&noop))
            .await
            .unwrap();
        let dest = rig.music.join("Compilations/2001 - Cafe Mix");
        assert!(listed("2001 - Cafe Mix").contains(&*dest.to_string_lossy()));
        assert_eq!(
            service
                .approve(&id, None, &hosting.host(&noop))
                .await
                .unwrap(),
            dest
        );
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
            tree(&rig.staging.join(".duplicates").join(id)),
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
        assert!(!rig.staging.join(".duplicates").exists());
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
        assert!(!rig.staging.join(".duplicates").exists());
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
            tree(&rig.staging.join(".duplicates").join(&id).join(&name)),
            ["01.flac", "02.flac"]
        );
        assert!(!rig
            .staging
            .join("George Michael/Faith (another rip)")
            .exists());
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
            tree(&rig.staging.join("George Michael/Faith (another rip)")),
            ["01.flac", "02.flac"]
        );
        assert!(!rig.staging.join(".duplicates").exists());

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
                .join(".duplicates")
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
            tree(&rig.staging.join(".duplicates").join(&id).join(&name)),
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
                    .join(".duplicates")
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
            vec![rig.staging.join("George Michael").join(&name)],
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
        assert!(!rig.staging.join(".duplicates").exists());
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
    // ---------------------------------------------------------------- shared layout

    /// The row of the release waiting at `path`: item id, release name, view.
    fn release_at(service: &StagingService, path: &Path) -> (String, String, serde_json::Value) {
        let items = serde_json::to_value(service.list()).unwrap();
        items
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|item| {
                item["releases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|release| (item["id"].clone(), release.clone()))
                    .collect::<Vec<_>>()
            })
            .find(|(_, release)| release["path"] == path.to_string_lossy().as_ref())
            .map(|(id, release)| {
                (
                    id.as_str().unwrap().to_string(),
                    release["name"].as_str().unwrap().to_string(),
                    release,
                )
            })
            .unwrap_or_else(|| panic!("nothing waits at {}: {items}", path.display()))
    }

    #[tokio::test]
    async fn a_clean_release_waits_at_its_library_path_and_imports_to_the_same_relative_path() {
        // Why it matters: the operator reads the staging tree as the library
        // as it will be, so a release must already stand where it will land.
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;

        let waiting = rig.staging.join("George Michael/1987 - Faith");
        assert_eq!(parked_at(&rig, &service, "1987 - Faith"), waiting);
        assert_eq!(tree(&waiting), ["01.flac", "02.flac"]);
        assert!(!rig.staging.join("_review").exists());
        assert!(!rig.inbox().join("George Michael").exists());

        let id = item_of(&service, "1987 - Faith");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        let dest = service
            .approve(&id, None, &hosting.host(&noop))
            .await
            .unwrap();

        assert_eq!(
            dest.strip_prefix(&rig.music).unwrap(),
            waiting.strip_prefix(&rig.staging).unwrap()
        );
        assert_eq!(tree(&dest), ["01.flac", "02.flac"]);
        assert!(
            !rig.staging.join("George Michael").exists(),
            "an artist folder with nothing left in it goes"
        );
        assert!(rig.staging.is_dir() && rig.inbox().is_dir());
    }

    #[tokio::test]
    async fn a_release_by_various_artists_waits_under_compilations_and_imports_there() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let mix = rig.inbox().join("mix");
        crate::staging::test_support::track_folder(&mix, 1, 16);
        crate::staging::test_support::tag_flac(
            &mix.join("01.flac"),
            &[("ALBUMARTIST", "Various Artists"), ("ALBUM", "Cafe Mix")],
        );
        pass(&service).await;

        let waiting = rig.staging.join("Compilations/Cafe Mix");
        assert_eq!(parked_at(&rig, &service, "Cafe Mix"), waiting);
        assert!(waiting.join("01.flac").exists());
        let id = item_of(&service, "Cafe Mix");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        let dest = service
            .approve(&id, None, &hosting.host(&noop))
            .await
            .unwrap();
        assert_eq!(dest, rig.music.join("Compilations/Cafe Mix"));
        assert!(!rig.staging.join("Various Artists").exists());
    }

    #[tokio::test]
    async fn a_folder_the_operator_put_at_artist_album_is_never_adopted_moved_merged_or_overwritten(
    ) {
        // Why it matters: the staging tree may hold the operator's own files,
        // and a release that wants the same path must not touch them.
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let own = rig.staging.join("George Michael/1987 - Faith");
        touch(&own.join("notes.txt"), "mine");
        let elsewhere = rig.staging.join("Other Artist/Other Album");
        crate::staging::test_support::track_folder(&elsewhere, 2, 16);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;

        assert_eq!(service.list().len(), 1, "only what is in the inbox is read");
        assert_eq!(tree(&own), ["notes.txt"], "not merged into");
        assert_eq!(tree(&elsewhere), ["01.flac", "02.flac"], "not adopted");
        let waiting = rig.staging.join("George Michael/1987 - Faith (2)");
        assert_eq!(parked_at(&rig, &service, "1987 - Faith"), waiting);
        assert_eq!(tree(&waiting), ["01.flac", "02.flac"]);

        // The import ignores the suffix: the library has one name for it.
        let id = item_of(&service, "1987 - Faith");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        let dest = service
            .approve(&id, None, &hosting.host(&noop))
            .await
            .unwrap();
        assert_eq!(dest, rig.music.join("George Michael/1987 - Faith"));
        assert_eq!(tree(&own), ["notes.txt"]);
        assert!(!waiting.exists());
    }

    #[tokio::test]
    async fn two_releases_that_want_one_path_both_survive_and_every_command_finds_its_own() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;

        let first_path = rig.staging.join("George Michael/1987 - Faith");
        let second_path = rig.staging.join("George Michael/1987 - Faith (2)");
        assert_eq!(tree(&first_path), ["01.flac", "02.flac"]);
        assert_eq!(tree(&second_path), ["01.flac", "02.flac"]);
        let (first_id, _, _) = release_at(&service, &first_path);
        let (second_id, second_name, second) = release_at(&service, &second_path);
        assert_ne!(first_id, second_id);
        assert_eq!(second["reason"], "duplicate-release", "{second}");
        assert_eq!(second["kept"], first_path.to_string_lossy().as_ref());

        // Keep this swaps the keeper without moving media.
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        service
            .keep_this(&second_id, Some(&second_name), &hosting.host(&noop))
            .await
            .unwrap();
        let (_, _, first) = release_at(&service, &first_path);
        assert_eq!(first["reason"], "duplicate-release", "{first}");
        assert_eq!(first["kept"], second_path.to_string_lossy().as_ref());
        assert!(first_path.is_dir() && second_path.is_dir());

        // Removing the duplicate sets aside that item's folder, not the other.
        let (first_id, first_name, _) = release_at(&service, &first_path);
        service
            .remove_duplicate(&first_id, Some(&first_name), &hosting.host(&noop))
            .await
            .unwrap();
        assert!(!first_path.exists());
        assert_eq!(tree(&second_path), ["01.flac", "02.flac"]);
        assert_eq!(
            tree(&rig.staging.join(".duplicates").join(&first_id)),
            [
                format!("{first_name}/01.flac"),
                format!("{first_name}/02.flac")
            ]
        );
    }

    #[tokio::test]
    async fn a_better_copy_with_the_same_folder_name_replaces_the_waiting_one_by_its_own_path() {
        // The better copy waits at `... (2)`; the copy it replaces must be
        // pointed at that path, not at a folder guessed from an item id.
        let rig = rig();
        let service = rig.service_importing(fingerprinting(&rig, &["01", "02"]), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        drop_album(&rig, "1987 - Faith", 2, 24);
        pass(&service).await;

        let old = release_at(&service, &rig.staging.join("George Michael/1987 - Faith")).2;
        let new = release_at(
            &service,
            &rig.staging.join("George Michael/1987 - Faith (2)"),
        )
        .2;
        assert_eq!(new["reason"], "ready-to-import", "{new}");
        assert_eq!(old["reason"], "duplicate-release", "{old}");
        assert_eq!(old["kept"], new["path"], "{old}");
    }

    #[tokio::test]
    async fn a_ledger_written_before_waiting_paths_still_lists_and_approves_its_release() {
        // Why it matters: upgrading must not strand what already waits.
        let rig = rig();
        let legacy = rig.staging.join("_review/abc123abc123/1987 - Faith");
        crate::staging::test_support::track_folder(&legacy, 2, 16);
        let ready = serde_json::json!({"Review": "ReadyToImport"});
        std::fs::write(
            rig.data.join("staging.json"),
            serde_json::json!({"items": {"abc123abc123": {
                "entry": "George Michael", "status": ready, "adopted": true,
                "updatedAt": "2026-12-08T00:00:00Z", "detail": null,
                "releases": [{
                    "name": "1987 - Faith", "artist": "George Michael",
                    "folder": "1987 - Faith", "tracks": 2, "quality": null,
                    "status": ready
                }]
            }}})
            .to_string(),
        )
        .unwrap();
        let service = rig.service_importing(tools(), false);

        let release = release_named(&service, "1987 - Faith");
        assert_eq!(release["path"], legacy.to_string_lossy().as_ref());
        assert_eq!(release["canApprove"], true, "{release}");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        let dest = service
            .approve("abc123abc123", None, &hosting.host(&noop))
            .await
            .unwrap();
        assert_eq!(tree(&dest), ["01.flac", "02.flac"]);
        assert!(!legacy.exists());
    }

    #[tokio::test]
    async fn a_multi_disc_release_keeps_its_discs_inside_the_album_folder() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let album = rig.inbox().join("George Michael/Faith (Deluxe)");
        crate::staging::test_support::track_folder(&album.join("CD1"), 2, 16);
        crate::staging::test_support::track_folder(&album.join("CD2"), 3, 24);
        pass(&service).await;

        let waiting = rig.staging.join("George Michael/Faith (Deluxe)");
        assert_eq!(parked_at(&rig, &service, "Faith (Deluxe)"), waiting);
        let expected = [
            "CD1/01.flac",
            "CD1/02.flac",
            "CD2/01.flac",
            "CD2/02.flac",
            "CD2/03.flac",
        ];
        assert_eq!(tree(&waiting), expected);
        let id = item_of(&service, "Faith (Deluxe)");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        let dest = service
            .approve(&id, None, &hosting.host(&noop))
            .await
            .unwrap();
        assert_eq!(tree(&dest), expected);
    }

    #[tokio::test]
    async fn a_release_with_no_artist_waits_in_unsorted_until_an_artist_is_set_then_imports() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        crate::staging::test_support::track_folder(&rig.inbox().join("Mystery Album"), 2, 16);
        pass(&service).await;

        let release = release_named(&service, "Mystery Album");
        assert_eq!(release["reason"], "no-artist", "{release}");
        assert_eq!(release["canApprove"], false, "{release}");
        let id = item_of(&service, "Mystery Album");
        let unsorted = rig
            .staging
            .join(".unsorted")
            .join(&id)
            .join("Mystery Album");
        assert_eq!(release["path"], unsorted.to_string_lossy().as_ref());
        assert_eq!(tree(&unsorted), ["01.flac", "02.flac"]);
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        let refused = service
            .approve(&id, None, &hosting.host(&noop))
            .await
            .unwrap_err();
        assert!(refused.contains("nothing"), "{refused}");

        let blank = service
            .set_artist(&id, None, "   ", &hosting.host(&noop))
            .await
            .unwrap_err();
        assert!(blank.contains("artist"), "{blank}");
        assert_eq!(tree(&unsorted), ["01.flac", "02.flac"], "nothing moved");

        let done = service
            .set_artist(&id, None, "  Some Band ", &hosting.host(&noop))
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(done).unwrap()["reason"],
            "ready-to-import"
        );
        let filed = rig.staging.join("Some Band/Mystery Album");
        assert_eq!(tree(&filed), ["01.flac", "02.flac"]);
        assert!(!rig.staging.join(".unsorted").join(&id).exists());
        let release = release_named(&service, "Mystery Album");
        assert_eq!(release["artist"], "Some Band");
        assert_eq!(release["path"], filed.to_string_lossy().as_ref());
        assert_eq!(release["canApprove"], true, "{release}");

        let again = service
            .set_artist(&id, None, "Someone Else", &hosting.host(&noop))
            .await
            .unwrap_err();
        assert!(again.contains("no release"), "{again}");
        let dest = service
            .approve(&id, None, &hosting.host(&noop))
            .await
            .unwrap();
        assert_eq!(dest, rig.music.join("Some Band/Mystery Album"));
    }

    #[tokio::test]
    async fn a_crash_while_an_artist_is_being_set_is_finished_by_setting_it_again() {
        // Why it matters: the new place is recorded before the files move, so a
        // crash between the two must not strand the album in a hidden folder.
        let rig = rig();
        let unsorted = rig.staging.join(".unsorted/abc123abc123/Mystery Album");
        crate::staging::test_support::track_folder(&unsorted, 2, 16);
        std::fs::write(
            rig.data.join("staging.json"),
            serde_json::json!({"items": {"abc123abc123": {
                "entry": "Mystery Album", "status": {"Review": "NoArtist"}, "adopted": true,
                "updatedAt": "2026-12-08T00:00:00Z", "detail": null,
                "releases": [{
                    "name": "Mystery Album", "artist": "Some Band",
                    "folder": "Mystery Album", "tracks": 2, "quality": null,
                    "status": {"Review": "NoArtist"},
                    "path": "Some Band/Mystery Album"
                }]
            }}})
            .to_string(),
        )
        .unwrap();
        let service = rig.service_importing(tools(), false);
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        service
            .set_artist("abc123abc123", None, "Some Band", &hosting.host(&noop))
            .await
            .unwrap();

        let filed = rig.staging.join("Some Band/Mystery Album");
        assert_eq!(tree(&filed), ["01.flac", "02.flac"]);
        assert!(!unsorted.exists());
        assert_eq!(
            release_named(&service, "Mystery Album")["reason"],
            "ready-to-import"
        );
    }

    #[tokio::test]
    async fn a_damaged_release_with_no_artist_can_be_given_one_and_still_waits_as_damaged() {
        // Why it matters: naming the artist must not wash out the damage, which
        // with auto import on would send the broken album into the library.
        let rig = rig();
        let service = rig.service(tools());
        let album = rig.inbox().join("Mystery Album");
        crate::staging::test_support::track_folder(&album, 2, 16);
        truncate(&album.join("02.flac"));
        pass(&service).await;
        let before = release_named(&service, "Mystery Album");
        assert_eq!(before["reason"], "damaged-audio", "{before}");
        assert_eq!(before["canApprove"], false, "{before}");
        let id = item_of(&service, "Mystery Album");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        service
            .set_artist(&id, None, "Some Band", &hosting.host(&noop))
            .await
            .unwrap();

        let after = release_named(&service, "Mystery Album");
        assert_eq!(after["reason"], "damaged-audio", "{after}");
        assert_eq!(after["detail"], before["detail"]);
        assert_eq!(after["canApprove"], true, "{after}");
        assert!(rig.staging.join("Some Band/Mystery Album/01.flac").exists());
        assert!(tree(&rig.music).is_empty());
    }

    #[tokio::test]
    async fn a_missing_album_is_not_taken_over_by_another_artists_album_of_the_same_name() {
        // Why it matters: waiting folders are in plain view, so one may be gone
        // when an item runs again. Another artist's "Greatest Hits" must not be
        // filed at that artist's path.
        let rig = rig();
        let work = rig.staging.join(".work/abc123abc123/Queen/Greatest Hits");
        crate::staging::test_support::track_folder(&work, 2, 16);
        for n in ["01", "02"] {
            crate::staging::test_support::tag_flac(
                &work.join(format!("{n}.flac")),
                &[("ALBUM", "Greatest Hits"), ("ALBUMARTIST", "Queen")],
            );
        }
        std::fs::write(
            rig.data.join("staging.json"),
            serde_json::json!({"items": {"abc123abc123": {
                "entry": "Queen", "status": "Queued", "adopted": true,
                "updatedAt": "2026-12-08T00:00:00Z", "detail": null,
                "releases": [{
                    "name": "Greatest Hits", "artist": "ABBA",
                    "folder": "Greatest Hits", "tracks": 2, "quality": null,
                    "status": {"Review": "ReadyToImport"},
                    "path": "ABBA/Greatest Hits"
                }]
            }}})
            .to_string(),
        )
        .unwrap();
        let service = rig.service_importing(tools(), false);
        scan(&service, &StdMutex::new(Vec::new())).await;

        assert_eq!(
            tree(&rig.staging.join("Queen")),
            ["Greatest Hits/01.flac", "Greatest Hits/02.flac"]
        );
        assert!(!rig.staging.join("ABBA").exists());
    }

    #[tokio::test]
    async fn setting_an_artist_never_lands_on_a_folder_that_is_already_there() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        let own = rig.staging.join("Some Band/Mystery Album");
        touch(&own.join("notes.txt"), "mine");
        crate::staging::test_support::track_folder(&rig.inbox().join("Mystery Album"), 2, 16);
        pass(&service).await;
        let id = item_of(&service, "Mystery Album");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        service
            .set_artist(&id, None, "Some Band", &hosting.host(&noop))
            .await
            .unwrap();

        assert_eq!(tree(&own), ["notes.txt"]);
        let filed = rig.staging.join("Some Band/Mystery Album (2)");
        assert_eq!(tree(&filed), ["01.flac", "02.flac"]);
    }

    #[tokio::test]
    async fn setting_an_artist_imports_at_once_when_auto_import_is_on() {
        let rig = rig();
        let service = rig.service(tools());
        crate::staging::test_support::track_folder(&rig.inbox().join("Mystery Album"), 2, 16);
        pass(&service).await;
        let id = item_of(&service, "Mystery Album");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        let done = service
            .set_artist(&id, None, "Some Band", &hosting.host(&noop))
            .await
            .unwrap();

        assert_eq!(serde_json::to_value(done).unwrap()["status"], "imported");
        assert_eq!(
            tree(&rig.music.join("Some Band/Mystery Album")),
            ["01.flac", "02.flac"]
        );
    }

    #[tokio::test]
    async fn an_artist_folder_holding_anything_else_stays_when_a_release_leaves_it() {
        // Why it matters: only an empty folder is tidied; the operator's
        // artist.jpg is theirs and is never deleted.
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        touch(&rig.staging.join("George Michael/artist.jpg"), "picture");
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let id = item_of(&service, "1987 - Faith");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        service
            .approve(&id, None, &hosting.host(&noop))
            .await
            .unwrap();

        assert_eq!(tree(&rig.staging.join("George Michael")), ["artist.jpg"]);
    }

    #[tokio::test]
    async fn left_behind_files_never_overwrite_what_was_swept_to_originals_earlier() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let id = item_of(&service, "1987 - Faith");
        let waiting = rig.staging.join("George Michael/1987 - Faith");
        touch(&waiting.join("scan.pdf"), "booklet");
        let earlier = rig
            .staging
            .join(".originals")
            .join(&id)
            .join(LEFT_BEHIND)
            .join("1987 - Faith/scan.pdf");
        touch(&earlier, "earlier");
        let hosting = Hosting::new();
        let noop = |_: &Path| {};

        service
            .approve(&id, None, &hosting.host(&noop))
            .await
            .unwrap();

        assert_eq!(std::fs::read(&earlier).unwrap(), b"earlier");
        let kept: Vec<_> = tree(&rig.staging.join(".originals"))
            .into_iter()
            .filter(|path| path.ends_with("scan.pdf"))
            .collect();
        assert_eq!(kept.len(), 2, "{kept:?}");
    }

    #[tokio::test]
    async fn only_the_inbox_is_scanned_for_new_entries() {
        // Why it matters: with releases waiting at Artist/Album, a top-level
        // folder is as likely the operator's own library tree as a download.
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        single_image_entry(&rig.staging.join("Dropped at the top"));
        pass(&service).await;
        assert!(service.list().is_empty());
        assert!(rig.staging.join("Dropped at the top").exists());

        single_image_entry(&rig.inbox().join("Dropped in the inbox"));
        pass(&service).await;
        assert_eq!(service.list().len(), 1);
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A ledger kept elsewhere and linked into the data folder stays a link,
    /// and the file it points to keeps its permissions.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_ledger_save_keeps_a_linked_ledger_and_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let rig = rig();
        let elsewhere = rig.dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let target = elsewhere.join("staging.json");
        std::fs::write(&target, r#"{"items":{}}"#).unwrap();
        set_mode(&target, 0o640);
        let link = rig.data.join("staging.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let service = rig.service(tools());

        single_image_entry(&rig.inbox().join("George Michael"));
        pass(&service).await;

        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let ledger: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(ledger["items"].as_object().unwrap().len(), 1, "{ledger}");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
            0o640
        );
        assert_eq!(names(&elsewhere), ["staging.json"]);
        assert_eq!(names(&rig.data), ["staging.json"]);
    }

    /// A ledger save that fails leaves no temporary file in the data folder.
    #[tokio::test]
    async fn a_ledger_save_that_fails_leaves_no_temporary_file() {
        let rig = rig();
        let service = rig.service(tools());
        std::fs::create_dir(rig.data.join("staging.json")).unwrap();

        single_image_entry(&rig.inbox().join("George Michael"));
        pass(&service).await;

        assert_eq!(names(&rig.data), ["staging.json"]);
    }

    /// A read that fails, as a network volume can at startup, says nothing
    /// about the ledger. It stays where it is, so the next start reads it
    /// again, and nothing saves over it while this process runs.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_ledger_that_cannot_be_read_is_left_in_place_and_never_saved_over() {
        let rig = rig();
        let ledger_path = rig.data.join("staging.json");
        let original = serde_json::json!({"items": {"abc123abc123": {
            "entry": "George Michael", "status": "Queued",
            "updatedAt": "2026-12-08T00:00:00Z", "detail": null, "releases": []
        }}})
        .to_string();
        std::fs::write(&ledger_path, &original).unwrap();
        set_mode(&ledger_path, 0o200);
        let service = rig.service(tools());

        single_image_entry(&rig.inbox().join("Wham"));
        pass(&service).await;
        set_mode(&ledger_path, 0o600);

        assert_eq!(std::fs::read_to_string(&ledger_path).unwrap(), original);
        assert_eq!(names(&rig.data), ["staging.json"]);
    }

    /// Every row as (entry, status, reason, canRetry, canApprove of any release).
    fn rows(service: &StagingService) -> Vec<(String, String, String, bool, bool)> {
        let mut rows: Vec<_> = serde_json::to_value(service.list())
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                (
                    item["entry"].as_str().unwrap().to_string(),
                    item["status"].as_str().unwrap().to_string(),
                    item["reason"].as_str().unwrap_or("").to_string(),
                    item["canRetry"].as_bool().unwrap(),
                    item["releases"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|release| release["canApprove"] == true),
                )
            })
            .collect();
        rows.sort();
        rows
    }

    fn recovered_row(entry: &str) -> (String, String, String, bool, bool) {
        (
            entry.into(),
            "review".into(),
            "recovered".into(),
            true,
            false,
        )
    }

    fn ids(service: &StagingService) -> Vec<String> {
        let mut ids: Vec<_> = service.list().into_iter().map(|item| item.id).collect();
        ids.sort();
        ids
    }

    /// Asks for the only item, or the one holding `folder`, to be checked again.
    async fn check_again(service: &StagingService, folder: &str) {
        let id = item_of(service, folder);
        host_for(|host| service.retry(&id, None, host)).unwrap();
        pass(service).await;
    }

    fn corrupt_ledger(rig: &Rig) {
        std::fs::write(rig.data.join("staging.json"), "{ not json").unwrap();
    }

    /// Waiting releases at their library paths, one with no artist, one left
    /// by the layout before that, and an interrupted preparation.
    async fn staged_everywhere(rig: &Rig) {
        let service = rig.service_importing(tools(), false);
        drop_album(rig, "1987 - Faith", 2, 16);
        crate::staging::test_support::track_folder(&rig.inbox().join("Mystery Album"), 2, 16);
        pass(&service).await;
        crate::staging::test_support::track_folder(
            &rig.staging.join("_review/0ld0ld0ld0ld/Older Album"),
            2,
            16,
        );
        single_image_entry(&rig.staging.join(".work/abc123abc123/Wham"));
    }

    #[tokio::test]
    async fn a_lost_ledger_lists_again_what_waits_on_disk_and_touches_none_of_it() {
        // Why it matters: these releases dropped off the page, and only the
        // log said so. What had been decided about each is gone, so each asks
        // for a check, with auto import on too: that would import them.
        let rig = rig();
        staged_everywhere(&rig).await;
        let unsorted = names(&rig.staging.join(".unsorted")).remove(0);
        let before = tree(&rig.staging);
        corrupt_ledger(&rig);
        // Set aside by a start that ended before its first scan.
        drop(rig.service(tools()));
        assert!(!rig.data.join("staging.json").exists());

        let service = rig.service(tools());
        pass(&service).await;

        let expected = [
            recovered_row(&format!(".unsorted/{unsorted}/Mystery Album")),
            recovered_row("George Michael/1987 - Faith"),
            recovered_row("Wham"),
            recovered_row("_review/0ld0ld0ld0ld/Older Album"),
        ];
        assert_eq!(rows(&service), expected);
        let faith = release_named(&service, "1987 - Faith");
        assert_eq!(faith["artist"], "George Michael", "{faith}");
        assert_eq!(faith["tracks"], 2, "{faith}");
        assert_eq!(tree(&rig.staging), before, "nothing moved");
        assert!(tree(&rig.music).is_empty(), "nothing imported");
        let first = ids(&service);

        let restarted = rig.service(tools());
        pass(&restarted).await;
        assert_eq!(ids(&restarted), first, "listed once, however often it runs");
        assert_eq!(rows(&restarted), expected);
    }

    #[tokio::test]
    async fn a_lost_ledger_stays_lost_until_the_staging_folder_can_be_read() {
        // Why it matters: a network volume can come up after the server. An
        // empty list saved before it does would count as whole from then on,
        // and what waits would never be listed again.
        let rig = rig();
        staged_everywhere(&rig).await;
        corrupt_ledger(&rig);
        let away = rig.data.join("not mounted yet");
        let service = rig.service(tools());
        std::fs::rename(&rig.staging, &away).unwrap();
        pass(&service).await;
        assert!(rows(&service).is_empty());
        assert!(!rig.data.join("staging.json").exists());

        std::fs::rename(&away, &rig.staging).unwrap();
        pass(&service).await;

        assert_eq!(rows(&service).len(), 4);
    }

    #[tokio::test]
    async fn a_healthy_ledger_lists_only_what_soundrobe_put_in_staging() {
        // `.unsorted` and `.work` hold only what the server put there, so what
        // no item names is lost. A folder at Artist/Album may be the
        // operator's, and nothing says it is not while the ledger is whole.
        let rig = rig();
        staged_everywhere(&rig).await;
        crate::staging::test_support::track_folder(&rig.staging.join("Mine/My Album"), 1, 16);

        let service = rig.service_importing(tools(), false);
        pass(&service).await;

        let listed: Vec<_> = rows(&service)
            .into_iter()
            .map(|(entry, _, reason, _, _)| (entry, reason))
            .collect();
        let expect = |entry: &str, reason: &str| (entry.to_string(), reason.to_string());
        assert_eq!(
            listed,
            [
                expect("George Michael", "ready-to-import"),
                expect("Mystery Album", "no-artist"),
                expect("Wham", "recovered"),
                expect("_review/0ld0ld0ld0ld/Older Album", "recovered"),
            ]
        );
    }

    #[tokio::test]
    async fn a_recovered_copy_still_blocks_promotion_once_checked() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        drop_album(&rig, "1987 - Faith", 2, 16);
        pass(&service).await;
        let first = parked_at(&rig, &service, "1987 - Faith");
        drop_copy_of(&rig, &first, "Faith (another rip)");
        pass(&service).await;
        corrupt_ledger(&rig);
        let service = rig.service_importing(tools(), false);
        pass(&service).await;

        for folder in ["1987 - Faith", "Faith (another rip)"] {
            let id = item_of(&service, folder);
            let hosting = Hosting::new();
            let noop = |_: &Path| {};
            let refused = service.approve(&id, None, &hosting.host(&noop)).await;
            assert!(refused.is_err(), "approved before it was checked");
        }
        check_again(&service, "1987 - Faith").await;
        check_again(&service, "Faith (another rip)").await;

        let kept = release_named(&service, "1987 - Faith");
        assert_eq!(kept["reason"], "ready-to-import", "{kept}");
        let copy = release_named(&service, "Faith (another rip)");
        assert_eq!(copy["reason"], "duplicate-release", "{copy}");
        assert_eq!(copy["kept"], first.to_string_lossy().as_ref(), "{copy}");
        assert_eq!(copy["canApprove"], false, "{copy}");
    }

    #[tokio::test]
    async fn checking_a_recovered_release_finds_its_damage_again_instead_of_importing_it() {
        let rig = rig();
        let service = rig.service(tools());
        faith_entry(&rig, 2);
        let damaged = rig.inbox().join("George Michael/1987 - Faith/02.flac");
        truncate(&damaged);
        pass(&service).await;
        corrupt_ledger(&rig);
        let service = rig.service(tools());
        pass(&service).await;

        check_again(&service, "1987 - Faith").await;

        let release = release_named(&service, "1987 - Faith");
        assert_eq!(release["reason"], "damaged-audio", "{release}");
        assert!(tree(&rig.music).is_empty());
    }

    #[tokio::test]
    async fn checking_a_recovered_release_with_copies_or_no_artist_asks_what_it_asked_before() {
        let rig = rig();
        let service = rig.service_importing(tools(), false);
        faith_with_a_copy(&rig);
        crate::staging::test_support::track_folder(&rig.inbox().join("Mystery Album"), 2, 16);
        pass(&service).await;
        corrupt_ledger(&rig);
        let service = rig.service_importing(tools(), false);
        pass(&service).await;

        check_again(&service, "1987 - Faith").await;
        check_again(&service, "Mystery Album").await;

        let copies = release_named(&service, "1987 - Faith");
        assert_eq!(copies["reason"], "duplicate-tracks", "{copies}");
        let mystery = release_named(&service, "Mystery Album");
        assert_eq!(mystery["reason"], "no-artist", "{mystery}");
    }

    #[tokio::test]
    async fn a_recovered_preparation_goes_on_when_it_is_checked() {
        let rig = rig();
        single_image_entry(&rig.staging.join(".work/abc123abc123/George Michael"));
        corrupt_ledger(&rig);
        let service = rig.service_importing(tools(), false);
        pass(&service).await;
        assert_eq!(rows(&service), [recovered_row("George Michael")]);

        host_for(|host| service.retry("abc123abc123", None, host)).unwrap();
        pass(&service).await;

        let release = release_named(&service, "1987 - Faith");
        assert_eq!(release["reason"], "ready-to-import", "{release}");
        assert_eq!(service.list().len(), 1);
    }

    /// Without the ledger the server cannot record what it does, and the next
    /// start reads the old one again: whatever moved meanwhile would be lost.
    #[tokio::test]
    async fn a_held_ledger_lists_what_waits_and_changes_nothing_until_it_can_be_read() {
        let rig = rig();
        staged_everywhere(&rig).await;
        let ledger_path = rig.data.join("staging.json");
        let original = std::fs::read_to_string(&ledger_path).unwrap();
        single_image_entry(&rig.inbox().join("New Download"));
        let before = tree(&rig.staging);
        set_mode(&ledger_path, 0o200);

        let service = rig.service(tools());
        pass(&service).await;
        set_mode(&ledger_path, 0o600);

        assert_eq!(rows(&service).len(), 4, "{:?}", rows(&service));
        for (entry, status, reason, can_retry, can_approve) in rows(&service) {
            assert_eq!((status.as_str(), reason.as_str()), ("review", "recovered"));
            assert!(!can_retry && !can_approve, "{entry}");
        }
        assert!(service.paused().unwrap().contains("staging.json"));
        assert_eq!(
            tree(&rig.staging),
            before,
            "the download stays in the inbox"
        );
        assert_eq!(std::fs::read_to_string(&ledger_path).unwrap(), original);
        let notice = serde_json::to_value(service.notice()).unwrap();
        assert_eq!(notice["file"], "staging", "{notice}");
        assert_eq!(notice["problem"], "held", "{notice}");

        let restarted = rig.service_importing(tools(), false);
        assert_eq!(restarted.paused(), None);
        assert_eq!(restarted.notice(), None);
        let faith = release_named(&restarted, "1987 - Faith");
        assert_eq!(faith["reason"], "ready-to-import", "{faith}");
    }

    #[tokio::test]
    async fn a_recovered_release_waits_for_approval_even_with_auto_import_on() {
        // Why it matters: after the list is lost, what lies in staging may be
        // the operator's own folder, or something they had chosen to hold back.
        let rig = rig();
        staged_everywhere(&rig).await;
        corrupt_ledger(&rig);
        let service = rig.service(tools());
        pass(&service).await;

        let faith = item_of(&service, "1987 - Faith");
        check_again(&service, "1987 - Faith").await;
        check_again(&service, "Mystery Album").await;
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        service
            .set_artist(
                &item_of(&service, "Mystery Album"),
                None,
                "Some Band",
                &hosting.host(&noop),
            )
            .await
            .unwrap();
        // The interrupted preparation holds another edition of Faith.
        host_for(|host| service.retry("abc123abc123", None, host)).unwrap();
        pass(&service).await;

        assert!(tree(&rig.music).is_empty(), "{:?}", tree(&rig.music));
        for folder in ["1987 - Faith", "Mystery Album"] {
            let release = release_named(&service, folder);
            assert_eq!(release["reason"], "ready-to-import", "{release}");
            assert_eq!(release["canApprove"], true, "{release}");
        }
        let item = service
            .list()
            .into_iter()
            .find(|item| item.id == "abc123abc123")
            .unwrap();
        let item = serde_json::to_value(item).unwrap();
        assert_eq!(item["status"], "review", "{item}");

        let restarted = rig.service(tools());
        pass(&restarted).await;
        assert!(tree(&rig.music).is_empty(), "a restart does not forget it");
        restarted
            .approve(&faith, None, &hosting.host(&noop))
            .await
            .unwrap();
        assert_eq!(
            tree(&rig.music.join("George Michael/1987 - Faith")),
            ["01.flac", "02.flac"]
        );
    }

    #[tokio::test]
    async fn a_release_that_failed_to_import_from_where_it_waits_stays_listed_on_a_retry() {
        let rig = rig();
        let service = rig.service(tools());
        crate::staging::test_support::track_folder(&rig.inbox().join("Mystery Album"), 2, 16);
        pass(&service).await;
        // Auto import is on, and a file stands where the artist folder goes.
        std::fs::write(rig.music.join("Some Band"), "in the way").unwrap();
        let hosting = Hosting::new();
        let noop = |_: &Path| {};
        service
            .set_artist(
                &item_of(&service, "Mystery Album"),
                None,
                "Some Band",
                &hosting.host(&noop),
            )
            .await
            .unwrap();
        let failed = release_named(&service, "Mystery Album");
        assert_eq!(failed["status"], "failed", "{failed}");

        std::fs::remove_file(rig.music.join("Some Band")).unwrap();
        check_again(&service, "Mystery Album").await;

        let release = release_named(&service, "Mystery Album");
        assert_eq!(release["status"], "imported", "{release}");
        assert_eq!(
            tree(&rig.music.join("Some Band/Mystery Album")),
            ["01.flac", "02.flac"]
        );
    }
}
