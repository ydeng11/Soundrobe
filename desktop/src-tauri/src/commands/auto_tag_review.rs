//! Desktop commands over `soundrobe_lib::commands::auto_tag_review`.

use soundrobe_lib::commands::auto_tag_review::{ReviewDetail, ReviewStore};
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::write_queue::WriteQueue;
use std::path::PathBuf;
use tauri::State;

#[tauri::command]
pub fn auto_tag_reviews_clear(store: State<'_, ReviewStore>) -> Result<(), ApiError> {
    store.clear()
}

#[tauri::command]
pub fn auto_tag_reviews_list(store: State<'_, ReviewStore>) -> Result<Vec<ReviewDetail>, ApiError> {
    store.list()
}

#[tauri::command]
pub fn auto_tag_review_get(
    review_id: String,
    store: State<'_, ReviewStore>,
) -> Result<ReviewDetail, ApiError> {
    store.get(&review_id)
}

#[tauri::command]
pub async fn auto_tag_review_keep(
    review_id: String,
    store: State<'_, ReviewStore>,
    queue: State<'_, WriteQueue>,
) -> Result<ReviewDetail, ApiError> {
    queue
        .run_exclusive_checked(async { store.keep(&review_id) })
        .await?
}

#[tauri::command]
pub async fn auto_tag_review_revert(
    review_id: String,
    store: State<'_, ReviewStore>,
    queue: State<'_, WriteQueue>,
) -> Result<ReviewDetail, ApiError> {
    queue
        .run_exclusive_checked(async { store.revert(&review_id) })
        .await?
}

#[tauri::command]
pub async fn auto_tag_review_keep_recovery_file(
    review_id: String,
    path: PathBuf,
    expected_sha256: String,
    store: State<'_, ReviewStore>,
    queue: State<'_, WriteQueue>,
) -> Result<Option<ReviewDetail>, ApiError> {
    queue
        .run_exclusive_checked(async {
            store.keep_recovery_file(&review_id, &path, &expected_sha256)
        })
        .await?
}

#[tauri::command]
pub fn auto_tag_review_artwork(
    review_id: String,
    artwork_id: String,
    store: State<'_, ReviewStore>,
) -> Result<String, ApiError> {
    store.artwork(&review_id, &artwork_id)
}
