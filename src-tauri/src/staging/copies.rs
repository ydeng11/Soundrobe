//! Two copies of one track in a release: `Song (1).flac` beside `Song.flac`,
//! `Song - Copy.flac`, or `Song.mp3` beside `Song.flac`.
//!
//! A release holding them would import both as extra tracks, so it waits for
//! the operator, who can move the worse copy of each pair aside. Copies are
//! found by name, in one folder: the same track on two discs is not a copy.

use super::pipeline::list_files;
use super::{extension_lower, is_audio, Result};
use regex::Regex;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

/// The files that are one track, as paths relative to the release folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyGroup {
    /// Every copy, sorted.
    pub files: Vec<String>,
    /// The copy that stays. `None` when the copies cannot be told apart by
    /// quality (a WAV beside an MP3), so none is offered for removal.
    pub keep: Option<String>,
    /// The worse copies, which Remove copies moves aside.
    pub remove: Vec<String>,
}

fn copy_suffix() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)\s*[-_]?\s*(\(\d+\)|\(?copy(\s+\d+)?\)?)$").expect("static pattern")
    })
}

/// The file name without its extension or any copy suffix, so `Song (1)`,
/// `Song - Copy` and `Song` are one track.
fn normalized_stem(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut stem = stem.trim().to_string();
    while let Some(found) = copy_suffix().find(&stem) {
        if found.start() == 0 {
            break;
        }
        stem.truncate(found.start());
    }
    stem
}

/// Lossy formats ranked below FLAC. `.m4a` and `.mp4` may hold ALAC, so they
/// are not ranked against another format.
const RANKED_LOSSY: &[&str] = &["mp3", "aac", "ogg", "opus", "wma"];

/// How good a copy is next to a copy in another format: FLAC by resolution
/// above a lossy format. `None` when that cannot be told from the file.
fn quality(path: &Path) -> Option<u64> {
    let extension = extension_lower(path);
    if extension == "flac" {
        let properties = lofty::read_from_path(path).ok()?;
        let properties = lofty::file::AudioFile::properties(&properties);
        let bits = u64::from(properties.bit_depth().unwrap_or(0));
        let rate = u64::from(properties.sample_rate().unwrap_or(0));
        Some(1 + (bits << 32 | rate))
    } else {
        RANKED_LOSSY.contains(&extension.as_str()).then_some(0)
    }
}

/// Which copy of one track stays: the best quality, and at equal quality the
/// shortest name. `None` when a pair of formats cannot be compared.
fn keeper<'a>(group: &'a [String], dir: &Path) -> Option<&'a String> {
    let one_format = group
        .iter()
        .all(|file| extension_lower(Path::new(file)) == extension_lower(Path::new(&group[0])));
    let mut ranked = Vec::new();
    for file in group {
        let rank = match quality(&dir.join(file)) {
            Some(rank) => rank,
            None if one_format => 0,
            None => return None,
        };
        ranked.push((rank, file));
    }
    ranked
        .into_iter()
        .max_by_key(|(rank, file)| {
            (
                *rank,
                std::cmp::Reverse(file.len()),
                std::cmp::Reverse((*file).clone()),
            )
        })
        .map(|(_, file)| file)
}

/// The tracks of `release_dir` that exist more than once, by name within one
/// folder, in path order.
pub fn find_copies(release_dir: &Path) -> Result<Vec<CopyGroup>> {
    let mut by_name = BTreeMap::<(String, String), Vec<String>>::new();
    for path in list_files(release_dir)?
        .iter()
        .filter(|path| is_audio(path))
    {
        let Ok(relative) = path.strip_prefix(release_dir) else {
            continue;
        };
        let folder = relative
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
        by_name
            .entry((folder, normalized_stem(path)))
            .or_default()
            .push(relative.to_string_lossy().into_owned());
    }
    Ok(by_name
        .into_values()
        .filter(|files| files.len() > 1)
        // A copy sits beside the file it copies: at least one member carries
        // no copy suffix. "Interlude (1)" and "Interlude (2)" alone are two
        // distinct tracks.
        .filter(|files| {
            files.iter().any(|file| {
                let path = Path::new(file);
                let stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                stem.trim() == normalized_stem(path)
            })
        })
        .map(|mut files| {
            files.sort();
            let keep = keeper(&files, release_dir).cloned();
            let remove = match &keep {
                Some(keep) => files.iter().filter(|file| *file != keep).cloned().collect(),
                None => Vec::new(),
            };
            CopyGroup {
                files,
                keep,
                remove,
            }
        })
        .collect())
}

/// What the operator reads: each copy and the file it duplicates.
pub fn describe(groups: &[CopyGroup]) -> String {
    let base = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    groups
        .iter()
        .flat_map(|group| match &group.keep {
            Some(keep) => group
                .remove
                .iter()
                .map(|copy| format!("{} duplicates {}", base(copy), base(keep)))
                .collect::<Vec<_>>(),
            None => vec![format!(
                "{} look like one track",
                group
                    .files
                    .iter()
                    .map(|file| base(file))
                    .collect::<Vec<_>>()
                    .join(" and ")
            )],
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use std::fs;

    /// Real FLACs, since quality is read from the file; other formats are
    /// placeholders.
    fn staged(dir: &Path, names: &[&str]) {
        let sample = real_flac(dir);
        for name in names {
            let path = dir.join(name);
            if name.ends_with(".flac") {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::copy(&sample, &path).unwrap();
            } else {
                touch(&path, "x");
            }
        }
        fs::remove_file(sample).unwrap();
    }

    fn group(files: &[&str], keep: Option<&str>, remove: &[&str]) -> CopyGroup {
        CopyGroup {
            files: files.iter().map(|f| f.to_string()).collect(),
            keep: keep.map(str::to_string),
            remove: remove.iter().map(|f| f.to_string()).collect(),
        }
    }

    #[test]
    fn copy_suffixes_and_the_same_track_in_two_formats_are_copies() {
        let dir = TempDir::new();
        staged(
            dir.path(),
            &[
                "01 Song.flac",
                "01 Song (1).flac",
                "02 Other.flac",
                "02 Other.mp3",
                "03 Third.flac",
                "03 Third - Copy.flac",
                "04 Alone.flac",
            ],
        );

        let groups = find_copies(dir.path()).unwrap();

        // The lossy copy of a format pair is the worse one; at equal quality
        // the longer name is, so the clean name stays.
        assert_eq!(
            groups,
            vec![
                group(
                    &["01 Song (1).flac", "01 Song.flac"],
                    Some("01 Song.flac"),
                    &["01 Song (1).flac"]
                ),
                group(
                    &["02 Other.flac", "02 Other.mp3"],
                    Some("02 Other.flac"),
                    &["02 Other.mp3"]
                ),
                group(
                    &["03 Third - Copy.flac", "03 Third.flac"],
                    Some("03 Third.flac"),
                    &["03 Third - Copy.flac"]
                ),
            ]
        );
    }

    #[test]
    fn the_better_copy_stays_whatever_its_name() {
        let dir = TempDir::new();
        write_flac_image(&dir.join("01 Song.flac"), 44_100, 16, &[tone(440.0, 1.0)]);
        write_flac_image(
            &dir.join("01 Song (1).flac"),
            48_000,
            24,
            &[tone(440.0, 1.0)],
        );

        let groups = find_copies(dir.path()).unwrap();

        assert_eq!(
            groups,
            vec![group(
                &["01 Song (1).flac", "01 Song.flac"],
                Some("01 Song (1).flac"),
                &["01 Song.flac"]
            )],
            "the 24-bit copy outranks the shorter name"
        );
    }

    #[test]
    fn a_pair_whose_quality_cannot_be_compared_is_found_but_offers_no_removal() {
        // A WAV can be 24-bit and an .m4a can be ALAC: neither is ranked
        // against another format.
        let dir = TempDir::new();
        staged(dir.path(), &["01 Song.flac", "01 Song.wav"]);

        assert_eq!(
            find_copies(dir.path()).unwrap(),
            vec![group(&["01 Song.flac", "01 Song.wav"], None, &[])]
        );
    }

    #[test]
    fn tracks_with_the_same_name_on_different_discs_are_not_copies() {
        let dir = TempDir::new();
        staged(dir.path(), &["CD1/01 Intro.flac", "CD2/01 Intro.flac"]);
        fs::create_dir_all(dir.join("Scans")).unwrap();

        assert_eq!(find_copies(dir.path()).unwrap(), Vec::new());
    }

    #[test]
    fn numbered_tracks_with_no_original_beside_them_are_distinct_tracks() {
        // "Interlude (1)" and "Interlude (2)" are two songs, not a song and
        // its copy; moving one aside would import the album a track short.
        let dir = TempDir::new();
        staged(dir.path(), &["Interlude (1).flac", "Interlude (2).flac"]);

        assert_eq!(find_copies(dir.path()).unwrap(), Vec::new());
    }

    #[test]
    fn a_release_without_copies_reports_none() {
        let dir = TempDir::new();
        staged(
            dir.path(),
            &["01 A.flac", "02 B.flac", "cover.jpg", "01 A.cue"],
        );

        assert_eq!(find_copies(dir.path()).unwrap(), Vec::new());
    }

    #[test]
    fn the_description_names_each_copy_and_the_file_it_duplicates() {
        let groups = vec![
            group(
                &["01 S (1).flac", "01 S.flac"],
                Some("01 S.flac"),
                &["01 S (1).flac"],
            ),
            group(&["02 O.flac", "02 O.wav"], None, &[]),
        ];

        let text = describe(&groups);

        assert!(
            text.contains("01 S (1).flac duplicates 01 S.flac"),
            "{text}"
        );
        assert!(
            text.contains("02 O.flac and 02 O.wav look like one track"),
            "{text}"
        );
    }
}
