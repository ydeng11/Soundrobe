//! Desktop commands over `soundrobe_lib::commands::auto_tag`.

use soundrobe_lib::commands::auto_tag::{
    auto_tag_event, complete_auto_tag_run, fields, resolve_or_review_album, AutoTagOutcome,
    AutoTagRetryContexts, AutoTagServices, EvidenceCheckpoint, EVIDENCE_CHECKPOINT,
};
use soundrobe_lib::commands::auto_tag_review::{active_review, ReviewStore, ACTIVE_REVIEW};
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::config::ConfigState;
use soundrobe_lib::state::providers::ProviderState;
use soundrobe_lib::state::sqlite::CacheState;
use soundrobe_lib::state::tasks::{TaskRegistry, TaskStatus};
use soundrobe_lib::state::worker::WorkerStore;
use soundrobe_lib::state::write_queue::WriteQueue;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

#[tauri::command]
pub fn album_auto_tag(
    album_path: String,
    field_review: Option<fields::FieldReviewRequest>,
    app: AppHandle,
    tasks: State<'_, TaskRegistry>,
) -> Result<String, ApiError> {
    if !Path::new(&album_path).is_dir() {
        return Err(ApiError::Message(format!(
            "Album directory does not exist: {album_path}"
        )));
    }
    let task_id = tasks.create("auto-tag", 9, "Starting...");
    let spawned_task_id = task_id.clone();
    tauri::async_runtime::spawn(async move {
        let path = PathBuf::from(album_path);
        let tasks = app.state::<TaskRegistry>();
        let Some(cancelled) = tasks.cancellation(&spawned_task_id) else {
            return;
        };
        let config_state = app.state::<ConfigState>();
        let alias_file = config_state.alias_file_path();
        let config = config_state.raw();
        let providers = app.state::<ProviderState>();
        let cache = app.state::<CacheState>();
        let queue = app.state::<WriteQueue>();
        let worker = app.state::<WorkerStore>();
        let progress_app = app.clone();
        let progress_task_id = spawned_task_id.clone();
        let report_app = app.clone();
        let report_task_id = spawned_task_id.clone();
        let reviews = app.state::<ReviewStore>();
        let review = match queue
            .run_exclusive_checked(async {
                worker
                    .claim_desktop_run(&path, &spawned_task_id)
                    .map_err(ApiError::Message)?;
                reviews.begin(&spawned_task_id, &path)
            })
            .await
            .map_err(ApiError::from)
            .and_then(|result| result)
        {
            Ok(review) => review,
            Err(error) => {
                if let Err(persistence) = worker.finish_with_evidence(&path, &spawned_task_id, "failed", Some("review_start_failed"), None, &serde_json::json!({"proofVersion":1,"coreReceipts":[],"error":error.to_string()})) {
                    tracing::error!(%persistence, "auto-tag start failure could not be persisted by this owner");
                }
                tasks.finish(
                    &spawned_task_id,
                    TaskStatus::Failed,
                    error.to_string(),
                    serde_json::json!({"error": error.to_string()}),
                );
                return;
            }
        };
        let checkpoint_worker = worker.inner().clone();
        let checkpoint_path = path.clone();
        let checkpoint_run = spawned_task_id.clone();
        let checkpoint: EvidenceCheckpoint = Arc::new(move |value| {
            checkpoint_worker.checkpoint_evidence(&checkpoint_path, &checkpoint_run, &value)
        });
        let resolver = ACTIVE_REVIEW.scope(
            review,
            resolve_or_review_album(
                &path,
                field_review,
                &config,
                AutoTagServices {
                    providers: &providers,
                    cache: &cache,
                    queue: &queue,
                    alias_file: &alias_file,
                },
                &cancelled,
                Some(AutoTagRetryContexts::new(Arc::clone(&cancelled))),
                |candidate| {
                    worker
                        .record_review_flag(&path, candidate.review_reason(), &spawned_task_id)
                        .map_err(ApiError::Message)
                },
                move |step, message| {
                    let tasks = progress_app.state::<TaskRegistry>();
                    if tasks.update(&progress_task_id, step, message) {
                        let _ = progress_app.emit(
                            "auto-tag:event",
                            auto_tag_event(&progress_task_id, "progress", message, step, None),
                        );
                    }
                },
                move |kind, message, data| {
                    if let Some(review) = active_review() {
                        review.event(kind, &message, data.as_ref());
                    }
                    let progress = report_app
                        .state::<TaskRegistry>()
                        .get(&report_task_id)
                        .map(|task| task.progress)
                        .unwrap_or(0);
                    let _ = report_app.emit(
                        "auto-tag:event",
                        auto_tag_event(&report_task_id, kind, message, progress, data),
                    );
                },
            ),
        );
        let operation = EVIDENCE_CHECKPOINT.scope(checkpoint, resolver).await;

        let (review_outcome, review_result) = match &operation {
            Ok(result) => (
                if result.outcome == AutoTagOutcome::Applied {
                    "applied"
                } else {
                    "needs_review"
                },
                serde_json::to_value(result).unwrap_or_default(),
            ),
            Err(error) => (
                if cancelled.load(Ordering::Acquire) {
                    "cancelled"
                } else {
                    "failed"
                },
                serde_json::json!({"error": error.to_string()}),
            ),
        };
        let review_finished = queue
            .run_exclusive_checked(async {
                reviews.finish(&spawned_task_id, review_outcome, review_result)
            })
            .await
            .map_err(ApiError::from)
            .and_then(|result| result);
        let operation = match operation.and_then(|result| review_finished.map(|()| result)) {
            Ok(result) => {
                let mut data = serde_json::to_value(&result).unwrap_or_default();
                data["reviewId"] = serde_json::json!(spawned_task_id);
                complete_auto_tag_run(
                    &worker,
                    &tasks,
                    &queue,
                    &path,
                    &spawned_task_id,
                    &result,
                    data,
                )
                .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = &operation {
            let status = if cancelled.load(Ordering::Acquire) {
                "cancelled"
            } else {
                "failed"
            };
            if let Err(persistence) = worker.finish_with_evidence(
                &path,
                &spawned_task_id,
                status,
                Some("auto_tag_incomplete"),
                None,
                &serde_json::json!({"proofVersion":1,"coreReceipts":[],"error":error.to_string()}),
            ) {
                tracing::error!(%persistence, "auto-tag terminal failure could not be persisted by this owner");
            }
        }

        match operation {
            Ok((status, message, data)) => {
                let kind = if status == TaskStatus::Completed {
                    "completed"
                } else {
                    "needs_review"
                };
                let _ = app.emit(
                    "auto-tag:event",
                    auto_tag_event(&spawned_task_id, kind, message, 9, Some(data)),
                );
            }
            Err(error) if cancelled.load(Ordering::Acquire) => {
                let progress = tasks
                    .get(&spawned_task_id)
                    .map(|task| task.progress)
                    .unwrap_or(0);
                tasks.finish(
                    &spawned_task_id,
                    TaskStatus::Cancelled,
                    "Cancelled",
                    serde_json::json!({"reviewId": spawned_task_id}),
                );
                let _ = app.emit(
                    "auto-tag:event",
                    auto_tag_event(&spawned_task_id, "cancelled", "Cancelled", progress, None),
                );
                tracing::debug!(%error, "auto-tag task cancelled");
            }
            Err(error) => {
                let message = error.to_string();
                let data = serde_json::json!({"error": message, "reviewId": spawned_task_id});
                tasks.finish(&spawned_task_id, TaskStatus::Failed, &message, data.clone());
                let _ = app.emit(
                    "auto-tag:event",
                    auto_tag_event(&spawned_task_id, "failed", message, 0, Some(data)),
                );
            }
        }
    });
    Ok(task_id)
}
