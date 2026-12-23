//! Whether a release is a copy of one already held: the same performance,
//! judged by the audio and never by names.
//!
//! One release is a duplicate of another only when every one of its tracks
//! pairs with a track of the other, so a partial overlap and a compilation are
//! never flagged. A track pairs by, in order of how sure that is: identical
//! file bytes, the same FLAC audio (the MD5 in the STREAMINFO header, which
//! survives a re-tag), or the same performance by Chromaprint fingerprint (see
//! `audio_match`). A release is as sure as its least sure track.
//!
//! Which copy stays is decided by quality, never by the evidence: a lossy copy
//! is not kept over a lossless one and a lower-resolution FLAC is not kept over
//! a higher one, since a fingerprint cannot hear either difference.

use super::audio_match::{cached, fingerprint_all, same_recording, version_markers_differ};
use super::pipeline::list_files;
use super::plan::{Quality, Release};
use super::{io_err, is_audio, Result};
use lofty::file::AudioFile;
use crate::infra::hash::Sha256;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// What makes two releases the same, from the surest to the least sure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Evidence {
    IdenticalFiles,
    SameAudio,
    Fingerprint,
    /// Not judged by audio: the tags name the same album with as many tracks.
    SameAlbum,
}

impl Evidence {
    pub fn describe(self) -> &'static str {
        match self {
            Evidence::IdenticalFiles => "identical files",
            Evidence::SameAudio => "same FLAC audio",
            Evidence::Fingerprint => "same performance by fingerprint",
            Evidence::SameAlbum => "same album and track count",
        }
    }
}

/// How far apart two tracks of one performance can run, as in `audio_match`.
const MAX_DURATION_GAP_SECONDS: f64 = 5.0;

struct Track {
    path: PathBuf,
    size: u64,
    duration: Option<f64>,
    /// The decoded-audio MD5 of a FLAC whose encoder set it.
    md5: Option<[u8; 16]>,
}

/// The MD5 a FLAC states in its STREAMINFO block, read from the first 42 bytes.
fn flac_md5(path: &Path) -> Option<[u8; 16]> {
    let mut header = [0u8; 42];
    fs::File::open(path).ok()?.read_exact(&mut header).ok()?;
    let is_stream_info = header[4] & 0x7f == 0 && header[5..8] == [0, 0, 34];
    if &header[..4] != b"fLaC" || !is_stream_info {
        return None;
    }
    let md5: [u8; 16] = header[26..42].try_into().expect("16 bytes");
    (md5 != [0u8; 16]).then_some(md5)
}

fn duration(path: &Path) -> Option<f64> {
    let file = lofty::read_from_path(path).ok()?;
    let seconds = file.properties().duration().as_secs_f64();
    (seconds > 0.0).then_some(seconds)
}

/// The audio files of a release that hold something. A zero-byte file is no
/// recording, so it is never a track to pair.
fn tracks(dir: &Path) -> Result<Vec<Track>> {
    let mut found = Vec::new();
    for path in list_files(dir)?.into_iter().filter(|path| is_audio(path)) {
        let size = fs::metadata(&path).map_err(io_err("stat", &path))?.len();
        if size > 0 {
            found.push(Track {
                duration: duration(&path),
                md5: flac_md5(&path),
                path,
                size,
            });
        }
    }
    Ok(found)
}

fn content_hash(path: &Path) -> Result<[u8; 32]> {
    let mut file = fs::File::open(path).map_err(io_err("read", path))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut buffer).map_err(io_err("read", path))?;
        if read == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buffer[..read]);
    }
}

fn near(left: &Track, right: &Track) -> bool {
    match (left.duration, right.duration) {
        (Some(left), Some(right)) => (left - right).abs() <= MAX_DURATION_GAP_SECONDS,
        _ => true,
    }
}

fn stem(track: &Track) -> String {
    track
        .path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Whether every track of `release` pairs with a track of `keeper`, and on
/// how sure a footing. `None` when any track has no partner, however many do.
/// Fingerprints are made with `fpcalc` only for tracks the exact checks leave
/// and only against tracks about as long, and are kept for the next question.
pub fn covers(keeper: &Path, release: &Path, fpcalc: &Path) -> Result<Option<Evidence>> {
    let (keeper, release) = (tracks(keeper)?, tracks(release)?);
    if release.is_empty() || keeper.len() < release.len() {
        return Ok(None);
    }
    let mut hashes: HashMap<PathBuf, [u8; 32]> = HashMap::new();
    let mut hash = |path: &Path| -> Result<[u8; 32]> {
        if let Some(known) = hashes.get(path) {
            return Ok(*known);
        }
        let found = content_hash(path)?;
        hashes.insert(path.to_path_buf(), found);
        Ok(found)
    };
    let mut sureness = Evidence::IdenticalFiles;
    let mut unpaired: Vec<(&Track, Vec<&Track>)> = Vec::new();
    for track in &release {
        let mut identical = false;
        for other in keeper.iter().filter(|other| other.size == track.size) {
            if hash(&track.path)? == hash(&other.path)? {
                identical = true;
                break;
            }
        }
        if identical {
            continue;
        }
        if track.md5.is_some() && keeper.iter().any(|other| other.md5 == track.md5) {
            sureness = sureness.max(Evidence::SameAudio);
            continue;
        }
        let candidates: Vec<&Track> = keeper.iter().filter(|other| near(track, other)).collect();
        if candidates.is_empty() {
            return Ok(None);
        }
        unpaired.push((track, candidates));
    }
    if unpaired.is_empty() {
        return Ok(Some(sureness));
    }
    let mut wanted: Vec<(PathBuf, u64)> = unpaired
        .iter()
        .flat_map(|(track, candidates)| {
            std::iter::once(*track)
                .chain(candidates.iter().copied())
                .map(|track| (track.path.clone(), track.size))
        })
        .collect();
    wanted.sort();
    wanted.dedup();
    fingerprint_all(fpcalc, &wanted);
    for (track, candidates) in unpaired {
        let Some(Some(print)) = cached(&track.path, track.size) else {
            return Ok(None);
        };
        let paired = candidates.iter().any(|other| {
            cached(&other.path, other.size)
                .flatten()
                .is_some_and(|other_print| {
                    same_recording(
                        &print,
                        &other_print,
                        version_markers_differ(&stem(track), &stem(other)),
                    )
                })
        });
        if !paired {
            return Ok(None);
        }
    }
    Ok(Some(Evidence::Fingerprint))
}

/// Whether a copy of `release`'s quality may be given up for `keeper`: never a
/// lossy copy for a lossless one, nor a lower resolution for a higher.
pub fn may_cover(keeper: &Quality, release: &Quality) -> bool {
    let resolution = |quality: &Quality| u64::from(quality.bits) * u64::from(quality.sample_rate);
    let known = resolution(keeper) > 0 && resolution(release) > 0;
    (keeper.lossless || !release.lossless) && (!known || resolution(keeper) >= resolution(release))
}

/// A copy already held that a new release is compared with: an album in the
/// library, or a release waiting in staging.
#[derive(Debug, Clone)]
pub struct Held {
    pub path: PathBuf,
    pub quality: Quality,
    pub tracks: u32,
    /// Waiting in staging, so a better new copy may take its place. A library
    /// album is never demoted by this: replacing it is the operator's call.
    pub waiting: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing held is the same performance, or the new release is the one to
    /// keep. `beaten` indexes the waiting copies it replaces, with the evidence.
    Keep { beaten: Vec<(usize, Evidence)> },
    /// A held copy stays instead, at index `kept` of the candidates.
    Duplicate { kept: usize, evidence: Evidence },
}

/// Compares `release` with every copy in `held`. The release is a duplicate
/// when some held copy holds all its audio and is no worse in quality; it
/// replaces a waiting copy that it holds all of and that is no better. Of two
/// that hold each other the better quality stays, and at equal quality the one
/// already held.
pub fn judge(release: &Release, held: &[Held], fpcalc: &Path) -> Result<Verdict> {
    let mut keepers: Vec<(usize, Evidence)> = Vec::new();
    let mut beaten = Vec::new();
    for (index, other) in held.iter().enumerate() {
        let holds_it =
            if other.tracks >= release.tracks && may_cover(&other.quality, &release.quality) {
                covers(&other.path, &release.dir, fpcalc)?
            } else {
                None
            };
        let held_by_it = if other.waiting
            && release.tracks >= other.tracks
            && may_cover(&release.quality, &other.quality)
        {
            covers(&release.dir, &other.path, fpcalc)?
        } else {
            None
        };
        match (holds_it, held_by_it) {
            // A better copy of what the library holds is not a duplicate.
            (Some(_), _) if !other.waiting && release.quality > other.quality => {}
            (Some(_), Some(evidence)) if release.quality > other.quality => {
                beaten.push((index, evidence));
            }
            (Some(evidence), _) => keepers.push((index, evidence)),
            (None, Some(evidence)) => beaten.push((index, evidence)),
            (None, None) => {}
        }
    }
    // The best quality stays; at a tie a library album, then the first held.
    let kept = keepers.into_iter().max_by(|(left, _), (right, _)| {
        let (first, second) = (&held[*left], &held[*right]);
        first
            .quality
            .cmp(&second.quality)
            .then(second.waiting.cmp(&first.waiting))
            .then(right.cmp(left))
    });
    Ok(match kept {
        Some((kept, evidence)) => Verdict::Duplicate { kept, evidence },
        None => Verdict::Keep { beaten },
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::test_support::*;
    use super::*;

    const LOSSLESS_16: Quality = Quality {
        lossless: true,
        bits: 16,
        sample_rate: 44_100,
        has_rip_log: false,
    };

    fn no_fpcalc() -> PathBuf {
        PathBuf::from("/nonexistent/fpcalc")
    }

    fn album(dir: &Path, tracks: u32, bits: u16) -> PathBuf {
        track_folder(dir, tracks, bits);
        dir.to_path_buf()
    }

    fn release(dir: &Path, tracks: u32, quality: Quality) -> Release {
        Release {
            dir: dir.to_path_buf(),
            key: super::super::plan::release_key("Artist", "Album"),
            artist: Some("Artist".into()),
            folder: "Album".into(),
            discs: 1,
            tracks,
            quality,
        }
    }

    fn held(dir: &Path, tracks: u32, quality: Quality, waiting: bool) -> Held {
        Held {
            path: dir.to_path_buf(),
            quality,
            tracks,
            waiting,
        }
    }

    fn copy_dir(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let path = entry.unwrap().path();
            fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
        }
    }

    #[test]
    fn byte_identical_copies_are_identical_files() {
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 2, 16);
        copy_dir(&a, &dir.join("B"));
        assert_eq!(
            covers(&a, &dir.join("B"), &no_fpcalc()).unwrap(),
            Some(Evidence::IdenticalFiles)
        );
    }

    #[test]
    fn a_retagged_copy_is_the_same_flac_audio_because_the_md5_survives_a_re_tag() {
        // Why it matters: tags are what a person edits between downloads, and
        // the audio is what makes it the same performance.
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 2, 16);
        copy_dir(&a, &dir.join("B"));
        tag_flac(&dir.join("B/01.flac"), &[("TITLE", "Retagged")]);
        assert_eq!(
            covers(&a, &dir.join("B"), &no_fpcalc()).unwrap(),
            Some(Evidence::SameAudio)
        );
    }

    #[test]
    fn a_release_with_a_track_the_other_lacks_is_never_covered() {
        // Why it matters: a compilation or a partly overlapping release holds
        // some of another album's audio, and moving it aside would lose tracks.
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 3, 16);
        let part = dir.join("Part");
        fs::create_dir_all(&part).unwrap();
        fs::copy(a.join("01.flac"), part.join("01.flac")).unwrap();
        fs::copy(a.join("02.flac"), part.join("02.flac")).unwrap();
        album(&dir.join("Other"), 3, 24);
        // The part is held by the whole, the whole is not held by the part.
        assert!(covers(&a, &part, &no_fpcalc()).unwrap().is_some());
        assert_eq!(covers(&part, &a, &no_fpcalc()).unwrap(), None);
        // One track in common out of two is not enough either.
        let mixed = dir.join("Mixed");
        fs::create_dir_all(&mixed).unwrap();
        fs::copy(a.join("01.flac"), mixed.join("01.flac")).unwrap();
        fs::copy(dir.join("Other/02.flac"), mixed.join("02.flac")).unwrap();
        assert_eq!(covers(&a, &mixed, &no_fpcalc()).unwrap(), None);
    }

    fn prints_for(names: &[&str], seed: u32) -> Vec<(String, f64, Vec<u32>)> {
        names
            .iter()
            .enumerate()
            .map(|(n, name)| ((*name).to_string(), 1.0, noise_frames(seed + n as u32, 400)))
            .collect()
    }

    fn fpcalc(dir: &TempDir, prints: Vec<(String, f64, Vec<u32>)>) -> PathBuf {
        let table: Vec<(&str, f64, Vec<u32>)> = prints
            .iter()
            .map(|(key, duration, frames)| (key.as_str(), *duration, frames.clone()))
            .collect();
        fake_fpcalc(dir.path(), &table)
    }

    #[test]
    fn another_rip_of_the_same_recording_pairs_by_fingerprint() {
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 2, 16);
        let b = album(&dir.join("B"), 2, 24);
        let mut prints = prints_for(&["01", "02"], 10);
        // The second rip is a little noisy everywhere and nowhere much.
        prints.push((
            "B@01".into(),
            1.0,
            flip_frames(&noise_frames(10, 400), 0..400, 2),
        ));
        let fpcalc = fpcalc(&dir, prints);
        assert_eq!(
            covers(&a, &b, &fpcalc).unwrap(),
            Some(Evidence::Fingerprint)
        );
    }

    #[test]
    fn a_duet_over_the_album_backing_track_is_another_performance() {
        // Why it matters: measured on a real album, the duet differs in 6.8%
        // of its bits as a whole, as much as two rips, but 29% where the guest
        // sings. Treating it as the same would move a different recording aside.
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 2, 16);
        let duet = album(&dir.join("Duet"), 2, 24);
        let mut prints = prints_for(&["01", "02"], 20);
        prints.push((
            "Duet@02".into(),
            1.0,
            flip_frames(&noise_frames(21, 400), 200..232, 10),
        ));
        let fpcalc = fpcalc(&dir, prints);
        assert_eq!(covers(&a, &duet, &fpcalc).unwrap(), None);
    }

    #[test]
    fn a_file_fpcalc_cannot_read_never_pairs() {
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 1, 16);
        let b = album(&dir.join("B"), 1, 24);
        // Neither has a print, so nothing is claimed rather than guessed.
        let fpcalc = fpcalc(&dir, vec![]);
        assert_eq!(covers(&a, &b, &fpcalc).unwrap(), None);
    }

    #[test]
    fn zero_byte_audio_is_never_a_track_to_pair() {
        let dir = TempDir::new();
        touch(&dir.join("A/01.flac"), "");
        touch(&dir.join("B/01.flac"), "");
        assert_eq!(
            covers(&dir.join("A"), &dir.join("B"), &no_fpcalc()).unwrap(),
            None
        );
    }

    #[test]
    fn a_lossy_copy_is_never_kept_over_a_lossless_one_nor_lower_resolution_over_higher() {
        let lossy = Quality {
            lossless: false,
            ..LOSSLESS_16
        };
        let hi_res = Quality {
            bits: 24,
            sample_rate: 96_000,
            ..LOSSLESS_16
        };
        assert!(!may_cover(&lossy, &LOSSLESS_16));
        assert!(may_cover(&LOSSLESS_16, &lossy));
        assert!(!may_cover(&LOSSLESS_16, &hi_res));
        assert!(may_cover(&hi_res, &LOSSLESS_16));
        // An unknown resolution says nothing either way.
        assert!(may_cover(
            &Quality {
                bits: 0,
                sample_rate: 0,
                ..LOSSLESS_16
            },
            &hi_res
        ));
    }

    #[test]
    fn a_copy_that_holds_the_release_audio_keeps_it_unless_the_release_is_better() {
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 2, 16);
        copy_dir(&a, &dir.join("New"));
        let new = release(&dir.join("New"), 2, LOSSLESS_16);

        // Equal quality: the copy already waiting stays.
        let waiting = held(&a, 2, LOSSLESS_16, true);
        assert_eq!(
            judge(&new, std::slice::from_ref(&waiting), &no_fpcalc()).unwrap(),
            Verdict::Duplicate {
                kept: 0,
                evidence: Evidence::IdenticalFiles
            }
        );

        // A rip log makes the new copy the better one: it replaces the waiting one.
        let logged = Quality {
            has_rip_log: true,
            ..LOSSLESS_16
        };
        let better = release(&dir.join("New"), 2, logged);
        assert_eq!(
            judge(&better, &[waiting], &no_fpcalc()).unwrap(),
            Verdict::Keep {
                beaten: vec![(0, Evidence::IdenticalFiles)]
            }
        );

        // A library album is never replaced by a better copy of itself.
        let library = held(&a, 2, LOSSLESS_16, false);
        assert_eq!(
            judge(&better, std::slice::from_ref(&library), &no_fpcalc()).unwrap(),
            Verdict::Keep { beaten: vec![] }
        );
        assert_eq!(
            judge(&new, &[library], &no_fpcalc()).unwrap(),
            Verdict::Duplicate {
                kept: 0,
                evidence: Evidence::IdenticalFiles
            }
        );
    }

    #[test]
    fn a_lossy_copy_never_stays_over_a_lossless_one_and_never_replaces_it() {
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 2, 16);
        copy_dir(&a, &dir.join("New"));
        let lossy = Quality {
            lossless: false,
            ..LOSSLESS_16
        };

        // A new lossless copy replaces a waiting lossy one.
        let new = release(&dir.join("New"), 2, LOSSLESS_16);
        assert_eq!(
            judge(&new, &[held(&a, 2, lossy, true)], &no_fpcalc()).unwrap(),
            Verdict::Keep {
                beaten: vec![(0, Evidence::IdenticalFiles)]
            }
        );
        // A new lossy copy is a duplicate of the waiting lossless one.
        let new_lossy = release(&dir.join("New"), 2, lossy);
        assert_eq!(
            judge(&new_lossy, &[held(&a, 2, LOSSLESS_16, true)], &no_fpcalc()).unwrap(),
            Verdict::Duplicate {
                kept: 0,
                evidence: Evidence::IdenticalFiles
            }
        );
    }

    #[test]
    fn a_release_only_partly_held_elsewhere_is_not_a_duplicate_and_replaces_nothing() {
        // Why it matters: a compilation shares some tracks with an album, and
        // moving either aside would lose the tracks only it has.
        let dir = TempDir::new();
        let a = album(&dir.join("A"), 2, 16);
        let other = album(&dir.join("Other"), 2, 24);
        let compilation = dir.join("Compilation");
        fs::create_dir_all(&compilation).unwrap();
        fs::copy(a.join("01.flac"), compilation.join("01.flac")).unwrap();
        fs::copy(other.join("02.flac"), compilation.join("02.flac")).unwrap();
        let new = release(&compilation, 2, LOSSLESS_16);
        assert_eq!(
            judge(&new, &[held(&a, 2, LOSSLESS_16, true)], &no_fpcalc()).unwrap(),
            Verdict::Keep { beaten: vec![] }
        );
    }

    #[test]
    fn a_bigger_edition_replaces_the_waiting_one_it_holds_in_full_and_not_the_reverse() {
        let dir = TempDir::new();
        let standard = album(&dir.join("Standard"), 2, 16);
        let deluxe = album(&dir.join("Deluxe"), 3, 16);
        let new_deluxe = release(&deluxe, 3, LOSSLESS_16);
        assert_eq!(
            judge(
                &new_deluxe,
                &[held(&standard, 2, LOSSLESS_16, true)],
                &no_fpcalc()
            )
            .unwrap(),
            Verdict::Keep {
                beaten: vec![(0, Evidence::IdenticalFiles)]
            }
        );
        let new_standard = release(&standard, 2, LOSSLESS_16);
        assert_eq!(
            judge(
                &new_standard,
                &[held(&deluxe, 3, LOSSLESS_16, true)],
                &no_fpcalc()
            )
            .unwrap(),
            Verdict::Duplicate {
                kept: 0,
                evidence: Evidence::IdenticalFiles
            }
        );
    }
}
