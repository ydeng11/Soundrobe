//! Shared SQLite cache schemas and album-state ledger.

use crate::infra::hash::Sha256;
#[cfg(all(test, unix))]
use crate::infra::mock_run_authority::storage::files as fs;
use rusqlite::{params, Connection, OpenFlags};
use serde_json::Value;
#[cfg(not(all(test, unix)))]
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use time::OffsetDateTime;

use super::paths::app_dir;

const CACHE_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS lookup_cache (
  query_hash TEXT PRIMARY KEY,
  query_json TEXT NOT NULL,
  response_json TEXT NOT NULL,
  created_at TEXT NOT NULL,
  source TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS album_state (
  path_hash TEXT PRIMARY KEY,
  status TEXT NOT NULL,
  content_hash TEXT NOT NULL,
  folder_name_hash TEXT,
  llm_extraction TEXT,
  disc_count INTEGER DEFAULT 0,
  error TEXT,
  processed_at TEXT
);
CREATE TABLE IF NOT EXISTS artist_release_cache (
  provider TEXT NOT NULL,
  artist_id TEXT NOT NULL,
  page INTEGER NOT NULL DEFAULT 1,
  releases_json TEXT NOT NULL,
  fetched_at TEXT NOT NULL,
  PRIMARY KEY (provider, artist_id, page)
);
CREATE TABLE IF NOT EXISTS artist_release_catalog_pages (
  provider TEXT NOT NULL,
  cache_version TEXT NOT NULL,
  artist_id TEXT NOT NULL,
  cursor INTEGER NOT NULL,
  releases_json TEXT NOT NULL,
  returned_count INTEGER NOT NULL,
  total_count INTEGER,
  next_cursor INTEGER,
  fetched_at INTEGER NOT NULL,
  PRIMARY KEY (provider, cache_version, artist_id, cursor)
);
CREATE TABLE IF NOT EXISTS artist_release_catalog_state (
  provider TEXT NOT NULL,
  cache_version TEXT NOT NULL,
  artist_id TEXT NOT NULL,
  next_cursor INTEGER,
  total_count INTEGER,
  complete INTEGER NOT NULL,
  fetched_at INTEGER NOT NULL,
  PRIMARY KEY (provider, cache_version, artist_id)
);
CREATE TABLE IF NOT EXISTS release_detail_cache (
  provider TEXT NOT NULL,
  release_id TEXT NOT NULL,
  detail_json TEXT NOT NULL,
  fetched_at TEXT NOT NULL,
  PRIMARY KEY (provider, release_id)
);
"#;

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogPage {
    pub releases: Value,
    pub returned: u32,
    pub total: Option<u32>,
    pub next_cursor: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogState {
    pub next_cursor: Option<u32>,
    pub total: Option<u32>,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlbumState {
    pub status: String,
    pub path_hash: String,
    pub content_hash: String,
    pub folder_name_hash: Option<String>,
    pub llm_extraction: Option<Value>,
    pub disc_count: i64,
    pub error: Option<String>,
    pub processed_at: Option<String>,
}

pub struct CacheState {
    data_dir: PathBuf,
    inner: Mutex<Option<Connection>>,
}

impl CacheState {
    pub fn new(home: PathBuf) -> Self {
        Self::new_in(app_dir(&home))
    }

    pub fn new_in(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            inner: Mutex::new(None),
        }
    }

    pub fn initialize(&self, configured_path: Option<&str>) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if guard.is_some() {
            return true;
        }
        let path = configured_path
            .map(PathBuf::from)
            .unwrap_or_else(|| self.data_dir.join("cache.db"));
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            if fs::create_dir_all(parent).is_err() {
                return false;
            }
        }
        let Ok(connection) = open_cache(&path) else {
            return false;
        };
        *guard = Some(connection);
        true
    }

    pub fn lookup(&self, query_hash: &str) -> Option<Value> {
        let guard = self.inner.lock().ok()?;
        let connection = guard.as_ref()?;
        let response: String = connection
            .query_row(
                "SELECT response_json FROM lookup_cache WHERE query_hash = ?1",
                [query_hash],
                |row| row.get(0),
            )
            .ok()?;
        serde_json::from_str(&response).ok()
    }

    pub fn set_lookup(
        &self,
        query_hash: &str,
        query: &Value,
        response: &Value,
        source: &str,
    ) -> Result<(), String> {
        let guard = self.inner.lock().map_err(|_| "cache state unavailable")?;
        let connection = guard.as_ref().ok_or("cache state not initialized")?;
        connection
            .execute(
                "INSERT OR REPLACE INTO lookup_cache
                 (query_hash, query_json, response_json, created_at, source)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    query_hash,
                    query.to_string(),
                    response.to_string(),
                    now(),
                    source,
                ],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn artist_releases(&self, provider: &str, artist_id: &str, page: u32) -> Option<Value> {
        let guard = self.inner.lock().ok()?;
        let connection = guard.as_ref()?;
        let releases: String = connection
            .query_row(
                "SELECT releases_json FROM artist_release_cache
                 WHERE provider = ?1 AND artist_id = ?2 AND page = ?3",
                params![provider, artist_id, page],
                |row| row.get(0),
            )
            .ok()?;
        serde_json::from_str(&releases).ok()
    }

    pub fn set_artist_releases(
        &self,
        provider: &str,
        artist_id: &str,
        page: u32,
        releases: &Value,
    ) -> Result<(), String> {
        let guard = self.inner.lock().map_err(|_| "cache state unavailable")?;
        let connection = guard.as_ref().ok_or("cache state not initialized")?;
        connection
            .execute(
                "INSERT OR REPLACE INTO artist_release_cache
                 (provider, artist_id, page, releases_json, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![provider, artist_id, page, releases.to_string(), now()],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_artist_release_catalog_page(
        &self,
        provider: &str,
        cache_version: &str,
        artist_id: &str,
        cursor: u32,
        releases: &Value,
        returned: u32,
        total: Option<u32>,
        next_cursor: Option<u32>,
    ) -> Result<(), String> {
        let guard = self.inner.lock().map_err(|_| "cache state unavailable")?;
        let connection = guard.as_ref().ok_or("cache state not initialized")?;
        connection
            .execute(
                "INSERT OR REPLACE INTO artist_release_catalog_pages
                 (provider, cache_version, artist_id, cursor, releases_json,
                  returned_count, total_count, next_cursor, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    provider,
                    cache_version,
                    artist_id,
                    cursor,
                    releases.to_string(),
                    returned,
                    total,
                    next_cursor,
                    now_epoch(),
                ],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn artist_release_catalog_page(
        &self,
        provider: &str,
        cache_version: &str,
        artist_id: &str,
        cursor: u32,
    ) -> Option<CatalogPage> {
        let guard = self.inner.lock().ok()?;
        let connection = guard.as_ref()?;
        let (releases, returned, total, next_cursor, fetched_at): (
            String,
            u32,
            Option<u32>,
            Option<u32>,
            i64,
        ) = connection
            .query_row(
                "SELECT releases_json, returned_count, total_count, next_cursor, fetched_at
                 FROM artist_release_catalog_pages
                 WHERE provider = ?1 AND cache_version = ?2
                   AND artist_id = ?3 AND cursor = ?4",
                params![provider, cache_version, artist_id, cursor],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .ok()?;
        let releases = serde_json::from_str(&releases).ok()?;
        is_fresh(fetched_at).then_some(CatalogPage {
            releases,
            returned,
            total,
            next_cursor,
        })
    }

    pub fn set_artist_release_catalog_state(
        &self,
        provider: &str,
        cache_version: &str,
        artist_id: &str,
        next_cursor: Option<u32>,
        total: Option<u32>,
        complete: bool,
    ) -> Result<(), String> {
        let guard = self.inner.lock().map_err(|_| "cache state unavailable")?;
        let connection = guard.as_ref().ok_or("cache state not initialized")?;
        connection
            .execute(
                "INSERT OR REPLACE INTO artist_release_catalog_state
                 (provider, cache_version, artist_id, next_cursor, total_count,
                  complete, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    provider,
                    cache_version,
                    artist_id,
                    next_cursor,
                    total,
                    if complete { 1_i64 } else { 0_i64 },
                    now_epoch(),
                ],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn artist_release_catalog_state(
        &self,
        provider: &str,
        cache_version: &str,
        artist_id: &str,
    ) -> Option<CatalogState> {
        let guard = self.inner.lock().ok()?;
        let connection = guard.as_ref()?;
        let (next_cursor, total, complete, fetched_at): (Option<u32>, Option<u32>, i64, i64) =
            connection
                .query_row(
                    "SELECT next_cursor, total_count, complete, fetched_at
                     FROM artist_release_catalog_state
                     WHERE provider = ?1 AND cache_version = ?2 AND artist_id = ?3",
                    params![provider, cache_version, artist_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .ok()?;
        is_fresh(fetched_at).then_some(CatalogState {
            next_cursor,
            total,
            complete: complete != 0,
        })
    }

    pub fn clear_artist_release_catalog(
        &self,
        provider: &str,
        cache_version: &str,
        artist_id: &str,
    ) -> Result<(), String> {
        let guard = self.inner.lock().map_err(|_| "cache state unavailable")?;
        let connection = guard.as_ref().ok_or("cache state not initialized")?;
        let transaction = connection
            .unchecked_transaction()
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "DELETE FROM artist_release_catalog_pages
                 WHERE provider = ?1 AND cache_version = ?2 AND artist_id = ?3",
                params![provider, cache_version, artist_id],
            )
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "DELETE FROM artist_release_catalog_state
                 WHERE provider = ?1 AND cache_version = ?2 AND artist_id = ?3",
                params![provider, cache_version, artist_id],
            )
            .map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn release_detail(&self, provider: &str, release_id: &str) -> Option<Value> {
        let guard = self.inner.lock().ok()?;
        let connection = guard.as_ref()?;
        let detail: String = connection
            .query_row(
                "SELECT detail_json FROM release_detail_cache
                 WHERE provider = ?1 AND release_id = ?2",
                params![provider, release_id],
                |row| row.get(0),
            )
            .ok()?;
        serde_json::from_str(&detail).ok()
    }

    pub fn set_release_detail(
        &self,
        provider: &str,
        release_id: &str,
        detail: &Value,
    ) -> Result<(), String> {
        let guard = self.inner.lock().map_err(|_| "cache state unavailable")?;
        let connection = guard.as_ref().ok_or("cache state not initialized")?;
        connection
            .execute(
                "INSERT OR REPLACE INTO release_detail_cache
                 (provider, release_id, detail_json, fetched_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![provider, release_id, detail.to_string(), now()],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn album_state(&self, album_path: &Path) -> Option<AlbumState> {
        let guard = self.inner.lock().ok()?;
        let connection = guard.as_ref()?;
        let hash = path_hash(album_path);
        connection
            .query_row(
                "SELECT status, content_hash, folder_name_hash, llm_extraction,
                        disc_count, error, processed_at
                 FROM album_state WHERE path_hash = ?1",
                [&hash],
                |row| {
                    let extraction: Option<String> = row.get(3)?;
                    Ok(AlbumState {
                        status: row.get(0)?,
                        path_hash: hash.clone(),
                        content_hash: row.get(1)?,
                        folder_name_hash: row.get(2)?,
                        llm_extraction: extraction.and_then(|raw| serde_json::from_str(&raw).ok()),
                        disc_count: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                        error: row.get(5)?,
                        processed_at: row.get(6)?,
                    })
                },
            )
            .ok()
    }

    pub fn set_album_state(
        &self,
        album_path: &Path,
        status: &str,
        disc_count: i64,
        error: Option<&str>,
    ) -> Result<(), String> {
        if !matches!(status, "pending" | "llm_parsed" | "tagged_ok" | "error") {
            return Err(format!(
                "Invalid album status: {status}. Valid: error, llm_parsed, pending, tagged_ok"
            ));
        }
        let guard = self.inner.lock().map_err(|_| "cache state unavailable")?;
        let connection = guard.as_ref().ok_or("cache state not initialized")?;
        let parent_hash = album_path.parent().map(folder_name_hash);
        connection
            .execute(
                "INSERT OR REPLACE INTO album_state
                 (path_hash, status, content_hash, folder_name_hash,
                  disc_count, error, processed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    path_hash(album_path),
                    status,
                    content_hash(album_path),
                    parent_hash,
                    disc_count,
                    error,
                    now(),
                ],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn clear_album_state(&self, album_path: &Path) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        let Some(connection) = guard.as_ref() else {
            return false;
        };
        connection
            .execute(
                "DELETE FROM album_state WHERE path_hash = ?1",
                [path_hash(album_path)],
            )
            .is_ok()
    }

    pub fn set_llm_extraction(&self, folder_name: &str, extraction: &Value) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        let Some(connection) = guard.as_ref() else {
            return false;
        };
        let hash = folder_name_hash(Path::new(folder_name));
        connection
            .execute(
                "INSERT OR REPLACE INTO album_state
                 (path_hash, status, content_hash, folder_name_hash,
                  llm_extraction, disc_count, error, processed_at)
                 VALUES (?1, 'llm_parsed', '', ?2, ?3, 0, NULL, ?4)",
                params![format!("_llm_{hash}"), hash, extraction.to_string(), now()],
            )
            .is_ok()
    }

    pub fn llm_extraction(&self, folder_name: &str) -> Option<Value> {
        let guard = self.inner.lock().ok()?;
        let connection = guard.as_ref()?;
        let raw: String = connection
            .query_row(
                "SELECT llm_extraction FROM album_state
                 WHERE folder_name_hash = ?1 AND llm_extraction IS NOT NULL LIMIT 1",
                [folder_name_hash(Path::new(folder_name))],
                |row| row.get(0),
            )
            .ok()?;
        serde_json::from_str(&raw).ok()
    }
}

fn open_cache(path: &Path) -> rusqlite::Result<Connection> {
    #[cfg(all(test, unix))]
    let connection = crate::infra::mock_run_authority::storage::open_sqlite(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    #[cfg(not(all(test, unix)))]
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.execute_batch(CACHE_SCHEMA)?;
    Ok(connection)
}

pub fn path_hash(path: &Path) -> String {
    sha256(&path.to_string_lossy())
}

pub fn folder_name_hash(path: &Path) -> String {
    sha256(path.to_string_lossy().trim())
}

pub fn content_hash(album_path: &Path) -> String {
    let Ok(metadata) = fs::metadata(album_path) else {
        return String::new();
    };
    if !metadata.is_dir() {
        return String::new();
    }
    let Ok(entries) = fs::read_dir(album_path) else {
        return String::new();
    };
    let mut files = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let metadata = fs::metadata(entry.path()).ok()?;
            metadata
                .is_file()
                .then(|| format!("{}:{}", entry.file_name().to_string_lossy(), metadata.len()))
        })
        .collect::<Vec<_>>();
    files.sort();
    sha256(&files.join("|"))
}

fn sha256(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

fn now_epoch() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

fn is_fresh(fetched_at: i64) -> bool {
    now_epoch().saturating_sub(fetched_at) <= 24 * 60 * 60
}

fn now() -> String {
    let value = OffsetDateTime::now_utc();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        value.year(),
        u8::from(value.month()),
        value.day(),
        value.hour(),
        value.minute(),
        value.second(),
        value.millisecond(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn root() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "soundrobe-cache-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn creates_all_electron_compatible_tables_and_round_trips_album_state() {
        let root = root();
        let db = root.join("cache.db");
        let album = root.join("Artist/Album");
        fs::create_dir_all(&album).unwrap();
        fs::write(album.join("02.mp3"), b"two").unwrap();
        fs::write(album.join("01.mp3"), b"one").unwrap();
        let state = CacheState::new(root.clone());
        assert!(state.initialize(Some(db.to_str().unwrap())));
        assert!(state.set_album_state(&album, "pending", 2, None).is_ok());
        let row = state.album_state(&album).unwrap();
        assert_eq!(row.status, "pending");
        assert_eq!(row.disc_count, 2);
        assert_eq!(row.content_hash, content_hash(&album));
        assert_eq!(
            row.content_hash,
            "8a11d0589b2d6b85bbc3bfde60387989ce47b3cc57878f7aa1bd9b8df82a83cb"
        );
        assert!(row
            .processed_at
            .as_deref()
            .is_some_and(|timestamp| timestamp.len() == 24 && timestamp.ends_with('Z')));
        assert_eq!(row.folder_name_hash, album.parent().map(folder_name_hash));
        assert!(state.set_album_state(&album, "unknown", 0, None).is_err());

        let connection = Connection::open(&db).unwrap();
        for table in [
            "lookup_cache",
            "album_state",
            "artist_release_cache",
            "release_detail_cache",
            "artist_release_catalog_pages",
            "artist_release_catalog_state",
        ] {
            let exists: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(exists, 1, "{table}");
        }
        drop(connection);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn default_cache_uses_soundrobe_directory() {
        let root = root();
        let state = CacheState::new(root.clone());
        assert!(state.initialize(None));
        assert!(root.join(".soundrobe/cache.db").exists());
        assert!(!root.join(".auto-tagger/cache.db").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn server_cache_uses_exact_data_directory() {
        let root = root();
        let data_dir = root.join("config");
        let state = CacheState::new_in(data_dir.clone());

        assert!(state.initialize(None));
        assert!(data_dir.join("cache.db").exists());
        assert!(!data_dir.join(".soundrobe").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migrated_legacy_cache_remains_the_default_read_write_database() {
        let root = root();
        let legacy = root.join(".auto-tagger/cache.db");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        open_cache(&legacy).unwrap();
        super::super::paths::migrate_legacy_dir(&root).unwrap();

        let state = CacheState::new(root.clone());
        assert!(state.initialize(None));
        assert!(state
            .set_lookup(
                "legacy-query",
                &serde_json::json!({"query": "legacy"}),
                &serde_json::json!({"result": "preserved"}),
                "test"
            )
            .is_ok());

        let canonical = root.join(".soundrobe/cache.db");
        let connection = open_cache(&canonical).unwrap();
        let response: String = connection
            .query_row(
                "SELECT response_json FROM lookup_cache WHERE query_hash = 'legacy-query'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(response, r#"{"result":"preserved"}"#);
        assert!(canonical.exists());
        assert!(!root.join(".auto-tagger").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn llm_extraction_and_clear_match_legacy_ledger() {
        let root = root();
        let state = CacheState::new(root.clone());
        assert!(state.initialize(None));
        let extraction = serde_json::json!({"artist": "Artist", "album": null});
        assert!(state.set_llm_extraction(" Folder ", &extraction));
        assert_eq!(state.llm_extraction("Folder"), Some(extraction));
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        state
            .set_album_state(&album, "error", 0, Some("failed"))
            .unwrap();
        assert!(state.clear_album_state(&album));
        assert_eq!(state.album_state(&album), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn catalog_pages_and_completion_checkpoint_round_trip_with_versioned_keys() {
        let root = root();
        let state = CacheState::new(root.clone());
        assert!(state.initialize(None));
        let page = serde_json::json!([{"id": "release-id", "title": "Album"}]);

        state
            .set_artist_release_catalog_page(
                "musicbrainz",
                "catalog-v1",
                "artist-id",
                0,
                &page,
                1,
                Some(2),
                Some(1),
            )
            .unwrap();
        state
            .set_artist_release_catalog_state(
                "musicbrainz",
                "catalog-v1",
                "artist-id",
                Some(1),
                Some(2),
                false,
            )
            .unwrap();

        let cached = state
            .artist_release_catalog_page("musicbrainz", "catalog-v1", "artist-id", 0)
            .unwrap();
        assert_eq!(cached.releases, page);
        assert_eq!(cached.returned, 1);
        assert_eq!(cached.total, Some(2));
        let checkpoint = state
            .artist_release_catalog_state("musicbrainz", "catalog-v1", "artist-id")
            .unwrap();
        assert_eq!(checkpoint.next_cursor, Some(1));
        assert_eq!(checkpoint.total, Some(2));
        assert!(!checkpoint.complete);
        assert!(state
            .artist_release_catalog_page("musicbrainz", "catalog-v2", "artist-id", 0)
            .is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn lookup_cache_round_trips_electron_json_and_replaces_by_query_hash() {
        let root = root();
        let state = CacheState::new(root.clone());
        assert!(state.initialize(None));
        let query = serde_json::json!({"artist_hint": "Artist", "tracks": []});
        let first = serde_json::json!([{"source": "folder", "album": "First"}]);
        state
            .set_lookup("stable-hash", &query, &first, "folder")
            .unwrap();
        assert_eq!(state.lookup("stable-hash"), Some(first));

        let replacement = serde_json::json!([{"source": "musicbrainz", "album": "Canonical"}]);
        state
            .set_lookup("stable-hash", &query, &replacement, "musicbrainz")
            .unwrap();
        assert_eq!(state.lookup("stable-hash"), Some(replacement));
        assert_eq!(state.lookup("missing"), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn provider_release_caches_use_electron_composite_keys_and_json_shapes() {
        let root = root();
        let state = CacheState::new(root.clone());
        assert!(state.initialize(None));
        let page = serde_json::json!([{
            "id": "release-id", "title": "Album", "year": 2004,
            "type": "release", "artistName": "Artist"
        }]);
        state
            .set_artist_releases("musicbrainz", "artist-id", 1, &page)
            .unwrap();
        assert_eq!(
            state.artist_releases("musicbrainz", "artist-id", 1),
            Some(page)
        );
        assert_eq!(state.artist_releases("discogs", "artist-id", 1), None);

        let detail = serde_json::json!([{"source": "musicbrainz", "album": "Album"}]);
        state
            .set_release_detail("musicbrainz-v3", "release-id", &detail)
            .unwrap();
        assert_eq!(
            state.release_detail("musicbrainz-v3", "release-id"),
            Some(detail)
        );
        assert_eq!(state.release_detail("musicbrainz-v2", "release-id"), None);
        fs::remove_dir_all(root).unwrap();
    }
}
