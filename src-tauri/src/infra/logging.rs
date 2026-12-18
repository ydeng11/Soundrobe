//! Debug-mode state, JSONL persistence, and renderer event forwarding.

use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use tracing_subscriber::fmt::MakeWriter;

use crate::state::events::{emit_event, EventSink};
use crate::state::paths::app_dir;

#[derive(Clone)]
pub(crate) struct GeneralLogWriter {
    file: Arc<Mutex<File>>,
}

pub(crate) struct GeneralLogHandle {
    file: Arc<Mutex<File>>,
}

impl GeneralLogHandle {
    fn lock(&self) -> io::Result<MutexGuard<'_, File>> {
        self.file
            .lock()
            .map_err(|_| io::Error::other("general log mutex poisoned"))
    }
}

impl Write for GeneralLogHandle {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.lock()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.lock()?.flush()
    }
}

impl<'a> MakeWriter<'a> for GeneralLogWriter {
    type Writer = GeneralLogHandle;

    fn make_writer(&'a self) -> Self::Writer {
        GeneralLogHandle {
            file: Arc::clone(&self.file),
        }
    }
}

#[cfg(test)]
pub(crate) fn general_log_writer(
    home: &std::path::Path,
) -> io::Result<(PathBuf, GeneralLogWriter)> {
    general_log_writer_in(&app_dir(home))
}

/// The application log in `data_dir`, which both runtimes append to.
pub fn general_log_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("soundrobe.log")
}

/// The name the application log had before the app was renamed. Its history is
/// carried over to the new name once, the first time the new log is opened.
const LEGACY_GENERAL_LOG: &str = "auto-tagger.log";

pub(crate) fn general_log_writer_in(
    data_dir: &std::path::Path,
) -> io::Result<(PathBuf, GeneralLogWriter)> {
    fs::create_dir_all(data_dir)?;
    let path = general_log_path(data_dir);
    let legacy = data_dir.join(LEGACY_GENERAL_LOG);
    if !path.exists() && legacy.is_file() {
        fs::rename(&legacy, &path)?;
    }
    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    Ok((
        path,
        GeneralLogWriter {
            file: Arc::new(Mutex::new(file)),
        },
    ))
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub timestamp: String,
    pub tag: String,
    pub level: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Debug)]
struct DebugInner {
    enabled: bool,
    log_file: Option<PathBuf>,
    truncated: HashSet<PathBuf>,
}

#[derive(Debug)]
pub struct DebugState {
    log_dir: PathBuf,
    inner: Mutex<DebugInner>,
    forwarded: AtomicU64,
}

impl DebugState {
    pub fn new(home: PathBuf, enabled: bool) -> Self {
        Self::new_in(app_dir(&home), enabled)
    }

    pub fn new_in(data_dir: PathBuf, enabled: bool) -> Self {
        let state = Self {
            log_dir: data_dir,
            inner: Mutex::new(DebugInner {
                enabled: false,
                log_file: None,
                truncated: HashSet::new(),
            }),
            forwarded: AtomicU64::new(0),
        };
        state.set_enabled(enabled);
        state
    }

    pub fn set_enabled(&self, enabled: bool) {
        let Ok(mut inner) = self.inner.lock() else {
            tracing::error!("debug state mutex poisoned");
            return;
        };
        inner.enabled = enabled;
        if !enabled {
            return;
        }
        let _ = fs::create_dir_all(&self.log_dir);
        let date = OffsetDateTime::now_utc().date().to_string();
        let path = self.log_dir.join(format!("auto-tag-debug-{date}.log"));
        if inner.truncated.insert(path.clone()) {
            let _ = fs::write(&path, []);
        }
        inner.log_file = Some(path);
    }

    pub fn enabled(&self) -> bool {
        self.inner
            .lock()
            .map(|inner| inner.enabled)
            .unwrap_or(false)
    }

    pub fn forwarded_count(&self) -> u64 {
        self.forwarded.load(Ordering::Acquire)
    }

    pub fn log_file(&self) -> Option<PathBuf> {
        self.inner
            .lock()
            .ok()
            .and_then(|inner| inner.log_file.clone())
    }

    pub fn emit<S: EventSink>(
        &self,
        sink: &S,
        level: &str,
        tag: &str,
        message: impl Into<String>,
        data: Option<Value>,
    ) {
        let (enabled, log_file) = self
            .inner
            .lock()
            .map(|inner| (inner.enabled, inner.log_file.clone()))
            .unwrap_or((false, None));
        if !enabled {
            return;
        }
        let entry = LogEntry {
            timestamp: OffsetDateTime::now_utc()
                .format(&Rfc3339)
                .unwrap_or_else(|_| OffsetDateTime::now_utc().unix_timestamp().to_string()),
            tag: tag.to_string(),
            level: level.to_string(),
            message: message.into(),
            data,
        };
        if let Some(path) = log_file {
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                if let Ok(line) = serde_json::to_string(&entry) {
                    let _ = writeln!(file, "{line}");
                }
            }
        }
        self.forwarded.fetch_add(1, Ordering::AcqRel);
        emit_event(sink, "debug:log", &entry);
    }
}

/// Initialise structured logging to stderr while appending the same records to
/// `soundrobe.log` in `data_dir`.
///
/// Shared by both runtimes: the desktop app and the self-hosted server. The
/// server needs it so its Monitoring view can show the service's own log
/// instead of an always-empty file, and so an operator has one place to read
/// what the running process did. `SOUNDROBE_LOG` controls the filter without
/// changing the persisted path.
pub fn init_tracing(data_dir: Option<&std::path::Path>) {
    use tracing_subscriber::fmt::writer::MakeWriterExt;

    let filter = tracing_subscriber::EnvFilter::try_from_env("SOUNDROBE_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("soundrobe=debug,info"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(false);
    if let Some((_, writer)) = data_dir.and_then(|directory| general_log_writer_in(directory).ok())
    {
        let _ = builder.with_writer(writer.and(std::io::stderr)).try_init();
    } else {
        let _ = builder.with_writer(std::io::stderr).try_init();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn home() -> PathBuf {
        std::env::temp_dir().join(format!(
            "soundrobe-debug-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn enable_creates_daily_file_and_toggle_does_not_retruncate() {
        let home = home();
        let state = DebugState::new(home.clone(), false);
        assert!(!state.enabled());
        assert_eq!(state.log_file(), None);
        state.set_enabled(true);
        assert!(state.enabled());
        let path = state.log_file().unwrap();
        assert!(path.starts_with(home.join(".soundrobe")));
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("auto-tag-debug-"));
        fs::write(&path, b"keep diagnostics\n").unwrap();
        state.set_enabled(false);
        assert!(!state.enabled());
        state.set_enabled(true);
        assert_eq!(fs::read(&path).unwrap(), b"keep diagnostics\n");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn initially_enabled_state_prepares_log_file() {
        let home = home();
        let state = DebugState::new(home.clone(), true);
        assert!(state.enabled());
        assert!(state.log_file().unwrap().exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn server_debug_logs_use_exact_data_directory() {
        let root = home();
        let data_dir = root.join("config");
        let state = DebugState::new_in(data_dir.clone(), true);

        assert!(state.log_file().unwrap().starts_with(&data_dir));
        assert!(!data_dir.join(".soundrobe").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn general_log_writer_appends_in_place_without_truncating() {
        let home = home();
        let directory = home.join(".soundrobe");
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("soundrobe.log");
        fs::write(&path, b"previous session\n").unwrap();

        let (actual_path, writer) = general_log_writer(&home).unwrap();
        let mut handle = writer.make_writer();
        handle.write_all(b"current session\n").unwrap();
        handle.flush().unwrap();

        assert_eq!(actual_path, path);
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "previous session\ncurrent session\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn server_general_log_uses_exact_data_directory() {
        let root = home();
        let data_dir = root.join("config");

        let (path, _) = general_log_writer_in(&data_dir).unwrap();

        assert_eq!(path, data_dir.join("soundrobe.log"));
        assert!(!data_dir.join(".soundrobe").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn general_log_carries_the_auto_tagger_log_history_over_to_its_new_name() {
        // Monitoring shows this log, so renaming it must not lose what the
        // service already wrote under the old name.
        let root = home();
        let data_dir = root.join("config");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("auto-tagger.log"), b"before the rename\n").unwrap();

        let (path, writer) = general_log_writer_in(&data_dir).unwrap();
        let mut handle = writer.make_writer();
        handle.write_all(b"after the rename\n").unwrap();
        handle.flush().unwrap();

        assert_eq!(path, data_dir.join("soundrobe.log"));
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "before the rename\nafter the rename\n"
        );
        assert!(!data_dir.join("auto-tagger.log").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
