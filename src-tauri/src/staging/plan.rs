//! The pure planner: what to do to a work directory (`classify`), which
//! releases it holds (`detect_releases`), and what to do with each release
//! (`plan`). No IO; the executors and the pipeline do the work.

use super::extract::ArchiveKind;
use super::sheet::{parse_cue, parse_eac_track_list, TrackSheet};
use super::{extension_lower, is_audio, is_lossless_audio, sanitize_component};
use crate::state::library_layout::{home_dir, is_compilation_folder, Home};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

/// One preparation step, derived from what is on disk in the work dir. The
/// pipeline applies steps until none applies, so nested archives converge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// `archive` is the first volume; `volumes` is the whole set, `archive`
    /// first, and is consumed together once extraction succeeds.
    Extract {
        archive: PathBuf,
        kind: ArchiveKind,
        volumes: Vec<PathBuf>,
    },
    ConvertSacd {
        iso: PathBuf,
    },
    /// `source` is the CUE or `.txt` the sheet came from; it is consumed with
    /// the image once no other step needs it.
    Split {
        image: PathBuf,
        sheet: TrackSheet,
        source: PathBuf,
        disc: Option<u32>,
    },
}

impl Step {
    pub fn input(&self) -> &Path {
        match self {
            Step::Extract { archive, .. } => archive,
            Step::ConvertSacd { iso } => iso,
            Step::Split { image, .. } => image,
        }
    }
}

fn disc_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:cd|disc|disk|dvd)[\s._-]*(\d{1,2})(?:[\s._-].*)?$")
            .expect("static regex")
    })
}

/// Disc number of a folder named like `CD1`, `Disc 2` or `Disk-3`.
pub fn disc_number(dir_name: &str) -> Option<u32> {
    disc_pattern()
        .captures(dir_name.trim())
        .and_then(|caps| caps[1].parse().ok())
}

fn dir_of(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new(""))
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_lowercase()
}

fn stem_lower(path: &Path) -> String {
    path.file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_lowercase()
}

/// The audio file in the cue's folder that a FILE entry points at. Cues often
/// name `X.wav` while the image on disk is `X.flac`, so the stem also matches.
/// A cue with one FILE whose image was renamed alongside it after ripping
/// (`Album.cue` beside `Album.wav`, still naming `Artist - Title.wav`) matches
/// by the cue's own stem; `sole_file` limits that to one-image sheets.
fn find_image<'a>(
    cue: &Path,
    file_entry: &str,
    sole_file: bool,
    files: &'a [PathBuf],
) -> Option<&'a PathBuf> {
    let wanted = file_entry.replace('\\', "/");
    let wanted = Path::new(wanted.rsplit('/').next().unwrap_or(&wanted)).to_path_buf();
    let dir = dir_of(cue);
    let candidates = || {
        files
            .iter()
            .filter(|f| dir_of(f) == dir && is_lossless_audio(f))
    };
    candidates()
        .find(|f| file_name_lower(f) == file_name_lower(&wanted))
        .or_else(|| candidates().find(|f| stem_lower(f) == stem_lower(&wanted)))
        .or_else(|| {
            sole_file
                .then(|| candidates().find(|f| stem_lower(f) == stem_lower(cue)))
                .flatten()
        })
}

fn disc_of(path: &Path) -> Option<u32> {
    dir_of(path)
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(disc_number)
}

/// Where a file sits in a split archive: which set it belongs to and its
/// position, the first volume lowest.
struct Volume {
    set: (PathBuf, String),
    order: u32,
    kind: ArchiveKind,
}

fn volume_patterns() -> &'static [(Regex, ArchiveKind, u32); 3] {
    static RE: OnceLock<[(Regex, ArchiveKind, u32); 3]> = OnceLock::new();
    RE.get_or_init(|| {
        let re = |pattern: &str| Regex::new(pattern).expect("static regex");
        [
            // `Album.part1.rar`, `Album.part01.rar`
            (re(r"^(.+)\.part(\d+)\.rar$"), ArchiveKind::Rar, 0),
            // `Album.7z.001`, `Album.zip.001`: 7z reads both, a zip crate cannot.
            (
                re(r"^(.+\.(?:7z|zip))\.(\d{3,})$"),
                ArchiveKind::SevenZip,
                0,
            ),
            // `Album.r00`, `Album.r01` follow `Album.rar`.
            (re(r"^(.+)\.r(\d{2,})$"), ArchiveKind::Rar, 1),
        ]
    })
}

/// Reads the volume position out of a file name, or treats an archive as the
/// only volume of its own set.
fn volume_of(file: &Path) -> Option<Volume> {
    let name = file_name_lower(file);
    let dir = dir_of(file).to_path_buf();
    for (index, (pattern, kind, offset)) in volume_patterns().iter().enumerate() {
        if let Some(caps) = pattern.captures(&name) {
            let number: u32 = caps[2].parse().ok()?;
            let stem = &caps[1];
            let set = match index {
                0 => format!("{stem}.part.rar"),
                1 => stem.to_string(),
                _ => format!("{stem}.rar"),
            };
            return Some(Volume {
                set: (dir, set),
                order: number + offset,
                kind: *kind,
            });
        }
    }
    ArchiveKind::detect(file).map(|kind| Volume {
        set: (dir, name),
        order: 0,
        kind,
    })
}

/// One extract step per archive, however many volumes it spans. Volumes after
/// the first are not archives of their own, so they never get a step.
fn extract_steps(files: &[PathBuf]) -> Vec<Step> {
    type Set<'a> = Vec<(u32, &'a PathBuf, ArchiveKind)>;
    let mut sets: BTreeMap<(PathBuf, String), Set> = BTreeMap::new();
    for file in files {
        if let Some(volume) = volume_of(file) {
            sets.entry(volume.set)
                .or_default()
                .push((volume.order, file, volume.kind));
        }
    }
    sets.into_values()
        .map(|mut volumes| {
            volumes.sort_by_key(|(order, path, _)| (*order, (*path).clone()));
            let (_, archive, kind) = volumes[0];
            Step::Extract {
                archive: archive.clone(),
                kind,
                volumes: volumes.iter().map(|(_, path, _)| (*path).clone()).collect(),
            }
        })
        .collect()
}

/// Derives the preparation steps for the files of a work dir.
///
/// `sidecars` maps each `.cue` and `.txt` path to its bytes. A CUE's FILE
/// entries become one split each (when they hold two or more tracks, since a
/// one-track file is already a track). Without a CUE, a folder whose only audio
/// file is a lossless image splits by the EAC track list beside it.
pub fn classify(files: &[PathBuf], sidecars: &BTreeMap<PathBuf, Vec<u8>>) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut claimed: BTreeSet<&PathBuf> = BTreeSet::new();

    steps.extend(extract_steps(files));
    for file in files.iter().filter(|f| extension_lower(f) == "iso") {
        steps.push(Step::ConvertSacd { iso: file.clone() });
    }

    for (path, bytes) in sidecars.iter().filter(|(p, _)| extension_lower(p) == "cue") {
        let Ok(cue) = parse_cue(bytes) else { continue };
        let sole_file = cue.files.len() == 1;
        for entry in cue.files.into_iter().filter(|f| f.sheet.tracks.len() >= 2) {
            let Some(image) = find_image(path, &entry.file, sole_file, files) else {
                continue;
            };
            if claimed.insert(image) {
                steps.push(Step::Split {
                    image: image.clone(),
                    sheet: entry.sheet,
                    source: path.clone(),
                    disc: disc_of(image),
                });
            }
        }
    }

    let dirs: BTreeSet<&Path> = files
        .iter()
        .filter(|f| is_lossless_audio(f))
        .map(|f| dir_of(f))
        .collect();
    for dir in dirs {
        let audio: Vec<&PathBuf> = files
            .iter()
            .filter(|f| dir_of(f) == dir && is_audio(f))
            .collect();
        let [image] = audio.as_slice() else { continue };
        if !is_lossless_audio(image) || claimed.contains(image) {
            continue;
        }
        let mut texts: Vec<&PathBuf> = sidecars
            .keys()
            .filter(|p| dir_of(p) == dir && extension_lower(p) == "txt")
            .collect();
        texts.sort_by_key(|p| stem_lower(p) != stem_lower(image));
        let parsed = texts.into_iter().find_map(|text| {
            parse_eac_track_list(&sidecars[text])
                .filter(|s| s.tracks.len() >= 2)
                .map(|sheet| (text, sheet))
        });
        if let Some((text, sheet)) = parsed {
            steps.push(Step::Split {
                image: (*image).clone(),
                sheet,
                source: text.clone(),
                disc: disc_of(image),
            });
        }
    }

    steps.sort_by(|a, b| a.input().cmp(b.input()));
    steps
}

/// Artist and album normalized for comparing editions: case, width,
/// punctuation, a leading year and edition decorations are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ReleaseKey {
    pub artist: String,
    pub album: String,
}

fn year_prefix() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^\s*(?:[\[(（【]\s*(?:19|20)\d{2}[^\])）】]*[\])）】]\s*[-_.]?\s*|(?:19|20)\d{2}(?:[.\-/]\d{1,2}){0,2}\s*[-_.–—]\s*)",
        )
        .expect("static regex")
    })
}

fn bracket_group() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\[(（【{]([^\])）】}]*)[\])）】}]").expect("static regex"))
}

fn edition_word() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)edition|remaster|deluxe|reissue|expanded|anniversary|sacd|dsd|flac|hi-?res|hdcd|mqa|\d+\s*bit|\d+(?:\.\d+)?\s*khz|japan|bonus|限定|重制|版|\b(?:cd|ape|wav|mono|stereo|ost)\b|^\s*(?:19|20)\d{2}\s*$",
        )
        .expect("static regex")
    })
}

fn trailing_edition() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)[\s._-]+(?:sacd|dsd\d*|flac|remaster(?:ed)?|hdcd)\s*$")
            .expect("static regex")
    })
}

fn fold(text: &str) -> String {
    text.nfkc()
        .collect::<String>()
        .to_lowercase()
        .replace('&', " and ")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn strip_edition_noise(album: &str) -> String {
    let mut text = album.trim().to_string();
    let stripped = year_prefix().replace(&text, "").into_owned();
    if !fold(&stripped).is_empty() {
        text = stripped;
    }
    text = bracket_group()
        .replace_all(&text, |caps: &regex::Captures| {
            if edition_word().is_match(&caps[1]) {
                String::new()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();
    loop {
        let next = trailing_edition().replace(&text, "").into_owned();
        if next == text || fold(&next).is_empty() {
            break;
        }
        text = next;
    }
    text
}

/// A compilation has one artist key whatever its tags or folder call it, so
/// "VA" and `Compilations` meet "Various Artists".
pub fn release_key(artist: &str, album: &str) -> ReleaseKey {
    let artist = if is_compilation_folder(artist) { "Various Artists" } else { artist };
    ReleaseKey {
        artist: fold(artist),
        album: fold(&strip_edition_noise(album)),
    }
}

/// Lossless beats lossy, then bit depth, then sample rate, then a rip log.
/// Field order is the comparison order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Quality {
    pub lossless: bool,
    pub bits: u16,
    pub sample_rate: u32,
    pub has_rip_log: bool,
}

impl Quality {
    /// As an operator compares editions: `16-bit/44.1 kHz with a rip log`.
    pub fn describe(&self) -> String {
        let format = if !self.lossless {
            "lossy".to_string()
        } else if self.bits == 0 || self.sample_rate == 0 {
            "lossless".to_string()
        } else {
            format!(
                "{}-bit/{} kHz",
                self.bits,
                f64::from(self.sample_rate) / 1000.0
            )
        };
        let log = if self.has_rip_log { "with" } else { "without" };
        format!("{format} {log} a rip log")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub dir: PathBuf,
    pub key: ReleaseKey,
    /// Display artist (the library folder name); `None` when nothing names one.
    pub artist: Option<String>,
    /// Release folder name used at the destination.
    pub folder: String,
    pub discs: u32,
    pub tracks: u32,
    pub quality: Quality,
}

/// An album already in the library, as the planner compares against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRelease {
    pub dir: PathBuf,
    pub tracks: u32,
    pub quality: Quality,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewReason {
    DuplicateTracklistsDiffer,
    DestinationExists,
    NoArtist,
    UnparseableTrackList,
    /// A locked archive waiting for the operator to type its password.
    PasswordRequired,
    /// Better than the edition the library already holds; replacing it is the
    /// operator's call.
    UpgradesLibrary,
    UnsupportedInput(String),
    /// Clean and importable, held because automatic import is off.
    ReadyToImport,
    /// A track is missing audio or cannot be decoded. Approving imports the
    /// release as it is.
    DamagedAudio,
    /// The release holds two copies of a track. Remove copies moves the worse
    /// ones aside; approving imports them all.
    DuplicateTracks,
    /// The same album as a copy the library or staging already holds. The
    /// operator chooses which copy stays; nothing moves until they do.
    DuplicateRelease,
    /// Found in the staging folder after the ledger that listed it was lost.
    /// What was decided about it is not known, so it is checked again, at the
    /// operator's word, before it can be approved.
    Recovered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Import {
        release: Release,
        dest: PathBuf,
    },
    Duplicate {
        release: Release,
        kept: PathBuf,
    },
    Review {
        release: Release,
        reason: ReviewReason,
        /// What the release was compared with, for the operator deciding.
        detail: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemStatus {
    Queued,
    Preparing,
    Review(ReviewReason),
    Failed(String),
    Imported { dest: PathBuf },
    Duplicate { kept: PathBuf },
}

/// What a scan learned about one audio file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioInfo {
    pub lossless: bool,
    pub bits: u16,
    pub sample_rate: u32,
    pub album_artist: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// The `DATE`/year tag as written; only a leading four-digit year is used.
    pub year: Option<String>,
}

/// A file found in a work dir; `audio` is set for audio files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFile {
    pub path: PathBuf,
    pub audio: Option<AudioInfo>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReleaseScan {
    pub releases: Vec<Release>,
    /// Folders the planner refuses to guess about, with the reason.
    pub review: Vec<(PathBuf, ReviewReason)>,
}

fn leading_year(date: &str) -> Option<&str> {
    let year = date.trim().get(..4)?;
    year.bytes().all(|b| b.is_ascii_digit()).then_some(year)
}

fn artist_title_split(folder: &str) -> Option<(String, String)> {
    let (artist, album) = folder.split_once(" - ")?;
    let numeric = artist
        .trim()
        .chars()
        .all(|c| c.is_ascii_digit() || "[]()（）. ".contains(c));
    (!numeric && !artist.trim().is_empty() && !album.trim().is_empty())
        .then(|| (artist.trim().to_string(), album.trim().to_string()))
}

/// Groups the audio of a work dir into releases.
///
/// A folder named `CD1`/`Disc 2` belongs to its parent, so a multi-disc set is
/// one release. The artist comes from tags, then the folder above the release,
/// then an `Artist - Album` folder name.
pub fn detect_releases(root: &Path, files: &[ScannedFile]) -> ReleaseScan {
    let release_dir_of = |audio_dir: &Path| -> PathBuf {
        let is_disc = audio_dir
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(disc_number)
            .is_some();
        match audio_dir.parent() {
            Some(parent) if is_disc && parent != root && parent.starts_with(root) => {
                parent.to_path_buf()
            }
            _ => audio_dir.to_path_buf(),
        }
    };

    let mut groups: BTreeMap<PathBuf, Vec<&ScannedFile>> = BTreeMap::new();
    for file in files.iter().filter(|f| f.audio.is_some()) {
        groups
            .entry(release_dir_of(dir_of(&file.path)))
            .or_default()
            .push(file);
    }

    let mut scan = ReleaseScan::default();
    for (dir, mut tracks) in groups {
        tracks.sort_by(|a, b| a.path.cmp(&b.path));
        let in_release = |f: &&ScannedFile| f.path.starts_with(&dir);

        // A lone lossless image beside a CUE that the pipeline could not split
        // is an unsplit album, not a one-track release.
        let unsplit_image = tracks.len() == 1
            && tracks[0].audio.as_ref().is_some_and(|a| a.lossless)
            && files.iter().any(|f| {
                dir_of(&f.path) == dir_of(&tracks[0].path) && extension_lower(&f.path) == "cue"
            });
        if unsplit_image {
            scan.review.push((dir, ReviewReason::UnparseableTrackList));
            continue;
        }

        let infos: Vec<&AudioInfo> = tracks.iter().filter_map(|f| f.audio.as_ref()).collect();
        let audio_dirs: HashSet<&Path> = tracks.iter().map(|f| dir_of(&f.path)).collect();
        let has_rip_log = files.iter().filter(in_release).any(|f| {
            extension_lower(&f.path) == "log"
                && (dir_of(&f.path) == dir || audio_dirs.contains(dir_of(&f.path)))
        });
        let quality = Quality {
            lossless: infos.iter().all(|a| a.lossless),
            bits: infos.iter().map(|a| a.bits).min().unwrap_or(0),
            sample_rate: infos.iter().map(|a| a.sample_rate).min().unwrap_or(0),
            has_rip_log,
        };

        let folder = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("release")
            .to_string();
        let tag_artist = infos
            .iter()
            .find_map(|a| a.album_artist.clone().or_else(|| a.artist.clone()));
        let parent_artist = dir
            .parent()
            .filter(|p| *p != root && p.starts_with(root))
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(str::to_string);
        let folder_split = artist_title_split(&folder);
        let artist = tag_artist
            .or(parent_artist)
            .or_else(|| folder_split.as_ref().map(|(a, _)| a.clone()));
        let tag_album = infos.iter().find_map(|a| a.album.clone());
        let album = tag_album
            .clone()
            .or_else(|| folder_split.map(|(_, album)| album))
            .unwrap_or_else(|| folder.clone());
        let key = release_key(artist.as_deref().unwrap_or(""), &album);
        // A tagged release is filed by what it is, not by what the download was called.
        let folder = match tag_album {
            Some(album) => match infos
                .iter()
                .find_map(|a| a.year.as_deref().and_then(leading_year))
            {
                Some(year) => format!("{year} - {album}"),
                None => album,
            },
            None => folder,
        };

        scan.releases.push(Release {
            dir,
            key,
            artist,
            folder,
            discs: u32::try_from(audio_dirs.len()).unwrap_or(u32::MAX),
            tracks: u32::try_from(tracks.len()).unwrap_or(u32::MAX),
            quality,
        });
    }
    scan
}

/// Where a release of `artist` goes in the library rooted at `target`.
pub fn destination(target: &Path, artist: &str, folder: &str) -> PathBuf {
    home_dir(target, Home::of(artist)).join(sanitize_component(folder))
}

/// Decides what to do with each release, in input order.
///
/// Same key and same track count: the better [`Quality`] imports and the rest
/// are parked as duplicates (ties keep the first path). Same key with
/// differing track counts is a judgment call, so it waits for review. Against
/// an album the library holds, an edition no better is parked and a better one
/// waits for review, since replacing the library copy is the operator's call.
pub fn plan(
    releases: Vec<Release>,
    library: &HashMap<ReleaseKey, LibraryRelease>,
    target: &Path,
) -> Vec<Decision> {
    let mut by_key: HashMap<&ReleaseKey, Vec<usize>> = HashMap::new();
    for (index, release) in releases.iter().enumerate() {
        by_key.entry(&release.key).or_default().push(index);
    }
    let dest_of = |release: &Release| -> Option<PathBuf> {
        let artist = release.artist.as_deref()?;
        Some(destination(target, artist, &release.folder))
    };
    let review = |release: &Release, reason, detail| Decision::Review {
        release: release.clone(),
        reason,
        detail,
    };

    let mut decisions: Vec<Option<Decision>> = vec![None; releases.len()];
    for indexes in by_key.values() {
        let group: Vec<&Release> = indexes.iter().map(|&i| &releases[i]).collect();
        if let (false, Some(held)) = (group[0].key.artist.is_empty(), library.get(&group[0].key)) {
            for &i in indexes {
                let release = &releases[i];
                let held_at = held.dir.display();
                decisions[i] = Some(if release.tracks != held.tracks {
                    review(
                        release,
                        ReviewReason::DuplicateTracklistsDiffer,
                        format!(
                            "The library copy at {held_at} has {} tracks; this one has {}.",
                            held.tracks, release.tracks
                        ),
                    )
                } else if release.quality > held.quality {
                    review(
                        release,
                        ReviewReason::UpgradesLibrary,
                        format!(
                            "The library copy at {held_at} is {}; this one is {}.",
                            held.quality.describe(),
                            release.quality.describe()
                        ),
                    )
                } else {
                    Decision::Duplicate {
                        release: release.clone(),
                        kept: held.dir.clone(),
                    }
                });
            }
            continue;
        }
        let reason = if group[0].artist.is_none() || group[0].key.artist.is_empty() {
            Some(ReviewReason::NoArtist)
        } else if group.iter().any(|r| r.tracks != group[0].tracks) {
            Some(ReviewReason::DuplicateTracklistsDiffer)
        } else {
            None
        };
        if let Some(reason) = reason {
            for &i in indexes {
                let release = &releases[i];
                let detail = if reason == ReviewReason::NoArtist {
                    format!(
                        "No artist tag, and the folder \"{}\" does not name one.",
                        release.folder
                    )
                } else {
                    let others: Vec<String> = indexes
                        .iter()
                        .filter(|&&other| other != i)
                        .map(|&other| {
                            format!(
                                "{} ({} tracks)",
                                releases[other].folder, releases[other].tracks
                            )
                        })
                        .collect();
                    format!(
                        "Other editions: {}; this one has {} tracks.",
                        others.join(", "),
                        release.tracks
                    )
                };
                decisions[i] = Some(review(release, reason.clone(), detail));
            }
            continue;
        }
        let winner = *indexes
            .iter()
            .min_by(|&&a, &&b| {
                releases[b]
                    .quality
                    .cmp(&releases[a].quality)
                    .then_with(|| releases[a].dir.cmp(&releases[b].dir))
            })
            .expect("group is non-empty");
        for &i in indexes {
            decisions[i] = Some(if i == winner {
                Decision::Import {
                    release: releases[i].clone(),
                    dest: dest_of(&releases[i]).expect("artist checked"),
                }
            } else {
                Decision::Duplicate {
                    release: releases[i].clone(),
                    kept: releases[winner].dir.clone(),
                }
            });
        }
    }
    decisions
        .into_iter()
        .map(|d| d.expect("every release decided"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    fn side(entries: &[(&str, &str)]) -> BTreeMap<PathBuf, Vec<u8>> {
        entries
            .iter()
            .map(|(k, v)| (p(k), v.as_bytes().to_vec()))
            .collect()
    }

    const CUE: &str = "FILE \"Faith.wav\" WAVE\n TRACK 01 AUDIO\n  TITLE \"A\"\n  INDEX 01 00:00:00\n TRACK 02 AUDIO\n  TITLE \"B\"\n  INDEX 01 03:00:00\n";
    const TXT: &str = "CD: G - Faith\n01. A [0:03:00.00]\n02. B [0:04:00.00]\n";

    #[test]
    fn archives_and_isos_become_steps_in_path_order() {
        let files = [
            p("w/b.rar"),
            p("w/a.zip"),
            p("w/Disc/X.iso"),
            p("w/cover.jpg"),
        ];
        let steps = classify(&files, &BTreeMap::new());
        assert_eq!(
            steps,
            [
                Step::ConvertSacd {
                    iso: p("w/Disc/X.iso")
                },
                Step::Extract {
                    archive: p("w/a.zip"),
                    kind: ArchiveKind::Zip,
                    volumes: vec![p("w/a.zip")],
                },
                Step::Extract {
                    archive: p("w/b.rar"),
                    kind: ArchiveKind::Rar,
                    volumes: vec![p("w/b.rar")],
                },
            ]
        );
    }

    #[test]
    fn the_volumes_of_a_split_archive_are_one_extract_of_the_first_volume() {
        // Each volume used to be its own step, so extracting part1 consumed it
        // before part2 ran and the set could never finish.
        let files = [
            p("w/A.part2.rar"),
            p("w/A.part10.rar"),
            p("w/A.part1.rar"),
            p("w/B.r01"),
            p("w/B.rar"),
            p("w/B.r00"),
            p("w/C.7z.002"),
            p("w/C.7z.001"),
            p("w/D.zip.001"),
            p("w/D.zip.002"),
            p("w/E.rar"),
            p("w/x/A.part1.rar"),
            p("w/cover.jpg"),
        ];
        let steps = classify(&files, &BTreeMap::new());
        let extracts: Vec<(&PathBuf, ArchiveKind, &Vec<PathBuf>)> = steps
            .iter()
            .map(|step| match step {
                Step::Extract {
                    archive,
                    kind,
                    volumes,
                } => (archive, *kind, volumes),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            extracts,
            [
                (
                    &p("w/A.part1.rar"),
                    ArchiveKind::Rar,
                    &vec![p("w/A.part1.rar"), p("w/A.part2.rar"), p("w/A.part10.rar")]
                ),
                (
                    &p("w/B.rar"),
                    ArchiveKind::Rar,
                    &vec![p("w/B.rar"), p("w/B.r00"), p("w/B.r01")]
                ),
                (
                    &p("w/C.7z.001"),
                    ArchiveKind::SevenZip,
                    &vec![p("w/C.7z.001"), p("w/C.7z.002")]
                ),
                (
                    &p("w/D.zip.001"),
                    ArchiveKind::SevenZip,
                    &vec![p("w/D.zip.001"), p("w/D.zip.002")]
                ),
                (&p("w/E.rar"), ArchiveKind::Rar, &vec![p("w/E.rar")]),
                (
                    &p("w/x/A.part1.rar"),
                    ArchiveKind::Rar,
                    &vec![p("w/x/A.part1.rar")]
                ),
            ],
            "sets in different folders stay separate, and a lone volume is its own set"
        );
    }

    #[test]
    fn cue_matches_its_image_by_stem_when_the_extension_differs() {
        let files = [p("w/CD1/Faith.flac"), p("w/CD1/Faith.cue")];
        let steps = classify(&files, &side(&[("w/CD1/Faith.cue", CUE)]));
        let [Step::Split {
            image,
            sheet,
            source,
            disc,
        }] = steps.as_slice()
        else {
            panic!("{steps:?}")
        };
        assert_eq!(
            (image, source, *disc),
            (&p("w/CD1/Faith.flac"), &p("w/CD1/Faith.cue"), Some(1))
        );
        assert_eq!(sheet.tracks.len(), 2);
    }

    #[test]
    fn eac_txt_splits_a_lone_image_only_when_it_lists_two_or_more_tracks() {
        let files = [
            p("w/1987 - Faith/Faith.flac"),
            p("w/1987 - Faith/Faith.txt"),
        ];
        let steps = classify(&files, &side(&[("w/1987 - Faith/Faith.txt", TXT)]));
        assert!(
            matches!(steps.as_slice(), [Step::Split { source, .. }] if source == &p("w/1987 - Faith/Faith.txt"))
        );

        let one_track = side(&[("w/1987 - Faith/Faith.txt", "01. A [0:03:00.00]\n")]);
        assert!(
            classify(&files, &one_track).is_empty(),
            "a one-track list is not an album image"
        );
        let ad = side(&[(
            "w/1987 - Faith/a_notice.txt",
            "download more at example.com",
        )]);
        assert!(classify(
            &[
                p("w/1987 - Faith/Faith.flac"),
                p("w/1987 - Faith/a_notice.txt")
            ],
            &ad
        )
        .is_empty());
    }

    #[test]
    fn already_split_folders_with_a_cue_or_txt_are_left_alone() {
        let files = [
            p("w/a/01.flac"),
            p("w/a/02.flac"),
            p("w/a/a.cue"),
            p("w/a/a.txt"),
        ];
        // The cue's FILE has one track starting at 0: a per-track file, not an image.
        let per_track = "FILE \"01.flac\" WAVE\n TRACK 01 AUDIO\n  INDEX 01 00:00:00\nFILE \"02.flac\" WAVE\n TRACK 02 AUDIO\n  INDEX 01 00:00:00\n";
        let steps = classify(
            &files,
            &side(&[("w/a/a.cue", per_track), ("w/a/a.txt", TXT)]),
        );
        assert!(steps.is_empty(), "{steps:?}");
    }

    #[test]
    fn multi_file_cue_yields_one_split_per_image_that_has_several_tracks() {
        let cue = "FILE \"d1.flac\" WAVE\n TRACK 01 AUDIO\n  INDEX 01 00:00:00\n TRACK 02 AUDIO\n  INDEX 01 02:00:00\nFILE \"d2.flac\" WAVE\n TRACK 03 AUDIO\n  INDEX 01 00:00:00\n TRACK 04 AUDIO\n  INDEX 01 02:00:00\n";
        let files = [p("w/d1.flac"), p("w/d2.flac"), p("w/x.cue")];
        let steps = classify(&files, &side(&[("w/x.cue", cue)]));
        assert_eq!(steps.len(), 2);
        assert!(steps
            .iter()
            .all(|s| matches!(s, Step::Split { source, .. } if source == &p("w/x.cue"))));
    }

    #[test]
    fn disc_folder_names() {
        for (name, disc) in [
            ("CD1", 1),
            ("cd 2", 2),
            ("Disc 3", 3),
            ("Disk-4", 4),
            ("CD1 - Live", 1),
        ] {
            assert_eq!(disc_number(name), Some(disc), "{name}");
        }
        for name in ["Scans", "Discography", "CDs", "1987 - Faith"] {
            assert_eq!(disc_number(name), None, "{name}");
        }
    }

    #[test]
    fn editions_of_one_album_share_a_key() {
        let base = release_key("George Michael", "Faith");
        for album in [
            "1987 - Faith",
            "Faith (Remastered)",
            "Faith [SACD]",
            "Faith SACD",
            "【1987】Faith",
            "FAITH",
            "[1987] Faith [24bit-96kHz]",
            "Faith (1987)",
            "Ｆａｉｔｈ",
        ] {
            assert_eq!(release_key("george michael", album), base, "{album}");
        }
        assert_eq!(
            release_key("X", "Ladies & Gentlemen"),
            release_key("X", "Ladies and Gentlemen")
        );
    }

    #[test]
    fn distinct_albums_and_meaningful_parentheses_keep_distinct_keys() {
        assert_ne!(
            release_key("A", "Faith"),
            release_key("A", "Listen Without Prejudice")
        );
        assert_ne!(
            release_key("A", "Songs (Part 2)"),
            release_key("A", "Songs")
        );
        assert_ne!(release_key("A", "Faith"), release_key("B", "Faith"));
        assert_ne!(
            release_key("A", "1984"),
            release_key("A", ""),
            "a year-only title is not stripped to nothing"
        );
        assert_eq!(release_key("周杰伦", "七里香").album, "七里香");
    }

    fn lossless(bits: u16, rate: u32) -> AudioInfo {
        AudioInfo {
            lossless: true,
            bits,
            sample_rate: rate,
            ..Default::default()
        }
    }

    fn audio(path: &str, info: AudioInfo) -> ScannedFile {
        ScannedFile {
            path: p(path),
            audio: Some(info),
        }
    }

    fn plain(path: &str) -> ScannedFile {
        ScannedFile {
            path: p(path),
            audio: None,
        }
    }

    #[test]
    fn multi_disc_folders_make_one_release_with_the_artist_from_the_folder_above() {
        let mut files = vec![plain(
            "/w/George Michael/1998 - Ladies & Gentlemen/CD1/rip.log",
        )];
        for disc in ["CD1", "CD2"] {
            for n in 1..=3 {
                files.push(audio(
                    &format!("/w/George Michael/1998 - Ladies & Gentlemen/{disc}/0{n}.flac"),
                    lossless(16, 44_100),
                ));
            }
        }
        files.push(plain(
            "/w/George Michael/1998 - Ladies & Gentlemen/Scans/front.jpg",
        ));
        let scan = detect_releases(Path::new("/w"), &files);
        let [release] = scan.releases.as_slice() else {
            panic!("{scan:?}")
        };
        assert_eq!(
            release.dir,
            p("/w/George Michael/1998 - Ladies & Gentlemen")
        );
        assert_eq!((release.discs, release.tracks), (2, 6));
        assert_eq!(release.artist.as_deref(), Some("George Michael"));
        assert_eq!(release.folder, "1998 - Ladies & Gentlemen");
        assert!(release.quality.has_rip_log);
        assert_eq!(
            release.key,
            release_key("George Michael", "Ladies and Gentlemen")
        );
    }

    #[test]
    fn tags_win_over_folders_and_a_top_level_folder_can_name_artist_and_album() {
        let tagged = AudioInfo {
            album_artist: Some("Tamaki Koji".into()),
            album: Some("Hanabira".into()),
            ..lossless(24, 88_200)
        };
        let scan = detect_releases(Path::new("/w"), &[audio("/w/junk/x/01.flac", tagged)]);
        assert_eq!(scan.releases[0].artist.as_deref(), Some("Tamaki Koji"));
        assert_eq!(scan.releases[0].key, release_key("tamaki koji", "hanabira"));

        let scan = detect_releases(
            Path::new("/w"),
            &[audio(
                "/w/Artist - Album (2001) [FLAC]/01.flac",
                lossless(16, 44_100),
            )],
        );
        assert_eq!(scan.releases[0].artist.as_deref(), Some("Artist"));
        assert_eq!(scan.releases[0].key, release_key("Artist", "Album"));

        let scan = detect_releases(
            Path::new("/w"),
            &[audio("/w/1987 - Faith/01.flac", lossless(16, 44_100))],
        );
        assert_eq!(scan.releases[0].artist, None, "a year is not an artist");
    }

    #[test]
    fn an_image_renamed_with_its_cue_after_ripping_still_splits() {
        // EAC wrote FILE "<artist> - <title>.wav"; the ripper renamed the cue
        // and the image together and never edited the sheet.
        let cue = "FILE \"Unknown - Unknown.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 03:00:00\n";
        let files = [p("w/Let Go/Let Go.wav"), p("w/Let Go/Let Go.cue")];
        let steps = classify(&files, &side(&[("w/Let Go/Let Go.cue", cue)]));
        let [Step::Split { image, .. }] = steps.as_slice() else {
            panic!("{steps:?}")
        };
        assert_eq!(image, &p("w/Let Go/Let Go.wav"));

        // A different name beside the cue is not assumed to be its image.
        let files = [p("w/Other/Song.wav"), p("w/Other/Let Go.cue")];
        let steps = classify(&files, &side(&[("w/Other/Let Go.cue", cue)]));
        assert!(steps.is_empty(), "{steps:?}");
    }

    #[test]
    fn a_lone_image_beside_an_unusable_cue_goes_to_review_not_import() {
        let files = [
            audio("/w/Artist/Album/Album.flac", lossless(16, 44_100)),
            plain("/w/Artist/Album/Album.cue"),
        ];
        let scan = detect_releases(Path::new("/w"), &files);
        assert!(scan.releases.is_empty());
        assert_eq!(
            scan.review,
            [(p("/w/Artist/Album"), ReviewReason::UnparseableTrackList)]
        );
        // A single track with no cue is just a single.
        let scan = detect_releases(
            Path::new("/w"),
            &[audio("/w/Artist/Single/Song.flac", lossless(16, 44_100))],
        );
        assert_eq!(scan.releases.len(), 1);
    }

    fn release(
        dir: &str,
        artist: Option<&str>,
        album: &str,
        tracks: u32,
        quality: Quality,
    ) -> Release {
        Release {
            dir: p(dir),
            key: release_key(artist.unwrap_or(""), album),
            artist: artist.map(str::to_string),
            folder: dir.rsplit('/').next().unwrap().to_string(),
            discs: 1,
            tracks,
            quality,
        }
    }

    fn q(lossless: bool, bits: u16, rate: u32, log: bool) -> Quality {
        Quality {
            lossless,
            bits,
            sample_rate: rate,
            has_rip_log: log,
        }
    }

    #[test]
    fn quality_orders_lossless_then_bits_then_rate_then_log() {
        assert!(q(true, 16, 44_100, false) > q(false, 24, 96_000, true));
        assert!(q(true, 24, 44_100, false) > q(true, 16, 96_000, true));
        assert!(q(true, 16, 96_000, false) > q(true, 16, 44_100, true));
        assert!(q(true, 16, 44_100, true) > q(true, 16, 44_100, false));
    }

    #[test]
    fn same_tracklist_keeps_the_best_edition_and_parks_the_rest() {
        let releases = vec![
            release(
                "/w/a/Faith [FLAC]",
                Some("George Michael"),
                "Faith [FLAC]",
                10,
                q(true, 16, 44_100, false),
            ),
            release(
                "/w/b/Faith SACD",
                Some("George Michael"),
                "Faith SACD",
                10,
                q(true, 24, 88_200, false),
            ),
            release(
                "/w/c/Faith (mp3)",
                Some("George Michael"),
                "Faith",
                10,
                q(false, 16, 44_100, false),
            ),
        ];
        let decisions = plan(releases, &HashMap::new(), Path::new("/lib"));
        assert!(
            matches!(&decisions[1], Decision::Import { dest, .. } if dest == &p("/lib/George Michael/Faith SACD"))
        );
        assert!(
            matches!(&decisions[0], Decision::Duplicate { kept, .. } if kept == &p("/w/b/Faith SACD"))
        );
        assert!(
            matches!(&decisions[2], Decision::Duplicate { kept, .. } if kept == &p("/w/b/Faith SACD"))
        );
    }

    // Approved moves put compilations here too. Two homes for them would split
    // the library, whatever the tags call the artist.
    #[test]
    fn a_compilation_is_filed_under_compilations() {
        for (artist, home) in [
            ("Various Artists", "Compilations"),
            ("VA", "Compilations"),
            ("Various", "Compilations"),
            ("AC/DC", "AC_DC"),
            ("Various Cruelties", "Various Cruelties"),
        ] {
            let incoming = release("/w/Mix", Some(artist), "Mix", 10, q(true, 16, 44_100, false));
            let decisions = plan(vec![incoming], &HashMap::new(), Path::new("/lib"));
            assert!(
                matches!(&decisions[0], Decision::Import { dest, .. } if *dest == p("/lib").join(home).join("Mix")),
                "{artist}: {decisions:?}"
            );
        }
    }

    #[test]
    fn identical_quality_keeps_the_first_path() {
        let releases = vec![
            release(
                "/w/z/Faith",
                Some("G"),
                "Faith",
                10,
                q(true, 16, 44_100, true),
            ),
            release(
                "/w/a/Faith",
                Some("G"),
                "Faith",
                10,
                q(true, 16, 44_100, true),
            ),
        ];
        let decisions = plan(releases, &HashMap::new(), Path::new("/lib"));
        assert!(matches!(&decisions[1], Decision::Import { .. }));
        assert!(
            matches!(&decisions[0], Decision::Duplicate { kept, .. } if kept == &p("/w/a/Faith"))
        );
    }

    #[test]
    fn differing_track_counts_wait_for_a_human_instead_of_guessing() {
        let releases = vec![
            release(
                "/w/a/Faith",
                Some("G"),
                "Faith",
                10,
                q(true, 16, 44_100, false),
            ),
            release(
                "/w/b/Faith deluxe",
                Some("G"),
                "Faith (Deluxe Edition)",
                14,
                q(true, 16, 44_100, false),
            ),
        ];
        let decisions = plan(releases, &HashMap::new(), Path::new("/lib"));
        assert!(decisions.iter().all(|d| matches!(
            d,
            Decision::Review {
                reason: ReviewReason::DuplicateTracklistsDiffer,
                ..
            }
        )));
    }

    #[test]
    fn an_edition_the_library_already_holds_is_parked_unless_it_is_an_upgrade() {
        let kept = p("/lib/George Michael/1987 - Faith");
        let library = HashMap::from([(
            release_key("George Michael", "Faith"),
            LibraryRelease {
                dir: kept.clone(),
                tracks: 10,
                quality: q(true, 16, 44_100, true),
            },
        )]);
        let faith = |dir: &str, tracks, quality| {
            release(dir, Some("George Michael"), "Faith", tracks, quality)
        };
        let decide = |r: Release| plan(vec![r], &library, Path::new("/lib")).remove(0);

        // A second download of what the library holds never imports beside it.
        for same_or_worse in [
            q(true, 16, 44_100, true),
            q(true, 16, 44_100, false),
            q(false, 0, 44_100, false),
        ] {
            assert!(
                matches!(decide(faith("/w/a/Faith (web rip)", 10, same_or_worse)), Decision::Duplicate { kept: k, .. } if k == kept)
            );
        }
        // A better edition may replace the library copy, which only a person decides.
        assert!(matches!(
            decide(faith("/w/b/Faith [SACD]", 10, q(true, 24, 88_200, false))),
            Decision::Review {
                reason: ReviewReason::UpgradesLibrary,
                ..
            }
        ));
        assert!(matches!(
            decide(faith("/w/c/Faith (Deluxe)", 14, q(true, 16, 44_100, false))),
            Decision::Review {
                reason: ReviewReason::DuplicateTracklistsDiffer,
                ..
            }
        ));
        assert!(matches!(
            decide(release(
                "/w/d/Unknown",
                None,
                "Unknown",
                3,
                q(true, 16, 44_100, false)
            )),
            Decision::Review {
                reason: ReviewReason::NoArtist,
                ..
            }
        ));
        assert!(matches!(
            decide(release(
                "/w/e/Other",
                Some("Someone"),
                "Other",
                3,
                q(true, 16, 44_100, false)
            )),
            Decision::Import { .. }
        ));
    }

    #[test]
    fn a_release_that_waits_says_what_it_was_compared_with() {
        let library = HashMap::from([(
            release_key("George Michael", "Faith"),
            LibraryRelease {
                dir: p("/lib/George Michael/1987 - Faith"),
                tracks: 11,
                quality: q(true, 16, 44_100, false),
            },
        )]);
        let detail_of = |decision: Decision| match decision {
            Decision::Review { detail, .. } => detail,
            other => panic!("{other:?}"),
        };
        let gm = |dir: &str, tracks, quality| {
            release(dir, Some("George Michael"), "Faith", tracks, quality)
        };

        let upgrade = detail_of(
            plan(
                vec![gm("/w/a/Faith [EAC]", 11, q(true, 16, 44_100, true))],
                &library,
                Path::new("/lib"),
            )
            .remove(0),
        );
        assert!(
            upgrade.contains("/lib/George Michael/1987 - Faith"),
            "{upgrade}"
        );
        assert!(
            upgrade.contains("16-bit/44.1 kHz without a rip log"),
            "{upgrade}"
        );
        assert!(
            upgrade.contains("16-bit/44.1 kHz with a rip log"),
            "{upgrade}"
        );

        let longer = detail_of(
            plan(
                vec![gm("/w/b/Faith (Deluxe)", 14, q(true, 24, 96_000, false))],
                &library,
                Path::new("/lib"),
            )
            .remove(0),
        );
        assert!(
            longer.contains("has 11 tracks") && longer.contains("this one has 14"),
            "{longer}"
        );

        let pair = plan(
            vec![
                gm("/w/c/Faith", 10, q(true, 16, 44_100, false)),
                gm("/w/d/Faith Deluxe", 12, q(true, 16, 44_100, false)),
            ],
            &HashMap::new(),
            Path::new("/lib"),
        );
        let first = detail_of(pair[0].clone());
        assert!(
            first.contains("Faith Deluxe (12 tracks)") && first.contains("this one has 10"),
            "{first}"
        );

        let nameless = detail_of(
            plan(
                vec![release(
                    "/w/e/Track 01",
                    None,
                    "Track 01",
                    3,
                    q(true, 16, 44_100, false),
                )],
                &HashMap::new(),
                Path::new("/lib"),
            )
            .remove(0),
        );
        assert!(nameless.contains("Track 01"), "{nameless}");
    }

    #[test]
    fn a_tagged_release_is_filed_under_its_year_and_album_not_the_download_name() {
        let tagged = AudioInfo {
            album_artist: Some("George Michael".into()),
            album: Some("Faith".into()),
            year: Some("1987-10-30".into()),
            ..lossless(16, 44_100)
        };
        let scan = detect_releases(
            Path::new("/w"),
            &[audio("/w/Faith (web rip)/01.flac", tagged.clone())],
        );
        assert_eq!(scan.releases[0].folder, "1987 - Faith");
        let undated = AudioInfo {
            year: None,
            ..tagged
        };
        let scan = detect_releases(
            Path::new("/w"),
            &[audio("/w/George Michael - Faith [EAC]/01.flac", undated)],
        );
        assert_eq!(scan.releases[0].folder, "Faith");
    }

    #[test]
    fn destination_components_are_sanitized() {
        let releases = vec![release(
            "/w/AC:DC/Back In Black",
            Some("AC/DC"),
            "Back In Black",
            10,
            q(true, 16, 44_100, false),
        )];
        let decisions = plan(releases, &HashMap::new(), Path::new("/lib"));
        assert!(
            matches!(&decisions[0], Decision::Import { dest, .. } if dest == &p("/lib/AC_DC/Back In Black"))
        );
    }
}
