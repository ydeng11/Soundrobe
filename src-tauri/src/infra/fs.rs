//! Saving Soundrobe's own state files (`config.yaml` and the JSON files beside
//! it) so that a reader, a crash or a full disk sees the old file or the new
//! one, never part of either.

#[cfg(all(test, unix))]
use crate::infra::mock_run_authority::storage::files as fs;
#[cfg(not(all(test, unix)))]
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Write `contents` to a temporary file beside the file `path` leads to, flush
/// it, and `rename` it over that file. A symlink at `path` stays a link and
/// its target is replaced. The target keeps its permission bits; a new file
/// gets `new_file_mode` (Unix, before the umask): `0o600` for a file holding
/// secrets, `0o666` for the mode an ordinary write would give it. An error
/// before the rename leaves the old file untouched and removes the temporary
/// file. Once the rename succeeds the save has succeeded.
pub fn replace_file(path: &Path, contents: &[u8], new_file_mode: u32) -> io::Result<()> {
    replace_file_with(
        path,
        contents,
        new_file_mode,
        |file, permissions| file.set_permissions(permissions),
        |from, to| fs::rename(from, to),
    )
}

/// [`replace_file`] with its permission copy and rename supplied by the
/// caller, so tests can make either fail.
pub(crate) fn replace_file_with(
    path: &Path,
    contents: &[u8],
    new_file_mode: u32,
    set_permissions: impl FnOnce(&fs::File, std::fs::Permissions) -> io::Result<()>,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let target = follow_links(path)?;
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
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
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        uuid::Uuid::new_v4()
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(all(unix, not(test)))]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, new_file_mode);
    #[cfg(all(unix, test))]
    options.mode(new_file_mode);
    #[cfg(not(unix))]
    let _ = new_file_mode;
    let mut file = options.open(&temp)?;
    let written = (|| {
        file.write_all(contents)?;
        // Best effort: SMB and FAT volumes may refuse it, and that must not
        // fail the save. The file keeps the mode it was created with.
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

/// Why a state file that a service loads once at startup cannot be used.
#[derive(Debug)]
pub enum Unusable {
    /// It did not parse, and was moved to `aside`.
    SetAside { error: String, aside: PathBuf },
    /// It could not be read, or could not be moved aside. It stays where it
    /// is, and nothing may save over it until the process restarts.
    Held(HeldFile),
}

/// Why a state file stays in place unused.
#[derive(Debug, Clone)]
pub struct HeldFile {
    /// For the log: it may quote what the file holds.
    pub reason: String,
    /// For the user: the kind of error, which names nothing in the file.
    pub kind: io::ErrorKind,
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SetAside { error, aside } => write!(f, "{error}; moved to {}", aside.display()),
            Self::Held(held) => {
                write!(
                    f,
                    "{}; left in place and not saved over until restart",
                    held.reason
                )
            }
        }
    }
}

/// Load a JSON state file that a service reads once at startup and saves for
/// the rest of the process. A missing file is `Ok(None)`. One that does not
/// parse, text that is not UTF-8 included, is set aside. One that cannot be
/// read is held: a read can fail for a moment, as on a network volume, and
/// the next start reads it again.
pub fn load_state<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, Unusable> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Unusable::Held(HeldFile {
                reason: error.to_string(),
                kind: error.kind(),
            }))
        }
    };
    let error = match serde_json::from_slice(&bytes) {
        Ok(value) => return Ok(Some(value)),
        Err(error) => error.to_string(),
    };
    match set_aside(path) {
        Ok(aside) => Err(Unusable::SetAside { error, aside }),
        Err(set_aside) => Err(Unusable::Held(HeldFile {
            reason: format!("{error}; could not move it aside: {set_aside}"),
            kind: set_aside.kind(),
        })),
    }
}

/// Move a state file that cannot be parsed to `<stem>.corrupt-<UTC time>`
/// beside it, so the next save does not overwrite what it holds. A link at
/// `path` stays, and the file it leads to is moved, as [`replace_file`]
/// replaces that file. Returns where it went. A folder is left where it is:
/// a save cannot replace it.
pub fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let target = follow_links(path)?;
    if fs::metadata(&target)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::IsADirectory,
            format!("{} is a folder", target.display()),
        ));
    }
    // No `:`, which Windows does not allow in a file name.
    let now = time::OffsetDateTime::now_utc();
    let stamp = format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}.{:09}Z",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.nanosecond()
    );
    let aside = target.with_extension(format!("corrupt-{stamp}"));
    fs::rename(&target, &aside)?;
    Ok(aside)
}

/// The newest file [`set_aside`] moved away from `path`, while it is still
/// there: the user has not repaired or removed it yet.
pub fn newest_set_aside(path: &Path) -> Option<PathBuf> {
    let target = follow_links(path).ok()?;
    let prefix = format!("{}.corrupt-", target.file_stem()?.to_str()?);
    std::fs::read_dir(target.parent()?)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
        })
        // The time in the name sorts as text.
        .max_by_key(|entry| entry.file_name())
        .map(|entry| entry.path())
}

/// The file `path` names once every symbolic link is followed. It may not
/// exist yet.
fn follow_links(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    // Linux's limit on links followed in one lookup.
    for _ in 0..40 {
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let link = std::fs::read_link(&path)?;
                path.pop();
                path.push(link);
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => return Ok(path),
        }
    }
    Err(io::Error::other(format!(
        "too many symbolic links: {}",
        path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every later start loads the fresh file without trouble, so the file
    /// left beside it is the only sign that the settings were reset.
    #[test]
    fn the_newest_file_set_aside_is_found_until_it_is_removed() {
        let dir =
            std::env::temp_dir().join(format!("soundrobe-set-aside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("staging.json");
        std::fs::write(dir.join("staging-notes.json"), "mine").unwrap();
        std::fs::write(dir.join("other.corrupt-20261223T000000.0Z"), "other").unwrap();
        assert_eq!(newest_set_aside(&path), None);

        std::fs::write(&path, "{ one").unwrap();
        let first = set_aside(&path).unwrap();
        assert_eq!(newest_set_aside(&path), Some(first.clone()));
        std::fs::write(&path, "{ two").unwrap();
        let second = set_aside(&path).unwrap();
        assert_eq!(newest_set_aside(&path), Some(second.clone()));

        std::fs::remove_file(second).unwrap();
        std::fs::remove_file(first).unwrap();
        assert_eq!(newest_set_aside(&path), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A folder at a state file's path is the operator's, not a state file
    /// that failed to load. It is not moved, and a save to that path fails.
    #[test]
    fn set_aside_leaves_a_folder_where_it_is() {
        let dir =
            std::env::temp_dir().join(format!("soundrobe-set-aside-{}", uuid::Uuid::new_v4()));
        let path = dir.join("staging.json");
        std::fs::create_dir_all(path.join("kept")).unwrap();

        let error = set_aside(&path).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::IsADirectory);
        assert!(path.join("kept").is_dir());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert!(replace_file(&path, b"{}", 0o666).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A state file kept in a dotfiles folder and linked into the data folder
    /// is set aside where it lives. The link stays, so the next save writes a
    /// fresh file there, where the operator keeps it.
    #[cfg(unix)]
    #[test]
    fn set_aside_moves_the_file_a_link_points_to() {
        let dir =
            std::env::temp_dir().join(format!("soundrobe-set-aside-{}", uuid::Uuid::new_v4()));
        let (data, dotfiles) = (dir.join("data"), dir.join("dotfiles"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&dotfiles).unwrap();
        let target = dotfiles.join("staging.json");
        std::fs::write(&target, "{ not json").unwrap();
        let link = data.join("staging.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let aside = set_aside(&link).unwrap();

        assert_eq!(aside.parent(), Some(dotfiles.as_path()));
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ not json");
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        replace_file(&link, b"{}", 0o666).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
