//! Desktop commands over `soundrobe_lib::commands::covers`.

use base64::Engine;
use soundrobe_lib::commands::covers::{
    cached_cover_data_url, download_album_artwork_with_policy, download_artist_artwork_at,
    remote_client, remove_cover_queued, set_cover_from_path_queued, ArtistArtResult,
};
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::config::ConfigState;
use soundrobe_lib::state::providers::ProviderState;
use soundrobe_lib::state::write_queue::WriteQueue;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::{DialogExt, FilePath};

#[tauri::command]
pub fn cover_data_url(album_path: String, preferred_track: Option<String>) -> Option<String> {
    cached_cover_data_url(&album_path, preferred_track.as_deref())
}

#[tauri::command]
pub async fn cover_set(
    app: AppHandle,
    album_path: String,
    queue: State<'_, WriteQueue>,
) -> Result<Option<String>, ApiError> {
    let picked = app
        .dialog()
        .file()
        .set_title("Choose Cover Artwork")
        .set_directory(&album_path)
        .add_filter("Images", &["jpg", "jpeg", "png", "webp"])
        .blocking_pick_file();
    let Some(source) = picked.as_ref().and_then(FilePath::as_path) else {
        return Ok(None);
    };
    Ok(set_cover_from_path_queued(&queue, PathBuf::from(album_path), source.to_path_buf()).await?)
}

#[tauri::command]
pub async fn cover_remove(
    album_path: String,
    queue: State<'_, WriteQueue>,
) -> Result<bool, ApiError> {
    Ok(remove_cover_queued(&queue, PathBuf::from(album_path)).await?)
}

#[tauri::command]
pub async fn cover_download(
    album_path: String,
    providers: State<'_, ProviderState>,
    config: State<'_, ConfigState>,
    queue: State<'_, WriteQueue>,
) -> Result<Option<String>, ApiError> {
    let remote = remote_client(&providers, &config);
    let Some((bytes, _source, _path)) =
        download_album_artwork_with_policy(Path::new(&album_path), &remote, &queue, false).await?
    else {
        return Ok(None);
    };
    let url = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    );
    Ok(Some(url))
}

#[tauri::command]
pub async fn cover_download_artist_art(
    album_path: String,
    providers: State<'_, ProviderState>,
    config: State<'_, ConfigState>,
    queue: State<'_, WriteQueue>,
) -> Result<Option<ArtistArtResult>, ApiError> {
    let remote = remote_client(&providers, &config);
    Ok(
        download_artist_artwork_at(Path::new(&album_path), &remote, &queue)
            .await?
            .map(|(_bytes, source, path)| ArtistArtResult {
                path: path.to_string_lossy().into_owned(),
                source: source.to_string(),
            }),
    )
}
