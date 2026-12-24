//! Desktop commands over `soundrobe_lib::commands::organizer`.

use soundrobe_lib::commands::organizer::{
    sort_by_album_guarded, SortByAlbumOptions, SortByAlbumResult,
};
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::write_queue::{spawn_write_blocking, WriteQueue};
use std::path::Path;
use tauri::State;

#[tauri::command]
pub async fn files_sort_by_album(
    source_dir: String,
    options: Option<SortByAlbumOptions>,
    queue: State<'_, WriteQueue>,
) -> Result<SortByAlbumResult, ApiError> {
    let copy = options.and_then(|options| options.copy).unwrap_or(true);
    let recovery = queue.recovery_worker();
    queue
        .run_checked(async move {
            spawn_write_blocking(move || {
                sort_by_album_guarded(Path::new(&source_dir), copy, recovery)
            })
            .await
            .map_err(|error| ApiError::WriteTask(error.to_string()))?
        })
        .await?
}
