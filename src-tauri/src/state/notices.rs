//! What the user must know about Soundrobe's own state files: one that was
//! reset, or one that cannot be used. The UI words each notice; this says which
//! file, where it is and what kind of error, never what the file holds.

use crate::infra::aliases::read_aliases;
use crate::infra::fs::{newest_set_aside, HeldFile};
use serde::Serialize;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StateFile {
    BackgroundTagging,
    Staging,
    ArtistAliases,
    Config,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "problem",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum Problem {
    /// It did not parse, so it was moved to `moved_to` and started over.
    SetAside { moved_to: String },
    /// It stays where it is, unused, and nothing saves over it.
    Held { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateNotice {
    file: StateFile,
    path: String,
    #[serde(flatten)]
    problem: Problem,
}

impl StateNotice {
    /// The notice for a file a service loads at startup: `held` when this
    /// process cannot use it, else a copy set aside by this start or an
    /// earlier one that is still there.
    pub fn of(file: StateFile, path: &Path, held: Option<&HeldFile>) -> Option<Self> {
        let problem = match held {
            Some(held) => Problem::Held {
                reason: held.kind.to_string(),
            },
            None => Problem::SetAside {
                moved_to: newest_set_aside(path)?.to_string_lossy().into_owned(),
            },
        };
        Some(Self {
            file,
            path: path.to_string_lossy().into_owned(),
            problem,
        })
    }

    /// The notice for the learned artist names, which are read on every save.
    /// While they cannot be read or parsed, every save is refused.
    pub fn of_aliases(path: &Path) -> Option<Self> {
        let error = read_aliases(path).err()?;
        let reason = match error.kind() {
            io::ErrorKind::InvalidData => "it is not valid JSON".to_string(),
            kind => kind.to_string(),
        };
        Some(Self {
            file: StateFile::ArtistAliases,
            path: path.to_string_lossy().into_owned(),
            problem: Problem::Held { reason },
        })
    }

    /// The notice for the settings file, by the kind of error reading it gave.
    pub fn of_config(path: &Path, error: io::ErrorKind) -> Self {
        let reason = match error {
            io::ErrorKind::InvalidData => "it is not UTF-8 text".to_string(),
            kind => kind.to_string(),
        };
        Self {
            file: StateFile::Config,
            path: path.to_string_lossy().into_owned(),
            problem: Problem::Held { reason },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::aliases::save_alias;
    use std::path::PathBuf;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("soundrobe-notices-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The learned names stop growing while the file is broken, and only the
    /// log said so. The notice lasts exactly as long as saves are refused.
    #[test]
    fn a_refused_alias_save_is_a_notice_until_the_file_is_repaired() {
        let dir = temp_dir();
        let path = dir.join("artist-aliases.json");
        assert_eq!(StateNotice::of_aliases(&path), None, "no file yet");
        for broken in [
            &br#"{"secret name":["Keep"],}"#[..],
            b"[\"secret name\"]",
            b"\xd6\xdc",
        ] {
            std::fs::write(&path, broken).unwrap();
            assert!(save_alias(&path, "hint", "Alias").is_err());

            let notice = serde_json::to_value(StateNotice::of_aliases(&path)).unwrap();

            assert_eq!(
                notice,
                serde_json::json!({
                    "file": "artist-aliases",
                    "path": path.to_string_lossy(),
                    "problem": "held",
                    "reason": "it is not valid JSON",
                })
            );
        }
        std::fs::write(&path, "{}").unwrap();
        save_alias(&path, "hint", "Alias").unwrap();
        assert_eq!(StateNotice::of_aliases(&path), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A parse error quotes the value it stopped at, which may be a secret.
    /// The notice says what kind of error it was and nothing from the file.
    #[test]
    fn a_held_file_is_a_notice_that_quotes_nothing_from_it() {
        let dir = temp_dir();
        let path = dir.join("staging.json");
        std::fs::write(dir.join("staging.corrupt-20261223T000000.0Z"), "old").unwrap();
        let held = HeldFile {
            reason: "invalid type: string \"hunter2\"; could not move it aside: denied".into(),
            kind: io::ErrorKind::PermissionDenied,
        };

        let notice =
            serde_json::to_value(StateNotice::of(StateFile::Staging, &path, Some(&held))).unwrap();

        assert_eq!(
            notice,
            serde_json::json!({
                "file": "staging",
                "path": path.to_string_lossy(),
                "problem": "held",
                "reason": "permission denied",
            })
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
