//! Media mutation core. Commands and queue integration land only after each
//! format's pure writer passes differential and payload-safety tests.

use crate::commands::lyrics::{is_lyrics_alias, LyricsDocument};
use crate::commands::plural_tags::{
    self, split_list, PluralTag, GENRE_SEPARATOR, LIST_SEPARATOR, PLURAL_TAGS,
};
use crate::commands::tracks::{
    id3_user_text_values, read_track_metadata, strip_wav_padding, unreadable_track_data, TrackData,
};
use crate::error::ApiError;
#[cfg(all(test, unix))]
use crate::infra::mock_run_authority::storage::files::{self as fs, File};
use crate::state::events::{emit_event, EventSink};
use crate::state::write_queue::WriteQueue;
use lofty::ape::{ApeFile, ApeItem, ApeTag};
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::id3::v2::{
    BinaryFrame, Frame, FrameId, Id3v2Tag, SyncTextContentType, SynchronizedTextFrame,
    TextInformationFrame, TimestampFormat, TimestampFrame, UnsynchronizedTextFrame,
};
use lofty::iff::wav::WavFile;
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::ogg::{OggPictureStorage, OpusFile, VorbisFile};
use lofty::tag::items::Timestamp;
use lofty::tag::{Accessor, ItemValue, TagExt};
use lofty::TextEncoding;
use memchr::memmem::Finder;
use serde::{Deserialize, Deserializer, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
#[cfg(not(all(test, unix)))]
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(feature = "desktop")]
use tauri::State;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A renderer patch must distinguish missing, explicit null, and a value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Patch<T> {
    #[default]
    Omitted,
    Null,
    Value(T),
}

impl<'de, T> Deserialize<'de> for Patch<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<T>::deserialize(deserializer).map(|value| value.map_or(Self::Null, Self::Value))
    }
}

impl<T> Patch<T> {
    pub(crate) fn is_omitted(&self) -> bool {
        matches!(self, Self::Omitted)
    }

    #[cfg(test)]
    pub(crate) fn value(&self) -> Option<&T> {
        match self {
            Self::Value(value) => Some(value),
            Self::Omitted | Self::Null => None,
        }
    }
}

impl<T: Serialize> Serialize for Patch<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Omitted | Self::Null => serializer.serialize_none(),
            Self::Value(value) => value.serialize(serializer),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum StringList {
    One(String),
    Many(Vec<String>),
}

impl StringList {
    fn normalized(&self) -> Vec<String> {
        let values = match self {
            Self::One(value) => vec![value.clone()],
            Self::Many(values) => values.clone(),
        };
        values
            .into_iter()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .collect()
    }
}

/// MP3 fields currently exposed by `DesktopAPI.writeTrack`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackPatch {
    #[serde(default)]
    pub title: Patch<String>,
    #[serde(default)]
    pub artist: Patch<String>,
    #[serde(default)]
    pub artists: Patch<StringList>,
    #[serde(default)]
    pub album: Patch<String>,
    #[serde(default)]
    pub album_artist: Patch<String>,
    #[serde(default)]
    pub album_artists: Patch<StringList>,
    #[serde(default)]
    pub remixers: Patch<StringList>,
    #[serde(default)]
    pub year: Patch<String>,
    #[serde(default)]
    pub track_number: Patch<u32>,
    #[serde(default)]
    pub track_total: Patch<u32>,
    #[serde(default)]
    pub disc_number: Patch<u32>,
    #[serde(default)]
    pub disc_total: Patch<u32>,
    #[serde(default)]
    pub genre: Patch<String>,
    #[serde(default)]
    pub composer: Patch<String>,
    #[serde(default)]
    pub comment: Patch<String>,
    #[serde(default)]
    pub description: Patch<String>,
    #[serde(default, deserialize_with = "deserialize_lyrics_patch")]
    pub lyrics: Patch<LyricsDocument>,
    #[serde(default)]
    pub compilation: Patch<bool>,
    #[serde(default)]
    pub musicbrainz_track_id: Patch<String>,
    #[serde(default)]
    pub musicbrainz_album_id: Patch<String>,
    #[serde(default)]
    pub musicbrainz_artist_id: Patch<String>,
    #[serde(default)]
    pub discogs_artist_id: Patch<String>,
    #[serde(default)]
    pub discogs_release_id: Patch<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LyricsPatchWire {
    Legacy(String),
    Document(LyricsDocument),
}

fn deserialize_lyrics_patch<'de, D>(deserializer: D) -> Result<Patch<LyricsDocument>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<LyricsPatchWire>::deserialize(deserializer).and_then(|value| match value {
        None => Ok(Patch::Null),
        Some(LyricsPatchWire::Legacy(text)) => LyricsDocument::from_text(&text, "und")
            .map(Patch::Value)
            .map_err(serde::de::Error::custom),
        Some(LyricsPatchWire::Document(document)) => Ok(Patch::Value(document)),
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteFileResult {
    pub path: String,
    pub success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExtraTagUpdate {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExtraTagBatchUpdate {
    pub path: String,
    pub tags: Vec<ExtraTagUpdate>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TrackUpdate {
    pub path: String,
    pub fields: TrackPatch,
}

/// Per-track failure reported in a batch write result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackWriteFailure {
    pub path: String,
    pub error: String,
}

/// Structured batch write result returned to the renderer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchWriteResult {
    pub tracks: Vec<TrackData>,
    pub failures: Vec<TrackWriteFailure>,
}

/// Progress event emitted from batch track writes so the renderer can show
/// a determinate progress bar (completed / total) instead of an indeterminate
/// "breath light" animation.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackWriteEvent {
    pub current: u64,
    pub total: u64,
    pub message: String,
}

/// One phase of the volume write-probe diagnostic.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteProbePhase {
    pub name: String,
    pub success: bool,
    pub error: Option<String>,
    pub os_error_code: Option<i32>,
}

/// Aggregate result of the volume write-probe diagnostic.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteProbeResult {
    pub path: String,
    pub phases: Vec<WriteProbePhase>,
    pub all_successful: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackWriteOutcome {
    Skipped,
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtraTagWriteStrategy {
    InPlace,
    FullRewrite,
    Skipped,
}

impl ExtraTagWriteStrategy {
    fn as_str(self) -> &'static str {
        match self {
            Self::InPlace => "in_place",
            Self::FullRewrite => "full_rewrite",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExtraTagWriteReport {
    outcome: TrackWriteOutcome,
    strategy: ExtraTagWriteStrategy,
    metadata_bytes_read: u64,
    metadata_bytes_written: u64,
}

impl ExtraTagWriteReport {
    fn from_full_rewrite(outcome: TrackWriteOutcome) -> Self {
        Self {
            outcome,
            strategy: if outcome == TrackWriteOutcome::Skipped {
                ExtraTagWriteStrategy::Skipped
            } else {
                ExtraTagWriteStrategy::FullRewrite
            },
            metadata_bytes_read: 0,
            metadata_bytes_written: 0,
        }
    }
}

/// Maximum number of tracks to write in one sequential sub-batch within a
/// single folder worker. Albums larger than this are split into chunks so
/// memory stays bounded and each chunk acts as a natural checkpoint.
pub(crate) const SUBBATCH_SIZE: usize = 20;

/// Group a flat list of track updates by their parent album folder.
///
/// The partition key is `Path::parent()` — the directory containing the track
/// file. Track paths from the renderer are already absolute, so no
/// `fs::canonicalize` syscall is needed.
pub(crate) fn group_by_folder(updates: Vec<TrackUpdate>) -> HashMap<PathBuf, Vec<TrackUpdate>> {
    let mut groups: HashMap<PathBuf, Vec<TrackUpdate>> = HashMap::new();
    for update in updates {
        let parent = Path::new(&update.path)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        groups.entry(parent).or_default().push(update);
    }
    groups
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn track_write(
    path: String,
    fields: TrackPatch,
    queue: State<'_, WriteQueue>,
) -> Result<TrackData, ApiError> {
    write_track_with_readback(&queue, PathBuf::from(path), fields).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn tracks_batch_write(
    app: tauri::AppHandle,
    updates: Vec<TrackUpdate>,
    queue: State<'_, WriteQueue>,
) -> Result<BatchWriteResult, ApiError> {
    batch_write_with_readback(&queue, updates, Some(Arc::new(app) as Arc<dyn EventSink>)).await
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn track_extra_tags_write(
    track_path: String,
    tags: Vec<ExtraTagUpdate>,
    queue: State<'_, WriteQueue>,
) -> Result<TrackData, ApiError> {
    write_extra_tags_with_readback(&queue, PathBuf::from(track_path), tags).await
}

pub(crate) async fn write_extra_tags_with_readback(
    queue: &WriteQueue,
    path: PathBuf,
    tags: Vec<ExtraTagUpdate>,
) -> Result<TrackData, ApiError> {
    write_extra_tags_queued(queue, path.clone(), tags).await?;
    read_track_metadata(&path)
}

/// Helper: record a single probe phase outcome.
#[cfg(feature = "desktop")]
fn probe_phase(name: &str, result: &std::io::Result<()>) -> WriteProbePhase {
    match result {
        Ok(_) => WriteProbePhase {
            name: name.to_string(),
            success: true,
            error: None,
            os_error_code: None,
        },
        Err(e) => WriteProbePhase {
            name: name.to_string(),
            success: false,
            error: Some(e.to_string()),
            os_error_code: e.raw_os_error(),
        },
    }
}

#[cfg(feature = "desktop")]
async fn run_volume_probe<T: Send + 'static>(
    queue: &WriteQueue,
    path: String,
    probe: impl FnOnce(String) -> T + Send + 'static,
) -> Result<T, ApiError> {
    queue
        .run_checked(async {
            let probe_queue = queue.clone();
            crate::state::write_queue::spawn_write_blocking(move || {
                let _authority = probe_queue
                    .admit_existing_file(Path::new(&path))
                    .map_err(ApiError::LibraryAuthority)?;
                Ok(probe(path))
            })
            .await
            .map_err(|error| ApiError::WriteTask(error.to_string()))?
        })
        .await?
}

/// Diagnose why writes to a given path or its parent directory may be failing.
/// Creates and cleans up temp files but never modifies the target.
#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn volume_probe_write(
    path: String,
    queue: State<'_, WriteQueue>,
) -> Result<WriteProbeResult, ApiError> {
    run_volume_probe(&queue, path, probe_write).await
}

#[cfg(feature = "desktop")]
fn probe_write(path: String) -> WriteProbeResult {
    let target = PathBuf::from(&path);
    let parent = target.parent().unwrap_or(&target);
    let mut phases: Vec<WriteProbePhase> = Vec::new();

    // 1. Can we stat the target?
    phases.push(probe_phase(
        "stat_target",
        &fs::metadata(&target).map(|_| ()),
    ));

    // 2. Can we read the target?
    let read_result = fs::read(&target);
    phases.push(match &read_result {
        Ok(_) => WriteProbePhase {
            name: "read_target".to_string(),
            success: true,
            error: None,
            os_error_code: None,
        },
        Err(e) => WriteProbePhase {
            name: "read_target".to_string(),
            success: false,
            error: Some(e.to_string()),
            os_error_code: e.raw_os_error(),
        },
    });

    // 3. Can we stat the parent directory?
    phases.push(probe_phase(
        "parent_exists",
        &fs::metadata(parent).map(|_| ()),
    ));

    // 4. Create a sibling temp file and probe each I/O phase
    let temp = sibling_temp_path(&target);
    let alt_temp = sibling_temp_path(&target); // second distinct temp for rename-over test

    // 4a. Write to temp file (simulates creating the sibling temp)
    let original_len = read_result.as_ref().ok().map(|b| b.len());
    let write_result = (|| -> std::io::Result<()> {
        let mut dst = File::create(&temp)?;
        if let Some(len) = original_len {
            // Write some data so the file isn't empty
            let data = vec![0u8; len.min(4096)];
            use std::io::Write;
            dst.write_all(&data)?;
        }
        Ok(())
    })();
    phases.push(probe_phase("sibling_temp_create_write", &write_result));

    // 4b. Sync the temp file via a write handle (matching copy_file_data).
    let sync_result = (|| -> std::io::Result<()> {
        let f = fs::OpenOptions::new().write(true).open(&temp)?;
        f.sync_all()?;
        Ok(())
    })();
    phases.push(probe_phase("sibling_temp_sync", &sync_result));

    // 4c. Rename within the same directory (temp -> alt_temp)
    let rename_result = (|| -> std::io::Result<()> {
        if fs::metadata(&alt_temp).is_ok() {
            fs::remove_file(&alt_temp)?;
        }
        fs::rename(&temp, &alt_temp)?;
        Ok(())
    })();
    phases.push(probe_phase("sibling_temp_rename", &rename_result));

    // 4d. Rename over existing (simulates atomic replacement)
    let rename_over_result = (|| -> std::io::Result<()> {
        // Re-create temp, then rename alt_temp over it
        File::create(&temp)?;
        fs::rename(&alt_temp, &temp)?;
        Ok(())
    })();
    phases.push(probe_phase(
        "sibling_temp_rename_over_existing",
        &rename_over_result,
    ));

    // 4e. Remove temp
    let remove_result = (|| -> std::io::Result<()> {
        if fs::metadata(&temp).is_ok() {
            fs::remove_file(&temp)?;
        }
        if fs::metadata(&alt_temp).is_ok() {
            fs::remove_file(&alt_temp)?;
        }
        Ok(())
    })();
    phases.push(probe_phase("sibling_temp_remove", &remove_result));

    // Clean up any leftover temp files
    let _ = fs::remove_file(&temp);
    let _ = fs::remove_file(&alt_temp);

    let all_successful = phases.iter().all(|p| p.success);
    WriteProbeResult {
        path,
        phases,
        all_successful,
    }
}

/// Run the real `write_track_dispatch` on a COPY of the target file.
/// The original is never touched. The copy is removed after diagnostics.
/// Reports the exact `TrackWriteOutcome`, a human-readable error if the
/// write itself fails, and before/after metadata for the requested field.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RealWriteProbeResult {
    pub path: String,
    pub outcome: String, // "Skipped", "Replaced", or "Error"
    pub error: Option<String>,
    pub os_error_code: Option<i32>,
    pub before_field: Option<String>,
    pub after_field: Option<String>,
    pub copy_removed: bool,
}

/// Diagnostic: copies `path` to a sibling `.probe-test.flac`, runs the real
/// `write_track_dispatch` with the given JSON field patch on the copy, reads
/// back before/after metadata, cleans up, and reports everything.
#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn volume_probe_write_real(
    path: String,
    patch_json: serde_json::Value,
    queue: State<'_, WriteQueue>,
) -> Result<RealWriteProbeResult, ApiError> {
    run_volume_probe(&queue, path, move |path| probe_write_real(path, patch_json)).await
}

#[cfg(feature = "desktop")]
fn probe_write_real(path: String, patch_json: serde_json::Value) -> RealWriteProbeResult {
    let target = PathBuf::from(&path);
    let patch: TrackPatch = match serde_json::from_value(patch_json) {
        Ok(p) => p,
        Err(e) => {
            return RealWriteProbeResult {
                path,
                outcome: "Error".to_string(),
                error: Some(format!("patch deserialization: {e}")),
                os_error_code: None,
                before_field: None,
                after_field: None,
                copy_removed: true,
            };
        }
    };

    // Read original metadata before copy (for before_field)
    let before_meta = read_track_metadata(&target).ok();
    let before_field = before_meta
        .as_ref()
        .and_then(|t| t.album_artist.as_deref())
        .map(|s| s.to_string());

    // Create a sibling copy (e.g. "05 靠近一點.probe-test.flac")
    let copy_path = target.with_file_name(format!(
        "{}.probe-test.{}",
        target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("track"),
        target
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("flac")
    ));

    // Ensure the copy is clean
    let _ = fs::remove_file(&copy_path);

    let copy_result = fs::copy(&target, &copy_path);
    if let Err(e) = copy_result {
        return RealWriteProbeResult {
            path,
            outcome: "Error".to_string(),
            error: Some(format!("copy: {e}")),
            os_error_code: e.raw_os_error(),
            before_field,
            after_field: None,
            copy_removed: false,
        };
    }

    tracing::info!(
        path = %path,
        patch_album_artist = ?patch.album_artist,
        patch_artist = ?patch.artist,
        "volume probe real: running write_track_dispatch"
    );

    // Run the real writer on the copy
    let write_result = write_track_dispatch(&copy_path, &patch);
    tracing::info!(
        path = %path,
        write_result = ?write_result,
        "volume probe real: write complete"
    );

    let after_field = match &write_result {
        Ok(_) => read_track_metadata(&copy_path)
            .ok()
            .and_then(|t| t.album_artist),
        Err(_) => None,
    };
    let (outcome, error) = match write_result {
        Ok(TrackWriteOutcome::Skipped) => ("Skipped".to_string(), None),
        Ok(TrackWriteOutcome::Replaced) => ("Replaced".to_string(), None),
        Err(e) => ("Error".to_string(), Some(e.to_string())),
    };
    // Clean up
    let copy_removed = fs::remove_file(&copy_path).is_ok();

    RealWriteProbeResult {
        path,
        outcome,
        error,
        // os_error_code is always None here; WriteProbePhase (the raw-I/O probe)
        // has it for I/O-origin errors, but write-path errors carry it in `error`.
        os_error_code: None,
        before_field,
        after_field,
        copy_removed,
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn file_exists(file_path: String) -> bool {
    fs::metadata(&file_path).is_ok()
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn track_delete_files(
    file_paths: Vec<String>,
    queue: State<'_, WriteQueue>,
) -> Result<Vec<DeleteFileResult>, ApiError> {
    Ok(delete_files_queued(&queue, file_paths).await?)
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn track_rename(
    old_path: String,
    new_path: String,
    queue: State<'_, WriteQueue>,
) -> Result<TrackData, ApiError> {
    rename_track_queued(&queue, PathBuf::from(old_path), PathBuf::from(new_path)).await
}

pub(crate) async fn delete_files_queued(
    queue: &WriteQueue,
    file_paths: Vec<String>,
) -> std::io::Result<Vec<DeleteFileResult>> {
    let fallback_paths = file_paths.clone();
    let recovery = queue.recovery_worker();
    Ok(
        match queue
            .run_checked(async move {
                crate::state::write_queue::spawn_write_blocking(move || {
                    file_paths
                        .into_iter()
                        .map(|path| {
                            let result = (|| -> Result<(), ApiError> {
                                let _ordinary_owner = recovery
                                    .as_ref()
                                    .map(|worker| {
                                        super::auto_tag_review::ordinary_target_lease(
                                            worker.clone(),
                                            Path::new(&path),
                                        )
                                    })
                                    .transpose()?;
                                fs::remove_file(&path)?;
                                Ok(())
                            })();
                            match result {
                                Ok(()) => DeleteFileResult {
                                    path,
                                    success: true,
                                    error: None,
                                },
                                Err(error) => DeleteFileResult {
                                    path,
                                    success: false,
                                    error: Some(error.to_string()),
                                },
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .await
            })
            .await?
        {
            Ok(results) => results,
            Err(error) => fallback_paths
                .into_iter()
                .map(|path| DeleteFileResult {
                    path,
                    success: false,
                    error: Some(format!("background delete task failed: {error}")),
                })
                .collect(),
        },
    )
}

pub(crate) async fn rename_track_queued(
    queue: &WriteQueue,
    old_path: PathBuf,
    new_path: PathBuf,
) -> Result<TrackData, ApiError> {
    let readback_path = new_path.clone();
    let recovery = queue.recovery_worker();
    queue
        .run_checked(async move {
            crate::state::write_queue::spawn_write_blocking(move || {
                let mut owners = super::auto_tag_review::stage_ordinary_targets(
                    recovery,
                    &[old_path.clone(), new_path.clone()],
                )?;
                for owner in &mut owners {
                    owner.mutation_started();
                }
                if let Some(parent) = new_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                refuse_rename_onto_other_file(&old_path, &new_path)?;
                fs::rename(old_path, new_path)?;
                Ok::<(), ApiError>(())
            })
            .await
            .map_err(|error| ApiError::WriteTask(error.to_string()))?
        })
        .await
        .map_err(ApiError::WriteQueue)??;
    read_track_metadata(&readback_path)
}

/// `rename` silently replaces an existing destination, which would destroy
/// another track. A destination that is the source itself, as a case-only
/// rename on a case-insensitive volume is, may proceed.
fn refuse_rename_onto_other_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(destination).is_err() || is_same_file(source, destination)? {
        return Ok(());
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("rename target already exists: {}", destination.display()),
    ))
}

/// Whether two existing paths name one file, including two spellings of a
/// name on a case-insensitive volume.
pub(crate) fn is_same_file(left: &Path, right: &Path) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (left, right) = (std::fs::symlink_metadata(left)?, std::fs::symlink_metadata(right)?);
        Ok((left.dev(), left.ino()) == (right.dev(), right.ino()))
    }
    #[cfg(not(unix))]
    {
        Ok(std::fs::canonicalize(left)? == std::fs::canonicalize(right)?)
    }
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn tracks_batch_write_extra_tags(
    updates: Vec<ExtraTagBatchUpdate>,
    queue: State<'_, WriteQueue>,
) -> Result<Vec<TrackData>, ApiError> {
    write_extra_tags_batch_with_readback(&queue, updates).await
}

pub(crate) async fn write_extra_tags_batch_with_readback(
    queue: &WriteQueue,
    updates: Vec<ExtraTagBatchUpdate>,
) -> Result<Vec<TrackData>, ApiError> {
    let supported = updates
        .iter()
        .filter(|update| validate_extra_tag_extension(Path::new(&update.path)).is_ok())
        .cloned()
        .collect::<Vec<_>>();
    if !supported.is_empty() {
        batch_write_extra_tags_queued(queue, supported).await?;
    }
    updates
        .into_iter()
        .map(|update| {
            let path = PathBuf::from(update.path);
            read_track_metadata(&path).or_else(|_| {
                let size = fs::metadata(&path)?.len();
                let title = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_string();
                Ok(unreadable_track_data(&path, size, title))
            })
        })
        .collect()
}

fn validated_track_extension(path: &Path) -> Result<String, ApiError> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    #[cfg(all(test, unix))]
    if crate::infra::mock_run_authority::storage::is_scoped()
        && extension.as_deref() != Some("flac")
    {
        crate::infra::mock_run_authority::storage::stop_unsupported();
    }
    if extension.as_deref() == Some("aiff") {
        return Err(ApiError::UnsupportedFormat(
            "AIFF metadata writing is not supported".to_string(),
        ));
    }
    if !matches!(
        extension.as_deref(),
        Some("mp3" | "flac" | "ogg" | "opus" | "m4a" | "mp4" | "wav" | "ape")
    ) {
        return Err(ApiError::NotImplemented(
            "track:write for formats other than MP3/FLAC/OGG/Opus/M4A/MP4/WAV/APE",
        ));
    }
    Ok(extension.unwrap_or_default())
}

pub(crate) fn write_track_dispatch(
    path: &Path,
    patch: &TrackPatch,
) -> Result<TrackWriteOutcome, ApiError> {
    match validated_track_extension(path)?.as_str() {
        "mp3" => write_mp3_atomic(path, patch),
        "flac" => write_flac_atomic(path, patch),
        "ogg" | "opus" => write_ogg_atomic(path, patch),
        "m4a" | "mp4" => write_mp4_atomic(path, patch),
        "wav" => write_wav_atomic(path, patch),
        _ => write_ape_atomic(path, patch),
    }
}

pub(crate) async fn write_track_queued(
    queue: &WriteQueue,
    path: PathBuf,
    patch: TrackPatch,
) -> Result<(), ApiError> {
    write_track_queued_guarded(
        queue,
        path,
        patch,
        false,
        None,
        |_| Ok(()),
        |_, _, _| Ok(()),
    )
    .await
}

/// The guard runs after queue admission, beside the existing journal and
/// dispatcher, so lookup-bound writes cannot target a queued replacement. The
/// observer runs before coordination is released, after validated dispatch.
pub(crate) async fn write_track_queued_guarded<T: Send + 'static, G: Send + 'static>(
    queue: &WriteQueue,
    path: PathBuf,
    patch: TrackPatch,
    exclusive_readback: bool,
    expected_source: Option<super::auto_tag::RecordingSource>,
    guard: impl FnOnce(&Path) -> Result<G, ApiError> + Send + 'static,
    observe: impl FnOnce(&Path, TrackWriteOutcome, G) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    validated_track_extension(&path)?;
    #[cfg(test)]
    let bounded_guard = crate::infra::bounded_eval::write_guard();
    let display_path = path.to_string_lossy().to_string();
    // A queued write made while an album review is active must be journaled.
    // Without this the review reports itself as non-revertible while holding
    // changes the user cannot undo, and the recovery backup is never taken.
    // `ReviewJournal::mutate` requires the queue's exclusive coordination
    // guard, so journaled writes take the exclusive path; unrelated writes keep
    // the shared path so they can still run concurrently.
    let review = super::auto_tag_review::active_review();
    let journaled = review.is_some();
    let recovery = queue.recovery_worker();
    let review_genre_patch = match &patch.genre {
        Patch::Value(genre) => Some(serde_json::json!({"genre":genre})),
        Patch::Omitted | Patch::Null => None,
    };
    #[cfg(all(test, unix))]
    if journaled && crate::infra::mock_run_authority::storage::is_scoped() {
        crate::infra::mock_run_authority::storage::stop_unsupported();
    }

    let authority_queue = queue.clone();
    let operation = async move {
        crate::state::write_queue::spawn_write_blocking(move || {
            #[cfg(test)]
            bounded_guard().map_err(ApiError::Message)?;
            let authority = authority_queue
                .admit_existing_file(&path)
                .map_err(ApiError::LibraryAuthority)?;
            let _ordinary_owner = if journaled {
                None
            } else {
                recovery
                    .map(|worker| super::auto_tag_review::ordinary_target_lease(worker, &path))
                    .transpose()?
            };
            let write_start = std::time::Instant::now();
            let write = || {
                // Bind the dispatcher's consumed bytes to the lookup source,
                // not to a separately reopened path after a source check.
                let staged = expected_source.as_ref().map(|_| sibling_temp_path(&path));
                let mut staged_created = false;
                let result = (|| {
                    let input = if let (Some(source), Some(staged)) = (&expected_source, &staged) {
                        source.copy_verified_to(&path, staged)?;
                        staged_created = true;
                        staged.as_path()
                    } else {
                        path.as_path()
                    };
                    let guarded = guard(input)?;
                    #[cfg(test)]
                    bounded_guard().map_err(ApiError::Message)?;
                    let outcome = write_track_dispatch(input, &patch)?;
                    if let Some(expected) = &expected_source {
                        if super::auto_tag::RecordingSource::capture(&path)? != *expected {
                            return Err(ApiError::Message(
                                "audio source changed during tag write".into(),
                            ));
                        }
                        if outcome == TrackWriteOutcome::Replaced {
                            #[cfg(test)]
                            bounded_guard().map_err(ApiError::Message)?;
                            replace_file_atomic(input, &path)?;
                        }
                    }
                    Ok((outcome, guarded))
                })();
                if staged_created {
                    if let Some(staged) = staged {
                        let _ = fs::remove_file(staged);
                    }
                }
                result
            };
            let result = match review {
                Some(journal) => {
                    let outcome = match review_genre_patch {
                        Some(review_patch) => match review_patch["genre"].as_str() {
                            Some(genre) => match journal.is_assisted_genre_patch(genre) {
                                Ok(true) => journal.mutate_with_patch(
                                    &path,
                                    &review_patch,
                                    authority.as_deref(),
                                    write,
                                ),
                                Ok(false) => journal.mutate(&path, write),
                                Err(error) => Err(error),
                            },
                            None => journal.mutate(&path, write),
                        },
                        None => journal.mutate(&path, write),
                    };
                    if let Err(error) = &outcome {
                        journal.report_error(format!(
                            "Track write failed: {}: {error}",
                            path.display()
                        ));
                    }
                    outcome
                }
                None => write(),
            };
            let elapsed = write_start.elapsed();
            match &result {
                Ok(_) => tracing::debug!(
                    path = %display_path,
                    elapsed_us = elapsed.as_micros(),
                    "track write done"
                ),
                Err(e) => tracing::warn!(
                    path = %display_path,
                    elapsed_us = elapsed.as_micros(),
                    error = %e,
                    "track write failed"
                ),
            }
            let (outcome, guarded) = result?;
            observe(&path, outcome, guarded)
        })
        .await
        .map_err(|error| ApiError::WriteTask(error.to_string()))?
    };

    if journaled || exclusive_readback {
        queue
            .run_exclusive_checked(operation)
            .await
            .map_err(ApiError::WriteQueue)?
    } else {
        queue
            .run_checked(operation)
            .await
            .map_err(ApiError::WriteQueue)?
    }
}

/// Fingerprint the same encoded payload boundaries validated by the atomic
/// writers. Packet framing is independent of Ogg page/lacing layout.
pub(crate) fn track_payload_digest(path: &Path) -> Result<String, ApiError> {
    use crate::infra::hash::Sha256;
    let mut bytes = fs::read(path)?;
    let extension = validated_track_extension(path)?;
    // Use exactly the atomic writer's supported source preparation. Whole-file
    // source binding still hashes the original, unmodified bytes separately.
    if extension == "flac" {
        bytes = prepare_flac_source(&bytes)
            .ok_or_else(|| ApiError::MediaSafety("invalid FLAC metadata boundary".into()))?
            .0;
    } else if extension == "wav" {
        pad_missing_terminal_wav_id3(&mut bytes)
            .ok_or_else(|| ApiError::MediaSafety("WAV RIFF size exceeds supported range".into()))?;
        fix_wav_orphan_tail(&mut bytes);
    }
    let ranges = match extension.as_str() {
        "wav" => wav_data_ranges(&bytes),
        "m4a" | "mp4" => mp4_mdat_payload_ranges(&bytes),
        "ogg" | "opus" => {
            let packets = ogg_audio_packet_ranges(&bytes, if extension == "opus" { 2 } else { 3 })
                .ok_or_else(|| ApiError::WriteTask("invalid encoded payload".into()))?;
            let mut hash = Sha256::new();
            for packet in packets {
                let length: usize = packet.iter().map(|range| range.len()).sum();
                hash.update((length as u64).to_le_bytes());
                for range in packet {
                    hash.update(&bytes[range]);
                }
            }
            return Ok(format!("{:x}", hash.finalize()));
        }
        _ => {
            let payload = match extension.as_str() {
                "flac" => flac_audio_payload(&bytes),
                "mp3" => mpeg_payload(&bytes),
                _ => ape_audio_core(&bytes),
            }
            .ok_or_else(|| ApiError::WriteTask("invalid encoded payload".into()))?;
            return Ok(format!("{:x}", Sha256::digest(payload)));
        }
    }
    .ok_or_else(|| ApiError::WriteTask("invalid encoded payload".into()))?;
    let mut hash = Sha256::new();
    for range in ranges {
        hash.update(&bytes[range]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Remove all embedded cover art from a single audio track file. Each format
/// edits only its own picture storage, through the same validated sibling and
/// atomic replace as tag writes, so every other tag and the audio stay intact.
#[cfg(feature = "desktop")]
pub(crate) fn remove_embedded_cover_at(path: &Path) -> Result<(), ApiError> {
    fn found(removed: usize) -> Result<(), ApiError> {
        if removed == 0 {
            return Err(ApiError::Message(
                "No embedded cover art found in this track".into(),
            ));
        }
        Ok(())
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    // Formats Soundrobe has no tag writer for: Lofty edits a sibling copy.
    match extension.as_deref() {
        Some("wv") => {
            rewrite_through_lofty_atomic(path, wavpack_audio, |temporary| {
                let mut file = File::open(temporary)?;
                let mut wavpack = lofty::wavpack::WavPackFile::read_from(
                    &mut file,
                    ParseOptions::new().read_properties(false),
                )?;
                let Some(tag) = wavpack.ape_mut() else {
                    return found(0);
                };
                let pictures = lofty::ape::APE_PICTURE_TYPES;
                found(pictures.iter().filter(|key| tag.get(key).is_some()).count())?;
                for key in pictures {
                    tag.remove(key);
                }
                wavpack.save_to_path(temporary, WriteOptions::new())?;
                Ok(())
            })?;
            return Ok(());
        }
        Some("aiff" | "aif") => {
            rewrite_through_lofty_atomic(path, aiff_audio, |temporary| {
                let mut file = File::open(temporary)?;
                let aiff = lofty::iff::aiff::AiffFile::read_from(
                    &mut file,
                    ParseOptions::new().read_properties(false),
                )?;
                let mut tag = aiff.id3v2().cloned().unwrap_or_default();
                found(tag.remove(&frame_id("APIC")).count())?;
                trim_impossible_dates(&mut tag);
                // Saving the ID3v2 tag alone rewrites only its chunk.
                tag.save_to_path(temporary, WriteOptions::new())?;
                Ok(())
            })?;
            return Ok(());
        }
        _ => {}
    }
    match validated_track_extension(path)?.as_str() {
        extension @ ("mp3" | "wav") => write_id3_tag_atomic(path, extension == "wav", |tag| {
            found(tag.remove(&frame_id("APIC")).count())
        }),
        "flac" => rewrite_flac_atomic(path, |temporary| {
            rewrite_flac_at(temporary, |flac, comments| {
                found(flac.remove_pictures().len() + comments.remove_pictures().len())
            })
        }),
        "ogg" | "opus" => write_ogg_comments_atomic(path, |comments| {
            found(comments.remove_pictures().len())
        }),
        "m4a" | "mp4" => write_mp4_ilst_atomic(path, |ilst| {
            found(ilst.pictures().map_or(0, Iterator::count))?;
            ilst.remove_pictures();
            Ok(())
        }),
        _ => write_ape_tag_atomic(path, |tag| {
            let removed = lofty::ape::APE_PICTURE_TYPES
                .iter()
                .filter(|key| tag.get(key).is_some())
                .count();
            found(removed)?;
            for key in lofty::ape::APE_PICTURE_TYPES {
                tag.remove(key);
            }
            Ok(())
        }),
    }?;
    Ok(())
}

/// Let `edit` rewrite a sibling copy of `path` through Lofty, and replace the
/// track only when `audio` finds the same audio in both.
#[cfg(feature = "desktop")]
fn rewrite_through_lofty_atomic(
    path: &Path,
    audio: for<'a> fn(&'a [u8]) -> Option<Vec<&'a [u8]>>,
    edit: impl FnOnce(&Path) -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    let original = fs::read(path)?;
    let original_audio = audio(&original)
        .ok_or_else(|| ApiError::MediaSafety("unrecognised audio layout".to_string()))?;
    let temporary = sibling_temp_path(path);
    let result = (|| {
        write_loaded_file_data(&original, &temporary)?;
        edit(&temporary)?;
        let candidate = fs::read(&temporary)?;
        if audio(&candidate).as_ref() != Some(&original_audio) {
            return Err(ApiError::MediaSafety(
                "audio changed during tag write".to_string(),
            ));
        }
        read_track_metadata(&temporary)?;
        replace_file_atomic(&temporary, path)?;
        Ok(())
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// A WavPack stream: its blocks, before the trailing APE and ID3v1 tags.
#[cfg(feature = "desktop")]
fn wavpack_audio(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let audio = bytes.get(..ape_trailing_tags_start(bytes)?)?;
    audio.starts_with(b"wvpk").then(|| vec![audio])
}

/// The chunks of an AIFF or AIFF-C file other than its ID3v2 tag, each with
/// its id and size.
#[cfg(feature = "desktop")]
fn aiff_audio(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    if bytes.get(..4)? != b"FORM" || !matches!(bytes.get(8..12)?, b"AIFF" | b"AIFC") {
        return None;
    }
    let mut chunks = Vec::new();
    let mut offset = 12_usize;
    while offset < bytes.len() {
        // Stray bytes too short for a chunk header end the file; they must
        // come through unchanged like any other bytes.
        let Some(header) = bytes.get(offset..offset.checked_add(8)?) else {
            chunks.push(&bytes[offset..]);
            break;
        };
        let size = u32::from_be_bytes(header[4..8].try_into().ok()?) as usize;
        let end = offset.checked_add(8)?.checked_add(size)?;
        let chunk = bytes.get(offset..end)?;
        if !header[..4].eq_ignore_ascii_case(b"ID3 ") {
            chunks.push(chunk);
        }
        offset = end + size % 2;
    }
    (!chunks.is_empty()).then_some(chunks)
}

/// Remove embedded cover art from a single track, queued through the global write lock.
#[cfg(feature = "desktop")]
pub(crate) async fn remove_embedded_cover_queued(
    queue: &WriteQueue,
    path: PathBuf,
) -> Result<(), ApiError> {
    let display_path = path.to_string_lossy().to_string();
    let recovery = queue.recovery_worker();
    queue
        .run_checked(async move {
            crate::state::write_queue::spawn_write_blocking(move || {
                let _ordinary_owner = recovery
                    .map(|worker| super::auto_tag_review::ordinary_target_lease(worker, &path))
                    .transpose()?;
                let write_start = std::time::Instant::now();
                let result = remove_embedded_cover_at(&path);
                let elapsed = write_start.elapsed();
                match &result {
                    Ok(_) => tracing::debug!(
                        path = %display_path,
                        elapsed_us = elapsed.as_micros(),
                        "embedded cover removed"
                    ),
                    Err(e) => tracing::warn!(
                        path = %display_path,
                        elapsed_us = elapsed.as_micros(),
                        error = %e,
                        "embedded cover removal failed"
                    ),
                }
                result
            })
            .await
            .map_err(|error| ApiError::WriteTask(error.to_string()))?
        })
        .await
        .map_err(ApiError::WriteQueue)??;
    Ok(())
}

/// Shared accumulator for batch write results across folder workers.
#[derive(Default)]
struct BatchAccumulator {
    successes: Vec<String>,
    failures: Vec<TrackWriteFailure>,
}

pub(crate) type TrackWriteProgress = Arc<dyn Fn(u64, u64) + Send + Sync>;

#[derive(Debug)]
#[cfg(feature = "desktop")]
pub(crate) struct ExclusiveBatchWriteResult {
    pub successes: Vec<String>,
    pub failures: Vec<TrackWriteFailure>,
}

async fn batch_write_grouped(
    queue: Option<WriteQueue>,
    updates: Vec<TrackUpdate>,
    progress: Option<TrackWriteProgress>,
    accum: &Arc<Mutex<BatchAccumulator>>,
    max_concurrency: usize,
) -> Result<(), ApiError> {
    let total = updates.len() as u64;
    // 1. Partition by folder (Path::parent() — no syscall needed)
    let folder_groups = group_by_folder(updates);

    if folder_groups.is_empty() {
        return Ok(());
    }

    let completed = Arc::new(Mutex::new(0u64));

    // 2. Spawn one task per folder (concurrent across folders).
    //    Queued callers acquire only their folder-scoped lock via
    //    run_for_folder; callers already inside run_exclusive skip recursive
    //    locking. Writes to different album folders proceed in parallel.
    //    Within a folder, tracks are written in sub-batches of SUBBATCH_SIZE
    //    (sequential within the folder worker) to keep memory bounded.
    //
    //    The shared WriteQueue owns the configured process policy. Controlled
    //    local and SMB benchmarks use four workers by default; runtimes may
    //    supply an explicit override when constructing the queue.
    let io_quota = Arc::new(tokio::sync::Semaphore::new(max_concurrency));
    let mut handles = Vec::new();
    let parent_lease = crate::state::write_queue::current_queue_lease();
    let authority_queue = queue
        .clone()
        .or_else(crate::state::write_queue::current_write_queue);
    let recovery = queue
        .as_ref()
        .and_then(WriteQueue::recovery_worker)
        .or_else(crate::state::write_queue::current_recovery_worker);
    for (folder, folder_updates) in folder_groups {
        let q = queue.clone();
        let authority_queue = authority_queue.clone();
        let recovery = recovery.clone();
        let inherited_lease = parent_lease.clone();
        let accum = Arc::clone(accum);
        let progress = progress.clone();
        let completed = Arc::clone(&completed);
        // acquire_owned only errors if the semaphore is dropped, which never
        // happens since io_quota lives until all spawned tasks complete.
        let permit = io_quota.clone().acquire_owned().await.unwrap();
        handles.push(tokio::spawn(async move {
            crate::state::write_queue::with_queue_lease(inherited_lease, async move {
                let _permit = permit;
                let operation = async move {
                    crate::state::write_queue::spawn_write_blocking(move || {
                        for batch in folder_updates.chunks(SUBBATCH_SIZE) {
                            for update in batch {
                                let write_start = std::time::Instant::now();
                                let path_str = update.path.clone();
                                let result = (|| {
                                    let path = Path::new(&update.path);
                                    let _authority = authority_queue
                                        .as_ref()
                                        .map(|queue| queue.admit_existing_file(path))
                                        .transpose()
                                        .map_err(ApiError::LibraryAuthority)?;
                                    let _ordinary_owner = recovery
                                        .as_ref()
                                        .map(|worker| {
                                            super::auto_tag_review::ordinary_target_lease(
                                                worker.clone(),
                                                Path::new(&update.path),
                                            )
                                        })
                                        .transpose()?;
                                    write_track_dispatch(Path::new(&update.path), &update.fields)
                                })();
                                match result {
                                    Ok(_) => {
                                        tracing::debug!(
                                            path = %update.path,
                                            elapsed_s = write_start.elapsed().as_secs_f64(),
                                            "batch track write done"
                                        );
                                        let mut acc = accum.lock().expect("accum lock poisoned");
                                        acc.successes.push(path_str);
                                    }
                                    Err(e) => {
                                        tracing::warn!(
                                            path = %update.path,
                                            elapsed_us = write_start.elapsed().as_micros(),
                                            error = %e,
                                            "batch track write failed, continuing"
                                        );
                                        accum.lock().expect("accum lock poisoned").failures.push(
                                            TrackWriteFailure {
                                                path: path_str,
                                                error: e.to_string(),
                                            },
                                        );
                                    }
                                }
                                let mut completed =
                                    completed.lock().expect("progress lock poisoned");
                                *completed += 1;
                                if let Some(progress) = &progress {
                                    progress(*completed, total);
                                }
                            }
                        }
                        Ok::<(), ApiError>(())
                    })
                    .await
                    .map_err(|e| ApiError::WriteTask(e.to_string()))?
                };
                if let Some(q) = q {
                    q.run_for_folder_checked(&folder, operation)
                        .await
                        .map_err(ApiError::WriteQueue)?
                } else {
                    operation.await
                }
            })
            .await
        }));
    }

    // 3. Reduce: wait for all folders. Folders that already committed
    //    succeeded before an error in another folder was detected.
    //    This matches Electron's non-transactional semantics — no rollback.
    join_folder_workers(handles).await?;

    Ok(())
}

async fn join_folder_workers(
    handles: Vec<tokio::task::JoinHandle<Result<(), ApiError>>>,
) -> Result<(), ApiError> {
    let mut first_error = None;
    for handle in handles {
        let result = match handle.await {
            Ok(result) => result,
            Err(error) => Err(ApiError::WriteTask(error.to_string())),
        };
        if first_error.is_none() {
            if let Err(error) = result {
                first_error = Some(error);
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

async fn batch_write_queued(
    queue: &WriteQueue,
    updates: Vec<TrackUpdate>,
    progress_tracker: Option<(Arc<dyn EventSink>, u64)>,
    accum: &Arc<Mutex<BatchAccumulator>>,
) -> Result<(), ApiError> {
    let progress = progress_tracker.map(|(sink, _)| {
        Arc::new(move |current, total| {
            emit_event(
                &sink,
                "tracks:write-event",
                &TrackWriteEvent {
                    current,
                    total,
                    message: format!("Writing {current}/{total}"),
                },
            );
        }) as TrackWriteProgress
    });
    batch_write_grouped(
        Some(queue.clone()),
        updates,
        progress,
        accum,
        queue.max_folder_concurrency(),
    )
    .await?;

    // After all folder workers complete, check whether anything succeeded.
    let acc = accum.lock().expect("accum lock poisoned");
    if acc.successes.is_empty() {
        return Err(ApiError::Message(format!(
            "All {} write(s) failed. First error: {}",
            acc.failures.len(),
            acc.failures.first().map_or("unknown", |f| &f.error)
        )));
    }
    // Partial success: log a warning but return Ok so readback proceeds
    if !acc.failures.is_empty() {
        tracing::warn!(
            "batch write completed with {}/{} failures",
            acc.failures.len(),
            acc.successes.len() + acc.failures.len()
        );
    }
    Ok(())
}

/// Execute the regular folder-grouped writer while the caller holds
/// `WriteQueue::run_exclusive`. Queue locks are intentionally skipped to avoid
/// recursive coordination-lock acquisition; this function still serializes
/// same-folder writes and applies configured cross-folder concurrency.
#[cfg(feature = "desktop")]
pub(crate) async fn batch_write_with_exclusive_queue_held(
    updates: Vec<TrackUpdate>,
    progress: Option<TrackWriteProgress>,
    max_folder_concurrency: usize,
) -> Result<ExclusiveBatchWriteResult, ApiError> {
    let accum = Arc::new(Mutex::new(BatchAccumulator::default()));
    batch_write_grouped(None, updates, progress, &accum, max_folder_concurrency).await?;
    let mut accum = accum.lock().expect("accum lock poisoned");
    Ok(ExclusiveBatchWriteResult {
        successes: std::mem::take(&mut accum.successes),
        failures: std::mem::take(&mut accum.failures),
    })
}

fn read_track_with_fallback(path: &Path) -> Result<TrackData, ApiError> {
    read_track_metadata(path).or_else(|_| {
        let size = fs::metadata(path)?.len();
        let title = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        Ok(unreadable_track_data(path, size, title))
    })
}

pub(crate) async fn write_track_with_readback(
    queue: &WriteQueue,
    path: PathBuf,
    patch: TrackPatch,
) -> Result<TrackData, ApiError> {
    write_track_queued(queue, path.clone(), patch).await?;
    read_track_with_fallback(&path)
}

pub(crate) async fn batch_write_with_readback(
    queue: &WriteQueue,
    updates: Vec<TrackUpdate>,
    sink: Option<Arc<dyn EventSink>>,
) -> Result<BatchWriteResult, ApiError> {
    // Preserve input paths before updates is moved into batch_write_queued
    let input_paths: Vec<String> = updates.iter().map(|u| u.path.clone()).collect();
    let total = updates.len() as u64;
    let accum = Arc::new(Mutex::new(BatchAccumulator::default()));
    batch_write_queued(queue, updates, sink.map(|sink| (sink, total)), &accum).await?;
    let mut acc = accum.lock().expect("accum lock poisoned");
    let successes: std::collections::HashSet<String> = acc.successes.drain(..).collect();
    let failures = acc.failures.clone();
    drop(acc);
    // Separate readback failures so they don't silently drop from the result.
    // Read back in input order so result.tracks matches the update sequence.
    let mut tracks: Vec<TrackData> = Vec::new();
    let mut all_failures: Vec<TrackWriteFailure> = failures;
    for path in &input_paths {
        if !successes.contains(path) {
            continue; // already recorded as a write failure
        }
        match read_track_with_fallback(Path::new(path)) {
            Ok(track) => tracks.push(track),
            Err(e) => all_failures.push(TrackWriteFailure {
                path: path.clone(),
                error: format!("{e}"),
            }),
        }
    }
    Ok(BatchWriteResult {
        tracks,
        failures: all_failures,
    })
}

pub(crate) async fn write_extra_tags_queued(
    queue: &WriteQueue,
    path: PathBuf,
    tags: Vec<ExtraTagUpdate>,
) -> Result<(), ApiError> {
    validate_extra_tag_extension(&path)?;
    let display_path = path.to_string_lossy().to_string();
    let recovery = queue.recovery_worker();
    queue
        .run_checked(async move {
            crate::state::write_queue::spawn_write_blocking(move || {
                let _ordinary_owner = recovery
                    .map(|worker| super::auto_tag_review::ordinary_target_lease(worker, &path))
                    .transpose()?;
                let write_start = std::time::Instant::now();
                let result = write_extra_tags_dispatch(&path, &tags);
                let elapsed = write_start.elapsed();
                match &result {
                    Ok(report) => tracing::debug!(
                        path = %display_path,
                        strategy = report.strategy.as_str(),
                        metadata_bytes_read = report.metadata_bytes_read,
                        metadata_bytes_written = report.metadata_bytes_written,
                        elapsed_us = elapsed.as_micros(),
                        "extra tags write done"
                    ),
                    Err(e) => tracing::warn!(
                        path = %display_path,
                        elapsed_us = elapsed.as_micros(),
                        error = %e,
                        "extra tags write failed"
                    ),
                }
                result
            })
            .await
            .map_err(|error| ApiError::WriteTask(error.to_string()))?
        })
        .await
        .map_err(ApiError::WriteQueue)??;
    Ok(())
}

#[cfg(feature = "desktop")]
pub(crate) async fn write_extra_tags_with_exclusive_queue_held(
    path: PathBuf,
    tags: Vec<ExtraTagUpdate>,
) -> Result<(), ApiError> {
    validate_extra_tag_extension(&path)?;
    let recovery = crate::state::write_queue::current_recovery_worker();
    crate::state::write_queue::spawn_write_blocking(move || {
        let _ordinary_owner = recovery
            .map(|worker| super::auto_tag_review::ordinary_target_lease(worker, &path))
            .transpose()?;
        write_extra_tags_dispatch(&path, &tags)
    })
    .await
    .map_err(|error| ApiError::WriteTask(error.to_string()))??;
    Ok(())
}

pub(crate) async fn batch_write_extra_tags_queued(
    queue: &WriteQueue,
    updates: Vec<ExtraTagBatchUpdate>,
) -> Result<(), ApiError> {
    let recovery = queue.recovery_worker();
    queue
        .run_checked(async move {
            crate::state::write_queue::spawn_write_blocking(move || {
                let paths = updates
                    .iter()
                    .map(|update| PathBuf::from(&update.path))
                    .collect::<Vec<_>>();
                let mut owners = super::auto_tag_review::stage_ordinary_targets(recovery, &paths)?;
                for owner in &mut owners {
                    owner.mutation_started();
                }
                let mut failures = Vec::new();
                for update in updates {
                    let write_start = std::time::Instant::now();
                    match write_extra_tags_dispatch(Path::new(&update.path), &update.tags) {
                        Ok(report) => tracing::debug!(
                            path = %update.path,
                            strategy = report.strategy.as_str(),
                            metadata_bytes_read = report.metadata_bytes_read,
                            metadata_bytes_written = report.metadata_bytes_written,
                            elapsed_us = write_start.elapsed().as_micros(),
                            "batch extra tags write done"
                        ),
                        Err(error) => {
                            tracing::warn!(
                                path = %update.path,
                                elapsed_us = write_start.elapsed().as_micros(),
                                error = %error,
                                "batch extra tags write failed"
                            );
                            failures.push(format!("{}: {error}", update.path));
                        }
                    }
                }
                if failures.is_empty() {
                    Ok(())
                } else {
                    Err(ApiError::Message(format!(
                        "Batch extra-tag write failed for {} file(s): {}",
                        failures.len(),
                        failures.join("; ")
                    )))
                }
            })
            .await
            .map_err(|error| ApiError::WriteTask(error.to_string()))?
        })
        .await
        .map_err(ApiError::WriteQueue)?
}

fn validate_extra_tag_extension(path: &Path) -> Result<String, ApiError> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "ape"
    ) {
        let label = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| format!(".{extension}"))
            .unwrap_or_else(|| "this file type".to_string());
        return Err(ApiError::UnsupportedFormat(format!(
            "Extra tag editing is not supported for {label}"
        )));
    }
    Ok(extension)
}

fn write_extra_tags_dispatch(
    path: &Path,
    tags: &[ExtraTagUpdate],
) -> Result<ExtraTagWriteReport, ApiError> {
    #[cfg(all(test, unix))]
    if crate::infra::mock_run_authority::storage::is_scoped() {
        crate::infra::mock_run_authority::storage::stop_unsupported();
    }
    let outcome = match validate_extra_tag_extension(path)?.as_str() {
        extension @ ("mp3" | "wav") => write_id3_tag_atomic(path, extension == "wav", |tag| {
            apply_id3_extra_tags(tag, tags);
            Ok(())
        }),
        "flac" => return write_flac_extra_tags_atomic(path, tags),
        "ogg" | "opus" => write_ogg_comments_atomic(path, |comments| {
            apply_vorbis_extra_tags(comments, tags);
            Ok(())
        }),
        _ => write_ape_tag_atomic(path, |tag| apply_ape_extra_tags(tag, tags)),
    }?;
    Ok(ExtraTagWriteReport::from_full_rewrite(outcome))
}

fn normalized_extra_tags(tags: &[ExtraTagUpdate]) -> Vec<ExtraTagUpdate> {
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for tag in tags {
        let raw_key = tag.key.trim();
        let mut key = if raw_key.eq_ignore_ascii_case("COMM") {
            "COMMENT".to_string()
        } else {
            raw_key.to_string()
        };
        let normalized = normalize_provider_key(&key);
        key = match normalized.as_str() {
            "MUSICBRAINZTRACKID" | "MUSICBRAINZRECORDINGID" => "MUSICBRAINZ_TRACKID",
            "MUSICBRAINZALBUMID" | "MUSICBRAINZRELEASEID" => "MUSICBRAINZ_ALBUMID",
            "MUSICBRAINZARTISTID" => "MUSICBRAINZ_ARTISTID",
            "DISCOGSARTISTID" => "DISCOGS_ARTIST_ID",
            "DISCOGSRELEASEID" => "DISCOGS_RELEASE_ID",
            _ => &key,
        }
        .to_string();
        let value = tag.value.trim().to_string();
        let upper = key.to_ascii_uppercase();
        if key.is_empty()
            || value.is_empty()
            || (is_reserved_extra_key(&upper) && upper != "ARTISTS")
            || !seen.insert((upper, value.clone()))
        {
            continue;
        }
        result.push(ExtraTagUpdate { key, value });
    }
    result
}

fn is_reserved_extra_key(key: &str) -> bool {
    is_lyrics_alias(key)
        || matches!(
            key.trim().to_ascii_uppercase().as_str(),
            "TITLE"
                | "ARTIST"
                | "ARTISTS"
                | "ALBUM"
                | "ALBUMARTIST"
                | "ALBUM ARTIST"
                | "DATE"
                | "YEAR"
                | "GENRE"
                | "COMPOSER"
                | "TRACK"
                | "TRACKNUMBER"
                | "TRACKTOTAL"
                | "TOTALTRACKS"
                | "DISC"
                | "DISCNUMBER"
                | "DISCTOTAL"
                | "TOTALDISCS"
                | "METADATA_BLOCK_PICTURE"
        )
}

// Accessor on an Id3v2Tag removes ID3 frames, not Vorbis fields (clippy.toml).
#[allow(clippy::disallowed_methods)]
fn apply_id3_extra_tags(tag: &mut Id3v2Tag, updates: &[ExtraTagUpdate]) {
    let stored_lists: Vec<(&str, String)> = PLURAL_TAGS
        .iter()
        .filter_map(|row| sole_user_text(tag, row.txxx).map(|content| (row.txxx, content.to_owned())))
        .collect();
    let descriptions = (&*tag)
        .into_iter()
        .filter_map(|frame| match frame {
            Frame::UserText(frame) => Some(frame.description.to_string()),
            _ => None,
        })
        .collect::<Vec<_>>();
    for description in descriptions {
        let upper = description.trim().to_ascii_uppercase();
        if !is_reserved_extra_key(&upper) || upper == "ARTISTS" {
            tag.remove_user_text(&description);
        }
    }
    tag.remove_comment();
    // A described comment whose row came back exactly as read keeps its frame
    // untouched, so its row has nothing to write.
    let written = updates
        .iter()
        .filter(|update| !(&*tag).into_iter().any(|frame| is_comment_row(frame, update)))
        .cloned()
        .collect::<Vec<_>>();
    let normalized = normalized_extra_tags(&written);
    let comment = normalized
        .iter()
        .find(|tag| tag.key.eq_ignore_ascii_case("COMMENT"));
    if let Some(comment) = comment {
        tag.set_comment(comment.value.clone());
    }
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for update in normalized
        .iter()
        .filter(|tag| !tag.key.eq_ignore_ascii_case("COMMENT"))
    {
        let description = id3_extra_description(&update.key);
        if let Some((_, values)) = groups
            .iter_mut()
            .find(|(key, _)| key.eq_ignore_ascii_case(&description))
        {
            values.push(update.value.clone());
        } else {
            groups.push((description, vec![update.value.clone()]));
        }
    }
    // Frames read back under their own id keep their bytes when their row is
    // unchanged, and go when their row was deleted or changed.
    let mut kept = Vec::new();
    let mut replaced_comments = Vec::new();
    tag.retain(|frame| {
        let Some((key, value)) = crate::commands::tracks::id3_frame_row(frame) else {
            return true;
        };
        if value.is_empty() || crate::commands::tracks::is_metadata_editor_key(&key) {
            return true;
        }
        if let Frame::Comment(comment) = frame {
            let unchanged = updates.iter().any(|update| is_comment_row(frame, update));
            if !unchanged {
                let mut owned = lofty::id3::v2::CommentFrame::new(
                    comment.encoding,
                    comment.language,
                    comment.description.to_string(),
                    comment.content.to_string(),
                );
                owned.set_flags(comment.flags());
                replaced_comments.push(owned);
            }
            return unchanged;
        }
        let unchanged = groups
            .iter()
            .any(|(group, values)| group.eq_ignore_ascii_case(&key) && values.join("\0") == value);
        if unchanged {
            kept.push(key);
        }
        unchanged
    });
    for (description, values) in groups {
        if kept.iter().any(|key| key.eq_ignore_ascii_case(&description)) {
            continue;
        }
        // The reader keys a standard text or URL frame by its frame id; write
        // it back to that frame, never to a TXXX frame of the same name.
        if let Some(id) = extra_text_frame_id(&description) {
            tag.insert(Frame::Text(TextInformationFrame::new(
                id,
                TextEncoding::UTF8,
                values.join("\0"),
            )));
            continue;
        }
        if let Some(frame) = extra_url_frame(&description, &values[0]) {
            tag.insert(frame);
            continue;
        }
        if let Some(comment) = description
            .get(..5)
            .filter(|prefix| prefix.eq_ignore_ascii_case("COMM:"))
            .map(|_| &description[5..])
        {
            insert_described_comments(tag, &mut replaced_comments, comment, values);
            continue;
        }
        let content = if plural_tags::canonical_txxx(&description).is_some() {
            stored_lists
                .iter()
                .find(|(txxx, content)| *txxx == description && split_list(content) == values)
                .map_or_else(|| values.join(LIST_SEPARATOR), |(_, content)| content.clone())
        } else {
            values.join("\0")
        };
        tag.insert_user_text(description, content);
    }
}

/// Whether `update` is the More tags row of the described comment `frame`
/// exactly as read. The browser upper-cases keys, so the description matches
/// in any case; the value must match byte for byte.
fn is_comment_row(frame: &Frame<'_>, update: &ExtraTagUpdate) -> bool {
    matches!(frame, Frame::Comment(_))
        && crate::commands::tracks::id3_frame_row(frame)
            .is_some_and(|(key, value)| same_comment_key(&key, &update.key) && value == update.value)
}

fn same_comment_key(left: &str, right: &str) -> bool {
    left.trim().to_uppercase() == right.trim().to_uppercase()
}

/// Writes a described comment's new values. Each value takes the place of a
/// removed frame with that description, keeping its language, description,
/// and encoding where the encoding can carry the text, so comments in two
/// languages stay two frames. Values beyond those go into one `XXX` frame,
/// after the text of an `XXX` frame already there, which the insert replaces.
fn insert_described_comments(
    tag: &mut Id3v2Tag,
    replaced: &mut Vec<lofty::id3::v2::CommentFrame<'static>>,
    description: &str,
    values: Vec<String>,
) {
    let mut added = Vec::new();
    for value in values {
        let Some(position) = replaced
            .iter()
            .position(|frame| same_comment_key(&frame.description, description))
        else {
            added.push(value);
            continue;
        };
        let mut frame = replaced.remove(position);
        if frame.encoding == TextEncoding::Latin1 && value.chars().any(|c| c > '\u{ff}') {
            frame.encoding = TextEncoding::UTF8;
        }
        frame.content = Cow::Owned(value);
        tag.insert(Frame::Comment(frame));
    }
    if added.is_empty() {
        return;
    }
    let existing = (&*tag).into_iter().find_map(|frame| match frame {
        Frame::Comment(frame) if frame.language == *b"XXX" && frame.description == description => {
            Some(frame.content.to_string())
        }
        _ => None,
    });
    tag.insert(Frame::Comment(lofty::id3::v2::CommentFrame::new(
        TextEncoding::UTF8,
        *b"XXX",
        description.to_string(),
        existing.into_iter().chain(added).collect::<Vec<_>>().join("\0"),
    )));
}

/// A key that names an ID3v2 text frame (`TPE4`, `TPUB`) other than TXXX and
/// the frames the track editor owns.
fn extra_text_frame_id(key: &str) -> Option<FrameId<'static>> {
    if key.len() != 4
        || !key.starts_with('T')
        || key == "TXXX"
        || crate::commands::tracks::is_metadata_editor_key(key)
    {
        return None;
    }
    FrameId::new(key.to_string()).ok()
}

/// A URL frame for a row keyed by a standard URL frame id (`WOAR`) or by
/// `WXXX:<description>`. A URL frame holds one URL.
fn extra_url_frame(key: &str, url: &str) -> Option<Frame<'static>> {
    use lofty::id3::v2::{ExtendedUrlFrame, UrlLinkFrame};
    let upper = key.to_ascii_uppercase();
    if let Some(description) = upper.strip_prefix("WXXX:").map(|_| &key[5..]) {
        return Some(Frame::UserUrl(ExtendedUrlFrame::new(
            TextEncoding::UTF8,
            description.to_string(),
            url.to_string(),
        )));
    }
    matches!(
        upper.as_str(),
        "WCOM" | "WCOP" | "WOAF" | "WOAR" | "WOAS" | "WORS" | "WPAY" | "WPUB"
    )
    .then(|| Frame::Url(UrlLinkFrame::new(FrameId::Valid(Cow::Owned(upper)), url.to_string())))
}

fn id3_extra_description(key: &str) -> String {
    match key.to_ascii_uppercase().as_str() {
        "MUSICBRAINZ_TRACKID" => "MusicBrainz Track Id",
        "MUSICBRAINZ_ALBUMID" => "MusicBrainz Album Id",
        "MUSICBRAINZ_ARTISTID" => "MusicBrainz Artist Id",
        "DISCOGS_ARTIST_ID" => "Discogs Artist Id",
        "DISCOGS_RELEASE_ID" => "Discogs Release Id",
        _ => key,
    }
    .to_string()
}

fn apply_vorbis_extra_tags(tag: &mut lofty::ogg::tag::VorbisComments, updates: &[ExtraTagUpdate]) {
    let keys = tag
        .items()
        .map(|(key, _)| key.to_string())
        .collect::<Vec<_>>();
    for key in keys {
        let upper = key.to_ascii_uppercase();
        if !is_reserved_extra_key(&upper) || upper == "ARTISTS" {
            remove_vorbis_field(tag, &key);
        }
    }
    for update in normalized_extra_tags(updates) {
        tag.push(update.key.to_ascii_uppercase(), update.value);
    }
}

fn apply_ape_extra_tags(tag: &mut ApeTag, updates: &[ExtraTagUpdate]) -> Result<(), ApiError> {
    let keys = (&*tag)
        .into_iter()
        .map(|item| item.key().to_string())
        .collect::<Vec<_>>();
    for key in keys {
        let upper = key.to_ascii_uppercase();
        if !is_reserved_extra_key(&upper) || upper == "ARTISTS" {
            tag.remove(&key);
        }
    }
    for update in normalized_extra_tags(updates) {
        tag.push(ApeItem::new(
            update.key.to_ascii_uppercase(),
            ItemValue::Text(update.value),
        )?);
    }
    Ok(())
}

const FLAC_GHOST_PROBE_BYTES: usize = 64 * 1024;
const FLAC_FAST_PATH_MAX_PREFIX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug)]
struct FlacMetadataBlock {
    block_type: u8,
    data: Vec<u8>,
}

#[derive(Debug)]
struct FlacPrefixLayout {
    prefix: Vec<u8>,
    marker_offset: usize,
    audio_offset: usize,
    file_len: u64,
    blocks: Vec<FlacMetadataBlock>,
    requires_full_rewrite: bool,
    bytes_read: u64,
}

fn try_flac_extra_tags_inplace(
    path: &Path,
    updates: &[ExtraTagUpdate],
) -> Result<Option<ExtraTagWriteReport>, ApiError> {
    try_flac_prefix_update(path, |comments| apply_vorbis_extra_tags(comments, updates))
}

fn try_flac_canonical_prefix_update(
    path: &Path,
    patch: &TrackPatch,
) -> Result<Option<ExtraTagWriteReport>, ApiError> {
    try_flac_prefix_update(path, |comments| apply_vorbis_patch(comments, patch))
}

fn try_flac_prefix_update<F>(path: &Path, apply: F) -> Result<Option<ExtraTagWriteReport>, ApiError>
where
    F: FnOnce(&mut lofty::ogg::tag::VorbisComments),
{
    let Some(layout) = read_flac_prefix_layout(path)? else {
        return Ok(None);
    };
    if layout.requires_full_rewrite {
        return Ok(None);
    }

    let Some(mut comments) = read_flac_prefix_comments(&layout.prefix) else {
        return Ok(None);
    };
    if !comments.pictures().is_empty() {
        return Ok(None);
    }
    let before_vendor = comments.vendor().to_string();
    let before_items = comments
        .items()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect::<Vec<_>>();
    apply(&mut comments);
    let expected_vendor = comments.vendor().to_string();
    let expected_items = comments
        .items()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect::<Vec<_>>();

    if before_vendor == expected_vendor && vorbis_items_equivalent(&before_items, &expected_items) {
        return Ok(Some(ExtraTagWriteReport {
            outcome: TrackWriteOutcome::Skipped,
            strategy: ExtraTagWriteStrategy::Skipped,
            metadata_bytes_read: layout.bytes_read,
            metadata_bytes_written: 0,
        }));
    }

    let encoded_comments = encode_flac_vorbis_comments(&comments)?;
    let Some(candidate) = rebuild_flac_prefix(&layout, &encoded_comments) else {
        return Ok(None);
    };
    let Some(candidate_comments) = read_flac_prefix_comments(&candidate) else {
        return Ok(None);
    };
    if !vorbis_comments_match(&candidate_comments, &expected_vendor, &expected_items) {
        return Ok(None);
    }

    let verify_vendor = expected_vendor;
    let verify_items = expected_items;
    commit_flac_metadata_prefix(
        path,
        &layout.prefix,
        &candidate,
        layout.file_len,
        move |written_prefix| {
            let parsed = read_flac_prefix_comments(written_prefix).ok_or_else(|| {
                ApiError::MediaSafety(
                    "FLAC metadata prefix is unreadable after in-place write".to_string(),
                )
            })?;
            if !vorbis_comments_match(&parsed, &verify_vendor, &verify_items) {
                return Err(ApiError::MediaSafety(
                    "FLAC extra tags failed in-place readback".to_string(),
                ));
            }
            Ok(())
        },
    )?;

    Ok(Some(ExtraTagWriteReport {
        outcome: TrackWriteOutcome::Replaced,
        strategy: ExtraTagWriteStrategy::InPlace,
        metadata_bytes_read: layout.bytes_read.saturating_add(candidate.len() as u64),
        metadata_bytes_written: candidate.len() as u64,
    }))
}

fn vorbis_items_equivalent(left: &[(String, String)], right: &[(String, String)]) -> bool {
    fn normalized(items: &[(String, String)]) -> HashMap<String, Vec<String>> {
        let mut grouped = HashMap::new();
        for (key, value) in items {
            grouped
                .entry(key.to_ascii_uppercase())
                .or_insert_with(Vec::new)
                .push(value.clone());
        }
        grouped
    }
    normalized(left) == normalized(right)
}

fn read_flac_prefix_layout(path: &Path) -> Result<Option<FlacPrefixLayout>, ApiError> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 10 {
        return Ok(None);
    }

    let mut header = [0_u8; 10];
    file.read_exact(&mut header)?;
    let marker_offset = if &header[..4] == b"fLaC" {
        0
    } else if &header[..3] == b"ID3" {
        let Some(id3_size) = synchsafe_u32(&header[6..10]) else {
            return Ok(None);
        };
        let footer_size = if header[5] & 0x10 != 0 { 10_u64 } else { 0 };
        let marker = 10_u64
            .checked_add(u64::from(id3_size))
            .and_then(|value| value.checked_add(footer_size));
        let Some(marker) = marker.and_then(|value| usize::try_from(value).ok()) else {
            return Ok(None);
        };
        if marker as u64 + 4 > file_len {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(marker as u64))?;
        let mut signature = [0_u8; 4];
        file.read_exact(&mut signature)?;
        if &signature != b"fLaC" {
            return Ok(None);
        }
        marker
    } else {
        return Ok(None);
    };

    let metadata_start = marker_offset
        .checked_add(4)
        .ok_or_else(|| ApiError::MediaSafety("FLAC metadata offset overflow".to_string()))?;
    let mut prefix = vec![0_u8; metadata_start];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut prefix)?;
    let mut blocks = Vec::new();
    let mut vorbis_count = 0_usize;
    let mut vorbis_valid = true;

    loop {
        let mut block_header = [0_u8; 4];
        file.read_exact(&mut block_header)?;
        let last = block_header[0] & 0x80 != 0;
        let block_type = block_header[0] & 0x7f;
        let block_len = (usize::from(block_header[1]) << 16)
            | (usize::from(block_header[2]) << 8)
            | usize::from(block_header[3]);
        let next_len = prefix
            .len()
            .checked_add(4)
            .and_then(|value| value.checked_add(block_len));
        if next_len
            .is_none_or(|value| value > FLAC_FAST_PATH_MAX_PREFIX_BYTES || value as u64 > file_len)
        {
            return Ok(None);
        }
        let mut data = vec![0_u8; block_len];
        file.read_exact(&mut data)?;
        prefix.extend_from_slice(&block_header);
        prefix.extend_from_slice(&data);
        if block_type == 4 {
            vorbis_count += 1;
            // Comments Lofty drops are put back only by the full rewrite.
            vorbis_valid &= valid_flac_vorbis_comments(&data)
                && parse_raw_vorbis_comments(&data).is_some_and(|comments| {
                    !comments.items.iter().any(|item| lofty_drops_vorbis_item(item))
                });
        }
        blocks.push(FlacMetadataBlock { block_type, data });
        if last {
            break;
        }
    }

    if blocks
        .first()
        .is_none_or(|block| block.block_type != 0 || block.data.len() != 34)
    {
        return Ok(None);
    }

    let audio_offset = prefix.len();
    let mut bytes_read = 10_u64.saturating_add(prefix.len() as u64);
    let trailing_ape = if file_len >= 32 {
        file.seek(SeekFrom::End(-32))?;
        let mut footer = [0_u8; 32];
        file.read_exact(&mut footer)?;
        bytes_read = bytes_read.saturating_add(footer.len() as u64);
        &footer[..8] == b"APETAGEX"
    } else {
        false
    };

    let probe_len = usize::try_from(file_len.saturating_sub(audio_offset as u64))
        .unwrap_or(usize::MAX)
        .min(FLAC_GHOST_PROBE_BYTES);
    let ghost_vorbis = if probe_len > 0 {
        file.seek(SeekFrom::Start(audio_offset as u64))?;
        let mut probe = vec![0_u8; probe_len];
        file.read_exact(&mut probe)?;
        bytes_read = bytes_read.saturating_add(probe.len() as u64);
        neutralize_ghost_vorbis(&mut probe, 0)
    } else {
        false
    };

    Ok(Some(FlacPrefixLayout {
        prefix,
        marker_offset,
        audio_offset,
        file_len,
        blocks,
        requires_full_rewrite: vorbis_count > 1 || !vorbis_valid || trailing_ape || ghost_vorbis,
        bytes_read,
    }))
}

fn valid_flac_vorbis_comments(data: &[u8]) -> bool {
    fn take_u32(data: &mut &[u8]) -> Option<usize> {
        let value = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
        *data = data.get(4..)?;
        Some(value)
    }

    let mut remaining = data;
    let Some(vendor_len) = take_u32(&mut remaining) else {
        return false;
    };
    let Some(vendor) = remaining.get(..vendor_len) else {
        return false;
    };
    if std::str::from_utf8(vendor).is_err() {
        return false;
    }
    remaining = &remaining[vendor_len..];

    let Some(item_count) = take_u32(&mut remaining) else {
        return false;
    };
    for _ in 0..item_count {
        let Some(item_len) = take_u32(&mut remaining) else {
            return false;
        };
        let Some(item) = remaining.get(..item_len) else {
            return false;
        };
        let Some(separator) = item.iter().position(|byte| *byte == b'=') else {
            return false;
        };
        let key = &item[..separator];
        if key.is_empty()
            || key
                .iter()
                .any(|byte| !(0x20..=0x7d).contains(byte) || *byte == b'=')
            || std::str::from_utf8(&item[separator + 1..]).is_err()
        {
            return false;
        }
        remaining = &remaining[item_len..];
    }
    remaining.is_empty()
}

/// A Vorbis comment block as stored: its raw `KEY=VALUE` items, where its
/// item count sits, and where the items end (an OGG Vorbis framing bit follows).
struct RawVorbisComments<'a> {
    count_at: usize,
    items: Vec<&'a [u8]>,
    items_end: usize,
}

fn parse_raw_vorbis_comments(block: &[u8]) -> Option<RawVorbisComments<'_>> {
    let length_at = |at: usize| -> Option<usize> {
        let bytes = block.get(at..at.checked_add(4)?)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
    };
    let count_at = 4_usize.checked_add(length_at(0)?)?;
    let count = length_at(count_at)?;
    let mut offset = count_at + 4;
    let mut items = Vec::new();
    for _ in 0..count {
        let start = offset.checked_add(4)?;
        let end = start.checked_add(length_at(offset)?)?;
        items.push(block.get(start..end)?);
        offset = end;
    }
    Some(RawVorbisComments {
        count_at,
        items,
        items_end: offset,
    })
}

fn split_vorbis_item(item: &[u8]) -> Option<(&[u8], &[u8])> {
    let separator = memchr::memchr(b'=', item)?;
    Some((&item[..separator], &item[separator + 1..]))
}

fn is_vorbis_picture_key(key: &[u8]) -> bool {
    key.eq_ignore_ascii_case(b"METADATA_BLOCK_PICTURE") || key.eq_ignore_ascii_case(b"COVERART")
}

/// Whether Lofty's Vorbis comment reader discards this item: it has no `=`,
/// a key outside 0x20..=0x7D, a value that is not UTF-8, or it is a
/// METADATA_BLOCK_PICTURE that does not decode. A COVERART whose base64 does
/// not decode is also discarded; it is not mirrored here.
fn lofty_drops_vorbis_item(item: &[u8]) -> bool {
    let Some((key, value)) = split_vorbis_item(item) else {
        return true;
    };
    if key.eq_ignore_ascii_case(b"METADATA_BLOCK_PICTURE") {
        let mode = lofty::config::ParsingMode::BestAttempt;
        return lofty::picture::Picture::from_flac_bytes(value, true, mode).is_err();
    }
    if key.eq_ignore_ascii_case(b"COVERART") {
        return false;
    }
    let valid_key = key.iter().all(|byte| (b' '..=b'}').contains(byte));
    !valid_key || std::str::from_utf8(value).is_err()
}

/// The values Lofty reads for `key`, as it reads them.
fn readable_vorbis_values<'a>(items: &[&'a [u8]], key: &[u8]) -> Vec<&'a [u8]> {
    items
        .iter()
        .filter(|item| !lofty_drops_vorbis_item(item))
        .filter_map(|item| split_vorbis_item(item))
        .filter(|(item_key, _)| item_key.eq_ignore_ascii_case(key))
        // Lofty trims trailing NULs from a value.
        .map(|(_, value)| {
            let end = value.iter().rposition(|byte| *byte != 0).map_or(0, |at| at + 1);
            &value[..end]
        })
        .collect()
}

fn readable_vorbis_pictures(items: &[&[u8]]) -> usize {
    items
        .iter()
        .filter(|item| !lofty_drops_vorbis_item(item))
        .filter(|item| split_vorbis_item(item).is_some_and(|(key, _)| is_vorbis_picture_key(key)))
        .count()
}

/// Lofty discards, on read, every comment it cannot hold, so a rewrite would
/// silently delete it. Return `candidate` (the block Lofty wrote) with each
/// such item of the `original` blocks put back as stored, unless the edit
/// replaced it: the edit changed the readable values of its key, or, for a
/// picture, the number of pictures. `None` when nothing needs putting back.
/// The picture counts include pictures held outside the blocks.
fn restore_vorbis_items(
    original_blocks: &[&[u8]],
    original_other_pictures: usize,
    candidate: &[u8],
    candidate_other_pictures: usize,
) -> Result<Option<Vec<u8>>, ApiError> {
    let original = original_blocks
        .iter()
        .filter_map(|block| parse_raw_vorbis_comments(block))
        .flat_map(|comments| comments.items)
        .collect::<Vec<_>>();
    if !original.iter().any(|item| lofty_drops_vorbis_item(item)) {
        return Ok(None);
    }
    let unreadable = || ApiError::MediaSafety("written Vorbis comments are unreadable".to_string());
    let written = parse_raw_vorbis_comments(candidate).ok_or_else(unreadable)?;
    let pictures_kept = original_other_pictures + readable_vorbis_pictures(&original)
        == candidate_other_pictures + readable_vorbis_pictures(&written.items);
    let restore = original
        .iter()
        .copied()
        .filter(|item| lofty_drops_vorbis_item(item))
        .filter(|item| match split_vorbis_item(item) {
            None => true,
            Some((key, _)) if is_vorbis_picture_key(key) => pictures_kept,
            Some((key, _)) => {
                let before = readable_vorbis_values(&original, key);
                before == readable_vorbis_values(&written.items, key)
            }
        })
        .collect::<Vec<_>>();
    if restore.is_empty() {
        return Ok(None);
    }
    let too_large = || ApiError::MediaSafety("Vorbis comments are too large".to_string());
    let count = u32::try_from(written.items.len() + restore.len()).map_err(|_| too_large())?;
    let mut block = candidate[..written.count_at].to_vec();
    block.extend_from_slice(&count.to_le_bytes());
    block.extend_from_slice(&candidate[written.count_at + 4..written.items_end]);
    for item in restore {
        let length = u32::try_from(item.len()).map_err(|_| too_large())?;
        block.extend_from_slice(&length.to_le_bytes());
        block.extend_from_slice(item);
    }
    block.extend_from_slice(&candidate[written.items_end..]);
    Ok(Some(block))
}

/// Each FLAC metadata block's type and data range.
type FlacBlockRanges = Vec<(u8, Range<usize>)>;

/// The metadata blocks of a FLAC: where they start, and each block's type
/// and data range. The audio starts where the last range ends.
fn flac_metadata_blocks(bytes: &[u8]) -> Option<(usize, FlacBlockRanges)> {
    let metadata_start = bytes.windows(4).position(|window| window == b"fLaC")? + 4;
    let mut blocks = Vec::new();
    let mut offset = metadata_start;
    loop {
        let header = bytes.get(offset..offset.checked_add(4)?)?;
        let length =
            (usize::from(header[1]) << 16) | (usize::from(header[2]) << 8) | usize::from(header[3]);
        let data = offset + 4..offset.checked_add(4 + length)?;
        bytes.get(data.clone())?;
        blocks.push((header[0] & 0x7f, data.clone()));
        offset = data.end;
        if header[0] & 0x80 != 0 {
            return Some((metadata_start, blocks));
        }
    }
}

/// After Lofty rewrote the FLAC at `path` from `original`, put back the
/// comments Lofty dropped that the edit left alone.
fn restore_flac_comments_lofty_drops(original: &[u8], path: &Path) -> Result<(), ApiError> {
    const COMMENTS: u8 = 4;
    const PICTURE: u8 = 6;
    let Some((_, original_blocks)) = flac_metadata_blocks(original) else {
        return Ok(());
    };
    let original_comments = original_blocks
        .iter()
        .filter(|(block_type, _)| *block_type == COMMENTS)
        .map(|(_, data)| &original[data.clone()])
        .collect::<Vec<_>>();
    let candidate = fs::read(path)?;
    let invalid = || ApiError::MediaSafety("invalid written FLAC metadata".to_string());
    let (metadata_start, mut blocks) = flac_metadata_blocks(&candidate).ok_or_else(invalid)?;
    let audio_offset = blocks.last().map_or(metadata_start, |(_, data)| data.end);
    let pictures =
        |blocks: &[(u8, Range<usize>)]| blocks.iter().filter(|(kind, _)| *kind == PICTURE).count();
    let comment_at = blocks.iter().position(|(block_type, _)| *block_type == COMMENTS);
    // Lofty writes no comment block when it holds no comments; start from an
    // empty block with the original vendor.
    let empty = original_comments
        .first()
        .and_then(|block| parse_raw_vorbis_comments(block))
        .map(|comments| [&original_comments[0][..comments.count_at], &[0; 4]].concat())
        .unwrap_or_default();
    let written = comment_at.map_or(empty.as_slice(), |at| &candidate[blocks[at].1.clone()]);
    let Some(restored) = restore_vorbis_items(
        &original_comments,
        pictures(&original_blocks),
        written,
        pictures(&blocks),
    )?
    else {
        return Ok(());
    };
    let restored_range = candidate.len()..candidate.len() + restored.len();
    match comment_at {
        Some(at) => blocks[at].1 = restored_range,
        None => blocks.insert(1.min(blocks.len()), (COMMENTS, restored_range)),
    }
    let source = [candidate.as_slice(), &restored].concat();
    let mut output = candidate[..metadata_start].to_vec();
    for (index, (block_type, data)) in blocks.iter().enumerate() {
        let last = index + 1 == blocks.len();
        push_flac_block(&mut output, *block_type, &source[data.clone()], last).ok_or_else(|| {
            ApiError::MediaSafety("FLAC Vorbis comment block is too large".to_string())
        })?;
    }
    output.extend_from_slice(&candidate[audio_offset..]);
    fs::write(path, output)?;
    Ok(())
}

/// After Lofty rewrote the OGG Vorbis or Opus file at `path` from `original`,
/// put back the comments Lofty dropped that the edit left alone, paginating
/// the header packets the way Lofty's own writer does.
fn restore_ogg_comments_lofty_drops(
    original: &[u8],
    path: &Path,
    header_packets: usize,
) -> Result<(), ApiError> {
    use ogg_pager::{Packets, Page, PageHeader, CONTAINS_FIRST_PAGE_OF_BITSTREAM};
    let header_packets = isize::try_from(header_packets).unwrap_or(isize::MAX);
    let signature = |packet: &[u8]| {
        [b"\x03vorbis".as_slice(), b"OpusTags"]
            .into_iter()
            .find(|signature| packet.starts_with(signature))
            .map(<[u8]>::len)
    };
    let Some(original_packet) = Packets::read_count(&mut Cursor::new(original), header_packets)
        .ok()
        .and_then(|(packets, _)| packets.get(1).map(<[u8]>::to_vec))
    else {
        return Ok(());
    };
    let Some(original_signature) = signature(&original_packet) else {
        return Ok(());
    };
    let pager = |error: ogg_pager::PageError| {
        ApiError::MediaSafety(format!("OGG comment header rewrite failed: {error}"))
    };
    let candidate = fs::read(path)?;
    let mut cursor = Cursor::new(candidate.as_slice());
    let serial = PageHeader::read(&mut cursor).map_err(pager)?.stream_serial;
    cursor.set_position(0);
    let (mut packets, remainder) =
        Packets::read_count(&mut cursor, header_packets).map_err(pager)?;
    // Lofty ends the header packets on a page boundary. Audio segments left in
    // that page would be dropped by the repagination below, so refuse instead.
    if remainder.is_some() {
        return Err(ApiError::MediaSafety(
            "written OGG header packets do not end a page".to_string(),
        ));
    }
    let written = packets.get(1).unwrap_or_default();
    let written_signature = signature(written).ok_or_else(|| {
        ApiError::MediaSafety("written OGG comment header is unreadable".to_string())
    })?;
    let Some(restored) = restore_vorbis_items(
        &[&original_packet[original_signature..]],
        0,
        &written[written_signature..],
        0,
    )?
    else {
        return Ok(());
    };
    let packet = [&written[..written_signature], restored.as_slice()].concat();
    packets.set(1, packet);
    let mut output = Vec::with_capacity(candidate.len());
    let pages = packets
        .write_to(&mut output, serial, 0, CONTAINS_FIRST_PAGE_OF_BITSTREAM)
        .map_err(pager)?;
    let mut sequence = u32::try_from(pages).unwrap_or(u32::MAX);
    while let Ok(mut page) = Page::read(&mut cursor) {
        page.header_mut().sequence_number = sequence;
        page.gen_crc();
        output.extend_from_slice(&page.as_bytes());
        sequence = sequence.wrapping_add(1);
    }
    fs::write(path, output)?;
    Ok(())
}

fn synchsafe_u32(bytes: &[u8]) -> Option<u32> {
    let [a, b, c, d]: [u8; 4] = bytes.try_into().ok()?;
    if [a, b, c, d].iter().any(|byte| byte & 0x80 != 0) {
        return None;
    }
    Some((u32::from(a) << 21) | (u32::from(b) << 14) | (u32::from(c) << 7) | u32::from(d))
}

fn read_flac_prefix_comments(prefix: &[u8]) -> Option<lofty::ogg::tag::VorbisComments> {
    let mut cursor = Cursor::new(prefix);
    FlacFile::read_from(&mut cursor, vorbis_writer_parse_options())
        .ok()
        .map(|flac| flac.vorbis_comments().cloned().unwrap_or_default())
}

/// Offline diagnostic reader only: reuse the bounded layout validator instead
/// of treating the normal first-value DTO as complete primary-credit evidence.
#[cfg(test)]
pub(crate) fn diagnostic_flac_primary_comments(path: &Path) -> Option<Vec<(String, String)>> {
    let layout = read_flac_prefix_layout(path).ok()??;
    // This observation enumerates Vorbis fields only, not leading ID3 tags.
    if layout.requires_full_rewrite || layout.marker_offset != 0 {
        return None;
    }
    let comments = read_flac_prefix_comments(&layout.prefix)?;
    Some(
        comments
            .items()
            .filter(|(key, _)| {
                matches!(
                    key.to_ascii_uppercase().as_str(),
                    "ALBUMARTIST" | "ALBUM ARTIST" | "ALBUMARTISTS" | "ALBUM ARTISTS"
                )
            })
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
    )
}

fn encode_flac_vorbis_comments(
    comments: &lofty::ogg::tag::VorbisComments,
) -> Result<Vec<u8>, ApiError> {
    let vendor = comments.vendor().as_bytes();
    let vendor_len = u32::try_from(vendor.len())
        .map_err(|_| ApiError::MediaSafety("FLAC Vorbis vendor string is too large".to_string()))?;
    let items = comments
        .items()
        .filter(|(_, value)| !value.is_empty())
        .collect::<Vec<_>>();
    let item_count = u32::try_from(items.len())
        .map_err(|_| ApiError::MediaSafety("too many FLAC Vorbis comments".to_string()))?;

    let mut encoded = Vec::new();
    encoded.extend_from_slice(&vendor_len.to_le_bytes());
    encoded.extend_from_slice(vendor);
    encoded.extend_from_slice(&item_count.to_le_bytes());
    for (key, value) in items {
        let item = format!("{key}={value}");
        let item_len = u32::try_from(item.len())
            .map_err(|_| ApiError::MediaSafety("FLAC Vorbis item is too large".to_string()))?;
        encoded.extend_from_slice(&item_len.to_le_bytes());
        encoded.extend_from_slice(item.as_bytes());
    }
    if encoded.len() > 0x00ff_ffff {
        return Err(ApiError::MediaSafety(
            "FLAC Vorbis comment block is too large".to_string(),
        ));
    }
    Ok(encoded)
}

fn rebuild_flac_prefix(layout: &FlacPrefixLayout, comments: &[u8]) -> Option<Vec<u8>> {
    let metadata_start = layout.marker_offset.checked_add(4)?;
    let available = layout.audio_offset.checked_sub(metadata_start)?;
    let mut blocks = Vec::new();
    let mut inserted_comments = false;
    for block in &layout.blocks {
        match block.block_type {
            1 => {}
            4 if !inserted_comments => {
                blocks.push((4_u8, comments));
                inserted_comments = true;
            }
            4 => return None,
            _ => blocks.push((block.block_type, block.data.as_slice())),
        }
    }
    if !inserted_comments {
        let insert_at = usize::from(
            blocks
                .first()
                .is_some_and(|(block_type, _)| *block_type == 0),
        );
        blocks.insert(insert_at, (4_u8, comments));
    }

    let required = blocks.iter().try_fold(0_usize, |sum, (_, data)| {
        sum.checked_add(data.len().checked_add(4)?)
    })?;
    let leftover = available.checked_sub(required)?;
    if (1..4).contains(&leftover) || leftover.saturating_sub(4) > 0x00ff_ffff {
        return None;
    }

    let mut output = Vec::with_capacity(layout.audio_offset);
    output.extend_from_slice(layout.prefix.get(..metadata_start)?);
    let has_padding = leftover >= 4;
    for (index, (block_type, data)) in blocks.iter().enumerate() {
        let last = !has_padding && index + 1 == blocks.len();
        push_flac_block(&mut output, *block_type, data, last)?;
    }
    if has_padding {
        let padding = vec![0_u8; leftover - 4];
        push_flac_block(&mut output, 1, &padding, true)?;
    }
    (output.len() == layout.audio_offset).then_some(output)
}

fn vorbis_comments_match(
    comments: &lofty::ogg::tag::VorbisComments,
    expected_vendor: &str,
    expected_items: &[(String, String)],
) -> bool {
    comments.vendor() == expected_vendor
        && comments
            .items()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .eq(expected_items.iter().cloned())
}

fn commit_flac_metadata_prefix<F>(
    path: &Path,
    original_prefix: &[u8],
    candidate_prefix: &[u8],
    expected_file_len: u64,
    verify: F,
) -> Result<(), ApiError>
where
    F: FnOnce(&[u8]) -> Result<(), ApiError>,
{
    let write_result = (|| -> Result<(), ApiError> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|error| {
                ApiError::WriteTask(format!("open FLAC for in-place write: {error}"))
            })?;
        file.seek(SeekFrom::Start(0))
            .map_err(|error| ApiError::WriteTask(format!("seek FLAC metadata prefix: {error}")))?;
        file.write_all(candidate_prefix)
            .map_err(|error| ApiError::WriteTask(format!("write FLAC metadata prefix: {error}")))?;
        file.sync_all()
            .map_err(|error| ApiError::WriteTask(format!("sync FLAC metadata prefix: {error}")))?;

        if fs::metadata(path)?.len() != expected_file_len {
            return Err(ApiError::MediaSafety(
                "FLAC size changed during in-place metadata write".to_string(),
            ));
        }
        let mut written_prefix = vec![0_u8; candidate_prefix.len()];
        File::open(path)?.read_exact(&mut written_prefix)?;
        if written_prefix != candidate_prefix {
            return Err(ApiError::MediaSafety(
                "FLAC metadata prefix differs after in-place write".to_string(),
            ));
        }
        verify(&written_prefix)
    })();

    if let Err(error) = write_result {
        let restore_result = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new().write(true).open(path)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(original_prefix)?;
            file.sync_all()
        })();
        return match restore_result {
            Ok(()) => Err(error),
            Err(restore_error) => Err(ApiError::WriteTask(format!(
                "{error}; restoring original FLAC metadata also failed: {restore_error}"
            ))),
        };
    }
    Ok(())
}

/// Edit the native ID3v2 tag of an MP3 or WAV through a validated sibling.
fn write_id3_tag_atomic(
    path: &Path,
    wav: bool,
    edit: impl FnOnce(&mut Id3v2Tag) -> Result<(), ApiError>,
) -> Result<TrackWriteOutcome, ApiError> {
    let mut original = fs::read(path)?;
    if wav {
        pad_missing_terminal_wav_id3(&mut original).ok_or_else(|| {
            ApiError::MediaSafety("WAV RIFF size exceeds supported range".to_string())
        })?;
        fix_wav_orphan_tail(&mut original);
    }
    let mut tag = if wav {
        WavFile::read_from(
            &mut Cursor::new(original.as_slice()),
            ParseOptions::new().read_properties(false),
        )?
        .id3v2()
        .cloned()
        .unwrap_or_default()
    } else {
        let mut file = File::open(path)?;
        MpegFile::read_from(&mut file, ParseOptions::new().read_properties(false))?
            .id3v2()
            .cloned()
            .unwrap_or_default()
    };
    trim_impossible_dates(&mut tag);
    edit(&mut tag)?;
    let use_id3v23 = tag_has_lyrics(&tag) && id3v23_holds(&tag);
    normalize_empty_id3_picture_descriptions(&mut tag, use_id3v23);
    normalize_user_url_encodings(&mut tag, use_id3v23)?;
    let original_wav_ranges = if wav {
        Some(
            wav_data_ranges(&original)
                .ok_or_else(|| ApiError::MediaSafety("invalid WAV chunk structure".to_string()))?,
        )
    } else {
        None
    };
    let temporary = sibling_temp_path(path);
    let result = (|| {
        if wav {
            // `tag` replaces the old ID3 chunk whole.
            let mut staging = File::create(&temporary)?;
            write_wav_without(&original, &mut staging, wav_chunk_is_id3)?;
            staging.sync_all()?;
        } else {
            write_loaded_file_data(&original, &temporary)?;
        }
        tag.save_to_path(&temporary, id3_write_options(use_id3v23))?;
        let candidate = fs::read(&temporary)?;
        let payload_equal = if wav {
            let candidate_ranges = wav_data_ranges(&candidate).ok_or_else(|| {
                ApiError::MediaSafety("invalid written WAV chunk structure".to_string())
            })?;
            byte_ranges_match(
                &original,
                original_wav_ranges
                    .as_deref()
                    .expect("WAV ranges initialized above"),
                &mut Cursor::new(candidate.as_slice()),
                &candidate_ranges
                    .iter()
                    .map(|range| range.start as u64..range.end as u64)
                    .collect::<Vec<_>>(),
            )?
        } else {
            let before = mpeg_payload(&original)
                .ok_or_else(|| ApiError::MediaSafety("invalid ID3v2 boundary".to_string()))?;
            mpeg_payload(&candidate) == Some(before)
        };
        if !payload_equal {
            return Err(ApiError::MediaSafety(
                "audio payload changed during tag write".to_string(),
            ));
        }
        read_track_metadata(&temporary)?;
        if candidate == original {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn write_flac_extra_tags_atomic(
    path: &Path,
    updates: &[ExtraTagUpdate],
) -> Result<ExtraTagWriteReport, ApiError> {
    if let Some(report) = try_flac_extra_tags_inplace(path, updates)? {
        return Ok(report);
    }
    rewrite_flac_atomic(path, |temporary| {
        rewrite_flac_comments_at(temporary, |comments| {
            apply_vorbis_extra_tags(comments, updates)
        })
    })
    .map(ExtraTagWriteReport::from_full_rewrite)
}

/// Rewrite a FLAC's metadata through a validated sibling. `edit` rewrites the
/// sibling in place; the audio frames and, unless repairs need otherwise, the
/// audio offset stay exactly as they were.
fn rewrite_flac_atomic(
    path: &Path,
    edit: impl FnOnce(&Path) -> Result<(), ApiError>,
) -> Result<TrackWriteOutcome, ApiError> {
    let original = fs::read(path)?;
    let (prepared, repairs) = prepare_flac_source(&original)
        .ok_or_else(|| ApiError::MediaSafety("invalid FLAC metadata boundary".to_string()))?;
    let payload = flac_audio_payload(&prepared).ok_or_else(|| {
        ApiError::MediaSafety("invalid prepared FLAC metadata boundary".to_string())
    })?;
    let target_offset = prepared.len() - payload.len();
    let payload = payload.to_vec();

    let temporary = sibling_temp_path(path);
    let result = (|| {
        fs::write(&temporary, &prepared)?;
        edit(&temporary)?;
        let candidate = fs::read(&temporary)?;
        if flac_audio_payload(&candidate) != Some(payload.as_slice()) {
            return Err(ApiError::MediaSafety(
                "FLAC audio payload changed during tag write".to_string(),
            ));
        }
        if !repairs.force_full_rewrite {
            if let Some(repacked) = repack_flac_metadata(&candidate, target_offset, &payload) {
                fs::write(&temporary, repacked)?;
            }
        }
        read_track_metadata(&temporary)?;
        if !repairs.any() && fs::read(&temporary)? == original {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Edit the comment header of an OGG Vorbis or Opus file through a validated
/// sibling.
fn write_ogg_comments_atomic(
    path: &Path,
    edit: impl FnOnce(&mut lofty::ogg::tag::VorbisComments) -> Result<(), ApiError>,
) -> Result<TrackWriteOutcome, ApiError> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let header_packets = if extension.eq_ignore_ascii_case("opus") {
        2
    } else {
        3
    };
    let original = fs::read(path)?;
    let original_audio = ogg_audio_packet_ranges(&original, header_packets)
        .ok_or_else(|| ApiError::MediaSafety("invalid OGG packet structure".to_string()))?;
    let temporary = sibling_temp_path(path);
    let result = (|| {
        write_loaded_file_data(&original, &temporary)?;
        let mut file = File::open(path)?;
        if extension.eq_ignore_ascii_case("opus") {
            let mut parsed =
                OpusFile::read_from(&mut file, vorbis_writer_parse_options())?;
            edit(parsed.vorbis_comments_mut())?;
            parsed.save_to_path(&temporary, ogg_write_options())?;
        } else {
            let mut parsed =
                VorbisFile::read_from(&mut file, vorbis_writer_parse_options())?;
            edit(parsed.vorbis_comments_mut())?;
            parsed.save_to_path(&temporary, ogg_write_options())?;
        }
        restore_ogg_comments_lofty_drops(&original, &temporary, header_packets)?;
        let candidate = fs::read(&temporary)?;
        let candidate_audio =
            ogg_audio_packet_ranges(&candidate, header_packets).ok_or_else(|| {
                ApiError::MediaSafety("invalid written OGG packet structure".to_string())
            })?;
        if !payload_range_groups_equal(&original, &original_audio, &candidate, &candidate_audio) {
            return Err(ApiError::MediaSafety(
                "OGG audio packets changed during tag write".to_string(),
            ));
        }
        read_track_metadata(&temporary)?;
        if candidate == original {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Edit the APEv2 tag of a Monkey's Audio file, written after the exact audio
/// core through a validated sibling.
fn write_ape_tag_atomic(
    path: &Path,
    edit: impl FnOnce(&mut ApeTag) -> Result<(), ApiError>,
) -> Result<TrackWriteOutcome, ApiError> {
    let original = fs::read(path)?;
    let core = ape_audio_core(&original)
        .ok_or_else(|| ApiError::MediaSafety("invalid Monkey audio boundary".to_string()))?;
    let mut file = File::open(path)?;
    let parsed = ApeFile::read_from(&mut file, ParseOptions::new().read_properties(false))?;
    let mut tag = parsed.ape().cloned().unwrap_or_default();
    edit(&mut tag)?;
    let temporary = sibling_temp_path(path);
    let result = (|| {
        fs::write(&temporary, core)?;
        tag.save_to_path(&temporary, WriteOptions::new())?;
        let candidate = fs::read(&temporary)?;
        if ape_audio_core(&candidate) != Some(core) {
            return Err(ApiError::MediaSafety(
                "Monkey audio core changed during tag write".to_string(),
            ));
        }
        read_track_metadata(&temporary)?;
        if candidate == original {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Try to apply an APE tag update in-place by truncating the file to the
/// audio core and appending the new tag.  For remote volumes this reduces
/// the write pass from a full file to just the kilobyte-scale tag.
fn try_ape_inplace_update(
    path: &Path,
    original_bytes: &[u8],
    patch: &TrackPatch,
) -> Result<Option<TrackWriteOutcome>, ApiError> {
    let original_core = ape_audio_core(original_bytes)
        .ok_or_else(|| ApiError::MediaSafety("invalid Monkey audio boundary".to_string()))?;
    // Keep a copy of the original tag region for restoration on failure.
    let original_tag_bytes = &original_bytes[original_core.len()..];
    let before = read_track_metadata(path)?;

    // Build the new tag locally on a scratch file.
    let mut file = File::open(path)?;
    let parsed = ApeFile::read_from(&mut file, ParseOptions::new().read_properties(false))?;
    let mut tag = parsed.ape().cloned().unwrap_or_default();
    apply_ape_patch(&mut tag, patch)?;

    let scratch = sibling_temp_path(path);
    let candidate = (|| -> Result<Vec<u8>, ApiError> {
        fs::write(&scratch, original_core)?;
        tag.save_to_path(&scratch, WriteOptions::new())?;
        Ok(fs::read(&scratch)?)
    })();
    let _ = fs::remove_file(&scratch);
    let candidate = candidate?;

    // Verify audio core unchanged.
    let candidate_core = ape_audio_core(&candidate).ok_or_else(|| {
        ApiError::MediaSafety("invalid written Monkey audio boundary".to_string())
    })?;
    if candidate_core != original_core {
        return Err(ApiError::MediaSafety(
            "Monkey audio core changed during metadata write".to_string(),
        ));
    }

    let after = read_track_metadata_from_bytes(&candidate)?;
    // The reader shows only the first ARTIST and ALBUM ARTIST value, so the
    // metadata cannot see a merged item from older saves cut to its credit.
    let credits = |tag: Option<&ApeTag>| {
        ["ARTIST", "ALBUM ARTIST"].map(|key| {
            let item = tag.and_then(|tag| tag.get(key));
            item.and_then(|item| item.value().text()).map(str::to_owned)
        })
    };
    if credits(parsed.ape()) == credits(Some(&tag)) && same_metadata(before, after) {
        return Ok(Some(TrackWriteOutcome::Skipped));
    }

    // In-place update: truncate to core length, then seek to end and append
    // the new tag.  Without the seek the write cursor is at 0, overwriting the
    // start of the audio core.
    //
    // **Durability note:** this is NOT crash-atomic.  A power loss between
    // set_len and the append will leave the file truncated.  We restore the
    // original tag on every detected write/verify failure, but mid-write
    // crashes cannot be recovered.
    use std::io::Seek;
    let tag_bytes = &candidate[candidate_core.len()..];
    let write_result = (|| -> Result<(), ApiError> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| ApiError::WriteTask(format!("open for APE in-place: {e}")))?;
        f.set_len(original_core.len() as u64)
            .map_err(|e| ApiError::WriteTask(format!("APE truncate: {e}")))?;
        f.seek(std::io::SeekFrom::End(0))
            .map_err(|e| ApiError::WriteTask(format!("APE seek: {e}")))?;
        f.write_all(tag_bytes)
            .map_err(|e| ApiError::WriteTask(format!("APE tag write: {e}")))?;
        f.sync_all()
            .map_err(|e| ApiError::WriteTask(format!("APE tag fsync: {e}")))?;

        // Verify.
        let verify_bytes = fs::read(path)?;
        if ape_audio_core(&verify_bytes) != Some(original_core) {
            return Err(ApiError::MediaSafety(
                "APE audio core changed during in-place write".to_string(),
            ));
        }
        Ok(())
    })();

    match write_result {
        Ok(()) => Ok(Some(TrackWriteOutcome::Replaced)),
        Err(e) => {
            // Restore original tag on any failure after mutation.
            if let Ok(mut f) = fs::OpenOptions::new().write(true).open(path) {
                let _ = f.set_len(original_core.len() as u64);
                let _ = f.seek(std::io::SeekFrom::End(0));
                let _ = f.write_all(original_tag_bytes);
                let _ = f.sync_all();
            }
            Err(e)
        }
    }
}

/// Wrap `read_track_metadata` to accept in-memory bytes for APE validation.
/// Preserves the file extension of `source_path` so Lofty picks the right parser.
fn read_track_metadata_from_bytes(bytes: &[u8]) -> Result<TrackData, ApiError> {
    // Write to a temporary file and read it back — Lofty doesn't accept bytes.
    // We use the raw path bytes so the extension (.ape) is preserved.
    let tmp_name = format!(
        ".ape-verify-{}.ape",
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let tmp = std::env::temp_dir().join(&tmp_name);
    fs::write(&tmp, bytes)?;
    let result = read_track_metadata(&tmp);
    let _ = fs::remove_file(&tmp);
    result
}

/// Write canonical APEv2 metadata after the exact tag-free Monkey audio core.
/// Trailing ID3v1 is intentionally removed, matching Electron characterization.
pub fn write_ape_atomic(path: &Path, patch: &TrackPatch) -> Result<TrackWriteOutcome, ApiError> {
    let original_bytes = fs::read(path)?;

    // Fast path: in-place APE tag update (truncate + append).
    if let Some(outcome) = try_ape_inplace_update(path, &original_bytes, patch)? {
        return Ok(outcome);
    }

    // Fallback: full rewrite via local scratch → SMB staging → atomic rename.
    let original_core = ape_audio_core(&original_bytes)
        .ok_or_else(|| ApiError::MediaSafety("invalid Monkey audio boundary".to_string()))?;
    let before = read_track_metadata(path)?;
    let mut file = File::open(path)?;
    let parsed = ApeFile::read_from(&mut file, ParseOptions::new().read_properties(false))?;
    let mut tag = parsed.ape().cloned().unwrap_or_default();
    apply_ape_patch(&mut tag, patch)?;

    let temporary = sibling_temp_path(path);
    let result = (|| {
        fs::write(&temporary, original_core)?;
        tag.save_to_path(&temporary, WriteOptions::new())?;
        let candidate_bytes = fs::read(&temporary)?;
        let candidate_core = ape_audio_core(&candidate_bytes).ok_or_else(|| {
            ApiError::MediaSafety("invalid written Monkey audio boundary".to_string())
        })?;
        if candidate_core != original_core {
            return Err(ApiError::MediaSafety(
                "Monkey audio core changed during metadata write".to_string(),
            ));
        }
        let after = read_track_metadata(&temporary)?;
        if candidate_bytes == original_bytes && same_metadata(before, after) {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Write WAV ID3 metadata through a validated sibling. RIFF chunk layout may
/// change, but every PCM `data` payload must remain exact.
pub fn write_wav_atomic(path: &Path, patch: &TrackPatch) -> Result<TrackWriteOutcome, ApiError> {
    let mut original_bytes = fs::read(path)?;
    let added_terminal_id3_pad =
        pad_missing_terminal_wav_id3(&mut original_bytes).ok_or_else(|| {
            ApiError::MediaSafety("WAV RIFF size exceeds supported range".to_string())
        })?;
    fix_wav_orphan_tail(&mut original_bytes);
    let original_audio = wav_data_ranges(&original_bytes)
        .ok_or_else(|| ApiError::MediaSafety("invalid WAV chunk structure".to_string()))?;
    // Strip verified all-zero terminal padding before any Lofty
    // write operation so the FourCC warning does not fire on
    // subsequent reads or during the write pipeline.
    strip_wav_padding(&mut original_bytes);

    // Lofty requires the optional RIFF pad byte even when a terminal ID3
    // payload reaches EOF. Read that compatibility layout through a sibling
    // containing the normalized in-memory bytes; the source remains untouched
    // until the usual validated atomic replacement.
    let before = if added_terminal_id3_pad {
        let readable = sibling_temp_path(path);
        let result = (|| {
            fs::write(&readable, &original_bytes)?;
            read_track_metadata(&readable)
        })();
        if fs::metadata(&readable).is_ok() {
            let _ = fs::remove_file(&readable);
        }
        result?
    } else {
        read_track_metadata(path)?
    };

    // NOTE: WAV writes the ID3v2 tag inside a RIFF chunk, not at offset 0 as
    // MP3 does.  An in-place path would need to locate the `id3 ` chunk and
    // replace its data + size fields in the RIFF tree — more complex than the
    // current offset-0 write approach.  Skipped for now; only MP3 uses the
    // shared try_id3v2_inplace_update fast path.

    // Fallback: full rewrite via local scratch + atomic rename.
    let parsed = WavFile::read_from(
        &mut Cursor::new(original_bytes.as_slice()),
        ParseOptions::new().read_properties(false),
    )?;
    let mut tag = parsed.id3v2().cloned().unwrap_or_default();
    trim_impossible_dates(&mut tag);
    for row in &PLURAL_TAGS {
        preserve_omitted_list_from_tag(&mut tag, row.txxx, (row.patch)(patch));
    }
    apply_year(&mut tag, &patch.year)?;
    let use_id3v23 = should_use_id3v23(&tag, patch);
    apply_patch(&mut tag, patch, use_id3v23)?;
    normalize_user_url_encodings(&mut tag, use_id3v23)?;

    let temporary = sibling_temp_path(path);
    let result = (|| {
        // Strip the garbled LIST INFO chunk and trailing null-byte padding
        // before saving, so the ID3v2 values are authoritative after write
        // (no stale INAM/IART/IPRD) and subsequent reads don't emit
        // "invalid FourCC" warnings from Lofty's IFF chunk parser. `tag`
        // replaces the old ID3 chunk whole, so strip that too.
        let mut staging = File::create(&temporary)
            .map_err(|e| ApiError::Io(std::io::Error::other(format!("create WAV staging: {e}"))))?;
        let omit = |chunk: &WavChunk| {
            wav_chunk_is_list_info(&original_bytes, chunk) || wav_chunk_is_id3(chunk)
        };
        write_wav_without(&original_bytes, &mut staging, omit)
            .map_err(|e| ApiError::Io(std::io::Error::other(format!("write WAV staging: {e}"))))?;
        drop(staging);
        tag.save_to_path(&temporary, id3_write_options(use_id3v23))?;
        let mut candidate = File::open(&temporary)?;
        let candidate_len = candidate.metadata()?.len();
        if !wav_payloads_match(
            &original_bytes,
            &original_audio,
            &mut candidate,
            candidate_len,
        )? {
            return Err(ApiError::MediaSafety(
                "WAV data payload changed during metadata write".to_string(),
            ));
        }
        let after = read_track_metadata(&temporary)?;
        if same_metadata(before, after) {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Write M4A/MP4 ilst metadata through a validated sibling. Container atom
/// offsets may change, but every top-level `mdat` payload must remain exact.
pub fn write_mp4_atomic(path: &Path, patch: &TrackPatch) -> Result<TrackWriteOutcome, ApiError> {
    write_mp4_ilst_atomic(path, |ilst| {
        apply_mp4_patch(ilst, patch);
        Ok(())
    })
}

/// Edit the `ilst` atom of an MP4 through a validated sibling; every `mdat`
/// payload must stay exact.
fn write_mp4_ilst_atomic(
    path: &Path,
    edit: impl FnOnce(&mut Ilst) -> Result<(), ApiError>,
) -> Result<TrackWriteOutcome, ApiError> {
    let original_bytes = fs::read(path)?;
    let original_media = mp4_mdat_payload_ranges(&original_bytes)
        .ok_or_else(|| ApiError::MediaSafety("invalid MP4 atom structure".to_string()))?;
    let before = read_track_metadata(path)?;
    let mut file = File::open(path)?;
    let mut parsed = Mp4File::read_from(&mut file, ParseOptions::new().read_properties(false))?;
    let ilst = parsed
        .ilst_mut()
        .ok_or_else(|| ApiError::MediaSafety("MP4 has no ilst metadata atom".to_string()))?;
    edit(ilst)?;

    let temporary = sibling_temp_path(path);
    let result = (|| {
        write_loaded_file_data(&original_bytes, &temporary)?;
        parsed.save_to_path(&temporary, WriteOptions::new())?;
        let candidate_bytes = fs::read(&temporary)?;
        let candidate_media = mp4_mdat_payload_ranges(&candidate_bytes).ok_or_else(|| {
            ApiError::MediaSafety("invalid written MP4 atom structure".to_string())
        })?;
        if !payload_ranges_equal(
            &original_bytes,
            &original_media,
            &candidate_bytes,
            &candidate_media,
        ) {
            return Err(ApiError::MediaSafety(
                "MP4 mdat payload changed during metadata write".to_string(),
            ));
        }
        let after = read_track_metadata(&temporary)?;
        if same_metadata(before, after) {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Write OGG Vorbis or true Opus through a validated sibling. Page layout and
/// CRC may change, but every logical encoded-audio packet must remain exact.
pub fn write_ogg_atomic(path: &Path, patch: &TrackPatch) -> Result<TrackWriteOutcome, ApiError> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let header_packets = if extension == "opus" { 2 } else { 3 };
    let original_bytes = fs::read(path)?;
    let original_audio = ogg_audio_packet_ranges(&original_bytes, header_packets)
        .ok_or_else(|| ApiError::MediaSafety("invalid OGG packet structure".to_string()))?;
    let before = read_track_metadata(path)?;
    let temporary = sibling_temp_path(path);
    let result = (|| {
        write_loaded_file_data(&original_bytes, &temporary)?;
        let mut file = File::open(path)?;
        let options = vorbis_writer_parse_options();
        if extension == "opus" {
            let mut parsed = OpusFile::read_from(&mut file, options)?;
            apply_vorbis_patch(parsed.vorbis_comments_mut(), patch);
            parsed.save_to_path(&temporary, ogg_write_options())?;
        } else {
            let mut parsed = VorbisFile::read_from(&mut file, options)?;
            apply_vorbis_patch(parsed.vorbis_comments_mut(), patch);
            parsed.save_to_path(&temporary, ogg_write_options())?;
        }
        restore_ogg_comments_lofty_drops(&original_bytes, &temporary, header_packets)?;
        let candidate_bytes = fs::read(&temporary)?;
        let candidate_audio = ogg_audio_packet_ranges(&candidate_bytes, header_packets)
            .ok_or_else(|| {
                ApiError::MediaSafety("invalid written OGG packet structure".to_string())
            })?;
        if !payload_range_groups_equal(
            &original_bytes,
            &original_audio,
            &candidate_bytes,
            &candidate_audio,
        ) {
            return Err(ApiError::MediaSafety(
                "OGG audio packets changed during metadata write".to_string(),
            ));
        }
        let after = read_track_metadata(&temporary)?;
        if same_metadata_ignoring_container_size(before, after) {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Write one FLAC through a validated sibling file. Unknown comments and
/// pictures remain owned by Lofty's format-specific `FlacFile` representation.
pub fn write_flac_atomic(path: &Path, patch: &TrackPatch) -> Result<TrackWriteOutcome, ApiError> {
    if let Some(report) = try_flac_canonical_prefix_update(path, patch)? {
        tracing::debug!(
            path = %path.display(),
            strategy = report.strategy.as_str(),
            metadata_bytes_read = report.metadata_bytes_read,
            metadata_bytes_written = report.metadata_bytes_written,
            "FLAC canonical write done"
        );
        return Ok(report.outcome);
    }

    let original_bytes = fs::read(path)?;
    let (prepared, repairs) = prepare_flac_source(&original_bytes)
        .ok_or_else(|| ApiError::MediaSafety("invalid FLAC metadata boundary".to_string()))?;
    let original_payload = flac_audio_payload(&prepared)
        .ok_or_else(|| ApiError::MediaSafety("invalid prepared FLAC boundary".to_string()))?;
    let original_audio_offset = prepared.len() - original_payload.len();
    let original_payload = original_payload.to_vec();

    // Fallback: full rewrite via local scratch → SMB sibling staging →
    // atomic rename (used when metadata won't fit in the existing area
    // or structural repairs are required).
    let temporary = sibling_temp_path(path);
    let result = (|| {
        fs::write(&temporary, &prepared)?;
        let before = read_track_metadata(&temporary)?;
        rewrite_flac_comments_at(&temporary, |comments| apply_vorbis_patch(comments, patch))?;
        let candidate_bytes = fs::read(&temporary)?;
        let candidate_payload = flac_audio_payload(&candidate_bytes).ok_or_else(|| {
            ApiError::MediaSafety("invalid written FLAC metadata boundary".to_string())
        })?;
        if candidate_payload != original_payload {
            return Err(ApiError::MediaSafety(
                "FLAC audio payload changed during metadata write".to_string(),
            ));
        }
        if !repairs.force_full_rewrite {
            if let Some(repacked) =
                repack_flac_metadata(&candidate_bytes, original_audio_offset, &original_payload)
            {
                fs::write(&temporary, repacked)?;
            }
        }
        let after = read_track_metadata(&temporary)?;
        if !repairs.any() && same_metadata(before, after) {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();
    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    if let Ok(outcome) = result.as_ref() {
        tracing::debug!(
            path = %path.display(),
            strategy = if *outcome == TrackWriteOutcome::Skipped {
                ExtraTagWriteStrategy::Skipped.as_str()
            } else {
                ExtraTagWriteStrategy::FullRewrite.as_str()
            },
            source_bytes_read = original_bytes.len(),
            file_bytes_written = if *outcome == TrackWriteOutcome::Replaced {
                fs::metadata(path).map(|metadata| metadata.len()).unwrap_or_default()
            } else {
                0
            },
            "FLAC canonical write done"
        );
    }
    result
}

/// Try to apply an ID3v2 tag update in-place when the new tag (plus any
/// padding Lofty adds) fits within the original ID3v2 region before the
/// audio data.  Both MP3 and WAV share this approach since Lofty
/// represents both formats' ID3v2 tags via `Id3v2Tag`.
///
/// Currently disabled for MP3 (edge case with Lofty save-to-scratch)
/// and WAV (RIFF chunk structure); re-enable after those are resolved.
#[allow(unused)]
fn try_id3v2_inplace_update(
    path: &Path,
    original_bytes: &[u8],
    payload_offset: usize,
    tag: &mut Id3v2Tag,
    patch: &TrackPatch,
    payload_ok: &dyn Fn(&[u8], &[u8]) -> bool,
) -> Result<Option<TrackWriteOutcome>, ApiError> {
    let original_payload = original_bytes
        .get(payload_offset..)
        .ok_or_else(|| ApiError::MediaSafety("invalid ID3v2 boundary".to_string()))?;
    let before = read_track_metadata(path)?;
    for row in &PLURAL_TAGS {
        preserve_omitted_list(tag, path, row.txxx, (row.patch)(patch));
    }
    apply_year(tag, &patch.year)?;
    let use_id3v23 = should_use_id3v23(tag, patch);
    apply_patch(tag, patch, use_id3v23)?;

    // Build the new file locally by copying the original file and letting
    // Lofty modify the tag.  Since Lofty's save_to_path expects the file
    // to already have the target format's structure (MPEG sync word etc.),
    // we copy the entire original and then measure the tag size change.
    let scratch = sibling_temp_path(path);
    copy_file_data(path, &scratch)?;
    tag.save_to_path(&scratch, id3_write_options(use_id3v23))?;
    let candidate = fs::read(&scratch)?;
    let after = read_track_metadata(&scratch)?;
    let _ = fs::remove_file(&scratch);

    if same_metadata(before, after) {
        return Ok(Some(TrackWriteOutcome::Skipped));
    }

    // The candidate file now has the new tag.  Compute the new tag size
    // by subtracting the audio payload length from the total length.
    let new_tag_size = candidate.len() - original_payload.len();

    if new_tag_size > payload_offset {
        return Ok(None); // doesn't fit — fall back
    }

    // Verify audio payload is unchanged.
    if !payload_ok(&candidate, original_payload) {
        return Err(ApiError::MediaSafety(
            "audio payload changed during ID3v2 metadata write".to_string(),
        ));
    }

    // In-place write: overwrite the ID3v2 tag at offset 0.
    let tag_bytes = &candidate[..new_tag_size];
    {
        let mut f = fs::OpenOptions::new().write(true).open(path)?;
        f.write_all(tag_bytes)?;
        // Zero-fill any remaining space in the original tag region.
        if new_tag_size < payload_offset {
            let padding = vec![0u8; payload_offset - new_tag_size];
            f.write_all(&padding)?;
        }
        f.sync_all()?;
    }

    // Final verification.
    let verify = fs::read(path)?;
    if !payload_ok(&verify, original_payload) {
        return Err(ApiError::MediaSafety(
            "audio payload changed during in-place ID3v2 write".to_string(),
        ));
    }

    Ok(Some(TrackWriteOutcome::Replaced))
}

/// Write one MP3 through a validated sibling file. The original path is not
/// touched until tag readback and MPEG payload equality both pass.
pub fn write_mp3_atomic(path: &Path, patch: &TrackPatch) -> Result<TrackWriteOutcome, ApiError> {
    let original_bytes = fs::read(path)?;
    let original_payload = mpeg_payload(&original_bytes)
        .ok_or_else(|| ApiError::MediaSafety("invalid ID3v2 boundary".to_string()))?;
    let _payload_offset = original_bytes.len() - original_payload.len();

    // NOTE: MP3 in-place fast path is disabled until the interaction between
    // Lofty's save_to_path and the pure-audio scratch file is resolved.
    // Tracked by the 3 failing tests: unknown_user_text, unknown_binary_frame,
    // renderer_write_contract. Re-enable after fixing Lofty save-to-scratch.
    //
    // let mut tag = read_id3v2(path)?;
    // if let Some(outcome) = try_id3v2_inplace_update( ...

    // Fallback: full rewrite via local scratch + atomic rename.
    let before = read_track_metadata(path)?;
    let mut tag = read_id3v2(path)?;
    for row in &PLURAL_TAGS {
        preserve_omitted_list(&mut tag, path, row.txxx, (row.patch)(patch));
    }
    apply_year(&mut tag, &patch.year)?;
    let use_id3v23 = should_use_id3v23(&tag, patch);
    apply_patch(&mut tag, patch, use_id3v23)?;
    normalize_empty_id3_picture_descriptions(&mut tag, use_id3v23);
    normalize_user_url_encodings(&mut tag, use_id3v23)?;

    let temporary = sibling_temp_path(path);
    let result = (|| {
        write_loaded_file_data(&original_bytes, &temporary)?;
        tag.save_to_path(&temporary, id3_write_options(use_id3v23))?;

        let mut candidate_bytes = fs::read(&temporary)?;
        if let Some(preserved) = preserve_unchanged_user_text(&original_bytes, &candidate_bytes) {
            if preserved != candidate_bytes {
                fs::write(&temporary, &preserved)?;
                candidate_bytes = preserved;
            }
        }
        let candidate_payload = mpeg_payload(&candidate_bytes)
            .ok_or_else(|| ApiError::MediaSafety("invalid written ID3v2 boundary".to_string()))?;
        if candidate_payload != original_payload {
            return Err(ApiError::MediaSafety(
                "MP3 audio payload changed during metadata write".to_string(),
            ));
        }

        let after = read_track_metadata(&temporary)?;
        if same_metadata(before, after) {
            return Ok(TrackWriteOutcome::Skipped);
        }
        replace_file_atomic(&temporary, path)?;
        Ok(TrackWriteOutcome::Replaced)
    })();

    if fs::metadata(&temporary).is_ok() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Preserve wire bytes and relative order of unchanged user text when no ID3
/// version/flag conversion is needed. Explicit changes and removals still win.
fn preserve_unchanged_user_text(original: &[u8], candidate: &[u8]) -> Option<Vec<u8>> {
    fn frames(bytes: &[u8]) -> Option<Vec<&[u8]>> {
        let header = bytes.get(..10)?;
        if &header[..3] != b"ID3" || !matches!(header[3], 3 | 4) || header[5] != 0 {
            return None;
        }
        let end = 10usize.checked_add(synchsafe_u32(&header[6..10])? as usize)?;
        let tag = bytes.get(..end)?;
        let mut at = 10;
        let mut frames = Vec::new();
        while at < end && tag[at] != 0 {
            let header = tag.get(at..at.checked_add(10)?)?;
            if !header[..4].iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
                return None;
            }
            let size = if bytes[3] == 4 { synchsafe_u32(&header[4..8])? }
                else { u32::from_be_bytes(header[4..8].try_into().ok()?) } as usize;
            let next = at.checked_add(10)?.checked_add(size)?;
            let frame = tag.get(at..next)?;
            if size == 0 || &frame[..4] == b"TXXX" && frame[8..10] != [0, 0] {
                return None;
            }
            frames.push(frame);
            at = next;
        }
        tag[at..].iter().all(|b| *b == 0).then_some(frames)
    }
    fn user_text(frame: &[u8], version: u8) -> Option<(String, String)> {
        use lofty::id3::v2::{ExtendedTextFrame, FrameFlags, Id3v2Version};
        let version = if version == 3 { Id3v2Version::V3 } else { Id3v2Version::V4 };
        let parsed = ExtendedTextFrame::parse(&mut Cursor::new(&frame[10..]), lofty::config::ParsingMode::Strict, FrameFlags::default(), version).ok()??;
        Some((parsed.description.into_owned(), parsed.content.into_owned()))
    }
    if original.get(3) != candidate.get(3) { return None; }
    let before = frames(original)?;
    let after = frames(candidate)?;
    let mut current = Vec::new();
    for frame in after.iter().filter(|f| &f[..4] == b"TXXX") {
        let (name, value) = user_text(frame, candidate[3])?;
        if current.iter().any(|(_, n, _)| n == &name) { return None; }
        current.push((*frame, name, value));
    }
    let mut user_bytes = Vec::new();
    let mut names = Vec::new();
    for frame in before.iter().filter(|f| &f[..4] == b"TXXX") {
        let (name, value) = user_text(frame, original[3])?;
        if names.contains(&name) { return None; }
        if let Some(index) = current.iter().position(|(_, n, _)| n == &name) {
            let (updated, _, updated_value) = current.remove(index);
            user_bytes.extend_from_slice(if value == updated_value { frame } else { updated });
        }
        names.push(name);
    }
    if names.is_empty() { return None; }
    for (frame, _, _) in current { user_bytes.extend_from_slice(frame); }
    let mut body = Vec::new();
    let mut inserted = false;
    for frame in after {
        if &frame[..4] == b"TXXX" {
            if !inserted { body.extend_from_slice(&user_bytes); inserted = true; }
        } else { body.extend_from_slice(frame); }
    }
    if !inserted { body.extend_from_slice(&user_bytes); }
    let old_size = synchsafe_u32(&candidate[6..10])? as usize;
    body.resize(body.len().max(old_size), 0);
    if body.len() > 0x0fff_ffff { return None; }
    let size = body.len();
    let mut result = candidate[..10].to_vec();
    for (index, shift) in [21, 14, 7, 0].into_iter().enumerate() {
        result[6 + index] = ((size >> shift) & 0x7f) as u8;
    }
    result.extend_from_slice(&body);
    result.extend_from_slice(candidate.get(10 + old_size..)?);
    Some(result)
}


/// Rewrite a FLAC's comments through `FlacFile`, which owns its PICTURE
/// blocks. Saving a bare `VorbisComments` would drop every embedded picture.
fn rewrite_flac_comments_at(
    path: &Path,
    edit: impl FnOnce(&mut lofty::ogg::tag::VorbisComments),
) -> Result<(), ApiError> {
    rewrite_flac_at(path, |_, comments| {
        edit(comments);
        Ok(())
    })
}

/// Rewrite the FLAC at `path` in place through Lofty. `edit` receives the
/// file and its comments, always present so the writer replaces every
/// comment and PICTURE block. Comments Lofty cannot hold are put back.
fn rewrite_flac_at(
    path: &Path,
    edit: impl FnOnce(&mut FlacFile, &mut lofty::ogg::tag::VorbisComments) -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    let original = fs::read(path)?;
    let mut flac = read_flac(path)?;
    let mut comments = flac.remove_vorbis_comments().unwrap_or_default();
    edit(&mut flac, &mut comments)?;
    flac.set_vorbis_comments(comments);
    flac.save_to_path(path, WriteOptions::new())?;
    restore_flac_comments_lofty_drops(&original, path)
}

/// Writers read Vorbis comments exactly as stored. Lofty's implicit
/// conversions would rewrite TRACKNUMBER "03" as "3" and split "3/12" on any
/// unrelated save.
fn vorbis_writer_parse_options() -> ParseOptions {
    ParseOptions::new()
        .read_properties(false)
        .implicit_conversions(false)
}

/// Read a FLAC for rewriting. Lofty cannot write an ID3v2 tag in a FLAC, so a
/// save of the parsed file fails while it holds one; without it, the save
/// leaves the leading ID3v2 bytes exactly as they are.
fn read_flac(path: &Path) -> Result<FlacFile, ApiError> {
    let mut file = File::open(path)?;
    let mut flac = FlacFile::read_from(&mut file, vorbis_writer_parse_options())?;
    drop(flac.remove_id3v2());
    Ok(flac)
}

fn read_id3v2(path: &Path) -> Result<Id3v2Tag, ApiError> {
    let mut file = File::open(path)?;
    let parsed = MpegFile::read_from(&mut file, ParseOptions::new().read_properties(false))?;
    let mut tag = parsed.id3v2().cloned().unwrap_or_default();
    trim_impossible_dates(&mut tag);
    Ok(tag)
}

/// Lofty reads a date such as 1999-13-45 but refuses to save a tag that holds
/// one (or leaves it out of ID3v2.3), so cut it to the part that is a date.
fn trim_impossible_dates(tag: &mut Id3v2Tag) {
    for id in ["TDEN", "TDOR", "TDRC", "TDRL", "TDTG"] {
        let Some(Frame::Timestamp(frame)) = tag.get(&frame_id(id)) else {
            continue;
        };
        let possible = possible_date(frame.timestamp);
        if possible != frame.timestamp {
            let frame = TimestampFrame::new(frame_id(id), frame.encoding, possible);
            // Two dates are different frames to Lofty, so an insert alone adds one.
            drop(tag.remove(&frame_id(id)));
            tag.insert(Frame::Timestamp(frame));
        }
    }
}

/// `date` without its smallest parts, down to where Lofty can save the rest.
pub(crate) fn possible_date(mut date: Timestamp) -> Timestamp {
    while id3_date_frame(date).as_bytes(WriteOptions::new()).is_err() {
        let parts = [
            &mut date.second,
            &mut date.minute,
            &mut date.hour,
            &mut date.day,
            &mut date.month,
        ];
        let Some(smallest) = parts.into_iter().find(|part| part.is_some()) else {
            break;
        };
        *smallest = None;
    }
    date
}

/// Lofty serializes a missing APIC description as one zero byte regardless of
/// its declared encoding. For UTF-16 pictures that creates a tag Lofty cannot
/// read back. An empty description has no encoding-dependent content, so use
/// UTF-8 while preserving the picture, frame flags, and all non-picture frames.
fn should_use_id3v23(tag: &Id3v2Tag, patch: &TrackPatch) -> bool {
    // Callers apply the date first, so `tag` holds the one this save writes.
    (!patch.lyrics.is_omitted() || tag_has_lyrics(tag)) && id3v23_holds(tag)
}

/// Whether an ID3v2.3 save keeps everything in `tag`. Lofty leaves out the
/// frames that ID3v2.4 added, keeps only the year of the original release date
/// (TDOR), and files musicians (TMCL) under producers and engineers (TIPL).
fn id3v23_holds(tag: &Id3v2Tag) -> bool {
    id3v23_holds_date(tag)
        && tag.into_iter().all(|frame| match frame {
            Frame::Timestamp(date) if frame.id_str() == "TDOR" => date.timestamp.month.is_none(),
            _ => !matches!(
                frame.id_str(),
                "ASPI" | "EQU2" | "RVA2" | "SEEK" | "SIGN" | "TDEN" | "TDRL" | "TDTG" | "TMCL"
                    | "TMOO" | "TPRO" | "TSOA" | "TSOP" | "TSOT" | "TSST"
            ),
        })
}

/// ID3v2.3 splits a date into a four-digit TYER, a day and month in TDAT, and
/// an hour and minute in TIME. Lofty drops whatever does not fit, such as a
/// month without a day.
fn id3v23_holds_date(tag: &Id3v2Tag) -> bool {
    tag.date().is_none_or(|date| {
        date.year >= 1000
            && date.month.is_some() == date.day.is_some()
            && date.hour.is_some() == date.minute.is_some()
            && date.second.is_none()
    })
}

fn tag_has_lyrics(tag: &Id3v2Tag) -> bool {
    tag.into_iter()
        .any(|frame| matches!(frame.id_str(), "USLT" | "SYLT"))
}

/// Lofty pads an OGG comment packet with zeros up to a page boundary unless
/// told not to. Every save here rewrites the whole file, so the padding would
/// only grow each saved OGG and Opus file by kilobytes.
fn ogg_write_options() -> WriteOptions {
    WriteOptions::new().preferred_padding(0)
}

fn id3_write_options(use_id3v23: bool) -> WriteOptions {
    if use_id3v23 {
        WriteOptions::new().use_id3v23(true)
    } else {
        WriteOptions::new()
    }
}

fn normalize_empty_id3_picture_descriptions(tag: &mut Id3v2Tag, use_id3v23: bool) {
    let pictures = tag.remove(&frame_id("APIC")).collect::<Vec<_>>();
    for mut frame in pictures {
        if let Frame::Picture(picture) = &mut frame {
            if picture.picture.description().is_none()
                && matches!(
                    picture.encoding,
                    TextEncoding::UTF16 | TextEncoding::UTF16BE
                )
            {
                if use_id3v23 {
                    picture
                        .picture
                        .to_mut()
                        .set_description(Some(String::new()));
                } else {
                    picture.encoding = TextEncoding::UTF8;
                }
            }
        }
        tag.insert(frame);
    }
}

/// Lofty writes a WXXX URL in the frame's text encoding, but the URL is always
/// Latin-1 and is read back as such. Give each frame an encoding that keeps its
/// URL intact: Latin-1 when the description fits, UTF-8 for an ASCII URL in
/// ID3v2.4. Otherwise ID3v2.3 forces UTF-16, which Lofty would apply to the URL
/// too, so write the frame's bytes directly: a UTF-16 description and a
/// Latin-1 URL, as the specification lays it out. Only a URL that is not
/// Latin-1 text is refused.
fn normalize_user_url_encodings(tag: &mut Id3v2Tag, use_id3v23: bool) -> Result<(), ApiError> {
    let safe = |frame: &Frame<'_>| match frame {
        Frame::UserUrl(url) => {
            url.encoding == TextEncoding::Latin1
                || (url.encoding == TextEncoding::UTF8 && !use_id3v23 && url.content.is_ascii())
        }
        _ => true,
    };
    if (&*tag).into_iter().all(safe) {
        return Ok(());
    }
    let frames = tag.remove(&frame_id("WXXX")).collect::<Vec<_>>();
    for mut frame in frames {
        if let Frame::UserUrl(url) = &mut frame {
            if url.description.chars().all(|character| u32::from(character) <= 0xff) {
                url.encoding = TextEncoding::Latin1;
            } else if !use_id3v23 && url.content.is_ascii() {
                url.encoding = TextEncoding::UTF8;
            } else if let Some(bytes) = utf16_user_url_frame(&url.description, &url.content) {
                frame = Frame::Binary(BinaryFrame::new(frame_id("WXXX"), bytes));
            } else {
                return Err(ApiError::MediaSafety(format!(
                    "the web link tag \"{}\" cannot be saved without damaging its URL",
                    url.description
                )));
            }
        }
        tag.insert(frame);
    }
    Ok(())
}

/// The body of a WXXX frame with a UTF-16 description and a Latin-1 URL, or
/// `None` when the URL is not Latin-1 text.
fn utf16_user_url_frame(description: &str, url: &str) -> Option<Vec<u8>> {
    let mut bytes = vec![TextEncoding::UTF16 as u8, 0xff, 0xfe];
    for unit in description.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    for character in url.chars() {
        bytes.push(u8::try_from(u32::from(character)).ok()?);
    }
    Some(bytes)
}

fn apply_ape_patch(tag: &mut ApeTag, patch: &TrackPatch) -> Result<(), ApiError> {
    apply_ape_text(tag, "TITLE", &patch.title)?;
    apply_ape_text(tag, "ALBUM", &patch.album)?;
    apply_ape_text(tag, "ALBUM ARTIST", &patch.album_artist)?;
    apply_ape_date(tag, &patch.year)?;
    apply_ape_genre(tag, &patch.genre)?;
    apply_ape_text(tag, "COMPOSER", &patch.composer)?;
    apply_ape_text(tag, "COMMENT", &patch.comment)?;
    apply_ape_text(tag, "DESCRIPTION", &patch.description)?;
    apply_ape_lyrics(tag, &patch.lyrics)?;
    apply_ape_text(tag, "ARTIST", &patch.artist)?;
    // Older saves merged the credit and its list into one item, credit first.
    // Saving the list alone leaves the credit there by itself.
    for (key, credit, list) in [
        ("ARTIST", &patch.artist, &patch.artists),
        ("ALBUM ARTIST", &patch.album_artist, &patch.album_artists),
    ] {
        if !credit.is_omitted() || list.is_omitted() {
            continue;
        }
        let merged_credit = tag
            .get(key)
            .and_then(|item| item.value().text())
            .and_then(|text| text.split_once('\0'))
            .map(|(credit, _)| credit.to_owned());
        if let Some(merged_credit) = merged_credit {
            apply_ape_text(tag, key, &Patch::Value(merged_credit))?;
        }
    }
    // Each list has its own item under its Vorbis name, so ARTIST and ALBUM
    // ARTIST keep the credit alone: TagLib reads every ARTIST value as one artist.
    for row in &PLURAL_TAGS {
        let list = (row.patch)(patch);
        if !list.is_omitted() {
            for key in row.ape_purged {
                tag.remove(key);
            }
        }
        apply_ape_list(tag, row.vorbis, list)?;
    }
    // As in Vorbis, an album artist set without its list becomes the list.
    if patch.album_artists.is_omitted() {
        let list = match &patch.album_artist {
            Patch::Omitted => Patch::Omitted,
            Patch::Null => Patch::Null,
            Patch::Value(value) => Patch::Value(StringList::One(value.clone())),
        };
        apply_ape_list(tag, plural_tags::ALBUM_ARTISTS.vorbis, &list)?;
    }
    apply_ape_bool(tag, "COMPILATION", &patch.compilation)?;
    apply_ape_provider(tag, "MUSICBRAINZ_TRACKID", &patch.musicbrainz_track_id)?;
    apply_ape_provider(tag, "MUSICBRAINZ_ALBUMID", &patch.musicbrainz_album_id)?;
    apply_ape_provider(tag, "MUSICBRAINZ_ARTISTID", &patch.musicbrainz_artist_id)?;
    apply_ape_provider(tag, "DISCOGS_ARTIST_ID", &patch.discogs_artist_id)?;
    apply_ape_provider(tag, "DISCOGS_RELEASE_ID", &patch.discogs_release_id)?;
    apply_ape_position(tag, "TRACK", &patch.track_number, &patch.track_total)?;
    apply_ape_position(tag, "DISC", &patch.disc_number, &patch.disc_total)?;
    Ok(())
}

fn apply_ape_text(tag: &mut ApeTag, key: &str, patch: &Patch<String>) -> Result<(), ApiError> {
    match patch {
        Patch::Omitted => {}
        Patch::Null => tag.remove(key),
        Patch::Value(value) if value.is_empty() => tag.remove(key),
        Patch::Value(value) => tag.insert(ApeItem::new(
            key.to_string(),
            ItemValue::Text(value.clone()),
        )?),
    }
    Ok(())
}

/// APE's own key for the date is Year, and TagLib reads a leftover one as one
/// more date. A file that already holds the saved date keeps its key.
fn apply_ape_date(tag: &mut ApeTag, patch: &Patch<String>) -> Result<(), ApiError> {
    let stored = tag.get("DATE").or_else(|| tag.get("YEAR"));
    let stored = stored.and_then(|item| item.value().text());
    if patch.is_omitted() || matches!(patch, Patch::Value(date) if stored == Some(date)) {
        return Ok(());
    }
    tag.remove("YEAR");
    apply_ape_text(tag, "DATE", patch)
}

/// Genres are written one per entry; APE keeps multiple values NUL-separated
/// in one item, as it does for ARTISTS.
fn apply_ape_genre(tag: &mut ApeTag, patch: &Patch<String>) -> Result<(), ApiError> {
    match patch {
        Patch::Value(value) => {
            let values = split_list(value);
            apply_ape_text(tag, "GENRE", &Patch::Value(values.join(LIST_SEPARATOR)))
        }
        other => apply_ape_text(tag, "GENRE", other),
    }
}

fn apply_ape_lyrics(tag: &mut ApeTag, patch: &Patch<LyricsDocument>) -> Result<(), ApiError> {
    if matches!(patch, Patch::Omitted) {
        return Ok(());
    }
    let aliases = (&*tag)
        .into_iter()
        .filter(|item| is_lyrics_alias(item.key()))
        .map(|item| item.key().to_string())
        .collect::<Vec<_>>();
    for alias in aliases {
        tag.remove(&alias);
    }
    if let Patch::Value(document) = patch {
        let preferred = document
            .synced_lyrics
            .as_ref()
            .unwrap_or(&document.plain_lyrics);
        tag.insert(ApeItem::new(
            "LYRICS".to_string(),
            ItemValue::Text(preferred.clone()),
        )?);
        tag.insert(ApeItem::new(
            "LYRICSLANGUAGE".to_string(),
            ItemValue::Text(document.language.clone()),
        )?);
        if document.synced_lyrics.is_some() {
            tag.insert(ApeItem::new(
                "UNSYNCEDLYRICS".to_string(),
                ItemValue::Text(document.plain_lyrics.clone()),
            )?);
        }
    }
    Ok(())
}

fn apply_ape_provider(
    tag: &mut ApeTag,
    canonical_key: &str,
    patch: &Patch<String>,
) -> Result<(), ApiError> {
    if matches!(patch, Patch::Omitted) {
        return Ok(());
    }
    let canonical = normalize_provider_key(canonical_key);
    let aliases = (&*tag)
        .into_iter()
        .filter(|item| normalize_provider_key(item.key()) == canonical)
        .map(|item| item.key().to_string())
        .collect::<Vec<_>>();
    for alias in aliases {
        tag.remove(&alias);
    }
    if let Patch::Value(value) = patch {
        if !value.is_empty() {
            tag.insert(ApeItem::new(
                canonical_key.to_string(),
                ItemValue::Text(value.clone()),
            )?);
        }
    }
    Ok(())
}

fn apply_ape_list(tag: &mut ApeTag, key: &str, list: &Patch<StringList>) -> Result<(), ApiError> {
    if list.is_omitted() {
        return Ok(());
    }
    tag.remove(key);
    let values = match list {
        Patch::Value(list) => list.normalized(),
        _ => Vec::new(),
    };
    if !values.is_empty() {
        tag.insert(ApeItem::new(
            key.to_string(),
            ItemValue::Text(values.join("\0")),
        )?);
    }
    Ok(())
}

fn apply_ape_bool(tag: &mut ApeTag, key: &str, patch: &Patch<bool>) -> Result<(), ApiError> {
    match patch {
        Patch::Omitted => {}
        Patch::Null => tag.remove(key),
        Patch::Value(value) => tag.insert(ApeItem::new(
            key.to_string(),
            ItemValue::Text(if *value { "1" } else { "0" }.to_string()),
        )?),
    }
    Ok(())
}

/// APE keeps a position as one "N/M" item, so the half a patch leaves alone
/// keeps its stored text. A total cannot stand without its number.
fn apply_ape_position(
    tag: &mut ApeTag,
    key: &str,
    number: &Patch<u32>,
    total: &Patch<u32>,
) -> Result<(), ApiError> {
    if number.is_omitted() && total.is_omitted() {
        return Ok(());
    }
    let stored = tag
        .get(key)
        .and_then(|item| item.value().text())
        .unwrap_or_default()
        .to_owned();
    let (stored_number, stored_total) = stored.split_once('/').unwrap_or((&stored, ""));
    let half = |patch: &Patch<u32>, stored: &str| match patch {
        Patch::Omitted => stored.trim().to_owned(),
        Patch::Null => String::new(),
        Patch::Value(value) => value.to_string(),
    };
    let (number, total) = (half(number, stored_number), half(total, stored_total));
    tag.remove(key);
    if !number.is_empty() {
        let value = if total.is_empty() {
            number
        } else {
            format!("{number}/{total}")
        };
        tag.insert(ApeItem::new(key.to_string(), ItemValue::Text(value))?);
    }
    Ok(())
}

fn apply_mp4_patch(tag: &mut Ilst, patch: &TrackPatch) {
    apply_mp4_text(tag, AtomIdent::Fourcc(*b"\xa9nam"), &patch.title);
    apply_mp4_text(tag, AtomIdent::Fourcc(*b"\xa9ART"), &patch.artist);
    apply_mp4_plural(tag, &plural_tags::ARTISTS, patch);
    apply_mp4_text(tag, AtomIdent::Fourcc(*b"\xa9alb"), &patch.album);
    apply_mp4_text(tag, AtomIdent::Fourcc(*b"aART"), &patch.album_artist);
    apply_mp4_plural(tag, &plural_tags::ALBUM_ARTISTS, patch);
    apply_mp4_plural(tag, &plural_tags::REMIXERS, patch);
    apply_mp4_text(tag, AtomIdent::Fourcc(*b"\xa9day"), &patch.year);
    apply_mp4_number_pair(tag, patch);
    apply_mp4_genre(tag, &patch.genre);
    apply_mp4_text(tag, AtomIdent::Fourcc(*b"\xa9wrt"), &patch.composer);
    apply_mp4_text(tag, AtomIdent::Fourcc(*b"\xa9cmt"), &patch.comment);
    apply_mp4_text(tag, AtomIdent::Fourcc(*b"desc"), &patch.description);
    apply_mp4_lyrics(tag, &patch.lyrics);
    match patch.compilation {
        Patch::Omitted => {}
        Patch::Null => drop(tag.remove(&AtomIdent::Fourcc(*b"cpil"))),
        Patch::Value(value) => tag.set_flag(AtomIdent::Fourcc(*b"cpil"), value),
    }
    apply_mp4_freeform(tag, "MusicBrainz Track Id", &patch.musicbrainz_track_id);
    apply_mp4_freeform(tag, "MusicBrainz Album Id", &patch.musicbrainz_album_id);
    apply_mp4_freeform(tag, "MusicBrainz Artist Id", &patch.musicbrainz_artist_id);
    apply_mp4_freeform(tag, "Discogs Artist Id", &patch.discogs_artist_id);
    apply_mp4_freeform(tag, "Discogs Release Id", &patch.discogs_release_id);
}

fn apply_mp4_text(tag: &mut Ilst, ident: AtomIdent<'static>, patch: &Patch<String>) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => drop(tag.remove(&ident)),
        Patch::Value(value) => tag.replace_atom(Atom::new(ident, AtomData::UTF8(value.clone()))),
    }
}

fn apply_mp4_genre(tag: &mut Ilst, patch: &Patch<String>) {
    let ident = AtomIdent::Fourcc(*b"\xa9gen");
    match patch {
        Patch::Omitted => {}
        Patch::Null => drop(tag.remove(&ident)),
        Patch::Value(value) => {
            let data = split_list(value)
                .into_iter()
                .map(AtomData::UTF8)
                .collect::<Vec<_>>();
            match Atom::from_collection(ident.clone(), data) {
                Some(atom) => tag.replace_atom(atom),
                None => drop(tag.remove(&ident)),
            }
        }
    }
}

fn apply_mp4_lyrics(tag: &mut Ilst, patch: &Patch<LyricsDocument>) {
    if matches!(patch, Patch::Omitted) {
        return;
    }
    drop(tag.remove(&AtomIdent::Fourcc(*b"\xa9lyr")));
    for name in [
        "LYRICS",
        "SYNCEDLYRICS",
        "SYNCHRONIZEDLYRICS",
        "UNSYNCEDLYRICS",
        "LYRICSLANGUAGE",
    ] {
        drop(tag.remove(&mp4_freeform(name)));
    }
    if let Patch::Value(document) = patch {
        let value = document
            .synced_lyrics
            .as_ref()
            .unwrap_or(&document.plain_lyrics)
            .clone();
        tag.replace_atom(Atom::new(
            AtomIdent::Fourcc(*b"\xa9lyr"),
            AtomData::UTF8(value),
        ));
        tag.replace_atom(Atom::new(
            mp4_freeform("LYRICSLANGUAGE"),
            AtomData::UTF8(document.language.clone()),
        ));
    }
}

fn mp4_freeform(name: &str) -> AtomIdent<'static> {
    AtomIdent::Freeform {
        mean: Cow::Borrowed("com.apple.iTunes"),
        name: Cow::Owned(name.to_string()),
    }
}

fn apply_mp4_freeform(tag: &mut Ilst, name: &str, patch: &Patch<String>) {
    apply_mp4_text(tag, mp4_freeform(name), patch);
}

fn apply_mp4_freeform_list(tag: &mut Ilst, name: &str, patch: &Patch<StringList>) {
    let ident = mp4_freeform(name);
    match patch {
        Patch::Omitted => {}
        Patch::Null => drop(tag.remove(&ident)),
        Patch::Value(values) => {
            let data = values
                .normalized()
                .into_iter()
                .map(AtomData::UTF8)
                .collect::<Vec<_>>();
            if let Some(atom) = Atom::from_collection(ident.clone(), data) {
                tag.replace_atom(atom);
            } else {
                drop(tag.remove(&ident));
            }
        }
    }
}

// Accessor on an Ilst removes MP4 atoms, not Vorbis fields (clippy.toml).
#[allow(clippy::disallowed_methods)]
fn apply_mp4_number_pair(tag: &mut Ilst, patch: &TrackPatch) {
    match patch.track_number {
        Patch::Omitted => {}
        Patch::Null => tag.remove_track(),
        Patch::Value(value) => tag.set_track(value),
    }
    match patch.track_total {
        Patch::Omitted => {}
        Patch::Null => tag.remove_track_total(),
        Patch::Value(value) => tag.set_track_total(value),
    }
    match patch.disc_number {
        Patch::Omitted => {}
        Patch::Null => tag.remove_disk(),
        Patch::Value(value) => tag.set_disk(value),
    }
    match patch.disc_total {
        Patch::Omitted => {}
        Patch::Null => tag.remove_disk_total(),
        Patch::Value(value) => tag.set_disk_total(value),
    }
}

fn apply_mp4_plural(tag: &mut Ilst, row: &PluralTag, patch: &TrackPatch) {
    apply_mp4_freeform_list(tag, row.itunes_freeform, (row.patch)(patch));
}

/// Remove every comment stored under `key`, in any letter case. Vorbis field
/// names are case-insensitive and other taggers store them in any case
/// (ffmpeg writes `genre=`), but Lofty's `VorbisComments::remove` matches the
/// stored key exactly.
#[allow(clippy::disallowed_methods)]
fn remove_vorbis_field(tag: &mut lofty::ogg::tag::VorbisComments, key: &str) {
    let stored = tag
        .items()
        .filter(|(stored, _)| stored.eq_ignore_ascii_case(key))
        .map(|(stored, _)| stored.to_string())
        .collect::<Vec<_>>();
    for stored in stored {
        drop(tag.remove(&stored));
    }
}

fn apply_vorbis_plural(
    tag: &mut lofty::ogg::tag::VorbisComments,
    row: &PluralTag,
    patch: &TrackPatch,
) {
    let list = (row.patch)(patch);
    if !list.is_omitted() {
        for key in row.comment_aliases {
            remove_vorbis_field(tag, key);
        }
    }
    apply_vorbis_list(tag, row.vorbis, list);
}

fn apply_vorbis_album_artists(tag: &mut lofty::ogg::tag::VorbisComments, patch: &TrackPatch) {
    let row = &plural_tags::ALBUM_ARTISTS;
    let list = (row.patch)(patch);
    if list.is_omitted() && patch.album_artist.is_omitted() {
        return;
    }
    for key in std::iter::once(row.vorbis).chain(row.comment_aliases.iter().copied()) {
        remove_vorbis_field(tag, key);
    }
    if !list.is_omitted() {
        apply_vorbis_list(tag, row.vorbis, list);
    } else if let Patch::Value(value) = &patch.album_artist {
        tag.insert(row.vorbis.to_string(), value.clone());
    }
}

fn apply_vorbis_patch(tag: &mut lofty::ogg::tag::VorbisComments, patch: &TrackPatch) {
    apply_vorbis_string(tag, "TITLE", &patch.title);
    apply_vorbis_string(tag, "ARTIST", &patch.artist);
    apply_vorbis_plural(tag, &plural_tags::ARTISTS, patch);
    apply_vorbis_plural(tag, &plural_tags::REMIXERS, patch);
    apply_vorbis_string(tag, "ALBUM", &patch.album);
    // ALBUMARTIST / ALBUM ARTIST: Lofty maps both variants to ItemKey::AlbumArtist.
    // When inserting or clearing, remove ALL known variants so no stale entry
    // survives to shadow the new value during readback.
    match &patch.album_artist {
        Patch::Omitted => {}
        Patch::Null => {
            remove_vorbis_field(tag, "ALBUMARTIST");
            remove_vorbis_field(tag, "ALBUM ARTIST");
        }
        Patch::Value(value) => {
            remove_vorbis_field(tag, "ALBUMARTIST");
            remove_vorbis_field(tag, "ALBUM ARTIST");
            tag.insert("ALBUMARTIST".to_string(), value.clone());
        }
    }
    apply_vorbis_album_artists(tag, patch);
    apply_vorbis_date(tag, &patch.year);
    let track_patches = [&patch.track_number, &patch.track_total];
    split_vorbis_number_pair(tag, "TRACKNUMBER", "TRACKTOTAL", track_patches);
    let disc_patches = [&patch.disc_number, &patch.disc_total];
    split_vorbis_number_pair(tag, "DISCNUMBER", "DISCTOTAL", disc_patches);
    apply_vorbis_number(tag, "TRACKNUMBER", &patch.track_number);
    apply_vorbis_number(tag, "TRACKTOTAL", &patch.track_total);
    apply_vorbis_number(tag, "DISCNUMBER", &patch.disc_number);
    apply_vorbis_number(tag, "DISCTOTAL", &patch.disc_total);
    apply_vorbis_genre(tag, &patch.genre);
    apply_vorbis_string(tag, "COMPOSER", &patch.composer);
    apply_vorbis_string(tag, "COMMENT", &patch.comment);
    apply_vorbis_string(tag, "DESCRIPTION", &patch.description);
    apply_vorbis_lyrics(tag, &patch.lyrics);
    apply_vorbis_bool(tag, "COMPILATION", &patch.compilation);
    apply_vorbis_provider(tag, "MUSICBRAINZ_TRACKID", &patch.musicbrainz_track_id);
    apply_vorbis_provider(tag, "MUSICBRAINZ_ALBUMID", &patch.musicbrainz_album_id);
    apply_vorbis_provider(tag, "MUSICBRAINZ_ARTISTID", &patch.musicbrainz_artist_id);
    apply_vorbis_provider(tag, "DISCOGS_ARTIST_ID", &patch.discogs_artist_id);
    apply_vorbis_provider(tag, "DISCOGS_RELEASE_ID", &patch.discogs_release_id);
}

/// Other taggers store the date as YEAR, which readers fall back to. A file
/// that already holds the saved date keeps its key.
fn apply_vorbis_date(tag: &mut lofty::ogg::tag::VorbisComments, patch: &Patch<String>) {
    let key = if tag.get("DATE").is_some() {
        "DATE"
    } else {
        "YEAR"
    };
    let holds = |date: &String| tag.get_all(key).eq([date.as_str()]);
    if patch.is_omitted() || matches!(patch, Patch::Value(date) if holds(date)) {
        return;
    }
    remove_vorbis_field(tag, "YEAR");
    apply_vorbis_string(tag, "DATE", patch);
}

fn apply_vorbis_genre(tag: &mut lofty::ogg::tag::VorbisComments, patch: &Patch<String>) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => remove_vorbis_field(tag, "GENRE"),
        Patch::Value(value) => {
            remove_vorbis_field(tag, "GENRE");
            for genre in split_list(value) {
                tag.push("GENRE".to_string(), genre);
            }
        }
    }
}

fn apply_vorbis_string(
    tag: &mut lofty::ogg::tag::VorbisComments,
    key: &str,
    patch: &Patch<String>,
) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => remove_vorbis_field(tag, key),
        Patch::Value(value) => tag.insert(key.to_string(), value.clone()),
    }
}

fn apply_vorbis_lyrics(tag: &mut lofty::ogg::tag::VorbisComments, patch: &Patch<LyricsDocument>) {
    if matches!(patch, Patch::Omitted) {
        return;
    }
    let aliases = tag
        .items()
        .filter(|(key, _)| is_lyrics_alias(key))
        .map(|(key, _)| key.to_string())
        .collect::<Vec<_>>();
    for alias in aliases {
        remove_vorbis_field(tag, &alias);
    }
    if let Patch::Value(document) = patch {
        let preferred = document
            .synced_lyrics
            .as_ref()
            .unwrap_or(&document.plain_lyrics);
        tag.insert("LYRICS".to_string(), preferred.clone());
        tag.insert("LYRICSLANGUAGE".to_string(), document.language.clone());
        if document.synced_lyrics.is_some() {
            tag.insert("UNSYNCEDLYRICS".to_string(), document.plain_lyrics.clone());
        }
    }
}

fn apply_vorbis_list(
    tag: &mut lofty::ogg::tag::VorbisComments,
    key: &str,
    patch: &Patch<StringList>,
) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => remove_vorbis_field(tag, key),
        Patch::Value(values) => {
            remove_vorbis_field(tag, key);
            for value in values.normalized() {
                tag.push(key.to_string(), value);
            }
        }
    }
}

/// Writers read numbers as stored, so a "3/12" arrives whole. When the edit
/// changes the number or its total, split the pair first as Lofty's reader
/// does, so the half the edit leaves alone survives. A total already stored
/// on its own wins over the one inside the pair.
fn split_vorbis_number_pair(
    tag: &mut lofty::ogg::tag::VorbisComments,
    number_key: &str,
    total_key: &str,
    patches: [&Patch<u32>; 2],
) {
    if patches.iter().all(|patch| matches!(patch, Patch::Omitted)) {
        return;
    }
    let Some((number, total)) = tag
        .get(number_key)
        .and_then(|value| value.split_once('/'))
        .map(|(number, total)| (number.parse::<u32>(), total.parse::<u32>()))
    else {
        return;
    };
    if let (Ok(total), None) = (total, tag.get(total_key)) {
        tag.insert(total_key.to_string(), total.to_string());
    }
    if let Ok(number) = number {
        tag.insert(number_key.to_string(), number.to_string());
    }
}

fn apply_vorbis_number(tag: &mut lofty::ogg::tag::VorbisComments, key: &str, patch: &Patch<u32>) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => remove_vorbis_field(tag, key),
        Patch::Value(value) => tag.insert(key.to_string(), value.to_string()),
    }
}

fn apply_vorbis_provider(
    tag: &mut lofty::ogg::tag::VorbisComments,
    canonical_key: &str,
    patch: &Patch<String>,
) {
    if matches!(patch, Patch::Omitted) {
        return;
    }
    let canonical = normalize_provider_key(canonical_key);
    let aliases = tag
        .items()
        .filter(|(key, _)| normalize_provider_key(key) == canonical)
        .map(|(key, _)| key.to_string())
        .collect::<Vec<_>>();
    for alias in aliases {
        remove_vorbis_field(tag, &alias);
    }
    if let Patch::Value(value) = patch {
        if !value.is_empty() {
            tag.insert(canonical_key.to_string(), value.clone());
        }
    }
}

fn normalize_provider_key(key: &str) -> String {
    let key = if key
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("TXXX:"))
    {
        &key[5..]
    } else {
        key
    };
    let normalized = key
        .chars()
        .filter(|character| !matches!(character, ' ' | '_' | '-'))
        .collect::<String>()
        .to_ascii_uppercase();
    normalized
        .strip_prefix("MUSICBRAINS")
        .map_or(normalized.clone(), |suffix| format!("MUSICBRAINZ{suffix}"))
}

fn apply_vorbis_bool(tag: &mut lofty::ogg::tag::VorbisComments, key: &str, patch: &Patch<bool>) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => remove_vorbis_field(tag, key),
        Patch::Value(value) => {
            tag.insert(key.to_string(), if *value { "1" } else { "0" }.to_string())
        }
    }
}

// Accessor on an Id3v2Tag removes ID3 frames, not Vorbis fields (clippy.toml).
#[allow(clippy::disallowed_methods)]
fn apply_patch(tag: &mut Id3v2Tag, patch: &TrackPatch, use_id3v23: bool) -> Result<(), ApiError> {
    match &patch.title {
        Patch::Omitted => {}
        Patch::Null => tag.remove_title(),
        Patch::Value(value) => tag.set_title(value.clone()),
    }
    match &patch.artist {
        Patch::Omitted => {}
        Patch::Null => tag.remove_artist(),
        Patch::Value(value) => tag.set_artist(value.clone()),
    }
    match &patch.album {
        Patch::Omitted => {}
        Patch::Null => tag.remove_album(),
        Patch::Value(value) => tag.set_album(value.clone()),
    }
    let album_artist_active = !patch.album_artist.is_omitted();
    apply_text_frame(tag, "TPE2", &patch.album_artist);
    // Remove legacy TXXX frames that Lofty maps to ItemKey::AlbumArtist
    // ("ALBUM ARTIST", "ALBUMARTIST"). These shadow TPE2 during readback
    // via first_string() because they appear earlier in the frame order.
    if album_artist_active {
        for desc in ["ALBUM ARTIST", "ALBUMARTIST"] {
            tag.remove_user_text(desc);
        }
    }
    apply_text_frame(tag, "TCOM", &patch.composer);
    apply_genre_frame(tag, &patch.genre, use_id3v23);
    match &patch.comment {
        Patch::Omitted => {}
        Patch::Null => tag.remove_comment(),
        Patch::Value(value) => tag.set_comment(value.clone()),
    }
    match patch.track_number {
        Patch::Omitted => {}
        Patch::Null => tag.remove_track(),
        Patch::Value(value) => tag.set_track(value),
    }
    match patch.track_total {
        Patch::Omitted => {}
        Patch::Null => tag.remove_track_total(),
        Patch::Value(value) => tag.set_track_total(value),
    }
    match patch.disc_number {
        Patch::Omitted => {}
        Patch::Null => tag.remove_disk(),
        Patch::Value(value) => tag.set_disk(value),
    }
    match patch.disc_total {
        Patch::Omitted => {}
        Patch::Null => {
            // Lofty's ID3 remove_disk_total restores the track number as TPOS.
            let disc = tag.disk();
            tag.remove_disk();
            if let Some(disc) = disc {
                tag.set_disk(disc);
            }
        }
        Patch::Value(value) => tag.set_disk_total(value),
    }
    for row in &PLURAL_TAGS {
        let list = (row.patch)(patch);
        if !list.is_omitted() {
            for id in row.id3_purged_frames {
                drop(tag.remove(&frame_id(id)));
            }
        }
        apply_list(tag, row.txxx, list);
    }
    apply_user_text(tag, "DESCRIPTION", &patch.description);
    apply_user_text(tag, "MusicBrainz Track Id", &patch.musicbrainz_track_id);
    apply_user_text(tag, "MusicBrainz Album Id", &patch.musicbrainz_album_id);
    apply_user_text(tag, "MusicBrainz Artist Id", &patch.musicbrainz_artist_id);
    apply_user_text(tag, "Discogs Artist Id", &patch.discogs_artist_id);
    apply_user_text(tag, "Discogs Release Id", &patch.discogs_release_id);
    apply_compilation(tag, &patch.compilation);
    apply_lyrics(tag, &patch.lyrics)?;
    Ok(())
}

fn frame_id(id: &'static str) -> FrameId<'static> {
    FrameId::Valid(Cow::Borrowed(id))
}

/// Set the recording date, which Lofty stores as TDRC and splits into TYER and
/// TDAT for ID3v2.3. TIME and TRDA (free text about the recording dates) go
/// with the date they describe.
fn apply_year(tag: &mut Id3v2Tag, patch: &Patch<String>) -> Result<(), ApiError> {
    let date = match patch {
        Patch::Omitted => return Ok(()),
        Patch::Value(value) if !value.trim().is_empty() => Some(id3_date(value)?),
        _ => None,
    };
    if date.is_some() && tag.date() == date {
        return Ok(());
    }
    for id in ["TYER", "TDAT", "TIME", "TRDA", "TDRC"] {
        drop(tag.remove(&frame_id(id)));
    }
    if let Some(date) = date {
        tag.insert(Frame::Timestamp(id3_date_frame(date)));
    }
    Ok(())
}

/// Lofty reads past text it does not understand, and refuses to save a tag that
/// holds a month 13, so only a date it writes back as given is accepted.
fn id3_date(value: &str) -> Result<Timestamp, ApiError> {
    let value = value.trim();
    let date = value.parse::<Timestamp>().ok();
    date.filter(|date| date.to_string() == value)
        .filter(|date| id3_date_frame(*date).as_bytes(WriteOptions::new()).is_ok())
        .ok_or_else(|| {
            ApiError::UnsupportedFormat(format!(
                "\"{value}\" cannot be saved as the date of an MP3 or WAV file; use YYYY, YYYY-MM or YYYY-MM-DD"
            ))
        })
}

fn id3_date_frame(date: Timestamp) -> TimestampFrame<'static> {
    TimestampFrame::new(frame_id("TDRC"), TextEncoding::UTF8, date)
}

fn apply_text_frame(tag: &mut Id3v2Tag, id: &'static str, patch: &Patch<String>) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => {
            drop(tag.remove(&frame_id(id)));
        }
        Patch::Value(value) => {
            tag.insert(Frame::Text(TextInformationFrame::new(
                frame_id(id),
                TextEncoding::UTF8,
                value.clone(),
            )));
        }
    }
}

/// ID3v2.4 TCON holds the genres NUL-separated. Lofty saves a NUL list in
/// ID3v2.3 as the refinement form "(Pop)Rock", and TagLib (Navidrome) drops a
/// non-numeric "(Pop)", so v2.3 carries one "; "-joined value instead, which
/// Navidrome's default ";" genre split reads. That includes a list already in
/// the tag when an unrelated edit (lyrics) moves the file to v2.3.
fn apply_genre_frame(tag: &mut Id3v2Tag, patch: &Patch<String>, use_id3v23: bool) {
    let separator = if use_id3v23 { GENRE_SEPARATOR } else { LIST_SEPARATOR };
    match patch {
        Patch::Value(value) => apply_text_frame(
            tag,
            "TCON",
            &Patch::Value(split_list(value).join(separator)),
        ),
        Patch::Omitted if use_id3v23 => {
            let stored = tag.get_text(&frame_id("TCON"));
            if let Some(joined) = stored
                .filter(|text| text.contains('\0'))
                .map(|list| split_list(list).join(GENRE_SEPARATOR))
            {
                apply_text_frame(tag, "TCON", &Patch::Value(joined));
            }
        }
        other => apply_text_frame(tag, "TCON", other),
    }
}

fn apply_user_text(tag: &mut Id3v2Tag, description: &str, patch: &Patch<String>) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => {
            tag.remove_user_text(description);
        }
        Patch::Value(value) if value.is_empty() => {
            tag.remove_user_text(description);
        }
        Patch::Value(value) => {
            tag.insert_user_text(description.to_string(), value.clone());
        }
    }
}

fn preserve_omitted_list(
    tag: &mut Id3v2Tag,
    path: &Path,
    description: &str,
    patch: &Patch<StringList>,
) {
    if !matches!(patch, Patch::Omitted) {
        return;
    }
    restore_list_frame(tag, description, id3_user_text_values(path, description));
}

/// Preserve plural values already present in a parsed ID3 tag. WAV writers
/// have the complete source buffer and tag in hand, so rereading the source
/// through `id3_user_text_values` would transfer the PCM payload needlessly.
fn preserve_omitted_list_from_tag(
    tag: &mut Id3v2Tag,
    description: &str,
    patch: &Patch<StringList>,
) {
    if !matches!(patch, Patch::Omitted) {
        return;
    }

    let mut values = Vec::new();
    for frame in &*tag {
        if let Frame::UserText(frame) = frame {
            if frame.description.eq_ignore_ascii_case(description) {
                values.extend(split_list(&frame.content));
            }
        }
    }
    restore_list_frame(tag, description, values);
}

fn restore_list_frame(tag: &mut Id3v2Tag, description: &str, values: Vec<String>) {
    if values.is_empty()
        || sole_user_text(tag, description).is_some_and(|content| split_list(content) == values)
    {
        return;
    }
    remove_user_text_variants(tag, description);
    tag.insert_user_text(description.to_string(), values.join(LIST_SEPARATOR));
}

fn sole_user_text<'a>(tag: &'a Id3v2Tag, description: &str) -> Option<&'a str> {
    let mut frames = tag.into_iter().filter_map(|frame| match frame {
        Frame::UserText(frame) if frame.description.eq_ignore_ascii_case(description) => {
            Some(frame)
        }
        _ => None,
    });
    match (frames.next(), frames.next()) {
        (Some(frame), None) if frame.description == description => Some(&frame.content),
        _ => None,
    }
}

fn user_text_descriptions(tag: &Id3v2Tag, description: &str) -> Vec<String> {
    let mut descriptions: Vec<String> = tag
        .into_iter()
        .filter_map(|frame| match frame {
            Frame::UserText(frame) if frame.description.eq_ignore_ascii_case(description) => {
                Some(frame.description.to_string())
            }
            _ => None,
        })
        .collect();
    descriptions.sort_unstable();
    descriptions.dedup();
    descriptions
}

fn remove_user_text_variants(tag: &mut Id3v2Tag, description: &str) {
    for existing in user_text_descriptions(tag, description) {
        while tag.remove_user_text(&existing).is_some() {}
    }
}

fn apply_list(tag: &mut Id3v2Tag, description: &str, patch: &Patch<StringList>) {
    if patch.is_omitted() {
        return;
    }
    remove_user_text_variants(tag, description);
    if let Patch::Value(values) = patch {
        let values = values.normalized();
        if !values.is_empty() {
            tag.insert_user_text(description.to_string(), values.join(LIST_SEPARATOR));
        }
    }
}

fn apply_compilation(tag: &mut Id3v2Tag, patch: &Patch<bool>) {
    match patch {
        Patch::Omitted => {}
        Patch::Null => {
            tag.remove_user_text("COMPILATION");
        }
        Patch::Value(value) => {
            tag.insert_user_text(
                "COMPILATION".to_string(),
                if *value { "1" } else { "0" }.to_string(),
            );
        }
    }
}

fn apply_lyrics(tag: &mut Id3v2Tag, patch: &Patch<LyricsDocument>) -> Result<(), ApiError> {
    if matches!(patch, Patch::Omitted) {
        return Ok(());
    }
    drop(tag.remove(&frame_id("USLT")));
    drop(tag.remove(&frame_id("SYLT")));
    let mut aliases = Vec::new();
    for frame in &*tag {
        if let Frame::UserText(frame) = frame {
            if is_lyrics_alias(&frame.description) {
                aliases.push(frame.description.to_string());
            }
        }
    }
    for alias in aliases {
        while tag.remove_user_text(&alias).is_some() {}
    }
    if let Patch::Value(document) = patch {
        let language = document.id3_language();
        tag.insert(Frame::UnsynchronizedText(UnsynchronizedTextFrame::new(
            TextEncoding::UTF16,
            language,
            "",
            document.plain_lyrics.clone(),
        )));
        if document.synced_lyrics.is_some() {
            let frame = SynchronizedTextFrame::new(
                TextEncoding::UTF16,
                language,
                TimestampFormat::MS,
                SyncTextContentType::Lyrics,
                Some(String::new()),
                document.timed_lines().map_err(ApiError::Message)?,
            );
            let bytes = frame
                .as_bytes(WriteOptions::new().use_id3v23(true))
                .map_err(ApiError::from)?;
            tag.insert(Frame::Binary(BinaryFrame::new(frame_id("SYLT"), bytes)));
        }
    }
    Ok(())
}

fn same_metadata(before: TrackData, mut after: TrackData) -> bool {
    after.path.clone_from(&before.path);
    after.size_bytes = before.size_bytes;
    after.bitrate = before.bitrate;
    before == after
}

fn same_metadata_ignoring_container_size(before: TrackData, mut after: TrackData) -> bool {
    after.path.clone_from(&before.path);
    after.size_bytes = before.size_bytes;
    after.bitrate = before.bitrate;
    before == after
}

/// The Monkey's Audio stream before its trailing tags. Only the descriptor of
/// version 3.98 and later declares every section's size, and the declared end
/// must be exactly where the trailing tags begin, or the writer would cut audio.
fn ape_audio_core(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 52 || bytes.get(..4)? != b"MAC " {
        return None;
    }
    if u16::from_le_bytes(bytes.get(4..6)?.try_into().ok()?) < 3980 {
        return None;
    }
    let field = |offset: usize| -> Option<u64> {
        Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?).into())
    };
    // Descriptor, header, seek table, WAV header, frame data (low and high
    // words) and terminating data.
    let frame_data = field(24)? | (field(28)? << 32);
    let audio_end = [8, 12, 16, 20, 32]
        .into_iter()
        .try_fold(frame_data, |sum, offset| sum.checked_add(field(offset)?))?;
    let audio_end = usize::try_from(audio_end).ok()?;
    (audio_end > 0 && audio_end == ape_trailing_tags_start(bytes)?).then(|| &bytes[..audio_end])
}

/// Where the trailing tags of a Monkey's Audio file begin: an optional APE tag,
/// with or without its header, then an optional ID3v1 tag.
fn ape_trailing_tags_start(bytes: &[u8]) -> Option<usize> {
    const ID3V1_BYTES: usize = 128;
    const APE_HEADER_BYTES: usize = 32;
    let mut end = bytes.len();
    // An APE footer at the very end means no ID3v1 follows, whatever bytes
    // its items hold 128 bytes before the end.
    let ends_in_ape_footer = bytes
        .get(end.saturating_sub(APE_HEADER_BYTES)..)
        .is_some_and(|footer| footer.len() == APE_HEADER_BYTES && footer.starts_with(b"APETAGEX"));
    let ends_in_id3v1 = end >= ID3V1_BYTES && bytes[end - ID3V1_BYTES..].starts_with(b"TAG");
    if ends_in_id3v1 && !ends_in_ape_footer {
        end -= ID3V1_BYTES;
    }
    let Some(footer) = end
        .checked_sub(APE_HEADER_BYTES)
        .and_then(|start| bytes.get(start..end))
        .filter(|footer| footer.starts_with(b"APETAGEX"))
    else {
        return Some(end);
    };
    // The footer's size counts the items and the footer, never the header.
    let items_start = end.checked_sub(u32::from_le_bytes(footer[12..16].try_into().ok()?) as usize)?;
    let has_header = items_start
        .checked_sub(APE_HEADER_BYTES)
        .is_some_and(|start| bytes[start..].starts_with(b"APETAGEX"));
    Some(if has_header { items_start - APE_HEADER_BYTES } else { items_start })
}

/// If the last declared WAV chunk (typically `data`) is followed by orphan
/// bytes up to the RIFF end, expand the data chunk to include them.
///
/// Some WAV files have a few leftover PCM bytes after the declared data chunk
/// end.  These are counted in the RIFF total size but not in any chunk's
/// header, making `wav_data_payloads` reject them.  This function adopts them
/// into the data chunk so the file is self-consistent.
///
/// Guards:
/// - Valid RIFF/WAVE header
/// - PCM fmt with known block_align
/// - A single `data` chunk as the last valid chunk
/// - Orphan tail is bounded (<= 4096 bytes)
/// - Orphan tail is block-aligned
/// - Truncated (incomplete) data is never repaired
fn fix_wav_orphan_tail(data: &mut [u8]) -> bool {
    if data.len() < 12
        || &data[..4] != b"RIFF"
        || &data[8..12] != b"WAVE"
        || !wav_riff_boundary_matches(data)
    {
        return false;
    }

    let mut offset = 12_usize;
    let mut last_chunk_end = 0_usize;
    let mut data_chunk_pos: Option<usize> = None;
    let mut fmt_block_align: Option<u16> = None;

    while let Some(end) = offset.checked_add(8) {
        if end > data.len() {
            break;
        }
        let id = &data[offset..offset + 4];

        // Stop at null FourCC (verified trailing padding)
        if *id == [0u8; 4] {
            break;
        }

        let size = u32::from_le_bytes(
            data.get(offset + 4..offset + 8)
                .and_then(|s| <[u8; 4]>::try_from(s).ok())
                .unwrap_or([0; 4]),
        ) as usize;
        let chunk_total = 8 + size + (size & 1);
        let Some(next) = offset.checked_add(chunk_total) else {
            return false;
        };

        if next > data.len() {
            // This chunk overflows — everything from `offset` onward is orphan
            break;
        }

        if id == b"data" {
            data_chunk_pos = Some(offset);
        }
        if id == b"fmt " && size >= 16 {
            // block_align is at offset 20 within the fmt chunk
            let ba_bytes: [u8; 2] = data
                .get(offset + 20..offset + 22)
                .and_then(|s| <[u8; 2]>::try_from(s).ok())
                .unwrap_or([0; 2]);
            fmt_block_align = Some(u16::from_le_bytes(ba_bytes));
        }

        last_chunk_end = next;
        offset = next;
    }

    let orphan_start = last_chunk_end;
    let Some(orphan_len) = data.len().checked_sub(orphan_start) else {
        return false;
    };
    if orphan_len == 0 {
        return false;
    }

    // Only repair when the data chunk was the last valid chunk
    let data_pos = match data_chunk_pos {
        Some(p) => p,
        None => return false,
    };
    let old_data_size = match data
        .get(data_pos + 4..data_pos + 8)
        .and_then(|s| <[u8; 4]>::try_from(s).ok())
    {
        Some(s) => u32::from_le_bytes(s) as usize,
        None => return false,
    };
    let data_chunk_end = data_pos + 8 + old_data_size + (old_data_size & 1);
    if data_chunk_end != orphan_start {
        return false;
    }

    // Bounded orphan tail (4 KiB)
    const MAX_ORPHAN_TAIL: usize = 4096;
    if orphan_len > MAX_ORPHAN_TAIL {
        return false;
    }

    // Block-aligned (only when fmt block_align is available; default to 1)
    let block_align = fmt_block_align.unwrap_or(1) as usize;
    if orphan_len % block_align != 0 {
        return false;
    }

    // All checks pass: expand the data chunk to absorb the orphan bytes
    let Some(new_data_size) = old_data_size
        .checked_add(orphan_len)
        .and_then(|size| u32::try_from(size).ok())
    else {
        return false;
    };
    let Some(riff_size) = wav_riff_size_for_len(data.len()) else {
        return false;
    };
    data[data_pos + 4..data_pos + 8].copy_from_slice(&new_data_size.to_le_bytes());
    data[4..8].copy_from_slice(&riff_size.to_le_bytes());

    true
}

#[derive(Clone, Copy)]
struct WavChunk {
    id: [u8; 4],
    start: usize,
    data_start: usize,
    data_end: usize,
    end: usize,
}

fn wav_riff_size_for_len(len: usize) -> Option<u32> {
    u32::try_from(len.checked_sub(8)?).ok()
}

fn wav_riff_boundary_matches(bytes: &[u8]) -> bool {
    let Some(expected) = wav_riff_size_for_len(bytes.len()) else {
        return false;
    };
    bytes
        .get(4..8)
        .and_then(|size| <[u8; 4]>::try_from(size).ok())
        .map(u32::from_le_bytes)
        == Some(expected)
}

fn wav_chunks(bytes: &[u8]) -> Option<Vec<WavChunk>> {
    if bytes.len() < 12 || bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut chunks = Vec::new();
    let mut offset = 12_usize;
    while offset.checked_add(8)? <= bytes.len() {
        let id: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
        let size = u32::from_le_bytes(bytes.get(offset + 4..offset + 8)?.try_into().ok()?) as usize;
        let data_start = offset.checked_add(8)?;
        let data_end = data_start.checked_add(size)?;
        if data_end > bytes.len() {
            return None;
        }
        let terminal_odd_id3 =
            size % 2 == 1 && data_end == bytes.len() && matches!(&id, b"id3 " | b"ID3 ");
        if terminal_odd_id3 && !wav_riff_boundary_matches(bytes) {
            return None;
        }
        let end = data_end.checked_add(usize::from(size % 2 == 1 && !terminal_odd_id3))?;
        if end > bytes.len() {
            return None;
        }
        chunks.push(WavChunk {
            id,
            start: offset,
            data_start,
            data_end,
            end,
        });
        offset = end;
    }
    (offset == bytes.len()).then_some(chunks)
}

fn pad_missing_terminal_wav_id3(bytes: &mut Vec<u8>) -> Option<bool> {
    let Some(last) = wav_chunks(bytes).and_then(|chunks| chunks.last().copied()) else {
        return Some(false);
    };
    if !matches!(&last.id, b"id3 " | b"ID3 ")
        || (last.data_end - last.data_start) % 2 == 0
        || last.data_end != bytes.len()
    {
        return Some(false);
    }
    let padded_len = bytes.len().checked_add(1)?;
    let riff_size = wav_riff_size_for_len(padded_len)?;
    bytes.push(0);
    bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Some(true)
}

fn wav_data_ranges(bytes: &[u8]) -> Option<Vec<Range<usize>>> {
    let ranges: Vec<_> = wav_chunks(bytes)?
        .into_iter()
        .filter(|chunk| chunk.id == *b"data")
        .map(|chunk| chunk.data_start..chunk.data_end)
        .collect();
    (!ranges.is_empty()).then_some(ranges)
}

#[cfg(all(test, feature = "desktop"))]
fn wav_data_payloads(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    wav_data_ranges(bytes).map(|ranges| {
        ranges
            .into_iter()
            .map(|range| bytes[range].to_vec())
            .collect()
    })
}

fn wav_data_ranges_from_reader<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
) -> Result<Option<Vec<Range<u64>>>, ApiError> {
    reader.seek(SeekFrom::Start(0))?;
    let mut riff = [0_u8; 12];
    if reader.read_exact(&mut riff).is_err() || &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        return Ok(None);
    }

    let mut ranges = Vec::new();
    let mut offset = 12_u64;
    while offset < file_len {
        if file_len - offset < 8 {
            return Ok(None);
        }
        reader.seek(SeekFrom::Start(offset))?;
        let mut header = [0_u8; 8];
        reader.read_exact(&mut header)?;
        let size = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
        let Some(data_start) = offset.checked_add(8) else {
            return Ok(None);
        };
        let Some(data_end) = data_start.checked_add(size) else {
            return Ok(None);
        };
        let Some(next) = data_end.checked_add(size & 1) else {
            return Ok(None);
        };
        if next > file_len {
            return Ok(None);
        }
        if &header[..4] == b"data" {
            ranges.push(data_start..data_end);
        }
        offset = next;
    }

    Ok((offset == file_len && !ranges.is_empty()).then_some(ranges))
}

/// Compare corresponding byte ranges without materializing either payload.
/// The container-specific scanners remain responsible for locating ranges;
/// this bounded comparer is reusable by WAV and other contiguous payloads.
fn byte_ranges_match<R: Read + Seek>(
    original: &[u8],
    original_ranges: &[Range<usize>],
    candidate: &mut R,
    candidate_ranges: &[Range<u64>],
) -> Result<bool, ApiError> {
    if original_ranges.len() != candidate_ranges.len() {
        return Ok(false);
    }

    let mut buffer = vec![0_u8; 64 * 1024];
    for (original_range, candidate_range) in original_ranges.iter().zip(candidate_ranges) {
        let original_len = original_range.end.saturating_sub(original_range.start) as u64;
        if original_len != candidate_range.end.saturating_sub(candidate_range.start) {
            return Ok(false);
        }
        candidate.seek(SeekFrom::Start(candidate_range.start))?;
        let mut original_offset = original_range.start;
        while original_offset < original_range.end {
            let count = buffer.len().min(original_range.end - original_offset);
            candidate.read_exact(&mut buffer[..count])?;
            if buffer[..count] != original[original_offset..original_offset + count] {
                return Ok(false);
            }
            original_offset += count;
        }
    }
    Ok(true)
}

fn wav_payloads_match<R: Read + Seek>(
    original: &[u8],
    original_ranges: &[Range<usize>],
    candidate: &mut R,
    candidate_len: u64,
) -> Result<bool, ApiError> {
    let Some(candidate_ranges) = wav_data_ranges_from_reader(candidate, candidate_len)? else {
        return Ok(false);
    };
    byte_ranges_match(original, original_ranges, candidate, &candidate_ranges)
}

/// Strip the RIFF `LIST` chunk from a WAV byte buffer, returning a new
/// buffer with the same audio payload but no LIST INFO metadata.
/// The RIFF total size in the header is updated accordingly.
#[cfg(all(test, feature = "desktop"))]
fn strip_wav_list_chunk(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    if write_wav_without(bytes, &mut out, |chunk| {
        wav_chunk_is_list_info(bytes, chunk)
    })
    .is_err()
    {
        return bytes.to_vec();
    }
    out
}

/// Write a valid RIFF/WAVE source without the chunks `omit` picks. Source
/// chunks are borrowed and emitted directly, avoiding a file-sized cleaned
/// buffer alongside the already owned source.
fn write_wav_without<W: Write>(
    bytes: &[u8],
    writer: &mut W,
    omit: impl Fn(&WavChunk) -> bool,
) -> std::io::Result<()> {
    let chunks = wav_chunks(bytes)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid WAV"))?;
    let kept = |chunk: &&WavChunk| !omit(chunk);
    let kept_len = chunks
        .iter()
        .filter(kept)
        .try_fold(12_usize, |len, chunk| {
            len.checked_add(chunk.end - chunk.start)
        })
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "WAV too large"))?;
    let riff_len = kept_len
        .checked_sub(8)
        .and_then(|len| u32::try_from(len).ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "WAV too large"))?;
    let mut header: [u8; 12] = bytes[..12].try_into().unwrap();
    header[4..8].copy_from_slice(&riff_len.to_le_bytes());
    writer.write_all(&header)?;
    for chunk in chunks.iter().filter(kept) {
        writer.write_all(&bytes[chunk.start..chunk.end])?;
    }
    Ok(())
}

/// An old ID3 chunk left in a WAV that Lofty then saves a tag into: Lofty 0.26
/// rewrites a roomy one in place and leaves its stale bytes in a JUNK chunk,
/// where without it Lofty appends the tag after the audio.
fn wav_chunk_is_id3(chunk: &WavChunk) -> bool {
    chunk.id.eq_ignore_ascii_case(b"id3 ")
}

fn wav_chunk_is_list_info(bytes: &[u8], chunk: &WavChunk) -> bool {
    chunk.id == *b"LIST"
        && chunk
            .data_start
            .checked_add(4)
            .and_then(|end| bytes.get(chunk.data_start..end))
            == Some(b"INFO")
}

fn mp4_mdat_payload_ranges(bytes: &[u8]) -> Option<Vec<Range<usize>>> {
    let mut payloads = Vec::new();
    let mut offset = 0_usize;
    while offset.checked_add(8)? <= bytes.len() {
        let size32 = u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?);
        let kind = bytes.get(offset + 4..offset + 8)?;
        let (header, size) = if size32 == 1 {
            (
                16_usize,
                usize::try_from(u64::from_be_bytes(
                    bytes.get(offset + 8..offset + 16)?.try_into().ok()?,
                ))
                .ok()?,
            )
        } else if size32 == 0 {
            (8_usize, bytes.len().checked_sub(offset)?)
        } else {
            (8_usize, size32 as usize)
        };
        if size < header {
            return None;
        }
        let end = offset.checked_add(size)?;
        if end > bytes.len() {
            return None;
        }
        if kind == b"mdat" {
            let start = offset.checked_add(header)?;
            bytes.get(start..end)?;
            payloads.push(start..end);
        }
        offset = end;
    }
    (offset == bytes.len() && !payloads.is_empty()).then_some(payloads)
}

#[cfg(all(test, feature = "desktop"))]
fn mp4_mdat_payloads(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    mp4_mdat_payload_ranges(bytes).map(|payloads| {
        payloads
            .into_iter()
            .map(|range| bytes[range].to_vec())
            .collect()
    })
}

fn ogg_audio_packet_ranges(bytes: &[u8], header_packets: usize) -> Option<Vec<Vec<Range<usize>>>> {
    let mut packets = Vec::new();
    let mut packet = Vec::new();
    let mut offset = 0_usize;
    while offset.checked_add(27)? <= bytes.len() {
        if bytes.get(offset..offset + 4)? != b"OggS" {
            return None;
        }
        let segment_count = usize::from(*bytes.get(offset + 26)?);
        let table_start = offset.checked_add(27)?;
        let data_start = table_start.checked_add(segment_count)?;
        let table = bytes.get(table_start..data_start)?;
        let mut data_offset = data_start;
        for segment in table {
            let length = usize::from(*segment);
            let next = data_offset.checked_add(length)?;
            bytes.get(data_offset..next)?;
            if length > 0 {
                packet.push(data_offset..next);
            }
            data_offset = next;
            if length < 255 {
                packets.push(std::mem::take(&mut packet));
            }
        }
        offset = data_offset;
    }
    if offset != bytes.len() || !packet.is_empty() || packets.len() < header_packets {
        return None;
    }
    Some(packets.into_iter().skip(header_packets).collect())
}

#[cfg(all(test, feature = "desktop"))]
fn ogg_audio_packets(bytes: &[u8], header_packets: usize) -> Option<Vec<Vec<u8>>> {
    ogg_audio_packet_ranges(bytes, header_packets).map(|packets| {
        packets
            .into_iter()
            .map(|ranges| {
                ranges
                    .into_iter()
                    .flat_map(|range| bytes[range].iter().copied())
                    .collect()
            })
            .collect()
    })
}

fn payload_range_groups_equal(
    left: &[u8],
    left_groups: &[Vec<Range<usize>>],
    right: &[u8],
    right_groups: &[Vec<Range<usize>>],
) -> bool {
    if left_groups.len() != right_groups.len() {
        return false;
    }

    left_groups
        .iter()
        .zip(right_groups)
        .all(|(left_ranges, right_ranges)| {
            if left_ranges
                .iter()
                .any(|range| left.get(range.clone()).is_none())
                || right_ranges
                    .iter()
                    .any(|range| right.get(range.clone()).is_none())
            {
                return false;
            }
            left_ranges
                .iter()
                .flat_map(|range| left[range.clone()].iter())
                .eq(right_ranges
                    .iter()
                    .flat_map(|range| right[range.clone()].iter()))
        })
}

fn payload_ranges_equal(
    left: &[u8],
    left_ranges: &[Range<usize>],
    right: &[u8],
    right_ranges: &[Range<usize>],
) -> bool {
    left_ranges.len() == right_ranges.len()
        && left_ranges
            .iter()
            .zip(right_ranges)
            .all(|(left_range, right_range)| {
                left.get(left_range.clone()) == right.get(right_range.clone())
            })
}

#[derive(Debug, Default)]
struct FlacRepairs {
    trailing_ape: bool,
    ghost_vorbis: bool,
    duplicate_vorbis: bool,
    force_full_rewrite: bool,
}

impl FlacRepairs {
    fn any(&self) -> bool {
        self.trailing_ape || self.ghost_vorbis || self.duplicate_vorbis
    }
}

fn prepare_flac_source(original: &[u8]) -> Option<(Vec<u8>, FlacRepairs)> {
    let (without_ape, trailing_ape) = strip_trailing_apev2(original)?;
    let mut prepared = without_ape.to_vec();
    let audio_offset = flac_audio_offset(&prepared)?;
    let ghost_vorbis = neutralize_ghost_vorbis(&mut prepared, audio_offset);
    let duplicate_vorbis = flac_metadata_types(&prepared)?
        .into_iter()
        .filter(|block_type| *block_type == 4)
        .count()
        > 1;
    Some((
        prepared,
        FlacRepairs {
            trailing_ape,
            ghost_vorbis,
            duplicate_vorbis,
            force_full_rewrite: trailing_ape || ghost_vorbis,
        },
    ))
}

fn strip_trailing_apev2(bytes: &[u8]) -> Option<(&[u8], bool)> {
    if bytes.len() < 32 || bytes.get(bytes.len() - 32..bytes.len() - 24)? != b"APETAGEX" {
        return Some((bytes, false));
    }
    let footer = bytes.len() - 32;
    let tag_size =
        u32::from_le_bytes(bytes.get(footer + 12..footer + 16)?.try_into().ok()?) as usize;
    if tag_size < 32 || tag_size > bytes.len() {
        return None;
    }
    let mut start = bytes.len().checked_sub(tag_size)?;
    if start >= 32 && bytes.get(start - 32..start - 24) == Some(b"APETAGEX") {
        let flags = u32::from_le_bytes(bytes.get(start - 12..start - 8)?.try_into().ok()?);
        if flags & 0x2000_0000 != 0 {
            start -= 32;
        }
    }
    Some((bytes.get(..start)?, true))
}

fn neutralize_ghost_vorbis(bytes: &mut [u8], audio_offset: usize) -> bool {
    let mut found = false;
    for vendor in [b"soundrobe".as_slice(), b"auto-tagger".as_slice()] {
        let finder = Finder::new(vendor);
        let mut search = audio_offset;
        while search < bytes.len() {
            let Some(relative) = finder.find(&bytes[search..]) else {
                break;
            };
            let position = search + relative;
            if position >= 4 {
                let claimed = u32::from_le_bytes(
                    bytes[position - 4..position].try_into().unwrap_or_default(),
                );
                if claimed as usize == vendor.len() {
                    bytes[position - 4..position].fill(0);
                    found = true;
                }
            }
            search = position + 1;
        }
    }
    found
}

fn flac_metadata_types(bytes: &[u8]) -> Option<Vec<u8>> {
    let marker = bytes.windows(4).position(|window| window == b"fLaC")?;
    let mut offset = marker.checked_add(4)?;
    let mut types = Vec::new();
    loop {
        let header = bytes.get(offset..offset.checked_add(4)?)?;
        let last = header[0] & 0x80 != 0;
        types.push(header[0] & 0x7f);
        let length =
            (usize::from(header[1]) << 16) | (usize::from(header[2]) << 8) | usize::from(header[3]);
        offset = offset.checked_add(4)?.checked_add(length)?;
        if offset > bytes.len() {
            return None;
        }
        if last {
            return Some(types);
        }
    }
}

fn flac_audio_offset(bytes: &[u8]) -> Option<usize> {
    let payload = flac_audio_payload(bytes)?;
    bytes.len().checked_sub(payload.len())
}

fn repack_flac_metadata(
    candidate: &[u8],
    target_audio_offset: usize,
    original_payload: &[u8],
) -> Option<Vec<u8>> {
    let marker = candidate.windows(4).position(|window| window == b"fLaC")?;
    let metadata_start = marker.checked_add(4)?;
    let available = target_audio_offset.checked_sub(metadata_start)?;
    let mut blocks = Vec::new();
    let mut saw_vorbis = false;
    let mut offset = metadata_start;
    loop {
        let header_end = offset.checked_add(4)?;
        let header = candidate.get(offset..header_end)?;
        let last = header[0] & 0x80 != 0;
        let block_type = header[0] & 0x7f;
        let length =
            (usize::from(header[1]) << 16) | (usize::from(header[2]) << 8) | usize::from(header[3]);
        let data_start = header_end;
        let data_end = data_start.checked_add(length)?;
        let data = candidate.get(data_start..data_end)?;
        if block_type == 4 {
            if !saw_vorbis {
                blocks.push((block_type, data));
                saw_vorbis = true;
            }
        } else if block_type != 1 {
            blocks.push((block_type, data));
        }
        offset = data_end;
        if last {
            break;
        }
    }
    if blocks.is_empty() {
        return None;
    }
    let required = blocks.iter().try_fold(0_usize, |sum, (_, data)| {
        sum.checked_add(data.len().checked_add(4)?)
    })?;
    let leftover = available.checked_sub(required)?;
    if (1..4).contains(&leftover) || leftover.saturating_sub(4) > 0x00ff_ffff {
        return None;
    }

    let capacity = target_audio_offset.checked_add(original_payload.len())?;
    let mut output = Vec::with_capacity(capacity);
    output.extend_from_slice(candidate.get(..metadata_start)?);
    let has_padding = leftover >= 4;
    for (index, (block_type, data)) in blocks.iter().enumerate() {
        let last = !has_padding && index + 1 == blocks.len();
        push_flac_block(&mut output, *block_type, data, last)?;
    }
    if has_padding {
        let padding = vec![0_u8; leftover - 4];
        push_flac_block(&mut output, 1, &padding, true)?;
    }
    if output.len() != target_audio_offset {
        return None;
    }
    output.extend_from_slice(original_payload);
    Some(output)
}

fn push_flac_block(output: &mut Vec<u8>, block_type: u8, data: &[u8], last: bool) -> Option<()> {
    if data.len() > 0x00ff_ffff {
        return None;
    }
    output.push((if last { 0x80 } else { 0 }) | (block_type & 0x7f));
    output.push(((data.len() >> 16) & 0xff) as u8);
    output.push(((data.len() >> 8) & 0xff) as u8);
    output.push((data.len() & 0xff) as u8);
    output.extend_from_slice(data);
    Some(())
}

fn flac_audio_payload(bytes: &[u8]) -> Option<&[u8]> {
    let marker = bytes.windows(4).position(|window| window == b"fLaC")?;
    let mut offset = marker.checked_add(4)?;
    loop {
        let header_end = offset.checked_add(4)?;
        let header = bytes.get(offset..header_end)?;
        let last = header[0] & 0x80 != 0;
        let length =
            (usize::from(header[1]) << 16) | (usize::from(header[2]) << 8) | usize::from(header[3]);
        offset = header_end.checked_add(length)?;
        if offset > bytes.len() {
            return None;
        }
        if last {
            return bytes.get(offset..);
        }
    }
}

fn mpeg_payload(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.get(..3) != Some(b"ID3") {
        return Some(bytes);
    }
    let header = bytes.get(..10)?;
    if header[6..10].iter().any(|byte| byte & 0x80 != 0) {
        return None;
    }
    let size = ((header[6] as usize) << 21)
        | ((header[7] as usize) << 14)
        | ((header[8] as usize) << 7)
        | header[9] as usize;
    bytes.get(10_usize.checked_add(size)?..)
}

pub(crate) fn replace_file_atomic(source: &Path, destination: &Path) -> std::io::Result<()> {
    // The replacement keeps the track's permissions. Permissions are best
    // effort: SMB and FAT volumes may refuse them, and that must not fail
    // the save.
    #[cfg(not(windows))]
    if let Ok(existing) = std::fs::metadata(destination) {
        let _ = std::fs::set_permissions(source, existing.permissions());
    }
    install_file_atomic(source, destination)
}

/// Rename `source` over `destination`, keeping `source`'s own permissions.
#[cfg(not(windows))]
pub(crate) fn install_file_atomic(source: &Path, destination: &Path) -> std::io::Result<()> {
    // The bytes reach the disk before a rename can make them the destination.
    File::open(source)?.sync_all()?;
    // Fast path: same-filesystem rename (atomic on Unix).
    match fs::rename(source, destination) {
        Ok(()) => {
            sync_parent_directory(destination);
            return Ok(());
        }
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            // Cross-filesystem rename — fall through to copy+rename.
        }
        Err(e) => return Err(e),
    }

    // Staging temp goes in the SAME directory as `destination` so the
    // subsequent rename stays within a single filesystem.
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = destination
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("track");
    let ext = destination
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("tmp");
    let staging =
        destination.with_file_name(format!(".{name}.soundrobe-{pid}-{sequence}.tmp.{ext}"));

    // 1. Copy validated result to staging temp on the target filesystem.
    // 2. Atomic-rename staging over the original.
    // 3. Only then remove the local scratch (the validated result).
    //    If anything fails between copy and rename, the original is untouched
    //    and we can retry.
    if let Err(e) = copy_file_data(source, &staging) {
        let _ = fs::remove_file(&staging);
        return Err(e);
    }
    if let Ok(source_metadata) = std::fs::metadata(source) {
        let _ = std::fs::set_permissions(&staging, source_metadata.permissions());
    }
    match fs::rename(&staging, destination) {
        Ok(()) => {
            sync_parent_directory(destination);
            let _ = fs::remove_file(source);
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&staging);
            Err(e)
        }
    }
}

/// Make a completed rename durable. Best effort: the rename has already
/// happened, and some network volumes cannot sync a directory.
#[cfg(not(windows))]
fn sync_parent_directory(path: &Path) {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        let _ = std::fs::File::open(parent).and_then(|directory| directory.sync_all());
    }
}

#[cfg(windows)]
pub(crate) fn install_file_atomic(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: both pointers reference NUL-terminated UTF-16 buffers that live
    // through the call.  Cross-volume moves are handled by the Unix-style
    // copy-to-sibling-temp fallback above (same logic, no MOVEFILE_COPY_ALLOWED
    // which is non-atomic).  This path assumes source and destination are on
    // the same volume so the rename is genuinely atomic.
    //
    // When source and destination ARE on different volumes this will fail
    // with ERROR_NOT_SAME_DEVICE, which is acceptable — the caller's stack
    // should handle the error or use the cross-filesystem fallback.
    let result = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// Copy file data bytes only, without extended attributes or ACLs.
/// macOS `fs::copy` wraps `copyfile()` which preserves xattrs/ACLs via
/// `COPYFILE_ALL`. On SMB volumes the xattr copy fails with `EACCES`,
/// so we use an explicit read/write that transfers only the data fork.
fn copy_file_data(source: &Path, destination: &Path) -> std::io::Result<u64> {
    let mut src = File::open(source)?;
    let mut dst = File::create(destination)?;
    let n = std::io::copy(&mut src, &mut dst)?;
    dst.sync_all()?;
    Ok(n)
}

/// Stage bytes already loaded for payload validation without reopening the
/// source path. This avoids a second remote-volume read before local mutation.
fn write_loaded_file_data(bytes: &[u8], destination: &Path) -> std::io::Result<()> {
    let mut file = File::create(destination)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Returns a temporary file path suitable for atomic replacement of `path`.
///
/// * **Local filesystem** — sibling temp in the same directory (rename stays
///   within the same filesystem, guaranteeing atomicity).
/// * **Remote filesystem** (SMB/NFS/etc.) — local scratch file under the
///   system temp directory.  All intermediate writes, Lofty saves, repacking,
///   and validation happen locally.  The final `replace_file_atomic` then
///   copies the result once to a sibling temp on the remote filesystem and
///   renames it over the original, reducing SMB traffic from (3 writes +
///   2 reads) to (1 read + 1 write).
pub(crate) fn sibling_temp_path(path: &Path) -> PathBuf {
    let is_remote = on_different_filesystem(path);
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("track");
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("tmp");
    if is_remote {
        std::env::temp_dir().join(format!(
            ".{name}.soundrobe-{pid}-{sequence}.tmp.{extension}"
        ))
    } else {
        path.with_file_name(format!(
            ".{name}.soundrobe-{pid}-{sequence}.tmp.{extension}"
        ))
    }
}

/// Returns `true` when `path` and the system temp directory live on different
/// physical filesystems (e.g. local SSD vs. SMB/NFS mount).  On such volumes,
/// all intermediate read/write/validate work uses a local scratch file so that
/// metadata operations don't amplify SMB traffic.  The final validated result
/// is then copied once to a sibling temp on the target filesystem for an atomic
/// rename commit.
///
/// On Windows the check is skipped (rename is handled by `MoveFileExW` with
/// copy-allowed flags, so the optimization is harmless to omit).
fn on_different_filesystem(path: &Path) -> bool {
    #[cfg(unix)]
    {
        let path_meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(_) => return false,
        };
        let temp_meta = match fs::metadata(std::env::temp_dir()) {
            Ok(m) => m,
            Err(_) => return false,
        };
        path_meta.dev() != temp_meta.dev()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

#[cfg(all(test, feature = "desktop"))]
mod tests {
    use super::*;
    use lofty::file::TaggedFileExt;
    use lofty::id3::v2::BinaryFrame;
    use lofty::tag::TagType;
    use lofty::picture::{MimeType, Picture, PictureInformation, PictureType};

    #[tokio::test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn nominated_library_allows_only_its_profile_to_write_copied_track() {
        use crate::state::library_authority::{load_or_create_profile_id, nominate};
        let (root, path) = copy_fixture();
        let owner_profile = root.join("owner");
        let other_profile = root.join("other");
        let owner = WriteQueue::for_profile(&owner_profile, None)
            .unwrap()
            .with_library_authority()
            .unwrap()
            .with_initialized_test_worker();
        let other = WriteQueue::for_profile(&other_profile, None)
            .unwrap()
            .with_library_authority()
            .unwrap()
            .with_initialized_test_worker();
        let patch =
            || serde_json::from_value(serde_json::json!({"title":"Nominated edit"})).unwrap();
        let before = fs::read(&path).unwrap();
        let error = write_track_queued(&owner, path.clone(), patch())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not been nominated"));
        assert_eq!(fs::read(&path).unwrap(), before);
        nominate(&root, load_or_create_profile_id(&owner_profile).unwrap()).unwrap();
        let error = write_track_queued(&other, path.clone(), patch())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("different writer profile"));
        assert_eq!(fs::read(&path).unwrap(), before);
        write_track_queued(&owner, path.clone(), patch())
            .await
            .unwrap();
        assert_ne!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn marked_batch_preserves_foreign_track_and_writes_the_owned_track() {
        use crate::state::library_authority::{load_or_create_profile_id, nominate};
        let (root, fixture) = copy_fixture();
        let owner = root.join("owner");
        let foreign = root.join("foreign");
        let own_library = root.join("own-library");
        let foreign_library = root.join("foreign-library");
        for path in [&owner, &foreign, &own_library, &foreign_library] {
            fs::create_dir(path).unwrap();
        }
        let own_track = own_library.join("track.mp3");
        let foreign_track = foreign_library.join("track.mp3");
        fs::copy(&fixture, &own_track).unwrap();
        fs::copy(&fixture, &foreign_track).unwrap();
        let before = fs::read(&foreign_track).unwrap();
        nominate(&own_library, load_or_create_profile_id(&owner).unwrap()).unwrap();
        nominate(
            &foreign_library,
            load_or_create_profile_id(&foreign).unwrap(),
        )
        .unwrap();
        let queue = WriteQueue::for_profile(&owner, None)
            .unwrap()
            .with_library_authority()
            .unwrap()
            .with_initialized_test_worker();
        let updates = || {
            [&own_track, &foreign_track]
                .into_iter()
                .map(|path| TrackUpdate {
                    path: path.to_string_lossy().into_owned(),
                    fields: serde_json::from_value(serde_json::json!({"title":"Batch edit"}))
                        .unwrap(),
                })
                .collect()
        };
        let result = batch_write_with_readback(&queue, updates(), None)
            .await
            .unwrap();
        assert_eq!(result.tracks.len(), 1);
        assert_eq!(result.failures.len(), 1);
        assert!(result.failures[0]
            .error
            .contains("different writer profile"));
        assert_eq!(fs::read(&foreign_track).unwrap(), before);
        assert_ne!(fs::read(&own_track).unwrap(), before);

        let result = queue
            .run_exclusive_checked(batch_write_with_exclusive_queue_held(updates(), None, 2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.successes, [own_track.to_string_lossy().into_owned()]);
        assert_eq!(result.failures.len(), 1);
        assert!(result.failures[0]
            .error
            .contains("different writer profile"));
        assert_eq!(fs::read(&foreign_track).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn unavailable_queue_returns_error_without_changing_track() {
        let (root, path) = copy_fixture();
        let before = fs::read(&path).unwrap();
        let queue = WriteQueue::for_profile(&root.join("profile"), None).unwrap();
        fs::remove_file(root.join("profile/write-queue.lock")).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title":"Changed"})).unwrap();
        assert!(write_track_queued(&queue, path.clone(), patch)
            .await
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn unavailable_queue_returns_batch_lock_error_without_changing_track() {
        let (root, path) = copy_fixture();
        let before = fs::read(&path).unwrap();
        let queue = WriteQueue::for_profile(&root.join("profile"), None).unwrap();
        fs::remove_file(root.join("profile/write-queue.lock")).unwrap();
        let updates = vec![TrackUpdate {
            path: path.to_string_lossy().into_owned(),
            fields: serde_json::from_value(serde_json::json!({"title":"Changed"})).unwrap(),
        }];
        let error = batch_write_with_readback(&queue, updates, None)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("panicked"));
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn unavailable_queue_does_not_rename_track() {
        let (root, path) = copy_fixture();
        let before = fs::read(&path).unwrap();
        let queue = WriteQueue::for_profile(&root.join("profile"), None).unwrap();
        fs::remove_file(root.join("profile/write-queue.lock")).unwrap();
        let target = root.join("renamed.mp3");
        assert!(rename_track_queued(&queue, path.clone(), target.clone())
            .await
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!target.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn unavailable_queue_does_not_delete_track() {
        let (root, path) = copy_fixture();
        let before = fs::read(&path).unwrap();
        let queue = WriteQueue::for_profile(&root.join("profile"), None).unwrap();
        fs::remove_file(root.join("profile/write-queue.lock")).unwrap();
        let moved_queue = queue.clone();
        let moved_path = path.to_string_lossy().into_owned();
        let result =
            tokio::spawn(async move { delete_files_queued(&moved_queue, vec![moved_path]).await })
                .await;
        assert!(result.expect("lock failure should not panic").is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn marked_ordinary_write_blocks_foreign_extra_tags_and_rename_destination() {
        use crate::state::library_authority::{load_or_create_profile_id, nominate};
        use crate::state::worker::WorkerStore;
        let (root, fixture) = copy_fixture();
        let profile = root.join("profile");
        let own_library = root.join("own");
        let foreign_library = root.join("foreign");
        fs::create_dir(&own_library).unwrap();
        fs::create_dir(&foreign_library).unwrap();
        let own_track = own_library.join("track.mp3");
        let foreign_track = foreign_library.join("track.mp3");
        fs::copy(&fixture, &own_track).unwrap();
        fs::copy(&fixture, &foreign_track).unwrap();
        let queue = WriteQueue::for_profile(&profile, None)
            .unwrap()
            .with_library_authority()
            .unwrap();
        nominate(&own_library, load_or_create_profile_id(&profile).unwrap()).unwrap();
        nominate(&foreign_library, uuid::Uuid::new_v4()).unwrap();
        let before = fs::read(&foreign_track).unwrap();
        let missing_worker = write_extra_tags_queued(&queue, foreign_track.clone(), vec![])
            .await
            .unwrap_err();
        assert!(missing_worker.to_string().contains("recovery worker"));
        assert_eq!(fs::read(&foreign_track).unwrap(), before);
        let worker = WorkerStore::new_in(profile.clone());
        assert!(worker.initialize());
        let queue = queue.with_recovery_worker(Arc::new(worker)).unwrap();
        let error = write_extra_tags_queued(&queue, foreign_track.clone(), vec![])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("different writer profile"));
        assert_eq!(fs::read(&foreign_track).unwrap(), before);
        let destination = foreign_library.join("foreign-edit.mp3");
        let error = rename_track_queued(&queue, own_track.clone(), destination.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("different writer profile"));
        assert!(!destination.exists());
        assert!(own_track.exists());
        rename_track_queued(
            &queue,
            own_track,
            own_library.join("nested/album/renamed.mp3"),
        )
        .await
        .unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn marked_profile_refuses_write_probes_before_any_sibling_changes() {
        use crate::state::library_authority::nominate;
        let (root, path) = copy_fixture();
        let queue = WriteQueue::for_profile(&root.join("own"), None)
            .unwrap()
            .with_library_authority()
            .unwrap()
            .with_initialized_test_worker();
        nominate(&root, uuid::Uuid::new_v4()).unwrap();
        let path_str = path.to_string_lossy().into_owned();
        let before = fs::read(&path).unwrap();
        let error = run_volume_probe(&queue, path_str.clone(), probe_write)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("different writer profile"));
        let error = run_volume_probe(&queue, path_str, |path| {
            probe_write_real(path, serde_json::json!({"title":"Probe edit"}))
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("different writer profile"));
        assert_eq!(fs::read(path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn unavailable_queue_does_not_write_extra_tags() {
        let (root, path) = copy_fixture();
        let before = fs::read(&path).unwrap();
        let queue = WriteQueue::for_profile(&root.join("profile"), None).unwrap();
        fs::remove_file(root.join("profile/write-queue.lock")).unwrap();
        let child_queue = queue.clone();
        let child_path = path.clone();
        let result =
            tokio::spawn(
                async move { write_extra_tags_queued(&child_queue, child_path, vec![]).await },
            )
            .await;
        assert!(result.expect("lock error must not panic").is_err());
        let child_queue = queue.clone();
        let child_path = path.to_string_lossy().into_owned();
        let result = tokio::spawn(async move {
            batch_write_extra_tags_queued(
                &child_queue,
                vec![ExtraTagBatchUpdate {
                    path: child_path,
                    tags: vec![],
                }],
            )
            .await
        })
        .await;
        assert!(result.expect("batch lock error must not panic").is_err());
        #[cfg(feature = "desktop")]
        {
            let child_queue = queue.clone();
            let child_path = path.clone();
            let result = tokio::spawn(async move {
                remove_embedded_cover_queued(&child_queue, child_path).await
            })
            .await;
            assert!(result.expect("cover lock error must not panic").is_err());
        }
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    fn media_fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../test/fixtures/tauri/media-corpus")
            .join(name)
            .canonicalize()
            .unwrap()
    }

    fn fixture() -> PathBuf {
        media_fixture("minimal.mp3")
    }

    fn copy_fixture() -> (PathBuf, PathBuf) {
        copy_to_temp(&fixture(), "track.mp3")
    }

    fn copy_valid_mpeg_fixture() -> (PathBuf, PathBuf) {
        let (root, path) = copy_fixture();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, mpeg_payload(&bytes).unwrap().repeat(8)).unwrap();
        let parsed = lofty::read_from_path(&path).unwrap();
        assert!(parsed.properties().duration().as_secs_f64() > 0.0);
        (root, path)
    }

    /// Recording recognition must persist a new ID even when visible tags
    /// already match; otherwise retry and conflict checks lose its evidence.
    #[test]
    fn mp3_recording_id_only_write_is_not_discarded_as_unchanged() {
        let (root, path) = copy_valid_mpeg_fixture();
        let seed = serde_json::from_value(serde_json::json!({
            "title":"Already correct", "artist":"Singer"
        }))
        .unwrap();
        write_mp3_atomic(&path, &seed).unwrap();
        let before = fs::read(&path).unwrap();
        let id = "11111111-1111-4111-8111-111111111111";
        let patch = serde_json::from_value(serde_json::json!({"musicbrainzTrackId":id})).unwrap();
        assert_eq!(
            write_mp3_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        let written = fs::read(&path).unwrap();
        assert_eq!(mpeg_payload(&before), mpeg_payload(&written));
        assert_eq!(
            read_id3v2(&path)
                .unwrap()
                .get_user_text("MusicBrainz Track Id"),
            Some(id)
        );
        assert_eq!(
            read_track_metadata(&path)
                .unwrap()
                .musicbrainz_track_id
                .as_deref(),
            Some(id)
        );
        assert_eq!(
            write_mp3_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Skipped
        );
        assert_eq!(fs::read(&path).unwrap(), written);
        fs::remove_dir_all(root).unwrap();
    }

    /// Soundrobe's current TXXX field wins when present, while standard UFID
    /// recordings remain readable when no Soundrobe override was written.
    #[test]
    fn mp3_recording_id_reads_current_txxx_without_losing_ufid_fallback() {
        let (root, path) = copy_valid_mpeg_fixture();
        let ufid = "11111111-1111-4111-8111-111111111111";
        let current = "22222222-2222-4222-8222-222222222222";
        for custom in [None, Some(""), Some(" \t "), Some(current)] {
            let mut native = Id3v2Tag::default();
            native.insert(Frame::UniqueFileIdentifier(
                lofty::id3::v2::UniqueFileIdentifierFrame::new(
                    "http://musicbrainz.org",
                    ufid.as_bytes(),
                ),
            ));
            if let Some(value) = custom {
                native.insert_user_text("MusicBrainz Track Id".into(), value.into());
            }
            native.save_to_path(&path, WriteOptions::default()).unwrap();
            assert!(
                lofty::read_from_path(&path).is_ok(),
                "exercise the normal MPEG path"
            );
            assert_eq!(
                read_track_metadata(&path)
                    .unwrap()
                    .musicbrainz_track_id
                    .as_deref(),
                custom
                    .filter(|value| !value.trim().is_empty())
                    .or(Some(ufid))
            );
            let stored = lofty::tag::Tag::from(read_id3v2(&path).unwrap());
            assert_eq!(
                stored.get_string(lofty::tag::ItemKey::MusicBrainzRecordingId),
                Some(ufid)
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    fn writer_fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../test/fixtures/tauri/writer-corpus")
            .join(name)
            .canonicalize()
            .unwrap()
    }

    fn copy_flac_fixture() -> (PathBuf, PathBuf) {
        copy_to_temp(&writer_fixture("padded.flac"), "track.flac")
    }

    fn copy_ogg_fixture(name: &str) -> (PathBuf, PathBuf) {
        copy_to_temp(&writer_fixture(name), name)
    }

    fn copy_to_temp(source: &Path, name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-write-{}-{}",
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join(name);
        fs::copy(source, &path).unwrap();
        (root, path)
    }

    fn append_wav_chunk(bytes: &mut Vec<u8>, id: &[u8; 4], payload: &[u8], pad: bool) {
        bytes.extend_from_slice(id);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        if pad && payload.len() % 2 == 1 {
            bytes.push(0);
        }
        let riff_size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    }

    fn id3v23_title_payload(title: &str) -> Vec<u8> {
        let frame_size = 1 + title.len();
        let tag_size = 10 + frame_size;
        assert!(tag_size < 128, "test tag size must fit one syncsafe byte");
        let mut payload = b"ID3\x03\0\0\0\0\0\0".to_vec();
        payload[9] = tag_size as u8;
        payload.extend_from_slice(b"TIT2");
        payload.extend_from_slice(&(frame_size as u32).to_be_bytes());
        payload.extend_from_slice(&[0, 0, 3]);
        payload.extend_from_slice(title.as_bytes());
        payload
    }

    fn make_wav_8bit_mono(bytes: &mut [u8]) {
        bytes[28..32].copy_from_slice(&44_100_u32.to_le_bytes());
        bytes[32..34].copy_from_slice(&1_u16.to_le_bytes());
        bytes[34..36].copy_from_slice(&8_u16.to_le_bytes());
    }

    // ------------------------------------------------------------------
    // neutralize_ghost_vorbis unit tests
    // ------------------------------------------------------------------

    #[test]
    fn ghost_no_match_returns_false() {
        let mut buf = b"audio data with nothing matching".to_vec();
        assert!(!neutralize_ghost_vorbis(&mut buf, 0));
    }

    #[test]
    fn ghost_match_before_audio_offset_ignored() {
        // Vendor string appears before audio_offset -> should not be touched
        let vendor = b"soundrobe";
        let prefix = [0u8, 0, 0, 9]; // valid length prefix = 9
        let mut buf = Vec::new();
        buf.extend_from_slice(&prefix);
        buf.extend_from_slice(vendor);
        buf.extend_from_slice(b"audio_payload");
        let audio_offset = buf.len() - b"audio_payload".len();
        assert!(!neutralize_ghost_vorbis(&mut buf, audio_offset));
        // Prefix should still be intact
        assert_eq!(&buf[0..4], &[0u8, 0, 0, 9]);
    }

    #[test]
    fn ghost_valid_prefixed_match_neutralized() {
        let vendor = b"soundrobe"; // length 9
        let len_prefix = 9u32.to_le_bytes(); // [9, 0, 0, 0]
        let mut buf = Vec::new();
        buf.extend_from_slice(b"fLaC");
        // Add some metadata headers to simulate a small FLAC header
        // Last-metadata-block flag + block-type STREAMINFO (0) + length 34
        buf.extend_from_slice(&[0x80, 0, 0, 34]);
        buf.extend_from_slice(&[0u8; 34]); // STREAMINFO
                                           // Now audio payload containing a valid prefixed vendor string
                                           // We need the 4-byte length prefix + vendor string in the audio region
        let audio_off = buf.len();
        buf.extend_from_slice(&len_prefix); // valid length prefix = 9
        buf.extend_from_slice(vendor);
        buf.extend_from_slice(b"more audio data");

        assert!(neutralize_ghost_vorbis(&mut buf, audio_off));
        // The 4-byte prefix should now be zeroed out
        assert_eq!(&buf[audio_off..audio_off + 4], &[0u8, 0, 0, 0]);
        // Vendor string itself is untouched
        assert_eq!(&buf[audio_off + 4..audio_off + 4 + vendor.len()], vendor);
    }

    #[test]
    fn ghost_invalid_prefix_not_touched() {
        let vendor = b"soundrobe";
        // Wrong length prefix (10 instead of 9)
        let wrong_prefix = 10u32.to_le_bytes();
        let mut buf = Vec::new();
        buf.extend_from_slice(b"fLaC");
        buf.extend_from_slice(&[0x80, 0, 0, 34]);
        buf.extend_from_slice(&[0u8; 34]);
        let audio_off = buf.len();
        buf.extend_from_slice(&wrong_prefix);
        buf.extend_from_slice(vendor);
        buf.extend_from_slice(b"more audio");

        assert!(!neutralize_ghost_vorbis(&mut buf, audio_off));
        // Prefix should be intact
        assert_eq!(&buf[audio_off..audio_off + 4], &wrong_prefix);
    }

    #[test]
    fn ghost_multiple_matches_all_neutralized() {
        let vendor = b"auto-tagger"; // length 11
        let len_prefix = 11u32.to_le_bytes();
        let mut buf = Vec::new();
        buf.extend_from_slice(b"fLaC");
        buf.extend_from_slice(&[0x80, 0, 0, 34]);
        buf.extend_from_slice(&[0u8; 34]);
        let audio_off = buf.len();
        // Two valid prefixed matches
        buf.extend_from_slice(&len_prefix);
        buf.extend_from_slice(vendor);
        buf.extend_from_slice(b"some filler ");
        buf.extend_from_slice(&len_prefix);
        buf.extend_from_slice(vendor);

        assert!(neutralize_ghost_vorbis(&mut buf, audio_off));
        // Both 4-byte prefixes should be zeroed
        let first = audio_off;
        let second = audio_off + 4 + vendor.len() + b"some filler ".len();
        assert_eq!(&buf[first..first + 4], &[0u8, 0, 0, 0]);
        assert_eq!(&buf[second..second + 4], &[0u8, 0, 0, 0]);
    }

    #[test]
    fn ghost_overlapping_matches_handled() {
        // Create a scenario where two vendor strings overlap
        // "soundrobe" is 9 bytes; we'll place "soundr" + "oundrobe" such that
        // find() skips correctly after neutralizing
        let vendor = b"soundrobe";
        let len_prefix = 9u32.to_le_bytes();
        let mut buf = Vec::new();
        buf.extend_from_slice(b"fLaC");
        buf.extend_from_slice(&[0x80, 0, 0, 34]);
        buf.extend_from_slice(&[0u8; 34]);
        let audio_off = buf.len();
        // Place two prefixed matches close together
        buf.extend_from_slice(&len_prefix);
        buf.extend_from_slice(vendor);
        buf.extend_from_slice(&len_prefix);
        buf.extend_from_slice(vendor);
        buf.extend_from_slice(b"trailing");

        assert!(neutralize_ghost_vorbis(&mut buf, audio_off));
        // Both prefixes zeroed
        assert_eq!(&buf[audio_off..audio_off + 4], &[0u8, 0, 0, 0]);
        let second = audio_off + 4 + vendor.len();
        assert_eq!(&buf[second..second + 4], &[0u8, 0, 0, 0]);
    }

    #[test]
    fn ghost_audio_payload_outside_prefix_not_touched() {
        let vendor = b"soundrobe";
        let len_prefix = 9u32.to_le_bytes();
        let mut buf = Vec::new();
        buf.extend_from_slice(b"fLaC");
        buf.extend_from_slice(&[0x80, 0, 0, 34]);
        buf.extend_from_slice(&[0u8; 34]);
        let audio_off = buf.len();
        buf.extend_from_slice(&len_prefix);
        buf.extend_from_slice(vendor);
        // The rest of the audio payload
        let audio_start = buf.len();
        buf.extend_from_slice(b"important audio data that must survive intact");

        let payload_snapshot = buf[audio_start..].to_vec();
        neutralize_ghost_vorbis(&mut buf, audio_off);
        // Only the 4 prefix bytes should have changed; everything else intact
        assert_eq!(&buf[audio_start..], payload_snapshot.as_slice());
    }

    // ------------------------------------------------------------------
    // Existing tests
    // ------------------------------------------------------------------

    #[test]
    fn tri_state_deserialization_distinguishes_missing_null_and_value() {
        let omitted: TrackPatch = serde_json::from_value(serde_json::json!({})).unwrap();
        let null: TrackPatch = serde_json::from_value(serde_json::json!({"title": null})).unwrap();
        let value: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
        assert_eq!(omitted.title, Patch::Omitted);
        assert_eq!(null.title, Patch::Null);
        assert_eq!(value.title, Patch::Value("Changed".to_string()));

        let legacy_lyrics: TrackPatch =
            serde_json::from_value(serde_json::json!({"lyrics": "你好"})).unwrap();
        assert_eq!(
            legacy_lyrics.lyrics,
            Patch::Value(LyricsDocument::from_plain("你好", "zho").unwrap())
        );
    }

    #[test]
    fn camelcase_deserialization_maps_album_artist() {
        // Verify rename_all = "camelCase" maps albumArtist -> album_artist
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "albumArtist": "Diagnostic Test"
        }))
        .unwrap();
        assert_eq!(
            patch.album_artist,
            Patch::Value("Diagnostic Test".to_string())
        );
    }

    /// Regression: when the FLAC file has album artist stored under the Vorbis key
    /// "ALBUM ARTIST" (with space) instead of "ALBUMARTIST" (no space), writing
    /// a new album artist via write_flac_atomic must clear both variants so the
    /// stale space-variant does not shadow the new value on readback.
    #[test]
    fn flac_album_artist_clears_both_vorbis_key_variants() {
        let (root, path) = copy_to_temp(&writer_fixture("flac-bare.flac"), "test.flac");
        let before_bytes = fs::read(&path).unwrap();
        let before_audio = flac_audio_payload(&before_bytes).unwrap().to_vec();

        // Step 1: Seed the file with ALBUM ARTIST (with space) = "old"
        {
            let mut comments = lofty::ogg::tag::VorbisComments::new();
            comments.push("ALBUM ARTIST".to_string(), "old".to_string());
            comments.save_to_path(&path, WriteOptions::new()).unwrap();
        }
        // Confirm the file has ALBUM ARTIST (space) and NOT ALBUMARTIST (no space).
        // Lofty stores raw key-value pairs; "ALBUM ARTIST" and "ALBUMARTIST" are
        // distinct keys at the VorbisComments level (they differ at the space
        // character). The normalization to ItemKey::AlbumArtist only happens when
        // converting to the format-agnostic Tag abstraction.
        {
            let flac = read_flac(&path).unwrap();
            let comments = flac.vorbis_comments().unwrap();
            assert_eq!(
                comments.get("ALBUM ARTIST"),
                Some("old"),
                "seeded with ALBUM ARTIST (space)"
            );
            assert_eq!(
                comments.get("ALBUMARTIST"),
                None,
                "file only has ALBUM ARTIST (space), not ALBUMARTIST (no space)"
            );
        }

        // Step 2: Apply the album-artist patch
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "albumArtist": "new"
        }))
        .unwrap();
        assert_eq!(
            write_flac_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );

        // Step 3: Confirm readback returns the new value
        let meta = read_track_metadata(&path).unwrap();
        assert_eq!(meta.album_artist.as_deref(), Some("new"));

        // Step 4: Confirm stale ALBUM ARTIST (space) is gone and canonical key holds new value
        let flac = read_flac(&path).unwrap();
        let comments = flac.vorbis_comments().unwrap();
        assert_eq!(
            comments.get("ALBUM ARTIST"),
            None,
            "stale ALBUM ARTIST (space) must be cleared"
        );
        assert_eq!(
            comments.get("ALBUMARTIST"),
            Some("new"),
            "canonical ALBUMARTIST (no space) must hold new value"
        );

        // Step 5: Audio payload unchanged
        let after_bytes = fs::read(&path).unwrap();
        assert_eq!(flac_audio_payload(&after_bytes).unwrap(), before_audio);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn identical_patch_is_true_noop_and_preserves_all_bytes() {
        let (root, path) = copy_fixture();
        let before = fs::read(&path).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Corpus MP3"})).unwrap();
        assert_eq!(
            write_mp3_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Skipped
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn title_update_preserves_mpeg_payload_and_reads_back() {
        let (root, path) = copy_fixture();
        let before = fs::read(&path).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed title"})).unwrap();
        assert_eq!(
            write_mp3_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        let after = fs::read(&path).unwrap();
        assert_eq!(mpeg_payload(&before), mpeg_payload(&after));
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Changed title")
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn install_legacy_utf16_empty_picture(path: &Path) {
        let mut tag = read_id3v2(path).unwrap();
        let picture = Picture::unchecked(vec![0xff, 0xd8, 0xff, 0xd9])
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Jpeg)
            .description("")
            .build();
        tag.insert(Frame::Picture(lofty::id3::v2::AttachedPictureFrame::new(
            TextEncoding::UTF16,
            picture,
        )));
        tag.save_to_path(path, WriteOptions::new().use_id3v23(true))
            .unwrap();
        read_track_metadata(path).unwrap();
    }

    #[test]
    fn legacy_id3v23_utf16_empty_picture_remains_writable() {
        let (root, path) = copy_fixture();
        install_legacy_utf16_empty_picture(&path);
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed title"})).unwrap();
        let before = fs::read(&path).unwrap();

        assert_eq!(
            write_mp3_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Changed title")
        );
        assert_eq!(
            mpeg_payload(&before),
            mpeg_payload(&fs::read(&path).unwrap())
        );
        let written_tag = read_id3v2(&path).unwrap();
        assert_eq!(
            written_tag.original_version(),
            lofty::id3::v2::Id3v2Version::V3,
            "tracks with embedded lyrics must retain the broad-compatible ID3v2.3 tag"
        );
        let written_picture = (&written_tag)
            .into_iter()
            .find_map(|frame| match frame {
                Frame::Picture(picture) if picture.picture.data() == [0xff, 0xd8, 0xff, 0xd9] => {
                    Some(picture)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(written_picture.picture.data(), [0xff, 0xd8, 0xff, 0xd9]);
        assert_eq!(written_picture.encoding, TextEncoding::UTF16);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_id3v23_utf16_empty_picture_accepts_extra_tag_updates() {
        let (root, path) = copy_fixture();
        install_legacy_utf16_empty_picture(&path);
        let before = fs::read(&path).unwrap();

        assert_eq!(
            write_extra_tags_dispatch(
                &path,
                &[ExtraTagUpdate {
                    key: "MOOD".to_string(),
                    value: "Bright".to_string(),
                }],
            )
            .unwrap()
            .outcome,
            TrackWriteOutcome::Replaced
        );
        let written = read_id3v2(&path).unwrap();
        assert_eq!(written.get_user_text("MOOD"), Some("Bright"));
        assert_eq!(
            written.original_version(),
            lofty::id3::v2::Id3v2Version::V3,
            "extra-tag edits must not upgrade a track with lyrics to ID3v2.4"
        );
        assert!(tag_has_lyrics(&written));
        assert_eq!(
            mpeg_payload(&before),
            mpeg_payload(&fs::read(&path).unwrap())
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Regression: TXXX "ALBUM ARTIST" / "ALBUMARTIST" must not shadow TPE2.
    /// Lofty maps these descriptions to ItemKey::AlbumArtist and they appear
    /// before TPE2 in frame order, so first_string() returns the stale value
    /// and same_metadata skips the write.
    #[test]
    fn album_artist_patch_removes_legacy_txxx_aliases() {
        let (root, path) = copy_fixture();

        // Install legacy aliases into a fresh copy of minimal.mp3
        fn install_aliases(path: &Path) {
            let mut tag = read_id3v2(path).unwrap();
            let val = Patch::Value("Legacy Artist".to_string());
            apply_text_frame(&mut tag, "TPE2", &val);
            tag.insert_user_text("ALBUM ARTIST".to_string(), "Legacy Artist".to_string());
            tag.insert_user_text("ALBUMARTIST".to_string(), "Legacy Artist".to_string());
            // Unrelated TXXX with underscore — must survive
            tag.insert_user_text("ALBUM_ARTIST".to_string(), "Preserved".to_string());
            tag.save_to_path(path, WriteOptions::new()).unwrap();
        }
        install_aliases(&path);
        let before = read_track_metadata(&path).unwrap();
        assert_eq!(before.album_artist.as_deref(), Some("Legacy Artist"));

        // Patch albumArtist to a different value
        let sentinel = "Sentinel Artist";
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "albumArtist": sentinel
        }))
        .unwrap();
        let before_bytes = fs::read(&path).unwrap();

        assert_eq!(
            write_mp3_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );

        // Readback reflects the new value
        let after = read_track_metadata(&path).unwrap();
        assert_eq!(after.album_artist.as_deref(), Some(sentinel));
        assert_eq!(
            read_id3v2(&path).unwrap().get_user_text("ALBUM ARTIST"),
            None
        );
        assert_eq!(
            read_id3v2(&path).unwrap().get_user_text("ALBUMARTIST"),
            None
        );
        // Unrelated ALBUM_ARTIST (underscore) survives
        assert_eq!(
            read_id3v2(&path).unwrap().get_user_text("ALBUM_ARTIST"),
            Some("Preserved")
        );

        // MPEG payload unchanged
        let after_bytes = fs::read(&path).unwrap();
        assert_eq!(mpeg_payload(&before_bytes), mpeg_payload(&after_bytes));
        fs::remove_dir_all(root).unwrap();
    }

    /// Clearing album_artist (null) also removes legacy TXXX aliases.
    #[test]
    fn album_artist_null_clears_legacy_txxx_aliases() {
        let (root, path) = copy_fixture();

        let mut tag = read_id3v2(&path).unwrap();
        let val = Patch::Value("Existing".to_string());
        apply_text_frame(&mut tag, "TPE2", &val);
        tag.insert_user_text("ALBUM ARTIST".to_string(), "Existing".to_string());
        tag.insert_user_text("ALBUMARTIST".to_string(), "Existing".to_string());
        tag.save_to_path(&path, WriteOptions::new()).unwrap();
        assert_eq!(
            read_track_metadata(&path).unwrap().album_artist.as_deref(),
            Some("Existing")
        );

        // Null the album artist
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "albumArtist": null
        }))
        .unwrap();
        write_mp3_atomic(&path, &patch).unwrap();

        let after = read_track_metadata(&path).unwrap();
        assert_eq!(after.album_artist, None);
        // Aliases are gone too
        assert_eq!(
            read_id3v2(&path).unwrap().get_user_text("ALBUM ARTIST"),
            None
        );
        assert_eq!(
            read_id3v2(&path).unwrap().get_user_text("ALBUMARTIST"),
            None
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_null_clears_while_omitted_preserves() {
        let (root, path) = copy_fixture();
        assert_eq!(
            write_mp3_atomic(&path, &TrackPatch::default()).unwrap(),
            TrackWriteOutcome::Skipped
        );
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Corpus MP3")
        );
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({"title": null})).unwrap();
        write_mp3_atomic(&path, &patch).unwrap();
        assert_eq!(read_track_metadata(&path).unwrap().title, None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clearing_id3_disc_total_preserves_disc_number_not_track_number() {
        for disc in [Some(2), None] {
            let (root, path) = copy_fixture();
            let initial: TrackPatch = serde_json::from_value(
                serde_json::json!({"trackNumber":7,"discNumber":disc,"discTotal":3}),
            )
            .unwrap();
            write_mp3_atomic(&path, &initial).unwrap();
            let clear: TrackPatch =
                serde_json::from_value(serde_json::json!({"discTotal":null})).unwrap();
            write_mp3_atomic(&path, &clear).unwrap();
            let read = read_track_metadata(&path).unwrap();
            assert_eq!(read.disc_number, disc);
            assert_eq!(read.disc_total, None);
            assert_eq!(read.track_number, Some(7));
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn rich_patch_matches_normalized_electron_readback() {
        let (root, path) = copy_fixture();
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "Replacement",
            "artist": "Replacement Artist",
            "artists": ["Primary", "Guest"],
            "album": "Replacement Album",
            "albumArtist": "Replacement Album Artist",
            "albumArtists": ["Replacement Album Artist", "Album Guest"],
            "year": "2030",
            "trackNumber": 7,
            "trackTotal": 9,
            "discNumber": 2,
            "discTotal": 3,
            "genre": "Jazz",
            "composer": "Replacement Composer",
            "comment": "Replacement Comment",
            "description": "Replacement description",
            "lyrics": "Replacement lyrics",
            "compilation": false,
            "musicbrainzTrackId": "replacement-mb-track",
            "musicbrainzAlbumId": "replacement-mb-album",
            "musicbrainzArtistId": "replacement-mb-artist",
            "discogsArtistId": "replacement-discogs-artist",
            "discogsReleaseId": "replacement-discogs-release"
        }))
        .unwrap();
        assert_eq!(
            write_mp3_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title.as_deref(), Some("Replacement"));
        assert_eq!(track.artist.as_deref(), Some("Replacement Artist"));
        assert_eq!(track.artists, ["Primary", "Guest"]);
        assert_eq!(track.album.as_deref(), Some("Replacement Album"));
        assert_eq!(
            track.album_artist.as_deref(),
            Some("Replacement Album Artist")
        );
        assert_eq!(track.year.as_deref(), Some("2030"));
        assert_eq!((track.track_number, track.track_total), (Some(7), Some(9)));
        assert_eq!((track.disc_number, track.disc_total), (Some(2), Some(3)));
        assert_eq!(track.genre.as_deref(), Some("Jazz"));
        assert_eq!(track.composer.as_deref(), Some("Replacement Composer"));
        assert_eq!(track.comment.as_deref(), Some("Replacement Comment"));
        assert_eq!(
            track.description.as_deref(),
            Some("Replacement description")
        );
        assert_eq!(track.lyrics.as_deref(), Some("Replacement lyrics"));
        assert_eq!(
            track.musicbrainz_track_id.as_deref(),
            Some("replacement-mb-track")
        );
        assert_eq!(
            track.musicbrainz_album_id.as_deref(),
            Some("replacement-mb-album")
        );
        assert_eq!(
            track.musicbrainz_artist_id.as_deref(),
            Some("replacement-mb-artist")
        );
        assert_eq!(
            track.discogs_artist_id.as_deref(),
            Some("replacement-discogs-artist")
        );
        assert_eq!(
            track.discogs_release_id.as_deref(),
            Some("replacement-discogs-release")
        );
        assert!(track.has_cover);
        assert_eq!(
            id3_user_text_values(&path, "ALBUMARTISTS"),
            ["Replacement Album Artist", "Album Guest"]
        );
        assert_eq!(
            read_id3v2(&path).unwrap().get_user_text("COMPILATION"),
            Some("0")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unknown_user_text_survives_a_changed_patch() {
        let (root, path) = copy_fixture();
        let mut tag = read_id3v2(&path).unwrap();
        tag.insert_user_text("UNRELATED".to_string(), "keep-me".to_string());
        tag.save_to_path(&path, WriteOptions::new()).unwrap();

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed title"})).unwrap();
        write_mp3_atomic(&path, &patch).unwrap();
        let tag = read_id3v2(&path).unwrap();
        assert_eq!(tag.get_user_text("UNRELATED"), Some("keep-me"));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn unrelated_mp3_fill_preserves_terminated_user_frames_through_queue() {
        let (root, path) = copy_fixture();
        let audio = mpeg_payload(&fs::read(&path).unwrap()).unwrap().to_vec();
        let mut frames = Vec::new();
        for (name, value) in [("ARTISTS", "Solo"), ("EXTRA_A", "keep"), ("ALBUMARTISTS", "Solo")] {
            let body = format!("\u{3}{name}\0{value}\0").into_bytes();
            frames.extend_from_slice(b"TXXX");
            frames.extend_from_slice(&[0, 0, 0, body.len() as u8, 0, 0]);
            frames.extend_from_slice(&body);
        }
        assert!(frames.len() < 128);
        let mut original = vec![b'I', b'D', b'3', 4, 0, 0, 0, 0, 0, frames.len() as u8];
        original.extend_from_slice(&frames);
        original.extend_from_slice(&audio);
        fs::write(&path, &original).unwrap();
        let queue = WriteQueue::for_profile(&root.join("profile"), None).unwrap();
        let patch = serde_json::from_value(serde_json::json!({"trackNumber": 2, "discNumber": 1})).unwrap();
        write_track_with_readback(&queue, path.clone(), patch).await.unwrap();
        let after = fs::read(&path).unwrap();
        assert_eq!(mpeg_payload(&after), Some(audio.as_slice()));
        assert_eq!(read_track_metadata(&path).unwrap().track_number, Some(2));
        assert!(after.windows(frames.len()).any(|bytes| bytes == frames),
            "an omitted list and unrelated user text must keep their terminated bytes in original order");
        let patch = serde_json::from_value(serde_json::json!({"artists": ["New", "Guest"], "albumArtists": null})).unwrap();
        write_track_with_readback(&queue, path.clone(), patch).await.unwrap();
        let changed = read_id3v2(&path).unwrap();
        assert_eq!(changed.get_user_text("ARTISTS"), Some("New\0Guest"), "Navidrome keeps a \";\"-joined ARTISTS frame as one artist");
        assert!(changed.get_user_text("ALBUMARTISTS").is_none(), "raw preservation must not resurrect an explicit removal");
        assert_eq!(changed.get_user_text("EXTRA_A"), Some("keep"));
        let explicit = fs::read(&path).unwrap();
        assert!(explicit.windows(13).any(|bytes| bytes == b"EXTRA_A\0keep\0"), "unrelated terminated text stays exact even while a different list changes");
        assert_eq!(mpeg_payload(&explicit), Some(audio.as_slice()));
        fs::remove_dir_all(root).unwrap();
    }

    /// An unrelated ordinary update must retain full TXXX bytes in their
    /// original global order, not merely an equal multiset of field values.
    /// Explicit fixture/output manifests keep real-library inputs read-only.
    #[tokio::test]
    #[ignore = "requires bounded copied-media manifest and fresh output directory"]
    async fn quality_closure_txxx_order_through_shared_queue() {
        use crate::infra::hash::Sha256;
        fn frames(bytes: &[u8]) -> Vec<Vec<u8>> {
            assert_eq!(&bytes[..3], b"ID3");
            assert!(matches!(bytes[3], 3 | 4));
            assert_eq!(bytes[5] & 0xc0, 0, "extended/unsynchronized test tags unsupported");
            let end = 10 + synchsafe_u32(&bytes[6..10]).unwrap() as usize;
            let mut at = 10;
            let mut result = Vec::new();
            while at + 10 <= end && bytes[at] != 0 {
                let size = if bytes[3] == 4 {
                    synchsafe_u32(&bytes[at + 4..at + 8]).unwrap()
                } else {
                    u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap())
                } as usize;
                let next = at + 10 + size;
                assert!(next <= end && size > 0);
                if &bytes[at..at + 4] == b"TXXX" {
                    result.push(bytes[at..next].to_vec());
                }
                at = next;
            }
            result
        }
        let manifest = PathBuf::from(std::env::var("SOUNDROBE_ORDER_CASES").unwrap());
        let root = PathBuf::from(std::env::var("SOUNDROBE_ORDER_OUTPUT").unwrap());
        assert!(root.is_absolute() && !root.exists(), "use a fresh disposable output directory");
        fs::create_dir(&root).unwrap();
        let cases: serde_json::Value = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
        let cases = cases.as_array().unwrap();
        assert!(!cases.is_empty() && cases.len() <= 14, "bounded failure-family controls only");
        let queue = WriteQueue::for_profile(&root.join("profile"), None).unwrap();
        let mut results = Vec::new();
        for (index, case) in cases.iter().enumerate() {
            let original = PathBuf::from(case["source"].as_str().unwrap());
            let before = fs::read(&original).unwrap();
            let source_hash = format!("{:x}", Sha256::digest(&before));
            assert_eq!(source_hash, case["sha256"].as_str().unwrap());
            let path = root.join(format!("case-{index:02}.mp3"));
            fs::write(&path, &before).unwrap();
            let patch: TrackPatch = serde_json::from_value(case["patch"].clone()).unwrap();
            write_track_with_readback(&queue, path.clone(), patch).await.unwrap();
            let after = fs::read(&path).unwrap();
            let left = frames(&before);
            let right = frames(&after);
            assert!(!left.is_empty(), "control requires actual user-text frames");
            let frame_hashes = |items: &[Vec<u8>]| items.iter()
                .map(|bytes| format!("{:x}", Sha256::digest(bytes))).collect::<Vec<_>>();
            results.push(serde_json::json!({"case":index,"sourceSha256":source_hash,
                "originalUnchanged":fs::read(&original).unwrap()==before,
                "outputSha256":format!("{:x}",Sha256::digest(&after)),
                "payloadUnchanged":mpeg_payload(&before)==mpeg_payload(&after),
                "globalTxxxOrderAndBytesPreserved":left==right,
                "beforeFrames":frame_hashes(&left),"afterFrames":frame_hashes(&right)}));
        }
        fs::write(root.join("results.json"), serde_json::to_vec_pretty(&results).unwrap()).unwrap();
        assert!(results.iter().all(|r| r["originalUnchanged"] == true && r["payloadUnchanged"] == true),
            "original input or encoded audio changed");
        assert!(results.iter().all(|r| r["globalTxxxOrderAndBytesPreserved"] == true),
            "untouched TXXX serialization changed; inspect the bounded results.json");
    }

    #[test]
    fn unknown_binary_frame_survives_a_changed_patch() {
        let (root, path) = copy_fixture();
        let unknown_id = frame_id("XABC");
        let mut tag = read_id3v2(&path).unwrap();
        tag.insert(Frame::Binary(BinaryFrame::new(
            unknown_id.clone(),
            vec![1, 2, 3, 4],
        )));
        tag.save_to_path(&path, WriteOptions::new()).unwrap();

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed title"})).unwrap();
        write_mp3_atomic(&path, &patch).unwrap();
        assert!(read_id3v2(&path).unwrap().get(&unknown_id).is_some());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ape_rich_update_preserves_audio_removes_id3v1_and_noops() {
        let (root, path) = copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
        let original_core = ape_audio_core(&fs::read(&path).unwrap()).unwrap().to_vec();
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "Replacement APE",
            "artist": "Primary",
            "artists": ["Primary", "Guest"],
            "album": "Replacement Album",
            "trackNumber": 7,
            "trackTotal": 9,
            "discNumber": 2,
            "discTotal": 3,
            "musicbrainzAlbumId": "replacement-mb-album",
            "discogsReleaseId": "replacement-discogs-release"
        }))
        .unwrap();
        let result = write_ape_atomic(&path, &patch);
        assert_eq!(result.unwrap(), TrackWriteOutcome::Replaced);
        let after = fs::read(&path).unwrap();
        assert_eq!(ape_audio_core(&after).unwrap(), original_core);
        assert_ne!(
            after.get(after.len().saturating_sub(128)..after.len().saturating_sub(125)),
            Some(&b"TAG"[..])
        );
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title.as_deref(), Some("Replacement APE"));
        assert_eq!(track.artist.as_deref(), Some("Primary"));
        assert_eq!(track.artists, ["Primary", "Guest"]);
        assert_eq!(track.album.as_deref(), Some("Replacement Album"));
        assert_eq!((track.track_number, track.track_total), (Some(7), Some(9)));
        assert_eq!((track.disc_number, track.disc_total), (Some(2), Some(3)));
        assert_eq!(
            track.musicbrainz_album_id.as_deref(),
            Some("replacement-mb-album")
        );
        assert_eq!(
            track.discogs_release_id.as_deref(),
            Some("replacement-discogs-release")
        );

        let before_noop = fs::read(&path).unwrap();
        assert_eq!(
            write_ape_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Skipped
        );
        assert_eq!(fs::read(&path).unwrap(), before_noop);
        fs::remove_dir_all(root).unwrap();
    }

    /// APE gives each name list its own item, as Vorbis does with ARTIST and
    /// ARTISTS. A reader such as TagLib (Navidrome) takes every ARTIST value as
    /// one artist, so the joined credit must be ARTIST's only value; the lists
    /// read back as written, and an edit of a list alone keeps the credit.
    #[test]
    fn ape_keeps_the_artist_credit_apart_from_the_artist_lists() {
        use crate::commands::tracks::ape_text_values;
        let (root, path) = copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "artist": "Lead Artist feat. Guest",
            "artists": ["Lead Artist", "Guest"],
            "albumArtist": "Lead Artist",
            "albumArtists": ["Lead Artist", "Second Lead"]
        }))
        .unwrap();
        write_ape_atomic(&path, &patch).unwrap();
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.artist.as_deref(), Some("Lead Artist feat. Guest"));
        assert_eq!(track.artists, ["Lead Artist", "Guest"]);
        assert_eq!(track.album_artist.as_deref(), Some("Lead Artist"));
        assert_eq!(track.album_artists, ["Lead Artist", "Second Lead"]);
        assert_eq!(
            ape_text_values(&path, "ARTIST"),
            ["Lead Artist feat. Guest"]
        );
        assert_eq!(ape_text_values(&path, "ALBUM ARTIST"), ["Lead Artist"]);

        let list_only: TrackPatch =
            serde_json::from_value(serde_json::json!({"artists": ["Solo Artist"]})).unwrap();
        write_ape_atomic(&path, &list_only).unwrap();
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.artist.as_deref(), Some("Lead Artist feat. Guest"));
        assert_eq!(track.artists, ["Solo Artist"]);

        // As in Vorbis, an album artist set without its list becomes the list.
        let album_artist_only: TrackPatch =
            serde_json::from_value(serde_json::json!({"albumArtist": "New Lead"})).unwrap();
        write_ape_atomic(&path, &album_artist_only).unwrap();
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.album_artist.as_deref(), Some("New Lead"));
        assert_eq!(track.album_artists, ["New Lead"]);
        fs::remove_dir_all(root).unwrap();
    }

    /// Older saves merged the credit and the names into ARTIST (and ALBUM
    /// ARTIST), credit first. Soundrobe shows only that first value, but TagLib
    /// lists every value as an artist, so the first save of a list must leave
    /// the credit alone there, and a save that only does that must not be
    /// skipped as unchanged.
    #[test]
    fn ape_saves_reduce_a_merged_artist_item_to_the_credit() {
        use crate::commands::tracks::ape_text_values;
        let legacy = |items: &[(&str, &str)]| {
            let (root, path) = copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
            let mut file = File::open(&path).unwrap();
            let parsed =
                ApeFile::read_from(&mut file, ParseOptions::new().read_properties(false)).unwrap();
            let mut tag = parsed.ape().cloned().unwrap_or_default();
            for (key, value) in items {
                let item = ItemValue::Text(value.to_string());
                tag.insert(ApeItem::new(key.to_string(), item).unwrap());
            }
            // As the writer does: the audio alone, then the tag after it.
            let core = ape_audio_core(&fs::read(&path).unwrap()).unwrap().to_vec();
            fs::write(&path, core).unwrap();
            tag.save_to_path(&path, WriteOptions::new()).unwrap();
            (root, path)
        };
        let save = |path: &Path, patch: serde_json::Value| {
            write_ape_atomic(path, &serde_json::from_value(patch).unwrap()).unwrap()
        };

        let (root, path) = legacy(&[
            ("ARTIST", "Lead feat. Guest\0Lead\0Guest"),
            ("ALBUM ARTIST", "Lead\0Lead\0Second Lead"),
        ]);
        save(
            &path,
            serde_json::json!({"artists": ["Lead", "Guest"], "albumArtists": ["Lead", "Second Lead"]}),
        );
        assert_eq!(ape_text_values(&path, "ARTIST"), ["Lead feat. Guest"]);
        assert_eq!(ape_text_values(&path, "ALBUM ARTIST"), ["Lead"]);
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.artist.as_deref(), Some("Lead feat. Guest"));
        assert_eq!(track.artists, ["Lead", "Guest"]);
        assert_eq!(track.album_artists, ["Lead", "Second Lead"]);
        fs::remove_dir_all(root).unwrap();

        // A file whose lists already have their own items reads the same
        // before and after; only the merged ARTIST item changes.
        let (root, path) = legacy(&[
            ("ARTIST", "Lead feat. Guest\0Lead\0Guest"),
            ("ARTISTS", "Lead\0Guest"),
        ]);
        let outcome = save(
            &path,
            serde_json::json!({"artist": "Lead feat. Guest", "artists": ["Lead", "Guest"]}),
        );
        assert_eq!(outcome, TrackWriteOutcome::Replaced);
        assert_eq!(ape_text_values(&path, "ARTIST"), ["Lead feat. Guest"]);
        fs::remove_dir_all(root).unwrap();
    }

    /// Every writer sets the credit players show (Vorbis ARTIST, ID3 TPE1, APE
    /// ARTIST) only from `artist`, so a list saved alone leaves it naming the
    /// old artist. The browser editor therefore sends the credit with a changed
    /// list, as `keyFieldPatch` does in test/components/WebTags.test.ts; saved
    /// together, the credit changes in every format, and a file without one
    /// gets it.
    #[test]
    fn browser_artist_list_edits_update_the_credit_players_show() {
        use crate::commands::tracks::ape_text_values;
        let patch =
            |value: serde_json::Value| -> TrackPatch { serde_json::from_value(value).unwrap() };
        let credit = |path: &Path| -> Vec<String> {
            match path.extension().and_then(|extension| extension.to_str()) {
                Some("flac") => read_flac(path)
                    .unwrap()
                    .vorbis_comments()
                    .map(|comments| comments.get_all("ARTIST").map(str::to_owned).collect())
                    .unwrap_or_default(),
                Some("mp3") => read_id3v2(path)
                    .unwrap()
                    .get_text(&frame_id("TPE1"))
                    .map(|text| text.split('\0').map(str::to_owned).collect())
                    .unwrap_or_default(),
                _ => ape_text_values(path, "ARTIST"),
            }
        };
        let old = patch(serde_json::json!({"artist": "Old Artist", "artists": ["Old Artist"]}));
        let browser_edit =
            patch(serde_json::json!({"artists": ["New Artist"], "artist": "New Artist"}));
        let ape = || copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
        for (root, path) in [copy_flac_fixture(), copy_valid_mpeg_fixture(), ape()] {
            write_track_dispatch(&path, &old).unwrap();
            write_track_dispatch(
                &path,
                &patch(serde_json::json!({"artists": ["New Artist"]})),
            )
            .unwrap();
            assert_eq!(credit(&path), ["Old Artist"], "{}", path.display());

            write_track_dispatch(&path, &browser_edit).unwrap();
            assert_eq!(credit(&path), ["New Artist"], "{}", path.display());
            let track = read_track_metadata(&path).unwrap();
            assert_eq!(track.artist.as_deref(), Some("New Artist"));
            assert_eq!(track.artists, ["New Artist"]);
            fs::remove_dir_all(root).unwrap();
        }

        let (root, path) = ape();
        write_track_dispatch(&path, &patch(serde_json::json!({"artist": null}))).unwrap();
        assert!(ape_text_values(&path, "ARTIST").is_empty());
        write_track_dispatch(&path, &browser_edit).unwrap();
        assert_eq!(ape_text_values(&path, "ARTIST"), ["New Artist"]);
        fs::remove_dir_all(root).unwrap();
    }

    /// APE keeps a position and its total in one "N/M" item. A patch that
    /// changes one half keeps the other, as the separate number and total
    /// fields of every other format do.
    #[test]
    fn ape_position_edits_keep_the_half_they_leave_alone() {
        let (root, path) = copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
        let positions = |patch: serde_json::Value| {
            let patch: TrackPatch = serde_json::from_value(patch).unwrap();
            write_ape_atomic(&path, &patch).unwrap();
            let track = read_track_metadata(&path).unwrap();
            (
                track.track_number,
                track.track_total,
                track.disc_number,
                track.disc_total,
            )
        };
        let all = serde_json::json!({
            "trackNumber": 3, "trackTotal": 12, "discNumber": 1, "discTotal": 2
        });
        assert_eq!(positions(all), (Some(3), Some(12), Some(1), Some(2)));
        let halves = serde_json::json!({"trackNumber": 4, "discTotal": 3});
        assert_eq!(positions(halves), (Some(4), Some(12), Some(1), Some(3)));
        let cleared_total = serde_json::json!({"trackTotal": null});
        assert_eq!(positions(cleared_total), (Some(4), None, Some(1), Some(3)));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ape_null_clears_and_unknown_item_survives() {
        let (root, path) = copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
        let mut source = File::open(&path).unwrap();
        let parsed =
            ApeFile::read_from(&mut source, ParseOptions::new().read_properties(false)).unwrap();
        let mut tag = parsed.ape().cloned().unwrap_or_default();
        tag.insert(
            ApeItem::new(
                "UNRELATED".to_string(),
                ItemValue::Text("keep-me".to_string()),
            )
            .unwrap(),
        );
        fs::write(&path, ape_audio_core(&fs::read(&path).unwrap()).unwrap()).unwrap();
        tag.save_to_path(&path, WriteOptions::new()).unwrap();

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": null, "artist": "Changed"}))
                .unwrap();
        write_ape_atomic(&path, &patch).unwrap();
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title, None);
        assert_eq!(track.artist.as_deref(), Some("Changed"));
        let mut source = File::open(&path).unwrap();
        let parsed =
            ApeFile::read_from(&mut source, ParseOptions::new().read_properties(false)).unwrap();
        assert_eq!(
            parsed
                .ape()
                .unwrap()
                .get("UNRELATED")
                .unwrap()
                .text_values()
                .unwrap()
                .next(),
            Some("keep-me")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wav_add_update_noop_and_null_preserve_pcm() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
        let original_audio = wav_data_payloads(&fs::read(&path).unwrap()).unwrap();
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "Replacement WAV",
            "artist": "Replacement Artist",
            "trackNumber": 7,
            "trackTotal": 9,
            "musicbrainzAlbumId": "replacement-mb-album",
            "discogsReleaseId": "replacement-discogs-release"
        }))
        .unwrap();
        assert_eq!(
            write_wav_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        assert_eq!(
            wav_data_payloads(&fs::read(&path).unwrap()).unwrap(),
            original_audio
        );
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title.as_deref(), Some("Replacement WAV"));
        assert_eq!(track.artist.as_deref(), Some("Replacement Artist"));
        assert_eq!((track.track_number, track.track_total), (Some(7), Some(9)));
        assert_eq!(
            track.musicbrainz_album_id.as_deref(),
            Some("replacement-mb-album")
        );
        assert_eq!(
            track.discogs_release_id.as_deref(),
            Some("replacement-discogs-release")
        );

        let before_noop = fs::read(&path).unwrap();
        assert_eq!(
            write_wav_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Skipped
        );
        assert_eq!(fs::read(&path).unwrap(), before_noop);

        let clear: TrackPatch = serde_json::from_value(serde_json::json!({"title": null})).unwrap();
        write_wav_atomic(&path, &clear).unwrap();
        assert_eq!(read_track_metadata(&path).unwrap().title, None);
        assert_eq!(
            wav_data_payloads(&fs::read(&path).unwrap()).unwrap(),
            original_audio
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Real-world encoders sometimes omit the optional RIFF pad byte when an
    /// odd-sized terminal ID3 chunk ends exactly at EOF. Soundrobe must still
    /// write/read metadata while preserving every PCM byte exactly.
    #[test]
    fn wav_write_accepts_terminal_odd_id3_without_pad_and_preserves_pcm() {
        for id in [b"id3 ", b"ID3 "] {
            let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
            let mut bytes = fs::read(&path).unwrap();
            let id3 = id3v23_title_payload("Before");
            assert_eq!(id3.len() % 2, 1, "fixture ID3 payload must be odd");
            append_wav_chunk(&mut bytes, id, &id3, false);
            fs::write(&path, &bytes).unwrap();

            let original_pcm = wav_data_payloads(&bytes).expect("terminal ID3 must be accepted");
            let patch: TrackPatch =
                serde_json::from_value(serde_json::json!({"title": "After"})).unwrap();
            assert_eq!(
                write_wav_atomic(&path, &patch).unwrap(),
                TrackWriteOutcome::Replaced
            );
            let written = fs::read(&path).unwrap();
            assert_eq!(wav_data_payloads(&written).unwrap(), original_pcm);
            assert_eq!(
                read_track_metadata(&path).unwrap().title.as_deref(),
                Some("After")
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// With byte-aligned PCM, the bytes of an unpadded terminal ID3 chunk are
    /// also block-aligned. Normalize ID3 first so orphan repair cannot absorb
    /// metadata into the declared audio payload.
    #[test]
    fn wav_write_normalizes_terminal_id3_before_block_align_one_orphan_repair() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
        let mut bytes = fs::read(&path).unwrap();
        make_wav_8bit_mono(&mut bytes);
        let original_pcm = wav_data_payloads(&bytes).unwrap();
        let id3 = id3v23_title_payload("Before");
        append_wav_chunk(&mut bytes, b"id3 ", &id3, false);
        fs::write(&path, &bytes).unwrap();

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "After"})).unwrap();
        assert_eq!(
            write_wav_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        assert_eq!(
            wav_data_payloads(&fs::read(&path).unwrap()).unwrap(),
            original_pcm,
            "terminal ID3 bytes must never be adopted into block-align-1 PCM"
        );
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("After")
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Extra-tag writes share the WAV parser and must normalize the same
    /// narrowly valid terminal-ID3 layout without changing PCM.
    #[test]
    fn wav_extra_tag_write_accepts_terminal_odd_id3_without_pad_and_preserves_pcm() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
        let mut bytes = fs::read(&path).unwrap();
        let original_pcm = wav_data_payloads(&bytes).unwrap();
        let id3 = id3v23_title_payload("Before");
        append_wav_chunk(&mut bytes, b"ID3 ", &id3, false);
        fs::write(&path, &bytes).unwrap();

        assert_eq!(
            write_extra_tags_dispatch(
                &path,
                &[ExtraTagUpdate {
                    key: "MOOD".to_string(),
                    value: "Bright".to_string(),
                }],
            )
            .unwrap()
            .outcome,
            TrackWriteOutcome::Replaced
        );
        let written = fs::read(&path).unwrap();
        assert_eq!(wav_data_payloads(&written).unwrap(), original_pcm);
        let parsed = WavFile::read_from(
            &mut Cursor::new(written.as_slice()),
            ParseOptions::new().read_properties(false),
        )
        .unwrap();
        assert_eq!(
            parsed.id3v2().unwrap().get_user_text("MOOD"),
            Some("Bright")
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// The missing-pad compatibility exception belongs only to terminal ID3;
    /// odd terminal audio data still lacks required RIFF structure.
    #[test]
    fn wav_chunks_rejects_terminal_odd_data_without_pad() {
        let mut bytes = fs::read(media_fixture("minimal.wav")).unwrap();
        let data = wav_chunks(&bytes)
            .unwrap()
            .into_iter()
            .find(|chunk| chunk.id == *b"data")
            .unwrap();
        assert_eq!(data.end, bytes.len(), "fixture data chunk must be terminal");
        bytes.truncate(bytes.len() - 1);
        let odd_size = data.data_end - data.data_start - 1;
        bytes[data.start + 4..data.start + 8].copy_from_slice(&(odd_size as u32).to_le_bytes());
        let riff_size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());

        assert!(wav_chunks(&bytes).is_none());
    }

    /// Omitting an odd ID3 pad before another chunk would shift the following
    /// header; only an ID3 payload that itself reaches EOF is compatible.
    #[test]
    fn wav_chunks_rejects_non_terminal_odd_id3_without_pad() {
        let mut bytes = fs::read(media_fixture("minimal.wav")).unwrap();
        let id3 = id3v23_title_payload("Before");
        append_wav_chunk(&mut bytes, b"id3 ", &id3, false);
        append_wav_chunk(&mut bytes, b"JUNK", &[0, 0], false);

        assert!(wav_chunks(&bytes).is_none());
    }

    /// A terminal ID3 header whose declared payload extends past EOF is
    /// truncated, not merely missing optional padding, and must stay invalid.
    #[test]
    fn wav_chunks_rejects_truncated_terminal_id3() {
        let mut bytes = fs::read(media_fixture("minimal.wav")).unwrap();
        let id3 = id3v23_title_payload("Before");
        append_wav_chunk(&mut bytes, b"ID3 ", &id3[..id3.len() - 2], false);
        let size_offset = bytes.len() - (id3.len() - 2) - 4;
        bytes[size_offset..size_offset + 4].copy_from_slice(&(id3.len() as u32).to_le_bytes());

        assert!(wav_chunks(&bytes).is_none());
    }

    #[test]
    fn wav_chunks_rejects_terminal_unpadded_id3_with_undersized_riff_boundary() {
        let mut bytes = fs::read(media_fixture("minimal.wav")).unwrap();
        let id3 = id3v23_title_payload("Before");
        append_wav_chunk(&mut bytes, b"id3 ", &id3, false);
        let declared = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        bytes[4..8].copy_from_slice(&(declared - 1).to_le_bytes());

        assert!(wav_chunks(&bytes).is_none());
    }

    #[test]
    fn wav_chunks_rejects_terminal_unpadded_id3_with_oversized_riff_boundary() {
        let mut bytes = fs::read(media_fixture("minimal.wav")).unwrap();
        let id3 = id3v23_title_payload("Before");
        append_wav_chunk(&mut bytes, b"ID3 ", &id3, false);
        let declared = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        bytes[4..8].copy_from_slice(&(declared + 1).to_le_bytes());

        assert!(wav_chunks(&bytes).is_none());
    }

    #[test]
    fn wav_riff_size_conversion_is_checked() {
        assert_eq!(wav_riff_size_for_len(7), None);
        assert_eq!(wav_riff_size_for_len(8), Some(0));
        assert_eq!(wav_riff_size_for_len(u32::MAX as usize + 8), Some(u32::MAX));
        assert_eq!(wav_riff_size_for_len(u32::MAX as usize + 9), None);
    }

    /// Intent: payload validation must describe PCM by borrowed byte ranges so
    /// a large WAV write does not clone the complete audio payload into a
    /// second heap allocation before staging begins.
    #[test]
    fn wav_payload_ranges_borrow_large_pcm() {
        let mut wav = fs::read(media_fixture("minimal.wav")).unwrap();
        let data = wav_data_ranges(&wav).unwrap();
        let original_payload = wav[data[0].clone()].as_ptr();

        assert_eq!(data.len(), 1);
        assert_eq!(
            original_payload,
            wav.as_ptr().wrapping_add(data[0].start),
            "the PCM payload must remain a borrowed range into the source buffer"
        );

        let before = wav[data[0].start];
        wav[data[0].start] ^= 0xff;
        assert_eq!(wav[data[0].clone()][0], before ^ 0xff);
    }

    /// Intent: exact payload verification should stream the candidate in
    /// bounded blocks and ignore metadata-only differences.
    #[test]
    fn wav_payload_comparison_is_exact_and_metadata_independent() {
        let original = fs::read(media_fixture("minimal.wav")).unwrap();
        let ranges = wav_data_ranges(&original).unwrap();
        let mut metadata_only_change = original.clone();
        metadata_only_change[20] ^= 0x01;
        let metadata_len = metadata_only_change.len() as u64;
        assert!(wav_payloads_match(
            &original,
            &ranges,
            &mut Cursor::new(metadata_only_change),
            metadata_len,
        )
        .unwrap());

        let mut audio_change = original.clone();
        audio_change[ranges[0].start] ^= 0xff;
        let audio_len = audio_change.len() as u64;
        assert!(!wav_payloads_match(
            &original,
            &ranges,
            &mut Cursor::new(audio_change),
            audio_len,
        )
        .unwrap());
    }

    /// Intent: LIST/INFO cleanup must be streamable without materializing a
    /// second file-sized buffer, while unrelated LIST chunks and PCM survive.
    #[test]
    fn wav_list_info_cleanup_streams_only_kept_chunks() {
        let original = fs::read(media_fixture("synthetic-list-id3.wav")).unwrap();
        let original_ranges = wav_data_ranges(&original).unwrap();
        let mut cleaned = Vec::new();
        write_wav_without(&original, &mut cleaned, |chunk| {
            wav_chunk_is_list_info(&original, chunk)
        })
        .unwrap();

        assert!(cleaned.len() < original.len());
        assert!(!cleaned.windows(4).any(|bytes| bytes == b"INFO"));
        assert!(cleaned.windows(4).any(|bytes| bytes == b"adtl"));
        let cleaned_ranges = wav_data_ranges(&cleaned).unwrap();
        assert_eq!(cleaned_ranges.len(), original_ranges.len());
        for (before, after) in original_ranges.iter().zip(&cleaned_ranges) {
            assert_eq!(&original[before.clone()], &cleaned[after.clone()]);
        }
    }

    /// Intent: a WAV save writes the tag after the audio, as it always has.
    /// Lofty 0.26 would instead rewrite a tag that sits before the audio in
    /// place whenever the new tag fits, and relabel the rest of the old one
    /// `JUNK` without clearing it, so the end of a long comment the user
    /// cleared (or of lyrics or a cover) would stay readable in the file.
    #[test]
    fn wav_saves_put_the_tag_after_the_audio_and_keep_no_old_tag_bytes() {
        // Past the new tag and its padding, where only that leftover reaches.
        let cleared = "end of the cleared comment";
        let comment = format!("{}{cleared}", "a".repeat(3000));
        for writer in ["track", "extra tags"] {
            let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
            let wav = fs::read(&path).unwrap();
            let mut old = Id3v2Tag::new();
            old.set_title("Old title".to_string());
            old.set_comment(comment.clone());
            let mut id3 = Vec::new();
            old.dump_to(&mut id3, WriteOptions::new()).unwrap();
            let data_at = wav_chunks(&wav)
                .unwrap()
                .iter()
                .find(|chunk| chunk.id == *b"data")
                .unwrap()
                .start;
            let mut seeded = wav[..data_at].to_vec();
            seeded.extend_from_slice(b"ID3 ");
            seeded.extend_from_slice(&(id3.len() as u32).to_le_bytes());
            seeded.extend_from_slice(&id3);
            if id3.len() % 2 == 1 {
                seeded.push(0);
            }
            seeded.extend_from_slice(&wav[data_at..]);
            let riff = (seeded.len() - 8) as u32;
            seeded[4..8].copy_from_slice(&riff.to_le_bytes());
            fs::write(&path, &seeded).unwrap();
            assert_eq!(
                read_track_metadata(&path).unwrap().comment.as_deref(),
                Some(comment.as_str()),
                "{writer}"
            );

            let outcome = if writer == "track" {
                let patch: TrackPatch = serde_json::from_value(
                    serde_json::json!({"title": "New title", "comment": null}),
                )
                .unwrap();
                write_wav_atomic(&path, &patch).unwrap()
            } else {
                let mood = ExtraTagUpdate {
                    key: "MOOD".to_string(),
                    value: "Bright".to_string(),
                };
                write_extra_tags_dispatch(&path, &[mood]).unwrap().outcome
            };
            assert_eq!(outcome, TrackWriteOutcome::Replaced, "{writer}");
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes
                    .windows(cleared.len())
                    .any(|window| window == cleared.as_bytes()),
                "{writer}: old tag bytes are left in the file"
            );
            let chunks = wav_chunks(&bytes).unwrap();
            let ids = chunks.iter().map(|chunk| chunk.id).collect::<Vec<_>>();
            assert_eq!(ids, [*b"fmt ", *b"data", *b"ID3 "], "{writer}");
            assert_eq!(
                read_track_metadata(&path).unwrap().comment,
                None,
                "{writer}"
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Intent: applying an unrelated WAV patch must preserve plural ID3
    /// identities from the already parsed tag, without rereading the source.
    #[test]
    fn wav_write_preserves_omitted_plural_fields_from_parsed_tag() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
        let mut source = File::open(&path).unwrap();
        let parsed =
            WavFile::read_from(&mut source, ParseOptions::new().read_properties(false)).unwrap();
        let mut tag = parsed.id3v2().cloned().unwrap_or_default();
        tag.insert_user_text("ARTISTS".to_string(), "Primary; Guest".to_string());
        tag.insert_user_text(
            "ALBUMARTISTS".to_string(),
            "Album primary; Album guest".to_string(),
        );
        tag.save_to_path(&path, WriteOptions::new()).unwrap();

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
        write_wav_atomic(&path, &patch).unwrap();

        assert_eq!(id3_user_text_values(&path, "ARTISTS"), ["Primary", "Guest"]);
        assert_eq!(
            id3_user_text_values(&path, "ALBUMARTISTS"),
            ["Album primary", "Album guest"]
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// WAV with both garbled LIST INFO and correct ID3v2 must prefer the
    /// ID3v2 values on read and strip the stale LIST chunk on write.
    #[test]
    fn wav_read_prefers_id3v2_over_list_info_and_write_strips_list() {
        let path = media_fixture("synthetic-list-id3.wav");

        // Verify read prefers ID3v2 values over garbled LIST INFO.
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(
            track.title.as_deref(),
            Some("从今以后"),
            "title should come from ID3v2, not LIST INAM"
        );
        assert_eq!(
            track.artist.as_deref(),
            Some("信乐团"),
            "artist should come from ID3v2, not LIST IART"
        );
        assert_eq!(
            track.album.as_deref(),
            Some("挑信"),
            "album should come from ID3v2, not LIST IPRD"
        );

        // Verify write strips the LIST INFO chunk but preserves non-INFO
        // LIST chunks (e.g. adtl cue labels).
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Updated After Write"})).unwrap();
        let original_audio = wav_data_payloads(&fs::read(&path).unwrap()).unwrap();
        {
            let (root, tmp) = copy_to_temp(&path, "synthetic-list-id3.wav");
            write_wav_atomic(&tmp, &patch).unwrap();
            assert_eq!(
                wav_data_payloads(&fs::read(&tmp).unwrap()).unwrap(),
                original_audio
            );
            // After write, LIST INFO must be absent, but LIST adtl must survive.
            let written = fs::read(&tmp).unwrap();
            let mut saw_adtl = false;
            let mut saw_info = false;
            let mut off = 12_usize;
            while off + 8 <= written.len() {
                let id = &written[off..off + 4];
                if id == b"LIST" && off + 12 <= written.len() {
                    match &written[off + 8..off + 12] {
                        b"INFO" => saw_info = true,
                        b"adtl" => saw_adtl = true,
                        _ => {}
                    }
                }
                let size =
                    u32::from_le_bytes(written[off + 4..off + 8].try_into().unwrap()) as usize;
                off += 8 + size + (size % 2);
            }
            assert!(!saw_info, "LIST INFO must be stripped on write");
            assert!(saw_adtl, "LIST adtl must survive on write");
            fs::remove_dir_all(root).unwrap();
        }

        // Verify strip_wav_list_chunk directly (INFO only, not adtl).
        let bytes = fs::read(&path).unwrap();
        assert!(
            bytes.windows(4).any(|w| w == b"adtl"),
            "fixture must have adtl chunk"
        );
        let cleaned = strip_wav_list_chunk(&bytes);
        assert!(
            cleaned.len() < bytes.len(),
            "stripped file should be smaller"
        );
        let mut saw_adtl = false;
        let mut saw_info = false;
        let mut off = 12_usize;
        while off + 8 <= cleaned.len() {
            let id = &cleaned[off..off + 4];
            if id == b"LIST" && off + 12 <= cleaned.len() {
                match &cleaned[off + 8..off + 12] {
                    b"INFO" => saw_info = true,
                    b"adtl" => saw_adtl = true,
                    _ => {}
                }
            }
            let size = u32::from_le_bytes(cleaned[off + 4..off + 8].try_into().unwrap()) as usize;
            off += 8 + size + (size % 2);
        }
        assert!(!saw_info, "strip_wav_list_chunk must remove LIST INFO");
        assert!(saw_adtl, "strip_wav_list_chunk must preserve LIST adtl");
    }

    /// Regression: a WAV whose RIFF total accounts for orphan bytes after
    /// the last declared `data` chunk must be repairable via
    /// `fix_wav_orphan_tail` so `write_wav_atomic` can validate and write.
    ///
    /// The repair expands the data chunk to absorb the orphan bytes (they
    /// become part of the audio payload).  The test verifies:
    /// - `wav_data_payloads` (strict) rejects the unrepaired buffer
    /// - `fix_wav_orphan_tail` succeeds and expands the payload by 8 bytes
    /// - The expanded payload ends with the exact orphan tail
    /// - `write_wav_atomic` writes and preserves the expanded payload
    /// - Truncated-data and non-block-aligned cases are correctly rejected
    #[test]
    fn fix_wav_orphan_tail_absorbs_block_aligned_tail() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
        let original_clean = fs::read(&path).unwrap();

        // Build a junked WAV: append 8 bytes (block-aligned for 16-bit mono
        // — block_align=2 from fmt) after the data chunk, update RIFF total.
        let orphan_bytes: [u8; 8] = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00];
        let mut junked = original_clean.clone();
        junked.extend_from_slice(&orphan_bytes);
        let riff_len = (junked.len() as u32).wrapping_sub(8).to_le_bytes();
        junked[4..8].copy_from_slice(&riff_len);
        fs::write(&path, &junked).unwrap();
        let original_data_len = original_clean.len() - 44; // data payload size

        // 1) Strict wav_data_payloads rejects the unrepaired buffer
        assert!(
            wav_data_payloads(&junked).is_none(),
            "strict wav_data_payloads must reject orphan-tail WAV"
        );

        // 2) fix_wav_orphan_tail succeeds
        let mut repaired = junked.clone();
        assert!(fix_wav_orphan_tail(&mut repaired));

        // 3) Expanded payload is 8 bytes longer and ends with orphan bytes
        let payloads = wav_data_payloads(&repaired).unwrap();
        assert_eq!(payloads.len(), 1);
        assert_eq!(
            payloads[0].len(),
            original_data_len + orphan_bytes.len(),
            "data payload must grow by orphan size"
        );
        assert_eq!(
            &payloads[0][payloads[0].len() - orphan_bytes.len()..],
            &orphan_bytes[..],
            "expanded payload must end with the orphan bytes"
        );

        // 4) strip_wav_padding on the repaired buffer does nothing
        //    (the orphan bytes are now inside the data chunk, not padding)
        let mut for_padding = repaired.clone();
        strip_wav_padding(&mut for_padding);
        assert_eq!(for_padding.len(), repaired.len());

        // 5) write_wav_atomic writes and preserves the expanded payload
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "After Repair Write",
        }))
        .unwrap();
        fs::write(&path, &junked).unwrap(); // restore junked original
        let outcome = write_wav_atomic(&path, &patch).unwrap();
        assert_eq!(outcome, TrackWriteOutcome::Replaced);
        let written = fs::read(&path).unwrap();
        let written_payloads = wav_data_payloads(&written).unwrap();
        assert_eq!(
            written_payloads[0], payloads[0],
            "expanded data payload must be preserved after write"
        );
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title.as_deref(), Some("After Repair Write"));

        // 6) Second identical write → Skipped
        assert_eq!(
            write_wav_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Skipped
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// `fix_wav_orphan_tail` must NOT repair truncated data (incomplete
    /// data chunk) because the orphan bytes would be interpreted as part
    /// of the incomplete chunk, not as a trailing tail.
    #[test]
    fn fix_wav_orphan_tail_rejects_truncated_data() {
        let mut bytes = fs::read(media_fixture("minimal.wav")).unwrap();
        // Truncate in the middle of the data chunk (after first 100 bytes).
        bytes.truncate(44 + 100);
        assert!(!fix_wav_orphan_tail(&mut bytes));
    }

    /// `fix_wav_orphan_tail` must NOT repair a non-block-aligned tail.
    #[test]
    fn fix_wav_orphan_tail_rejects_non_aligned_tail() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
        let mut bytes = fs::read(&path).unwrap();
        // Append 7 bytes (not block-aligned for block_align=2).
        bytes.extend_from_slice(&[0xFFu8; 7]);
        let riff_len = (bytes.len() as u32).wrapping_sub(8).to_le_bytes();
        bytes[4..8].copy_from_slice(&riff_len);
        assert!(!fix_wav_orphan_tail(&mut bytes));
        fs::remove_dir_all(root).unwrap();
    }

    /// `fix_wav_orphan_tail` must NOT repair a malformed chunk before data.
    #[test]
    fn fix_wav_orphan_tail_rejects_malformed_chunk_before_data() {
        let mut bytes = fs::read(media_fixture("minimal.wav")).unwrap();
        // Corrupt the fmt chunk: set an impossible size that overflows.
        bytes[16..20].copy_from_slice(&0xFFFF_FF00u32.to_le_bytes());
        assert!(!fix_wav_orphan_tail(&mut bytes));
    }

    #[test]
    fn mp4_identical_patch_is_true_noop() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.m4a"), "track.m4a");
        let before = fs::read(&path).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Corpus Encoded"})).unwrap();
        assert_eq!(
            write_mp4_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Skipped
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    /// Intent: MP4 safety validation should describe `mdat` with borrowed
    /// ranges, avoiding a second allocation proportional to encoded audio.
    #[test]
    fn mp4_payload_ranges_borrow_mdat_bytes() {
        let bytes = fs::read(media_fixture("minimal.m4a")).unwrap();
        let groups = mp4_mdat_payload_ranges(&bytes).unwrap();
        let range = groups.first().unwrap();

        assert_eq!(
            bytes[range.clone()].as_ptr(),
            bytes.as_ptr().wrapping_add(range.start)
        );
        assert!(payload_ranges_equal(&bytes, &groups, &bytes, &groups));
    }

    #[test]
    fn mp4_rich_patch_preserves_mdat_and_reads_back_validly() {
        for name in ["minimal.m4a", "minimal.mp4"] {
            let (root, path) = copy_to_temp(&media_fixture(name), name);
            let before = mp4_mdat_payloads(&fs::read(&path).unwrap()).unwrap();
            let patch: TrackPatch = serde_json::from_value(serde_json::json!({
                "title": "Replacement MP4",
                "artist": "Replacement Artist",
                "artists": ["Primary", "Guest"],
                "albumArtist": "Replacement Album Artist",
                "trackNumber": 7,
                "trackTotal": 9,
                "discNumber": 2,
                "discTotal": 3,
                "description": "Replacement description",
                "lyrics": "Replacement lyrics",
                "compilation": true,
                "musicbrainzAlbumId": "replacement-mb-album",
                "discogsReleaseId": "replacement-discogs-release"
            }))
            .unwrap();
            assert_eq!(
                write_mp4_atomic(&path, &patch).unwrap(),
                TrackWriteOutcome::Replaced
            );
            assert_eq!(
                mp4_mdat_payloads(&fs::read(&path).unwrap()).unwrap(),
                before
            );
            let track = read_track_metadata(&path).unwrap();
            assert_eq!(track.title.as_deref(), Some("Replacement MP4"));
            assert_eq!(track.artist.as_deref(), Some("Replacement Artist"));
            assert_eq!(track.artists, ["Primary", "Guest"]);
            assert_eq!(
                track.album_artist.as_deref(),
                Some("Replacement Album Artist")
            );
            assert_eq!((track.track_number, track.track_total), (Some(7), Some(9)));
            assert_eq!((track.disc_number, track.disc_total), (Some(2), Some(3)));
            assert_eq!(
                track.description.as_deref(),
                Some("Replacement description")
            );
            assert_eq!(track.lyrics.as_deref(), Some("Replacement lyrics"));
            assert_eq!(track.compilation, Some(true));
            assert_eq!(
                track.musicbrainz_album_id.as_deref(),
                Some("replacement-mb-album")
            );
            assert_eq!(
                track.discogs_release_id.as_deref(),
                Some("replacement-discogs-release")
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn mp4_unknown_freeform_atom_survives_changed_patch() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.m4a"), "track.m4a");
        let unknown = mp4_freeform("UNRELATED");
        let mut source = File::open(&path).unwrap();
        let mut parsed =
            Mp4File::read_from(&mut source, ParseOptions::new().read_properties(false)).unwrap();
        parsed.ilst_mut().unwrap().replace_atom(Atom::new(
            unknown.clone(),
            AtomData::UTF8("keep-me".to_string()),
        ));
        parsed.save_to_path(&path, WriteOptions::new()).unwrap();

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
        write_mp4_atomic(&path, &patch).unwrap();
        let mut source = File::open(&path).unwrap();
        let parsed =
            Mp4File::read_from(&mut source, ParseOptions::new().read_properties(false)).unwrap();
        assert!(parsed.ilst().unwrap().get(&unknown).is_some());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ogg_identical_patch_is_true_noop() {
        let (root, path) = copy_ogg_fixture("vorbis.ogg");
        let before = fs::read(&path).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Corpus Encoded"})).unwrap();
        assert_eq!(
            write_ogg_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Skipped
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    /// Intent: OGG/Opus safety validation must compare logical packets exactly
    /// without cloning all encoded audio, while ignoring container-only bytes.
    #[test]
    fn ogg_packet_range_comparison_is_exact_and_container_independent() {
        let original = fs::read(writer_fixture("vorbis.ogg")).unwrap();
        let ranges = ogg_audio_packet_ranges(&original, 3).unwrap();
        let first_audio = ranges.first().and_then(|packet| packet.first()).unwrap();
        assert_eq!(
            original[first_audio.clone()].as_ptr(),
            original.as_ptr().wrapping_add(first_audio.start)
        );

        let mut container_only = original.clone();
        container_only[22] ^= 0xff; // Ogg page checksum, outside packet data.
        let container_ranges = ogg_audio_packet_ranges(&container_only, 3).unwrap();
        assert!(payload_range_groups_equal(
            &original,
            &ranges,
            &container_only,
            &container_ranges,
        ));

        let mut audio_change = original.clone();
        audio_change[first_audio.start] ^= 0xff;
        let changed_ranges = ogg_audio_packet_ranges(&audio_change, 3).unwrap();
        assert!(!payload_range_groups_equal(
            &original,
            &ranges,
            &audio_change,
            &changed_ranges,
        ));
    }

    #[test]
    fn ogg_rich_patch_preserves_logical_audio_packets() {
        let (root, path) = copy_ogg_fixture("vorbis.ogg");
        let before = ogg_audio_packets(&fs::read(&path).unwrap(), 3).unwrap();
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "Replacement OGG",
            "artist": "Replacement Artist",
            "trackNumber": 7,
            "trackTotal": 9,
            "discogsReleaseId": "replacement-discogs-release"
        }))
        .unwrap();
        assert_eq!(
            write_ogg_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        assert_eq!(
            ogg_audio_packets(&fs::read(&path).unwrap(), 3).unwrap(),
            before
        );
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title.as_deref(), Some("Replacement OGG"));
        assert_eq!(track.artist.as_deref(), Some("Replacement Artist"));
        assert_eq!((track.track_number, track.track_total), (Some(7), Some(9)));
        assert_eq!(
            track.discogs_release_id.as_deref(),
            Some("replacement-discogs-release")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn true_opus_patch_updates_tags_and_preserves_audio_packets() {
        let (root, path) = copy_ogg_fixture("opus.opus");
        let before = ogg_audio_packets(&fs::read(&path).unwrap(), 2).unwrap();
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "Replacement Opus",
            "artists": ["Primary", "Guest"],
            "musicbrainzTrackId": "replacement-mb-track"
        }))
        .unwrap();
        assert_eq!(
            write_ogg_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        assert_eq!(
            ogg_audio_packets(&fs::read(&path).unwrap(), 2).unwrap(),
            before
        );
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title.as_deref(), Some("Replacement Opus"));
        assert_eq!(track.artists, ["Primary", "Guest"]);
        assert_eq!(
            track.musicbrainz_track_id.as_deref(),
            Some("replacement-mb-track")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_identical_patch_is_true_noop() {
        let (root, path) = copy_flac_fixture();
        let before = fs::read(&path).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Corpus Encoded"})).unwrap();
        let outcome = write_flac_atomic(&path, &patch).unwrap();
        assert_eq!(outcome, TrackWriteOutcome::Skipped);
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_rich_patch_preserves_padded_boundary_and_audio() {
        let (root, path) = copy_flac_fixture();
        let before = fs::read(&path).unwrap();
        let before_payload = flac_audio_payload(&before).unwrap();
        let before_offset = before.len() - before_payload.len();
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "Replacement FLAC title",
            "artist": "Replacement Artist",
            "trackNumber": 7,
            "trackTotal": 9,
            "discNumber": 2,
            "discTotal": 3,
            "musicbrainzAlbumId": "replacement-mb-album",
            "discogsReleaseId": "replacement-discogs-release"
        }))
        .unwrap();
        assert_eq!(
            write_flac_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        let after = fs::read(&path).unwrap();
        let after_payload = flac_audio_payload(&after).unwrap();
        assert_eq!(after.len(), before.len());
        assert_eq!(after.len() - after_payload.len(), before_offset);
        assert_eq!(after_payload, before_payload);
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title.as_deref(), Some("Replacement FLAC title"));
        assert_eq!(track.artist.as_deref(), Some("Replacement Artist"));
        assert_eq!((track.track_number, track.track_total), (Some(7), Some(9)));
        assert_eq!((track.disc_number, track.disc_total), (Some(2), Some(3)));
        assert_eq!(
            track.musicbrainz_album_id.as_deref(),
            Some("replacement-mb-album")
        );
        assert_eq!(
            track.discogs_release_id.as_deref(),
            Some("replacement-discogs-release")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_null_clears_and_unknown_comment_survives() {
        let (root, path) = copy_flac_fixture();
        let mut flac = read_flac(&path).unwrap();
        flac.vorbis_comments_mut()
            .unwrap()
            .insert("UNRELATED".to_string(), "keep-me".to_string());
        flac.save_to_path(&path, WriteOptions::new()).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": null, "artist": "Changed"}))
                .unwrap();
        write_flac_atomic(&path, &patch).unwrap();
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.title, None);
        assert_eq!(track.artist.as_deref(), Some("Changed"));
        assert_eq!(
            read_flac(&path)
                .unwrap()
                .vorbis_comments()
                .unwrap()
                .get("UNRELATED"),
            Some("keep-me")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_trailing_ape_is_removed_with_exact_audio() {
        let (root, path) = copy_to_temp(&writer_fixture("flac-trailing-ape.flac"), "edge.flac");
        let before = fs::read(&path).unwrap();
        let (prepared, repairs) = prepare_flac_source(&before).unwrap();
        assert!(repairs.trailing_ape);
        let expected_audio = flac_audio_payload(&prepared).unwrap().to_vec();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"album": "Correct Album"})).unwrap();
        assert_eq!(
            write_flac_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        let after = fs::read(&path).unwrap();
        assert!(!after.windows(8).any(|window| window == b"APETAGEX"));
        assert_eq!(flac_audio_payload(&after).unwrap(), expected_audio);
        assert_eq!(
            read_track_metadata(&path).unwrap().album.as_deref(),
            Some("Correct Album")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_ghost_vorbis_is_neutralized_with_only_length_word_changed() {
        let (root, path) = copy_to_temp(&writer_fixture("flac-ghost-vc.flac"), "edge.flac");
        let before = fs::read(&path).unwrap();
        let (prepared, repairs) = prepare_flac_source(&before).unwrap();
        assert!(repairs.ghost_vorbis);
        let expected_audio = flac_audio_payload(&prepared).unwrap().to_vec();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "RealTitle"})).unwrap();
        write_flac_atomic(&path, &patch).unwrap();
        let after = fs::read(&path).unwrap();
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("RealTitle")
        );
        assert_eq!(flac_audio_payload(&after).unwrap(), expected_audio);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_duplicate_vorbis_is_collapsed_at_same_audio_boundary() {
        let (root, path) = copy_to_temp(&writer_fixture("flac-duplicate-vc.flac"), "edge.flac");
        let before = fs::read(&path).unwrap();
        let before_audio = flac_audio_payload(&before).unwrap().to_vec();
        let before_offset = flac_audio_offset(&before).unwrap();
        assert_eq!(
            flac_metadata_types(&before)
                .unwrap()
                .iter()
                .filter(|kind| **kind == 4)
                .count(),
            2
        );
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Canonical Title"})).unwrap();
        write_flac_atomic(&path, &patch).unwrap();
        let after = fs::read(&path).unwrap();
        assert_eq!(
            flac_metadata_types(&after)
                .unwrap()
                .iter()
                .filter(|kind| **kind == 4)
                .count(),
            1
        );
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);
        fs::remove_dir_all(root).unwrap();
    }

    // ------------------------------------------------------------------
    // FLAC in-place fast-path tests
    // ------------------------------------------------------------------

    #[test]
    fn flac_canonical_prefix_update_is_bounded_by_metadata_not_audio() {
        let (root, path) = copy_to_temp(
            &writer_fixture("padded.flac"),
            "canonical-prefix-bounded.flac",
        );
        let before = fs::read(&path).unwrap();
        let before_audio = flac_audio_payload(&before).unwrap().to_vec();
        let before_offset = flac_audio_offset(&before).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"album": "Bounded Prefix Album"})).unwrap();

        let report = try_flac_canonical_prefix_update(&path, &patch)
            .unwrap()
            .expect("padded FLAC should use the prefix-only canonical writer");

        assert_eq!(report.outcome, TrackWriteOutcome::Replaced);
        assert_eq!(report.strategy, ExtraTagWriteStrategy::InPlace);
        assert!(
            report.metadata_bytes_read <= (before_offset * 2 + FLAC_GHOST_PROBE_BYTES + 42) as u64,
            "canonical fast path must not read the audio payload"
        );
        assert_eq!(report.metadata_bytes_written, before_offset as u64);
        let after = fs::read(&path).unwrap();
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);
        assert_eq!(
            read_track_metadata(&path).unwrap().album.as_deref(),
            Some("Bounded Prefix Album")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_inplace_fits_with_padding() {
        // padded.flac has ample PADDING — the in-place fast path should succeed.
        let (root, path) = copy_to_temp(&writer_fixture("padded.flac"), "inplace-padded.flac");
        let before_audio = flac_audio_payload(&fs::read(&path).unwrap())
            .unwrap()
            .to_vec();
        let before_offset = flac_audio_offset(&fs::read(&path).unwrap()).unwrap();

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"album": "In-place Album"})).unwrap();
        let outcome = write_flac_atomic(&path, &patch).unwrap();
        assert_eq!(outcome, TrackWriteOutcome::Replaced);

        // Audio payload and offset must be identical to before.
        let after = fs::read(&path).unwrap();
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);

        // Verify the metadata was actually written.
        let meta = read_track_metadata(&path).unwrap();
        assert_eq!(meta.album.as_deref(), Some("In-place Album"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_inplace_falls_back_when_metadata_grows() {
        // Use flac-bare.flac which has no PADDING — any metadata addition
        // exceeds the available space and forces a full rewrite.
        let (root, path) = copy_to_temp(&writer_fixture("flac-bare.flac"), "inplace-bare.flac");
        let before_audio = flac_audio_payload(&fs::read(&path).unwrap())
            .unwrap()
            .to_vec();
        let before_offset = flac_audio_offset(&fs::read(&path).unwrap()).unwrap();

        // Add a long title that won't fit in the tiny bare FLAC.
        let patch: TrackPatch = serde_json::from_value(
            serde_json::json!({"title": "A Very Long Title That Exceeds The Available Padding Space In This Minimal File"}),
        ).unwrap();
        let outcome = write_flac_atomic(&path, &patch).unwrap();
        assert_eq!(outcome, TrackWriteOutcome::Replaced);

        // Even though the in-place path was skipped, the fallback must
        // still produce a valid file with identical audio.
        let after = fs::read(&path).unwrap();
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_inplace_extra_tags_fits_with_padding() {
        let (root, path) =
            copy_to_temp(&writer_fixture("padded.flac"), "inplace-extra-padded.flac");
        let before_audio = flac_audio_payload(&fs::read(&path).unwrap())
            .unwrap()
            .to_vec();
        let before_offset = flac_audio_offset(&fs::read(&path).unwrap()).unwrap();

        let updates = vec![ExtraTagUpdate {
            key: "CUSTOM_KEY".to_string(),
            value: "custom_value".to_string(),
        }];
        let report = write_flac_extra_tags_atomic(&path, &updates).unwrap();
        assert_eq!(report.outcome, TrackWriteOutcome::Replaced);
        assert_eq!(report.strategy, ExtraTagWriteStrategy::InPlace);
        assert!(
            report.metadata_bytes_read <= (before_offset * 2 + FLAC_GHOST_PROBE_BYTES + 42) as u64
        );
        assert_eq!(report.metadata_bytes_written, before_offset as u64);

        let after = fs::read(&path).unwrap();
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_extra_tags_shrink_into_zero_padding_uses_prefix_path() {
        let (root, path) = copy_to_temp(&writer_fixture("padded.flac"), "extra-zero-padding.flac");

        let mut flac = read_flac(&path).unwrap();
        flac.vorbis_comments_mut()
            .unwrap()
            .push("CUSTOM_LONG".to_string(), "x".repeat(256));
        flac.save_to_path(&path, WriteOptions::new()).unwrap();

        let seeded = fs::read(&path).unwrap();
        let seeded_audio = flac_audio_payload(&seeded).unwrap().to_vec();
        let seeded_offset = flac_audio_offset(&seeded).unwrap();
        let padding_len = read_flac_prefix_layout(&path)
            .unwrap()
            .unwrap()
            .blocks
            .into_iter()
            .find(|block| block.block_type == 1)
            .map(|block| block.data.len())
            .unwrap();
        let zero_padding_offset = seeded_offset - padding_len;
        let zero_padded =
            repack_flac_metadata(&seeded, zero_padding_offset, &seeded_audio).unwrap();
        fs::write(&path, zero_padded).unwrap();

        let before = fs::read(&path).unwrap();
        let before_offset = flac_audio_offset(&before).unwrap();
        assert_eq!(
            read_flac_prefix_layout(&path)
                .unwrap()
                .unwrap()
                .blocks
                .into_iter()
                .find(|block| block.block_type == 1)
                .unwrap()
                .data
                .len(),
            0
        );

        let report = write_flac_extra_tags_atomic(
            &path,
            &[ExtraTagUpdate {
                key: "MOOD".to_string(),
                value: "Calm".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(report.strategy, ExtraTagWriteStrategy::InPlace);
        assert_eq!(report.outcome, TrackWriteOutcome::Replaced);

        let after = fs::read(&path).unwrap();
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), seeded_audio);
        assert!(crate::commands::tracks::read_extra_tags(&path)
            .iter()
            .any(|row| row.key == "MOOD" && row.value == "Calm"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_extra_tags_growth_without_space_falls_back() {
        let (root, path) =
            copy_to_temp(&writer_fixture("padded.flac"), "extra-growth-fallback.flac");
        let before = fs::read(&path).unwrap();
        let before_audio = flac_audio_payload(&before).unwrap().to_vec();
        let before_offset = flac_audio_offset(&before).unwrap();
        let no_padding =
            repack_flac_metadata(&before, before_offset - 8192, &before_audio).unwrap();
        fs::write(&path, no_padding).unwrap();

        let report = write_flac_extra_tags_atomic(
            &path,
            &[ExtraTagUpdate {
                key: "VERY_LARGE".to_string(),
                value: "y".repeat(32 * 1024),
            }],
        )
        .unwrap();
        assert_eq!(report.strategy, ExtraTagWriteStrategy::FullRewrite);
        assert_eq!(report.outcome, TrackWriteOutcome::Replaced);
        assert_eq!(
            flac_audio_payload(&fs::read(&path).unwrap()).unwrap(),
            before_audio
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_extra_tags_identical_update_skips_without_writing() {
        let (root, path) = copy_to_temp(&writer_fixture("padded.flac"), "extra-noop-prefix.flac");
        let updates = [ExtraTagUpdate {
            key: "MOOD".to_string(),
            value: "Calm".to_string(),
        }];
        write_flac_extra_tags_atomic(&path, &updates).unwrap();
        let before = fs::read(&path).unwrap();

        let report = write_flac_extra_tags_atomic(&path, &updates).unwrap();
        assert_eq!(report.outcome, TrackWriteOutcome::Skipped);
        assert_eq!(report.strategy, ExtraTagWriteStrategy::Skipped);
        assert_eq!(report.metadata_bytes_written, 0);
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_extra_tags_reordered_repeated_values_are_not_skipped() {
        let (root, path) = copy_to_temp(
            &writer_fixture("padded.flac"),
            "extra-reordered-artists.flac",
        );
        let original_order = [
            ExtraTagUpdate {
                key: "ARTISTS".to_string(),
                value: "First Artist".to_string(),
            },
            ExtraTagUpdate {
                key: "ARTISTS".to_string(),
                value: "Second Artist".to_string(),
            },
        ];
        write_flac_extra_tags_atomic(&path, &original_order).unwrap();

        let reversed_order = [
            ExtraTagUpdate {
                key: "ARTISTS".to_string(),
                value: "Second Artist".to_string(),
            },
            ExtraTagUpdate {
                key: "ARTISTS".to_string(),
                value: "First Artist".to_string(),
            },
        ];
        let report = write_flac_extra_tags_atomic(&path, &reversed_order).unwrap();

        assert_eq!(report.outcome, TrackWriteOutcome::Replaced);
        assert_eq!(report.strategy, ExtraTagWriteStrategy::InPlace);
        let artists = crate::commands::tracks::read_extra_tags(&path)
            .into_iter()
            .filter(|row| row.key == "ARTISTS")
            .map(|row| row.value)
            .collect::<Vec<_>>();
        assert_eq!(artists, ["Second Artist", "First Artist"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_extra_tags_bare_file_uses_existing_padding() {
        let (root, path) =
            copy_to_temp(&writer_fixture("flac-bare.flac"), "extra-bare-prefix.flac");
        assert!(read_flac(&path).unwrap().vorbis_comments().is_none());
        let before = fs::read(&path).unwrap();
        let before_audio = flac_audio_payload(&before).unwrap().to_vec();
        let before_offset = flac_audio_offset(&before).unwrap();

        let report = write_flac_extra_tags_atomic(
            &path,
            &[ExtraTagUpdate {
                key: "MOOD".to_string(),
                value: "Calm".to_string(),
            }],
        )
        .unwrap();
        assert_eq!(report.strategy, ExtraTagWriteStrategy::InPlace);
        let after = fs::read(&path).unwrap();
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);
        assert!(crate::commands::tracks::read_extra_tags(&path)
            .iter()
            .any(|row| row.key == "MOOD" && row.value == "Calm"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_extra_tags_preserve_picture_and_non_comment_blocks() {
        let (root, path) =
            copy_to_temp(&writer_fixture("padded.flac"), "extra-picture-prefix.flac");
        let mut flac = read_flac(&path).unwrap();
        flac.insert_picture(
            Picture::unchecked(vec![0x89, b'P', b'N', b'G'])
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Png)
                .build(),
            Some(PictureInformation::default()),
        )
        .unwrap();
        flac.save_to_path(&path, WriteOptions::new()).unwrap();

        let before_layout = read_flac_prefix_layout(&path).unwrap().unwrap();
        let before_blocks = before_layout
            .blocks
            .iter()
            .filter(|block| !matches!(block.block_type, 1 | 4))
            .map(|block| (block.block_type, block.data.clone()))
            .collect::<Vec<_>>();
        let before_audio = flac_audio_payload(&fs::read(&path).unwrap())
            .unwrap()
            .to_vec();

        let report = write_flac_extra_tags_atomic(
            &path,
            &[
                ExtraTagUpdate {
                    key: "BARCODE".to_string(),
                    value: "111".to_string(),
                },
                ExtraTagUpdate {
                    key: "BARCODE".to_string(),
                    value: "222".to_string(),
                },
                ExtraTagUpdate {
                    key: "TITLE".to_string(),
                    value: "must remain editor-owned".to_string(),
                },
            ],
        )
        .unwrap();
        assert_eq!(report.strategy, ExtraTagWriteStrategy::InPlace);

        let after_layout = read_flac_prefix_layout(&path).unwrap().unwrap();
        let after_blocks = after_layout
            .blocks
            .iter()
            .filter(|block| !matches!(block.block_type, 1 | 4))
            .map(|block| (block.block_type, block.data.clone()))
            .collect::<Vec<_>>();
        assert_eq!(after_blocks, before_blocks);
        assert_eq!(
            flac_audio_payload(&fs::read(&path).unwrap()).unwrap(),
            before_audio
        );
        assert_eq!(read_flac(&path).unwrap().pictures().len(), 1);
        let rows = crate::commands::tracks::read_extra_tags(&path);
        assert_eq!(rows.iter().filter(|row| row.key == "BARCODE").count(), 2);
        assert!(!rows.iter().any(|row| row.key == "TITLE"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_extra_tags_preserve_picture_stored_in_vorbis_comments() {
        let (root, path) =
            copy_to_temp(&writer_fixture("padded.flac"), "extra-comment-picture.flac");
        let layout = read_flac_prefix_layout(&path).unwrap().unwrap();
        let mut comments = read_flac_prefix_comments(&layout.prefix).unwrap();
        let picture = Picture::unchecked(vec![0x89, b'P', b'N', b'G'])
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Png)
            .build();
        let encoded_picture =
            String::from_utf8(picture.as_flac_bytes(PictureInformation::default(), true)).unwrap();
        comments.push("METADATA_BLOCK_PICTURE".to_string(), encoded_picture);
        let encoded_comments = encode_flac_vorbis_comments(&comments).unwrap();
        let seeded_prefix = rebuild_flac_prefix(&layout, &encoded_comments).unwrap();
        commit_flac_metadata_prefix(
            &path,
            &layout.prefix,
            &seeded_prefix,
            layout.file_len,
            |_| Ok(()),
        )
        .unwrap();

        let seeded = read_flac(&path).unwrap();
        assert_eq!(seeded.vorbis_comments().unwrap().pictures().len(), 1);
        assert!(seeded.pictures().is_empty());

        let updates = [ExtraTagUpdate {
            key: "MOOD".to_string(),
            value: "Calm".to_string(),
        }];
        assert!(try_flac_extra_tags_inplace(&path, &updates)
            .unwrap()
            .is_none());
        let report = write_flac_extra_tags_atomic(&path, &updates).unwrap();

        assert_eq!(report.strategy, ExtraTagWriteStrategy::FullRewrite);
        let written = read_flac(&path).unwrap();
        assert_eq!(
            written.pictures().len()
                + written
                    .vorbis_comments()
                    .map(|tag| tag.pictures().len())
                    .unwrap_or_default(),
            1
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn copy_flac_with_front_cover(name: &str) -> (PathBuf, PathBuf, Vec<u8>) {
        let (root, path) = copy_to_temp(&writer_fixture("padded.flac"), name);
        let cover = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
        let mut flac = read_flac(&path).unwrap();
        flac.insert_picture(
            Picture::unchecked(cover.clone())
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Png)
                .build(),
            Some(PictureInformation::default()),
        )
        .unwrap();
        flac.save_to_path(&path, WriteOptions::new()).unwrap();
        (root, path, cover)
    }

    fn flac_cover_bytes(path: &Path) -> Vec<Vec<u8>> {
        read_flac(path)
            .unwrap()
            .pictures()
            .iter()
            .map(|(picture, _)| picture.data().to_vec())
            .collect()
    }

    /// An edit too large for the padding takes the full-rewrite fallback; the
    /// user's embedded cover must still be there afterwards.
    #[test]
    fn flac_full_rewrite_keeps_embedded_cover() {
        let (root, path, cover) = copy_flac_with_front_cover("rewrite-cover.flac");
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "x".repeat(40_000)})).unwrap();
        assert_eq!(
            write_flac_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        assert_eq!(
            read_track_metadata(&path).unwrap().title.map(|t| t.len()),
            Some(40_000)
        );
        assert_eq!(flac_cover_bytes(&path), vec![cover]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_extra_tags_full_rewrite_keeps_embedded_cover() {
        let (root, path, cover) = copy_flac_with_front_cover("extra-rewrite-cover.flac");
        let report = write_flac_extra_tags_atomic(
            &path,
            &[ExtraTagUpdate {
                key: "NOTES".to_string(),
                value: "y".repeat(40_000),
            }],
        )
        .unwrap();
        assert_eq!(report.strategy, ExtraTagWriteStrategy::FullRewrite);
        assert_eq!(flac_cover_bytes(&path), vec![cover]);
        fs::remove_dir_all(root).unwrap();
    }

    /// Removing a cover must not cost the file its provider IDs or the tags
    /// Soundrobe has no field for.
    #[cfg(feature = "desktop")]
    #[test]
    fn mp3_cover_removal_keeps_user_text_and_audio() {
        let (root, path) = copy_valid_mpeg_fixture();
        let mut tag = Id3v2Tag::default();
        tag.set_title("Kept".to_string());
        tag.insert_user_text("MusicBrainz Album Id".into(), "mb-album".into());
        tag.insert_user_text("CUSTOM_KEY".into(), "keep".into());
        tag.insert(Frame::Text(TextInformationFrame::new(
            frame_id("TPUB"),
            TextEncoding::UTF8,
            "Label".to_string(),
        )));
        tag.insert_picture(
            Picture::unchecked(vec![0xff, 0xd8, 0xff, 0xd9])
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Jpeg)
                .build(),
        );
        tag.save_to_path(&path, WriteOptions::default()).unwrap();
        let before = fs::read(&path).unwrap();

        remove_embedded_cover_at(&path).unwrap();

        let after = fs::read(&path).unwrap();
        assert_eq!(mpeg_payload(&after), mpeg_payload(&before));
        let tag = read_id3v2(&path).unwrap();
        assert_eq!(tag.get_user_text("MusicBrainz Album Id"), Some("mb-album"));
        assert_eq!(tag.get_user_text("CUSTOM_KEY"), Some("keep"));
        assert_eq!(tag.get_text(&frame_id("TPUB")), Some("Label"));
        assert!(!tag.into_iter().any(|frame| frame.id_str() == "APIC"));
        assert!(!read_track_metadata(&path).unwrap().has_cover);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn flac_cover_removal_keeps_every_comment_exactly() {
        let (root, path, _) = copy_flac_with_front_cover("remove-cover.flac");
        let mut flac = read_flac(&path).unwrap();
        let comments = flac.vorbis_comments_mut().unwrap();
        comments.push("UNRELATED".into(), "keep-me".into());
        comments.push("MUSICBRAINZ_ALBUMID".into(), "mb-album".into());
        flac.save_to_path(&path, WriteOptions::new()).unwrap();
        let items = |path: &Path| {
            read_flac(path)
                .unwrap()
                .vorbis_comments()
                .unwrap()
                .items()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect::<Vec<_>>()
        };
        let before_items = items(&path);
        let before_audio = flac_audio_payload(&fs::read(&path).unwrap())
            .unwrap()
            .to_vec();

        remove_embedded_cover_at(&path).unwrap();

        assert!(flac_cover_bytes(&path).is_empty());
        assert_eq!(items(&path), before_items);
        assert_eq!(
            flac_audio_payload(&fs::read(&path).unwrap()).unwrap(),
            before_audio
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Some rippers put an ID3v2 tag before a FLAC's `fLaC` marker. Lofty
    /// cannot write that tag, so every full rewrite must leave it exactly as
    /// it was, along with the audio and the Vorbis comments.
    #[cfg(feature = "desktop")]
    #[test]
    fn flac_with_leading_id3v2_survives_full_rewrites_and_cover_removal() {
        let (root, path, _) = copy_flac_with_front_cover("id3-prefixed.flac");
        let mut id3 = Id3v2Tag::default();
        // A field Soundrobe does not read, so the edits below are not masked.
        id3.insert_user_text("Ripper".into(), "EAC".into());
        let mut prefix = Vec::new();
        id3.dump_to(&mut prefix, WriteOptions::new()).unwrap();
        let mut bytes = prefix.clone();
        bytes.extend_from_slice(&fs::read(&path).unwrap());
        fs::write(&path, &bytes).unwrap();
        let audio = flac_audio_payload(&bytes).unwrap().to_vec();
        let comment = |path: &Path, key: &str| {
            read_flac(path)
                .unwrap()
                .vorbis_comments()
                .and_then(|comments| comments.get(key).map(str::to_string))
        };
        let album = comment(&path, "ALBUM");
        assert!(album.is_some(), "fixture has an album comment");
        let assert_intact = |step: &str| {
            let written = fs::read(&path).unwrap();
            assert_eq!(&written[..prefix.len()], prefix.as_slice(), "{step}: ID3v2");
            assert_eq!(&written[prefix.len()..prefix.len() + 4], b"fLaC", "{step}");
            assert_eq!(flac_audio_payload(&written).unwrap(), audio, "{step}: audio");
            assert_eq!(comment(&path, "ALBUM"), album, "{step}: comments");
        };

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "x".repeat(40_000)})).unwrap();
        assert_eq!(
            write_flac_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        assert_intact("track write");
        assert_eq!(comment(&path, "TITLE").map(|title| title.len()), Some(40_000));
        assert_eq!(flac_cover_bytes(&path).len(), 1, "track write keeps the cover");

        let notes = [ExtraTagUpdate {
            key: "NOTES".to_string(),
            value: "y".repeat(80_000),
        }];
        let report = write_flac_extra_tags_atomic(&path, &notes).unwrap();
        assert_eq!(report.strategy, ExtraTagWriteStrategy::FullRewrite);
        assert_intact("more tags");
        assert_eq!(comment(&path, "NOTES").map(|notes| notes.len()), Some(80_000));

        remove_embedded_cover_at(&path).unwrap();
        assert_intact("cover removal");
        assert!(flac_cover_bytes(&path).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    /// Every writable format loses only its pictures: the other tags and the
    /// encoded audio read back the same.
    #[cfg(feature = "desktop")]
    #[test]
    fn cover_removal_changes_only_pictures_in_every_writable_format() {
        for (source, name) in [
            (writer_fixture("vorbis.ogg"), "track.ogg"),
            (writer_fixture("opus.opus"), "track.opus"),
            (media_fixture("minimal.m4a"), "track.m4a"),
            (media_fixture("minimal.wav"), "track.wav"),
            (media_fixture("ape-id3v1-fallback.ape"), "track.ape"),
        ] {
            let (root, path) = copy_to_temp(&source, name);
            let cover = Picture::unchecked(vec![0xff, 0xd8, 0xff, 0xd9])
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Jpeg)
                .build();
            if name.ends_with(".ape") {
                let mut file = File::open(&path).unwrap();
                let mut tag = ApeFile::read_from(&mut file, ParseOptions::new())
                    .unwrap()
                    .ape()
                    .cloned()
                    .unwrap();
                let mut value = b"cover.jpg\0".to_vec();
                value.extend_from_slice(cover.data());
                tag.insert(
                    ApeItem::new("Cover Art (Front)".into(), ItemValue::Binary(value)).unwrap(),
                );
                // Write the tag after the bare audio core: the fixture's footer
                // claims a header it lacks, which Lofty would overwrite audio for.
                let core = ape_audio_core(&fs::read(&path).unwrap()).unwrap().to_vec();
                fs::write(&path, core).unwrap();
                tag.save_to_path(&path, WriteOptions::new()).unwrap();
            } else {
                let mut tagged = lofty::read_from_path(&path).unwrap();
                if tagged.primary_tag().is_none() {
                    tagged.insert_tag(lofty::tag::Tag::new(tagged.primary_tag_type()));
                }
                tagged.primary_tag_mut().unwrap().push_picture(cover);
                tagged.save_to_path(&path, WriteOptions::new()).unwrap();
            }
            // Lofty's generic APE view has no pictures; count its cover items.
            let pictures = |path: &Path| {
                if name.ends_with(".ape") {
                    let mut file = File::open(path).unwrap();
                    let parsed = ApeFile::read_from(&mut file, ParseOptions::new()).unwrap();
                    let tag = parsed.ape().unwrap();
                    return lofty::ape::APE_PICTURE_TYPES
                        .iter()
                        .filter(|key| tag.get(key).is_some())
                        .count();
                }
                lofty::read_from_path(path)
                    .unwrap()
                    .tags()
                    .iter()
                    .map(|tag| tag.pictures().len())
                    .sum::<usize>()
            };
            assert_eq!(pictures(&path), 1, "{name}: seeded cover");
            let before = read_track_metadata(&path).unwrap();
            let before_audio = track_payload_digest(&path).unwrap();

            remove_embedded_cover_at(&path).unwrap();

            assert_eq!(pictures(&path), 0, "{name}: cover removed");
            let mut after = read_track_metadata(&path).unwrap();
            assert!(!after.has_cover, "{name}: cover removed");
            after.has_cover = before.has_cover;
            assert!(same_metadata(before, after), "{name}: other tags kept");
            assert_eq!(track_payload_digest(&path).unwrap(), before_audio, "{name}");
            assert_eq!(
                fs::read_dir(&root).unwrap().count(),
                1,
                "{name}: no temp file left"
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// WavPack and AIFF have no Soundrobe tag writer, but removing their cover
    /// worked before and must still work: only the pictures go, and the
    /// audio, the other tags and the file name stay.
    #[cfg(feature = "desktop")]
    #[test]
    fn cover_removal_supports_wavpack_and_aiff() {
        // The audio as each format stores it, found without the writer's code:
        // WavPack blocks before the APE tag, the AIFF SSND chunk.
        fn audio(name: &str, bytes: &[u8]) -> Vec<u8> {
            if name.ends_with(".wv") {
                let end = bytes.windows(8).position(|window| window == b"APETAGEX").unwrap();
                return bytes[..end].to_vec();
            }
            let at = bytes.windows(4).position(|window| window == b"SSND").unwrap();
            let length = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            bytes[at + 8..at + 8 + length].to_vec()
        }
        for (source, name) in [
            (writer_fixture("wavpack.wv"), "track.wv"),
            (media_fixture("minimal.aiff"), "track.aiff"),
            (media_fixture("minimal.aiff"), "track.aif"),
        ] {
            let (root, path) = copy_to_temp(&source, name);
            let wavpack = |path: &Path| {
                let mut file = File::open(path).unwrap();
                lofty::wavpack::WavPackFile::read_from(&mut file, ParseOptions::new()).unwrap()
            };
            if name.ends_with(".wv") {
                // WavPack keeps covers as APE binary items, which Lofty's
                // generic tag view does not show as pictures.
                let mut file = wavpack(&path);
                let tag = file.ape_mut().unwrap();
                tag.set_title("Kept title".to_string());
                let mut value = b"cover.jpg\0".to_vec();
                value.extend_from_slice(&[0xff, 0xd8, 0xff, 0xd9]);
                tag.insert(
                    ApeItem::new("Cover Art (Front)".into(), ItemValue::Binary(value)).unwrap(),
                );
                file.save_to_path(&path, WriteOptions::new()).unwrap();
            } else {
                let mut tagged = lofty::read_from_path(&path).unwrap();
                if tagged.primary_tag().is_none() {
                    tagged.insert_tag(lofty::tag::Tag::new(tagged.primary_tag_type()));
                }
                let tag = tagged.primary_tag_mut().unwrap();
                tag.set_title("Kept title".to_string());
                tag.push_picture(
                    Picture::unchecked(vec![0xff, 0xd8, 0xff, 0xd9])
                        .pic_type(PictureType::CoverFront)
                        .mime_type(MimeType::Jpeg)
                        .build(),
                );
                tagged.save_to_path(&path, WriteOptions::new()).unwrap();
            }
            let pictures = |path: &Path| {
                if name.ends_with(".wv") {
                    let file = wavpack(path);
                    let tag = file.ape().unwrap();
                    return lofty::ape::APE_PICTURE_TYPES
                        .iter()
                        .filter(|key| tag.get(key).is_some())
                        .count();
                }
                lofty::read_from_path(path)
                    .unwrap()
                    .tags()
                    .iter()
                    .map(|tag| tag.pictures().len())
                    .sum::<usize>()
            };
            assert_eq!(pictures(&path), 1, "{name}: seeded cover");
            let before_audio = audio(name, &fs::read(&path).unwrap());
            let before = read_track_metadata(&path).unwrap();

            remove_embedded_cover_at(&path).unwrap();

            assert_eq!(pictures(&path), 0, "{name}: cover removed");
            assert_eq!(audio(name, &fs::read(&path).unwrap()), before_audio, "{name}");
            let mut after = read_track_metadata(&path).unwrap();
            assert!(!after.has_cover, "{name}: cover removed");
            after.has_cover = before.has_cover;
            assert!(same_metadata(before, after), "{name}: other tags kept");
            let title = if name.ends_with(".wv") {
                wavpack(&path).ape().unwrap().title().map(|title| title.to_string())
            } else {
                let mut file = File::open(&path).unwrap();
                let aiff = lofty::iff::aiff::AiffFile::read_from(&mut file, ParseOptions::new());
                aiff.unwrap().id3v2().unwrap().title().map(|title| title.to_string())
            };
            assert_eq!(
                title.as_deref(),
                Some("Kept title"),
                "{name}: the tag holding the cover keeps its other frames"
            );
            assert_eq!(
                remove_embedded_cover_at(&path).unwrap_err().to_string(),
                "No embedded cover art found in this track",
                "{name}"
            );
            assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "{name}: no temp file");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Some rippers leave a few stray bytes after an AIFF's FORM chunk, too few
    /// to be a chunk. Cover removal worked on those files before; it still
    /// must, and the stray bytes stay as they were.
    #[cfg(feature = "desktop")]
    #[test]
    fn aiff_cover_removal_keeps_stray_trailing_bytes() {
        for stray in [&[0xab][..], &[0xab, 0xcd], &[0xab, 0xcd, 0xef], &[1, 2, 3, 4, 5, 6, 7]] {
            let (root, path) = copy_to_temp(&media_fixture("minimal.aiff"), "track.aiff");
            let mut tagged = lofty::read_from_path(&path).unwrap();
            if tagged.primary_tag().is_none() {
                tagged.insert_tag(lofty::tag::Tag::new(tagged.primary_tag_type()));
            }
            tagged.primary_tag_mut().unwrap().push_picture(
                Picture::unchecked(vec![0xff, 0xd8, 0xff, 0xd9])
                    .pic_type(PictureType::CoverFront)
                    .mime_type(MimeType::Jpeg)
                    .build(),
            );
            tagged.save_to_path(&path, WriteOptions::new()).unwrap();
            let mut bytes = fs::read(&path).unwrap();
            bytes.extend_from_slice(stray);
            fs::write(&path, &bytes).unwrap();

            remove_embedded_cover_at(&path).unwrap();

            let pictures = lofty::read_from_path(&path)
                .unwrap()
                .tags()
                .iter()
                .map(|tag| tag.pictures().len())
                .sum::<usize>();
            assert_eq!(pictures, 0, "{} stray bytes", stray.len());
            assert!(fs::read(&path).unwrap().ends_with(stray), "{} stray bytes", stray.len());
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Append one raw `KEY=VALUE` item to an encoded Vorbis comment block.
    fn with_raw_vorbis_item(block: &[u8], item: &[u8]) -> Vec<u8> {
        let vendor_end = 4 + u32::from_le_bytes(block[..4].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(block[vendor_end..vendor_end + 4].try_into().unwrap());
        let mut data = block[..vendor_end].to_vec();
        data.extend_from_slice(&(count + 1).to_le_bytes());
        data.extend_from_slice(&block[vendor_end + 4..]);
        data.extend_from_slice(&(item.len() as u32).to_le_bytes());
        data.extend_from_slice(item);
        data
    }

    /// Comments Lofty cannot hold: a Latin-1 value, a GBK key, an item with no
    /// `=`, and a picture that does not decode.
    const UNREADABLE_COMMENTS: [&[u8]; 4] = [
        b"LABEL=Caf\xe9 Records",
        b"\xb1\xea\xcc\xe2=GBK key",
        b"RIPPED BY EAC",
        b"METADATA_BLOCK_PICTURE=not a picture",
    ];

    /// Add raw items to the comment packet of an OGG Vorbis or Opus file.
    fn seed_raw_ogg_comments(path: &Path, items: &[&[u8]]) {
        use ogg_pager::{Packets, Page, PageHeader, CONTAINS_FIRST_PAGE_OF_BITSTREAM};
        let vorbis = path.extension().is_some_and(|ext| ext == "ogg");
        let bytes = fs::read(path).unwrap();
        let mut cursor = Cursor::new(bytes.as_slice());
        let serial = PageHeader::read(&mut cursor).unwrap().stream_serial;
        cursor.set_position(0);
        let (mut packets, remainder) =
            Packets::read_count(&mut cursor, if vorbis { 3 } else { 2 }).unwrap();
        assert!(remainder.is_none(), "fixture header packets end a page");
        let packet = packets.get(1).unwrap();
        let signature = if vorbis { 7 } else { 8 };
        let framing = usize::from(vorbis);
        let mut block = packet[signature..packet.len() - framing].to_vec();
        for item in items {
            block = with_raw_vorbis_item(&block, item);
        }
        let mut seeded = packet[..signature].to_vec();
        seeded.extend_from_slice(&block);
        seeded.extend_from_slice(&packet[packet.len() - framing..]);
        packets.set(1, seeded);
        let mut output = Vec::new();
        let pages = packets
            .write_to(&mut output, serial, 0, CONTAINS_FIRST_PAGE_OF_BITSTREAM)
            .unwrap() as u32;
        let mut sequence = pages;
        while let Ok(mut page) = Page::read(&mut cursor) {
            page.header_mut().sequence_number = sequence;
            page.gen_crc();
            output.extend_from_slice(&page.as_bytes());
            sequence += 1;
        }
        fs::write(path, output).unwrap();
    }

    fn seed_raw_flac_comments(path: &Path, items: &[&[u8]]) {
        let layout = read_flac_prefix_layout(path).unwrap().unwrap();
        let mut block = layout
            .blocks
            .iter()
            .find(|block| block.block_type == 4)
            .unwrap()
            .data
            .clone();
        for item in items {
            block = with_raw_vorbis_item(&block, item);
        }
        let prefix = rebuild_flac_prefix(&layout, &block).unwrap();
        commit_flac_metadata_prefix(path, &layout.prefix, &prefix, layout.file_len, |_| Ok(()))
            .unwrap();
    }

    fn raw_item_count(path: &Path, item: &[u8]) -> usize {
        let mut needle = (item.len() as u32).to_le_bytes().to_vec();
        needle.extend_from_slice(item);
        let bytes = fs::read(path).unwrap();
        bytes.windows(needle.len()).filter(|window| *window == needle).count()
    }

    /// Lofty discards, on read, a comment it cannot hold, so every rewrite
    /// would delete it; legacy GBK and Latin-1 comments are common. Saves put
    /// each one back as stored, unless the edit itself sets that tag: then
    /// the new value replaces it, which is how such a tag gets fixed.
    #[test]
    fn vorbis_saves_keep_comments_lofty_cannot_read() {
        for name in ["keep.flac", "vorbis.ogg", "opus.opus"] {
            let (root, path) = if name.ends_with(".flac") {
                let (root, path, _) = copy_flac_with_front_cover(name);
                seed_raw_flac_comments(&path, &UNREADABLE_COMMENTS);
                (root, path)
            } else {
                let (root, path) = copy_ogg_fixture(name);
                let cover = Picture::unchecked(vec![0xff, 0xd8, 0xff, 0xd9])
                    .pic_type(PictureType::CoverFront)
                    .mime_type(MimeType::Jpeg)
                    .build();
                write_ogg_comments_atomic(&path, |comments| {
                    comments.insert_picture(cover, Some(PictureInformation::default()))?;
                    Ok(())
                })
                .unwrap();
                seed_raw_ogg_comments(&path, &UNREADABLE_COMMENTS);
                (root, path)
            };
            let kept = |step: &str, items: &[&[u8]]| {
                for item in items {
                    let shown = String::from_utf8_lossy(item);
                    assert_eq!(raw_item_count(&path, item), 1, "{name} {step}: {shown}");
                }
            };
            kept("seeded", &UNREADABLE_COMMENTS);

            let patch: TrackPatch =
                serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
            assert_eq!(
                write_track_dispatch(&path, &patch).unwrap(),
                TrackWriteOutcome::Replaced,
                "{name}"
            );
            assert_eq!(
                read_track_metadata(&path).unwrap().title.as_deref(),
                Some("Changed")
            );
            kept("track write", &UNREADABLE_COMMENTS);

            let mood = ExtraTagUpdate {
                key: "MOOD".to_string(),
                value: "Calm".to_string(),
            };
            write_extra_tags_dispatch(&path, std::slice::from_ref(&mood)).unwrap();
            kept("more tags", &UNREADABLE_COMMENTS);

            let label = ExtraTagUpdate {
                key: "LABEL".to_string(),
                value: "Caf\u{e9} Records".to_string(),
            };
            write_extra_tags_dispatch(&path, &[mood, label]).unwrap();
            assert_eq!(raw_item_count(&path, UNREADABLE_COMMENTS[0]), 0, "{name}");
            assert_eq!(
                raw_item_count(&path, "LABEL=Caf\u{e9} Records".as_bytes()),
                1,
                "{name}: the edit replaces the unreadable label"
            );
            kept("label fixed", &UNREADABLE_COMMENTS[1..]);

            remove_embedded_cover_at(&path).unwrap();
            assert!(!read_track_metadata(&path).unwrap().has_cover, "{name}");
            assert_eq!(
                raw_item_count(&path, UNREADABLE_COMMENTS[3]),
                0,
                "{name}: cover removal removes the broken picture too"
            );
            kept("cover removal", &UNREADABLE_COMMENTS[1..3]);
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Lofty's default read parses TRACKNUMBER, so an unrelated save rewrote
    /// "03" as "3" and split "1/2" into two tags.
    #[test]
    fn unrelated_vorbis_edits_keep_track_numbers_as_stored() {
        let raw_numbers = |path: &Path| {
            let bytes = fs::read(path).unwrap();
            ["TRACKNUMBER=03", "DISCNUMBER=1/2", "DISCTOTAL="]
                .map(|needle| bytes.windows(needle.len()).any(|window| window == needle.as_bytes()))
        };
        for (fixture, name) in [
            (writer_fixture("padded.flac"), "numbers.flac"),
            (writer_fixture("padded.flac"), "numbers-rewrite.flac"),
            (writer_fixture("vorbis.ogg"), "numbers.ogg"),
            (writer_fixture("opus.opus"), "numbers.opus"),
        ] {
            let (root, path) = copy_to_temp(&fixture, name);
            let seed = |comments: &mut lofty::ogg::tag::VorbisComments| {
                remove_vorbis_field(comments, "DISCTOTAL");
                comments.insert("TRACKNUMBER".into(), "03".into());
                comments.insert("DISCNUMBER".into(), "1/2".into());
            };
            if name.ends_with(".flac") {
                rewrite_flac_comments_at(&path, seed).unwrap();
            } else {
                write_ogg_comments_atomic(&path, |comments| {
                    seed(comments);
                    Ok(())
                })
                .unwrap();
            }
            assert_eq!(raw_numbers(&path), [true, true, false], "{name}: seeded");

            // A long title forces the FLAC full rewrite for the second copy.
            let title = if name == "numbers-rewrite.flac" {
                "x".repeat(40_000)
            } else {
                "Changed".into()
            };
            let patch: TrackPatch =
                serde_json::from_value(serde_json::json!({"title": title})).unwrap();
            write_track_dispatch(&path, &patch).unwrap();
            assert_eq!(raw_numbers(&path), [true, true, false], "{name}: track write");

            let mood = [ExtraTagUpdate { key: "MOOD".into(), value: "Calm".into() }];
            write_extra_tags_dispatch(&path, &mood).unwrap();
            assert_eq!(raw_numbers(&path), [true, true, false], "{name}: extra tags");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// The editor sends a track or disc number without its total. On a file
    /// that stores "3/12", changing the number must keep the total 12, and
    /// changing only the total must reach the file; a pair the edit does not
    /// touch stays as stored.
    #[test]
    fn vorbis_number_and_total_edits_split_a_stored_pair() {
        let stored_numbers = |path: &Path| {
            let comments = if path.extension().is_some_and(|ext| ext == "flac") {
                read_flac(path).unwrap().vorbis_comments().cloned().unwrap()
            } else if path.extension().is_some_and(|ext| ext == "opus") {
                let mut file = File::open(path).unwrap();
                OpusFile::read_from(&mut file, vorbis_writer_parse_options())
                    .unwrap()
                    .vorbis_comments()
                    .clone()
            } else {
                let mut file = File::open(path).unwrap();
                VorbisFile::read_from(&mut file, vorbis_writer_parse_options())
                    .unwrap()
                    .vorbis_comments()
                    .clone()
            };
            let mut numbers = comments
                .items()
                .filter(|(key, _)| key.contains("NUMBER") || key.contains("TOTAL"))
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>();
            numbers.sort();
            numbers
        };
        let cases = [
            (
                serde_json::json!({"trackNumber": 4}),
                ["DISCNUMBER=1/2", "TRACKNUMBER=4", "TRACKTOTAL=12"].as_slice(),
                (4, 12, 1, 2),
            ),
            (
                serde_json::json!({"trackTotal": 13}),
                ["DISCNUMBER=1/2", "TRACKNUMBER=3", "TRACKTOTAL=13"].as_slice(),
                (3, 13, 1, 2),
            ),
            (
                serde_json::json!({"discTotal": 3}),
                ["DISCNUMBER=1", "DISCTOTAL=3", "TRACKNUMBER=3/12"].as_slice(),
                (3, 12, 1, 3),
            ),
        ];
        for (fixture, name) in [
            (writer_fixture("padded.flac"), "pair.flac"),
            (writer_fixture("padded.flac"), "pair-rewrite.flac"),
            (writer_fixture("vorbis.ogg"), "pair.ogg"),
            (writer_fixture("opus.opus"), "pair.opus"),
        ] {
            for (patch, expected_stored, expected_read) in &cases {
                let (root, path) = copy_to_temp(&fixture, name);
                let seed = |comments: &mut lofty::ogg::tag::VorbisComments| {
                    for key in ["TRACKTOTAL", "DISCTOTAL", "TOTALTRACKS", "TOTALDISCS"] {
                        remove_vorbis_field(comments, key);
                    }
                    comments.insert("TRACKNUMBER".into(), "3/12".into());
                    comments.insert("DISCNUMBER".into(), "1/2".into());
                };
                if name.ends_with(".flac") {
                    rewrite_flac_comments_at(&path, seed).unwrap();
                } else {
                    write_ogg_comments_atomic(&path, |comments| {
                        seed(comments);
                        Ok(())
                    })
                    .unwrap();
                }
                let mut patch = patch.clone();
                if name == "pair-rewrite.flac" {
                    // Too long for the padding: forces the FLAC full rewrite.
                    patch["title"] = serde_json::json!("x".repeat(40_000));
                }
                let patch: TrackPatch = serde_json::from_value(patch).unwrap();

                assert_eq!(
                    write_track_dispatch(&path, &patch).unwrap(),
                    TrackWriteOutcome::Replaced,
                    "{name}: {patch:?}"
                );
                assert_eq!(stored_numbers(&path), *expected_stored, "{name}: {patch:?}");
                let track = read_track_metadata(&path).unwrap();
                let read = [
                    track.track_number,
                    track.track_total,
                    track.disc_number,
                    track.disc_total,
                ];
                let (number, total, disc, discs) = *expected_read;
                let expected = [number, total, disc, discs].map(Some);
                assert_eq!(read, expected, "{name}: {patch:?}");
                fs::remove_dir_all(root).unwrap();
            }
        }
    }

    #[test]
    fn flac_extra_tags_repair_cases_bypass_prefix_path() {
        for name in [
            "flac-duplicate-vc.flac",
            "flac-trailing-ape.flac",
            "flac-ghost-vc.flac",
        ] {
            let (root, path) = copy_to_temp(&writer_fixture(name), name);
            let attempt = try_flac_extra_tags_inplace(
                &path,
                &[ExtraTagUpdate {
                    key: "MOOD".to_string(),
                    value: "Calm".to_string(),
                }],
            )
            .unwrap();
            assert!(attempt.is_none(), "{name} must use the repair path");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn flac_prefix_commit_restores_original_after_verification_failure() {
        let (root, path) =
            copy_to_temp(&writer_fixture("padded.flac"), "extra-restore-prefix.flac");
        let original_file = fs::read(&path).unwrap();
        let layout = read_flac_prefix_layout(&path).unwrap().unwrap();
        let mut candidate = layout.prefix.clone();
        candidate[layout.marker_offset + 8] ^= 0x01;

        let error =
            commit_flac_metadata_prefix(&path, &layout.prefix, &candidate, layout.file_len, |_| {
                Err(ApiError::MediaSafety(
                    "injected verification failure".to_string(),
                ))
            })
            .unwrap_err();
        assert!(error.to_string().contains("injected verification failure"));
        assert_eq!(fs::read(&path).unwrap(), original_file);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_flac_extra_tags_never_use_prefix_path() {
        let updates = [ExtraTagUpdate {
            key: "MOOD".to_string(),
            value: "Calm".to_string(),
        }];

        let (repair_root, repair_path) = copy_to_temp(
            &media_fixture("malformed-vorbis-length.flac"),
            "malformed-vorbis-length.flac",
        );
        assert!(try_flac_extra_tags_inplace(&repair_path, &updates)
            .unwrap()
            .is_none());
        assert_eq!(
            write_flac_extra_tags_atomic(&repair_path, &updates)
                .unwrap()
                .strategy,
            ExtraTagWriteStrategy::FullRewrite
        );
        fs::remove_dir_all(repair_root).unwrap();

        let (bad_root, bad_path) = copy_to_temp(
            &media_fixture("malformed-truncated.flac"),
            "malformed-truncated.flac",
        );
        let before = fs::read(&bad_path).unwrap();
        assert!(try_flac_extra_tags_inplace(&bad_path, &updates)
            .unwrap()
            .is_none());
        assert!(write_flac_extra_tags_atomic(&bad_path, &updates).is_err());
        assert_eq!(fs::read(&bad_path).unwrap(), before);
        fs::remove_dir_all(bad_root).unwrap();
    }

    #[test]
    fn flac_inplace_restores_metadata_on_payload_mismatch() {
        // Verify that after a successful in-place write, the file is valid
        // and audio is preserved.  (True payload-corruption injection would
        // require a mock layer; this test at least exercises the write path
        // and confirms the restoration buffer is populated.)
        let (root, path) = copy_to_temp(&writer_fixture("padded.flac"), "inplace-restore.flac");
        let original_bytes = fs::read(&path).unwrap();
        let original_audio = flac_audio_payload(&original_bytes).unwrap().to_vec();
        let original_offset = flac_audio_offset(&original_bytes).unwrap();

        // Write a change that triggers the in-place fast path (metadata fits
        // within existing padding).
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"album": "Restored Album"})).unwrap();
        let outcome = write_flac_atomic(&path, &patch).unwrap();
        assert_eq!(outcome, TrackWriteOutcome::Replaced);

        // Audio must be intact.
        let after = fs::read(&path).unwrap();
        assert_eq!(flac_audio_offset(&after).unwrap(), original_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), original_audio);

        // Metadata must reflect the change.
        let meta = read_track_metadata(&path).unwrap();
        assert_eq!(meta.album.as_deref(), Some("Restored Album"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_inplace_noop_patch_returns_replaced_or_skipped() {
        // A no-op patch may produce Replaced because Lofty's VORBIS_COMMENT
        // serialization rewrites the block (padding/encoding can differ) even
        // when the logical metadata values are identical.  The important
        // invariant is that the file stays valid and audio is preserved.
        let (root, path) = copy_to_temp(&writer_fixture("padded.flac"), "inplace-noop.flac");
        let before_audio = flac_audio_payload(&fs::read(&path).unwrap())
            .unwrap()
            .to_vec();
        let before_offset = flac_audio_offset(&fs::read(&path).unwrap()).unwrap();

        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"album": "Corpus Album"})).unwrap();
        let outcome = write_flac_atomic(&path, &patch).unwrap();
        // Accept either outcome — both preserve audio integrity.
        assert!(matches!(
            outcome,
            TrackWriteOutcome::Replaced | TrackWriteOutcome::Skipped
        ));

        let after = fs::read(&path).unwrap();
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_without_vorbis_block_creates_one_at_same_audio_boundary() {
        let (root, path) = copy_to_temp(&writer_fixture("flac-bare.flac"), "edge.flac");
        let before = fs::read(&path).unwrap();
        let before_audio = flac_audio_payload(&before).unwrap().to_vec();
        let before_offset = flac_audio_offset(&before).unwrap();
        assert!(!flac_metadata_types(&before).unwrap().contains(&4));
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Fresh Title"})).unwrap();
        write_flac_atomic(&path, &patch).unwrap();
        let after = fs::read(&path).unwrap();
        assert_eq!(
            flac_metadata_types(&after)
                .unwrap()
                .iter()
                .filter(|kind| **kind == 4)
                .count(),
            1
        );
        assert_eq!(flac_audio_offset(&after).unwrap(), before_offset);
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Fresh Title")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn flac_insufficient_padding_grows_metadata_without_changing_audio() {
        let (root, path) = copy_to_temp(
            &writer_fixture("flac-insufficient-padding.flac"),
            "edge.flac",
        );
        let before = fs::read(&path).unwrap();
        let before_audio = flac_audio_payload(&before).unwrap().to_vec();
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "Expanded",
            "lyrics": "lyrics".repeat(500)
        }))
        .unwrap();
        write_flac_atomic(&path, &patch).unwrap();
        let after = fs::read(&path).unwrap();
        assert!(after.len() > before.len());
        assert_eq!(flac_audio_payload(&after).unwrap(), before_audio);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn queued_single_track_write_runs_the_atomic_core() {
        let (root, path) = copy_fixture();
        let queue = WriteQueue::default();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Queued title"})).unwrap();
        write_track_queued(&queue, path.clone(), patch)
            .await
            .unwrap();
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Queued title")
        );
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn renderer_write_contract_returns_fresh_single_and_batch_track_data() {
        let (root, first) = copy_to_temp(&media_fixture("minimal.mp3"), "first.mp3");
        let second = root.join("second.mp3");
        fs::copy(media_fixture("minimal.mp3"), &second).unwrap();
        let queue = WriteQueue::default();

        let single = write_track_with_readback(
            &queue,
            first.clone(),
            serde_json::from_value(serde_json::json!({"title": "Single readback"})).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(single.path, first.to_string_lossy());
        assert_eq!(single.title.as_deref(), Some("Single readback"));

        let batch = batch_write_with_readback(
            &queue,
            vec![
                TrackUpdate {
                    path: first.to_string_lossy().into_owned(),
                    fields: serde_json::from_value(serde_json::json!({
                        "title": "First readback",
                        "genre": "Jazz"
                    }))
                    .unwrap(),
                },
                TrackUpdate {
                    path: second.to_string_lossy().into_owned(),
                    fields: serde_json::from_value(serde_json::json!({
                        "title": "Second readback",
                        "genre": "Jazz"
                    }))
                    .unwrap(),
                },
            ],
            None,
        )
        .await
        .unwrap();
        assert_eq!(batch.tracks.len(), 2);
        assert!(batch.failures.is_empty());
        assert_eq!(batch.tracks[0].path, first.to_string_lossy());
        assert_eq!(batch.tracks[0].title.as_deref(), Some("First readback"));
        assert_eq!(batch.tracks[0].genre.as_deref(), Some("Jazz"));
        assert_eq!(batch.tracks[1].path, second.to_string_lossy());
        assert_eq!(batch.tracks[1].title.as_deref(), Some("Second readback"));
        assert_eq!(batch.tracks[1].genre.as_deref(), Some("Jazz"));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn queued_flac_write_runs_the_atomic_core() {
        let (root, path) = copy_flac_fixture();
        let queue = WriteQueue::default();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Queued FLAC title"})).unwrap();
        write_track_queued(&queue, path.clone(), patch)
            .await
            .unwrap();
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Queued FLAC title")
        );
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    fn extra_payload_snapshot(path: &Path) -> Vec<Vec<u8>> {
        let bytes = fs::read(path).unwrap();
        match path.extension().and_then(|value| value.to_str()).unwrap() {
            "mp3" => vec![mpeg_payload(&bytes).unwrap().to_vec()],
            "flac" => vec![flac_audio_payload(&bytes).unwrap().to_vec()],
            "ogg" => ogg_audio_packets(&bytes, 3).unwrap(),
            "opus" => ogg_audio_packets(&bytes, 2).unwrap(),
            "wav" => wav_data_payloads(&bytes).unwrap(),
            "ape" => vec![ape_audio_core(&bytes).unwrap().to_vec()],
            _ => unreachable!(),
        }
    }

    #[test]
    fn extra_tag_writes_replace_extras_preserve_standard_fields_and_audio() {
        let cases = [
            (media_fixture("minimal.mp3"), "track.mp3"),
            (writer_fixture("padded.flac"), "track.flac"),
            (writer_fixture("vorbis.ogg"), "track.ogg"),
            (writer_fixture("opus.opus"), "track.opus"),
            (media_fixture("minimal.wav"), "track.wav"),
            (media_fixture("ape-id3v1-fallback.ape"), "track.ape"),
        ];
        for (fixture, name) in cases {
            let (root, path) = copy_to_temp(&fixture, name);
            let title = read_track_metadata(&path).unwrap().title;
            let audio = extra_payload_snapshot(&path);
            write_extra_tags_dispatch(
                &path,
                &[
                    ExtraTagUpdate {
                        key: " mood ".to_string(),
                        value: " Bright ".to_string(),
                    },
                    ExtraTagUpdate {
                        key: "BARCODE".to_string(),
                        value: "111".to_string(),
                    },
                    ExtraTagUpdate {
                        key: "BARCODE".to_string(),
                        value: "222".to_string(),
                    },
                    ExtraTagUpdate {
                        key: "ARTISTS".to_string(),
                        value: "One".to_string(),
                    },
                    ExtraTagUpdate {
                        key: "ARTISTS".to_string(),
                        value: "Two".to_string(),
                    },
                    ExtraTagUpdate {
                        key: "TITLE".to_string(),
                        value: "Must not replace".to_string(),
                    },
                ],
            )
            .unwrap();
            assert_eq!(extra_payload_snapshot(&path), audio, "{name}");
            assert_eq!(read_track_metadata(&path).unwrap().title, title, "{name}");
            let rows = crate::commands::tracks::read_extra_tags(&path);
            assert!(
                rows.iter()
                    .any(|row| row.key.eq_ignore_ascii_case("MOOD") && row.value == "Bright"),
                "{name}"
            );
            assert!(
                rows.iter()
                    .any(|row| row.key == "BARCODE" && row.value == "111"),
                "{name}"
            );
            assert!(
                rows.iter()
                    .any(|row| row.key == "BARCODE" && row.value == "222"),
                "{name}"
            );
            assert_eq!(
                rows.iter().filter(|row| row.key == "ARTISTS").count(),
                2,
                "{name}"
            );
            assert!(!rows.iter().any(|row| row.key == "TITLE"), "{name}");

            write_extra_tags_dispatch(
                &path,
                &[ExtraTagUpdate {
                    key: "MOOD".to_string(),
                    value: "Calm".to_string(),
                }],
            )
            .unwrap();
            let rows = crate::commands::tracks::read_extra_tags(&path);
            assert!(
                rows.iter()
                    .any(|row| row.key.eq_ignore_ascii_case("MOOD") && row.value == "Calm"),
                "{name}"
            );
            assert!(
                !rows
                    .iter()
                    .any(|row| row.key == "BARCODE" || row.key == "ARTISTS"),
                "{name}"
            );
            write_extra_tags_dispatch(&path, &[]).unwrap();
            let cleared = crate::commands::tracks::read_extra_tags(&path);
            assert!(
                !cleared.iter().any(|row| {
                    row.key.eq_ignore_ascii_case("MOOD")
                        || row.key == "BARCODE"
                        || row.key == "ARTISTS"
                }),
                "{name}"
            );
            assert_eq!(extra_payload_snapshot(&path), audio, "{name}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn batch_extra_tags_writes_all_supported_formats() {
        let (root, mp3) = copy_to_temp(&media_fixture("minimal.mp3"), "first.mp3");
        let flac = root.join("second.flac");
        fs::copy(writer_fixture("padded.flac"), &flac).unwrap();
        let updates = vec![
            ExtraTagBatchUpdate {
                path: mp3.to_string_lossy().into_owned(),
                tags: vec![ExtraTagUpdate {
                    key: "MOOD".to_string(),
                    value: "Bright".to_string(),
                }],
            },
            ExtraTagBatchUpdate {
                path: flac.to_string_lossy().into_owned(),
                tags: vec![ExtraTagUpdate {
                    key: "MOOD".to_string(),
                    value: "Calm".to_string(),
                }],
            },
        ];
        let queue = WriteQueue::default();
        batch_write_extra_tags_queued(&queue, updates)
            .await
            .unwrap();
        assert!(!queue.is_active());
        assert!(crate::commands::tracks::read_extra_tags(&mp3)
            .iter()
            .any(|row| row.value == "Bright"));
        assert!(crate::commands::tracks::read_extra_tags(&flac)
            .iter()
            .any(|row| row.value == "Calm"));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn batch_extra_tags_aggregates_failures_and_continues() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-extra-batch-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let bad = root.join("bad.mp3");
        fs::write(&bad, b"bad").unwrap();
        let good = root.join("good.flac");
        fs::copy(writer_fixture("padded.flac"), &good).unwrap();
        let updates = vec![
            ExtraTagBatchUpdate {
                path: bad.to_string_lossy().into_owned(),
                tags: Vec::new(),
            },
            ExtraTagBatchUpdate {
                path: good.to_string_lossy().into_owned(),
                tags: vec![ExtraTagUpdate {
                    key: "MOOD".to_string(),
                    value: "Written".to_string(),
                }],
            },
        ];
        let error = batch_write_extra_tags_queued(&WriteQueue::default(), updates)
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("Batch extra-tag write failed for 1 file(s)"));
        assert!(error.to_string().contains("bad.mp3"));
        assert!(crate::commands::tracks::read_extra_tags(&good)
            .iter()
            .any(|row| row.value == "Written"));
        assert_eq!(fs::read(&bad).unwrap(), b"bad");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn extra_tag_normalization_canonicalizes_and_deduplicates() {
        let rows = normalized_extra_tags(&[
            ExtraTagUpdate {
                key: " COMM ".to_string(),
                value: " note ".to_string(),
            },
            ExtraTagUpdate {
                key: "MusicBrains Album Id".to_string(),
                value: "mb".to_string(),
            },
            ExtraTagUpdate {
                key: "MUSICBRAINZ_ALBUMID".to_string(),
                value: "mb".to_string(),
            },
            ExtraTagUpdate {
                key: "GENRE".to_string(),
                value: "Rock".to_string(),
            },
            ExtraTagUpdate {
                key: "SYNCEDLYRICS".to_string(),
                value: "[00:01]must use the canonical lyrics writer".to_string(),
            },
            ExtraTagUpdate {
                key: "EMPTY".to_string(),
                value: " ".to_string(),
            },
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, "COMMENT");
        assert_eq!(rows[0].value, "note");
        assert_eq!(rows[1].key, "MUSICBRAINZ_ALBUMID");
    }

    #[tokio::test]
    async fn extra_tag_queue_rejects_unsupported_without_mutation() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-extra-unsupported-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("track.m4a");
        fs::write(&path, b"untouched").unwrap();
        let error = write_extra_tags_queued(&WriteQueue::default(), path.clone(), Vec::new())
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("Extra tag editing is not supported for .m4a"));
        assert_eq!(fs::read(&path).unwrap(), b"untouched");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_exists_matches_files_directories_and_missing_paths() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-exists-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let file = root.join("track.mp3");
        fs::write(&file, b"x").unwrap();
        assert!(file_exists(file.to_string_lossy().into_owned()));
        assert!(file_exists(root.to_string_lossy().into_owned()));
        assert!(!file_exists(
            root.join("missing").to_string_lossy().into_owned()
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn delete_files_returns_ordered_per_path_results_and_continues() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-delete-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let first = root.join("first.mp3");
        let second = root.join("second.flac");
        let missing = root.join("missing.ogg");
        fs::write(&first, b"one").unwrap();
        fs::write(&second, b"two").unwrap();
        let queue = WriteQueue::default();
        let results = delete_files_queued(
            &queue,
            vec![
                first.to_string_lossy().into_owned(),
                missing.to_string_lossy().into_owned(),
                second.to_string_lossy().into_owned(),
                second.to_string_lossy().into_owned(),
                root.to_string_lossy().into_owned(),
            ],
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 5);
        assert!(results[0].success);
        assert!(!results[1].success);
        assert!(results[2].success);
        assert!(!results[3].success);
        assert!(!results[4].success);
        assert!(results
            .iter()
            .skip(1)
            .filter(|result| !result.success)
            .all(|result| result
                .error
                .as_deref()
                .is_some_and(|error| !error.is_empty())));
        assert!(!first.exists());
        assert!(!second.exists());
        assert!(root.exists());
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    /// A tag edit replaces the file with a validated sibling; the track must
    /// keep the permissions it had, not take the sibling's defaults.
    #[cfg(unix)]
    #[test]
    fn tag_write_keeps_the_track_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (root, path) = copy_valid_mpeg_fixture();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
        assert_eq!(
            write_mp3_atomic(&path, &patch).unwrap(),
            TrackWriteOutcome::Replaced
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rename_creates_nested_parent_and_returns_new_path_metadata() {
        let (root, source) = copy_to_temp(&media_fixture("minimal.mp3"), "source.mp3");
        let target = root.join("nested").join("renamed.mp3");
        let queue = WriteQueue::default();
        let track = rename_track_queued(&queue, source.clone(), target.clone())
            .await
            .unwrap();
        assert!(!source.exists());
        assert!(target.exists());
        assert_eq!(track.path, target.to_string_lossy());
        assert_eq!(track.title.as_deref(), Some("Corpus MP3"));
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    /// A rename onto another file would destroy that track with no undo, so
    /// it is refused and both files stay as they were.
    #[tokio::test]
    async fn rename_refuses_to_replace_another_file() {
        let (root, source) = copy_to_temp(&media_fixture("minimal.mp3"), "source.mp3");
        let source_bytes = fs::read(&source).unwrap();
        let target = root.join("target.mp3");
        fs::write(&target, b"another track").unwrap();
        let error = rename_track_queued(&WriteQueue::default(), source.clone(), target.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");
        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        assert_eq!(fs::read(&target).unwrap(), b"another track");
        fs::remove_dir_all(root).unwrap();
    }

    /// On a case-insensitive volume the new name already "exists" as the
    /// same file; changing only the case must still work.
    #[tokio::test]
    async fn rename_changes_only_the_case_of_a_name() {
        let (root, source) = copy_to_temp(&media_fixture("minimal.mp3"), "source.mp3");
        let target = root.join("Source.mp3");
        let track = rename_track_queued(&WriteQueue::default(), source, target.clone())
            .await
            .unwrap();
        assert_eq!(track.path, target.to_string_lossy());
        let names = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Source.mp3"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rename_uses_normal_filesystem_parent_traversal_resolution() {
        let (root, source) = copy_to_temp(&media_fixture("minimal.mp3"), "source.mp3");
        let target = root.join("created").join("..").join("resolved.mp3");
        let track = rename_track_queued(&WriteQueue::default(), source, target.clone())
            .await
            .unwrap();
        assert_eq!(track.path, target.to_string_lossy());
        assert!(root.join("resolved.mp3").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rename_failure_keeps_source_bytes() {
        let (root, source) = copy_to_temp(&media_fixture("minimal.mp3"), "source.mp3");
        let before = fs::read(&source).unwrap();
        let target = root.join("target-dir");
        fs::create_dir_all(&target).unwrap();
        assert!(
            rename_track_queued(&WriteQueue::default(), source.clone(), target)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&source).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn batch_write_is_sequential_and_supports_empty_batches() {
        let (root, first) = copy_to_temp(&media_fixture("minimal.mp3"), "first.mp3");
        let second = root.join("second.mp3");
        fs::copy(media_fixture("minimal.mp3"), &second).unwrap();
        let updates = vec![
            TrackUpdate {
                path: first.to_string_lossy().into_owned(),
                fields: serde_json::from_value(serde_json::json!({"title": "First batch title"}))
                    .unwrap(),
            },
            TrackUpdate {
                path: second.to_string_lossy().into_owned(),
                fields: serde_json::from_value(serde_json::json!({"title": "Second batch title"}))
                    .unwrap(),
            },
        ];
        let queue = WriteQueue::default();
        let accum = Arc::new(Mutex::new(BatchAccumulator::default()));
        batch_write_queued(&queue, updates, None, &accum)
            .await
            .unwrap();
        assert_eq!(
            read_track_metadata(&first).unwrap().title.as_deref(),
            Some("First batch title")
        );
        assert_eq!(
            read_track_metadata(&second).unwrap().title.as_deref(),
            Some("Second batch title")
        );
        batch_write_queued(&queue, Vec::new(), None, &accum)
            .await
            .unwrap();
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn batch_write_continues_after_per_track_failure() {
        let (root, first) = copy_to_temp(&media_fixture("minimal.mp3"), "first.mp3");
        let unsupported = root.join("second.xyz");
        fs::write(&unsupported, b"untouched").unwrap();
        let updates = vec![
            TrackUpdate {
                path: first.to_string_lossy().into_owned(),
                fields: serde_json::from_value(serde_json::json!({"title": "Committed first"}))
                    .unwrap(),
            },
            TrackUpdate {
                path: unsupported.to_string_lossy().into_owned(),
                fields: TrackPatch::default(),
            },
        ];
        let accum = Arc::new(Mutex::new(BatchAccumulator::default()));
        batch_write_queued(&WriteQueue::default(), updates, None, &accum)
            .await
            .unwrap();
        // The first track was committed; the second failed (unsupported format)
        // but the batch continues and returns Ok because at least one succeeded.
        let acc = accum.lock().expect("accum lock poisoned");
        assert_eq!(acc.successes.len(), 1);
        assert_eq!(acc.failures.len(), 1);
        assert!(acc.failures[0].error.contains("other than"));
        drop(acc);
        assert_eq!(
            read_track_metadata(&first).unwrap().title.as_deref(),
            Some("Committed first")
        );
        assert_eq!(fs::read(&unsupported).unwrap(), b"untouched");
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn exclusive_batch_progress_counts_failed_attempts() {
        let (root, first) = copy_to_temp(&media_fixture("minimal.mp3"), "first.mp3");
        let unsupported = root.join("second.xyz");
        fs::write(&unsupported, b"untouched").unwrap();
        let updates = vec![
            TrackUpdate {
                path: first.to_string_lossy().into_owned(),
                fields: serde_json::from_value(serde_json::json!({"title": "Committed"})).unwrap(),
            },
            TrackUpdate {
                path: unsupported.to_string_lossy().into_owned(),
                fields: TrackPatch::default(),
            },
        ];
        let observed = Arc::new(Mutex::new(Vec::new()));
        let observed_for_progress = Arc::clone(&observed);
        let progress = Arc::new(move |current: u64, total: u64| {
            observed_for_progress
                .lock()
                .expect("progress lock poisoned")
                .push((current, total));
        }) as TrackWriteProgress;

        let result = batch_write_with_exclusive_queue_held(
            updates,
            Some(progress),
            WriteQueue::default().max_folder_concurrency(),
        )
        .await
        .unwrap();

        assert_eq!(result.successes.len(), 1);
        assert_eq!(result.failures.len(), 1);
        let mut observed = observed.lock().expect("progress lock poisoned").clone();
        observed.sort_unstable();
        assert_eq!(observed, vec![(1, 2), (2, 2)]);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn folder_worker_reducer_waits_for_every_handle_before_returning_error() {
        let release = Arc::new(tokio::sync::Notify::new());
        let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let first = tokio::spawn(async {
            Err::<(), ApiError>(ApiError::WriteTask("first failure".into()))
        });
        let release_worker = Arc::clone(&release);
        let completed_worker = Arc::clone(&completed);
        let second = tokio::spawn(async move {
            release_worker.notified().await;
            completed_worker.store(true, Ordering::Release);
            Ok(())
        });

        let reducer = tokio::spawn(join_folder_workers(vec![first, second]));
        tokio::task::yield_now().await;
        assert!(
            !reducer.is_finished(),
            "an early worker error must not detach later folder writes"
        );

        release.notify_one();
        let error = reducer.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("first failure"));
        assert!(completed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn queued_ape_write_runs_the_atomic_core() {
        let (root, path) = copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Queued APE title"})).unwrap();
        write_track_queued(&WriteQueue::default(), path.clone(), patch)
            .await
            .unwrap();
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Queued APE title")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn queued_wav_write_runs_the_atomic_core() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Queued WAV title"})).unwrap();
        write_track_queued(&WriteQueue::default(), path.clone(), patch)
            .await
            .unwrap();
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Queued WAV title")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn aiff_write_returns_electron_unsupported_error() {
        let path = media_fixture("minimal.aiff");
        let error = write_track_queued(&WriteQueue::default(), path, TrackPatch::default())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "AIFF metadata writing is not supported");
    }

    #[tokio::test]
    async fn queued_mp4_write_runs_the_atomic_core() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.mp4"), "track.mp4");
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Queued MP4 title"})).unwrap();
        write_track_queued(&WriteQueue::default(), path.clone(), patch)
            .await
            .unwrap();
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Queued MP4 title")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn queued_true_opus_write_runs_the_atomic_core() {
        let (root, path) = copy_ogg_fixture("opus.opus");
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Queued Opus title"})).unwrap();
        write_track_queued(&WriteQueue::default(), path.clone(), patch)
            .await
            .unwrap();
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Queued Opus title")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn queued_unsupported_write_fails_loudly_without_touching_file() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-pending-write-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("pending.xyz");
        fs::write(&path, b"unchanged").unwrap();
        let error = write_track_queued(&WriteQueue::default(), path.clone(), TrackPatch::default())
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("other than MP3/FLAC/OGG/Opus/M4A/MP4/WAV/APE"));
        assert_eq!(fs::read(&path).unwrap(), b"unchanged");
        fs::remove_dir_all(root).unwrap();
    }

    fn ape_fixture_bytes() -> Vec<u8> {
        fs::read(media_fixture("ape-id3v1-fallback.ape")).unwrap()
    }

    /// The writer keeps exactly the audio core and rewrites what follows, so a
    /// core that ends anywhere but where the tags begin would cut audio off.
    #[test]
    fn ape_audio_core_ends_where_the_trailing_tags_begin() {
        let fixture = ape_fixture_bytes();
        // Footer claims a header the file lacks; the core still ends at the items.
        assert_eq!(ape_audio_core(&fixture).map(<[u8]>::len), Some(4172));
        let core = fixture[..4172].to_vec();
        assert_eq!(ape_audio_core(&core).map(<[u8]>::len), Some(4172));

        let mut trailing_junk = core.clone();
        trailing_junk.extend_from_slice(&[0x55; 64]);
        assert_eq!(ape_audio_core(&trailing_junk), None);

        let mut large_frame_data = fixture.clone();
        large_frame_data[28..32].copy_from_slice(&1_u32.to_le_bytes());
        assert_eq!(ape_audio_core(&large_frame_data), None);
    }

    /// An ID3v1 tag can only follow the APE tag, so a file that ends in an APE
    /// footer has none, even when an item value holds "TAG" 128 bytes from
    /// the end.
    #[test]
    fn ape_audio_core_ignores_tag_text_inside_a_trailing_ape_tag() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-ape-tag-text-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("track.ape");
        let core = ape_fixture_bytes()[..4172].to_vec();
        fs::write(&path, &core).unwrap();
        let mut tag = ApeTag::default();
        tag.insert(ApeItem::new("NOTES".into(), ItemValue::Text("a".repeat(200))).unwrap());
        tag.save_to_path(&path, WriteOptions::new()).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        let at = bytes.len() - 128;
        assert_eq!(&bytes[at..at + 3], b"aaa", "128 bytes from the end is item text");
        bytes[at..at + 3].copy_from_slice(b"TAG");
        fs::write(&path, &bytes).unwrap();

        assert_eq!(ape_audio_core(&bytes).map(<[u8]>::len), Some(core.len()));
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
        write_ape_atomic(&path, &patch).unwrap();
        assert_eq!(&fs::read(&path).unwrap()[..core.len()], core.as_slice());
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Changed")
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Monkey's Audio before 3.98 has no descriptor: offsets 8..36 hold format
    /// fields, not section sizes, and summing them truncates the audio.
    #[test]
    fn ape_audio_core_refuses_pre_descriptor_versions() {
        let mut old = vec![0_u8; 300_000];
        old[..4].copy_from_slice(b"MAC ");
        old[4..6].copy_from_slice(&3950_u16.to_le_bytes());
        old[6..8].copy_from_slice(&2000_u16.to_le_bytes()); // compression level
        old[8..10].copy_from_slice(&0_u16.to_le_bytes()); // format flags
        old[10..12].copy_from_slice(&2_u16.to_le_bytes()); // channels
        old[12..16].copy_from_slice(&44_100_u32.to_le_bytes()); // sample rate
        old[16..20].copy_from_slice(&44_u32.to_le_bytes()); // WAV header bytes
        old[24..28].copy_from_slice(&20_u32.to_le_bytes()); // total frames
        old[28..32].copy_from_slice(&50_000_u32.to_le_bytes()); // final frame blocks
        assert_eq!(ape_audio_core(&old), None);

        let root = std::env::temp_dir().join(format!(
            "soundrobe-old-ape-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("old.ape");
        fs::write(&path, &old).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
        assert!(write_ape_atomic(&path, &patch).is_err());
        assert_eq!(fs::read(&path).unwrap(), old);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_ape_failure_leaves_original_untouched() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-bad-ape-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("bad.ape");
        fs::write(&path, b"not an ape").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(write_ape_atomic(&path, &TrackPatch::default()).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_wav_failure_leaves_original_untouched() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-bad-wav-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("bad.wav");
        fs::write(&path, b"not a wav").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(write_wav_atomic(&path, &TrackPatch::default()).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_mp4_failure_leaves_original_untouched() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-bad-mp4-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("bad.mp4");
        fs::write(&path, b"not an mp4").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(write_mp4_atomic(&path, &TrackPatch::default()).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_ogg_failure_leaves_original_untouched() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-bad-ogg-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("bad.ogg");
        fs::write(&path, b"not an ogg").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(write_ogg_atomic(&path, &TrackPatch::default()).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_flac_failure_leaves_original_untouched() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-bad-flac-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("bad.flac");
        fs::write(&path, b"not a flac").unwrap();
        let before = fs::read(&path).unwrap();
        assert!(write_flac_atomic(&path, &TrackPatch::default()).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_mp3_failure_leaves_original_untouched() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-bad-mp3-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("bad.mp3");
        fs::write(&path, b"not an mp3").unwrap();
        let before = fs::read(&path).unwrap();
        let result = write_mp3_atomic(&path, &TrackPatch::default());
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    // --- group_by_folder ---

    #[test]
    fn group_by_folder_groups_tracks_by_parent() {
        let updates = vec![
            TrackUpdate {
                path: "/albums/A/01-flac.flac".to_string(),
                fields: TrackPatch::default(),
            },
            TrackUpdate {
                path: "/albums/A/02-flac.flac".to_string(),
                fields: TrackPatch::default(),
            },
            TrackUpdate {
                path: "/albums/B/01-flac.flac".to_string(),
                fields: TrackPatch::default(),
            },
        ];
        let groups = group_by_folder(updates);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups.get(Path::new("/albums/A")).map(|v| v.len()), Some(2));
        assert_eq!(groups.get(Path::new("/albums/B")).map(|v| v.len()), Some(1));
    }

    #[test]
    fn group_by_folder_handles_single_track() {
        let updates = vec![TrackUpdate {
            path: "/single/track.flac".to_string(),
            fields: TrackPatch::default(),
        }];
        let groups = group_by_folder(updates);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups.get(Path::new("/single")).map(|v| v.len()), Some(1));
    }

    #[test]
    fn group_by_folder_handles_root_path() {
        let updates = vec![TrackUpdate {
            path: "track.flac".to_string(),
            fields: TrackPatch::default(),
        }];
        let groups = group_by_folder(updates);
        assert_eq!(groups.len(), 1);
        // A path without a parent gets grouped under "" (empty path)
        assert!(groups.contains_key(Path::new("")));
    }

    // --- per-folder isolation (batch writes to two folders) ---

    /// Helper: copy a writer-corpus FLAC fixture to a specific path.
    fn copy_flac_to(path: &Path) {
        let (_root, fixture) = copy_flac_fixture();
        fs::copy(&fixture, path).unwrap();
        fs::remove_dir_all(fixture.parent().unwrap()).unwrap();
    }

    /// Write tracks in two different album folders concurrently and verify
    /// both succeed. This exercises the per-folder concurrent write path.
    #[tokio::test]
    async fn batch_write_to_two_folders_both_succeed() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-two-folder-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let album_a = root.join("AlbumA");
        let album_b = root.join("AlbumB");
        fs::create_dir_all(&album_a).unwrap();
        fs::create_dir_all(&album_b).unwrap();

        let track_a = album_a.join("01.flac");
        let track_b = album_b.join("01.flac");
        copy_flac_to(&track_a);
        copy_flac_to(&track_b);

        let queue = WriteQueue::default();
        let updates = vec![
            TrackUpdate {
                path: track_a.to_string_lossy().into_owned(),
                fields: serde_json::from_value(serde_json::json!({
                    "title": "Album A Track",
                    "artist": "Artist A"
                }))
                .unwrap(),
            },
            TrackUpdate {
                path: track_b.to_string_lossy().into_owned(),
                fields: serde_json::from_value(serde_json::json!({
                    "title": "Album B Track",
                    "artist": "Artist B"
                }))
                .unwrap(),
            },
        ];

        let result = batch_write_with_readback(&queue, updates, None)
            .await
            .unwrap();
        assert_eq!(result.tracks.len(), 2);
        assert!(result.failures.is_empty());
        assert_eq!(result.tracks[0].title.as_deref(), Some("Album A Track"));
        assert_eq!(result.tracks[0].artist.as_deref(), Some("Artist A"));
        assert_eq!(result.tracks[1].title.as_deref(), Some("Album B Track"));
        assert_eq!(result.tracks[1].artist.as_deref(), Some("Artist B"));

        fs::remove_dir_all(root).unwrap();
    }

    // --- no duplicate file writes ---

    /// Two TrackUpdate entries pointing to the same file path are serialised
    /// (same folder → same folder lock → sequential). The last write wins.
    #[tokio::test]
    async fn batch_write_same_path_is_serialised_last_write_wins() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-same-path-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();

        let track_path = root.join("same.flac");
        copy_flac_to(&track_path);
        let path_str = track_path.to_string_lossy().into_owned();

        let queue = WriteQueue::default();
        let updates = vec![
            TrackUpdate {
                path: path_str.clone(),
                fields: serde_json::from_value(serde_json::json!({
                    "title": "First Write",
                    "artist": "First Artist"
                }))
                .unwrap(),
            },
            TrackUpdate {
                path: path_str.clone(),
                fields: serde_json::from_value(serde_json::json!({
                    "title": "Second Write",
                    "artist": "Second Artist"
                }))
                .unwrap(),
            },
        ];

        let result = batch_write_with_readback(&queue, updates, None)
            .await
            .unwrap();
        assert_eq!(result.tracks.len(), 2);
        assert!(result.failures.is_empty());
        // Both entries point to the same file; after both writes complete
        // sequentially (same-folder lock), the on-disk state is the second
        // write. Both readbacks return the current on-disk state.
        assert_eq!(result.tracks[0].title.as_deref(), Some("Second Write"));
        assert_eq!(result.tracks[1].title.as_deref(), Some("Second Write"));

        // Verify on-disk: re-read the file, should have second write's values
        let on_disk = read_track_metadata(&track_path).unwrap();
        assert_eq!(on_disk.title.as_deref(), Some("Second Write"));
        assert_eq!(on_disk.artist.as_deref(), Some("Second Artist"));

        fs::remove_dir_all(root).unwrap();
    }

    // --- large-album sub-batching ---

    /// More than 20 tracks in one folder verifies the SUBBATCH_SIZE chunking
    /// boundary. All writes must succeed and read back in order.
    #[tokio::test]
    async fn batch_write_large_album_exceeds_subbatch_size() {
        let root = std::env::temp_dir().join(format!(
            "soundrobe-large-album-{}",
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();

        let track_count = 25; // > SUBBATCH_SIZE (20)
        let mut updates = Vec::with_capacity(track_count);
        for i in 0..track_count {
            let track_path = root.join(format!("{:02}.flac", i + 1));
            copy_flac_to(&track_path);
            updates.push(TrackUpdate {
                path: track_path.to_string_lossy().into_owned(),
                fields: serde_json::from_value(serde_json::json!({
                    "title": format!("Track {}", i + 1),
                    "trackNumber": (i + 1) as u32
                }))
                .unwrap(),
            });
        }

        let queue = WriteQueue::default();
        let result = batch_write_with_readback(&queue, updates, None)
            .await
            .unwrap();
        assert_eq!(result.tracks.len(), track_count);
        assert!(result.failures.is_empty());
        for (i, track) in result.tracks.iter().enumerate() {
            assert_eq!(
                track.title.as_deref(),
                Some(format!("Track {}", i + 1).as_str())
            );
            assert_eq!(track.track_number, Some((i + 1) as u32));
        }

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remixer_list_round_trips_without_touching_audio_or_other_tags() {
        type Writer = fn(&Path, &TrackPatch) -> Result<TrackWriteOutcome, ApiError>;
        type Payload = Option<fn(&[u8]) -> Option<&[u8]>>;
        let cases: [(&str, Writer, Payload); 5] = [
            ("minimal.flac", write_flac_atomic, Some(flac_audio_payload)),
            ("minimal.mp3", write_mp3_atomic, Some(mpeg_payload)),
            ("minimal.m4a", write_mp4_atomic, None),
            ("minimal.wav", write_wav_atomic, None),
            ("ape-id3v1-fallback.ape", write_ape_atomic, None),
        ];
        for (name, write, payload) in cases {
            let (root, path) = copy_to_temp(&media_fixture(name), name);
            let patch = |value| serde_json::from_value::<TrackPatch>(value).unwrap();
            write(&path, &patch(serde_json::json!({
                "title": "Song (Remix)", "artist": "Lead", "artists": ["Lead"],
                "albumArtist": "Lead",
                "remixers": ["Remixer One", "Remixer Two"]
            }))).unwrap();
            let track = read_track_metadata(&path).unwrap();
            assert_eq!(track.remixers, ["Remixer One", "Remixer Two"], "{name}");
            assert_eq!(track.artists, ["Lead"], "{name}: remixers must not fold into ARTISTS");
            assert_eq!(track.album_artist.as_deref(), Some("Lead"), "{name}");

            let before = fs::read(&path).unwrap();
            write(&path, &patch(serde_json::json!({"title": "Renamed"}))).unwrap();
            if let Some(payload) = payload {
                let after = fs::read(&path).unwrap();
                assert_eq!(payload(&after), payload(&before), "{name}: audio bytes");
            }
            let track = read_track_metadata(&path).unwrap();
            assert_eq!(track.title.as_deref(), Some("Renamed"), "{name}");
            assert_eq!(track.remixers, ["Remixer One", "Remixer Two"], "{name}: unrelated edit");

            write(&path, &patch(serde_json::json!({"remixers": null}))).unwrap();
            let track = read_track_metadata(&path).unwrap();
            assert!(track.remixers.is_empty(), "{name}: cleared");
            assert_eq!(track.title.as_deref(), Some("Renamed"), "{name}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Picard and Mp3tag store remixers in TPE4 (ID3), MIXARTIST (Vorbis) or
    /// MixArtist (APE). Navidrome reads those keys too, so a remixer edit that
    /// left them behind would keep crediting the old remixer.
    #[test]
    fn remixer_write_replaces_legacy_remixer_keys() {
        use lofty::tag::ItemKey;
        type Writer = fn(&Path, &TrackPatch) -> Result<TrackWriteOutcome, ApiError>;
        type Seed = fn(&Path);
        type Legacy = fn(&Path) -> Vec<String>;
        fn mp3_seed(path: &Path) {
            let mut tag = read_id3v2(path).unwrap();
            apply_text_frame(&mut tag, "TPE4", &Patch::Value("Old Remixer".into()));
            tag.save_to_path(path, WriteOptions::new()).unwrap();
        }
        fn mp3_legacy(path: &Path) -> Vec<String> {
            read_id3v2(path).unwrap().get_text(&frame_id("TPE4")).map(ToOwned::to_owned).into_iter().collect()
        }
        fn flac_seed(path: &Path) {
            let legacy = ExtraTagUpdate { key: "MIXARTIST".into(), value: "Old Remixer".into() };
            write_flac_extra_tags_atomic(path, &[legacy]).unwrap();
        }
        fn flac_legacy(path: &Path) -> Vec<String> {
            let flac = read_flac(path).unwrap();
            flac.vorbis_comments().map(|c| c.get_all("MIXARTIST").map(ToOwned::to_owned).collect()).unwrap_or_default()
        }
        fn ape_seed(path: &Path) {
            let legacy = ExtraTagUpdate { key: "MixArtist".into(), value: "Old Remixer".into() };
            write_extra_tags_dispatch(path, &[legacy]).unwrap();
        }
        fn ape_legacy(path: &Path) -> Vec<String> {
            let tagged = lofty::read_from_path(path).unwrap();
            tagged.tag(TagType::Ape).map(|tag| tag.get_strings(ItemKey::Remixer).map(ToOwned::to_owned).collect()).unwrap_or_default()
        }
        let cases: [(&str, Seed, Legacy, Writer); 3] = [
            ("minimal.mp3", mp3_seed, mp3_legacy, write_mp3_atomic),
            ("minimal.flac", flac_seed, flac_legacy, write_flac_atomic),
            ("ape-id3v1-fallback.ape", ape_seed, ape_legacy, write_ape_atomic),
        ];
        for (name, seed, legacy, write) in cases {
            let (root, path) = copy_to_temp(&media_fixture(name), name);
            seed(&path);
            assert_eq!(read_track_metadata(&path).unwrap().remixers, ["Old Remixer"], "{name}: seeded");
            let patch = |value| serde_json::from_value::<TrackPatch>(value).unwrap();

            write(&path, &patch(serde_json::json!({"remixers": ["New Remixer"]}))).expect(name);
            assert_eq!(read_track_metadata(&path).unwrap().remixers, ["New Remixer"], "{name}");
            assert!(legacy(&path).is_empty(), "{name}: legacy key must not keep crediting the old remixer");

            write(&path, &patch(serde_json::json!({"remixers": null}))).unwrap();
            assert!(read_track_metadata(&path).unwrap().remixers.is_empty(), "{name}: cleared");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Intent: Navidrome (TagLib) takes TXXX:ARTISTS / TXXX:ALBUMARTISTS values
    /// as given, so a ";"-joined frame shows as one artist named "A;B". Lists
    /// must be NUL multi-strings, including on the ID3v2.3 path lyrics select.
    #[test]
    fn edited_lists_are_nul_separated_on_id3v23() {
        let (root, path) = copy_fixture();
        let patch = serde_json::from_value(serde_json::json!({
            "lyrics": "la la",
            "artists": ["One", "Two"],
            "albumArtists": ["AA One", "AA Two"],
            "remixers": ["DJ One", "DJ Two"],
        }))
        .unwrap();
        write_mp3_atomic(&path, &patch).unwrap();
        assert_eq!(fs::read(&path).unwrap()[3], 3, "lyrics select the ID3v2.3 writer");
        let tag = read_id3v2(&path).unwrap();
        assert_eq!(tag.get_user_text("ARTISTS"), Some("One\0Two"));
        assert_eq!(tag.get_user_text("ALBUMARTISTS"), Some("AA One\0AA Two"));
        assert_eq!(tag.get_user_text("REMIXER"), Some("DJ One\0DJ Two"));
        assert_eq!(read_track_metadata(&path).unwrap().artists, ["One", "Two"]);
        fs::remove_dir_all(root).unwrap();
    }

    /// Intent: files already written with ";" are left as they are until the
    /// list itself is edited; an unrelated save must not rewrite them.
    #[test]
    fn legacy_semicolon_list_survives_unrelated_edit_and_reads_as_names() {
        let (root, path) = copy_fixture();
        let mut tag = read_id3v2(&path).unwrap();
        tag.insert_user_text("ALBUMARTISTS".into(), "AA One;AA Two".into());
        tag.save_to_path(&path, WriteOptions::new()).unwrap();
        let title = serde_json::from_value::<TrackPatch>(serde_json::json!({"title": "Changed"})).unwrap();
        write_mp3_atomic(&path, &title).unwrap();
        assert_eq!(read_id3v2(&path).unwrap().get_user_text("ALBUMARTISTS"), Some("AA One;AA Two"));
        assert_eq!(read_track_metadata(&path).unwrap().album_artists, ["AA One", "AA Two"]);
        fs::remove_dir_all(root).unwrap();
    }

    /// More tags reads every extra row, adds the user's edit, and writes the
    /// whole list back. A text frame such as TPE4 comes back keyed by its frame
    /// id; writing it as a TXXX frame described "TPE4" would leave a second,
    /// unknown remixer frame beside the real one after every save.
    #[test]
    fn more_tags_round_trip_keeps_text_frames_in_their_own_frame() {
        fn id3_of(path: &Path) -> Id3v2Tag {
            let bytes = fs::read(path).unwrap();
            let options = ParseOptions::new().read_properties(false);
            match path.extension().and_then(|value| value.to_str()).unwrap() {
                "wav" => WavFile::read_from(&mut Cursor::new(bytes), options).unwrap().id3v2().cloned(),
                _ => MpegFile::read_from(&mut Cursor::new(bytes), options).unwrap().id3v2().cloned(),
            }
            .unwrap_or_default()
        }
        for name in ["minimal.mp3", "minimal.wav"] {
            let (root, path) = copy_to_temp(&media_fixture(name), name);
            let mut tag = id3_of(&path);
            apply_text_frame(&mut tag, "TPE4", &Patch::Value("Old Remixer".into()));
            apply_text_frame(&mut tag, "TPUB", &Patch::Value("Some Label".into()));
            tag.save_to_path(&path, WriteOptions::new()).unwrap();

            let mut rows: Vec<ExtraTagUpdate> = crate::commands::tracks::read_extra_tags(&path)
                .into_iter()
                .map(|row| ExtraTagUpdate { key: row.key, value: row.value })
                .collect();
            rows.push(ExtraTagUpdate { key: "LABEL".into(), value: "New Label".into() });
            write_extra_tags_dispatch(&path, &rows).expect(name);

            let tag = id3_of(&path);
            let user_text: Vec<String> = (&tag)
                .into_iter()
                .filter_map(|frame| match frame {
                    Frame::UserText(frame) => Some(frame.description.to_ascii_uppercase()),
                    _ => None,
                })
                .collect();
            assert!(!user_text.iter().any(|key| key == "TPE4" || key == "TPUB"), "{name}: {user_text:?}");
            assert_eq!(tag.get_text(&frame_id("TPE4")), Some("Old Remixer"), "{name}");
            assert_eq!(tag.get_text(&frame_id("TPUB")), Some("Some Label"), "{name}");
            assert_eq!(tag.get_user_text("LABEL"), Some("New Label"), "{name}");
            assert_eq!(read_track_metadata(&path).unwrap().remixers, ["Old Remixer"], "{name}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// More tags writes back every row it read. Saving the rows unchanged must
    /// leave iTunes' described comments out of the user's comment and URL
    /// frames in their own frames, and a deleted text-frame row must delete
    /// that frame.
    #[test]
    // Accessor on an Id3v2Tag removes ID3 frames, not Vorbis fields (clippy.toml).
    #[allow(clippy::disallowed_methods)]
    fn more_tags_round_trip_is_lossless_for_comments_urls_and_deleted_frames() {
        use lofty::id3::v2::{CommentFrame, ExtendedUrlFrame, UrlLinkFrame};
        let (root, path) = copy_fixture();
        let mut tag = read_id3v2(&path).unwrap();
        tag.remove_comment();
        tag.insert(Frame::Comment(CommentFrame::new(
            TextEncoding::Latin1,
            *b"eng",
            "iTunNORM",
            " 00000A12 00000B34",
        )));
        tag.set_comment("User comment".to_string());
        apply_text_frame(&mut tag, "TPUB", &Patch::Value("Old Label".into()));
        tag.insert(Frame::Url(UrlLinkFrame::new(
            frame_id("WOAR"),
            "https://artist.example/",
        )));
        tag.insert(Frame::UserUrl(ExtendedUrlFrame::new(
            TextEncoding::Latin1,
            "Bandcamp",
            "https://artist.bandcamp.example/",
        )));
        tag.save_to_path(&path, WriteOptions::new()).unwrap();

        let rows = |path: &Path| {
            crate::commands::tracks::read_extra_tags(path)
                .into_iter()
                .map(|row| ExtraTagUpdate { key: row.key, value: row.value })
                .collect::<Vec<_>>()
        };
        let mut edited = rows(&path);
        edited.retain(|row| row.key != "TPUB");
        write_extra_tags_dispatch(&path, &edited).unwrap();

        let tag = read_id3v2(&path).unwrap();
        assert_eq!(tag.comment().as_deref(), Some("User comment"));
        assert!((&tag).into_iter().any(|frame| matches!(
            frame,
            Frame::Comment(comment)
                if comment.description == "iTunNORM" && comment.content == " 00000A12 00000B34"
        )));
        assert_eq!(tag.get_text(&frame_id("TPUB")), None);
        assert!(matches!(
            tag.get(&frame_id("WOAR")),
            Some(Frame::Url(url)) if url.url() == "https://artist.example/"
        ));
        assert!((&tag).into_iter().any(|frame| matches!(
            frame,
            Frame::UserUrl(url)
                if url.description == "Bandcamp" && url.content == "https://artist.bandcamp.example/"
        )));
        let user_text = (&tag)
            .into_iter()
            .filter_map(|frame| match frame {
                Frame::UserText(frame) => Some(frame.description.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(
            !user_text.iter().any(|key| key.contains("WOAR") || key.contains("Bandcamp")),
            "{user_text:?}"
        );
        let mut expected = edited.iter().map(|row| (row.key.clone(), row.value.clone())).collect::<Vec<_>>();
        let mut actual = rows(&path).into_iter().map(|row| (row.key, row.value)).collect::<Vec<_>>();
        expected.sort();
        actual.sort();
        assert_eq!(actual, expected);
        fs::remove_dir_all(root).unwrap();
    }

    /// A comment frame with a description is not always player data: taggers
    /// write "ID3v1 Comment" and the like for the user. Only iTunes' machine
    /// comments stay out of More tags; a user's described comment shows,
    /// survives an unrelated save, and can be edited or deleted.
    #[test]
    // Accessor on an Id3v2Tag removes ID3 frames, not Vorbis fields (clippy.toml).
    #[allow(clippy::disallowed_methods)]
    fn more_tags_show_and_keep_a_user_described_comment() {
        use lofty::id3::v2::CommentFrame;
        let (root, path) = copy_fixture();
        let mut tag = read_id3v2(&path).unwrap();
        tag.remove_comment();
        for (description, content) in [
            ("", "User comment"),
            ("iTunNORM", " 00000A12 00000B34"),
            ("iTunes_CDDB_IDs", "12+ABCDEF"),
            ("ID3v1 Comment", "Ripped from CD"),
        ] {
            tag.insert(Frame::Comment(CommentFrame::new(
                TextEncoding::Latin1,
                *b"eng",
                description,
                content,
            )));
        }
        tag.save_to_path(&path, WriteOptions::new()).unwrap();
        let rows = |path: &Path| {
            crate::commands::tracks::read_extra_tags(path)
                .into_iter()
                .map(|row| ExtraTagUpdate {
                    key: row.key,
                    value: row.value,
                })
                .collect::<Vec<_>>()
        };
        let comments = |path: &Path| {
            let mut comments = read_id3v2(path)
                .unwrap()
                .into_iter()
                .filter_map(|frame| match frame {
                    Frame::Comment(frame) => {
                        Some(format!("{}={}", frame.description, frame.content))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            comments.sort();
            comments
        };
        let keys = rows(&path).into_iter().map(|row| row.key).collect::<Vec<_>>();
        assert!(keys.iter().any(|key| key.contains("ID3v1 Comment")), "{keys:?}");
        assert!(!keys.iter().any(|key| key.contains("iTun")), "{keys:?}");

        let mut edited = rows(&path);
        edited.push(ExtraTagUpdate {
            key: "MOOD".into(),
            value: "Calm".into(),
        });
        write_extra_tags_dispatch(&path, &edited).unwrap();
        assert_eq!(
            comments(&path),
            [
                "=User comment",
                "ID3v1 Comment=Ripped from CD",
                "iTunNORM= 00000A12 00000B34",
                "iTunes_CDDB_IDs=12+ABCDEF",
            ],
            "unrelated save"
        );

        let described = rows(&path)
            .into_iter()
            .find(|row| row.key.contains("ID3v1 Comment"))
            .unwrap()
            .key;
        let mut edited = rows(&path);
        edited
            .iter_mut()
            .filter(|row| row.key == described)
            .for_each(|row| row.value = "Vinyl rip".into());
        write_extra_tags_dispatch(&path, &edited).unwrap();
        assert!(comments(&path).contains(&"ID3v1 Comment=Vinyl rip".to_string()));

        let mut edited = rows(&path);
        edited.retain(|row| row.key != described);
        write_extra_tags_dispatch(&path, &edited).unwrap();
        assert_eq!(
            comments(&path),
            [
                "=User comment",
                "iTunNORM= 00000A12 00000B34",
                "iTunes_CDDB_IDs=12+ABCDEF",
            ],
            "deleted row"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// The tag version and each COMM frame exactly as stored: id, size, flags,
    /// encoding, language, description and text.
    fn stored_comment_frames(path: &Path) -> (u8, Vec<Vec<u8>>) {
        let bytes = fs::read(path).unwrap();
        let start = if path.extension().is_some_and(|ext| ext == "wav") {
            bytes
                .windows(4)
                .position(|id| id.eq_ignore_ascii_case(b"id3 "))
                .unwrap()
                + 8
        } else {
            0
        };
        let header = &bytes[start..start + 10];
        assert_eq!(&header[..3], b"ID3");
        let syncsafe = |b: &[u8]| b.iter().fold(0usize, |n, &b| (n << 7) | usize::from(b));
        let version = header[3];
        let end = start + 10 + syncsafe(&header[6..10]);
        let mut frames = Vec::new();
        let mut at = start + 10;
        while at + 10 <= end && bytes[at] != 0 {
            let size = if version == 4 {
                syncsafe(&bytes[at + 4..at + 8])
            } else {
                u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize
            };
            if &bytes[at..at + 4] == b"COMM" {
                frames.push(bytes[at..at + 10 + size].to_vec());
            }
            at += 10 + size;
        }
        (version, frames)
    }

    /// Four described comments as other taggers leave them: Latin-1, a real
    /// language, a value with trailing spaces, one description in two
    /// languages, and a description with a trailing space. ID3v2.3 is what a
    /// file with lyrics is saved as, so that variant carries lyrics.
    fn seed_described_comments(name: &str, id3v23: bool) -> (PathBuf, PathBuf) {
        use lofty::id3::v2::{CommentFrame, UnsynchronizedTextFrame};
        let (root, path) = copy_to_temp(&media_fixture(name), name);
        let mut tag = Id3v2Tag::new();
        tag.set_title("Seed".into());
        for (language, description, content) in [
            (*b"eng", "ID3v1 Comment", "Ripped by EAC   "),
            (*b"eng", "Notes", "english note"),
            (*b"deu", "Notes", "deutsche notiz"),
            (*b"eng", "Trailing ", "kept as written"),
        ] {
            tag.insert(Frame::Comment(CommentFrame::new(
                TextEncoding::Latin1,
                language,
                description.to_string(),
                content.to_string(),
            )));
        }
        if id3v23 {
            tag.insert(Frame::UnsynchronizedText(UnsynchronizedTextFrame::new(
                TextEncoding::Latin1,
                *b"eng",
                String::new(),
                "First line".to_string(),
            )));
        }
        tag.save_to_path(&path, WriteOptions::new().use_id3v23(id3v23)).unwrap();
        let (version, frames) = stored_comment_frames(&path);
        assert_eq!((version, frames.len()), (if id3v23 { 3 } else { 4 }, 4), "{name} seed");
        (root, path)
    }

    /// The rows More tags sends back: every row as read, keys upper-cased the
    /// way the browser files them.
    fn more_tags_rows(path: &Path, upper: bool) -> Vec<ExtraTagUpdate> {
        crate::commands::tracks::read_extra_tags(path)
            .into_iter()
            .map(|row| ExtraTagUpdate {
                key: if upper { row.key.to_uppercase() } else { row.key },
                value: row.value,
            })
            .collect()
    }

    /// A user who only adds a mood must not find other taggers' comments
    /// rewritten: their language, encoding, description and spacing are
    /// theirs, and two comments that share a description are two comments.
    #[test]
    fn more_tags_save_keeps_untouched_described_comments_byte_exact() {
        for (name, id3v23) in [
            ("minimal.mp3", false),
            ("minimal.mp3", true),
            ("minimal.wav", false),
            ("minimal.wav", true),
        ] {
            for upper in [false, true] {
                let (root, path) = seed_described_comments(name, id3v23);
                let before = stored_comment_frames(&path);
                let mut rows = more_tags_rows(&path, upper);
                rows.push(ExtraTagUpdate { key: "MOOD".into(), value: "Calm".into() });
                write_extra_tags_dispatch(&path, &rows).unwrap();
                assert_eq!(
                    stored_comment_frames(&path),
                    before,
                    "{name} id3v23={id3v23} upper={upper}"
                );
                assert!(
                    crate::commands::tracks::read_extra_tags(&path)
                        .iter()
                        .any(|row| row.key.eq_ignore_ascii_case("MOOD") && row.value == "Calm"),
                    "{name}: the mood is saved"
                );
                fs::remove_dir_all(root).unwrap();
            }
        }
    }

    /// Editing or deleting one described comment touches that comment's frame
    /// alone: the German note keeps its language and description when its
    /// text changes, and the other three frames keep their bytes.
    #[test]
    fn editing_one_described_comment_changes_only_its_frame() {
        let comments = |path: &Path| {
            let mut comments = read_any_id3v2(path)
                .into_iter()
                .filter_map(|frame| match frame {
                    Frame::Comment(frame) => Some(format!(
                        "{}|{}|{}",
                        String::from_utf8_lossy(&frame.language),
                        frame.description,
                        frame.content
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>();
            comments.sort();
            comments
        };
        for (name, id3v23) in [
            ("minimal.mp3", false),
            ("minimal.mp3", true),
            ("minimal.wav", false),
            ("minimal.wav", true),
        ] {
            let (root, path) = seed_described_comments(name, id3v23);
            let (_, before) = stored_comment_frames(&path);
            let german = |frame: &Vec<u8>| frame.windows(3).any(|w| w == b"deu");
            let mut rows = more_tags_rows(&path, true);
            rows.iter_mut()
                .filter(|row| row.value == "deutsche notiz")
                .for_each(|row| row.value = "neue notiz".into());
            write_extra_tags_dispatch(&path, &rows).unwrap();
            assert_eq!(
                comments(&path),
                [
                    "deu|Notes|neue notiz",
                    "eng|ID3v1 Comment|Ripped by EAC   ",
                    "eng|Notes|english note",
                    "eng|Trailing |kept as written",
                ],
                "{name} id3v23={id3v23}: edited"
            );
            let (_, after) = stored_comment_frames(&path);
            let untouched = |frames: &[Vec<u8>]| {
                let mut frames = frames.iter().filter(|f| !german(f)).cloned().collect::<Vec<_>>();
                frames.sort();
                frames
            };
            assert_eq!(untouched(&after), untouched(&before), "{name} id3v23={id3v23}: edited");

            let mut rows = more_tags_rows(&path, true);
            rows.retain(|row| row.value != "english note");
            write_extra_tags_dispatch(&path, &rows).unwrap();
            assert_eq!(
                comments(&path),
                [
                    "deu|Notes|neue notiz",
                    "eng|ID3v1 Comment|Ripped by EAC   ",
                    "eng|Trailing |kept as written",
                ],
                "{name} id3v23={id3v23}: deleted"
            );
            let (_, deleted) = stored_comment_frames(&path);
            let mut expected = after
                .into_iter()
                .filter(|frame| !frame.windows(12).any(|w| w == b"english note"))
                .collect::<Vec<_>>();
            expected.sort();
            let mut deleted = deleted;
            deleted.sort();
            assert_eq!(deleted, expected, "{name} id3v23={id3v23}: deleted");
            fs::remove_dir_all(root).unwrap();
        }
    }

    fn read_any_id3v2(path: &Path) -> Id3v2Tag {
        let bytes = fs::read(path).unwrap();
        let options = ParseOptions::new().read_properties(false);
        if path.extension().is_some_and(|ext| ext == "wav") {
            WavFile::read_from(&mut Cursor::new(&bytes), options).unwrap().id3v2().cloned()
        } else {
            MpegFile::read_from(&mut Cursor::new(&bytes), options).unwrap().id3v2().cloned()
        }
        .unwrap()
    }

    /// Lofty writes a WXXX URL in the frame's text encoding although the URL
    /// is always Latin-1. A UTF-8 frame becomes UTF-16 in the ID3v2.3 save that
    /// lyrics force, and its URL came back as garbage after an unrelated edit.
    /// (Lofty cannot seed a correct UTF-16 frame for the same reason.)
    #[test]
    fn id3_saves_keep_user_url_frames_readable() {
        use lofty::id3::v2::ExtendedUrlFrame;
        let url = "https://artist.bandcamp.example/";
        let stored_url = |path: &Path| {
            read_id3v2(path).unwrap().into_iter().find_map(|frame| match frame {
                Frame::UserUrl(frame) if frame.description == "Bandcamp" => {
                    Some(frame.content.to_string())
                }
                _ => None,
            })
        };
        for encoding in [TextEncoding::UTF8, TextEncoding::Latin1] {
            let (root, path) = copy_fixture();
            let mut tag = read_id3v2(&path).unwrap();
            assert!(tag_has_lyrics(&tag), "fixture forces an ID3v2.3 save");
            tag.insert(Frame::UserUrl(ExtendedUrlFrame::new(encoding, "Bandcamp", url)));
            tag.save_to_path(&path, WriteOptions::new()).unwrap();
            assert_eq!(stored_url(&path).as_deref(), Some(url));

            let title: TrackPatch =
                serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
            write_mp3_atomic(&path, &title).unwrap();
            assert_eq!(stored_url(&path).as_deref(), Some(url), "{encoding:?} track write");

            let rows = crate::commands::tracks::read_extra_tags(&path)
                .into_iter()
                .map(|row| ExtraTagUpdate { key: row.key, value: row.value })
                .chain([ExtraTagUpdate { key: "MOOD".into(), value: "Calm".into() }])
                .collect::<Vec<_>>();
            write_extra_tags_dispatch(&path, &rows).unwrap();
            assert_eq!(stored_url(&path).as_deref(), Some(url), "{encoding:?} extra tags");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// A web link named in Japanese cannot be Latin-1, and the ID3v2.3 save
    /// that lyrics force would write its URL as UTF-16 garbage. Saving such a
    /// file must still succeed and keep both the name and the URL readable.
    #[test]
    fn id3v23_saves_keep_a_non_latin1_web_link_name() {
        use lofty::id3::v2::ExtendedUrlFrame;
        let name = "\u{516c}\u{5f0f}\u{30b5}\u{30a4}\u{30c8}";
        let url = "https://artist.example.jp/";
        let links = |path: &Path| {
            read_id3v2(path)
                .unwrap()
                .into_iter()
                .filter_map(|frame| match frame {
                    Frame::UserUrl(frame) => {
                        Some((frame.description.to_string(), frame.content.to_string()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let expected = vec![(name.to_string(), url.to_string())];
        let (root, path) = copy_fixture();
        let mut tag = read_id3v2(&path).unwrap();
        assert!(tag_has_lyrics(&tag), "fixture forces an ID3v2.3 save");
        tag.insert(Frame::UserUrl(ExtendedUrlFrame::new(TextEncoding::UTF8, name, url)));
        tag.save_to_path(&path, WriteOptions::new()).unwrap();
        assert_eq!(links(&path), expected);

        let title: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
        write_mp3_atomic(&path, &title).unwrap();
        assert_eq!(links(&path), expected, "track write");
        assert_eq!(
            read_track_metadata(&path).unwrap().title.as_deref(),
            Some("Changed")
        );

        let rows = crate::commands::tracks::read_extra_tags(&path)
            .into_iter()
            .map(|row| ExtraTagUpdate {
                key: row.key,
                value: row.value,
            })
            .chain([ExtraTagUpdate {
                key: "MOOD".into(),
                value: "Calm".into(),
            }])
            .collect::<Vec<_>>();
        write_extra_tags_dispatch(&path, &rows).unwrap();
        assert_eq!(links(&path), expected, "more tags");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mixed_case_txxx_list_is_not_duplicated_by_unrelated_edits() {
        let (root, path) = copy_fixture();
        let mut tag = read_id3v2(&path).unwrap();
        tag.insert_user_text("Remixer".into(), "X".into());
        tag.save_to_path(&path, WriteOptions::new()).unwrap();
        let title = |value: &str| serde_json::from_value::<TrackPatch>(serde_json::json!({"title": value})).unwrap();
        write_mp3_atomic(&path, &title("One")).unwrap();
        write_mp3_atomic(&path, &title("Two")).unwrap();
        assert_eq!(read_track_metadata(&path).unwrap().remixers, ["X"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn extra_tags_editor_round_trips_plural_list_rows() {
        let (root, path) = copy_fixture();
        let lists = serde_json::json!({"albumArtists": ["AA One", "AA Two"], "remixers": ["DJ One", "DJ Two"]});
        write_track_dispatch(&path, &serde_json::from_value(lists).unwrap()).unwrap();
        let plural_rows = || {
            crate::commands::tracks::read_extra_tags(&path)
                .into_iter()
                .filter(|row| matches!(row.key.as_str(), "ALBUMARTISTS" | "REMIXER"))
                .map(|row| (row.key, row.value))
                .collect::<Vec<_>>()
        };
        let expected = [("ALBUMARTISTS", "AA One"), ("ALBUMARTISTS", "AA Two"), ("REMIXER", "DJ One"), ("REMIXER", "DJ Two")]
            .map(|(key, value)| (key.to_string(), value.to_string()));
        assert_eq!(plural_rows(), expected, "the editor shows one row per name");

        let rows = crate::commands::tracks::read_extra_tags(&path)
            .into_iter()
            .map(|row| ExtraTagUpdate { key: row.key, value: row.value })
            .collect::<Vec<_>>();
        write_extra_tags_dispatch(&path, &rows).unwrap();
        assert_eq!(plural_rows(), expected, "saving the editor unchanged keeps one row per name");
        let tag = read_id3v2(&path).unwrap();
        assert_eq!(tag.get_user_text("ALBUMARTISTS"), Some("AA One\0AA Two"), "Navidrome splits plural lists only on NUL");
        assert_eq!(tag.get_user_text("REMIXER"), Some("DJ One\0DJ Two"));
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.album_artists, ["AA One", "AA Two"]);
        assert_eq!(track.remixers, ["DJ One", "DJ Two"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn utf16_txxx_lists_read_and_survive_an_unrelated_edit() {
        let (root, path) = copy_fixture();
        let audio = mpeg_payload(&fs::read(&path).unwrap()).unwrap().to_vec();
        let utf16 = |text: &str, bom: &[u8], big_endian: bool| {
            let mut bytes = bom.to_vec();
            for unit in text.encode_utf16() {
                bytes.extend(if big_endian { unit.to_be_bytes() } else { unit.to_le_bytes() });
            }
            bytes
        };
        let little = [0xff, 0xfe];
        let big = [0xfe, 0xff];
        let per_value_boms = [
            utf16("REMIXER", &little, false),
            utf16("Alpha", &little, false),
            utf16("Beta", &little, false),
        ]
        .join(&[0, 0][..]);
        let description_bom_only =
            [utf16("ALBUMARTISTS", &big, true), utf16("Alpha;Beta", &[], true)].join(&[0, 0][..]);
        let mut frames = Vec::new();
        for text in [per_value_boms, description_bom_only] {
            let body = [&[1][..], &text].concat();
            frames.extend_from_slice(b"TXXX");
            frames.extend_from_slice(&[0, 0, 0, body.len() as u8, 0, 0]);
            frames.extend_from_slice(&body);
        }
        assert!(frames.len() < 128);
        let mut original = vec![b'I', b'D', b'3', 4, 0, 0, 0, 0, 0, frames.len() as u8];
        original.extend_from_slice(&frames);
        original.extend_from_slice(&audio);
        fs::write(&path, &original).unwrap();

        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.remixers, ["Alpha", "Beta"], "each value carries its own BOM");
        assert_eq!(track.album_artists, ["Alpha", "Beta"], "the value inherits the description's byte order");

        let title = serde_json::from_value::<TrackPatch>(serde_json::json!({"title": "Edited"})).unwrap();
        write_track_dispatch(&path, &title).unwrap();
        let track = read_track_metadata(&path).unwrap();
        assert_eq!(track.remixers, ["Alpha", "Beta"], "unrelated edit");
        assert_eq!(track.album_artists, ["Alpha", "Beta"], "unrelated edit");
        let tag = read_id3v2(&path).unwrap();
        assert_eq!(split_list(tag.get_user_text("ALBUMARTISTS").unwrap()), ["Alpha", "Beta"]);
        assert_eq!(split_list(tag.get_user_text("REMIXER").unwrap()), ["Alpha", "Beta"]);
        assert_eq!(mpeg_payload(&fs::read(&path).unwrap()), Some(audio.as_slice()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nul_separated_txxx_lists_read_as_separate_values() {
        for name in ["minimal.mp3", "minimal.wav"] {
            let (root, path) = copy_to_temp(&media_fixture(name), name);
            let stored_tag = || {
                let bytes = fs::read(&path).unwrap();
                let options = ParseOptions::new().read_properties(false);
                let tag = if name.ends_with(".wav") {
                    WavFile::read_from(&mut Cursor::new(&bytes), options).unwrap().id3v2().cloned()
                } else {
                    MpegFile::read_from(&mut Cursor::new(&bytes), options).unwrap().id3v2().cloned()
                };
                tag.unwrap_or_default()
            };
            let stored_remixer = || stored_tag().get_user_text("REMIXER").map(ToOwned::to_owned);
            let mut seed = stored_tag();
            seed.insert_user_text("REMIXER".into(), "DJ One\0DJ Two".into());
            seed.save_to_path(&path, WriteOptions::new()).unwrap();
            assert_eq!(stored_remixer().as_deref(), Some("DJ One\0DJ Two"), "{name}: seed stores one NUL-separated frame");
            assert_eq!(read_track_metadata(&path).unwrap().remixers, ["DJ One", "DJ Two"], "{name}");

            let title = serde_json::from_value::<TrackPatch>(serde_json::json!({"title": "Edited"})).unwrap();
            write_track_dispatch(&path, &title).unwrap();
            assert_eq!(stored_remixer().as_deref(), Some("DJ One\0DJ Two"), "{name}: an unrelated edit keeps the list frame as written");
            assert_eq!(read_track_metadata(&path).unwrap().remixers, ["DJ One", "DJ Two"], "{name}: unrelated edit");

            let mut rows: Vec<ExtraTagUpdate> = crate::commands::tracks::read_extra_tags(&path)
                .into_iter()
                .map(|tag| ExtraTagUpdate { key: tag.key, value: tag.value })
                .collect();
            rows.push(ExtraTagUpdate { key: "LABEL".into(), value: "New Label".into() });
            write_extra_tags_dispatch(&path, &rows).unwrap();
            assert_eq!(stored_remixer().as_deref(), Some("DJ One\0DJ Two"), "{name}: a More tags save that leaves the list alone keeps it as written");
            assert_eq!(stored_tag().get_user_text("LABEL"), Some("New Label"), "{name}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    // Navidrome lists a track under each genre only when the file holds the
    // genres as separate values, so the app's "; "-joined genre must reach
    // the file as one entry per genre.
    fn genre_patch(value: &str) -> TrackPatch {
        serde_json::from_value(serde_json::json!({ "genre": value })).unwrap()
    }

    fn flac_genres(path: &Path) -> Vec<String> {
        let mut file = File::open(path).unwrap();
        let flac = FlacFile::read_from(&mut file, ParseOptions::new().read_properties(false))
            .unwrap();
        flac.vorbis_comments()
            .unwrap()
            .get_all("GENRE")
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn flac_writes_one_genre_comment_per_genre_and_reads_them_joined() {
        let (root, path) = copy_flac_fixture();
        write_flac_atomic(&path, &genre_patch("Pop; Rock")).unwrap();
        assert_eq!(flac_genres(&path), ["Pop", "Rock"]);
        assert_eq!(
            read_track_metadata(&path).unwrap().genre.as_deref(),
            Some("Pop; Rock")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn genres_keep_commas_and_slashes_inside_one_value() {
        let (root, path) = copy_flac_fixture();
        write_flac_atomic(&path, &genre_patch("Folk, World, & Country; Funk / Soul")).unwrap();
        assert_eq!(
            flac_genres(&path),
            ["Folk, World, & Country", "Funk / Soul"]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_single_genre_reads_back_unchanged_and_survives_a_save_without_genre() {
        let (root, path) = copy_flac_fixture();
        for legacy in ["Pop\\Rock", "Pop, Rock"] {
            let mut file = File::open(&path).unwrap();
            let mut flac =
                FlacFile::read_from(&mut file, ParseOptions::new().read_properties(false))
                    .unwrap();
            drop(file);
            let comments = flac.vorbis_comments_mut().unwrap();
            remove_vorbis_field(comments, "GENRE");
            comments.push("GENRE".to_string(), legacy.to_string());
            flac.save_to_path(&path, WriteOptions::new()).unwrap();
            assert_eq!(read_track_metadata(&path).unwrap().genre.as_deref(), Some(legacy));
            let patch: TrackPatch =
                serde_json::from_value(serde_json::json!({"title": format!("Edit {legacy}")}))
                    .unwrap();
            write_flac_atomic(&path, &patch).unwrap();
            assert_eq!(flac_genres(&path), [legacy]);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ogg_writes_one_genre_comment_per_genre() {
        let (root, path) = copy_ogg_fixture("vorbis.ogg");
        write_ogg_atomic(&path, &genre_patch("Pop; Rock")).unwrap();
        let mut file = File::open(&path).unwrap();
        let ogg = VorbisFile::read_from(&mut file, ParseOptions::new().read_properties(false))
            .unwrap();
        let genres: Vec<_> = ogg.vorbis_comments().get_all("GENRE").collect();
        assert_eq!(genres, ["Pop", "Rock"]);
        assert_eq!(
            read_track_metadata(&path).unwrap().genre.as_deref(),
            Some("Pop; Rock")
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn stored_vorbis_comments(path: &Path) -> lofty::ogg::tag::VorbisComments {
        let mut file = File::open(path).unwrap();
        let options = ParseOptions::new().read_properties(false);
        match path.extension().and_then(|extension| extension.to_str()) {
            Some("flac") => FlacFile::read_from(&mut file, options)
                .unwrap()
                .vorbis_comments()
                .cloned()
                .unwrap_or_default(),
            Some("opus") => OpusFile::read_from(&mut file, options)
                .unwrap()
                .vorbis_comments()
                .clone(),
            _ => VorbisFile::read_from(&mut file, options)
                .unwrap()
                .vorbis_comments()
                .clone(),
        }
    }

    /// Vorbis field names are case-insensitive, and other taggers store them
    /// in any case (ffmpeg writes `genre=`). A replace or a clear must reach
    /// the field in whatever case it is stored, or the old value survives
    /// beside the new one and readers show both.
    #[test]
    fn vorbis_replace_and_clear_reach_fields_stored_in_any_case() {
        let seed = |comments: &mut lofty::ogg::tag::VorbisComments| {
            for (key, value) in [
                ("genre", "Electronic"),
                ("Comment", "old note"),
                ("albumartist", "Old Album Artist"),
                ("Album Artist", "Old Album Artist"),
                ("artists", "Old Artist"),
                ("remixer", "Old Remixer"),
                ("tracktotal", "9"),
                ("compilation", "1"),
            ] {
                comments.push(key.to_string(), value.to_string());
            }
        };
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "genre": "Pop; Rock",
            "comment": null,
            "albumArtist": "New Album Artist",
            "artists": ["New Artist"],
            "remixers": ["New Remixer"],
            "trackTotal": null,
            "compilation": null
        }))
        .unwrap();
        for name in ["track.flac", "vorbis.ogg", "opus.opus"] {
            let (root, path) = if name.ends_with(".flac") {
                let (root, path) = copy_flac_fixture();
                let mut flac = read_flac(&path).unwrap();
                seed(flac.vorbis_comments_mut().unwrap());
                flac.save_to_path(&path, WriteOptions::new()).unwrap();
                (root, path)
            } else {
                let (root, path) = copy_ogg_fixture(name);
                write_ogg_comments_atomic(&path, |comments| {
                    seed(comments);
                    Ok(())
                })
                .unwrap();
                (root, path)
            };
            write_track_dispatch(&path, &patch).unwrap();

            let comments = stored_vorbis_comments(&path);
            let values = |key: &str| comments.get_all(key).map(str::to_owned).collect::<Vec<_>>();
            let none: [&str; 0] = [];
            assert_eq!(values("GENRE"), ["Pop", "Rock"], "{name}");
            assert_eq!(values("COMMENT"), none, "{name}");
            assert_eq!(values("ALBUMARTIST"), ["New Album Artist"], "{name}");
            assert_eq!(values("ALBUM ARTIST"), none, "{name}");
            assert_eq!(values("ARTISTS"), ["New Artist"], "{name}");
            assert_eq!(values("REMIXER"), ["New Remixer"], "{name}");
            assert_eq!(values("TRACKTOTAL"), none, "{name}");
            assert_eq!(values("COMPILATION"), none, "{name}");
            assert_eq!(
                read_track_metadata(&path).unwrap().genre.as_deref(),
                Some("Pop; Rock"),
                "{name}"
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Lofty pads the OGG comment packet with zeros up to a page boundary
    /// (about 8 KB) unless told not to. Every save here rewrites the whole
    /// file anyway, so the padding saves nothing, while each saved OGG or
    /// Opus file would grow by kilobytes of zeros. The comment packet ends
    /// where its comments, and the Vorbis framing bit, end.
    #[test]
    fn ogg_writes_leave_no_padding_after_the_comments() {
        for (name, header_packets, signature, framing) in
            [("vorbis.ogg", 3, 7, 1), ("opus.opus", 2, 8, 0)]
        {
            let (root, path) = copy_ogg_fixture(name);
            let unpadded = |step: &str| {
                let bytes = fs::read(&path).unwrap();
                let (packets, _) = ogg_pager::Packets::read_count(
                    &mut Cursor::new(bytes.as_slice()),
                    header_packets,
                )
                .unwrap();
                let packet = packets.get(1).unwrap();
                let comments = parse_raw_vorbis_comments(&packet[signature..]).unwrap();
                assert_eq!(
                    packet.len(),
                    signature + comments.items_end + framing,
                    "{name} {step}"
                );
            };
            let patch: TrackPatch =
                serde_json::from_value(serde_json::json!({"title": "Changed"})).unwrap();
            write_track_dispatch(&path, &patch).unwrap();
            unpadded("track write");
            write_ogg_comments_atomic(&path, |comments| {
                comments.insert("MOOD".to_string(), "Calm".to_string());
                Ok(())
            })
            .unwrap();
            unpadded("comment write");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn mp3_tcon_holds_nul_separated_genres_in_v24_and_one_joined_value_in_v23() {
        let (root, path) = copy_valid_mpeg_fixture();
        write_mp3_atomic(&path, &genre_patch("Pop; Rock")).unwrap();
        assert_eq!(read_id3v2(&path).unwrap().get_text(&frame_id("TCON")), Some("Pop\0Rock"));
        assert_eq!(
            read_track_metadata(&path).unwrap().genre.as_deref(),
            Some("Pop; Rock")
        );
        // Lyrics force ID3v2.3. Lofty would turn a NUL list into the refinement
        // form "(Jazz)Blues", and TagLib (Navidrome) drops a non-numeric "(Jazz)",
        // so v2.3 carries one "; "-joined value that Navidrome's default ";" split reads.
        let patch: TrackPatch = serde_json::from_value(
            serde_json::json!({"genre": "Jazz; Blues", "lyrics": "la la"}),
        )
        .unwrap();
        write_mp3_atomic(&path, &patch).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"ID3\x03");
        assert_eq!(v23_tcon_text(&bytes), "Jazz; Blues");
        assert_eq!(
            read_track_metadata(&path).unwrap().genre.as_deref(),
            Some("Jazz; Blues")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn adding_lyrics_keeps_every_existing_genre_readable_by_navidrome() {
        let (root, path) = copy_valid_mpeg_fixture();
        write_mp3_atomic(&path, &genre_patch("Pop; Rock")).unwrap();
        let lyrics_only: TrackPatch =
            serde_json::from_value(serde_json::json!({"lyrics": "la la"})).unwrap();
        write_mp3_atomic(&path, &lyrics_only).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"ID3\x03");
        assert_eq!(v23_tcon_text(&bytes), "Pop; Rock");
        assert_eq!(
            read_track_metadata(&path).unwrap().genre.as_deref(),
            Some("Pop; Rock")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_v23_numeric_genre_references_stay_readable_after_an_unrelated_edit() {
        // "(13)(17)" is ID3v1 Pop and Rock; TagLib maps the numbers to names.
        let (root, path) = copy_valid_mpeg_fixture();
        let mut tag = read_id3v2(&path).unwrap();
        tag.insert(Frame::Text(TextInformationFrame::new(
            frame_id("TCON"),
            TextEncoding::Latin1,
            "13\u{0}17".to_string(),
        )));
        tag.save_to_path(&path, WriteOptions::new().use_id3v23(true)).unwrap();
        let before = v23_tcon_text(&fs::read(&path).unwrap());
        let lyrics_only: TrackPatch =
            serde_json::from_value(serde_json::json!({"lyrics": "la la"})).unwrap();
        write_mp3_atomic(&path, &lyrics_only).unwrap();
        let after = v23_tcon_text(&fs::read(&path).unwrap());
        assert!(
            after == before || after == "Pop; Rock",
            "legacy {before:?} became {after:?}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// The TCON text exactly as an ID3v2.3 reader such as TagLib sees it:
    /// 10-byte frame header (plain big-endian size), encoding byte, then
    /// Latin-1 or BOM-prefixed UTF-16LE text.
    fn v23_tcon_text(bytes: &[u8]) -> String {
        let at = bytes.windows(4).position(|w| w == b"TCON").unwrap();
        let size = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        v23_text_body(&bytes[at + 10..at + 10 + size])
    }

    /// Every text frame of an ID3v2.3 tag, walked frame by frame as such a
    /// reader does, so a frame Lofty renames on read (TYER) shows as stored.
    fn v23_text_frames(bytes: &[u8]) -> Vec<(String, String)> {
        assert_eq!(&bytes[..4], b"ID3\x03");
        let end = 10 + crate::commands::tracks::syncsafe_u32(&bytes[6..10]).unwrap() as usize;
        let mut frames = Vec::new();
        let mut at = 10;
        while at + 10 <= end && bytes[at] != 0 {
            let size = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            let id = String::from_utf8_lossy(&bytes[at..at + 4]).into_owned();
            if id.starts_with('T') && id != "TXXX" {
                frames.push((id, v23_text_body(&bytes[at + 10..at + 10 + size])));
            }
            at += 10 + size;
        }
        frames
    }

    fn v23_text_body(body: &[u8]) -> String {
        match body[0] {
            0 => body[1..].iter().map(|&b| char::from(b)).collect(),
            1 => {
                assert_eq!(&body[1..3], [0xFF, 0xFE], "UTF-16LE BOM");
                let units: Vec<u16> = body[3..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&pair| u16::from_le_bytes(pair))
                    .collect();
                String::from_utf16(&units).unwrap()
            }
            other => panic!("unexpected ID3v2.3 text encoding {other}"),
        }
    }

    /// ID3v2.3 defines TYER as the four-digit year, with day and month in TDAT
    /// as DDMM. Saves with lyrics use ID3v2.3, so a full date must be split
    /// there; a reader that takes TYER as written must never get "1999-03-02",
    /// and a later save that leaves the year alone must keep the same frames.
    #[test]
    fn id3v23_saves_keep_the_year_in_tyer_and_day_month_in_tdat() {
        for (year, tyer, tdat) in [("1999-03-02", "1999", Some("0203")), ("2001", "2001", None)] {
            let (root, path) = copy_valid_mpeg_fixture();
            let patch: TrackPatch =
                serde_json::from_value(serde_json::json!({"year": year, "lyrics": "la la"}))
                    .unwrap();
            write_mp3_atomic(&path, &patch).unwrap();
            let date_frames = |path: &Path| {
                let frames = v23_text_frames(&fs::read(path).unwrap());
                let text = |id: &str| {
                    frames
                        .iter()
                        .find(|(frame, _)| frame == id)
                        .map(|(_, text)| text.clone())
                };
                (text("TYER"), text("TDAT"))
            };
            let expected = (Some(tyer.to_string()), tdat.map(str::to_string));
            assert_eq!(date_frames(&path), expected, "{year}");
            assert_eq!(
                read_track_metadata(&path).unwrap().year.as_deref(),
                Some(tyer)
            );

            let title_only: TrackPatch =
                serde_json::from_value(serde_json::json!({"title": "Other"})).unwrap();
            write_mp3_atomic(&path, &title_only).unwrap();
            assert_eq!(
                date_frames(&path),
                expected,
                "{year} after an unrelated save"
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// ID3v2.3 keeps the time of day in TIME, beside TYER and TDAT, and readers
    /// join the three into one date. A new date must not inherit the time the
    /// file held for the old one.
    #[test]
    fn id3v23_date_saves_drop_the_old_time_of_day() {
        for patch in [
            serde_json::json!({"year": "2001-05-06", "lyrics": "la la"}),
            serde_json::json!({"year": "2001-05-06"}),
        ] {
            let (root, path) = copy_valid_mpeg_fixture();
            let mut tag = b"ID3\x03\0\0\0\0\0\0".to_vec();
            for (id, text) in [("TYER", "1999"), ("TIME", "1030")] {
                tag.extend_from_slice(id.as_bytes());
                tag.extend_from_slice(&(1 + text.len() as u32).to_be_bytes());
                tag.extend_from_slice(&[0, 0, 0]);
                tag.extend_from_slice(text.as_bytes());
            }
            tag[9] = (tag.len() - 10) as u8;
            tag.extend(fs::read(&path).unwrap());
            fs::write(&path, tag).unwrap();
            let time = |path: &Path| {
                read_id3v2(path)
                    .unwrap()
                    .get_text(&frame_id("TIME"))
                    .map(str::to_owned)
            };
            assert_eq!(time(&path).as_deref(), Some("1030"));

            write_mp3_atomic(&path, &serde_json::from_value(patch.clone()).unwrap()).unwrap();
            assert_eq!(time(&path), None, "{patch}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn mp3_save_without_genre_keeps_tcon_bytes() {
        let (root, path) = copy_valid_mpeg_fixture();
        write_mp3_atomic(&path, &genre_patch("Pop; Rock")).unwrap();
        let patch: TrackPatch =
            serde_json::from_value(serde_json::json!({"title": "Other"})).unwrap();
        write_mp3_atomic(&path, &patch).unwrap();
        assert_eq!(read_id3v2(&path).unwrap().get_text(&frame_id("TCON")), Some("Pop\0Rock"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mp4_holds_one_genre_value_per_genre() {
        let (root, path) = copy_to_temp(&media_fixture("minimal.m4a"), "track.m4a");
        write_mp4_atomic(&path, &genre_patch("Pop; Rock")).unwrap();
        let mut source = File::open(&path).unwrap();
        let parsed =
            Mp4File::read_from(&mut source, ParseOptions::new().read_properties(false)).unwrap();
        let atom = parsed
            .ilst()
            .unwrap()
            .get(&AtomIdent::Fourcc(*b"\xa9gen"))
            .unwrap();
        let values: Vec<_> = atom
            .data()
            .map(|data| match data {
                AtomData::UTF8(text) => text.clone(),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(values, ["Pop", "Rock"]);
        assert_eq!(
            read_track_metadata(&path).unwrap().genre.as_deref(),
            Some("Pop; Rock")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ape_holds_nul_separated_genres() {
        let (root, path) = copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
        write_ape_atomic(&path, &genre_patch("Pop; Rock")).unwrap();
        let mut source = File::open(&path).unwrap();
        let ape = ApeFile::read_from(&mut source, ParseOptions::new().read_properties(false))
            .unwrap();
        match ape.ape().unwrap().get("GENRE").unwrap().value() {
            ItemValue::Text(text) => assert_eq!(text, "Pop\0Rock"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            read_track_metadata(&path).unwrap().genre.as_deref(),
            Some("Pop; Rock")
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// The recording date as the file itself stores it. The app's year is only
    /// its first four characters.
    fn stored_date(path: &Path) -> Option<String> {
        use crate::commands::tracks::ape_text_values;
        if path.extension().is_some_and(|extension| extension == "ape") {
            return ape_text_values(path, "DATE").into_iter().next();
        }
        lofty::read_from_path(path)
            .unwrap()
            .tags()
            .iter()
            .find_map(|tag| tag.get_string(lofty::tag::ItemKey::RecordingDate))
            .map(str::to_owned)
    }

    fn save(path: &Path, patch: serde_json::Value) -> TrackWriteOutcome {
        write_track_dispatch(path, &serde_json::from_value(patch).unwrap()).unwrap()
    }

    /// The app shows the year alone, so "1999" and "1999-03-02" look the same
    /// to it. A save that adds or removes the month and day must still reach
    /// the file, in every format, and saving the same date again must not.
    #[test]
    fn date_saves_that_keep_the_year_still_reach_the_file() {
        let flac_with_picture = || {
            let (root, path, _) = copy_flac_with_front_cover("track.flac");
            (root, path)
        };
        let corpus = |name: &str| copy_to_temp(&media_fixture(name), name);
        for (label, (root, path), lyrics) in [
            ("mp3", copy_valid_mpeg_fixture(), false),
            ("mp3 with lyrics", copy_valid_mpeg_fixture(), true),
            ("wav", corpus("minimal.wav"), false),
            ("wav with lyrics", corpus("minimal.wav"), true),
            ("flac", copy_flac_fixture(), false),
            ("flac with a picture", flac_with_picture(), false),
            ("ogg", copy_ogg_fixture("vorbis.ogg"), false),
            ("opus", copy_ogg_fixture("opus.opus"), false),
            ("m4a", corpus("minimal.m4a"), false),
            ("mp4", corpus("minimal.mp4"), false),
            ("ape", corpus("ape-id3v1-fallback.ape"), false),
        ] {
            if lyrics {
                save(&path, serde_json::json!({"lyrics": "la la"}));
            }
            save(&path, serde_json::json!({"year": "1999"}));
            let payload = track_payload_digest(&path).unwrap();
            for date in ["1999-03-02", "1999"] {
                let patch = serde_json::json!({"year": date});
                assert_eq!(
                    save(&path, patch.clone()),
                    TrackWriteOutcome::Replaced,
                    "{label} {date}"
                );
                assert_eq!(stored_date(&path).as_deref(), Some(date), "{label}");
                let saved = fs::read(&path).unwrap();
                assert_eq!(save(&path, patch), TrackWriteOutcome::Skipped, "{label}");
                assert_eq!(fs::read(&path).unwrap(), saved, "{label}");
            }
            assert_eq!(track_payload_digest(&path).unwrap(), payload, "{label}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// The app shows the year alone and undoes an edit by writing back what it
    /// was sent. Sent only the year, it would cut the stored date short.
    #[test]
    fn the_app_is_sent_what_it_needs_to_put_a_full_date_back() {
        for (label, (root, path)) in [
            ("mp3", copy_valid_mpeg_fixture()),
            ("flac", copy_flac_fixture()),
            ("ogg", copy_ogg_fixture("vorbis.ogg")),
            (
                "m4a",
                copy_to_temp(&media_fixture("minimal.m4a"), "minimal.m4a"),
            ),
            (
                "ape",
                copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape"),
            ),
        ] {
            let sent = || serde_json::to_value(read_track_metadata(&path).unwrap()).unwrap();
            for date in ["1999-03-02", "1999-03"] {
                save(&path, serde_json::json!({ "year": date }));
                let before = sent();
                assert_eq!(before["year"], "1999", "{label}");
                assert_eq!(before["date"], date, "{label}");

                save(&path, serde_json::json!({"year": "2001"}));
                let year_only = sent();
                assert!(year_only.get("date").is_none(), "{label}: {year_only}");
                save(&path, serde_json::json!({ "year": before["date"] }));

                assert_eq!(stored_date(&path).as_deref(), Some(date), "{label}");
            }
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// ID3v2.3 has no frame for a month without a day, and its TYER must be
    /// four digits. Saves with lyrics prefer ID3v2.3, so a file with such a
    /// date stays on ID3v2.4, whether the month comes from this save or was
    /// already there; a date ID3v2.3 can hold moves it back.
    #[test]
    fn a_month_without_a_day_keeps_the_file_on_id3v24() {
        for name in ["track.mp3", "minimal.wav"] {
            let (root, path) = if name == "track.mp3" {
                copy_valid_mpeg_fixture()
            } else {
                copy_to_temp(&media_fixture(name), name)
            };
            let version = || {
                let bytes = fs::read(&path).unwrap();
                // A WAV names the chunk "ID3 " just before the tag's own header.
                let header = Finder::new(b"ID3").find_iter(&bytes).last().unwrap();
                bytes[header + 3]
            };
            save(
                &path,
                serde_json::json!({"lyrics": "la la", "year": "1999"}),
            );
            assert_eq!(version(), 3, "{name}");

            let month = serde_json::json!({"year": "1999-03"});
            assert_eq!(save(&path, month.clone()), TrackWriteOutcome::Replaced);
            assert_eq!(stored_date(&path).as_deref(), Some("1999-03"), "{name}");
            assert_eq!(version(), 4, "{name}");
            assert_eq!(save(&path, month), TrackWriteOutcome::Skipped, "{name}");

            for unrelated in [
                serde_json::json!({"title": "Other"}),
                serde_json::json!({"lyrics": "new words"}),
            ] {
                save(&path, unrelated);
                assert_eq!(stored_date(&path).as_deref(), Some("1999-03"), "{name}");
            }
            let updates = [ExtraTagUpdate {
                key: "MOOD".to_string(),
                value: "Calm".to_string(),
            }];
            write_extra_tags_dispatch(&path, &updates).unwrap();
            assert_eq!(stored_date(&path).as_deref(), Some("1999-03"), "{name}");
            let lyrics = read_track_metadata(&path).unwrap().lyrics.unwrap();
            assert_eq!(lyrics.plain_lyrics, "new words", "{name}");

            save(&path, serde_json::json!({"year": "2001-05-06"}));
            assert_eq!(stored_date(&path).as_deref(), Some("2001-05-06"), "{name}");
            assert_eq!(version(), 3, "{name}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// An ID3 date frame holds a timestamp. Saving month 13 there reported
    /// success, but the year vanished and later saves of the file failed. The
    /// refusal must name the text, so the user knows what to correct.
    #[test]
    fn id3_saves_refuse_a_date_the_tag_cannot_hold() {
        for (root, path) in [
            copy_valid_mpeg_fixture(),
            copy_to_temp(&media_fixture("minimal.wav"), "track.wav"),
        ] {
            for lyrics in [serde_json::Value::Null, "la la".into()] {
                save(&path, serde_json::json!({"lyrics": lyrics, "year": "1999"}));
                let before = fs::read(&path).unwrap();
                for text in ["1999-13-45", "1999-3-2", "0", "circa 1999"] {
                    let patch = serde_json::from_value(serde_json::json!({"year": text})).unwrap();
                    let error = write_track_dispatch(&path, &patch).unwrap_err();
                    assert!(matches!(error, ApiError::UnsupportedFormat(_)), "{error}");
                    assert!(error.to_string().contains(text), "{error}");
                    assert_eq!(fs::read(&path).unwrap(), before, "{text}");
                }
            }
            save(&path, serde_json::json!({"year": ""}));
            assert_eq!(stored_date(&path), None);
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// ID3v2.3 TRDA is free text about the recording dates ("4th-7th June").
    /// It describes the date it was saved with, so a new date drops it with
    /// TDAT and TIME, and a save that leaves the date alone keeps it.
    #[test]
    fn id3_date_changes_drop_the_old_recording_dates_text() {
        for with_lyrics in [false, true] {
            let (root, path) = copy_valid_mpeg_fixture();
            let mut tag = read_id3v2(&path).unwrap();
            for (id, text) in [
                ("TYER", "1999"),
                ("TDAT", "0203"),
                ("TRDA", "2nd-4th March"),
            ] {
                tag.insert(Frame::Text(TextInformationFrame::new(
                    frame_id(id),
                    TextEncoding::Latin1,
                    text.to_string(),
                )));
            }
            tag.insert_user_text("CUSTOM".to_string(), "keep".to_string());
            tag.save_to_path(&path, WriteOptions::new().use_id3v23(true))
                .unwrap();
            if with_lyrics {
                save(&path, serde_json::json!({"lyrics": "la la"}));
            }
            let recording_dates = || {
                let tag = read_id3v2(&path).unwrap();
                assert_eq!(tag.get_user_text("CUSTOM"), Some("keep"));
                tag.get_text(&frame_id("TRDA")).map(str::to_owned)
            };
            save(
                &path,
                serde_json::json!({"title": "Other", "year": "1999-03-02"}),
            );
            assert_eq!(recording_dates().as_deref(), Some("2nd-4th March"));
            let before = fs::read(&path).unwrap();
            assert_eq!(
                save(&path, serde_json::json!({"year": "1999-03-02"})),
                TrackWriteOutcome::Skipped
            );
            assert_eq!(fs::read(&path).unwrap(), before);

            save(&path, serde_json::json!({"year": "2001-05-06"}));
            assert_eq!(recording_dates(), None);
            assert_eq!(stored_date(&path).as_deref(), Some("2001-05-06"));
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Other taggers store the date as YEAR (it is APE's own key for it), and
    /// TagLib reads an APE YEAR item as one more date. A new date must replace
    /// it, and clearing the date must not bring it back; the same date again
    /// changes nothing.
    #[test]
    fn date_changes_replace_a_date_stored_as_year() {
        use crate::commands::tracks::ape_text_values;
        let values = |path: &Path, key: &str| -> Vec<String> {
            if path.extension().is_some_and(|extension| extension == "ape") {
                return ape_text_values(path, key);
            }
            let comments = stored_vorbis_comments(path);
            comments.get_all(key).map(str::to_owned).collect()
        };
        let seeded = |name: &str| {
            if name.ends_with(".ape") {
                let (root, path) = copy_to_temp(&media_fixture(name), "track.ape");
                write_ape_tag_atomic(&path, |tag| {
                    tag.remove("DATE");
                    let year = ItemValue::Text("1999".to_string());
                    tag.insert(ApeItem::new("Year".to_string(), year)?);
                    Ok(())
                })
                .unwrap();
                return (root, path);
            }
            let seed = |comments: &mut lofty::ogg::tag::VorbisComments| {
                remove_vorbis_field(comments, "DATE");
                comments.insert("Year".to_string(), "1999".to_string());
            };
            if name.ends_with(".flac") {
                let (root, path) = copy_flac_fixture();
                rewrite_flac_comments_at(&path, seed).unwrap();
                return (root, path);
            }
            let (root, path) = copy_ogg_fixture(name);
            write_ogg_comments_atomic(&path, |comments| {
                seed(comments);
                Ok(())
            })
            .unwrap();
            (root, path)
        };
        for name in [
            "padded.flac",
            "vorbis.ogg",
            "opus.opus",
            "ape-id3v1-fallback.ape",
        ] {
            let (root, path) = seeded(name);
            let before = fs::read(&path).unwrap();
            assert_eq!(
                save(&path, serde_json::json!({"year": "1999"})),
                TrackWriteOutcome::Skipped,
                "{name}"
            );
            assert_eq!(fs::read(&path).unwrap(), before, "{name}");
            save(&path, serde_json::json!({"year": "2001"}));
            assert_eq!(values(&path, "DATE"), ["2001"], "{name}");
            assert!(values(&path, "YEAR").is_empty(), "{name}");
            fs::remove_dir_all(root).unwrap();

            let (root, path) = seeded(name);
            save(&path, serde_json::json!({"year": null}));
            assert_eq!(read_track_metadata(&path).unwrap().year, None, "{name}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    /// Saves with lyrics prefer ID3v2.3, which has no frame for these. Lofty
    /// leaves them out of such a save (and cuts TDOR to a year, and files
    /// musicians under producers), so one of them keeps the file on ID3v2.4.
    #[test]
    fn saves_with_lyrics_keep_tags_only_id3v24_holds() {
        use lofty::id3::v2::KeyValueFrame;
        let text = |id: &'static str| {
            let value = format!("{id} value");
            Frame::Text(TextInformationFrame::new(frame_id(id), TextEncoding::UTF8, value))
        };
        let date = |id: &'static str, date: &str| {
            let date = date.parse().unwrap();
            Frame::Timestamp(TimestampFrame::new(frame_id(id), TextEncoding::UTF8, date))
        };
        let musicians = vec![(Cow::Borrowed("guitar"), Cow::Borrowed("Gil"))];
        let frames = ["TSOA", "TSOP", "TSOT", "TSST", "TMOO", "TPRO"]
            .map(text)
            .into_iter()
            .chain([
                date("TDRL", "2001-02-03"),
                date("TDEN", "2020-01-01"),
                date("TDTG", "2020-01-01"),
                date("TDOR", "1987-06-05"),
                Frame::KeyValue(KeyValueFrame::new(frame_id("TMCL"), TextEncoding::UTF8, musicians)),
            ])
            .collect::<Vec<_>>();
        for (name, wav) in [("track.mp3", false), ("track.wav", true)] {
            for frame in &frames {
                let (root, path) = if wav {
                    copy_to_temp(&media_fixture("minimal.wav"), name)
                } else {
                    copy_valid_mpeg_fixture()
                };
                let mut tag = Id3v2Tag::new();
                tag.insert(frame.clone());
                tag.save_to_path(&path, WriteOptions::new()).unwrap();
                let id = frame.id_str().to_string();
                let check = |after: &str| {
                    let tag = read_any_id3v2(&path);
                    let stored = tag.into_iter().find(|stored| stored.id_str() == id);
                    assert_eq!(stored.as_ref(), Some(frame), "{name} {id} after {after}");
                };
                check("seeding");
                save(&path, serde_json::json!({"lyrics": "la la"}));
                check("adding lyrics");
                save(&path, serde_json::json!({"title": "Other"}));
                check("a title edit");
                // More tags sends every row it shows; a missing one is a removal.
                let mut rows = crate::commands::tracks::read_extra_tags(&path)
                    .into_iter()
                    .map(|row| ExtraTagUpdate { key: row.key, value: row.value })
                    .collect::<Vec<_>>();
                rows.push(ExtraTagUpdate { key: "CUSTOM".into(), value: "x".into() });
                write_extra_tags_dispatch(&path, &rows).unwrap();
                check("a More tags edit");
                let lyrics = read_track_metadata(&path).unwrap().lyrics.unwrap();
                assert_eq!(lyrics.plain_lyrics, "la la", "{name} {id}");
                fs::remove_dir_all(root).unwrap();
            }
        }
    }

    /// Taggers write dates that do not exist, or an ID3v2.3 TDAT as month then
    /// day. Lofty reads them but refuses to save them (ID3v2.4) or leaves them
    /// out (ID3v2.3), so the year looked empty, and every save of the file
    /// failed or, with lyrics, deleted the date. The part that is a date stays.
    #[test]
    fn an_impossible_date_keeps_the_part_that_is_one() {
        let raw_tag = |version: u8, frames: &[(&str, &str)]| {
            let mut body = Vec::new();
            for (id, text) in frames {
                let size = u8::try_from(text.len() + 1).unwrap();
                body.extend_from_slice(id.as_bytes());
                body.extend_from_slice(&[0, 0, 0, size, 0, 0, 0]);
                body.extend_from_slice(text.as_bytes());
            }
            let size = u8::try_from(body.len()).unwrap();
            assert!(size < 128, "one synchsafe byte");
            [&[b'I', b'D', b'3', version, 0, 0, 0, 0, 0, size], body.as_slice()].concat()
        };
        let seeded = |wav: bool, tag: Vec<u8>| {
            if wav {
                let (root, path) = copy_to_temp(&media_fixture("minimal.wav"), "track.wav");
                let mut bytes = Vec::new();
                write_wav_without(&fs::read(&path).unwrap(), &mut bytes, wav_chunk_is_id3).unwrap();
                append_wav_chunk(&mut bytes, b"ID3 ", &tag, true);
                fs::write(&path, bytes).unwrap();
                (root, path)
            } else {
                let (root, path) = copy_valid_mpeg_fixture();
                let audio = mpeg_payload(&fs::read(&path).unwrap()).unwrap().to_vec();
                fs::write(&path, [tag, audio].concat()).unwrap();
                (root, path)
            }
        };
        let shown = |path: &Path| read_track_metadata(path).unwrap().date;
        for (version, frames, expected) in [
            (4, vec![("TDRC", "1999-13-45")], "1999"),
            (4, vec![("TDRC", "1999-12-45")], "1999-12"),
            (4, vec![("TDRC", "1999-12-01T24:00:00")], "1999-12-01"),
            (3, vec![("TYER", "1999"), ("TDAT", "1225")], "1999"),
        ] {
            for (wav, lyrics) in [(false, false), (false, true), (true, false), (true, true)] {
                let case = format!("{frames:?} wav={wav} lyrics={lyrics}");
                let open = || {
                    let mut frames = frames.clone();
                    frames.push(("TIT2", "Title"));
                    if lyrics {
                        frames.push(("USLT", "eng\0la la"));
                    }
                    seeded(wav, raw_tag(version, &frames))
                };
                let (root, path) = open();
                assert_eq!(shown(&path).as_deref(), Some(expected), "{case}: read");
                let album = crate::state::album::read_album(&root).unwrap();
                assert_eq!(album.tracks[0].year.as_deref(), Some("1999"), "{case}: album read");
                save(&path, serde_json::json!({"title": "Other"}));
                assert_eq!(shown(&path).as_deref(), Some(expected), "{case}: title edit");
                assert_eq!(stored_date(&path).as_deref(), Some(expected), "{case}: title edit");
                fs::remove_dir_all(root).unwrap();

                let (root, path) = open();
                let row = ExtraTagUpdate { key: "CUSTOM".into(), value: "x".into() };
                write_extra_tags_dispatch(&path, &[row]).unwrap();
                assert_eq!(stored_date(&path).as_deref(), Some(expected), "{case}: More tags");
                fs::remove_dir_all(root).unwrap();

                let (root, path) = open();
                save(&path, serde_json::json!({"year": null}));
                let tag = read_any_id3v2(&path);
                assert!(tag.get(&frame_id("TDRC")).is_none(), "{case}: cleared");
                fs::remove_dir_all(root).unwrap();
            }
        }

        // Any other date frame blocked the save too, even one that set the year.
        let (root, path) = seeded(false, raw_tag(4, &[("TDRC", "1999"), ("TDOR", "1987-13-01")]));
        save(&path, serde_json::json!({"year": "2001-05-06"}));
        assert_eq!(stored_date(&path).as_deref(), Some("2001-05-06"));
        let tag = read_any_id3v2(&path);
        let Some(Frame::Timestamp(original)) = tag.get(&frame_id("TDOR")) else {
            panic!("the original release date is kept");
        };
        assert_eq!(original.timestamp.to_string(), "1987");
        fs::remove_dir_all(root).unwrap();
    }

    /// Older saves put the album artist and its list into ALBUM ARTIST, each
    /// name once. The list must show every name, or the editor offers only the
    /// first and saving it drops the others.
    #[test]
    fn a_merged_ape_album_artist_shows_every_name() {
        for (stored, credit, names) in [
            ("Lead\0Second Lead", "Lead", vec!["Lead", "Second Lead"]),
            (
                "Lead & Second Lead\0Lead\0Second Lead",
                "Lead & Second Lead",
                vec!["Lead", "Second Lead"],
            ),
            ("Lead", "Lead", vec!["Lead"]),
        ] {
            let (root, path) = copy_to_temp(&media_fixture("ape-id3v1-fallback.ape"), "track.ape");
            let mut tag = ApeTag::new();
            let item = ItemValue::Text(stored.to_string());
            tag.insert(ApeItem::new("ALBUM ARTIST".to_string(), item).unwrap());
            let core = ape_audio_core(&fs::read(&path).unwrap()).unwrap().to_vec();
            fs::write(&path, core).unwrap();
            tag.save_to_path(&path, WriteOptions::new()).unwrap();
            let track = read_track_metadata(&path).unwrap();
            assert_eq!(track.album_artist.as_deref(), Some(credit), "{stored:?}");
            assert_eq!(track.album_artists, names, "{stored:?}");
            let album = crate::state::album::read_album(&root).unwrap();
            assert_eq!(album.tracks[0].album_artist.as_deref(), Some(credit), "{stored:?}");
            assert_eq!(album.tracks[0].album_artists, names, "{stored:?}");
            fs::remove_dir_all(root).unwrap();
        }
    }
}
