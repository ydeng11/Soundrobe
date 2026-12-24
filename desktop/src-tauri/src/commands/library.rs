//! Desktop commands over `soundrobe_lib::commands::library`.

use soundrobe_lib::commands::covers::warm_album_cover;
use soundrobe_lib::commands::library::{scan_directory, AlbumInfo};
use soundrobe_lib::commands::tracks::{read_album, AlbumDetail};
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::library::LibraryRoot;
use std::path::{Path, PathBuf};

/// `library:scan` command. Mirrors Electron: throws on a missing library path,
/// otherwise returns the album list. We surface the missing-path error to keep
/// renderer-visible behavior identical (Electron's `scanDirectory` throws and
/// the handler propagates it).
#[tauri::command]
pub fn library_scan(dir_path: String) -> Result<Vec<AlbumInfo>, String> {
    let path = PathBuf::from(&dir_path);
    if !path.exists() {
        return Err(format!("Library path not found: {dir_path}"));
    }
    Ok(scan_directory(&path))
}

/// `library:list-roots` command. Mounted roots are supplied only by the web
/// service; the desktop shell continues to select arbitrary folders natively.
#[tauri::command]
pub fn library_list_roots() -> Result<Vec<LibraryRoot>, ApiError> {
    Ok(Vec::new())
}

/// `album:refresh` / `refreshAlbum()`: Electron delegates directly to
/// `readAlbum`, so use the same read-only implementation and error behavior.
#[tauri::command]
pub fn album_refresh(album_path: String) -> Result<AlbumDetail, ApiError> {
    let album = read_album(Path::new(&album_path))?;
    warm_album_cover(&album);
    Ok(album)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Intent: desktop keeps its native folder picker and therefore exposes no
    /// container-mounted roots through the cross-runtime API.
    #[test]
    fn desktop_library_roots_are_empty() {
        assert!(library_list_roots()
            .expect("desktop root listing should resolve")
            .is_empty());
    }

    /// Intent: a missing library path surfaces an error (Electron throws), so
    /// the renderer can show "library not found" rather than an empty grid.
    #[test]
    fn library_scan_missing_path_errors() {
        let res = library_scan("/nonexistent/does-not-exist-12345".to_string());
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("not found"));
    }

    /// Intent: album:refresh is not a separate metadata algorithm; Electron
    /// delegates it to readAlbum. Keep that single source of truth so refresh
    /// never drifts from album:read's hints, covers, statuses, or fallbacks.
    #[test]
    fn album_refresh_delegates_to_album_reader() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let result = album_refresh(album.to_string_lossy().into_owned())
            .expect("readable album refresh should resolve");
        assert_eq!(result.name, "Album");
        assert_eq!(result.artist_hint, "Artist");
        assert_eq!(result.status, "ok");
        assert!(result.tracks.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }
}
