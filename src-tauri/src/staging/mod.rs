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

pub mod extract;
pub mod plan;
pub mod sacd;
pub mod sheet;
pub mod split;
#[cfg(test)]
mod test_support;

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
    #[error("unsafe path in archive: {0}")]
    UnsafeArchivePath(String),
    #[error("archive error: {0}")]
    Archive(String),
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

/// Paths of the external programs the executors shell out to.
#[derive(Debug, Clone)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub seven_zip: Option<PathBuf>,
    pub unar: Option<PathBuf>,
    pub sacd_extract: Option<PathBuf>,
}

impl Tools {
    /// Resolves tools from the process environment and `PATH`.
    /// `SOUNDROBE_7Z_PATH`, `SOUNDROBE_UNAR_PATH` and
    /// `SOUNDROBE_SACD_EXTRACT_PATH` override the lookup; ffmpeg follows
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
        Self {
            ffmpeg: crate::infra::acoustid::ffmpeg_executable(),
            seven_zip: resolve("SOUNDROBE_7Z_PATH", &["7z", "7zz", "7za"]),
            unar: resolve("SOUNDROBE_UNAR_PATH", &["unar"]),
            sacd_extract: resolve("SOUNDROBE_SACD_EXTRACT_PATH", &["sacd_extract"]),
        }
    }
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
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(StagingError::ToolFailed {
            tool: name.to_string(),
            status: output.status.to_string(),
            stderr: stderr.chars().rev().take(2000).collect::<Vec<_>>().into_iter().rev().collect(),
        });
    }
    Ok(output)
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

#[cfg(test)]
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
    fn missing_binary_names_the_tool() {
        let err = run_tool("sacd_extract", Path::new("/nonexistent/sacd_extract"), &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("sacd_extract not found"), "{err}");
    }
}
