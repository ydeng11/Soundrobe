//! Prepares one inbox entry: adopts it into a private work dir, applies steps
//! until none applies, and reports the releases that result.
//!
//! Every step is idempotent and consumes its input only after its output is in
//! place, so running `prepare_entry` again after a crash at any point converges
//! to the same result.

use super::audio_check::check_release;
use super::copies::{find_copies, CopyGroup};
use super::extract::extract_archive;
use super::plan::{classify, detect_releases, AudioInfo, Release, ReviewReason, ScannedFile, Step};
use super::sacd::convert_sacd;
use super::split::{split_image, track_file_name};
use super::{
    extension_lower, io_err, is_audio, is_lossless_audio, move_path, Result, StagingError, Tools,
};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{ItemKey, Tag};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// More rounds than any real nesting needs; a loop past it means a step is not
/// consuming its input.
const MAX_ROUNDS: usize = 32;
const MAX_SIDECAR_BYTES: u64 = 1 << 20;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Prepared {
    pub releases: Vec<Release>,
    /// Releases with a track that is missing audio or cannot be decoded, and
    /// what is wrong. Never planned: they wait for the operator.
    pub damaged: Vec<(Release, String)>,
    /// Releases that hold two copies of a track, with the copies. Never
    /// planned: importing them would add the copies as extra tracks.
    pub copies: Vec<(Release, Vec<CopyGroup>)>,
    pub review: Vec<(PathBuf, ReviewReason)>,
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with('.'))
}

/// A real directory, as opposed to a link to one. Walks never follow links, so
/// a link cannot lead them outside the work dir or round in a circle.
fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// All non-hidden files under `root`, sorted. A link counts as a file and is
/// never entered.
pub fn list_files(root: &Path) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(dir).map_err(io_err("read", dir))? {
            let path = entry.map_err(io_err("read", dir))?.path();
            if is_hidden(&path) {
                continue;
            }
            if is_real_dir(&path) {
                walk(&path, out)?;
            } else {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, &mut out)?;
    out.sort();
    Ok(out)
}

/// Refuses a tree that holds any symbolic link, hidden or not. The pipeline
/// moves what it finds, so a link leading out of the staging folder would move
/// files that are not the download's, around the write queue.
pub(crate) fn refuse_links(root: &Path) -> Result<()> {
    for entry in fs::read_dir(root).map_err(io_err("read", root))? {
        let path = entry.map_err(io_err("read", root))?.path();
        let meta = fs::symlink_metadata(&path).map_err(io_err("stat", &path))?;
        if meta.file_type().is_symlink() {
            return Err(StagingError::Unsupported(format!(
                "symbolic link {} in the download; remove it and retry",
                path.display()
            )));
        }
        if meta.is_dir() {
            refuse_links(&path)?;
        }
    }
    Ok(())
}

fn tag_text(tag: &Tag, key: ItemKey) -> Option<String> {
    tag.get_string(key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn audio_info(path: &Path) -> AudioInfo {
    let lossless = is_lossless_audio(path);
    let Ok(tagged) = lofty::read_from_path(path) else {
        return AudioInfo {
            lossless,
            ..Default::default()
        };
    };
    let properties = tagged.properties();
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    AudioInfo {
        lossless,
        bits: if lossless {
            properties.bit_depth().map_or(0, u16::from)
        } else {
            0
        },
        sample_rate: properties.sample_rate().unwrap_or(0),
        album_artist: tag.and_then(|t| tag_text(t, ItemKey::AlbumArtist)),
        artist: tag.and_then(|t| tag_text(t, ItemKey::TrackArtist)),
        album: tag.and_then(|t| tag_text(t, ItemKey::AlbumTitle)),
        year: tag.and_then(|t| {
            tag_text(t, ItemKey::RecordingDate).or_else(|| tag_text(t, ItemKey::Year))
        }),
    }
}

/// Lists `root` with what the planner needs to know about each audio file.
pub fn scan_dir(root: &Path) -> Result<Vec<ScannedFile>> {
    Ok(list_files(root)?
        .into_iter()
        .map(|path| {
            let audio = is_audio(&path).then(|| audio_info(&path));
            ScannedFile { path, audio }
        })
        .collect())
}

/// Moves the entry into `work_dir/<entry name>`.
///
/// `work_dir` is created first and the entry is renamed into it, so a crash
/// leaves the entry in exactly one place. After a cross-device copy the inbox
/// original is removed only once the copy is complete, so seeing both means the
/// copy finished and the original is the leftover.
pub(crate) fn adopt(entry: &Path, work_dir: &Path) -> Result<()> {
    let name = entry
        .file_name()
        .ok_or_else(|| StagingError::Unsupported(format!("bad entry {}", entry.display())))?;
    let adopted = work_dir.join(name);
    if !entry.exists() {
        return if work_dir.exists() {
            Ok(())
        } else {
            Err(StagingError::Unsupported(format!(
                "{} is gone",
                entry.display()
            )))
        };
    }
    fs::create_dir_all(work_dir).map_err(io_err("create", work_dir))?;
    if adopted.exists() {
        return if entry.is_dir() {
            fs::remove_dir_all(entry)
        } else {
            fs::remove_file(entry)
        }
        .map_err(io_err("remove", entry));
    }
    move_path(entry, &adopted)
}

fn consume(path: &Path, work_dir: &Path, originals_dir: &Path) -> Result<()> {
    let rel = path.strip_prefix(work_dir).map_err(|_| {
        StagingError::Unsupported(format!("{} is outside the work dir", path.display()))
    })?;
    move_path(path, &originals_dir.join(rel))
}

fn apply(
    step: &Step,
    later: &[Step],
    work_dir: &Path,
    originals_dir: &Path,
    tools: &Tools,
) -> Result<()> {
    match step {
        Step::Extract {
            archive,
            kind,
            volumes,
        } => {
            extract_archive(archive, *kind, tools)?;
            // Last volume first: a crash then leaves the first volume in place,
            // and the next run reuses the finished extraction and finishes
            // consuming instead of mistaking `part2` for an archive.
            for volume in volumes.iter().rev() {
                consume(volume, work_dir, originals_dir)?;
            }
            Ok(())
        }
        Step::ConvertSacd { iso } => {
            convert_sacd(iso, tools)?;
            consume(iso, work_dir, originals_dir)
        }
        Step::Split {
            image,
            sheet,
            source,
            disc,
        } => {
            let dir = image.parent().unwrap_or(work_dir);
            split_image(&tools.ffmpeg, image, sheet, *disc, dir)?;
            consume(image, work_dir, originals_dir)?;
            let shared = later
                .iter()
                .any(|s| matches!(s, Step::Split { source: other, .. } if other == source));
            if !shared {
                consume(source, work_dir, originals_dir)?;
            }
            Ok(())
        }
    }
}

fn read_sidecars(files: &[PathBuf]) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut out = BTreeMap::new();
    for path in files
        .iter()
        .filter(|p| matches!(extension_lower(p).as_str(), "cue" | "txt"))
    {
        if fs::metadata(path).map_err(io_err("stat", path))?.len() <= MAX_SIDECAR_BYTES {
            out.insert(path.clone(), fs::read(path).map_err(io_err("read", path))?);
        }
    }
    Ok(out)
}

/// Refuses a round in which two images of one folder would write the same
/// track file. Splitting renames over its outputs so a rerun is clean, which
/// would silently drop the first image's tracks (two discs whose CUEs carry no
/// TITLE both produce `01 - Track 01.flac`).
fn refuse_colliding_splits(steps: &[Step]) -> Result<()> {
    let mut claimed: BTreeMap<(&Path, String), &Path> = BTreeMap::new();
    for step in steps {
        let Step::Split { image, sheet, .. } = step else {
            continue;
        };
        let dir = image.parent().unwrap_or_else(|| Path::new(""));
        for track in &sheet.tracks {
            let name = track_file_name(track.number, track.title.as_deref());
            if let Some(other) = claimed.insert((dir, name.clone()), image) {
                if other != image.as_path() {
                    return Err(StagingError::Unsupported(format!(
                        "{} and {} would both write {name} into the same folder; \
                         put each disc image in its own folder (CD1, CD2) and retry",
                        other.display(),
                        image.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Prepares `entry` (an inbox folder, archive, ISO or image) under `work_dir`.
///
/// Inputs the steps consume (archives, ISOs, images, their CUE or track list)
/// move under `originals_dir`, mirroring their path in the work dir. The work
/// dir holds the entry as `<work_dir>/<entry name>`, so pass the item's own
/// folders (`_originals/<id>` and `.work/<id>`), not ones that already carry
/// the entry name, or the name appears twice. The returned releases still sit
/// in `work_dir`; importing them is the caller's next move.
pub fn prepare_entry(
    entry: &Path,
    work_dir: &Path,
    originals_dir: &Path,
    tools: &Tools,
) -> Result<Prepared> {
    adopt(entry, work_dir)?;
    for _ in 0..MAX_ROUNDS {
        refuse_links(work_dir)?;
        let files = list_files(work_dir)?;
        let steps = classify(&files, &read_sidecars(&files)?);
        if steps.is_empty() {
            let scan = detect_releases(work_dir, &scan_dir(work_dir)?);
            let mut prepared = Prepared {
                review: scan.review,
                ..Prepared::default()
            };
            for release in scan.releases {
                if let Some(detail) = check_release(&release.dir, originals_dir, work_dir, tools)? {
                    prepared.damaged.push((release, detail));
                    continue;
                }
                let copies = find_copies(&release.dir)?;
                if copies.is_empty() {
                    prepared.releases.push(release);
                } else {
                    prepared.copies.push((release, copies));
                }
            }
            return Ok(prepared);
        }
        refuse_colliding_splits(&steps)?;
        for (index, step) in steps.iter().enumerate() {
            apply(step, &steps[index + 1..], work_dir, originals_dir, tools)?;
        }
    }
    Err(StagingError::Unsupported(format!(
        "preparing {} did not converge",
        work_dir.display()
    )))
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::import::import_release;
    use super::super::plan::{plan, Decision};
    use super::super::test_support::*;
    use super::*;
    use std::collections::HashMap;

    fn cue(album: &str, year: u32, file: &str, offset: u32, starts: &[&str]) -> String {
        let mut text =
            format!("REM DATE {year}\nPERFORMER \"George Michael\"\nTITLE \"{album}\"\n");
        text += &format!("FILE \"{file}\" WAVE\n");
        for (i, start) in starts.iter().enumerate() {
            text += &format!(
                "  TRACK {:02} AUDIO\n    TITLE \"Song {}\"\n    INDEX 01 {start}\n",
                offset + i as u32,
                offset + i as u32
            );
        }
        text
    }

    /// `George Michael/` as downloaded: a single-image album, a two-disc set,
    /// and the ad files that ride along at the top level.
    fn george_michael(inbox: &Path) -> PathBuf {
        let entry = inbox.join("George Michael");
        let faith = entry.join("1987 - Faith");
        write_flac_image(
            &faith.join("Faith.flac"),
            44_100,
            16,
            &[tone(440.0, 2.0), tone(880.0, 2.0), tone(1760.0, 2.0)],
        );
        touch(
            &faith.join("Faith.cue"),
            &cue(
                "Faith",
                1987,
                "Faith.flac",
                1,
                &["00:00:00", "00:02:00", "00:04:00"],
            ),
        );
        touch(&faith.join("Faith.log"), "EAC extraction logfile");
        touch(&faith.join("Faith.txt"), "CD: George Michael - Faith\n01. A [0:00:02.00]\n02. B [0:00:02.00]\n03. C [0:00:02.00]\n");
        touch(&faith.join("Scans/front.png"), "png");
        let ladies = entry.join("1998 - Ladies & Gentlemen");
        for (disc, hz) in [(1, 300.0), (2, 600.0)] {
            let dir = ladies.join(format!("CD{disc}"));
            write_flac_image(
                &dir.join("disc.flac"),
                44_100,
                16,
                &[tone(hz, 1.0), tone(hz * 2.0, 1.0)],
            );
            touch(
                &dir.join("disc.cue"),
                &cue(
                    "Ladies & Gentlemen",
                    1998,
                    "disc.flac",
                    1 + (disc - 1) * 2,
                    &["00:00:00", "00:01:00"],
                ),
            );
        }
        touch(&entry.join("a_必读内容(重要).txt"), "visit example.com");
        touch(&entry.join("a_xxx.url"), "[InternetShortcut]");
        touch(&entry.join("readme.docx"), "docx");
        entry
    }

    fn run_all(entry: &Path, root: &Path, tools: &Tools) -> Result<Prepared> {
        prepare_entry(
            entry,
            &root.join("work/item"),
            &root.join("originals/item"),
            tools,
        )
    }

    #[test]
    fn single_image_and_multi_disc_downloads_become_two_tagged_releases() {
        let dir = TempDir::new();
        let entry = george_michael(&dir.join("inbox"));
        let prepared = run_all(&entry, dir.path(), &tools()).unwrap();

        assert!(!entry.exists(), "the inbox entry moves into the work dir");
        assert!(prepared.review.is_empty(), "{:?}", prepared.review);
        let [faith, ladies] = prepared.releases.as_slice() else {
            panic!("{prepared:?}")
        };
        assert_eq!(
            (faith.folder.as_str(), faith.tracks, faith.discs),
            ("1987 - Faith", 3, 1)
        );
        assert!(faith.quality.has_rip_log && faith.quality.lossless);
        assert_eq!(faith.artist.as_deref(), Some("George Michael"));
        assert_eq!(
            (ladies.folder.as_str(), ladies.tracks, ladies.discs),
            ("1998 - Ladies & Gentlemen", 4, 2)
        );

        let cd2 = ladies.dir.join("CD2");
        let first = cd2.join("03 - Song 3.flac");
        let tagged = lofty::read_from_path(&first).unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!(tag.get_string(ItemKey::DiscNumber), Some("2"));
        assert_eq!(tag.get_string(ItemKey::TrackNumber), Some("3"));
        // TRACKTOTAL counts the tracks of the disc's own cue.
        assert_eq!(tag.get_string(ItemKey::TrackTotal), Some("2"));

        // The image and its cue are kept, mirrored, in originals.
        let originals = tree(&dir.join("originals/item"));
        assert_eq!(
            originals,
            [
                "George Michael/1987 - Faith/Faith.cue",
                "George Michael/1987 - Faith/Faith.flac",
                "George Michael/1998 - Ladies & Gentlemen/CD1/disc.cue",
                "George Michael/1998 - Ladies & Gentlemen/CD1/disc.flac",
                "George Michael/1998 - Ladies & Gentlemen/CD2/disc.cue",
                "George Michael/1998 - Ladies & Gentlemen/CD2/disc.flac"
            ]
        );
    }

    #[test]
    fn originals_land_under_the_item_dir_with_the_entry_name_exactly_once() {
        let dir = TempDir::new();
        let entry = george_michael(&dir.join("inbox"));
        prepare_entry(
            &entry,
            &dir.join(".work/a1b2"),
            &dir.join("_originals/a1b2"),
            &tools(),
        )
        .unwrap();
        let originals = tree(&dir.join("_originals"));
        assert!(!originals.is_empty());
        assert!(
            originals
                .iter()
                .all(|p| p.starts_with("a1b2/George Michael/")
                    && !p.contains("George Michael/George Michael")),
            "{originals:?}"
        );
    }

    #[test]
    fn prepared_releases_import_clean_and_leave_the_ads_behind() {
        let dir = TempDir::new();
        let entry = george_michael(&dir.join("inbox"));
        let prepared = run_all(&entry, dir.path(), &tools()).unwrap();
        let library = dir.join("library");
        fs::create_dir(&library).unwrap();
        let decisions = plan(prepared.releases, &HashMap::new(), &library);
        for decision in &decisions {
            let Decision::Import { release, dest } = decision else {
                panic!("{decision:?}")
            };
            import_release(release, dest).unwrap();
        }
        let imported = tree(&library);
        assert!(
            imported.contains(&"George Michael/1987 - Faith/01 - Song 1.flac".to_string()),
            "{imported:?}"
        );
        assert!(imported.contains(&"George Michael/1987 - Faith/Faith.log".to_string()));
        assert!(imported.contains(&"George Michael/1987 - Faith/Scans/front.png".to_string()));
        assert!(imported.contains(
            &"George Michael/1998 - Ladies & Gentlemen/CD2/04 - Song 4.flac".to_string()
        ));
        assert!(
            imported.iter().all(|p| !p.ends_with(".url")
                && !p.ends_with(".docx")
                && !p.ends_with(".txt")
                && !p.ends_with("Faith.flac")),
            "{imported:?}"
        );
    }

    #[test]
    fn a_release_with_a_damaged_track_is_set_aside_with_what_is_wrong_and_the_rest_flow_on() {
        let dir = TempDir::new();
        let entry = dir.join("inbox/George Michael");
        track_folder(&entry.join("1987 - Faith"), 2, 16);
        track_folder(&entry.join("1998 - Older"), 2, 16);
        let bad = entry.join("1987 - Faith/02.flac");
        let bytes = fs::read(&bad).unwrap();
        fs::write(&bad, &bytes[..bytes.len() / 2]).unwrap();

        let prepared = run_all(&entry, dir.path(), &tools()).unwrap();

        let healthy: Vec<_> = prepared
            .releases
            .iter()
            .map(|r| r.folder.as_str())
            .collect();
        assert_eq!(healthy, ["1998 - Older"]);
        let [(release, detail)] = prepared.damaged.as_slice() else {
            panic!("{:?}", prepared.damaged);
        };
        assert_eq!(release.folder, "1987 - Faith");
        assert!(detail.contains("02.flac stops at"), "{detail}");
    }

    #[test]
    fn a_release_holding_two_copies_of_a_track_is_set_aside_with_the_copies_named() {
        let dir = TempDir::new();
        let entry = dir.join("inbox/George Michael");
        track_folder(&entry.join("1987 - Faith"), 2, 16);
        track_folder(&entry.join("1998 - Older"), 2, 16);
        let faith = entry.join("1987 - Faith");
        fs::copy(faith.join("02.flac"), faith.join("02 (1).flac")).unwrap();

        let prepared = run_all(&entry, dir.path(), &tools()).unwrap();

        let healthy: Vec<_> = prepared
            .releases
            .iter()
            .map(|r| r.folder.as_str())
            .collect();
        assert_eq!(healthy, ["1998 - Older"]);
        let [(release, groups)] = prepared.copies.as_slice() else {
            panic!("{:?}", prepared.copies);
        };
        assert_eq!(release.folder, "1987 - Faith");
        assert_eq!(groups[0].remove, ["02 (1).flac"]);
    }

    #[test]
    fn rerunning_after_a_crash_mid_split_converges_to_the_clean_result() {
        let clean = TempDir::new();
        let entry = george_michael(&clean.join("inbox"));
        run_all(&entry, clean.path(), &tools()).unwrap();

        // ffmpeg that dies on its third call: Faith is left half-split.
        let crashy = TempDir::new();
        let entry = george_michael(&crashy.join("inbox"));
        let counter = crashy.join("count");
        let wrapper = crashy.join("ffmpeg-crash");
        write_script(
            &wrapper,
            &format!("n=$(cat '{c}' 2>/dev/null || echo 0); n=$((n+1)); echo $n > '{c}'\nif [ $n -ge 3 ]; then echo 'simulated crash' >&2; exit 9; fi\nexec '{real}' \"$@\"\n", c = counter.display(), real = tools().ffmpeg.display()),
        );
        let mut broken = tools();
        broken.ffmpeg = wrapper;
        let err = run_all(&entry, crashy.path(), &broken).unwrap_err();
        assert!(err.to_string().contains("simulated crash"), "{err}");
        assert!(
            crashy.join("work/item/George Michael").exists(),
            "work dir survives the crash"
        );

        // Rerun with the entry already moved out of the inbox.
        let prepared = run_all(&entry, crashy.path(), &tools()).unwrap();
        assert_eq!(prepared.releases.len(), 2);
        assert_eq!(tree(&clean.join("work")), tree(&crashy.join("work")));
        assert_eq!(
            tree(&clean.join("originals")),
            tree(&crashy.join("originals"))
        );
        // Running it a third time is a no-op.
        let again = run_all(&entry, crashy.path(), &tools()).unwrap();
        assert_eq!(again.releases.len(), 2);
        assert_eq!(
            tree(&clean.join("originals")),
            tree(&crashy.join("originals"))
        );
    }

    #[test]
    fn crash_during_adoption_leaves_entry_adoptable() {
        let dir = TempDir::new();
        let entry = george_michael(&dir.join("inbox"));
        // Died after mkdir work/item, before the entry was renamed in.
        fs::create_dir_all(dir.join("work/item")).unwrap();
        let prepared = run_all(&entry, dir.path(), &tools()).unwrap();
        assert_eq!(prepared.releases.len(), 2);

        // Died after a cross-device copy finished, before the original was removed.
        let dir = TempDir::new();
        let entry = george_michael(&dir.join("inbox"));
        let copy = dir.join("work/item/George Michael");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        super::super::move_by_copy(&entry, &copy).unwrap();
        touch(&entry.join("leftover.txt"), "stale original");
        let prepared = run_all(&entry, dir.path(), &tools()).unwrap();
        assert_eq!(prepared.releases.len(), 2);
        assert!(!entry.exists());
    }

    #[test]
    fn txt_only_album_image_splits_and_an_unparseable_cue_waits_for_review() {
        let dir = TempDir::new();
        let hits = dir.join("inbox/Artist - Greatest Hits (2001) [FLAC]");
        write_flac_image(
            &hits.join("Greatest Hits.flac"),
            44_100,
            16,
            &[tone(440.0, 2.0), tone(880.0, 2.0)],
        );
        touch(
            &hits.join("Greatest Hits.txt"),
            "01. First [0:00:02.00]\n02. Second [0:00:02.00]\n",
        );
        let prepared = run_all(&hits, dir.path(), &tools()).unwrap();
        let [release] = prepared.releases.as_slice() else {
            panic!("{prepared:?}")
        };
        assert_eq!(release.tracks, 2);
        assert_eq!(
            release.artist.as_deref(),
            Some("Artist"),
            "artist from the folder name when untagged"
        );

        let broken = dir.join("inbox2/Someone/Album");
        write_flac_image(&broken.join("Album.flac"), 44_100, 16, &[tone(440.0, 1.0)]);
        touch(&broken.join("Album.cue"), "this is not a cue sheet");
        let prepared = prepare_entry(
            &dir.join("inbox2/Someone"),
            &dir.join("work/b"),
            &dir.join("originals/b"),
            &tools(),
        )
        .unwrap();
        assert!(prepared.releases.is_empty());
        assert_eq!(prepared.review.len(), 1);
        assert_eq!(prepared.review[0].1, ReviewReason::UnparseableTrackList);
    }

    #[test]
    fn rar_with_an_sacd_iso_is_extracted_converted_and_imports_as_one_hires_release() {
        let dir = TempDir::new();
        let seven = dir.join("fake7z");
        write_script(
            &seven,
            "[ \"$1\" = l ] && exit 0\nwhile [ $# -gt 0 ]; do case \"$1\" in -o*) out=\"${1#-o}\";; esac; shift; done\nmkdir -p \"$out/Hanabira SACD/Artwork\"\necho iso > \"$out/Hanabira SACD/Hanabira.iso\"\necho log > \"$out/Hanabira SACD/sacd_log.txt\"\necho jpg > \"$out/Hanabira SACD/Artwork/front.jpg\"\n",
        );
        let dsf = dir.join("fixture.dsf");
        write_dsf(&dsf, 22);
        let sacd = dir.join("sacd_extract");
        write_script(
            &sacd,
            &format!("while [ $# -gt 0 ]; do [ \"$1\" = -y ] && out=\"$2\"; shift; done\nmkdir -p \"$out/Stereo\"\ncp '{d}' \"$out/Stereo/01. One.dsf\"\ncp '{d}' \"$out/Stereo/02. Two.dsf\"\n", d = dsf.display()),
        );
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.sacd_extract = Some(sacd);
        let rar = dir.join("inbox/Tamaki Koji - Hanabira.rar");
        touch(&rar, "Rar!");

        let prepared = run_all(&rar, dir.path(), &tools).unwrap();
        let [release] = prepared.releases.as_slice() else {
            panic!("{prepared:?}")
        };
        assert_eq!(release.folder, "Hanabira SACD");
        assert_eq!(
            (
                release.tracks,
                release.quality.bits,
                release.quality.sample_rate
            ),
            (2, 24, 88_200)
        );
        assert_eq!(
            release.key,
            super::super::plan::release_key("Tamaki Koji - Hanabira", "Hanabira")
        );
        assert_eq!(
            tree(&dir.join("originals")),
            [
                "item/Tamaki Koji - Hanabira/Hanabira SACD/Hanabira.iso",
                "item/Tamaki Koji - Hanabira.rar"
            ]
        );
        let work = tree(&dir.join("work"));
        assert!(
            work.iter()
                .any(|p| p.ends_with("Hanabira SACD/01. One.flac")),
            "{work:?}"
        );
    }

    #[test]
    fn nested_archives_converge_and_a_failed_tool_surfaces_loudly() {
        let dir = TempDir::new();
        let inner = dir.join("build/inner.zip");
        {
            use std::io::Write;
            fs::create_dir_all(inner.parent().unwrap()).unwrap();
            let mut w = zip::ZipWriter::new(fs::File::create(&inner).unwrap());
            w.start_file(
                "Artist/Album/01.flac",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            w.write_all(&fs::read(real_flac(dir.path())).unwrap())
                .unwrap();
            w.finish().unwrap();
        }
        let outer = dir.join("inbox/outer.zip");
        {
            use std::io::Write;
            fs::create_dir_all(outer.parent().unwrap()).unwrap();
            let mut w = zip::ZipWriter::new(fs::File::create(&outer).unwrap());
            w.start_file("inner.zip", zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(&fs::read(&inner).unwrap()).unwrap();
            w.finish().unwrap();
        }
        let prepared = run_all(&outer, dir.path(), &tools()).unwrap();
        let [release] = prepared.releases.as_slice() else {
            panic!("{prepared:?}")
        };
        assert_eq!(
            (release.artist.as_deref(), release.folder.as_str()),
            (Some("Artist"), "Album")
        );
        assert_eq!(
            tree(&dir.join("originals/item")),
            ["outer/inner.zip", "outer.zip"]
        );

        let rar = dir.join("inbox/x.rar");
        touch(&rar, "Rar!");
        let mut none = tools();
        none.seven_zip = None;
        none.unar = None;
        let err = prepare_entry(&rar, &dir.join("work/r"), &dir.join("originals/r"), &none)
            .unwrap_err()
            .to_string();
        assert!(err.contains("7z not found"), "{err}");
        assert!(
            dir.join("work/r/x.rar").exists(),
            "a failed step keeps its input for retry"
        );
    }

    #[test]
    fn a_link_inside_a_download_is_refused_before_anything_outside_it_is_moved() {
        // `link -> <library dir>` made the pipeline move real library files
        // around the write queue.
        let dir = TempDir::new();
        let outside = dir.join("library/Artist/Album");
        touch(&outside.join("01.flac"), "precious");
        touch(&outside.join("Album.cue"), "cue");
        let entry = george_michael(&dir.join("inbox"));
        std::os::unix::fs::symlink(&outside, entry.join("1987 - Faith/Scans/link")).unwrap();
        let before = tree(&dir.join("library"));

        let err = run_all(&entry, dir.path(), &tools()).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("symbolic link") && message.contains("Scans/link"),
            "the link is named so the operator can remove it: {message}"
        );
        assert_eq!(
            tree(&dir.join("library")),
            before,
            "outside files untouched"
        );
        assert!(
            !dir.join("originals/item").exists(),
            "no step ran before the refusal"
        );
        assert!(
            dir.join("work/item/George Michael/1987 - Faith/Faith.flac")
                .exists(),
            "the download stays where it is for the operator to fix"
        );
    }

    #[test]
    fn two_disc_images_that_would_write_the_same_track_files_are_refused_not_overwritten() {
        // Both CUEs lack TITLE, so both discs produce `01 - Track 01.flac` and
        // the second split replaced the first disc's tracks without a word.
        let dir = TempDir::new();
        let entry = dir.join("inbox/Artist - Live");
        for disc in [1, 2] {
            write_flac_image(
                &entry.join(format!("disc{disc}.flac")),
                44_100,
                16,
                &[tone(300.0 * f64::from(disc), 1.0), tone(500.0, 1.0)],
            );
            touch(
                &entry.join(format!("disc{disc}.cue")),
                &format!("PERFORMER \"Artist\"\nFILE \"disc{disc}.flac\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 00:01:00\n"),
            );
        }
        let err = run_all(&entry, dir.path(), &tools()).unwrap_err();
        let message = err.to_string();
        assert!(
            message.contains("disc1.flac")
                && message.contains("disc2.flac")
                && message.contains("01 - Track 01.flac"),
            "{message}"
        );
        let work = tree(&dir.join("work/item/Artist - Live"));
        assert_eq!(
            work,
            ["disc1.cue", "disc1.flac", "disc2.cue", "disc2.flac"],
            "nothing was split, so no disc was lost"
        );
    }

    #[test]
    fn a_link_loop_is_an_error_not_a_stack_overflow() {
        // Following `loop -> ..` recursed until the server crashed, and it
        // crashed again on every restart because the entry was still there.
        let dir = TempDir::new();
        let entry = dir.join("inbox/Album");
        touch(&entry.join("01.flac"), "a");
        std::os::unix::fs::symlink("..", entry.join("loop")).unwrap();
        std::os::unix::fs::symlink(".", entry.join("self")).unwrap();
        let err = run_all(&entry, dir.path(), &tools()).unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(
            !list_files(&dir.join("work/item")).unwrap().is_empty(),
            "listing a tree with links terminates"
        );
    }

    /// A 7z stand-in that, like the real one, can extract a split archive only
    /// while every volume sits beside the first.
    fn volume_7z(path: &Path, volumes: &[&str], sample: &Path) {
        let checks: String = volumes
            .iter()
            .map(|name| format!("[ -f \"$dir/{name}\" ] || {{ echo \"ERROR: Missing volume {name}\" >&2; exit 2; }}\n"))
            .collect();
        write_script(
            path,
            &format!(
                "[ \"$1\" = l ] && exit 0\nfor a; do case \"$a\" in -o*) out=\"${{a#-o}}\";; -*|x) ;; *) first=\"$a\";; esac; done\ndir=$(dirname \"$first\")\n{checks}mkdir -p \"$out/George Michael/1987 - Faith\"\ncp '{}' \"$out/George Michael/1987 - Faith/01.flac\"\n",
                sample.display()
            ),
        );
    }

    #[test]
    fn every_volume_of_a_split_archive_stays_until_the_set_is_extracted_then_all_are_consumed() {
        let dir = TempDir::new();
        let volumes = ["Faith.part1.rar", "Faith.part2.rar", "Faith.part3.rar"];
        let seven = dir.join("fake7z");
        volume_7z(&seven, &volumes, &real_flac(dir.path()));
        let entry = dir.join("inbox/Faith");
        for name in volumes {
            touch(&entry.join(name), "Rar!");
        }
        let mut tools = tools();
        tools.seven_zip = Some(seven);

        let prepared = run_all(&entry, dir.path(), &tools).unwrap();
        let [release] = prepared.releases.as_slice() else {
            panic!("{prepared:?}")
        };
        assert_eq!(release.folder, "1987 - Faith");
        assert_eq!(
            tree(&dir.join("originals/item")),
            volumes.map(|name| format!("Faith/{name}")),
            "the whole set moves to originals together"
        );
        assert!(
            tree(&dir.join("work/item"))
                .iter()
                .all(|path| !path.ends_with(".rar")),
            "no volume is left to be mistaken for an archive"
        );
    }

    #[test]
    fn a_crash_after_part_of_a_split_set_was_consumed_finishes_the_set_on_rerun() {
        let dir = TempDir::new();
        let seven = dir.join("fake7z");
        let calls = dir.join("extractions.log");
        volume_7z(
            &seven,
            &["Faith.part1.rar", "Faith.part2.rar"],
            &real_flac(dir.path()),
        );
        // Count real extractions so a second one is caught.
        let counted = dir.join("fake7z-counted");
        write_script(
            &counted,
            &format!(
                "[ \"$1\" = x ] && echo x >> '{}'\nexec '{}' \"$@\"\n",
                calls.display(),
                seven.display()
            ),
        );
        let entry = dir.join("inbox/Faith");
        for name in ["Faith.part1.rar", "Faith.part2.rar"] {
            touch(&entry.join(name), "Rar!");
        }
        let mut tools = tools();
        tools.seven_zip = Some(counted);
        run_all(&entry, dir.path(), &tools).unwrap();

        // The state a crash leaves: extracted, volumes consumed last first, so
        // only part1 is still in the work dir.
        let work = dir.join("work/item/Faith");
        fs::rename(
            dir.join("originals/item/Faith/Faith.part1.rar"),
            work.join("Faith.part1.rar"),
        )
        .unwrap();
        let prepared = run_all(&entry, dir.path(), &tools).unwrap();
        assert_eq!(prepared.releases.len(), 1);
        assert_eq!(
            fs::read_to_string(&calls).unwrap().lines().count(),
            1,
            "the finished extraction is reused, not repeated"
        );
        assert!(!work.join("Faith.part1.rar").exists());
        assert!(dir.join("originals/item/Faith/Faith.part1.rar").exists());
    }

    /// Opt-in check against a real download. Point SOUNDROBE_STAGING_SAMPLE at
    /// a COPY of an inbox entry; the copy is consumed. Prints each decision.
    #[test]
    #[ignore = "needs a real download copy in SOUNDROBE_STAGING_SAMPLE"]
    fn real_sample_smoke() {
        let entry = PathBuf::from(std::env::var("SOUNDROBE_STAGING_SAMPLE").expect("sample path"));
        let base = entry.parent().unwrap().join("_smoke");
        let prepared = prepare_entry(
            &entry,
            &base.join(".work/sample"),
            &base.join("_originals/sample"),
            &Tools::from_env(),
        )
        .expect("prepare");
        for (path, reason) in &prepared.review {
            println!("REVIEW {} {reason:?}", path.display());
        }
        for decision in plan(prepared.releases, &HashMap::new(), &base.join("library")) {
            match decision {
                Decision::Import { release, dest } => {
                    let report = import_release(&release, &dest).expect("import");
                    println!(
                        "IMPORT {} tracks={} discs={} {:?} -> {} (left {})",
                        release.folder,
                        release.tracks,
                        release.discs,
                        release.quality,
                        dest.display(),
                        report.left_behind.len()
                    );
                }
                other => println!("{other:?}"),
            }
        }
    }
}
