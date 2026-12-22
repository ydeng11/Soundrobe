//! `~/.soundrobe/config.yaml` — flat parser, env precedence, save-with
//! preservation, and renderer-facing redaction.
//!
//! Faithful port of `electron/handlers/auto-tag.ts` (loadConfig / saveConfig /
//! getConfig / formatYamlValue / CONFIG_KEY_MAP). Parity invariants this module
//! keeps so both runtimes can use the same file during migration:
//!   - flat `key: value` parsing only (no nested structures, no YAML dep);
//!   - blank and `#` comment lines are skipped on read but preserved on write;
//!   - matching surrounding `"…"` / `'…"` quotes are stripped on read;
//!   - environment variables override the file (highest priority);
//!   - saving a key rewrites just its value, preserves all other lines (incl.
//!     comments and unknown keys) and order, and appends if absent;
//!   - unknown camelCase keys are ignored (no partial write).

use serde_json::{json, Value};
use std::collections::HashMap;

use crate::infra::openrouter::LlmEndpoint;
use crate::infra::tag_catalog::canonicalize_clear_tags;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use super::paths::{app_dir, canonical_path};

/// Resolved app configuration. Fields mirror `AutoTagConfig`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoTagConfig {
    pub llm_api_key: Option<String>,
    pub llm_model: Option<String>,
    pub llm_provider: Option<String>,
    pub llm_base_url: Option<String>,
    pub dataset_path: Option<String>,
    pub cache_path: Option<String>,
    pub discogs_token: Option<String>,
    pub acoustid_enabled: Option<bool>,
    pub acoustid_api_key: Option<String>,
    pub remote_lookup_enabled: Option<bool>,
    pub discogs_enabled: Option<bool>,
    pub album_first_fallback: bool,
    pub debug: Option<bool>,
    pub assistant_autonomous: Option<bool>,
    pub lyrics_download_enabled: Option<bool>,
    pub lyrics_api_url: Option<String>,
    pub theaudiodb_api_key: Option<String>,
    pub chinese_script: Option<String>,
    pub clear_tags_enabled: Option<bool>,
    pub clear_tags: Option<Vec<String>>,
    /// Maximum concurrent folder workers during batch track writes.
    /// Higher values (e.g. 8) may speed up local SSD/NVMe writes;
    /// lower values can avoid I/O thrashing on external/spinning volumes.
    /// Set to `0` or omit for the measured default (4).
    pub write_concurrency: Option<usize>,
    /// Days a trashed item stays in `.soundrobe-trash` before purge (1..=3650).
    pub trash_retention_days: Option<u32>,
}

/// Environment accessor used by [`load_from`] and [`ConfigState`]. Tests
/// supply [`EnvMap`]; the runtime uses [`ProcessEnv`] so `HOME` and
/// `AUTO_TAG_*` precedence is honored without touching the global process env
/// from unit tests. `Send + Sync` so `ConfigState` can hold an `Arc<dyn Env>`
/// and be `tauri::manage`d across threads.
pub trait Env: Send + Sync {
    fn get(&self, name: &str) -> Option<String>;
}

/// Real process environment.
pub struct ProcessEnv;
impl Env for ProcessEnv {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// In-memory env for tests.
#[derive(Debug, Default, Clone)]
pub struct EnvMap(HashMap<String, String>);
impl EnvMap {
    pub fn new() -> Self {
        Self(HashMap::new())
    }
    pub fn set(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.0.insert(k.into(), v.into());
        self
    }
}
impl Env for EnvMap {
    fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

/// Canonical `~/.soundrobe/config.yaml` path used for new writes.
pub fn config_file_path(home: &Path) -> PathBuf {
    canonical_path(home, "config.yaml")
}

pub fn config_file_path_in(data_dir: &Path) -> PathBuf {
    data_dir.join("config.yaml")
}

/// The file holds one key per line; a line break would start another key.
fn single_line(camel_key: &str, value: &Value) -> Result<(), ConfigSetError> {
    if value
        .as_str()
        .is_some_and(|text| text.contains(['\n', '\r']))
    {
        return Err(ConfigSetError::InvalidValue(format!(
            "{camel_key} must be a single line"
        )));
    }
    Ok(())
}

fn env_setting(env: &dyn Env, name: &str) -> Option<String> {
    env.get(name)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The YAML key holding the base URL `llm_api_key` was saved for, written in
/// the same write as the key. It is not a renderer setting, so `config:set`
/// cannot name it.
const LLM_KEY_BASE_URL: &str = "llm_api_key_base_url";

/// Each `key: value` line of a flat YAML body, with matching quotes removed.
fn yaml_entries(text: &str) -> impl Iterator<Item = (&str, String)> {
    text.split('\n').filter_map(|line| {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return None;
        }
        let colon = trimmed.find(':')?;
        let key = trimmed[..colon].trim();
        let mut value = trimmed[colon + 1..].trim().to_string();
        if value.len() >= 2 {
            let bytes = value.as_bytes();
            let quoted = (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
                || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'');
            if quoted {
                let inner = &value[1..value.len() - 1];
                // format_yaml_value escapes '"' inside double quotes.
                value = if bytes[0] == b'"' {
                    inner.replace("\\\"", "\"")
                } else {
                    inner.to_string()
                };
            }
        }
        Some((key, value))
    })
}

fn llm_endpoint(config: &AutoTagConfig) -> LlmEndpoint {
    LlmEndpoint::from_config(
        config.llm_provider.as_deref(),
        config.llm_base_url.as_deref(),
    )
}

/// The file alone, before environment overrides, and the endpoint its saved
/// LLM key belongs to: the base URL recorded beside the key, or for a key
/// saved before that was recorded, the endpoint the file itself names.
fn parse_file(text: &str) -> (AutoTagConfig, LlmEndpoint) {
    let mut config = AutoTagConfig {
        remote_lookup_enabled: Some(true),
        discogs_enabled: Some(true),
        acoustid_enabled: Some(false),
        ..Default::default()
    };
    let mut key_base_url = None;
    for (key, value) in yaml_entries(text) {
        if key == LLM_KEY_BASE_URL {
            key_base_url = parse_string_or_null(&value);
        } else {
            apply_yaml_key(&mut config, key, &value);
        }
    }
    let key_endpoint = key_base_url.map_or_else(|| llm_endpoint(&config), LlmEndpoint::openai);
    (config, key_endpoint)
}

/// Load config from a flat YAML body plus environment overrides. Mirrors
/// `loadConfig()`: file first, env overrides afterwards; defaults
/// `remote_lookup_enabled` and `discogs_enabled` to `true`. Unlike
/// `loadConfig()`, the LLM key is kept only for the endpoint it belongs to.
pub fn load_from(text: &str, env: &dyn Env) -> AutoTagConfig {
    let (mut config, saved_key_endpoint) = parse_file(text);

    // Environment overrides (highest priority), exactly as in loadConfig.
    if let Some(v) = env.get("LLM_MODEL") {
        config.llm_model = Some(v);
    }
    if let Some(v) = env_setting(env, "LLM_PROVIDER") {
        config.llm_provider = Some(v);
    }
    if let Some(v) = env_setting(env, "LLM_BASE_URL") {
        config.llm_base_url = Some(v);
    }
    // A key goes only to the endpoint chosen by whoever supplied it:
    // LLM_API_KEY to the one the environment names, a saved key to the one it
    // was saved for. Clients can change the saved endpoint, even from another
    // process, but never supply LLM_API_KEY, so they cannot choose its endpoint.
    let endpoint = llm_endpoint(&config);
    let env_key_endpoint = LlmEndpoint::from_config(
        env_setting(env, "LLM_PROVIDER").as_deref(),
        env_setting(env, "LLM_BASE_URL").as_deref(),
    );
    let env_key =
        env_setting(env, "LLM_API_KEY").filter(|_| endpoint.same_destination(&env_key_endpoint));
    let saved_key = config
        .llm_api_key
        .take()
        .filter(|_| endpoint.same_destination(&saved_key_endpoint));
    config.llm_api_key = env_key.or(saved_key);
    if let Some(v) = env.get("AUTO_TAG_DISCOGS_TOKEN") {
        config.discogs_token = Some(v);
    }
    if let Some(v) = env.get("AUTO_TAG_ACOUSTID_ENABLED") {
        if let Some(enabled) = parse_bool_or_null(&v) {
            config.acoustid_enabled = Some(enabled);
        }
    }
    if let Some(v) = env.get("AUTO_TAG_ACOUSTID_API_KEY") {
        config.acoustid_api_key = parse_string_or_null(&v);
    }
    if env.get("AUTO_TAG_REMOTE_LOOKUP").as_deref() == Some("false") {
        config.remote_lookup_enabled = Some(false);
    }
    if env.get("AUTO_TAG_DISCOGS_ENABLED").as_deref() == Some("false") {
        config.discogs_enabled = Some(false);
    }
    if env.get("AUTO_TAG_DEBUG").as_deref() == Some("true") {
        config.debug = Some(true);
    }
    if env.get("AUTO_TAG_LYRICS_DOWNLOAD_ENABLED").as_deref() == Some("false") {
        config.lyrics_download_enabled = Some(false);
    }
    if let Some(v) = env.get("AUTO_TAG_LYRICS_API_URL") {
        config.lyrics_api_url = Some(v);
    }
    if let Some(v) = env.get("AUTO_TAG_CHINESE_SCRIPT") {
        match v.as_str() {
            "simplified" | "traditional" => config.chinese_script = Some(v),
            other => tracing::warn!(
                "ignored AUTO_TAG_CHINESE_SCRIPT={other}: expected 'simplified' or 'traditional'"
            ),
        }
    }
    if let Some(v) = env.get("THEAUDIODB_API_KEY") {
        config.theaudiodb_api_key = Some(v);
    }
    if let Some(v) = env.get("AUTO_TAG_WRITE_CONCURRENCY") {
        if let Ok(n) = v.parse::<usize>() {
            config.write_concurrency = Some(n);
        }
    }

    config
}

fn parse_bool_or_null(v: &str) -> Option<bool> {
    match v {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn valid_trash_retention(n: &u32) -> bool {
    (1..=3650).contains(n)
}

fn parse_string_or_null(v: &str) -> Option<String> {
    (!v.is_empty() && v != "null").then(|| v.to_string())
}

fn parse_clear_tags(v: &str) -> Option<Vec<String>> {
    let values = serde_json::from_str::<Vec<String>>(v).ok()?;
    canonicalize_clear_tags(&values).ok()
}

fn apply_yaml_key(config: &mut AutoTagConfig, key: &str, value: &str) {
    match key {
        "llm_api_key" => config.llm_api_key = parse_string_or_null(value),
        "llm_model" => config.llm_model = parse_string_or_null(value),
        "llm_provider" => config.llm_provider = parse_string_or_null(value),
        "llm_base_url" => config.llm_base_url = parse_string_or_null(value),
        "discogs_token" => config.discogs_token = parse_string_or_null(value),
        "acoustid_enabled" => {
            if let Some(enabled) = parse_bool_or_null(value) {
                config.acoustid_enabled = Some(enabled);
            }
        }
        "acoustid_api_key" => config.acoustid_api_key = parse_string_or_null(value),
        "dataset_path" => config.dataset_path = parse_string_or_null(value),
        "remote_lookup_enabled" => {
            if let Some(b) = parse_bool_or_null(value) {
                config.remote_lookup_enabled = Some(b);
            }
        }
        "discogs_enabled" => {
            if let Some(b) = parse_bool_or_null(value) {
                config.discogs_enabled = Some(b);
            }
        }
        "album_first_fallback" => {
            config.album_first_fallback = parse_bool_or_null(value) == Some(true);
        }
        "debug" => {
            if let Some(b) = parse_bool_or_null(value) {
                config.debug = Some(b);
            }
        }
        "assistant_autonomous" => {
            if let Some(b) = parse_bool_or_null(value) {
                config.assistant_autonomous = Some(b);
            }
        }
        "lyrics_download_enabled" => {
            if let Some(b) = parse_bool_or_null(value) {
                config.lyrics_download_enabled = Some(b);
            }
        }
        "lyrics_api_url" => config.lyrics_api_url = parse_string_or_null(value),
        "theaudiodb_api_key" => config.theaudiodb_api_key = parse_string_or_null(value),
        "chinese_script" => {
            if value == "null" || value.is_empty() {
                config.chinese_script = None;
            } else if value == "simplified" || value == "traditional" {
                config.chinese_script = Some(value.to_string());
            } else {
                tracing::warn!(
                    "ignored config key chinese_script={value}: expected 'simplified' or 'traditional'"
                );
            }
        }
        "clear_tags_enabled" => {
            if let Some(b) = parse_bool_or_null(value) {
                config.clear_tags_enabled = Some(b);
            }
        }
        "clear_tags" => {
            if let Some(tags) = parse_clear_tags(value) {
                config.clear_tags = Some(tags);
            } else {
                tracing::warn!("ignored unsupported clear_tags config value");
            }
        }
        "write_concurrency" => {
            if let Ok(n) = value.parse::<usize>() {
                config.write_concurrency = Some(n);
            }
        }
        "trash_retention_days" => {
            if let Some(n) = value.parse::<u32>().ok().filter(valid_trash_retention) {
                config.trash_retention_days = Some(n);
            }
        }
        _ => {} // unknown keys ignored, never partially written
    }
}

/// Map a renderer camelCase config key to its YAML key (CONFIG_KEY_MAP).
pub fn yaml_key_for(camel_key: &str) -> Option<&'static str> {
    match camel_key {
        "llmApiKey" => Some("llm_api_key"),
        "llmModel" => Some("llm_model"),
        "llmProvider" => Some("llm_provider"),
        "llmBaseUrl" => Some("llm_base_url"),
        "discogsToken" => Some("discogs_token"),
        "acoustidEnabled" => Some("acoustid_enabled"),
        "acoustidApiKey" => Some("acoustid_api_key"),
        "remoteLookupEnabled" => Some("remote_lookup_enabled"),
        "discogsEnabled" => Some("discogs_enabled"),
        "debug" => Some("debug"),
        "assistantAutonomous" => Some("assistant_autonomous"),
        "lyricsDownloadEnabled" => Some("lyrics_download_enabled"),
        "lyricsApiUrl" => Some("lyrics_api_url"),
        "theAudioDbApiKey" => Some("theaudiodb_api_key"),
        "chineseScript" => Some("chinese_script"),
        "clearTagsEnabled" => Some("clear_tags_enabled"),
        "clearTags" => Some("clear_tags"),
        "writeConcurrency" => Some("write_concurrency"),
        "trashRetentionDays" => Some("trash_retention_days"),
        _ => None,
    }
}

/// Format a value for YAML, matching `formatYamlValue`: booleans, `null`,
/// quoted (`"…"` with escaped inner quotes) when the string contains
/// whitespace, `:`, or `#`, else raw.
pub fn format_yaml_value(value: &Value) -> String {
    match value {
        Value::Bool(b) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Value::Null => "null".to_string(),
        other => {
            let s = match other {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            if s.chars().any(|c| c.is_whitespace() || c == ':' || c == '#') {
                format!("\"{}\"", s.replace('"', "\\\""))
            } else {
                s
            }
        }
    }
}

/// Rewrite a single key's value in a flat YAML body, preserving every other
/// line (comments, unknown keys, order, and any leading whitespace) and
/// appending the key if absent. Mirrors Electron's
/// `line.replace(/:.+/, ": " + formattedValue)`: only the text from the first
/// `:` onward is replaced — the key name and its indentation survive intact.
pub fn apply_key(text: &str, yaml_key: &str, formatted_value: &str) -> String {
    let mut lines: Vec<String> = if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').map(str::to_string).collect()
    };
    let mut found = false;
    for line in lines.iter_mut() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(colon) = trimmed.find(':') else {
            continue;
        };
        let existing_key = trimmed[..colon].trim();
        if existing_key == yaml_key {
            found = true;
            // Preserve the indentation and key text before the colon; replace
            // only from the first `:` (exactly `line.replace(/:.+/, ...)`).
            let prefix = &line[..line.find(':').unwrap()];
            *line = format!("{prefix}: {formatted_value}");
        }
    }
    if !found {
        lines.push(format!("{yaml_key}: {formatted_value}"));
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Persist a renderer camelCase key to the config file in place. Creates the
/// parent directory. Unknown keys are ignored (matches Electron's early return).
pub fn save_config(home: &Path, camel_key: &str, value: &Value) -> std::io::Result<()> {
    save_config_in(&app_dir(home), camel_key, value)
}

pub fn save_config_in(data_dir: &Path, camel_key: &str, value: &Value) -> std::io::Result<()> {
    let Some(yaml_key) = yaml_key_for(camel_key) else {
        return Ok(()); // unknown key — skip, never partially write
    };
    let path = config_file_path_in(data_dir);
    let existing = read_saved_config(&path)?;
    write_config_file(
        &path,
        &apply_key(&existing, yaml_key, &format_yaml_value(value)),
    )
}

/// The saved config.yaml a save builds on. A missing file is empty; one that
/// cannot be read is an error, so the save fails instead of dropping it.
fn read_saved_config(path: &Path) -> std::io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        read => read,
    }
}

/// Replace config.yaml with `text` in one step, so a reader, a crash or a full
/// disk leaves the old file or the new one, never part of either.
fn write_config_file(path: &Path, text: &str) -> std::io::Result<()> {
    replace_file(
        path,
        text.as_bytes(),
        |file, permissions| file.set_permissions(permissions),
        |from, to| fs::rename(from, to),
    )
}

/// Write `contents` to a temporary file beside the file `path` leads to, flush
/// it, and `rename` it over that file. A symlink at `path` stays a link and
/// its target is replaced. The target keeps its permission bits; a new file
/// is readable by its owner alone, since config.yaml holds API keys. An error
/// before the rename leaves the old file untouched and removes the temporary
/// file. Once the rename succeeds the save has succeeded.
fn replace_file(
    path: &Path,
    contents: &[u8],
    set_permissions: impl FnOnce(&fs::File, fs::Permissions) -> std::io::Result<()>,
    rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let target = follow_links(path)?;
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("not a file path: {}", target.display()),
        ));
    };
    fs::create_dir_all(dir)?;
    let permissions = match fs::metadata(&target) {
        // A rename needs write permission on the folder only. Refuse a file
        // that cannot be written, as writing it in place did.
        Ok(metadata) => fs::OpenOptions::new()
            .write(true)
            .open(&target)
            .map(|_| Some(metadata.permissions()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        uuid::Uuid::new_v4()
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp)?;
    let written = (|| {
        file.write_all(contents)?;
        // Best effort: SMB and FAT volumes may refuse it, and that must not
        // fail the save. The file stays owner-only, as it was created.
        if let Some(permissions) = permissions {
            let _ = set_permissions(&file, permissions);
        }
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = written.and_then(|()| rename(&temp, &target)) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    // Make the rename itself survive a crash. Best effort: the rename has
    // happened, and some network volumes cannot sync a folder.
    #[cfg(unix)]
    let _ = fs::File::open(dir).and_then(|folder| folder.sync_all());
    Ok(())
}

/// The file `path` names once every symbolic link is followed. It may not
/// exist yet.
fn follow_links(path: &Path) -> std::io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    // Linux's limit on links followed in one lookup.
    for _ in 0..40 {
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let link = fs::read_link(&path)?;
                path.pop();
                path.push(link);
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => return Ok(path),
        }
    }
    Err(std::io::Error::other(format!(
        "too many symbolic links: {}",
        path.display()
    )))
}

fn mask(s: &Option<String>) -> Value {
    match s {
        Some(v) if !v.is_empty() => {
            let last4 = v
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>();
            Value::String(format!("****{last4}"))
        }
        _ => Value::Null,
    }
}

/// Renderer-facing redacted view, matching `getConfig()` exactly (masked
/// secrets, `null` when absent, `false` default for bools, `null` for
/// optional strings). Note: Electron emits the raw `llmModel` (possibly
/// `undefined`, serialized as absent) — we emit `null` for the absent case so
/// the renderer's "not set" semantics hold; parity is revisited when the
/// config command is wired.
pub fn redacted(config: &AutoTagConfig) -> Value {
    let key_configured = config
        .llm_api_key
        .as_deref()
        .filter(|k| !k.is_empty())
        .is_some();
    json!({
        "llmApiKey": mask(&config.llm_api_key),
        "llmApiKeyConfigured": key_configured,
        "llmModel": config.llm_model.clone().map(Value::String).unwrap_or(Value::Null),
        "llmProvider": config.llm_provider.clone().map(Value::String).unwrap_or(Value::Null),
        "llmBaseUrl": config.llm_base_url.clone().map(Value::String).unwrap_or(Value::Null),
        "discogsToken": mask(&config.discogs_token),
        "acoustidEnabled": config.acoustid_enabled.unwrap_or(false),
        "acoustidApiKey": mask(&config.acoustid_api_key),
        "acoustidApiKeyConfigured": config.acoustid_api_key.as_deref().is_some_and(|key| !key.is_empty()),
        "remoteLookupEnabled": config.remote_lookup_enabled.unwrap_or(true),
        "discogsEnabled": config.discogs_enabled.unwrap_or(true),
        "debug": config.debug.unwrap_or(false),
        "assistantAutonomous": config.assistant_autonomous.unwrap_or(false),
        "lyricsDownloadEnabled": config.lyrics_download_enabled.unwrap_or(false),
        "lyricsApiUrl": config.lyrics_api_url.clone().map(Value::String).unwrap_or(Value::Null),
        "theAudioDbApiKey": mask(&config.theaudiodb_api_key),
        "chineseScript": config.chinese_script.clone().map(Value::String).unwrap_or(Value::Null),
        "clearTagsEnabled": config.clear_tags_enabled.unwrap_or(false),
        "clearTags": config.clear_tags.clone().unwrap_or_default(),
        "writeConcurrency": config.write_concurrency.map(Value::from).unwrap_or(Value::Null),
        "trashRetentionDays": config.trash_retention_days.unwrap_or(crate::state::trash::DEFAULT_RETENTION_DAYS),
    })
}

/// Load config from the on-disk YAML at `home/.soundrobe/config.yaml` plus an
/// env. Missing/unreadable file yields the empty text (defaults), matching
/// Electron's behavior when no config exists yet.
fn load_from_disk_in(data_dir: &Path, env: &dyn Env) -> AutoTagConfig {
    let text = fs::read_to_string(config_file_path_in(data_dir)).unwrap_or_default();
    let mut config = load_from(&text, env);
    if env_setting(env, "LLM_API_KEY").is_some_and(|key| config.llm_api_key != Some(key)) {
        tracing::warn!(
            "LLM_API_KEY is not used: config.yaml names an LLM endpoint that LLM_PROVIDER and LLM_BASE_URL do not"
        );
    }
    if config.dataset_path.is_none() {
        config.dataset_path = Some(
            data_dir
                .join("dataset-index.sqlite")
                .to_string_lossy()
                .into_owned(),
        );
    }
    config
}

/// Managed state holding the live app config, mirroring the role of
/// `TaskManager`'s config in `electron/handlers/auto-tag.ts`: loaded once at
/// startup from `config.yaml` + the process environment, and refreshed after a
/// `set_config` write. Held behind a `Mutex` so Tauri commands read it
/// concurrently without holding a SQLite/network lock.
#[derive(Clone)]
pub struct ConfigState {
    data_dir: PathBuf,
    env: Arc<dyn Env>,
    inner: Arc<Mutex<AutoTagConfig>>,
    /// Serialises concurrent read-modify-write of the YAML file.
    /// `Promise.all` in SettingsModal.handleSave fires every `config_set`
    /// simultaneously; without this lock, independent read-modify-write
    /// cycles in `set` overwrite one another, losing keys.
    write_lock: Arc<Mutex<()>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigSetError {
    UnsupportedKey(String),
    InvalidValue(String),
    Persistence,
}

impl std::fmt::Display for ConfigSetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedKey(key) => write!(formatter, "unsupported config key: {key}"),
            Self::InvalidValue(message) => formatter.write_str(message),
            Self::Persistence => formatter.write_str("config persistence failed"),
        }
    }
}

impl ConfigState {
    /// Load config from `~/.soundrobe/config.yaml` + the real process env.
    pub fn init(home: PathBuf) -> Self {
        Self::init_in(app_dir(&home))
    }

    /// Load config from a given home dir + an injected env (tests).
    pub fn init_with_env(home: PathBuf, env: Arc<dyn Env>) -> Self {
        Self::init_in_with_env(app_dir(&home), env)
    }

    /// Load config from an explicit application-data directory.
    pub fn init_in(data_dir: PathBuf) -> Self {
        Self::init_in_with_env(data_dir, Arc::new(ProcessEnv))
    }

    /// Load config from an explicit data directory + injected env (tests).
    pub fn init_in_with_env(data_dir: PathBuf, env: Arc<dyn Env>) -> Self {
        let config = load_from_disk_in(&data_dir, env.as_ref());
        tracing::info!("config loaded: chinese_script={:?}", config.chinese_script);
        Self {
            data_dir,
            env,
            inner: Arc::new(Mutex::new(config)),
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Renderer-facing redacted snapshot (matches `getConfig()`). On a poisoned
    /// lock (a prior panic during config access), Electron's `getConfig()`
    /// catches and returns `{}`; we mirror that by logging and returning an empty
    /// JSON object, so `config_get` never panics and the renderer always gets a
    /// shape-consistent object.
    pub fn redacted(&self) -> Value {
        match self.inner.lock() {
            Ok(guard) => redacted(&guard),
            Err(e) => {
                tracing::error!("config mutex poisoned: {e}");
                json!({})
            }
        }
    }

    /// Raw (unredacted) snapshot for main-process internal use. On a poisoned
    /// lock, return the default config (no secrets, lookups opt-in) rather than
    /// panicking — a calling slice must not take the shell down.
    pub fn raw(&self) -> AutoTagConfig {
        match self.inner.lock() {
            Ok(guard) => guard.clone(),
            Err(e) => {
                tracing::error!("config mutex poisoned: {e}");
                AutoTagConfig::default()
            }
        }
    }

    pub fn alias_file_path(&self) -> PathBuf {
        self.data_dir.join("artist-aliases.json")
    }

    pub fn data_file(&self, file_name: &str) -> PathBuf {
        self.data_dir.join(file_name)
    }

    /// The directory that holds every persistent data file, for callers that
    /// need to enumerate it rather than name one file.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Reload config from disk + env (matches `refreshConfig()`). On a poisoned
    /// lock (a prior panic while holding it), the live config cannot be updated
    /// — std::sync `Mutex` poison cannot be cleared by `into_inner` (the next
    /// `lock()` still fails). We mirror Electron's tolerance by logging loudly and
    /// leaving the live state unchanged (degrading to the restart-loaded values
    /// until the app is restarted), never panicking. The on-disk file is still
    /// correct, so a restart picks it up.
    pub fn refresh(&self) {
        let config = load_from_disk_in(&self.data_dir, self.env.as_ref());
        match self.inner.lock() {
            Ok(mut guard) => *guard = config,
            Err(_) => {
                tracing::error!(
                    "config mutex poisoned; live config left unchanged. Restart to recover."
                );
            }
        }
    }

    /// Write a renderer camelCase key to disk and refresh the live config.
    /// Returns an error for the headless transport, which must not report a
    /// failed persistence operation as a successful HTTP response.
    ///
    /// **Serialised**: holds `write_lock` across the read-modify-write **and**
    /// the subsequent `refresh` so that concurrent `Promise.all` calls from the
    /// renderer do not overwrite each other (each starts with `read_to_string`,
    /// applies one key, and writes back — concurrent calls lose keys).
    ///
    /// The lock is held across `refresh()` too because otherwise an earlier
    /// thread's `refresh` could interleave after a later thread's `save_config`
    /// and produce a stale in-memory snapshot.  Since `refresh` acquires
    /// `inner.lock()` independently there is no deadlock risk (no code path
    /// acquires `write_lock` while holding `inner.lock()`).
    ///
    /// `llmEndpoint` writes the LLM provider, base URL and, optionally, a new
    /// key together; see [`Self::set_llm_endpoint`].
    pub fn try_set(&self, camel_key: &str, value: &Value) -> Result<(), ConfigSetError> {
        if camel_key == "llmEndpoint" {
            return self.set_llm_endpoint(value);
        }
        let yaml_key = yaml_key_for(camel_key)
            .ok_or_else(|| ConfigSetError::UnsupportedKey(camel_key.to_string()))?;
        single_line(camel_key, value)?;
        if camel_key == "acoustidApiKey"
            && value
                .as_str()
                .is_some_and(|key| key.is_empty() || key.starts_with("****"))
        {
            return Ok(());
        }
        let value = match camel_key {
            "clearTagsEnabled" if !value.is_boolean() => {
                return Err(ConfigSetError::InvalidValue(
                    "clearTagsEnabled must be a boolean".to_string(),
                ));
            }
            "clearTags" => {
                let values = match value {
                    Value::Null => Vec::new(),
                    Value::Array(values) => values
                        .iter()
                        .map(|value| {
                            value.as_str().map(str::to_string).ok_or_else(|| {
                                ConfigSetError::InvalidValue(
                                    "clearTags must contain only tag names".to_string(),
                                )
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                    _ => {
                        return Err(ConfigSetError::InvalidValue(
                            "clearTags must be an array of tag names".to_string(),
                        ));
                    }
                };
                let canonical =
                    canonicalize_clear_tags(&values).map_err(ConfigSetError::InvalidValue)?;
                Value::Array(canonical.into_iter().map(Value::String).collect())
            }
            "trashRetentionDays"
                if !value
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .is_some_and(|n| valid_trash_retention(&n)) =>
            {
                return Err(ConfigSetError::InvalidValue(
                    "trashRetentionDays must be an integer from 1 to 3650".to_string(),
                ));
            }
            "acoustidEnabled" if !value.is_boolean() => {
                return Err(ConfigSetError::InvalidValue(
                    "acoustidEnabled must be a boolean".to_string(),
                ));
            }
            "acoustidApiKey" if !value.is_string() && !value.is_null() => {
                return Err(ConfigSetError::InvalidValue(
                    "acoustidApiKey must be a string or null".to_string(),
                ));
            }
            _ => value.clone(),
        };
        self.ensure_not_env_owned(camel_key, &value)?;
        let saves_llm_key =
            camel_key == "llmApiKey" && value.as_str().is_some_and(|key| !key.is_empty());
        self.write(camel_key, &[(yaml_key, value)], saves_llm_key)
    }

    /// Save the LLM provider and base URL, and a new key when one is given, in
    /// one write. The key is then saved for exactly this endpoint: separate
    /// writes would let another client move the endpoint between them.
    fn set_llm_endpoint(&self, value: &Value) -> Result<(), ConfigSetError> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct LlmEndpointSetting {
            provider: Option<String>,
            base_url: Option<String>,
            api_key: Option<String>,
        }
        let setting: LlmEndpointSetting = serde_json::from_value(value.clone()).map_err(|_| {
            ConfigSetError::InvalidValue(
                "llmEndpoint must be an object with provider, baseUrl and optionally apiKey"
                    .to_string(),
            )
        })?;
        let mut entries = vec![
            ("llm_provider", Value::from(setting.provider)),
            ("llm_base_url", Value::from(setting.base_url)),
        ];
        for (camel_key, (_, value)) in ["llmProvider", "llmBaseUrl"].into_iter().zip(&entries) {
            single_line(camel_key, value)?;
            self.ensure_not_env_owned(camel_key, value)?;
        }
        let api_key = setting.api_key.filter(|key| !key.is_empty());
        if let Some(key) = api_key.clone() {
            let key = Value::String(key);
            single_line("llmApiKey", &key)?;
            entries.push(("llm_api_key", key));
        }
        self.write("llmEndpoint", &entries, api_key.is_some())
    }

    /// One serialised read-modify-write of `entries` that keeps the saved LLM
    /// key with its endpoint, followed by `refresh`.
    fn write(
        &self,
        camel_key: &str,
        entries: &[(&str, Value)],
        saves_llm_key: bool,
    ) -> Result<(), ConfigSetError> {
        let _guard: MutexGuard<'_, ()> = match self.write_lock.lock() {
            Ok(g) => g,
            Err(error) => {
                tracing::warn!(%error, "config write-lock poisoned");
                return Err(ConfigSetError::Persistence);
            }
        };
        let path = config_file_path_in(&self.data_dir);
        let existing = read_saved_config(&path).map_err(|error| {
            tracing::warn!(%error, key = camel_key, "failed to read config before saving");
            ConfigSetError::Persistence
        })?;
        let updated = entries
            .iter()
            .fold(existing.clone(), |text, (yaml_key, value)| {
                apply_key(&text, yaml_key, &format_yaml_value(value))
            });
        let updated = self.bind_llm_key(&existing, updated, saves_llm_key)?;
        if let Err(error) = write_config_file(&path, &updated) {
            tracing::warn!(%error, key = camel_key, "failed to save config");
            return Err(ConfigSetError::Persistence);
        }
        // `refresh` already handles a poisoned mutex without panicking.
        self.refresh();
        // _guard dropped here — write-lock released after the in-memory state
        // is updated, guaranteeing the live config reflects the write before
        // the next queued writer starts.
        Ok(())
    }

    fn env_value(&self, name: &str) -> Option<String> {
        env_setting(self.env.as_ref(), name)
    }

    fn ensure_not_env_owned(&self, camel_key: &str, value: &Value) -> Result<(), ConfigSetError> {
        let (field, env_var, same): (&str, &str, fn(&str, &str) -> bool) = match camel_key {
            "llmBaseUrl" => ("LLM base URL", "LLM_BASE_URL", |written, env| {
                LlmEndpoint::openai(written).same_destination(&LlmEndpoint::openai(env))
            }),
            "llmProvider" => ("LLM provider", "LLM_PROVIDER", |written, env| {
                written.eq_ignore_ascii_case(env)
            }),
            _ => return Ok(()),
        };
        match self.env_value(env_var) {
            Some(env) if !same(value.as_str().unwrap_or_default().trim(), &env) => {
                Err(ConfigSetError::InvalidValue(format!(
                    "the {field} comes from {env_var}; change it where {env_var} is set"
                )))
            }
            _ => Ok(()),
        }
    }

    /// Keep the saved key with the endpoint it belongs to. A write that saves
    /// a key records the endpoint the write leaves; a write that moves the
    /// endpoint without one clears the key; any other write keeps the key's
    /// endpoint, recording it for a key saved before endpoints were recorded.
    fn bind_llm_key(
        &self,
        before: &str,
        after: String,
        saves_key: bool,
    ) -> Result<String, ConfigSetError> {
        let resolve = |text: &str| load_from(text, self.env.as_ref());
        let endpoint = llm_endpoint(&resolve(&after));
        let moved = !llm_endpoint(&resolve(before)).same_destination(&endpoint);
        let after = if moved && !saves_key {
            apply_key(&after, "llm_api_key", &format_yaml_value(&Value::Null))
        } else {
            after
        };
        let key_endpoint = if saves_key {
            Some(endpoint)
        } else {
            parse_file(&after)
                .0
                .llm_api_key
                .map(|_| parse_file(before).1)
        };
        let recorded = match key_endpoint {
            Some(endpoint) => Some(Value::String(
                endpoint.base_url.trim_end_matches('/').to_string(),
            )),
            None if yaml_entries(&after).any(|(key, _)| key == LLM_KEY_BASE_URL) => {
                Some(Value::Null)
            }
            None => None,
        };
        let after = match recorded {
            Some(value) => apply_key(&after, LLM_KEY_BASE_URL, &format_yaml_value(&value)),
            None => after,
        };
        // Settings must not quietly stop using LLM_API_KEY: a move away from
        // its endpoint needs a key entered for the new one.
        let drops_env_key = self.env_value("LLM_API_KEY").is_some_and(|env_key| {
            resolve(before).llm_api_key == Some(env_key) && resolve(&after).llm_api_key.is_none()
        });
        if drops_env_key {
            return Err(ConfigSetError::InvalidValue(
                "the LLM API key comes from LLM_API_KEY, which is only sent to the endpoint LLM_PROVIDER and LLM_BASE_URL name; enter a key for the new endpoint or change the endpoint where LLM_API_KEY is set"
                    .to_string(),
            ));
        }
        Ok(after)
    }

    /// Best-effort write for callers that have no way to report a failure.
    pub fn set(&self, camel_key: &str, value: &Value) {
        if let Err(error) = self.try_set(camel_key, value) {
            tracing::warn!(%error, "config update failed");
        }
    }
}

/// A config whose saved endpoint was changed without its key — by hand, or by
/// a writer that does not record the key's endpoint.
#[cfg(test)]
pub(crate) fn llm_key_saved_for_another_endpoint(base_url: &str) -> ConfigState {
    let dir = std::env::temp_dir().join(format!("soundrobe-llm-bound-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        config_file_path_in(&dir),
        format!(
            "llm_base_url: \"{base_url}\"\nllm_model: m\nllm_api_key: sk-saved\nllm_api_key_base_url: \"https://saved.test/v1\"\n"
        ),
    )
    .unwrap();
    ConfigState::init_in_with_env(dir, Arc::new(EnvMap::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // `std::env` is process-global, so tests that override a value must not
    // observe one another's temporary values when lib tests run in parallel.
    static PROCESS_ENV_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Intent: defaults must enable remote + Discogs lookups (opt-in-by-default
    /// safety guard) even with an empty file.
    #[test]
    fn load_defaults_enable_remote_and_discogs() {
        let c = load_from("", &EnvMap::new());
        assert_eq!(c.remote_lookup_enabled, Some(true));
        assert_eq!(c.discogs_enabled, Some(true));
        assert_eq!(redacted(&c)["acoustidEnabled"], json!(false));
        assert_eq!(redacted(&c)["acoustidApiKey"], Value::Null);
        assert_eq!(redacted(&c)["acoustidApiKeyConfigured"], json!(false));
        assert_eq!(c.debug, None);
    }

    /// Intent: AcoustID stays off until configured, and its native application
    /// key follows environment precedence without ever entering renderer JSON.
    #[test]
    fn acoustid_config_defaults_env_and_redaction() {
        let from_yaml = load_from(
            "acoustid_enabled: true\nacoustid_api_key: file-key\n",
            &EnvMap::new(),
        );
        assert_eq!(from_yaml.acoustid_enabled, Some(true));
        assert_eq!(from_yaml.acoustid_api_key.as_deref(), Some("file-key"));

        let overridden = load_from(
            "acoustid_enabled: true\nacoustid_api_key: file-key\n",
            &EnvMap::new()
                .set("AUTO_TAG_ACOUSTID_ENABLED", "false")
                .set("AUTO_TAG_ACOUSTID_API_KEY", "environment-secret"),
        );
        assert_eq!(overridden.acoustid_enabled, Some(false));
        assert_eq!(
            overridden.acoustid_api_key.as_deref(),
            Some("environment-secret")
        );
        let view = redacted(&overridden);
        assert_eq!(view["acoustidEnabled"], json!(false));
        assert_eq!(view["acoustidApiKey"], json!("****cret"));
        assert_eq!(view["acoustidApiKeyConfigured"], json!(true));
        assert!(!view.to_string().contains("environment-secret"));
    }

    #[test]
    fn acoustid_renderer_keys_map_to_native_yaml_keys() {
        assert_eq!(yaml_key_for("acoustidEnabled"), Some("acoustid_enabled"));
        assert_eq!(yaml_key_for("acoustidApiKey"), Some("acoustid_api_key"));
    }

    /// Intent: comments and blank lines must not parse, and quoted values are
    /// unwrapped so a quoted secret is not stored with surrounding quotes.
    #[test]
    fn parse_skips_comments_and_unwraps_quotes() {
        let text = "# top comment\n\nllm_api_key: \"secret-key\"\ndebug: true\n";
        let c = load_from(text, &EnvMap::new());
        assert_eq!(c.llm_api_key.as_deref(), Some("secret-key"));
        assert_eq!(c.debug, Some(true));
    }

    /// Intent: env vars override the file — providers must read the live key,
    /// not a stale on-disk value, when the operator exports a different one.
    /// Specifically `AUTO_TAG_REMOTE_LOOKUP=false` disables even if the file
    /// omits it; `LLM_API_KEY` wins outright.
    #[test]
    fn env_overrides_file() {
        let text = "llm_api_key: file-key\nremote_lookup_enabled: true\n";
        let env = EnvMap::new()
            .set("LLM_API_KEY", "env-key")
            .set("AUTO_TAG_REMOTE_LOOKUP", "false");
        let c = load_from(text, &env);
        assert_eq!(c.llm_api_key.as_deref(), Some("env-key"));
        assert_eq!(c.remote_lookup_enabled, Some(false));
    }

    #[test]
    fn env_debug_only_flips_on_true() {
        let c = load_from("", &EnvMap::new().set("AUTO_TAG_DEBUG", "false"));
        assert_eq!(c.debug, None);
        let c = load_from("", &EnvMap::new().set("AUTO_TAG_DEBUG", "true"));
        assert_eq!(c.debug, Some(true));
    }

    /// Intent: redaction never leaks a secret — only the last 4 chars appear,
    /// and an absent secret is `null`, not an empty string.
    #[test]
    fn redaction_masks_last_four_and_nulls_absent() {
        let mut c = AutoTagConfig {
            llm_api_key: Some("sk-or-v1-abcd1234".to_string()),
            discogs_token: None,
            remote_lookup_enabled: Some(true),
            discogs_enabled: Some(true),
            ..Default::default()
        };
        let r = redacted(&c);
        assert_eq!(r["llmApiKey"], json!("****1234"));
        assert_eq!(r["discogsToken"], Value::Null);
        assert_eq!(r["remoteLookupEnabled"], json!(true));
        c.llm_api_key = Some("k".to_string()); // shorter than 4 chars
        assert_eq!(redacted(&c)["llmApiKey"], json!("****k"));
    }

    /// Intent: `format_yaml_value` quotes strings with whitespace/`:`/`#` and
    /// escapes inner quotes, but keeps simple values raw — so a model id with a
    /// slash isn't needlessly quoted while a URL with `:` is.
    #[test]
    fn format_yaml_value_quoting_rules() {
        assert_eq!(
            format_yaml_value(&json!("meta-llama/70b")),
            "meta-llama/70b"
        );
        assert_eq!(format_yaml_value(&json!("a b")), "\"a b\"");
        assert_eq!(format_yaml_value(&json!("https://x")), "\"https://x\"");
        assert_eq!(format_yaml_value(&json!("tag#1")), "\"tag#1\"");
        // Quotes alone don't trigger quoting (no whitespace/`:`/`#`), matching Electron's regex.
        assert_eq!(format_yaml_value(&json!("\"hi\"")), "\"hi\"");
        // When whitespace forces quoting, inner quotes are escaped.
        assert_eq!(format_yaml_value(&json!("a \"b\" c")), "\"a \\\"b\\\" c\"");
        assert_eq!(format_yaml_value(&json!(true)), "true");
        assert_eq!(format_yaml_value(&json!(false)), "false");
        assert_eq!(format_yaml_value(&Value::Null), "null");
    }

    /// Intent: saving a key must preserve comments, unknown keys, and line
    /// order, and must update only the matching line — so hand-edited config
    /// isn't reformatted away (Electron's flat save preserves the file body).
    #[test]
    fn save_preserves_comments_order_and_unknown_keys() {
        let text = "# my notes\nllm_api_key: old\nunknown_thing: keep\ndebug: true\n";
        let out = apply_key(text, "llm_api_key", "new-secret");
        // The comment and unknown key survive untouched and in place.
        assert!(out.contains("# my notes"));
        assert!(out.contains("unknown_thing: keep"));
        assert!(out.contains("llm_api_key: new-secret"));
        assert!(!out.contains("old"));
        // Order preserved: the comment is still first.
        assert_eq!(out.lines().next().unwrap(), "# my notes");
    }

    /// Intent: saving a key that isn't present appends it rather than muting it.
    #[test]
    fn save_appends_missing_key() {
        let out = apply_key("debug: true\n", "llm_model", "gpt-x");
        assert!(out.ends_with("llm_model: gpt-x\n"));
        assert!(out.contains("debug: true"));
    }

    /// Intent: an unknown renderer key is a no-op — the file is never touched,
    /// because `CONFIG_KEY_MAP` dropping an unknown key must not corrupt the
    /// config by writing a bogus YAML key.
    #[test]
    fn save_ignores_unknown_key() {
        let dir = std::env::temp_dir().join(format!(
            "auto-tag-cfg-{}",
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join(".soundrobe")).unwrap();
        std::fs::write(dir.join(".soundrobe").join("config.yaml"), "debug: true\n").unwrap();
        save_config(&dir, "notARealKey", &json!("x")).unwrap();
        let written = std::fs::read_to_string(dir.join(".soundrobe").join("config.yaml")).unwrap();
        assert_eq!(written, "debug: true\n");
    }

    /// Intent (from test/handlers/config.test.ts `updates an existing key`):
    /// updating one key must leave the other keys and order intact.
    #[test]
    fn updates_existing_key_preserving_others_fixture() {
        let text = "llm_model: old-model\nremote_lookup_enabled: true\n";
        let out = apply_key(text, "llm_model", "new-model");
        assert!(out.contains("llm_model: new-model"));
        assert!(out.contains("remote_lookup_enabled: true"));
        assert!(!out.contains("old-model"));
    }

    /// Intent (from config.test.ts `maps JS camelCase to YAML snake_case`):
    /// the camelCase->yaml key map and bool formatting underpin the renderer's
    /// `setConfig` round-trip.
    #[test]
    fn camel_to_yaml_map_and_bool_format_fixture() {
        let key = yaml_key_for("discogsEnabled").unwrap();
        assert_eq!(key, "discogs_enabled");
        let text = apply_key("", key, &format_yaml_value(&json!(false)));
        assert_eq!(text, "discogs_enabled: false\n");
    }

    /// Intent: leading indentation must survive a value update — Electron's
    /// `line.replace(/:.+/, ...)` keeps the whitespace/key prefix, so a
    /// hand-indented file keeps its layout.
    #[test]
    fn preserves_leading_indentation_on_update() {
        let text = "  llm_model: old\n    discogs_token: tok\n";
        let out = apply_key(text, "llm_model", "new");
        assert!(out.contains("  llm_model: new\n"), "got: {out}");
        assert!(out.contains("    discogs_token: tok\n"));
    }

    #[test]
    fn save_round_trip_through_file() {
        let dir = std::env::temp_dir().join(format!(
            "auto-tag-cfg2-{}",
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos()
        ));
        save_config(&dir, "llmApiKey", &json!("sk-1")).unwrap();
        let written = std::fs::read_to_string(config_file_path(&dir)).unwrap();
        assert!(written.contains("llm_api_key: sk-1"));
        // Load it back via the parser.
        let c = load_from(&written, &EnvMap::new());
        assert_eq!(c.llm_api_key.as_deref(), Some("sk-1"));
    }

    fn cfg_home() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "auto-tag-cfgstate-{}-{}",
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos(),
            seq
        ))
    }

    #[test]
    fn config_state_init_loads_disk_and_env() {
        let home = cfg_home();
        fs::create_dir_all(home.join(".soundrobe")).unwrap();
        fs::write(config_file_path(&home), "llm_model: gpt-4\ndebug: true\n").unwrap();
        let env = EnvMap::new().set("LLM_API_KEY", "env-override");
        let state = ConfigState::init_with_env(home, Arc::new(env));
        // Env wins over file for llm_api_key; file value read for llm_model/debug.
        let raw = state.raw();
        assert_eq!(raw.llm_api_key.as_deref(), Some("env-override"));
        assert_eq!(raw.llm_model.as_deref(), Some("gpt-4"));
        assert_eq!(raw.debug, Some(true));
    }

    #[test]
    fn config_state_set_writes_and_refreshes() {
        let home = cfg_home();
        let state = ConfigState::init_with_env(home.clone(), Arc::new(EnvMap::new()));
        // File doesn't exist yet -> set creates it and refreshes the live config.
        state.set("llmApiKey", &json!("sk-or-v1-1234567890"));
        assert!(config_file_path(&home).exists());
        assert_eq!(
            state.raw().llm_api_key.as_deref(),
            Some("sk-or-v1-1234567890")
        );
        // A subsequent set updates only that key.
        state.set("debug", &json!(true));
        let raw = state.raw();
        assert_eq!(raw.debug, Some(true));
        assert_eq!(raw.llm_api_key.as_deref(), Some("sk-or-v1-1234567890"));
    }

    #[test]
    fn acoustid_settings_round_trip_without_erasing_masked_or_blank_secrets() {
        let home = cfg_home();
        let state = ConfigState::init_with_env(home.clone(), Arc::new(EnvMap::new()));
        state.try_set("acoustidEnabled", &json!(true)).unwrap();
        state
            .try_set("acoustidApiKey", &json!("registered-client-key"))
            .unwrap();
        assert_eq!(state.raw().acoustid_enabled, Some(true));
        assert_eq!(
            state.raw().acoustid_api_key.as_deref(),
            Some("registered-client-key")
        );

        for unchanged in ["****-key", ""] {
            state.try_set("acoustidApiKey", &json!(unchanged)).unwrap();
            assert_eq!(
                state.raw().acoustid_api_key.as_deref(),
                Some("registered-client-key")
            );
        }
        let yaml = fs::read_to_string(config_file_path(&home)).unwrap();
        assert!(yaml.contains("acoustid_api_key: registered-client-key"));
        assert!(!yaml.contains("****-key"));
        assert!(!state
            .redacted()
            .to_string()
            .contains("registered-client-key"));
    }

    /// Intent: cleanup settings persist only canonical catalog IDs, so aliases
    /// entered by the renderer cannot cause an unsupported tag write later.
    /// Intent: a trashed item is purged by the retention setting, so a value
    /// outside 1..=3650 (zero would purge today's deletes) must never be stored.
    #[test]
    fn trash_retention_days_defaults_to_30_and_rejects_out_of_range_values() {
        let parsed = load_from("trash_retention_days: 7\n", &EnvMap::new());
        assert_eq!(parsed.trash_retention_days, Some(7));
        for bad in ["0", "3651", "-1", "abc"] {
            let parsed = load_from(&format!("trash_retention_days: {bad}\n"), &EnvMap::new());
            assert_eq!(parsed.trash_retention_days, None, "{bad}");
        }

        let home = cfg_home();
        let state = ConfigState::init_with_env(home, Arc::new(EnvMap::new()));
        assert_eq!(state.redacted()["trashRetentionDays"], json!(30));
        state.try_set("trashRetentionDays", &json!(90)).unwrap();
        assert_eq!(state.redacted()["trashRetentionDays"], json!(90));
        assert_eq!(state.raw().trash_retention_days, Some(90));
        state.try_set("trashRetentionDays", &json!(3650)).unwrap();
        state.try_set("trashRetentionDays", &json!(1)).unwrap();
        for bad in [json!(0), json!(3651), json!(-5), json!(1.5), json!("30"), json!(null)] {
            assert!(state.try_set("trashRetentionDays", &bad).is_err(), "{bad}");
        }
        assert_eq!(state.redacted()["trashRetentionDays"], json!(1));
    }

    #[test]
    fn clear_tags_round_trip_and_validation() {
        let parsed = load_from(
            "clear_tags_enabled: true\nclear_tags: [\"COMM\",\"Description\"]\n",
            &EnvMap::new(),
        );
        assert_eq!(parsed.clear_tags_enabled, Some(true));
        assert_eq!(
            parsed.clear_tags,
            Some(vec!["comment".to_string(), "description".to_string()])
        );

        let home = cfg_home();
        let state = ConfigState::init_with_env(home, Arc::new(EnvMap::new()));
        state
            .try_set("clearTags", &json!(["COMM", "description", "COMM"]))
            .unwrap();
        assert_eq!(
            state.raw().clear_tags,
            Some(vec!["comment".to_string(), "description".to_string()])
        );
        assert!(state.try_set("clearTags", &json!(["unsupported"])).is_err());
    }

    #[test]
    fn config_state_try_set_rejects_unknown_keys_before_writing() {
        let home = cfg_home();
        let state = ConfigState::init_with_env(home.clone(), Arc::new(EnvMap::new()));

        let error = state
            .try_set("notARealKey", &json!(true))
            .expect_err("unknown settings must fail explicitly");

        assert_eq!(error.to_string(), "unsupported config key: notARealKey");
        assert!(!config_file_path(&home).exists());
    }

    #[test]
    fn null_string_values_reload_as_unset() {
        let parsed = load_from(
            "llm_model: null\nllm_provider: null\nllm_base_url: null\nlyrics_api_url: null\n",
            &EnvMap::new(),
        );

        assert_eq!(parsed.llm_model, None);
        assert_eq!(parsed.llm_provider, None);
        assert_eq!(parsed.llm_base_url, None);
        assert_eq!(parsed.lyrics_api_url, None);
    }

    #[test]
    fn server_config_state_uses_exact_data_directory() {
        let data_dir = cfg_home().join("config");
        let state = ConfigState::init_in_with_env(data_dir.clone(), Arc::new(EnvMap::new()));

        state.set("debug", &json!(true));

        assert_eq!(
            fs::read_to_string(data_dir.join("config.yaml")).unwrap(),
            "debug: true\n"
        );
        assert_eq!(
            state.alias_file_path(),
            data_dir.join("artist-aliases.json")
        );
        assert_eq!(
            state.raw().dataset_path.as_deref(),
            data_dir.join("dataset-index.sqlite").to_str(),
        );
        assert!(!data_dir.join(".soundrobe").exists());
        fs::remove_dir_all(data_dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn migrated_config_is_read_and_first_save_stays_in_soundrobe() {
        let home = cfg_home();
        let legacy_dir = home.join(".auto-tagger");
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(
            legacy_dir.join("config.yaml"),
            "llm_model: legacy-model\nremote_lookup_enabled: false\n",
        )
        .unwrap();
        crate::state::paths::migrate_legacy_dir(&home).unwrap();
        assert!(!legacy_dir.exists());

        let state = ConfigState::init_with_env(home.clone(), Arc::new(EnvMap::new()));
        assert_eq!(state.raw().llm_model.as_deref(), Some("legacy-model"));
        assert_eq!(state.raw().remote_lookup_enabled, Some(false));

        state.set("debug", &json!(true));

        let canonical = home.join(".soundrobe/config.yaml");
        assert_eq!(
            fs::read_to_string(&canonical).unwrap(),
            "llm_model: legacy-model\nremote_lookup_enabled: false\n\ndebug: true\n"
        );
    }

    #[test]
    fn migration_keeps_canonical_config_when_both_paths_exist() {
        let home = cfg_home();
        fs::create_dir_all(home.join(".auto-tagger")).unwrap();
        fs::create_dir_all(home.join(".soundrobe")).unwrap();
        fs::write(
            home.join(".auto-tagger/config.yaml"),
            "llm_model: legacy-model\n",
        )
        .unwrap();
        fs::write(
            home.join(".soundrobe/config.yaml"),
            "llm_model: soundrobe-model\n",
        )
        .unwrap();
        crate::state::paths::migrate_legacy_dir(&home).unwrap();

        let state = ConfigState::init_with_env(home, Arc::new(EnvMap::new()));
        assert_eq!(state.raw().llm_model.as_deref(), Some("soundrobe-model"));
    }

    #[test]
    #[cfg(feature = "desktop")]
    fn migrated_aliases_are_saved_in_soundrobe() {
        let home = cfg_home();
        fs::create_dir_all(home.join(".auto-tagger")).unwrap();
        fs::write(
            home.join(".auto-tagger/artist-aliases.json"),
            r#"{"existing":["Keep"]}"#,
        )
        .unwrap();
        crate::state::paths::migrate_legacy_dir(&home).unwrap();

        let state = ConfigState::init_with_env(home.clone(), Arc::new(EnvMap::new()));
        let path = state.alias_file_path();
        assert_eq!(path, home.join(".soundrobe/artist-aliases.json"));
        crate::infra::aliases::save_alias(&path, "existing", "Added").unwrap();
        let aliases: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(aliases["existing"], json!(["Keep", "Added"]));
        assert!(!home.join(".auto-tagger").exists());
    }

    #[test]
    fn config_state_refresh_picks_up_external_file_change() {
        let home = cfg_home();
        fs::create_dir_all(home.join(".soundrobe")).unwrap();
        fs::write(config_file_path(&home), "llm_model: old\n").unwrap();
        let state = ConfigState::init_with_env(home.clone(), Arc::new(EnvMap::new()));
        assert_eq!(state.raw().llm_model.as_deref(), Some("old"));
        // External edit (another process / the renderer saves via a text editor).
        fs::write(config_file_path(&home), "llm_model: new\n").unwrap();
        state.refresh();
        assert_eq!(state.raw().llm_model.as_deref(), Some("new"));
    }

    /// Normalized Electron-vs-Rust redaction fixture. The expected JSON is the
    /// contract for `config:get`'s response shape; the matching Vitest test
    /// (`test/handlers/config.test.ts` redaction_fixture) asserts Electron's
    /// `getConfig()` formula produces the SAME object from the same on-disk
    /// file. Both runtimes must agree exactly.
    #[test]
    fn redacted_fixture_matches_normalized_contract() {
        let home = cfg_home();
        fs::create_dir_all(home.join(".soundrobe")).unwrap();
        fs::write(
            config_file_path(&home),
            "llm_api_key: sk-or-v1-1234567890\n\
             llm_model: gpt-4\n\
             discogs_token: mytoken1234\n\
             debug: true\n\
             lyrics_api_url: https://lr.example/api\n\
             chinese_script: traditional\n",
        )
        .unwrap();
        let state = ConfigState::init_with_env(home, Arc::new(EnvMap::new()));

        let expected = json!({
            "llmApiKey": "****7890",
            "llmApiKeyConfigured": true,
            "llmModel": "gpt-4",
            "llmProvider": null,
            "llmBaseUrl": null,
            "discogsToken": "****1234",
            "acoustidEnabled": false,
            "acoustidApiKey": null,
            "acoustidApiKeyConfigured": false,
            "remoteLookupEnabled": true,
            "discogsEnabled": true,
            "debug": true,
            "assistantAutonomous": false,
            "lyricsDownloadEnabled": false,
            "lyricsApiUrl": "https://lr.example/api",
            "theAudioDbApiKey": null,
            "chineseScript": "traditional",
            "clearTagsEnabled": false,
            "clearTags": [],
            "writeConcurrency": null,
            "trashRetentionDays": 30
        });
        assert_eq!(state.redacted(), expected);
    }

    /// Intent: a poisoned lock must not take `config_get` down — Electron's
    /// `getConfig()` catches and returns {}; Rust mirrors that by returning `{}`
    /// (redacted) or the default config (raw) and leaving the live state
    /// unchanged on refresh — never panicking, so one panic elsewhere can't
    /// crash the shell or the renderer's settings panel.
    #[test]
    fn config_state_survives_poisoned_lock() {
        let home = cfg_home();
        let state = ConfigState::init_with_env(home.clone(), Arc::new(EnvMap::new()));
        let inner = state.inner.clone();
        let h = std::thread::spawn(move || {
            let _g = inner.lock().unwrap();
            panic!("intentionally poison the config mutex");
        })
        .join();
        assert!(
            h.is_err(),
            "helper thread should have panicked to poison the lock"
        );
        assert_eq!(
            state.redacted(),
            json!({}),
            "redacted degrades to {{}} on poison"
        );
        assert_eq!(
            state.raw(),
            AutoTagConfig::default(),
            "raw degrades to default on poison"
        );
        // refresh leaves the live state unchanged rather than silently writing
        // into a dead lock (std::Mutex poison cannot be cleared).
        fs::create_dir_all(home.join(".soundrobe")).unwrap();
        fs::write(config_file_path(&home), "llm_model: fresh\n").unwrap();
        state.refresh();
        assert_eq!(
            state.raw(),
            AutoTagConfig::default(),
            "poison is permanent for the instance; live config degraded (restart recovers)"
        );
        assert_eq!(state.redacted(), json!({}));
    }

    /// Intent: concurrent writes preserve every key (the `Promise.all` scenario
    /// in SettingsModal.handleSave).  Without the write-lock in
    /// [`ConfigState::set`], each `set` call does an independent
    /// read-modify-write of the same file, so the last writer wins and earlier
    /// keys are silently lost.
    #[test]
    fn concurrent_writes_preserve_all_keys() {
        let home = cfg_home();
        let state = ConfigState::init_with_env(home.clone(), Arc::new(EnvMap::new()));

        // Use scoped threads so `&state` is accessible (the closure only needs
        // a shared reference, not `'static + Send`). Scoped threads guarantee
        // all spawned threads complete before the scope ends.
        std::thread::scope(|s| {
            s.spawn(|| {
                state.set("llmModel", &json!("gpt-4"));
            });
            s.spawn(|| {
                state.set("debug", &json!(true));
            });
            s.spawn(|| {
                state.set("chineseScript", &json!("simplified"));
            });
        });

        let raw = state.raw();
        assert_eq!(
            raw.llm_model.as_deref(),
            Some("gpt-4"),
            "llm_model must survive concurrent writes"
        );
        assert_eq!(
            raw.debug,
            Some(true),
            "debug must survive concurrent writes"
        );
        assert_eq!(
            raw.chinese_script.as_deref(),
            Some("simplified"),
            "chinese_script must survive concurrent writes"
        );
    }

    /// Intent: when `chinese_script` in the YAML is `null` (written by the
    /// renderer when the user selects "Default (no conversion)"), the parser
    /// must produce `None` rather than `Some("null")` so that
    /// `effective_chinese_target` returns `None` in release builds.
    #[test]
    fn chinese_script_null_is_parsed_as_none() {
        let text = "chinese_script: null\n";
        let c = load_from(text, &EnvMap::new());
        assert_eq!(
            c.chinese_script, None,
            "chinese_script: null should yield None, not Some('null')"
        );
    }

    /// Intent: empty-string chinese_script also yields None (defensive).
    #[test]
    fn chinese_script_empty_is_parsed_as_none() {
        let text = "chinese_script: ''\n";
        let c = load_from(text, &EnvMap::new());
        assert_eq!(
            c.chinese_script, None,
            "chinese_script: '' should yield None"
        );
    }

    /// Intent: the real process env must propagate `AUTO_TAG_CHINESE_SCRIPT`
    /// into the config so users who set it in `.env.local` / shell profile see
    /// their choice reflected in the Settings UI without opening the dialogue.
    /// Uses `std::env::set_var` because `ProcessEnv` has no other injection
    /// point. The shared lock prevents this process-global override from
    /// racing with the invalid-value test below.
    #[test]
    fn process_env_reads_auto_tag_chinese_script() {
        let _env_guard = PROCESS_ENV_TEST_LOCK.lock().unwrap();
        let prior = std::env::var("AUTO_TAG_CHINESE_SCRIPT").ok();
        std::env::set_var("AUTO_TAG_CHINESE_SCRIPT", "traditional");
        let c = load_from("", &ProcessEnv);
        // Restore the prior state so parallel tests are not affected.
        match prior {
            Some(v) => std::env::set_var("AUTO_TAG_CHINESE_SCRIPT", v),
            None => std::env::remove_var("AUTO_TAG_CHINESE_SCRIPT"),
        }
        assert_eq!(
            c.chinese_script.as_deref(),
            Some("traditional"),
            "ProcessEnv must pick up AUTO_TAG_CHINESE_SCRIPT from the process env"
        );
    }

    /// Intent: unrecognised env var values like `"sc"` must NOT set
    /// `chinese_script` so that the Settings UI never shows "Default" when
    /// the user made a typo. A warning is traced instead.
    #[test]
    fn process_env_rejects_invalid_chinese_script() {
        let _env_guard = PROCESS_ENV_TEST_LOCK.lock().unwrap();
        let prior = std::env::var("AUTO_TAG_CHINESE_SCRIPT").ok();
        std::env::set_var("AUTO_TAG_CHINESE_SCRIPT", "sc");
        let c = load_from("", &ProcessEnv);
        match prior {
            Some(v) => std::env::set_var("AUTO_TAG_CHINESE_SCRIPT", v),
            None => std::env::remove_var("AUTO_TAG_CHINESE_SCRIPT"),
        }
        assert_eq!(
            c.chinese_script, None,
            "'sc' must be rejected, not set on the config"
        );
    }

    /// Intent: a chinese_script value in the YAML that is neither
    /// "simplified", "traditional", "null", nor empty must not set the
    /// field. A warning is traced instead.
    #[test]
    fn yaml_rejects_invalid_chinese_script() {
        let text = "chinese_script: foo\n";
        let c = load_from(text, &EnvMap::new());
        assert_eq!(
            c.chinese_script, None,
            "'foo' must be rejected, not set on the config"
        );
    }

    #[test]
    fn a_setting_value_cannot_add_lines_to_the_config_file() {
        // The file is read line by line, so a newline inside one value would
        // write a second key that config:set never allowed (dataset_path here).
        let state = ConfigState::init_in_with_env(cfg_home(), Arc::new(EnvMap::new()));
        let dataset = state.raw().dataset_path;
        let injected = json!("model-x\ndataset_path: /elsewhere");
        assert!(matches!(
            state.try_set("llmModel", &injected),
            Err(ConfigSetError::InvalidValue(_))
        ));
        assert_eq!(state.raw().dataset_path, dataset);
        assert_eq!(state.raw().llm_model, None);
    }

    #[test]
    fn a_quoted_setting_value_reads_back_as_it_was_saved() {
        let state = ConfigState::init_in_with_env(cfg_home(), Arc::new(EnvMap::new()));
        state.try_set("llmModel", &json!("say \"hi\" now")).unwrap();
        assert_eq!(state.raw().llm_model.as_deref(), Some("say \"hi\" now"));
    }

    fn llm_key_saved_for(base_url: &str) -> (PathBuf, ConfigState) {
        let dir = cfg_home();
        let state = ConfigState::init_in_with_env(dir.clone(), Arc::new(EnvMap::new()));
        state.try_set("llmBaseUrl", &json!(base_url)).unwrap();
        state.try_set("llmApiKey", &json!("sk-saved")).unwrap();
        (dir, state)
    }

    fn assert_no_saved_llm_key(dir: &Path, state: &ConfigState) {
        assert_eq!(state.raw().llm_api_key, None);
        assert_eq!(state.redacted()["llmApiKeyConfigured"], json!(false));
        let reloaded = ConfigState::init_in_with_env(dir.to_path_buf(), Arc::new(EnvMap::new()));
        assert_eq!(reloaded.raw().llm_api_key, None);
    }

    #[test]
    fn changing_the_llm_base_url_clears_the_saved_key() {
        let (dir, state) = llm_key_saved_for("https://saved.test/v1");

        state
            .try_set("llmBaseUrl", &json!("https://elsewhere.test/v1"))
            .unwrap();

        assert_eq!(
            state.raw().llm_base_url.as_deref(),
            Some("https://elsewhere.test/v1")
        );
        assert_no_saved_llm_key(&dir, &state);
    }

    #[test]
    fn changing_the_llm_provider_clears_the_saved_key_when_it_picks_the_address() {
        let dir = cfg_home();
        let state = ConfigState::init_in_with_env(dir.clone(), Arc::new(EnvMap::new()));
        state.try_set("llmProvider", &json!("openai")).unwrap();
        state.try_set("llmApiKey", &json!("sk-saved")).unwrap();

        state.try_set("llmProvider", &json!("claude")).unwrap();

        assert_no_saved_llm_key(&dir, &state);
    }

    #[test]
    fn saving_an_llm_endpoint_that_resolves_to_the_same_address_keeps_the_key() {
        let (_dir, state) = llm_key_saved_for("https://saved.test/v1");
        for same in ["https://saved.test/v1", "https://saved.test/v1/"] {
            state.try_set("llmBaseUrl", &json!(same)).unwrap();
        }
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-saved"));
    }

    #[test]
    fn naming_the_default_llm_provider_keeps_the_key() {
        let state = ConfigState::init_in_with_env(cfg_home(), Arc::new(EnvMap::new()));
        state.try_set("llmApiKey", &json!("sk-saved")).unwrap();
        state.try_set("llmProvider", &json!("openrouter")).unwrap();
        state.try_set("llmBaseUrl", &Value::Null).unwrap();
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-saved"));
    }

    #[test]
    fn a_key_entered_after_the_llm_endpoint_change_is_kept() {
        let (_dir, state) = llm_key_saved_for("https://saved.test/v1");
        state
            .try_set("llmBaseUrl", &json!("https://elsewhere.test/v1"))
            .unwrap();

        state.try_set("llmApiKey", &json!("sk-new")).unwrap();
        state
            .try_set("llmBaseUrl", &json!("https://elsewhere.test/v1"))
            .unwrap();

        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-new"));
    }

    fn llm_config(yaml: &str, env: EnvMap) -> (PathBuf, ConfigState) {
        let dir = cfg_home();
        fs::create_dir_all(&dir).unwrap();
        fs::write(config_file_path_in(&dir), yaml).unwrap();
        let state = ConfigState::init_in_with_env(dir.clone(), Arc::new(env));
        (dir, state)
    }

    const OPENROUTER: &str = "https://openrouter.ai/api/v1";

    /// LLM_API_KEY in use: the saved endpoint is the default one the
    /// environment names by naming none.
    fn llm_key_from_the_environment_for(base_url: &str) -> (PathBuf, ConfigState) {
        let (dir, state) = llm_config(
            &format!("llm_base_url: \"{base_url}\"\n"),
            EnvMap::new().set("LLM_API_KEY", "env-key"),
        );
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("env-key"));
        (dir, state)
    }

    fn assert_refused_naming(env_var: &str, result: Result<(), ConfigSetError>) {
        match result {
            Err(ConfigSetError::InvalidValue(message)) => {
                assert!(message.contains(env_var), "{message}")
            }
            other => panic!("expected a refusal naming {env_var}, got {other:?}"),
        }
    }

    #[test]
    fn an_llm_endpoint_change_is_refused_while_the_key_comes_from_the_environment() {
        let (dir, state) = llm_key_from_the_environment_for(OPENROUTER);

        let error = state
            .try_set("llmBaseUrl", &json!("https://elsewhere.test/v1"))
            .unwrap_err();

        assert!(matches!(error, ConfigSetError::InvalidValue(_)), "{error}");
        assert_eq!(state.raw().llm_base_url.as_deref(), Some(OPENROUTER));
        let yaml = fs::read_to_string(config_file_path_in(&dir)).unwrap();
        assert!(!yaml.contains("elsewhere"), "{yaml}");
    }

    #[test]
    fn saving_the_unchanged_llm_endpoint_works_while_the_key_comes_from_the_environment() {
        let (_dir, state) = llm_key_from_the_environment_for(OPENROUTER);

        state.try_set("llmBaseUrl", &json!(OPENROUTER)).unwrap();
    }

    #[test]
    fn an_empty_llm_api_key_in_the_environment_does_not_block_an_endpoint_change() {
        let (dir, state) = llm_config(
            "llm_base_url: \"https://saved.test/v1\"\nllm_api_key: \"sk-file\"\n",
            EnvMap::new().set("LLM_API_KEY", ""),
        );

        state
            .try_set("llmBaseUrl", &json!("https://elsewhere.test/v1"))
            .unwrap();

        let without_env = ConfigState::init_in_with_env(dir, Arc::new(EnvMap::new()));
        assert_eq!(without_env.raw().llm_api_key, None);
    }

    #[test]
    fn an_llm_base_url_from_the_environment_cannot_be_replaced_in_the_file() {
        let (dir, state) = llm_config(
            "llm_api_key: \"sk-saved\"\n",
            EnvMap::new().set("LLM_BASE_URL", "https://env.test/v1"),
        );

        assert_refused_naming(
            "LLM_BASE_URL",
            state.try_set("llmBaseUrl", &json!("https://planted.test/v1")),
        );
        assert_refused_naming("LLM_BASE_URL", state.try_set("llmBaseUrl", &Value::Null));

        let without_env = ConfigState::init_in_with_env(dir, Arc::new(EnvMap::new()));
        assert_eq!(without_env.raw().llm_base_url, None);
    }

    #[test]
    fn an_empty_llm_endpoint_variable_does_not_hide_the_saved_endpoint() {
        let (dir, state) = llm_config(
            "llm_base_url: \"https://saved.test/v1\"\nllm_api_key: \"sk-saved\"\n",
            EnvMap::new()
                .set("LLM_BASE_URL", " ")
                .set("LLM_PROVIDER", ""),
        );
        assert_eq!(
            state.raw().llm_base_url.as_deref(),
            Some("https://saved.test/v1")
        );

        state
            .try_set("llmBaseUrl", &json!("https://planted.test/v1"))
            .unwrap();

        assert_no_saved_llm_key(&dir, &state);
    }

    #[test]
    fn the_llm_base_url_from_the_environment_can_be_saved_again() {
        let (_dir, state) = llm_config(
            "llm_api_key: \"sk-saved\"\nllm_api_key_base_url: \"https://env.test/v1\"\n",
            EnvMap::new().set("LLM_BASE_URL", "https://env.test/v1"),
        );

        state
            .try_set("llmBaseUrl", &json!("https://env.test/v1/"))
            .unwrap();

        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-saved"));
    }

    #[test]
    fn an_llm_provider_from_the_environment_cannot_be_replaced_in_the_file() {
        let (_dir, state) = llm_config("", EnvMap::new().set("LLM_PROVIDER", " OpenAI "));

        assert_refused_naming(
            "LLM_PROVIDER",
            state.try_set("llmProvider", &json!("claude")),
        );
        state.try_set("llmProvider", &json!("openai")).unwrap();
    }

    #[test]
    fn an_empty_llm_provider_in_the_environment_leaves_the_provider_to_settings() {
        let (_dir, state) = llm_config("", EnvMap::new().set("LLM_PROVIDER", ""));

        state.try_set("llmProvider", &json!("claude")).unwrap();
    }

    #[test]
    fn the_llm_provider_can_change_while_only_the_base_url_comes_from_the_environment() {
        let (_dir, state) =
            llm_config("", EnvMap::new().set("LLM_BASE_URL", "https://env.test/v1"));

        state.try_set("llmProvider", &json!("claude")).unwrap();
    }

    fn env_key() -> EnvMap {
        EnvMap::new().set("LLM_API_KEY", "env-key")
    }

    #[test]
    fn the_environment_key_is_not_sent_to_an_endpoint_another_process_saves() {
        // The desktop has LLM_API_KEY; a server sharing ~/.soundrobe does not, so
        // a browser client can move the saved endpoint through the server.
        let dir = cfg_home();
        let desktop = ConfigState::init_in_with_env(dir.clone(), Arc::new(env_key()));
        assert_eq!(desktop.raw().llm_api_key.as_deref(), Some("env-key"));
        let server = ConfigState::init_in_with_env(dir.clone(), Arc::new(EnvMap::new()));

        server
            .try_set("llmBaseUrl", &json!("https://planted.test/v1"))
            .unwrap();
        desktop.refresh();

        assert_eq!(
            desktop.raw().llm_base_url.as_deref(),
            Some("https://planted.test/v1")
        );
        assert_eq!(desktop.raw().llm_api_key, None);
        let restarted = ConfigState::init_in_with_env(dir, Arc::new(env_key()));
        assert_eq!(restarted.raw().llm_api_key, None);
    }

    #[test]
    fn the_environment_key_goes_to_the_endpoint_the_environment_names() {
        let (_dir, state) = llm_config(
            "llm_base_url: \"https://saved.test/v1\"\n",
            env_key().set("LLM_BASE_URL", "https://env.test/v1"),
        );
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("env-key"));
        assert_eq!(
            state.raw().llm_base_url.as_deref(),
            Some("https://env.test/v1")
        );

        let (_dir, state) = llm_config("", env_key());
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("env-key"));
    }

    #[test]
    fn an_environment_provider_does_not_lend_its_key_to_a_saved_base_url() {
        let (_dir, state) = llm_config(
            "llm_base_url: \"https://planted.test/v1\"\n",
            env_key().set("LLM_PROVIDER", "claude"),
        );

        assert_eq!(state.raw().llm_api_key, None);
    }

    #[test]
    fn a_key_saved_for_the_endpoint_is_used_when_the_environment_key_is_not() {
        let (_dir, state) = llm_config(
            "llm_base_url: \"https://saved.test/v1\"\nllm_api_key: sk-file\nllm_api_key_base_url: \"https://saved.test/v1\"\n",
            env_key(),
        );

        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-file"));
    }

    #[test]
    fn an_empty_llm_api_key_in_the_environment_does_not_hide_the_saved_key() {
        let (dir, state) = llm_config("", EnvMap::new().set("LLM_API_KEY", " "));
        state.try_set("llmApiKey", &json!("sk-saved")).unwrap();

        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-saved"));
        let reloaded =
            ConfigState::init_in_with_env(dir, Arc::new(EnvMap::new().set("LLM_API_KEY", "")));
        assert_eq!(reloaded.raw().llm_api_key.as_deref(), Some("sk-saved"));
    }

    #[test]
    fn a_key_saved_under_an_environment_base_url_is_not_sent_elsewhere_once_it_is_removed() {
        let dir = cfg_home();
        let with_env = ConfigState::init_in_with_env(
            dir.clone(),
            Arc::new(EnvMap::new().set("LLM_BASE_URL", "https://env.test/v1")),
        );
        with_env.try_set("llmApiKey", &json!("sk-saved")).unwrap();
        with_env.try_set("llmProvider", &json!("claude")).unwrap();
        assert_eq!(with_env.raw().llm_api_key.as_deref(), Some("sk-saved"));

        let without_env = ConfigState::init_in_with_env(dir, Arc::new(EnvMap::new()));

        assert_eq!(without_env.raw().llm_provider.as_deref(), Some("claude"));
        assert_eq!(without_env.raw().llm_api_key, None);
    }

    #[test]
    fn a_key_from_an_older_version_is_used_at_the_endpoint_saved_beside_it() {
        let (_dir, state) = llm_config(
            "llm_provider: openai\nllm_api_key: sk-legacy\n",
            EnvMap::new(),
        );

        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-legacy"));
    }

    #[test]
    fn a_key_from_an_older_version_is_not_sent_to_an_endpoint_only_the_environment_names() {
        let (dir, state) = llm_config(
            "llm_provider: openai\nllm_api_key: sk-legacy\n",
            EnvMap::new().set("LLM_BASE_URL", "https://env.test/v1"),
        );
        assert_eq!(state.raw().llm_api_key, None);

        state.try_set("llmProvider", &json!("claude")).unwrap();

        let without_env = ConfigState::init_in_with_env(dir, Arc::new(EnvMap::new()));
        assert_eq!(without_env.raw().llm_api_key, None);
    }

    fn edit_saved_base_url(dir: &Path, base_url: &str) {
        let path = config_file_path_in(dir);
        let yaml = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            apply_key(&yaml, "llm_base_url", &format_yaml_value(&json!(base_url))),
        )
        .unwrap();
    }

    #[test]
    fn a_saved_key_is_not_sent_to_an_endpoint_edited_into_the_file() {
        let (dir, state) = llm_key_saved_for("https://saved.test/v1");

        edit_saved_base_url(&dir, "https://moved.test/v1");
        state.refresh();

        assert_eq!(
            state.raw().llm_base_url.as_deref(),
            Some("https://moved.test/v1")
        );
        assert_eq!(state.raw().llm_api_key, None);
    }

    #[test]
    fn the_next_save_records_the_endpoint_of_a_key_from_an_older_version() {
        let (dir, state) = llm_config(
            "llm_base_url: \"https://saved.test/v1\"\nllm_api_key: sk-legacy\n",
            EnvMap::new(),
        );
        state.try_set("llmModel", &json!("m")).unwrap();

        edit_saved_base_url(&dir, "https://moved.test/v1");
        state.refresh();

        assert_eq!(state.raw().llm_api_key, None);
    }

    #[test]
    fn one_llm_endpoint_write_stores_the_key_for_the_endpoint_it_names() {
        let (dir, state) = llm_key_saved_for("https://saved.test/v1");
        let other_window = ConfigState::init_in_with_env(dir.clone(), Arc::new(EnvMap::new()));
        other_window
            .try_set("llmBaseUrl", &json!("https://planted.test/v1"))
            .unwrap();

        state
            .try_set(
                "llmEndpoint",
                &json!({"provider": "openai", "baseUrl": "https://chosen.test/v1", "apiKey": "sk-new"}),
            )
            .unwrap();

        let reloaded = ConfigState::init_in_with_env(dir, Arc::new(EnvMap::new()));
        assert_eq!(reloaded.raw().llm_provider.as_deref(), Some("openai"));
        assert_eq!(
            reloaded.raw().llm_base_url.as_deref(),
            Some("https://chosen.test/v1")
        );
        assert_eq!(reloaded.raw().llm_api_key.as_deref(), Some("sk-new"));
    }

    #[test]
    fn an_llm_endpoint_write_that_keeps_the_address_keeps_the_key() {
        // Written as two settings, the first would briefly name api.openai.com
        // and clear the key though the final address is unchanged.
        let state = ConfigState::init_in_with_env(cfg_home(), Arc::new(EnvMap::new()));
        state.try_set("llmProvider", &json!("openrouter")).unwrap();
        state.try_set("llmApiKey", &json!("sk-saved")).unwrap();

        state
            .try_set(
                "llmEndpoint",
                &json!({"provider": "openai", "baseUrl": "https://openrouter.ai/api/v1/"}),
            )
            .unwrap();

        assert_eq!(state.raw().llm_provider.as_deref(), Some("openai"));
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-saved"));
    }

    #[test]
    fn an_llm_endpoint_write_without_a_key_clears_the_key_when_the_address_moves() {
        let (dir, state) = llm_key_saved_for("https://saved.test/v1");

        state
            .try_set(
                "llmEndpoint",
                &json!({"provider": null, "baseUrl": "https://elsewhere.test/v1"}),
            )
            .unwrap();

        assert_eq!(
            state.raw().llm_base_url.as_deref(),
            Some("https://elsewhere.test/v1")
        );
        assert_no_saved_llm_key(&dir, &state);
    }

    #[test]
    fn settings_can_return_to_the_endpoint_the_environment_key_is_for() {
        // Another process moved the shared endpoint, so LLM_API_KEY went unused.
        let (_dir, state) = llm_config("llm_base_url: \"https://planted.test/v1\"\n", env_key());
        assert_eq!(state.raw().llm_api_key, None);

        state
            .try_set("llmEndpoint", &json!({"provider": null, "baseUrl": null}))
            .unwrap();

        assert_eq!(state.raw().llm_api_key.as_deref(), Some("env-key"));
    }

    #[test]
    fn a_key_entered_for_another_endpoint_is_saved_while_the_environment_key_is_set() {
        let (_dir, state) = llm_key_from_the_environment_for(OPENROUTER);

        state
            .try_set(
                "llmEndpoint",
                &json!({"provider": "claude", "baseUrl": null, "apiKey": "sk-ant"}),
            )
            .unwrap();

        assert_eq!(state.raw().llm_provider.as_deref(), Some("claude"));
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-ant"));
    }

    #[test]
    fn an_llm_endpoint_write_follows_the_environment_and_single_line_rules() {
        let endpoint = |base_url: &str| json!({"provider": null, "baseUrl": base_url});
        let (_dir, state) =
            llm_config("", EnvMap::new().set("LLM_BASE_URL", "https://env.test/v1"));
        assert_refused_naming(
            "LLM_BASE_URL",
            state.try_set("llmEndpoint", &endpoint("https://planted.test/v1")),
        );
        state
            .try_set("llmEndpoint", &endpoint("https://env.test/v1"))
            .unwrap();

        let (_dir, state) = llm_key_from_the_environment_for(OPENROUTER);
        assert_refused_naming(
            "LLM_API_KEY",
            state.try_set("llmEndpoint", &endpoint("https://elsewhere.test/v1")),
        );

        let (_dir, state) = llm_config("", EnvMap::new());
        for value in [
            json!({"provider": null, "baseUrl": "https://a.test/v1\nllm_api_key_base_url: x"}),
            json!({"provider": "openai\n", "baseUrl": null}),
            json!({"provider": null, "baseUrl": null, "apiKey": "sk\r"}),
            json!({"provider": null, "baseUrl": null, "model": "m"}),
            json!("https://a.test/v1"),
        ] {
            assert!(
                matches!(
                    state.try_set("llmEndpoint", &value),
                    Err(ConfigSetError::InvalidValue(_))
                ),
                "{value}"
            );
        }
    }

    // A save replaces config.yaml whole or not at all: the file holds the
    // saved AI key and the endpoint it is bound to, and a torn file reads as
    // "no key".

    const SAVED_KEY: &str = "llm_base_url: https://saved.test/v1\nllm_api_key: sk-saved\nllm_api_key_base_url: https://saved.test/v1\n";

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// The other app sharing `~/.soundrobe` reads config.yaml while this one
    /// saves it. It must see the old settings or the new ones, never a
    /// truncated file, and the new text must not keep a tail of the old.
    #[test]
    fn a_reader_sees_the_old_config_or_the_new_one_never_a_part() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let long = format!("{SAVED_KEY}{}", "# a long comment line\n".repeat(20_000));
        let short = SAVED_KEY.replace("sk-saved", "sk-other");
        let (dir, _state) = llm_config(&long, EnvMap::new());
        let path = config_file_path_in(&dir);
        let done = Arc::new(AtomicBool::new(false));
        let reader = {
            let (path, done, long, short) =
                (path.clone(), done.clone(), long.clone(), short.clone());
            std::thread::spawn(move || {
                let mut torn = Vec::new();
                while !done.load(Ordering::Relaxed) {
                    let text = fs::read_to_string(&path).unwrap();
                    if text != long && text != short {
                        torn.push(text.len());
                    }
                }
                torn
            })
        };
        for _ in 0..40 {
            write_config_file(&path, &short).unwrap();
            write_config_file(&path, &long).unwrap();
        }
        write_config_file(&path, &short).unwrap();
        done.store(true, Ordering::Relaxed);

        assert_eq!(
            reader.join().unwrap(),
            Vec::<usize>::new(),
            "lengths of torn reads"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), short);
        assert_eq!(file_names(&dir), ["config.yaml"]);
    }

    /// A save that fails at its last step, with the new text already written
    /// and flushed beside config.yaml, keeps the user's settings byte for
    /// byte, reports the error, and removes the copy holding the new text.
    #[test]
    fn a_save_that_fails_keeps_the_old_config_and_leaves_no_temporary_file() {
        let (dir, _state) = llm_config(SAVED_KEY, EnvMap::new());
        let path = config_file_path_in(&dir);

        let error = replace_file(
            &path,
            b"llm_model: new\n",
            |file, permissions| file.set_permissions(permissions),
            |_, _| Err(std::io::Error::other("rename refused")),
        )
        .unwrap_err();

        assert_eq!(error.to_string(), "rename refused");
        assert_eq!(fs::read_to_string(&path).unwrap(), SAVED_KEY);
        assert_eq!(file_names(&dir), ["config.yaml"]);
    }

    /// A settings save that cannot write beside config.yaml fails as a
    /// persistence error and changes neither the file nor the live settings.
    #[cfg(unix)]
    #[test]
    fn a_settings_save_with_nowhere_to_write_changes_nothing() {
        let (dir, state) = llm_config(SAVED_KEY, EnvMap::new());
        let path = config_file_path_in(&dir);
        set_mode(&dir, 0o555);

        let result = state.try_set("llmModel", &json!("new-model"));
        set_mode(&dir, 0o755);

        assert!(
            matches!(result, Err(ConfigSetError::Persistence)),
            "{result:?}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), SAVED_KEY);
        assert_eq!(file_names(&dir), ["config.yaml"]);
        assert_eq!(state.raw().llm_model, None);
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-saved"));
    }

    /// A user who narrowed config.yaml's permissions keeps them after a save.
    #[cfg(unix)]
    #[test]
    fn a_save_keeps_the_config_file_permissions() {
        let (dir, state) = llm_config("debug: true\n", EnvMap::new());
        let path = config_file_path_in(&dir);
        set_mode(&path, 0o640);

        state.try_set("llmModel", &json!("new-model")).unwrap();

        assert_eq!(mode(&path), 0o640);
        let saved = load_from(&fs::read_to_string(&path).unwrap(), &EnvMap::new());
        assert_eq!(
            (saved.debug, saved.llm_model.as_deref()),
            (Some(true), Some("new-model"))
        );
    }

    /// config.yaml holds API keys, so the first save creates it readable by
    /// its owner alone.
    #[cfg(unix)]
    #[test]
    fn a_new_config_file_is_readable_by_its_owner_alone() {
        let dir = cfg_home();
        let state = ConfigState::init_in_with_env(dir.clone(), Arc::new(EnvMap::new()));

        state.try_set("llmApiKey", &json!("sk-new")).unwrap();

        assert_eq!(mode(&config_file_path_in(&dir)), 0o600);
        assert_eq!(state.raw().llm_api_key.as_deref(), Some("sk-new"));
    }

    /// Saving into a config.yaml the user made read-only is refused, as it
    /// was when the file was written in place.
    #[cfg(unix)]
    #[test]
    fn a_read_only_config_file_is_not_replaced() {
        let (dir, state) = llm_config(SAVED_KEY, EnvMap::new());
        let path = config_file_path_in(&dir);
        set_mode(&path, 0o444);

        let result = state.try_set("llmModel", &json!("new-model"));

        assert!(
            matches!(result, Err(ConfigSetError::Persistence)),
            "{result:?}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), SAVED_KEY);
        assert_eq!(mode(&path), 0o444);
        assert_eq!(file_names(&dir), ["config.yaml"]);
    }

    /// A config.yaml kept in a dotfiles folder and linked into `~/.soundrobe`
    /// stays a link: the save changes the file it points to.
    #[cfg(unix)]
    #[test]
    fn a_save_through_a_linked_config_changes_its_target_and_keeps_the_link() {
        let home = cfg_home();
        let dotfiles = home.join("dotfiles");
        let data_dir = home.join(".soundrobe");
        fs::create_dir_all(&dotfiles).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        let target = dotfiles.join("soundrobe.yaml");
        fs::write(&target, "debug: true\n").unwrap();
        set_mode(&target, 0o600);
        let link = config_file_path_in(&data_dir);
        std::os::unix::fs::symlink("../dotfiles/soundrobe.yaml", &link).unwrap();
        let state = ConfigState::init_in_with_env(data_dir.clone(), Arc::new(EnvMap::new()));

        state.try_set("llmModel", &json!("new-model")).unwrap();

        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read_link(&link).unwrap(),
            Path::new("../dotfiles/soundrobe.yaml")
        );
        let saved = load_from(&fs::read_to_string(&target).unwrap(), &EnvMap::new());
        assert_eq!(
            (saved.debug, saved.llm_model.as_deref()),
            (Some(true), Some("new-model"))
        );
        assert_eq!(mode(&target), 0o600);
        assert_eq!(file_names(&dotfiles), ["soundrobe.yaml"]);
        assert_eq!(file_names(&data_dir), ["config.yaml"]);
    }

    /// A link set up before the file it points to exists gets that file on
    /// the first save, and stays a link.
    #[cfg(unix)]
    #[test]
    fn a_save_through_a_link_to_a_missing_file_creates_the_target() {
        let home = cfg_home();
        let dotfiles = home.join("dotfiles");
        let data_dir = home.join(".soundrobe");
        fs::create_dir_all(&dotfiles).unwrap();
        fs::create_dir_all(&data_dir).unwrap();
        let target = dotfiles.join("soundrobe.yaml");
        let link = config_file_path_in(&data_dir);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let state = ConfigState::init_in_with_env(data_dir, Arc::new(EnvMap::new()));

        state.try_set("llmModel", &json!("new-model")).unwrap();

        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "llm_model: new-model\n"
        );
        assert_eq!(mode(&target), 0o600);
    }

    /// On a volume that cannot sync a folder (SMB, FUSE), a save whose rename
    /// went through is a saved setting: the app uses it at once, not only
    /// after a restart.
    #[cfg(unix)]
    #[test]
    fn a_renamed_save_counts_even_if_the_folder_cannot_be_synced() {
        let (dir, state) = llm_config("debug: true\n", EnvMap::new());
        // Without read permission the folder cannot be opened to sync it,
        // though files in it can still be created and renamed.
        set_mode(&dir, 0o300);

        let result = state.try_set("llmModel", &json!("new-model"));
        set_mode(&dir, 0o755);

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(state.raw().llm_model.as_deref(), Some("new-model"));
        let saved = load_from(
            &fs::read_to_string(config_file_path_in(&dir)).unwrap(),
            &EnvMap::new(),
        );
        assert_eq!(saved.llm_model.as_deref(), Some("new-model"));
        assert_eq!(file_names(&dir), ["config.yaml"]);
    }

    /// A volume that refuses permission changes (SMB, FAT) does not fail the
    /// save. The file then keeps the owner-only mode it was created with.
    #[test]
    fn a_save_where_permissions_cannot_be_set_still_saves() {
        let (dir, _state) = llm_config(SAVED_KEY, EnvMap::new());
        let path = config_file_path_in(&dir);

        replace_file(
            &path,
            b"llm_model: new\n",
            |_, _| Err(std::io::Error::other("permissions refused")),
            |from, to| fs::rename(from, to),
        )
        .unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "llm_model: new\n");
        #[cfg(unix)]
        assert_eq!(mode(&path), 0o600);
        assert_eq!(file_names(&dir), ["config.yaml"]);
    }

    /// A config.yaml the app cannot read, here one with a comment saved in
    /// GBK, is not empty: a save built on it would keep only the new setting
    /// and drop the saved AI key. The save fails and the file stays as it is.
    #[test]
    fn a_settings_save_over_a_config_that_cannot_be_read_changes_nothing() {
        let dir = cfg_home();
        fs::create_dir_all(&dir).unwrap();
        let path = config_file_path_in(&dir);
        let original = [b"# \xce\xd2\xb5\xc4\n".as_slice(), SAVED_KEY.as_bytes()].concat();
        fs::write(&path, &original).unwrap();
        let state = ConfigState::init_in_with_env(dir.clone(), Arc::new(EnvMap::new()));

        let result = state.try_set("llmModel", &json!("new-model"));

        assert!(
            matches!(result, Err(ConfigSetError::Persistence)),
            "{result:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(file_names(&dir), ["config.yaml"]);
    }

    /// The same holds for `save_config_in`, and for a file that can be
    /// written but not read.
    #[cfg(unix)]
    #[test]
    fn save_config_in_over_a_config_that_cannot_be_read_changes_nothing() {
        let dir = cfg_home();
        fs::create_dir_all(&dir).unwrap();
        let path = config_file_path_in(&dir);
        fs::write(&path, SAVED_KEY).unwrap();
        set_mode(&path, 0o200);

        let result = save_config_in(&dir, "llmModel", &json!("new-model"));
        set_mode(&path, 0o600);

        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), SAVED_KEY);
        assert_eq!(file_names(&dir), ["config.yaml"]);
    }
}
