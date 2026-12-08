//! Moves a prepared release into the library. A plain function over paths: the
//! server wraps it in the shared `WriteQueue`.

use super::plan::{release_key, Release, ReleaseKey};
use super::sheet::parse_cue;
use super::{extension_lower, io_err, is_audio, is_image, move_path, Result, StagingError};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportReport {
    pub dest: PathBuf,
    /// Imported files, relative to the release folder.
    pub imported: Vec<PathBuf>,
    /// Files that stayed in the source folder (ads, notices, stray text).
    pub left_behind: Vec<PathBuf>,
}

fn files_under(root: &Path) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)
            .map_err(io_err("read", dir))?
            .map(|e| e.map(|e| e.path()).map_err(io_err("read", dir)))
            .collect::<Result<_>>()?;
        entries.sort();
        for path in entries {
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'))
            {
                continue;
            }
            let meta = fs::symlink_metadata(&path).map_err(io_err("stat", &path))?;
            if meta.file_type().is_symlink() {
                return Err(StagingError::Unsupported(format!(
                    "symbolic link {} in the release; it was not imported",
                    path.display()
                )));
            }
            if meta.is_dir() {
                walk(&path, out)?;
            } else {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if root.is_dir() {
        walk(root, &mut out)?;
    }
    Ok(out)
}

/// Uploader notices ride along as images and text ("must read", disclaimers,
/// group invitations, resource lists). Images are allowlisted, so notices that
/// are images need this deny table; `.url` and `.docx` never pass the allowlist.
const NOTICE_MARKERS: &[&str] = &["必读", "免责声明", "分享群", "资源列表", "更多下载"];

fn is_uploader_notice(path: &Path) -> bool {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    NOTICE_MARKERS.iter().any(|marker| stem.contains(marker))
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_lowercase()
}

/// A `.cue` is imported only when every FILE it names is an audio file that is
/// imported beside it; otherwise it describes something that is not there.
fn cue_is_importable(cue: &Path, audio_names: &HashSet<(PathBuf, String)>) -> bool {
    let Ok(bytes) = fs::read(cue) else {
        return false;
    };
    let Ok(sheet) = parse_cue(&bytes) else {
        return false;
    };
    let dir = cue.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
    sheet.files.iter().all(|entry| {
        let name = entry.file.replace('\\', "/");
        let name = name.rsplit('/').next().unwrap_or(&name).to_lowercase();
        audio_names.contains(&(dir.clone(), name))
    })
}

/// Imports `release` into `dest` (`<library>/<Artist>/<folder>`).
///
/// Only audio, images, `.log` and a matching `.cue` are imported (uploader
/// notices named in `NOTICE_MARKERS` are not); everything else stays in the
/// source folder. Files move into a hidden sibling folder
/// that is renamed to `dest` last, so `dest` appears whole or not at all and a
/// rerun after a crash finishes the move. A rerun that finds nothing left to
/// import and `dest` present is a no-op success.
pub fn import_release(release: &Release, dest: &Path) -> Result<ImportReport> {
    import_dir(&release.dir, dest)
}

/// [`import_release`] for a release folder whose [`Release`] was not kept, such
/// as one parked for review.
pub fn import_dir(source: &Path, dest: &Path) -> Result<ImportReport> {
    let folder = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("release");
    let staging = dest.with_file_name(format!(".{folder}.importing"));

    let present = files_under(source)?;
    // Names already moved by an interrupted run still count for the cue check.
    let mut audio_names: HashSet<(PathBuf, String)> = HashSet::new();
    for path in present.iter().filter(|p| is_audio(p)) {
        audio_names.insert((path.parent().unwrap().to_path_buf(), file_name_lower(path)));
    }
    for path in files_under(&staging)?.iter().filter(|p| is_audio(p)) {
        let rel = path.strip_prefix(&staging).expect("under staging");
        audio_names.insert((
            source.join(rel).parent().unwrap().to_path_buf(),
            file_name_lower(path),
        ));
    }

    let (mut import, mut left_behind) = (Vec::new(), Vec::new());
    for path in present {
        let ext = extension_lower(&path);
        let wanted = is_audio(&path)
            || (!is_uploader_notice(&path)
                && (is_image(&path)
                    || ext == "log"
                    || (ext == "cue" && cue_is_importable(&path, &audio_names))));
        let rel = path
            .strip_prefix(source)
            .expect("under source")
            .to_path_buf();
        if wanted {
            import.push((path, rel))
        } else {
            left_behind.push(rel)
        }
    }

    if dest.exists() {
        if import.is_empty() && !staging.exists() {
            return Ok(ImportReport {
                dest: dest.to_path_buf(),
                imported: Vec::new(),
                left_behind,
            });
        }
        return Err(StagingError::DestinationExists(dest.to_path_buf()));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(io_err("create", parent))?;
    }
    fs::create_dir_all(&staging).map_err(io_err("create", &staging))?;
    let mut imported = Vec::new();
    for (path, rel) in import {
        move_path(&path, &staging.join(&rel))?;
        imported.push(rel);
    }
    fs::rename(&staging, dest).map_err(io_err("rename", &staging))?;
    Ok(ImportReport {
        dest: dest.to_path_buf(),
        imported,
        left_behind,
    })
}

/// Keys of the releases already in a library root laid out as
/// `<root>/<Artist>/<Album>`.
pub fn index_library(root: &Path) -> Result<HashSet<ReleaseKey>> {
    let mut keys = HashSet::new();
    let dirs = |dir: &Path| -> Result<Vec<PathBuf>> {
        Ok(fs::read_dir(dir)
            .map_err(io_err("read", dir))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| !n.starts_with('.'))
            })
            .collect())
    };
    for artist in dirs(root)? {
        let artist_name = artist
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        for album in dirs(&artist)? {
            keys.insert(release_key(
                &artist_name,
                album
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default(),
            ));
        }
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::super::plan::Quality;
    use super::super::test_support::*;
    use super::*;

    fn release(dir: &Path) -> Release {
        Release {
            dir: dir.to_path_buf(),
            key: release_key("George Michael", "Faith"),
            artist: Some("George Michael".into()),
            folder: "1987 - Faith".into(),
            discs: 1,
            tracks: 2,
            quality: Quality {
                lossless: true,
                bits: 16,
                sample_rate: 44_100,
                has_rip_log: true,
            },
        }
    }

    fn fixture(dir: &TempDir) -> PathBuf {
        let src = dir.join("work/1987 - Faith");
        for f in [
            "01.flac",
            "02.flac",
            "rip.log",
            "Scans/front.png",
            "Scans/back.JPG",
            "a_必读内容(重要).txt",
            "a_xxx.url",
            "readme.docx",
            "Faith.txt",
        ] {
            touch(&src.join(f), f);
        }
        touch(&src.join("Faith.cue"), "FILE \"01.flac\" WAVE\n TRACK 01 AUDIO\n  INDEX 01 00:00:00\nFILE \"02.flac\" WAVE\n TRACK 02 AUDIO\n  INDEX 01 00:00:00\n");
        touch(
            &src.join("Orphan.cue"),
            "FILE \"gone.flac\" WAVE\n TRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        );
        src
    }

    #[test]
    fn only_audio_images_logs_and_matching_cues_are_imported() {
        let dir = TempDir::new();
        let src = fixture(&dir);
        let dest = dir.join("lib/George Michael/1987 - Faith");
        let report = import_release(&release(&src), &dest).unwrap();

        assert_eq!(
            tree(&dir.join("lib")),
            [
                "George Michael/1987 - Faith/01.flac",
                "George Michael/1987 - Faith/02.flac",
                "George Michael/1987 - Faith/Faith.cue",
                "George Michael/1987 - Faith/Scans/back.JPG",
                "George Michael/1987 - Faith/Scans/front.png",
                "George Michael/1987 - Faith/rip.log"
            ]
        );
        let mut left: Vec<_> = report
            .left_behind
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "Faith.txt",
                "Orphan.cue",
                "a_xxx.url",
                "a_必读内容(重要).txt",
                "readme.docx"
            ]
        );
        assert_eq!(
            tree(&src).len(),
            5,
            "left-behind files stay in the source for _originals"
        );
        assert!(!dir
            .join("lib/George Michael/.1987 - Faith.importing")
            .exists());
    }

    #[test]
    fn uploader_notice_images_and_logs_stay_behind_but_real_artwork_imports() {
        let dir = TempDir::new();
        let src = dir.join("work/1987 - Faith");
        for f in [
            "01.flac",
            "folder.jpg",
            "Scans/back.png",
            "a_必读内容(重要).jpg",
            "免责声明.png",
            "加入分享群.jpg",
            "Scans/资源列表.log",
            "更多下载.jpg",
        ] {
            touch(&src.join(f), f);
        }
        let dest = dir.join("lib/George Michael/1987 - Faith");
        let report = import_release(&release(&src), &dest).unwrap();

        assert_eq!(
            tree(&dest),
            ["01.flac", "Scans/back.png", "folder.jpg"],
            "only the release's own files are imported"
        );
        let mut left: Vec<_> = report
            .left_behind
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "Scans/资源列表.log",
                "a_必读内容(重要).jpg",
                "免责声明.png",
                "加入分享群.jpg",
                "更多下载.jpg"
            ]
        );
    }

    #[test]
    fn an_existing_destination_is_never_merged_into_and_a_finished_import_is_idempotent() {
        let dir = TempDir::new();
        let src = fixture(&dir);
        let dest = dir.join("lib/George Michael/1987 - Faith");
        touch(&dest.join("other.flac"), "someone else");
        let err = import_release(&release(&src), &dest).unwrap_err();
        assert!(matches!(err, StagingError::DestinationExists(_)), "{err}");
        assert_eq!(tree(&dest), ["other.flac"]);
        assert!(src.join("01.flac").exists(), "nothing moved on refusal");

        fs::remove_dir_all(&dest).unwrap();
        import_release(&release(&src), &dest).unwrap();
        let again = import_release(&release(&src), &dest).unwrap();
        assert!(again.imported.is_empty());
        assert!(dest.join("01.flac").exists());
    }

    #[test]
    fn an_interrupted_import_resumes_without_losing_files() {
        let dir = TempDir::new();
        let src = fixture(&dir);
        let dest = dir.join("lib/George Michael/1987 - Faith");
        // A previous run moved the audio into the staging folder, then died.
        let staging = dir.join("lib/George Michael/.1987 - Faith.importing");
        fs::create_dir_all(&staging).unwrap();
        for f in ["01.flac", "02.flac"] {
            fs::rename(src.join(f), staging.join(f)).unwrap();
        }
        import_release(&release(&src), &dest).unwrap();
        let files = tree(&dest);
        assert!(
            files.contains(&"01.flac".to_string()) && files.contains(&"Faith.cue".to_string()),
            "{files:?}"
        );
        assert!(!staging.exists());
    }

    #[test]
    fn a_link_in_the_release_refuses_the_import_and_moves_nothing() {
        let dir = TempDir::new();
        let src = fixture(&dir);
        let outside = dir.join("elsewhere");
        touch(&outside.join("secret.flac"), "not part of this release");
        std::os::unix::fs::symlink(&outside, src.join("Scans/out")).unwrap();
        let dest = dir.join("lib/George Michael/1987 - Faith");
        let err = import_release(&release(&src), &dest).unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(!dest.exists());
        assert!(src.join("01.flac").exists(), "nothing moved on refusal");
        assert!(outside.join("secret.flac").exists());
    }

    #[test]
    fn library_index_keys_are_edition_insensitive() {
        let dir = TempDir::new();
        fs::create_dir_all(dir.join("George Michael/1987 - Faith [SACD]")).unwrap();
        fs::create_dir_all(dir.join(".hidden/x")).unwrap();
        touch(&dir.join("loose.flac"), "x");
        let index = index_library(dir.path()).unwrap();
        assert_eq!(
            index,
            HashSet::from([release_key("george michael", "Faith")])
        );
    }
}
