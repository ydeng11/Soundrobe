//! Desktop commands over `soundrobe_lib::commands::tracks`.

use soundrobe_lib::commands::covers::warm_album_cover;
use soundrobe_lib::commands::tracks::{read_album, read_extra_tags, AlbumDetail, ExtraTag};
use soundrobe_lib::error::ApiError;
use std::path::{Path, PathBuf};

/// `album:read` / `readAlbum()`. Read-only; propagates an unreadable album
/// directory while containing individual malformed track files in the result.
#[tauri::command]
pub async fn album_read(album_path: String) -> Result<AlbumDetail, ApiError> {
    let path = PathBuf::from(album_path);
    tokio::task::spawn_blocking(move || {
        let album = read_album(&path)?;
        warm_album_cover(&album);
        Ok(album)
    })
    .await
    .map_err(|error| ApiError::ReadTask(error.to_string()))?
}

#[tauri::command]
pub fn track_extra_tags_read(track_path: String) -> Vec<ExtraTag> {
    read_extra_tags(Path::new(&track_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Intent: album loading now performs cover decoding and encoding, so the
    /// Tauri command must keep that blocking work off the async runtime thread.
    #[test]
    fn album_read_command_is_async() {
        fn assert_future<F>(_: F)
        where
            F: std::future::Future<Output = Result<AlbumDetail, ApiError>>,
        {
        }

        assert_future(album_read("/missing/album".to_string()));
    }
}
