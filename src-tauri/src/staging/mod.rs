//! Staging area: prepares raw downloads (archives, SACD ISOs, single-file album
//! images, duplicate editions) into clean releases that can be imported into
//! the library. See `.planning/design/staging-area.md`.
//!
//! The planner (`sheet`, `plan`) is pure. The executors (`extract`, `split`,
//! `sacd`, `pipeline`, `import`) are synchronous, shell out to external tools
//! and are idempotent: each writes to a temporary name and renames, so a rerun
//! after a crash at any point converges.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub mod audio_check;
pub mod audio_match;
pub mod copies;
pub mod duplicates;
pub mod extract;
pub mod import;
pub mod pipeline;
pub mod plan;
pub mod sacd;
pub mod sheet;
pub mod split;
#[cfg(all(test, unix))]
pub(crate) mod test_support;

#[derive(Debug, thiserror::Error)]
pub enum StagingError {
    #[error("{op} {path}: {source}", path = path.display())]
    Io {
        op: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{tool} not found ({hint})")]
    ToolMissing { tool: String, hint: String },
    #[error("{tool} failed ({status}): {stderr}")]
    ToolFailed {
        tool: String,
        status: String,
        stderr: String,
    },
    #[error("destination already exists: {}", .0.display())]
    DestinationExists(PathBuf),
    #[error("unsafe path in archive: {0}")]
    UnsafeArchivePath(String),
    #[error("archive error: {0}")]
    Archive(String),
    #[error("{0} is password protected and no password given opens it")]
    PasswordRequired(String),
    #[error("track list error: {0}")]
    Sheet(String),
    #[error("{0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, StagingError>;

pub(crate) fn io_err(op: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> StagingError {
    let path = path.to_path_buf();
    move |source| StagingError::Io { op, path, source }
}

/// Archive passwords to try, in order. Never printed: `Debug` hides them and
/// no error carries them.
#[derive(Clone, Default)]
pub struct Passwords(Vec<String>);

impl Passwords {
    /// Blank entries are dropped (the empty password is always tried first)
    /// and repeats are tried once.
    pub fn new(list: Vec<String>) -> Self {
        let mut kept: Vec<String> = Vec::new();
        for password in list {
            if !password.is_empty() && !kept.contains(&password) {
                kept.push(password);
            }
        }
        Self(kept)
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

impl std::fmt::Debug for Passwords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Passwords(<{} hidden>)", self.0.len())
    }
}

/// Paths of the external programs the executors shell out to.
#[derive(Debug, Clone)]
pub struct Tools {
    pub passwords: Passwords,
    pub ffmpeg: PathBuf,
    /// Decodes FLACs to check them. A bare `flac` when none is found, so a
    /// missing binary surfaces as [`StagingError::ToolMissing`] when it runs.
    pub flac: PathBuf,
    /// Fingerprints audio to tell the same performance in another rip or
    /// format. Without it nothing is flagged as a duplicate by fingerprint.
    pub fpcalc: PathBuf,
    pub seven_zip: Option<PathBuf>,
    pub unar: Option<PathBuf>,
    /// Lists an archive without extracting it; ships beside `unar`.
    pub lsar: Option<PathBuf>,
    pub sacd_extract: Option<PathBuf>,
}

impl Tools {
    /// Resolves tools from the process environment and `PATH`.
    /// `SOUNDROBE_7Z_PATH`, `SOUNDROBE_UNAR_PATH`, `SOUNDROBE_LSAR_PATH`,
    /// `SOUNDROBE_FLAC_PATH` and `SOUNDROBE_SACD_EXTRACT_PATH` override the lookup; ffmpeg follows
    /// the shared `ffmpeg_executable()` rule.
    pub fn from_env() -> Self {
        Self::from_lookup(
            |key| std::env::var_os(key).map(PathBuf::from),
            std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
        )
    }

    /// Environment-free resolver: `env` answers override variables and `path`
    /// lists the directories searched when an override is unset.
    pub fn from_lookup(env: impl Fn(&str) -> Option<PathBuf>, path: Vec<PathBuf>) -> Self {
        let resolve = |var: &str, names: &[&str]| {
            env(var).or_else(|| {
                names
                    .iter()
                    .flat_map(|name| path.iter().map(move |dir| dir.join(name)))
                    .find(|candidate| candidate.is_file())
            })
        };
        let unar = resolve("SOUNDROBE_UNAR_PATH", &["unar"]);
        let lsar = resolve("SOUNDROBE_LSAR_PATH", &["lsar"]).or_else(|| {
            unar.as_ref()
                .map(|unar| unar.with_file_name("lsar"))
                .filter(|sibling| sibling.is_file())
        });
        Self {
            passwords: Passwords::default(),
            ffmpeg: crate::infra::acoustid::ffmpeg_executable(),
            flac: resolve("SOUNDROBE_FLAC_PATH", &["flac"])
                .unwrap_or_else(|| PathBuf::from("flac")),
            fpcalc: crate::infra::acoustid::fpcalc_executable(),
            seven_zip: resolve("SOUNDROBE_7Z_PATH", &["7z", "7zz", "7za"]),
            unar,
            lsar,
            sacd_extract: resolve("SOUNDROBE_SACD_EXTRACT_PATH", &["sacd_extract"]),
        }
    }
}

fn tail(text: &str, max_chars: usize) -> String {
    let skip = text.chars().count().saturating_sub(max_chars);
    text.chars().skip(skip).collect()
}

/// Runs `program`, mapping a missing binary to [`StagingError::ToolMissing`]
/// and a non-zero exit to [`StagingError::ToolFailed`].
pub(crate) fn run_tool(name: &str, program: &Path, args: &[&std::ffi::OsStr]) -> Result<Output> {
    let output = Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StagingError::ToolMissing {
                    tool: name.to_string(),
                    hint: format!("looked for {}", program.display()),
                }
            } else {
                StagingError::Io {
                    op: "run",
                    path: program.to_path_buf(),
                    source: error,
                }
            }
        })?;
    if !output.status.success() {
        // Some tools (7z, unar) report the reason on stdout, so keep both.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut message = tail(&stderr, 1500);
        if !stdout.trim().is_empty() {
            message.push('\n');
            message.push_str(&tail(stdout.trim_end(), 500));
        }
        return Err(StagingError::ToolFailed {
            tool: name.to_string(),
            status: output.status.to_string(),
            stderr: message,
        });
    }
    Ok(output)
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(from).map_err(io_err("stat", from))?;
    if meta.file_type().is_symlink() {
        return Err(StagingError::Unsupported(format!(
            "symbolic link {} cannot be copied across filesystems",
            from.display()
        )));
    }
    if meta.is_dir() {
        std::fs::create_dir_all(to).map_err(io_err("create", to))?;
        for entry in std::fs::read_dir(from).map_err(io_err("read", from))? {
            let entry = entry.map_err(io_err("read", from))?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        std::fs::copy(from, to).map_err(io_err("copy", from))?;
    }
    Ok(())
}

/// Copy to a hidden sibling, rename into place, then remove the source: the
/// cross-device fallback of [`move_path`]. A crash leaves the source intact.
pub(crate) fn move_by_copy(from: &Path, to: &Path) -> Result<()> {
    let name = to.file_name().and_then(|n| n.to_str()).unwrap_or("item");
    let temp = to.with_file_name(format!(".{name}.moving"));
    let _ = if temp.is_dir() {
        std::fs::remove_dir_all(&temp)
    } else {
        std::fs::remove_file(&temp)
    };
    copy_tree(from, &temp)?;
    std::fs::rename(&temp, to).map_err(io_err("rename", &temp))?;
    let removed = if from.is_dir() {
        std::fs::remove_dir_all(from)
    } else {
        std::fs::remove_file(from)
    };
    removed.map_err(io_err("remove", from))
}

/// Moves a file or directory, creating the destination's parent. Falls back to
/// copy-then-remove when the two paths sit on different filesystems.
pub(crate) fn move_path(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(io_err("create", parent))?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => move_by_copy(from, to),
        Err(error) => Err(StagingError::Io {
            op: "move",
            path: from.to_path_buf(),
            source: error,
        }),
    }
}

/// Makes `name` safe as one path component on every platform the library may
/// live on.
pub fn sanitize_component(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed: String = cleaned
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .chars()
        .take(120)
        .collect();
    let trimmed = trimmed.trim_end().to_string();
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed
    }
}

pub(crate) fn extension_lower(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

/// Lossless audio containers ffmpeg decodes (album images and tracks).
pub(crate) const LOSSLESS_EXTENSIONS: &[&str] = &["flac", "ape", "wav", "wv", "aiff", "aif"];
const LOSSY_EXTENSIONS: &[&str] = &["mp3", "m4a", "aac", "ogg", "opus", "wma", "mpc"];
pub(crate) const IMAGE_EXTENSIONS: &[&str] =
    &["jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff"];

pub(crate) fn is_lossless_audio(path: &Path) -> bool {
    LOSSLESS_EXTENSIONS.contains(&extension_lower(path).as_str())
}

pub(crate) fn is_audio(path: &Path) -> bool {
    let ext = extension_lower(path);
    LOSSLESS_EXTENSIONS.contains(&ext.as_str())
        || LOSSY_EXTENSIONS.contains(&ext.as_str())
        || ext == "dsf"
        || ext == "dff"
}

pub(crate) fn is_image(path: &Path) -> bool {
    IMAGE_EXTENSIONS.contains(&extension_lower(path).as_str())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_separators_and_edge_dots_so_names_stay_one_component() {
        assert_eq!(sanitize_component("AC/DC: Live?"), "AC_DC_ Live_");
        assert_eq!(sanitize_component("  ..hidden.. "), "hidden");
        assert_eq!(sanitize_component("///"), "___");
        assert_eq!(sanitize_component(" . "), "untitled");
    }

    #[test]
    fn tools_lookup_prefers_override_over_path() {
        let tools = Tools::from_lookup(
            |key| (key == "SOUNDROBE_7Z_PATH").then(|| PathBuf::from("/x/fake7z")),
            vec![],
        );
        assert_eq!(tools.seven_zip, Some(PathBuf::from("/x/fake7z")));
        assert_eq!(tools.unar, None);
    }

    #[test]
    fn copy_fallback_moves_files_and_trees_and_removes_the_source() {
        let dir = test_support::TempDir::new();
        test_support::touch(&dir.join("src/a/x.flac"), "x");
        test_support::touch(&dir.join("src/b.log"), "b");
        move_by_copy(&dir.join("src"), &dir.join("dst")).unwrap();
        assert_eq!(
            test_support::tree(dir.path()),
            ["dst/a/x.flac", "dst/b.log"]
        );
        move_by_copy(&dir.join("dst/b.log"), &dir.join("moved.log")).unwrap();
        assert_eq!(
            test_support::tree(dir.path()),
            ["dst/a/x.flac", "moved.log"]
        );
    }

    #[test]
    fn missing_binary_names_the_tool() {
        let err = run_tool("sacd_extract", Path::new("/nonexistent/sacd_extract"), &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("sacd_extract not found"), "{err}");
    }
}
