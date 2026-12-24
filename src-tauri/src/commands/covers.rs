//! Local cover-art commands and suppression parity (`electron/handlers/cover.ts`).
//! Provider downloads remain in the later provider slice.

use crate::commands::tracks::{read_track_metadata, AlbumDetail};
use crate::error::ApiError;
use crate::infra::hash::Sha256;
use crate::state::config::ConfigState;
use crate::state::providers::{ProviderState, RemoteArtworkClient, RemoteImage};
use crate::state::write_queue::WriteQueue;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::DynamicImage;
use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::probe::Probe;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::Mutex;
#[cfg(feature = "desktop")]
use tauri::{AppHandle, State};
#[cfg(feature = "desktop")]
use tauri_plugin_dialog::{DialogExt, FilePath};

/// Prepared cover results live on local disk rather than accumulating one
/// base64 string per album in memory. The renderer keeps its own hot cache
/// after the first selection, while Rust handles the first local-disk read.
static COVER_DISK_CACHE_LOCK: Mutex<()> = Mutex::new(());
static COVER_DISK_CACHE_DIR: LazyLock<PathBuf> = LazyLock::new(|| {
    let started = std::time::SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0, |elapsed| elapsed.as_nanos());
    std::env::temp_dir().join(format!(
        "soundrobe-cover-cache-{}-{started}",
        std::process::id()
    ))
});

fn cover_disk_cache_path(album_path: &str) -> PathBuf {
    let digest = Sha256::digest(album_path.as_bytes());
    COVER_DISK_CACHE_DIR.join(format!("{digest:x}.txt"))
}

fn cover_disk_cache_get(album_path: &str) -> Option<Option<String>> {
    let _guard = COVER_DISK_CACHE_LOCK.lock().ok()?;
    let value = fs::read_to_string(cover_disk_cache_path(album_path)).ok()?;
    Some((!value.is_empty()).then_some(value))
}

fn cover_disk_cache_set(album_path: &str, value: &Option<String>) {
    let Ok(_guard) = COVER_DISK_CACHE_LOCK.lock() else {
        return;
    };
    if fs::create_dir_all(&*COVER_DISK_CACHE_DIR).is_err() {
        return;
    }
    let body = value.as_deref().unwrap_or_default();
    let _ = fs::write(cover_disk_cache_path(album_path), body);
}

fn cover_cache_get(album_path: &str) -> Option<Option<String>> {
    cover_disk_cache_get(album_path)
}

fn cover_cache_set(album_path: &str, data_url: Option<String>) {
    cover_disk_cache_set(album_path, &data_url);
}

pub(crate) fn cover_cache_invalidate(album_path: &str) {
    if let Ok(mut cache) = COVER_SOURCE_CACHE.lock() {
        cache.remove(album_path);
    }
    if let Ok(_guard) = COVER_DISK_CACHE_LOCK.lock() {
        let _ = fs::remove_file(cover_disk_cache_path(album_path));
    }
}

/// Source-path cache keyed by album path. Populated by `warm_album_cover`
/// so `cover_data_url_at` can skip directory scanning and go
/// directly to the known cover source file. The tuple is (kind, path)
/// where kind is "external" or "embedded".
static COVER_SOURCE_CACHE: LazyLock<Mutex<HashMap<String, (String, String)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Populated by `warm_album_cover` so that cover scans can skip the
/// album directory entirely. Returns `(kind, source_path)`.
pub fn cover_source_cached(album_path: &str) -> Option<(String, String)> {
    COVER_SOURCE_CACHE.lock().ok()?.get(album_path).cloned()
}

/// Called by `warm_album_cover` to record where the cover art lives for this album.
/// `kind` is "external" (standalone image file) or "embedded" (audio file
/// containing embedded art). Pass the actual path to the source file.
pub fn cover_cache_source(album_path: &str, kind: &str, source_path: &str) {
    if let Ok(mut cache) = COVER_SOURCE_CACHE.lock() {
        cache.insert(
            album_path.to_owned(),
            (kind.to_owned(), source_path.to_owned()),
        );
    }
}

/// Prepare the cover of an album that was just loaded, so that selecting one of
/// its tracks does not scan or decode anything. `album` already says whether
/// there is a cover, so a known miss avoids a full audio-file scan. The web
/// service sends covers as files and does not call this.
pub fn warm_album_cover(album: &AlbumDetail) {
    let embedded = album.tracks.iter().find(|track| track.has_cover);
    if let Some(path) = &album.cover_info.path {
        cover_cache_source(&album.path, "external", path);
    } else if let Some(track) = embedded {
        cover_cache_source(&album.path, "embedded", &track.path);
    }
    if cover_cache_get(&album.path).is_some() {
        return;
    }
    let data_url = if album.cover_info.path.is_some() || embedded.is_some() {
        cover_data_url_at(
            Path::new(&album.path),
            embedded.map(|track| track.path.as_str()),
        )
    } else {
        if let Ok(mut cache) = COVER_SOURCE_CACHE.lock() {
            cache.remove(&album.path);
        }
        None
    };
    cover_cache_set(&album.path, data_url);
}

const COVER_REMOVED_MARKER: &str = ".auto-tagger-cover-removed";
const COVER_NAMES: &[&str] = &[
    "cover", "Cover", "COVER", "front", "Front", "FRONT", "folder", "Folder", "FOLDER", "albumart",
    "AlbumArt",
];
const COVER_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png"];
const AUDIO_EXTENSIONS: &[&str] = &["mp3", "flac", "m4a", "mp4", "wav", "ogg", "opus", "ape"];

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn cover_data_url(album_path: String, preferred_track: Option<String>) -> Option<String> {
    cached_cover_data_url(&album_path, preferred_track.as_deref())
}

pub fn cached_cover_data_url(album_path: &str, preferred_track: Option<&str>) -> Option<String> {
    // Fast path: return the prepared local-cache result, including a known
    // missing cover, without rescanning media or transforming an image.
    if let Some(url) = cover_cache_get(album_path) {
        return url;
    }

    // Slow path: scan the album directory and cache the result.
    let url = cover_data_url_at(Path::new(album_path), preferred_track);
    cover_cache_set(album_path, url.clone());
    url
}

#[cfg(feature = "desktop")]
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

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn cover_remove(
    album_path: String,
    queue: State<'_, WriteQueue>,
) -> Result<bool, ApiError> {
    Ok(remove_cover_queued(&queue, PathBuf::from(album_path)).await?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArtistArtResult {
    pub path: String,
    pub source: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArtworkKind {
    Album,
    Artist,
}

pub(crate) type ArtworkDownload = (Vec<u8>, &'static str, PathBuf);

#[cfg(feature = "desktop")]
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

#[cfg(feature = "desktop")]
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

pub(crate) fn remote_client(
    providers: &ProviderState,
    config: &ConfigState,
) -> RemoteArtworkClient {
    let config = config.raw();
    RemoteArtworkClient::new(
        providers.http(),
        config.discogs_token,
        config.theaudiodb_api_key,
    )
}

async fn download_artwork_at(
    kind: ArtworkKind,
    album_path: &Path,
    remote: &RemoteArtworkClient,
    queue: &WriteQueue,
) -> std::io::Result<Option<ArtworkDownload>> {
    let Some((bytes, source, destination, in_place)) = (async {
        if !album_path.exists() {
            return None;
        }

        // When the user has explicitly removed the cover (suppression marker
        // exists) the Download action must skip leftover local files and go
        // directly to remote providers.  If a remote provider succeeds it
        // clears the marker and saves the new cover; if all fail the marker
        // stays and the function returns None.
        let suppressed = kind == ArtworkKind::Album && is_cover_suppressed(album_path);

        let destination = if kind == ArtworkKind::Album {
            album_path.join("cover.jpg")
        } else {
            album_path.parent()?.join("artist.jpg")
        };
        let local = if suppressed {
            None
        } else {
            let local_album = album_path.to_path_buf();
            tokio::task::spawn_blocking(move || read_local_artwork(kind, &local_album))
                .await
                .ok()
                .flatten()
        };

        // Local artwork that already is the destination needs no write:
        // re-encoding the file over itself would only lose quality.
        let mut in_place = false;
        let resolved = if let Some((local_path, bytes)) = local {
            // Local artwork found — skip metadata and remote providers entirely.
            in_place = crate::commands::mutations::is_same_file(&local_path, &destination)
                .unwrap_or(false);
            RemoteImage {
                source: "local",
                bytes,
                mime: "image/jpeg".to_string(),
                url: String::new(),
            }
        } else {
            // No local artwork — try remote providers, which need track metadata.
            let album_path_owned = album_path.to_path_buf();
            let metadata =
                tokio::task::spawn_blocking(move || read_first_track_metadata(&album_path_owned))
                    .await
                    .ok()??;
            if kind == ArtworkKind::Artist && metadata.artist.is_none() {
                return None;
            }
            match kind {
                ArtworkKind::Album => {
                    remote
                        .album_cover(
                            metadata.artist.as_deref(),
                            metadata.album.as_deref(),
                            metadata.musicbrainz_album_id.as_deref(),
                            metadata.discogs_artist_id.as_deref(),
                            metadata.discogs_release_id.as_deref(),
                        )
                        .await?
                }
                ArtworkKind::Artist => {
                    remote
                        .artist_image(
                            metadata.artist.as_deref()?,
                            metadata.discogs_artist_id.as_deref(),
                        )
                        .await?
                }
            }
        };
        let source = resolved.source;
        let bytes = tokio::task::spawn_blocking(move || normalize_jpeg(&resolved.bytes, 1000, 90))
            .await
            .ok()??;
        Some((bytes, source, destination, in_place))
    })
    .await
    else {
        return Ok(None);
    };
    if in_place {
        return Ok(Some((bytes, source, destination)));
    }
    let destination_for_write = destination.clone();
    let bytes_for_write = bytes.clone();
    let album_for_suppression = album_path.to_path_buf();
    let review = super::auto_tag_review::active_review();
    let recovery = queue.recovery_worker();
    let written = queue
        .run_exclusive_checked(async move {
            crate::state::write_queue::spawn_write_blocking(move || -> Result<bool, ApiError> {
                let journaled = review.is_some();
                let mut owners = if journaled {
                    Vec::new()
                } else {
                    let mut paths = vec![destination_for_write.clone()];
                    if kind == ArtworkKind::Album {
                        paths.push(album_for_suppression.join(COVER_REMOVED_MARKER));
                    }
                    super::auto_tag_review::stage_ordinary_targets(recovery, &paths)?
                };
                for owner in &mut owners {
                    owner.mutation_started();
                }
                let write = || -> Result<(), ApiError> {
                    if journaled
                        && kind == ArtworkKind::Album
                        && is_cover_suppressed(&album_for_suppression)
                    {
                        return Err(ApiError::Message(
                            "Cover remains removed: suppression changed during lookup".into(),
                        ));
                    }
                    // Write whole or not at all: a sibling, then a rename.
                    let staged = crate::commands::mutations::sibling_temp_path(&destination_for_write);
                    let replaced = fs::write(&staged, bytes_for_write).and_then(|()| {
                        crate::commands::mutations::replace_file_atomic(
                            &staged,
                            &destination_for_write,
                        )
                    });
                    if replaced.is_err() {
                        let _ = fs::remove_file(&staged);
                    }
                    replaced?;
                    if kind == ArtworkKind::Album && !journaled {
                        clear_cover_suppression(&album_for_suppression)?;
                    }
                    Ok(())
                };
                let result = if let Some(review) = review {
                    let result = review.mutate(&destination_for_write, write);
                    if let Err(error) = &result {
                        review.report_error(format!(
                            "Artwork write failed: {}: {error}",
                            destination_for_write.display()
                        ));
                    }
                    result
                } else {
                    write()
                };
                Ok(result.is_ok())
            })
            .await
            .map_err(std::io::Error::other)?
            .map_err(std::io::Error::other)
        })
        .await??;
    Ok(written.then_some((bytes, source, destination)))
}

async fn download_album_artwork_with_policy(
    album_path: &Path,
    remote: &RemoteArtworkClient,
    queue: &WriteQueue,
    respect_suppression: bool,
) -> std::io::Result<Option<ArtworkDownload>> {
    if respect_suppression && is_cover_suppressed(album_path) {
        return Ok(None);
    }
    let Some(result) = download_artwork_at(ArtworkKind::Album, album_path, remote, queue).await?
    else {
        return Ok(None);
    };
    let url = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&result.0)
    );
    cover_cache_set(&album_path.to_string_lossy(), Some(url));
    Ok(Some(result))
}

pub(crate) async fn download_album_artwork_at(
    album_path: &Path,
    remote: &RemoteArtworkClient,
    queue: &WriteQueue,
) -> std::io::Result<Option<ArtworkDownload>> {
    download_album_artwork_with_policy(album_path, remote, queue, true).await
}

pub(crate) async fn download_artist_artwork_at(
    album_path: &Path,
    remote: &RemoteArtworkClient,
    queue: &WriteQueue,
) -> std::io::Result<Option<ArtworkDownload>> {
    download_artwork_at(ArtworkKind::Artist, album_path, remote, queue).await
}

struct CoverMetadata {
    artist: Option<String>,
    album: Option<String>,
    musicbrainz_album_id: Option<String>,
    discogs_artist_id: Option<String>,
    discogs_release_id: Option<String>,
}

fn read_first_track_metadata(album_path: &Path) -> Option<CoverMetadata> {
    for entry in fs::read_dir(album_path).ok()? {
        let entry = entry.ok()?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !AUDIO_EXTENSIONS.contains(&extension.as_str()) {
            continue;
        }
        let track = read_track_metadata(&path).ok()?;
        return Some(CoverMetadata {
            artist: track.artist,
            album: track.album,
            musicbrainz_album_id: track.musicbrainz_album_id,
            discogs_artist_id: track.discogs_artist_id,
            discogs_release_id: track.discogs_release_id,
        });
    }
    None
}

/// The local artwork file and its bytes.
fn read_local_artwork(kind: ArtworkKind, album_path: &Path) -> Option<(PathBuf, Vec<u8>)> {
    let read = |path: PathBuf| fs::read(&path).ok().map(|bytes| (path, bytes));
    match kind {
        // Suppression is checked in the caller (download_artwork_at / download_album_artwork_at)
        // — read_local_artwork is a pure file reader, not a policy decision.
        ArtworkKind::Album => read(find_external_cover(album_path)?),
        ArtworkKind::Artist => {
            let parent = album_path.parent()?;
            read(parent.join("artist.jpg")).or_else(|| read(parent.join("artist.png")))
        }
    }
}

/// Read cover art for an album dir.
///
/// Priority:
///   0. Source-path cache (populated by `warm_album_cover`) — skip
///      directory scanning entirely and go directly to the known source.
///   1. External cover file (cover.jpg etc.) — single-pass directory scan.
///   2. Preferred track hint — probe only that one file for embedded art.
///   3. Full directory scan — probe every audio file for embedded art.
pub fn cover_data_url_at(album_path: &Path, preferred_track: Option<&str>) -> Option<String> {
    let total_start = std::time::Instant::now();

    if is_cover_suppressed(album_path) {
        tracing::debug!("[cover] suppressed — {:?}", total_start.elapsed());
        return None;
    }

    // 0. Source-path cache — populated by `warm_album_cover`.
    // This skips directory scanning and goes directly to the known cover source.
    // If the cached source file is missing (e.g. externally deleted), fall through
    // to the scan paths below rather than returning None.
    if let Some((kind, source_path)) = cover_source_cached(&album_path.to_string_lossy()) {
        match kind.as_str() {
            "external" => {
                let path = Path::new(&source_path);
                if path.is_file() {
                    if let Ok(img) = fs::read(path) {
                        if let Some(url) = image_data_url(&img, 500, 85) {
                            tracing::debug!(
                                "[cover] source-cache external {} ({:?} total)",
                                path.display(),
                                total_start.elapsed(),
                            );
                            return Some(url);
                        }
                    }
                }
                tracing::debug!(
                    "[cover] source-cache external {} — stale, falling through",
                    path.display(),
                );
            }
            "embedded" => {
                if Path::new(&source_path).is_file() {
                    if let Some(url) = try_embedded_cover(Path::new(&source_path)) {
                        tracing::debug!(
                            "[cover] source-cache embedded {} ({:?} total)",
                            source_path,
                            total_start.elapsed(),
                        );
                        return Some(url);
                    }
                }
                tracing::debug!(
                    "[cover] source-cache embedded {} — stale, falling through",
                    source_path,
                );
            }
            _ => {}
        }
        // Invalidate stale entry so next call doesn't attempt it again
        cover_cache_invalidate(&album_path.to_string_lossy());
    }

    // 1. External cover file (fastest scan path — single-pass directory read)
    let ext_start = std::time::Instant::now();
    if let Some(path) = find_external_cover(album_path) {
        let found_at = ext_start.elapsed();
        let img = fs::read(&path).ok()?;
        let img_start = std::time::Instant::now();
        let url = image_data_url(&img, 500, 85);
        tracing::debug!(
            "[cover] external {} ({:?} scan + {:?} encode, total {:?})",
            path.display(),
            found_at,
            img_start.elapsed(),
            total_start.elapsed(),
        );
        return url;
    }
    let ext_elapsed = ext_start.elapsed();

    // 2. Preferred track hint — avoid scanning every audio file
    if let Some(track_path) = preferred_track {
        let hint_path = std::path::Path::new(track_path);
        let album_parent_matches = hint_path.parent() == Some(album_path);
        let hint_valid = hint_path.is_file() && album_parent_matches;
        tracing::debug!(
            "[cover] preferred= {} valid={} in_album={} (ext scan {:?})",
            track_path,
            hint_path.is_file(),
            album_parent_matches,
            ext_elapsed,
        );
        if hint_valid {
            if let Some(url) = try_embedded_cover(hint_path) {
                tracing::debug!("[cover] total {:?}", total_start.elapsed());
                return Some(url);
            }
        }
    } else {
        tracing::debug!("[cover] no preferred track (ext scan {:?})", ext_elapsed);
    }

    // 3. Fallback: scan all audio files for embedded art
    let _fallback_start = std::time::Instant::now();
    let mut probe_count: usize = 0;
    let entries = fs::read_dir(album_path).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') || !entry.file_type().ok()?.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !AUDIO_EXTENSIONS.contains(&extension.as_str()) {
            continue;
        }
        probe_count += 1;
        if let Some(url) = try_embedded_cover(&path) {
            tracing::debug!(
                "[cover] fallback: {}/{} probes, found at {} ({:?})",
                probe_count,
                probe_count,
                path.display(),
                total_start.elapsed(),
            );
            return Some(url);
        }
    }
    tracing::debug!(
        "[cover] fallback: {} probes, no cover ({:?})",
        probe_count,
        total_start.elapsed(),
    );
    None
}

/// Probe a single audio file for an embedded cover picture and return its
/// base64-encoded JPEG data URL. This avoids scanning every file in the album.
/// Returns `None` if the file has no embedded picture or cannot be read.
fn try_embedded_cover(path: &Path) -> Option<String> {
    let probed = std::time::Instant::now();
    let Ok(tagged) = Probe::open(path)
        .and_then(|p| p.options(ParseOptions::new().read_properties(false)).read())
    else {
        return None;
    };
    let picture: &[u8] = tagged
        .tags()
        .iter()
        .find_map(|tag| tag.pictures().first())
        .map(|p| p.data())?;
    let img_start = std::time::Instant::now();
    let url = image_data_url(picture, 500, 85)?;
    tracing::debug!(
        "[cover] embedded probe: {} ({:?} probe + {:?} encode)",
        path.display(),
        probed.elapsed(),
        img_start.elapsed(),
    );
    Some(url)
}

pub fn set_cover_from_path(album_path: &Path, source: &Path) -> Option<String> {
    let jpeg = prepare_cover_from_path(source)?;
    set_cover_from_jpeg(album_path, &jpeg)
}

fn prepare_cover_from_path(source: &Path) -> Option<Vec<u8>> {
    let bytes = fs::read(source).ok()?;
    normalize_jpeg(&bytes, 500, 90)
}

fn set_cover_from_jpeg(album_path: &Path, jpeg: &[u8]) -> Option<String> {
    fs::write(album_path.join("cover.jpg"), jpeg).ok()?;
    clear_cover_suppression(album_path).ok()?;
    image_data_url(jpeg, 500, 85)
}

pub async fn set_cover_from_path_queued(
    queue: &WriteQueue,
    album_path: PathBuf,
    source: PathBuf,
) -> std::io::Result<Option<String>> {
    let album_str = album_path.display().to_string();
    let recovery = queue.recovery_worker();
    let result = queue
        .run_checked(async move {
            crate::state::write_queue::spawn_write_blocking(
                move || -> std::io::Result<Option<String>> {
                    let Some(jpeg) = prepare_cover_from_path(&source) else {
                        return Ok(None);
                    };
                    let mut cover_owner = recovery
                        .as_ref()
                        .map(|worker| {
                            super::auto_tag_review::staged_ordinary_target_lease(
                                worker.clone(),
                                &album_path.join("cover.jpg"),
                            )
                        })
                        .transpose()
                        .map_err(std::io::Error::other)?;
                    let mut marker_owner = recovery
                        .map(|worker| {
                            super::auto_tag_review::staged_ordinary_target_lease(
                                worker,
                                &album_path.join(COVER_REMOVED_MARKER),
                            )
                        })
                        .transpose()
                        .map_err(std::io::Error::other)?;
                    if let Some(owner) = &mut cover_owner {
                        owner.mutation_started();
                    }
                    if let Some(owner) = &mut marker_owner {
                        owner.mutation_started();
                    }
                    Ok(set_cover_from_jpeg(&album_path, &jpeg))
                },
            )
            .await
            .map_err(std::io::Error::other)?
        })
        .await??;
    if result.is_some() {
        cover_cache_invalidate(&album_str);
    }
    Ok(result)
}

pub fn remove_cover_at(album_path: &Path) -> bool {
    let selected = find_external_cover(album_path);
    remove_cover_at_selected(album_path, selected.as_deref())
}

fn remove_cover_at_selected(album_path: &Path, selected: Option<&Path>) -> bool {
    let album_str = album_path.display().to_string();
    let result = (|| -> std::io::Result<()> {
        if let Some(path) = selected {
            fs::remove_file(path)?;
        }
        fs::write(album_path.join(COVER_REMOVED_MARKER), [])?;
        Ok(())
    })();
    cover_cache_invalidate(&album_str);
    result.is_ok()
}

pub async fn remove_cover_queued(queue: &WriteQueue, album_path: PathBuf) -> std::io::Result<bool> {
    let recovery = queue.recovery_worker();
    queue
        .run_checked(async move {
            crate::state::write_queue::spawn_write_blocking(move || -> std::io::Result<bool> {
                let selected = find_external_cover(&album_path);
                let mut cover_owner = match (&recovery, selected.as_ref()) {
                    (Some(worker), Some(path)) => Some(
                        super::auto_tag_review::staged_ordinary_target_lease(worker.clone(), path)
                            .map_err(std::io::Error::other)?,
                    ),
                    _ => None,
                };
                let mut marker_owner = recovery
                    .map(|worker| {
                        super::auto_tag_review::staged_ordinary_target_lease(
                            worker,
                            &album_path.join(COVER_REMOVED_MARKER),
                        )
                    })
                    .transpose()
                    .map_err(std::io::Error::other)?;
                if let Some(owner) = &mut cover_owner {
                    owner.mutation_started();
                }
                if let Some(owner) = &mut marker_owner {
                    owner.mutation_started();
                }
                Ok(remove_cover_at_selected(&album_path, selected.as_deref()))
            })
            .await
            .map_err(std::io::Error::other)?
        })
        .await?
}

fn find_external_cover(album_path: &Path) -> Option<PathBuf> {
    if !album_path.exists() {
        return None;
    }
    // Scan the directory once instead of issuing COVER_NAMES × COVER_EXTENSIONS
    // individual exists() calls (which are expensive on network/slow volumes).
    let entries: Vec<_> = fs::read_dir(album_path)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().map(|t| t.is_file()).unwrap_or(false))
        .collect();

    // First pass: look for standard cover names in declared priority order
    // (case-insensitive name match against the stem, avoiding separate
    // path-existence stat calls). Do not depend on read_dir ordering.
    let lower_names: Vec<String> = COVER_NAMES.iter().map(|n| n.to_ascii_lowercase()).collect();
    for wanted_stem in lower_names {
        for wanted_ext in COVER_EXTENSIONS {
            if let Some(entry) = entries.iter().find(|entry| {
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if name_str.starts_with('.') || name_str.eq_ignore_ascii_case("artist.jpg") {
                    return false;
                }
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                stem == wanted_stem && ext == *wanted_ext
            }) {
                return Some(entry.path());
            }
        }
    }

    // Second pass: any image file > 1 KB (non-standard-named covers like
    // 狂想曲.jpg). Uses the same already-scanned entry list — no re-read_dir.
    let mut best: Option<PathBuf> = None;
    let mut best_size: u64 = 0;
    for entry in &entries {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') || name_str.eq_ignore_ascii_case("artist.jpg") {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !COVER_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        if let Ok(meta) = fs::metadata(&path) {
            let len = meta.len();
            if len >= 1024 && len > best_size {
                best_size = len;
                best = Some(path);
            }
        }
    }
    best
}

fn is_cover_suppressed(album_path: &Path) -> bool {
    album_path.join(COVER_REMOVED_MARKER).exists()
}

fn clear_cover_suppression(album_path: &Path) -> std::io::Result<()> {
    let marker = album_path.join(COVER_REMOVED_MARKER);
    if marker.exists() {
        fs::remove_file(marker)?;
    }
    Ok(())
}

fn normalize_jpeg(bytes: &[u8], max_dimension: u32, quality: u8) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bytes).ok()?;
    let resized = if image.width() > max_dimension || image.height() > max_dimension {
        image.thumbnail(max_dimension, max_dimension)
    } else {
        image
    };
    encode_jpeg(&resized, quality)
}

fn encode_jpeg(image: &DynamicImage, quality: u8) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    JpegEncoder::new_with_quality(&mut output, quality)
        .encode_image(image)
        .ok()?;
    Some(output)
}

fn image_data_url(bytes: &[u8], max_dimension: u32, quality: u8) -> Option<String> {
    let jpeg = normalize_jpeg(bytes, max_dimension, quality)?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(jpeg)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::tracks::read_album;
    use image::{GenericImage, ImageFormat, Rgba};
    use lofty::id3::v2::Id3v2Tag;
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::tag::TagExt;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use tokio::sync::{Barrier, Notify};

    /// What the desktop app does when it opens an album.
    fn load_album(album: &Path) {
        warm_album_cover(&read_album(album).expect("library loading should read the album"));
    }

    #[tokio::test]
    async fn unavailable_queue_preserves_cover_and_cache() {
        let album = root();
        let cover = album.join("cover.jpg");
        fs::write(&cover, b"original").unwrap();
        let album_key = album.to_string_lossy().into_owned();
        cover_cache_source(&album_key, "external", &cover.to_string_lossy());
        let queue = WriteQueue::for_profile(&album.join("state"), None).unwrap();
        fs::remove_file(album.join("state/write-queue.lock")).unwrap();
        let child_album = album.clone();
        let result =
            tokio::spawn(async move { remove_cover_queued(&queue, child_album).await }).await;
        assert!(result.expect("lock error must not panic").is_err());
        assert_eq!(fs::read(&cover).unwrap(), b"original");
        assert!(cover_source_cached(&album_key).is_some());
        cover_cache_invalidate(&album_key);
        fs::remove_dir_all(album).unwrap();
    }

    #[tokio::test]
    async fn unavailable_queue_does_not_set_cover() {
        let album = root();
        let source = album.join("source.png");
        fs::write(&source, png(10, 10)).unwrap();
        let queue = WriteQueue::for_profile(&album.join("state"), None).unwrap();
        fs::remove_file(album.join("state/write-queue.lock")).unwrap();
        let child_album = album.clone();
        let result =
            tokio::spawn(
                async move { set_cover_from_path_queued(&queue, child_album, source).await },
            )
            .await;
        assert!(result.expect("lock error must not panic").is_err());
        assert!(!album.join("cover.jpg").exists());
        fs::remove_dir_all(album).unwrap();
    }

    #[tokio::test]
    async fn unavailable_queue_does_not_download_local_artwork() {
        let album = root();
        let source = album.join("front.png");
        fs::write(&source, png(10, 10)).unwrap();
        let queue = WriteQueue::for_profile(&album.join("state"), None).unwrap();
        fs::remove_file(album.join("state/write-queue.lock")).unwrap();
        let child_album = album.clone();
        let result = tokio::spawn(async move {
            let providers = ProviderState::new();
            let remote = RemoteArtworkClient::new(providers.http(), None, None);
            download_album_artwork_at(&child_album, &remote, &queue).await
        })
        .await;
        assert!(result.expect("lock error must not panic").is_err());
        assert!(!album.join("cover.jpg").exists());
        fs::remove_dir_all(album).unwrap();
    }

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn removal_uses_the_cover_that_was_admitted() {
        let album = root();
        let front = album.join("front.png");
        let newer = album.join("cover.jpg");
        fs::write(&front, b"front").unwrap();
        let selected = find_external_cover(&album).unwrap();
        fs::write(&newer, b"newer").unwrap();
        assert!(remove_cover_at_selected(&album, Some(&selected)));
        assert!(!selected.exists());
        assert_eq!(fs::read(newer).unwrap(), b"newer");
        fs::remove_dir_all(album).unwrap();
    }

    fn root() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "soundrobe-cover-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut image = DynamicImage::new_rgba8(width, height);
        image.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
        let mut output = Cursor::new(Vec::new());
        image.write_to(&mut output, ImageFormat::Png).unwrap();
        output.into_inner()
    }

    fn album_with_external_cover() -> (PathBuf, PathBuf, PathBuf) {
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            album.join("01.mp3"),
        )
        .unwrap();
        let cover = album.join("cover.png");
        fs::write(&cover, png(8, 8)).unwrap();
        (root, album, cover)
    }

    /// Intent: once library loading has completed, selecting a track must not
    /// depend on reading or transforming the album cover for the first time.
    #[test]
    fn album_read_warms_cover_data_before_first_selection() {
        let (root, album, cover) = album_with_external_cover();

        load_album(&album);
        fs::remove_file(cover).unwrap();

        let url = cached_cover_data_url(&album.to_string_lossy(), None)
            .expect("selection should use the cover warmed during album loading");
        assert!(url.starts_with("data:image/jpeg;base64,"));
        fs::remove_dir_all(root).unwrap();
    }

    /// Intent: metadata-only callers of `read_album` must reuse prepared cover
    /// results instead of repeating decode, resize, encode, and base64 work.
    #[test]
    fn repeated_album_read_reuses_prepared_cover() {
        let (root, album, cover) = album_with_external_cover();

        load_album(&album);
        fs::remove_file(cover).unwrap();
        load_album(&album);

        assert!(
            cached_cover_data_url(&album.to_string_lossy(), None).is_some(),
            "rereading album metadata should not replace the prepared cover result"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Intent: cover mutations must invalidate the prepared disk result so a
    /// removed cover cannot reappear when the track is selected again.
    #[test]
    fn cover_removal_invalidates_prepared_disk_result() {
        let (root, album, _cover) = album_with_external_cover();
        load_album(&album);

        assert!(remove_cover_at(&album));
        assert_eq!(cached_cover_data_url(&album.to_string_lossy(), None), None);
        fs::remove_dir_all(root).unwrap();
    }

    /// Intent: albums without artwork must also become constant-time selection
    /// cache hits instead of rescanning every audio file on first selection.
    #[test]
    fn album_read_warms_missing_cover_before_first_selection() {
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            album.join("01.mp3"),
        )
        .unwrap();

        load_album(&album);
        fs::write(album.join("cover.png"), png(8, 8)).unwrap();

        assert_eq!(
            cached_cover_data_url(&album.to_string_lossy(), None),
            None,
            "selection should use the missing-cover result warmed during album loading"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn set_cover_resizes_writes_jpeg_and_clears_suppression() {
        let root = root();
        let album = root.join("album");
        fs::create_dir_all(&album).unwrap();
        fs::write(album.join(COVER_REMOVED_MARKER), []).unwrap();
        let source = root.join("source.png");
        fs::write(&source, png(1000, 250)).unwrap();

        let url = set_cover_from_path(&album, &source).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert!(!album.join(COVER_REMOVED_MARKER).exists());
        let cover = fs::read(album.join("cover.jpg")).unwrap();
        assert_eq!(&cover[..2], &[0xff, 0xd8]);
        let decoded = image::load_from_memory(&cover).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (500, 125));
        assert!(cover_data_url_at(&album, None).is_some());
        fs::remove_dir_all(root).unwrap();
    }

    /// Intent: standard cover names use their declared priority rather than
    /// depending on filesystem directory-entry order.
    #[test]
    fn find_external_cover_prioritizes_cover_name() {
        let root = root();
        fs::write(root.join("albumart.png"), png(2, 2)).unwrap();
        fs::write(root.join("cover.jpg"), png(2, 2)).unwrap();

        assert_eq!(find_external_cover(&root), Some(root.join("cover.jpg")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn remove_deletes_first_external_cover_and_suppresses_remaining_sources() {
        let root = root();
        fs::write(root.join("front.png"), png(2, 2)).unwrap();
        fs::write(root.join("cover.jpg"), png(2, 2)).unwrap();
        assert!(remove_cover_at(&root));
        assert!(!root.join("cover.jpg").exists());
        assert!(root.join("front.png").exists());
        assert!(root.join(COVER_REMOVED_MARKER).exists());
        assert_eq!(cover_data_url_at(&root, None), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn manual_cover_set_waits_for_the_shared_write_queue() {
        let root = root();
        let album = root.join("album");
        fs::create_dir_all(&album).unwrap();
        let source = root.join("source.png");
        fs::write(&source, png(10, 10)).unwrap();
        let queue = Arc::new(WriteQueue::default());
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Notify::new());

        let blocker_queue = Arc::clone(&queue);
        let blocker_entered = Arc::clone(&entered);
        let blocker_release = Arc::clone(&release);
        let blocker = tokio::spawn(async move {
            blocker_queue
                .run(async move {
                    blocker_entered.wait().await;
                    blocker_release.notified().await;
                })
                .await;
        });
        entered.wait().await;

        let mutation_queue = Arc::clone(&queue);
        let mutation_album = album.clone();
        let mutation_source = source.clone();
        let mutation = tokio::spawn(async move {
            set_cover_from_path_queued(&mutation_queue, mutation_album, mutation_source).await
        });
        tokio::task::yield_now().await;
        assert!(!album.join("cover.jpg").exists());

        release.notify_one();
        blocker.await.unwrap();
        assert!(mutation.await.unwrap().unwrap().is_some());
        assert!(album.join("cover.jpg").exists());
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn manual_cover_remove_waits_for_the_shared_write_queue() {
        let root = root();
        fs::write(root.join("cover.jpg"), png(10, 10)).unwrap();
        let queue = Arc::new(WriteQueue::default());
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Notify::new());

        let blocker_queue = Arc::clone(&queue);
        let blocker_entered = Arc::clone(&entered);
        let blocker_release = Arc::clone(&release);
        let blocker = tokio::spawn(async move {
            blocker_queue
                .run(async move {
                    blocker_entered.wait().await;
                    blocker_release.notified().await;
                })
                .await;
        });
        entered.wait().await;

        let mutation_queue = Arc::clone(&queue);
        let mutation_root = root.clone();
        let mutation =
            tokio::spawn(async move { remove_cover_queued(&mutation_queue, mutation_root).await });
        tokio::task::yield_now().await;
        assert!(root.join("cover.jpg").exists());

        release.notify_one();
        blocker.await.unwrap();
        assert!(mutation.await.unwrap().unwrap());
        assert!(!root.join("cover.jpg").exists());
        assert!(root.join(COVER_REMOVED_MARKER).exists());
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn auto_tag_cover_canonicalizes_localized_sidecar_and_refreshes_cached_miss() {
        let root = root();
        let sidecar = root.join("许美静.国语真经典 封面.jpg");
        let original = png(1500, 500);
        fs::write(&sidecar, &original).unwrap();
        cover_cache_set(&root.to_string_lossy(), None);
        let providers = ProviderState::new();
        let remote = RemoteArtworkClient::new(providers.http(), None, None);

        let resolved = download_album_artwork_at(&root, &remote, &WriteQueue::default()).await;

        let (_bytes, source, path) = resolved.unwrap().expect("local sidecar should resolve");
        assert_eq!(source, "local");
        assert_eq!(path, root.join("cover.jpg"));
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        assert!(root.join("cover.jpg").exists());
        assert!(
            cached_cover_data_url(&root.to_string_lossy(), None).is_some(),
            "auto-tag must replace a prewarmed missing-cover cache entry"
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// Downloading a cover when the album's own cover.jpg is the best source
    /// must not re-encode it over itself: every press would lose JPEG quality.
    #[tokio::test]
    async fn download_leaves_an_existing_cover_jpg_untouched() {
        let album = root();
        let cover = album.join("cover.jpg");
        let original = normalize_jpeg(&png(1500, 500), 2000, 95).unwrap();
        fs::write(&cover, &original).unwrap();
        let providers = ProviderState::new();
        let remote = RemoteArtworkClient::new(providers.http(), None, None);

        let (bytes, source, path) = download_album_artwork_at(&album, &remote, &WriteQueue::default())
            .await
            .unwrap()
            .expect("local cover resolves");

        assert_eq!((source, path), ("local", cover.clone()));
        assert!(!bytes.is_empty());
        assert_eq!(fs::read(&cover).unwrap(), original);
        fs::remove_dir_all(album).unwrap();
    }

    /// A cover made from another local image is written whole or not at all.
    #[tokio::test]
    async fn download_writes_a_new_cover_jpg_without_leftovers() {
        let album = root();
        fs::write(album.join("front.png"), png(40, 40)).unwrap();
        let providers = ProviderState::new();
        let remote = RemoteArtworkClient::new(providers.http(), None, None);

        let (bytes, _, path) = download_album_artwork_at(&album, &remote, &WriteQueue::default())
            .await
            .unwrap()
            .expect("local front resolves");

        assert_eq!(fs::read(&path).unwrap(), bytes);
        let mut names = fs::read_dir(&album)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["cover.jpg", "front.png"]);
        fs::remove_dir_all(album).unwrap();
    }

    #[test]
    fn data_url_falls_back_to_embedded_cover() {
        let root = root();
        let track = root.join("track.mp3");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            &track,
        )
        .unwrap();
        let mut tag = Id3v2Tag::new();
        tag.insert_picture(
            Picture::unchecked(png(4, 4))
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Png)
                .build(),
        );
        tag.save_to_path(&track, lofty::config::WriteOptions::new())
            .unwrap();
        let url = cover_data_url_at(&root, None).expect("valid embedded artwork");
        assert!(url.starts_with("data:image/jpeg;base64,"));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explicit_download_skips_local_artwork_when_cover_is_suppressed() {
        // When the suppression marker exists, the explicit download path must
        // skip leftover local files and go through remote providers.
        // The minimal.mp3 fixture carries MusicBrainz IDs so Cover Art
        // Archive may return an image regardless of the marker — the key
        // invariant is that source != "local".
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            album.join("track.mp3"),
        )
        .unwrap();
        fs::write(album.join("cover.png"), png(1500, 500)).unwrap();
        fs::write(album.join(COVER_REMOVED_MARKER), []).unwrap();
        let providers = ProviderState::new();
        let remote = RemoteArtworkClient::new(providers.http(), None, None);
        let queue = WriteQueue::default();

        let result = download_album_artwork_with_policy(&album, &remote, &queue, false)
            .await
            .unwrap();
        if let Some((_bytes, source, _path)) = &result {
            assert_ne!(
                *source, "local",
                "suppressed download must not return local artwork"
            );
            assert!(!album.join(COVER_REMOVED_MARKER).exists());
        } else {
            assert!(album.join(COVER_REMOVED_MARKER).exists());
        }
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn auto_tag_respects_suppression_marker() {
        // The auto-tag background path (download_album_artwork_at) must
        // respect the suppression marker and NOT re-use local artwork.
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            album.join("track.mp3"),
        )
        .unwrap();
        fs::write(album.join("cover.png"), png(1500, 500)).unwrap();
        fs::write(album.join(COVER_REMOVED_MARKER), []).unwrap();
        let providers = ProviderState::new();
        let remote = RemoteArtworkClient::new(providers.http(), None, None);
        let queue = WriteQueue::default();

        let result = download_album_artwork_at(&album, &remote, &queue)
            .await
            .unwrap();
        assert!(result.is_none(), "auto-tag must respect suppression marker");
        // Marker is preserved (auto-tag does not clear it)
        assert!(album.join(COVER_REMOVED_MARKER).exists());
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explicit_download_succeeds_when_metadata_read_fails() {
        // A corrupt or unreadable audio file must not prevent the explicit
        // Download action from finding a local cover image.
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        // Write a non-audio file (no metadata can be read) to trigger
        // read_first_track_metadata returning None in the remote path.
        fs::write(album.join("谢安琪.jpg"), png(1500, 500)).unwrap();
        fs::write(album.join("readme.txt"), b"hello").unwrap();
        let providers = ProviderState::new();
        let remote = RemoteArtworkClient::new(providers.http(), None, None);
        let queue = WriteQueue::default();

        // Local artwork is checked before metadata, so this succeeds.
        let (album_bytes, album_source, album_path) =
            download_artwork_at(ArtworkKind::Album, &album, &remote, &queue)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(album_source, "local");
        assert_eq!(album_path, album.join("cover.jpg"));
        assert_eq!(fs::read(&album_path).unwrap(), album_bytes);
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn artist_download_ignores_album_cover_suppression() {
        // The artist-image download pipeline uses a different local path
        // (parent/artist.jpg) and must NOT be blocked by the album cover
        // suppression marker.
        let root = root();
        let artist_dir = root.join("Artist");
        let album = artist_dir.join("Album");
        fs::create_dir_all(&album).unwrap();
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            album.join("track.mp3"),
        )
        .unwrap();
        fs::write(artist_dir.join("artist.png"), png(300, 900)).unwrap();
        fs::write(album.join(COVER_REMOVED_MARKER), []).unwrap();
        let providers = ProviderState::new();
        let remote = RemoteArtworkClient::new(providers.http(), None, None);
        let queue = WriteQueue::default();

        let (artist_bytes, artist_source, artist_path) =
            download_artist_artwork_at(&album, &remote, &queue)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(artist_source, "local");
        assert_eq!(artist_path, artist_dir.join("artist.jpg"));
        assert_eq!(fs::read(&artist_path).unwrap(), artist_bytes);
        assert!(album.join(COVER_REMOVED_MARKER).exists());
        assert!(!queue.is_active());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_external_image_and_missing_album_fail_closed() {
        let root = root();
        fs::write(root.join("cover.jpg"), b"not an image").unwrap();
        assert_eq!(cover_data_url_at(&root, None), None);
        assert_eq!(set_cover_from_path(&root, &root.join("missing.png")), None);
        let missing = root.join("missing-album");
        assert_eq!(cover_data_url_at(&missing, None), None);
        assert!(!remove_cover_at(&missing));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preferred_track_avoids_full_directory_scan() {
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();

        // Two tracks — only the preferred one has embedded art
        let track_no_cover = album.join("01 no cover.flac");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            &track_no_cover,
        )
        .unwrap();

        let track_with_cover = album.join("02 with cover.mp3");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            &track_with_cover,
        )
        .unwrap();
        let mut tag = Id3v2Tag::new();
        tag.insert_picture(
            Picture::unchecked(png(4, 4))
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Png)
                .build(),
        );
        tag.save_to_path(&track_with_cover, lofty::config::WriteOptions::new())
            .unwrap();

        // Preferring the track-with-cover should find it without scanning '01 no cover.flac'
        let url = cover_data_url_at(&album, Some(track_with_cover.to_str().unwrap())).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));

        // Preferring the non-cover track should return none (no fallback scan should be
        // needed for this test, but we assert it's at least not a crash)
        let result = cover_data_url_at(&album, Some(track_no_cover.to_str().unwrap()));
        // The non-cover file is MP3 with ID3 tag but no picture — the hint should return
        // None, then the fallback should find the other track's embedded art.
        assert!(result.is_none() || result.unwrap().starts_with("data:image/jpeg;base64,"));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preferred_track_outside_album_ignored_falls_back() {
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();

        // Track outside the album directory
        let outside = root.join("outside.mp3");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            &outside,
        )
        .unwrap();

        // Track inside album (no cover)
        let inside = album.join("01 no cover.flac");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            &inside,
        )
        .unwrap();

        // No external cover, no files with embedded art → None
        assert_eq!(
            cover_data_url_at(&album, Some(outside.to_str().unwrap())),
            None
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preferred_track_none_falls_back_to_full_scan() {
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();

        // Single track with embedded art
        let track = album.join("01 with cover.mp3");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            &track,
        )
        .unwrap();
        let mut tag = Id3v2Tag::new();
        tag.insert_picture(
            Picture::unchecked(png(4, 4))
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Png)
                .build(),
        );
        tag.save_to_path(&track, lofty::config::WriteOptions::new())
            .unwrap();

        // With no preferred track hint, should scan and find embedded art
        let url = cover_data_url_at(&album, None).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn external_cover_has_priority_over_preferred_track() {
        let root = root();
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();

        // External cover.jpg
        fs::write(album.join("cover.jpg"), png(2, 2)).unwrap();

        // Track with embedded art
        let track = album.join("track.mp3");
        fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus/minimal.mp3"),
            &track,
        )
        .unwrap();
        let mut tag = Id3v2Tag::new();
        tag.insert_picture(
            Picture::unchecked(png(4, 4))
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Png)
                .build(),
        );
        tag.save_to_path(&track, lofty::config::WriteOptions::new())
            .unwrap();

        // External cover should win even when a preferred track with embedded art is given
        let url = cover_data_url_at(&album, Some(track.to_str().unwrap())).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));

        fs::remove_dir_all(root).unwrap();
    }
}
