//! Desktop commands over `soundrobe_lib::commands::lyrics`.

use soundrobe_lib::commands::lyrics::{
    download_album_lyrics_at, fetch_lyrics_at, resolve_lyrics_base_url, LyricsBatchReport,
    LyricsDocument,
};
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::config::ConfigState;
use soundrobe_lib::state::write_queue::WriteQueue;
use std::path::Path;
use tauri::State;

#[tauri::command]
pub async fn lyrics_fetch(
    track_name: String,
    artist_name: String,
    album_name: Option<String>,
    duration: Option<f64>,
    config: State<'_, ConfigState>,
) -> Result<Option<LyricsDocument>, ApiError> {
    let base_url = resolve_lyrics_base_url(&config.raw());
    Ok(fetch_lyrics_at(
        &base_url,
        &track_name,
        &artist_name,
        album_name.as_deref(),
        duration,
    )
    .await)
}

#[tauri::command]
pub async fn album_download_lyrics(
    album_path: String,
    config: State<'_, ConfigState>,
    queue: State<'_, WriteQueue>,
) -> Result<LyricsBatchReport, ApiError> {
    let base_url = resolve_lyrics_base_url(&config.raw());
    Ok(download_album_lyrics_at(Path::new(&album_path), &base_url, &queue).await?)
}
