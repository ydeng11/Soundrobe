//! Hidden per-library trash. A delete is a rename into
//! `<root>/.soundrobe-trash/<YYYY-MM-DD>/<path relative to root>`, on the same
//! filesystem as the library. Expired day folders are purged by name, because a
//! rename keeps the item's old mtime.

use std::{
    fs,
    path::{Path, PathBuf},
};
use time::{Date, Duration, Month};

pub const TRASH_DIR: &str = ".soundrobe-trash";
pub const DEFAULT_RETENTION_DAYS: u32 = 30;

fn day_name(day: Date) -> String {
    format!("{:04}-{:02}-{:02}", day.year(), u8::from(day.month()), day.day())
}

/// Strict `YYYY-MM-DD`; anything else is not a day folder.
fn parse_day(name: &str) -> Option<Date> {
    let mut parts = name.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || [year.len(), month.len(), day.len()] != [4, 2, 2] {
        return None;
    }
    let number = |text: &str| text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse::<u32>().ok()).flatten();
    let month = Month::try_from(u8::try_from(number(month)?).ok()?).ok()?;
    Date::from_calendar_date(i32::try_from(number(year)?).ok()?, month, u8::try_from(number(day)?).ok()?).ok()
}

/// Move `path` into the trash of the library at `root`, filed under `day`.
/// Returns where it went. Neither argument is canonicalised here: callers pass
/// paths already resolved against the library roots.
pub fn move_to_trash(root: &Path, path: &Path, day: Date) -> Result<PathBuf, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| format!("{} is outside the library", path.display()))?;
    if relative.as_os_str().is_empty() {
        return Err("the library folder itself cannot be deleted".into());
    }
    if relative.starts_with(TRASH_DIR) {
        return Err(format!("{} is already in the trash", path.display()));
    }
    if fs::symlink_metadata(path).is_err() {
        return Err(format!("{} does not exist", path.display()));
    }
    let target = free_name(&root.join(TRASH_DIR).join(day_name(day)).join(relative));
    let parent = target.parent().ok_or("trash target has no parent")?;
    fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    fs::rename(path, &target).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(target)
}

/// `target`, or `target (2)`, `target (3)` ... until unused. A file keeps its
/// extension (`01 (2).flac`); a folder's whole name is numbered.
fn free_name(target: &Path) -> PathBuf {
    if fs::symlink_metadata(target).is_err() {
        return target.to_path_buf();
    }
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let (stem, extension) = match target.extension() {
        Some(extension) if !target.is_dir() => (
            target.file_stem().unwrap_or_default().to_string_lossy(),
            format!(".{}", extension.to_string_lossy()),
        ),
        _ => (name, String::new()),
    };
    (2..)
        .map(|n| target.with_file_name(format!("{stem} ({n}){extension}")))
        .find(|candidate| fs::symlink_metadata(candidate).is_err())
        .expect("an unused name exists")
}

/// Remove day folders strictly older than `today - retention_days`. Entries
/// whose names are not dates are left alone.
pub fn purge_expired(
    root: &Path,
    retention_days: u32,
    today: Date,
) -> Result<Vec<PathBuf>, String> {
    let trash = root.join(TRASH_DIR);
    let entries = match fs::read_dir(&trash) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", trash.display())),
    };
    let cutoff = today - Duration::days(i64::from(retention_days));
    let mut purged = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let Some(day) = entry.file_name().to_str().and_then(parse_day) else {
            continue;
        };
        if !is_dir || day >= cutoff {
            continue;
        }
        fs::remove_dir_all(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        purged.push(path);
    }
    purged.sort();
    Ok(purged)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(year: i32, month: u8, day: u8) -> Date {
        Date::from_calendar_date(year, Month::try_from(month).unwrap(), day).unwrap()
    }

    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("soundrobe-trash-{}", uuid::Uuid::new_v4().simple()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn library() -> Dir {
        let dir = Dir::new();
        fs::create_dir_all(dir.path().join("Artist/Album")).unwrap();
        fs::write(dir.path().join("Artist/Album/01.flac"), b"audio").unwrap();
        dir
    }

    #[test]
    fn a_file_keeps_its_library_relative_path_under_the_day_folder() {
        let lib = library();
        let file = lib.path().join("Artist/Album/01.flac");
        let to = move_to_trash(lib.path(), &file, on(2026, 12, 19)).unwrap();
        assert_eq!(
            to,
            lib.path().join(".soundrobe-trash/2026-12-19/Artist/Album/01.flac")
        );
        assert!(!file.exists());
        assert_eq!(fs::read(to).unwrap(), b"audio");
    }

    #[test]
    fn a_folder_moves_whole() {
        let lib = library();
        let album = lib.path().join("Artist/Album");
        let to = move_to_trash(lib.path(), &album, on(2026, 1, 2)).unwrap();
        assert_eq!(to, lib.path().join(".soundrobe-trash/2026-01-02/Artist/Album"));
        assert!(to.join("01.flac").is_file());
        assert!(!album.exists());
    }

    #[test]
    fn a_name_taken_the_same_day_gets_a_numbered_suffix() {
        let lib = library();
        let album = lib.path().join("Artist/Album");
        let when = on(2026, 12, 19);
        let first = move_to_trash(lib.path(), &album, when).unwrap();
        fs::create_dir_all(&album).unwrap();
        let second = move_to_trash(lib.path(), &album, when).unwrap();
        fs::create_dir_all(&album).unwrap();
        let third = move_to_trash(lib.path(), &album, when).unwrap();
        let day_dir = lib.path().join(".soundrobe-trash/2026-12-19/Artist");
        assert_eq!(first, day_dir.join("Album"));
        assert_eq!(second, day_dir.join("Album (2)"));
        assert_eq!(third, day_dir.join("Album (3)"));
    }

    // A track renamed past its extension would no longer open as audio once
    // the user moves it back out of the trash.
    #[test]
    fn a_track_taken_the_same_day_keeps_its_extension() {
        let lib = library();
        let track = lib.path().join("Artist/Album/01.flac");
        let when = on(2026, 12, 19);
        move_to_trash(lib.path(), &track, when).unwrap();
        fs::write(&track, b"again").unwrap();
        let second = move_to_trash(lib.path(), &track, when).unwrap();
        assert_eq!(
            second,
            lib.path().join(".soundrobe-trash/2026-12-19/Artist/Album/01 (2).flac")
        );
    }

    #[test]
    fn the_library_itself_and_outsiders_and_trash_contents_are_refused() {
        let lib = library();
        let when = on(2026, 12, 19);
        assert!(move_to_trash(lib.path(), lib.path(), when).is_err());
        assert!(lib.path().exists());

        let other = Dir::new();
        fs::write(other.path().join("x.flac"), b"x").unwrap();
        assert!(move_to_trash(lib.path(), &other.path().join("x.flac"), when).is_err());
        assert!(other.path().join("x.flac").exists());

        let trashed = move_to_trash(lib.path(), &lib.path().join("Artist/Album"), when).unwrap();
        assert!(move_to_trash(lib.path(), &trashed, when).is_err());
        assert!(move_to_trash(lib.path(), &lib.path().join(TRASH_DIR), when).is_err());
        assert!(trashed.exists());
    }

    #[test]
    fn a_missing_path_is_refused() {
        let lib = library();
        let missing = lib.path().join("Artist/Nope");
        assert!(move_to_trash(lib.path(), &missing, on(2026, 12, 19)).is_err());
        assert!(!lib.path().join(TRASH_DIR).exists());
    }

    fn day_folder(lib: &Path, name: &str) -> PathBuf {
        let dir = lib.join(TRASH_DIR).join(name);
        fs::create_dir_all(dir.join("Artist")).unwrap();
        dir
    }

    #[test]
    fn purge_removes_only_day_folders_strictly_older_than_the_retention() {
        let lib = Dir::new();
        let today = on(2026, 12, 19);
        let old = day_folder(lib.path(), "2026-11-18");
        let edge = day_folder(lib.path(), "2026-11-19");
        let recent = day_folder(lib.path(), "2026-12-18");
        let stray = lib.path().join(TRASH_DIR).join("notes.txt");
        fs::write(&stray, b"keep").unwrap();
        let odd = day_folder(lib.path(), "not-a-date");
        let bad_date = day_folder(lib.path(), "2026-13-45");

        let purged = purge_expired(lib.path(), 30, today).unwrap();
        assert_eq!(purged, vec![old.clone()]);
        assert!(!old.exists());
        for kept in [&edge, &recent, &odd, &bad_date, &stray] {
            assert!(kept.exists(), "{}", kept.display());
        }
        assert!(purge_expired(lib.path(), 30, today).unwrap().is_empty());
    }

    #[test]
    fn purge_uses_the_folder_name_not_the_modified_time() {
        let lib = Dir::new();
        let old = day_folder(lib.path(), "2020-01-01");
        let fresh = day_folder(lib.path(), "2026-12-18");
        // Both folders were just created, so their mtimes are identical.
        let purged = purge_expired(lib.path(), 1, on(2026, 12, 19)).unwrap();
        assert_eq!(purged, vec![old]);
        assert!(fresh.exists());
    }

    #[test]
    fn purge_without_a_trash_folder_is_a_no_op() {
        let lib = Dir::new();
        assert!(purge_expired(lib.path(), 30, on(2026, 12, 19))
            .unwrap()
            .is_empty());
    }
}
