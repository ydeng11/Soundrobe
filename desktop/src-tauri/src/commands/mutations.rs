//! Desktop commands over `soundrobe_lib::commands::mutations`.

use crate::state::events::AppEvents;
use serde::Serialize;
use soundrobe_lib::commands::mutations::{
    batch_write_with_readback, delete_files_queued, rename_track_queued, sibling_temp_path,
    write_extra_tags_batch_with_readback, write_extra_tags_with_readback, write_track_dispatch,
    write_track_with_readback, BatchWriteResult, DeleteFileResult, ExtraTagBatchUpdate,
    ExtraTagUpdate, TrackPatch, TrackUpdate, TrackWriteOutcome,
};
use soundrobe_lib::commands::tracks::{read_track_metadata, TrackData};
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::events::EventSink;
use soundrobe_lib::state::write_queue::WriteQueue;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::State;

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

#[tauri::command]
pub async fn track_write(
    path: String,
    fields: TrackPatch,
    queue: State<'_, WriteQueue>,
) -> Result<TrackData, ApiError> {
    write_track_with_readback(&queue, PathBuf::from(path), fields).await
}

#[tauri::command]
pub async fn tracks_batch_write(
    app: tauri::AppHandle,
    updates: Vec<TrackUpdate>,
    queue: State<'_, WriteQueue>,
) -> Result<BatchWriteResult, ApiError> {
    batch_write_with_readback(
        &queue,
        updates,
        Some(Arc::new(AppEvents(app)) as Arc<dyn EventSink>),
    )
    .await
}

#[tauri::command]
pub async fn track_extra_tags_write(
    track_path: String,
    tags: Vec<ExtraTagUpdate>,
    queue: State<'_, WriteQueue>,
) -> Result<TrackData, ApiError> {
    write_extra_tags_with_readback(&queue, PathBuf::from(track_path), tags).await
}

/// Helper: record a single probe phase outcome.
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

async fn run_volume_probe<T: Send + 'static>(
    queue: &WriteQueue,
    path: String,
    probe: impl FnOnce(String) -> T + Send + 'static,
) -> Result<T, ApiError> {
    queue
        .run_checked(async {
            let probe_queue = queue.clone();
            soundrobe_lib::state::write_queue::spawn_write_blocking(move || {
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
#[tauri::command]
pub async fn volume_probe_write(
    path: String,
    queue: State<'_, WriteQueue>,
) -> Result<WriteProbeResult, ApiError> {
    run_volume_probe(&queue, path, probe_write).await
}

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

/// Diagnostic: copies `path` to a sibling `.probe-test.flac`, runs the real
/// `write_track_dispatch` with the given JSON field patch on the copy, reads
/// back before/after metadata, cleans up, and reports everything.
#[tauri::command]
pub async fn volume_probe_write_real(
    path: String,
    patch_json: serde_json::Value,
    queue: State<'_, WriteQueue>,
) -> Result<RealWriteProbeResult, ApiError> {
    run_volume_probe(&queue, path, move |path| probe_write_real(path, patch_json)).await
}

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

#[tauri::command]
pub fn file_exists(file_path: String) -> bool {
    fs::metadata(&file_path).is_ok()
}

#[tauri::command]
pub async fn track_delete_files(
    file_paths: Vec<String>,
    queue: State<'_, WriteQueue>,
) -> Result<Vec<DeleteFileResult>, ApiError> {
    Ok(delete_files_queued(&queue, file_paths).await?)
}

#[tauri::command]
pub async fn track_rename(
    old_path: String,
    new_path: String,
    queue: State<'_, WriteQueue>,
) -> Result<TrackData, ApiError> {
    rename_track_queued(&queue, PathBuf::from(old_path), PathBuf::from(new_path)).await
}

#[tauri::command]
pub async fn tracks_batch_write_extra_tags(
    updates: Vec<ExtraTagBatchUpdate>,
    queue: State<'_, WriteQueue>,
) -> Result<Vec<TrackData>, ApiError> {
    write_extra_tags_batch_with_readback(&queue, updates).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_exists_matches_files_directories_and_missing_paths() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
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
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn marked_profile_refuses_write_probes_before_any_sibling_changes() {
        use soundrobe_lib::state::{library_authority::nominate, worker::WorkerStore};
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let path = root.join("track.mp3");
        fs::create_dir_all(&root).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../test/fixtures/tauri/media-corpus/minimal.mp3"),
            &path,
        )
        .unwrap();
        let worker = WorkerStore::new_in(root.join("own"));
        assert!(worker.initialize());
        let queue = WriteQueue::for_profile(&root.join("own"), None)
            .unwrap()
            .with_library_authority()
            .unwrap()
            .with_recovery_worker(Arc::new(worker))
            .unwrap();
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
}
