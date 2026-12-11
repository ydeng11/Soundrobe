//! The same recording in another rip or format, by local Chromaprint.
//!
//! Exact matching (FLAC audio MD5, file bytes) misses a release kept in two
//! formats or ripped twice with different track boundaries. Here each track's
//! raw fingerprint is compared bit by bit, at the best alignment within a few
//! seconds. Fingerprints are computed by `fingerprint_all` and cached by
//! path, size and modification time, so a file is read once however many
//! releases it is compared with; reading the cache never runs fpcalc.
//!
//! Two tracks are the same performance when, at their best alignment, the
//! match covers nearly all of both, the whole track differs little, and no
//! 2 s block differs much. Thresholds measured on staging rips: the same
//! recording from different rips scored a bit error rate of 0.002–0.054 with
//! durations up to 2.9 s apart and no block above 0.104; other mixes of the
//! same song 0.20–0.24; different songs about 0.47. A duet over the album's
//! backing track scored 0.068 overall, but 0.29 in the block where the guest
//! sings, so only the block check tells it apart.
//!
//! A version marker on one name only ("feat.", "remix", "live", "edit"...)
//! tightens both bars; a name never makes two tracks match.

use crate::infra::acoustid::raw_fingerprint_blocking;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

const MAX_BIT_ERROR_RATE: f64 = 0.10;
/// About 2 s of Chromaprint frames.
const BLOCK_FRAMES: usize = 16;
const MAX_BLOCK_ERROR_RATE: f64 = 0.16;
/// The bars when one name carries a version marker the other lacks.
const MARKED_MAX_BIT_ERROR_RATE: f64 = 0.05;
const MARKED_MAX_BLOCK_ERROR_RATE: f64 = 0.12;
/// The aligned frames must cover this much of the longer track.
const MIN_COVERAGE: f64 = 0.9;
/// Words in a track name that mark another version of a performance.
const VERSION_MARKERS: &[&str] = &[
    "feat",
    "featuring",
    "ft",
    "remix",
    "mix",
    "live",
    "acoustic",
    "edit",
    "extended",
    "instrumental",
];
const MAX_DURATION_GAP_SECONDS: f64 = 5.0;
/// Chromaprint frames are about 0.124 s, so this searches ±6 s of offset.
const MAX_OFFSET_FRAMES: usize = 48;
/// Fewer overlapping frames than this (about 12 s) say too little.
const MIN_OVERLAP_FRAMES: usize = 100;
const WORKERS: usize = 4;

#[derive(Debug)]
pub(crate) struct AudioPrint {
    duration: f64,
    frames: Vec<u32>,
}

type Key = (u64, Option<SystemTime>);

/// `None` records a file fpcalc could not read, so it is not retried until
/// the file changes.
type Cache = Mutex<HashMap<PathBuf, (Key, Option<Arc<AudioPrint>>)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn key(path: &Path, size: u64) -> Key {
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok();
    (size, modified)
}

/// What the cache knows for this file as it is now: `None` when it has not
/// been fingerprinted since it last changed, `Some(None)` when fpcalc failed.
pub(crate) fn cached(path: &Path, size: u64) -> Option<Option<Arc<AudioPrint>>> {
    let key = key(path, size);
    let cache = cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    cache
        .get(path)
        .filter(|(known, _)| *known == key)
        .map(|(_, print)| print.clone())
}

/// Fingerprint every file not cached yet, a few at a time, with `fpcalc`.
pub(crate) fn fingerprint_all(fpcalc: &Path, files: &[(PathBuf, u64)]) {
    let todo: Vec<&(PathBuf, u64)> = files
        .iter()
        .filter(|(path, size)| cached(path, *size).is_none())
        .collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(todo.len()) {
            scope.spawn(|| loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some((path, size)) = todo.get(index) else {
                    break;
                };
                let key = key(path, *size);
                let print = raw_fingerprint_blocking(fpcalc, path)
                    .ok()
                    .map(|(duration, frames)| Arc::new(AudioPrint { duration, frames }));
                cache()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(path.clone(), (key, print));
            });
        }
    });
}

/// Differing bits over the overlapping frames at one alignment, reading
/// every `stride`th frame; `None` when they overlap too little to say.
fn bit_error_rate(left: &[u32], right: &[u32], stride: usize) -> Option<f64> {
    let overlap = left.len().min(right.len());
    let needed = MIN_OVERLAP_FRAMES.min(left.len().max(right.len()) * 4 / 5);
    if overlap == 0 || overlap < needed {
        return None;
    }
    let (mut differing, mut frames) = (0u32, 0u32);
    for (left, right) in left.iter().zip(right).step_by(stride) {
        differing += (left ^ right).count_ones();
        frames += 1;
    }
    Some(f64::from(differing) / (32.0 * f64::from(frames)))
}

/// How two prints compare at their best alignment.
#[derive(Debug, Clone, Copy)]
struct Comparison {
    error_rate: f64,
    /// The highest error rate of any block of `BLOCK_FRAMES`.
    worst_block: f64,
    /// Aligned frames over the longer print's frames.
    coverage: f64,
}

impl Comparison {
    fn same_performance(&self, marked: bool) -> bool {
        let (overall, block) = if marked {
            (MARKED_MAX_BIT_ERROR_RATE, MARKED_MAX_BLOCK_ERROR_RATE)
        } else {
            (MAX_BIT_ERROR_RATE, MAX_BLOCK_ERROR_RATE)
        };
        self.coverage >= MIN_COVERAGE && self.error_rate <= overall && self.worst_block <= block
    }
}

/// Answers already worked out, by the identity of the two cached prints. The
/// prints are held so their addresses stay theirs; a changed file gets a new
/// print, and so a new comparison.
type Verdicts =
    Mutex<HashMap<(usize, usize), (Arc<AudioPrint>, Arc<AudioPrint>, Option<Comparison>)>>;

/// Whether two prints are the same performance. `marked` says the track
/// names differ in a version marker, which tightens the bars. Each
/// comparison is remembered, so a report over unchanged staging repeats none.
pub(crate) fn same_recording(
    left: &Arc<AudioPrint>,
    right: &Arc<AudioPrint>,
    marked: bool,
) -> bool {
    static VERDICTS: OnceLock<Verdicts> = OnceLock::new();
    if (left.duration - right.duration).abs() > MAX_DURATION_GAP_SECONDS {
        return false;
    }
    let key = (Arc::as_ptr(left) as usize, Arc::as_ptr(right) as usize);
    let verdicts = VERDICTS.get_or_init(Default::default);
    let lock = || {
        verdicts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    };
    let known = lock().get(&key).map(|(_, _, comparison)| *comparison);
    let comparison = known.unwrap_or_else(|| {
        let comparison = compare(&left.frames, &right.frames);
        lock().insert(key, (left.clone(), right.clone(), comparison));
        comparison
    });
    comparison.is_some_and(|comparison| comparison.same_performance(marked))
}

/// The alignment with the fewest differing bits, within a few seconds. Each
/// alignment is first estimated from every 8th frame, about 3,800 bits, and
/// read in full only when the estimate is within reach; different songs
/// differ in about half their bits. `None` when no alignment comes close.
fn compare(left: &[u32], right: &[u32]) -> Option<Comparison> {
    const SAMPLE_STRIDE: usize = 8;
    const SAMPLE_CUTOFF: f64 = 2.0 * MAX_BIT_ERROR_RATE;
    let longer = left.len().max(right.len());
    let alignments = (0..=MAX_OFFSET_FRAMES).flat_map(|offset| {
        [
            left.get(offset..).map(|shifted| (shifted, right)),
            right.get(offset..).map(|shifted| (left, shifted)),
        ]
        .into_iter()
        .flatten()
    });
    alignments
        .filter(|(left, right)| {
            bit_error_rate(left, right, SAMPLE_STRIDE).is_some_and(|rate| rate <= SAMPLE_CUTOFF)
        })
        .filter_map(|(left, right)| {
            let error_rate = bit_error_rate(left, right, 1)?;
            let overlap = left.len().min(right.len());
            let worst_block = left[..overlap]
                .chunks(BLOCK_FRAMES)
                .zip(right[..overlap].chunks(BLOCK_FRAMES))
                .filter(|(block, _)| block.len() == BLOCK_FRAMES)
                .map(|(left, right)| {
                    let differing: u32 = left
                        .iter()
                        .zip(right)
                        .map(|(l, r)| (l ^ r).count_ones())
                        .sum();
                    f64::from(differing) / (32.0 * BLOCK_FRAMES as f64)
                })
                .fold(0.0, f64::max);
            Some(Comparison {
                error_rate,
                worst_block,
                coverage: overlap as f64 / longer as f64,
            })
        })
        .min_by(|a, b| a.error_rate.total_cmp(&b.error_rate))
}

/// Whether one track name carries a version marker ("feat.", "remix",
/// "live", "edit"...) that the other lacks. Markers are whole words.
pub(crate) fn version_markers_differ(left: &str, right: &str) -> bool {
    let markers = |name: &str| -> std::collections::BTreeSet<String> {
        name.split(|c: char| !c.is_alphanumeric())
            .map(str::to_lowercase)
            .filter(|word| VERSION_MARKERS.contains(&word.as_str()))
            .collect()
    };
    markers(left) != markers(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn print(duration: f64, frames: Vec<u32>) -> Arc<AudioPrint> {
        Arc::new(AudioPrint { duration, frames })
    }

    fn noise(seed: u32, length: usize) -> Vec<u32> {
        let mut state = seed.wrapping_mul(2_654_435_761).max(1);
        (0..length)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state
            })
            .collect()
    }

    #[test]
    fn a_shifted_copy_matches_at_its_offset() {
        let frames = noise(1, 400);
        let shifted: Vec<u32> = noise(9, 20).into_iter().chain(frames.clone()).collect();
        assert!(same_recording(
            &print(50.0, frames.clone()),
            &print(52.5, shifted.clone()),
            false
        ));
        assert!(same_recording(
            &print(52.5, shifted),
            &print(50.0, frames),
            false
        ));
    }

    #[test]
    fn unrelated_frames_or_distant_durations_do_not_match() {
        assert!(!same_recording(
            &print(50.0, noise(1, 400)),
            &print(50.0, noise(2, 400)),
            false
        ));
        assert!(!same_recording(
            &print(50.0, noise(1, 400)),
            &print(60.0, noise(1, 400)),
            false
        ));
    }

    #[test]
    fn a_shift_beyond_the_search_window_is_not_found() {
        let frames = noise(3, 400);
        let shifted: Vec<u32> = noise(4, 60).into_iter().chain(frames.clone()).collect();
        assert!(!same_recording(
            &print(50.0, frames),
            &print(50.0, shifted),
            false
        ));
    }

    /// `frames` with `bits` low bits flipped in every frame of `range`.
    fn flipped(frames: &[u32], range: std::ops::Range<usize>, bits: u32) -> Vec<u32> {
        let mask = (1u32 << bits) - 1;
        frames
            .iter()
            .enumerate()
            .map(|(index, frame)| {
                if range.contains(&index) {
                    frame ^ mask
                } else {
                    *frame
                }
            })
            .collect()
    }

    #[test]
    fn a_version_that_differs_in_one_section_is_another_performance() {
        // Measured on a duet over the album's backing track: the whole track
        // differs in 6.8% of its bits, as much as two rips can, but where the
        // guest sings a 2 s block differs in 29%. Rips never pass 10.4%.
        let frames = noise(5, 400);
        let duet = flipped(&frames, 200..232, 10);
        assert!(!same_recording(
            &print(50.0, frames),
            &print(50.0, duet),
            false
        ));
    }

    #[test]
    fn an_evenly_noisy_rip_is_the_same_performance_unless_the_names_mark_a_version() {
        // Another rip differs a little everywhere and nowhere much.
        let frames = noise(6, 400);
        let rip = flipped(&frames, 0..400, 2);
        assert!(same_recording(
            &print(50.0, frames.clone()),
            &print(50.0, rip.clone()),
            false
        ));
        // "feat.", "remix" or "live" on one name only raise the bar.
        assert!(!same_recording(
            &print(50.0, frames),
            &print(50.0, rip),
            true
        ));
    }

    #[test]
    fn version_markers_never_stop_a_near_identical_copy_from_matching() {
        let frames = noise(7, 400);
        let copy = flipped(&frames, 0..400, 1);
        assert!(same_recording(
            &print(50.0, frames),
            &print(50.0, copy),
            true
        ));
    }

    #[test]
    fn a_track_that_is_only_part_of_a_longer_one_is_not_the_same() {
        // A radio edit held inside the album version matches all of itself
        // but not all of the album track: the match must cover both.
        let frames = noise(8, 340);
        let edit = frames[..300].to_vec();
        assert!(!same_recording(
            &print(42.2, frames.clone()),
            &print(37.2, edit.clone()),
            false
        ));
        assert!(!same_recording(
            &print(37.2, edit),
            &print(42.2, frames),
            false
        ));
    }

    #[test]
    fn names_differ_in_version_markers_only_when_one_side_carries_a_marker() {
        let differ = version_markers_differ;
        assert!(differ(
            "01 - Head Above Water",
            "Avril Lavigne,We the Kings - Head Above Water (feat. We The Kings)"
        ));
        assert!(differ("Strangers", "Strangers (DJ Shadow Remix)"));
        assert!(differ("Bedshaped", "Bedshaped LAMACQ LIVE"));
        assert!(differ("Song", "Song (Radio Edit)"));
        assert!(differ("Song", "Song ft. Guest"));
        assert!(!differ(
            "01 - Somewhere Only We Know",
            "01. Somewhere Only We Know"
        ));
        assert!(!differ("Song (Live)", "Song [live]"));
        // A word inside another is not a marker: "Mixtape", "Edith".
        assert!(!differ("Mixtape", "Edith"));
    }
}
