//! Track lists that describe a single-file album image: CUE sheets and EAC
//! `.txt` track listings. Pure: bytes in, types out.

use super::{Result, StagingError};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub const FRAMES_PER_SECOND: u64 = 75;

/// A position on a CD, counted in 1/75 s frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CdTime(pub u64);

impl CdTime {
    pub fn from_msf(minutes: u64, seconds: u64, frames: u64) -> Self {
        Self((minutes * 60 + seconds) * FRAMES_PER_SECOND + frames)
    }

    /// Sample offset of this position in a stream of `sample_rate` Hz. Integer
    /// floor, so consecutive tracks share boundaries and nothing is lost.
    pub fn to_samples(self, sample_rate: u32) -> u64 {
        self.0 * u64::from(sample_rate) / FRAMES_PER_SECOND
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetTrack {
    pub number: u32,
    pub title: Option<String>,
    pub performer: Option<String>,
    /// INDEX 01: where the track's audio starts. A pregap (INDEX 00) belongs
    /// to the previous track.
    pub start: CdTime,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackSheet {
    pub album: Option<String>,
    pub performer: Option<String>,
    pub date: Option<String>,
    pub genre: Option<String>,
    /// Tracks in the whole release; larger than `tracks.len()` when a CUE
    /// splits its tracks over several FILE entries.
    pub track_total: u32,
    pub tracks: Vec<SheetTrack>,
}

/// One FILE entry of a CUE sheet with the tracks stored in that file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueFile {
    pub file: String,
    pub sheet: TrackSheet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueSheet {
    pub files: Vec<CueFile>,
}

/// Decodes text of unknown encoding: BOM, then UTF-8, then a statistical guess
/// (GBK, Big5 and Shift-JIS sheets are common).
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some((encoding, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[bom_len..])
            .0
            .into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    detector
        .guess(None, chardetng::Utf8Detection::Allow)
        .decode_without_bom_handling(bytes)
        .0
        .into_owned()
}

fn quoted_or_rest(rest: &str) -> String {
    let rest = rest.trim();
    if let Some(stripped) = rest.strip_prefix('"') {
        return match stripped.find('"') {
            Some(end) => stripped[..end].to_string(),
            None => stripped.to_string(),
        };
    }
    rest.to_string()
}

fn non_empty(text: String) -> Option<String> {
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// What a ripper writes when it found no metadata: "Unknown Artist",
/// "未知标题", "Track01", "Track 2". None of it names anything.
fn is_placeholder(text: &str) -> bool {
    const NAMES: [&str; 8] = [
        "unknown artist",
        "unknown title",
        "unknown album",
        "未知艺术家",
        "未知藝術家",
        "未知标题",
        "未知標題",
        "未知专辑",
    ];
    let folded = text.trim().to_lowercase();
    let numbered = folded
        .strip_prefix("track")
        .map(|rest| rest.trim_start())
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()));
    numbered || NAMES.contains(&folded.as_str())
}

fn parse_index_time(text: &str) -> Option<CdTime> {
    let mut parts = text.trim().split(':');
    let minutes = parts.next()?.parse().ok()?;
    let seconds = parts.next()?.parse().ok()?;
    let frames = parts.next()?.parse().ok()?;
    parts
        .next()
        .is_none()
        .then(|| CdTime::from_msf(minutes, seconds, frames))
}

/// Parses a CUE sheet. Each FILE entry becomes its own [`CueFile`] because each
/// file is a separate image whose INDEX times restart at zero.
pub fn parse_cue(bytes: &[u8]) -> Result<CueSheet> {
    let text = decode_text(bytes);
    let mut album = SheetHeader::default();
    let mut files: Vec<(String, Vec<SheetTrack>)> = Vec::new();
    // `None` outside any TRACK, `Some(is_audio)` inside one.
    let mut in_track: Option<bool> = None;
    let mut current: Option<SheetTrack> = None;
    let mut total_tracks = 0u32;

    let flush = |track: &mut Option<SheetTrack>,
                 files: &mut Vec<(String, Vec<SheetTrack>)>|
     -> Result<()> {
        if let Some(track) = track.take() {
            files
                .last_mut()
                .ok_or_else(|| StagingError::Sheet("TRACK before FILE".into()))?
                .1
                .push(track);
        }
        Ok(())
    };

    for line in text.lines() {
        let line = line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match command.to_ascii_uppercase().as_str() {
            "FILE" => {
                flush(&mut current, &mut files)?;
                in_track = None;
                // `FILE "name" WAVE`: the type word follows the quoted name.
                let name = if rest.trim_start().starts_with('"') {
                    quoted_or_rest(rest)
                } else {
                    rest.trim()
                        .rsplit_once(char::is_whitespace)
                        .map_or(rest, |(name, _)| name)
                        .trim()
                        .to_string()
                };
                files.push((name, Vec::new()));
            }
            "TRACK" => {
                flush(&mut current, &mut files)?;
                let mut words = rest.split_whitespace();
                let number = words.next().and_then(|n| n.parse::<u32>().ok());
                let audio = words
                    .next()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("AUDIO"));
                in_track = Some(audio);
                if audio {
                    let number = number
                        .ok_or_else(|| StagingError::Sheet(format!("bad TRACK line: {line}")))?;
                    total_tracks += 1;
                    current = Some(SheetTrack {
                        number,
                        title: None,
                        performer: None,
                        start: CdTime(u64::MAX),
                    });
                }
            }
            "TITLE" | "PERFORMER" => {
                let value = non_empty(quoted_or_rest(rest)).filter(|v| !is_placeholder(v));
                match (&mut current, in_track) {
                    (Some(track), _) if command.eq_ignore_ascii_case("TITLE") => {
                        track.title = value
                    }
                    (Some(track), _) => track.performer = value,
                    (None, None) if command.eq_ignore_ascii_case("TITLE") => album.album = value,
                    (None, None) => album.performer = value,
                    (None, Some(_)) => {}
                }
            }
            "REM" => {
                let (key, value) = rest
                    .trim()
                    .split_once(char::is_whitespace)
                    .unwrap_or((rest.trim(), ""));
                let value = non_empty(quoted_or_rest(value));
                match key.to_ascii_uppercase().as_str() {
                    "DATE" => album.date = value,
                    "GENRE" => album.genre = value,
                    _ => {}
                }
            }
            "INDEX" => {
                let mut words = rest.split_whitespace();
                let (number, time) = (words.next(), words.next());
                if number == Some("01") || number == Some("1") {
                    let start = time
                        .and_then(parse_index_time)
                        .ok_or_else(|| StagingError::Sheet(format!("bad INDEX line: {line}")))?;
                    if let Some(track) = &mut current {
                        track.start = start;
                    }
                }
            }
            _ => {}
        }
    }
    flush(&mut current, &mut files)?;

    let mut out = Vec::new();
    for (file, tracks) in files {
        if tracks.is_empty() {
            continue;
        }
        if let Some(track) = tracks.iter().find(|t| t.start.0 == u64::MAX) {
            return Err(StagingError::Sheet(format!(
                "track {} has no INDEX 01",
                track.number
            )));
        }
        if tracks.windows(2).any(|pair| pair[0].start >= pair[1].start) {
            return Err(StagingError::Sheet(format!(
                "track starts in {file} are not increasing"
            )));
        }
        out.push(CueFile {
            file,
            sheet: TrackSheet {
                album: album.album.clone(),
                performer: album.performer.clone(),
                date: album.date.clone(),
                genre: album.genre.clone(),
                track_total: total_tracks,
                tracks,
            },
        });
    }
    if out.is_empty() {
        return Err(StagingError::Sheet("no audio tracks in CUE sheet".into()));
    }
    Ok(CueSheet { files: out })
}

#[derive(Default)]
struct SheetHeader {
    album: Option<String>,
    performer: Option<String>,
    date: Option<String>,
    genre: Option<String>,
}

fn track_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(\d{1,3})\s*[.\-)、]\s*(.+?)\s*\[\s*([0-9:.]+)\s*\]\s*$")
            .expect("static regex")
    })
}

/// `h:mm:ss.ff` or `m:ss.ff` (ff counts 1/75 s frames, as EAC writes it); the
/// fraction is optional.
fn parse_duration(text: &str) -> Option<CdTime> {
    let (clock, frames) = match text.rsplit_once('.') {
        Some((clock, frames)) => (clock, frames.parse::<u64>().ok()?),
        None => (text, 0),
    };
    let parts: Vec<u64> = clock
        .split(':')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let (hours, minutes, seconds) = match parts.as_slice() {
        [m, s] => (0, *m, *s),
        [h, m, s] => (*h, *m, *s),
        _ => return None,
    };
    (frames < FRAMES_PER_SECOND).then(|| CdTime::from_msf(hours * 60 + minutes, seconds, frames))
}

/// Parses an EAC-style track listing (`01. Title   [0:03:16.35]`): the
/// bracketed values are durations, so starts are their running sum. Returns
/// `None` when fewer than one track line is present.
pub fn parse_eac_track_list(bytes: &[u8]) -> Option<TrackSheet> {
    let text = decode_text(bytes);
    let mut sheet = TrackSheet::default();
    let mut elapsed = 0u64;
    for line in text.lines() {
        let line = line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if let Some(caps) = track_line().captures(line) {
            let Some(duration) = parse_duration(&caps[3]) else {
                continue;
            };
            let Ok(number) = caps[1].parse() else {
                continue;
            };
            sheet.tracks.push(SheetTrack {
                number,
                title: non_empty(caps[2].to_string()),
                performer: None,
                start: CdTime(elapsed),
            });
            elapsed += duration.0;
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_uppercase().as_str() {
            "CD" | "ALBUM" => match value.split_once(" - ") {
                Some((artist, album)) => {
                    sheet.performer = non_empty(artist.to_string());
                    sheet.album = non_empty(album.to_string());
                }
                None => sheet.album = non_empty(value.to_string()),
            },
            "ARTIST" | "PERFORMER" => sheet.performer = non_empty(value.to_string()),
            "YEAR" | "DATE" => sheet.date = non_empty(value.to_string()),
            "GENRE" => sheet.genre = non_empty(value.to_string()),
            _ => {}
        }
    }
    sheet.track_total = u32::try_from(sheet.tracks.len()).ok()?;
    (!sheet.tracks.is_empty()).then_some(sheet)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracks(sheet: &TrackSheet) -> Vec<(u32, Option<&str>, u64)> {
        sheet
            .tracks
            .iter()
            .map(|t| (t.number, t.title.as_deref(), t.start.0))
            .collect()
    }

    #[test]
    fn cue_starts_use_index_01_so_a_pregap_stays_with_the_previous_track() {
        let cue = "REM DATE 1987\r\nREM GENRE Pop\r\nPERFORMER \"George Michael\"\r\nTITLE \"Faith\"\r\n\
FILE \"Faith.flac\" WAVE\r\n\
  TRACK 01 AUDIO\r\n    TITLE \"Faith\"\r\n    INDEX 01 00:00:00\r\n\
  TRACK 02 AUDIO\r\n    TITLE \"Father Figure\"\r\n    PERFORMER \"G. Michael\"\r\n    INDEX 00 03:14:00\r\n    INDEX 01 03:16:35\r\n";
        let cue = parse_cue(cue.as_bytes()).unwrap();
        assert_eq!(cue.files.len(), 1);
        let file = &cue.files[0];
        assert_eq!(file.file, "Faith.flac");
        let sheet = &file.sheet;
        assert_eq!(sheet.album.as_deref(), Some("Faith"));
        assert_eq!(sheet.performer.as_deref(), Some("George Michael"));
        assert_eq!(
            (sheet.date.as_deref(), sheet.genre.as_deref()),
            (Some("1987"), Some("Pop"))
        );
        assert_eq!(
            tracks(sheet),
            vec![
                (1, Some("Faith"), 0),
                (2, Some("Father Figure"), (3 * 60 + 16) * 75 + 35)
            ]
        );
        assert_eq!(sheet.tracks[1].performer.as_deref(), Some("G. Michael"));
    }

    #[test]
    fn a_rippers_placeholder_names_are_no_names_at_all() {
        // EAC leaves these when it found no metadata. Taken as real, the
        // release would import as "未知艺术家/未知标题" and never be
        // compared with the artist's other editions.
        let text = "PERFORMER \"未知艺术家\"\nTITLE \"未知标题\"\nFILE \"x.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Track01\"\n    PERFORMER \"Unknown Artist\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Track 2\"\n    INDEX 01 04:00:00\n  TRACK 03 AUDIO\n    TITLE \"Track Thirteen\"\n    INDEX 01 08:00:00\n";
        let cue = parse_cue(text.as_bytes()).unwrap();
        let sheet = &cue.files[0].sheet;
        assert_eq!(sheet.performer, None);
        assert_eq!(sheet.album, None);
        assert_eq!(sheet.tracks[0].title, None);
        assert_eq!(sheet.tracks[0].performer, None);
        assert_eq!(sheet.tracks[1].title, None);
        // A real title that merely starts with "Track" is kept.
        assert_eq!(sheet.tracks[2].title.as_deref(), Some("Track Thirteen"));
    }

    #[test]
    fn gbk_cue_is_decoded_instead_of_becoming_mojibake() {
        let text = "PERFORMER \"周杰伦\"\nTITLE \"七里香\"\nFILE \"七里香.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"我的地盘\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"七里香\"\n    INDEX 01 04:10:00\n  TRACK 03 AUDIO\n    TITLE \"借口\"\n    INDEX 01 08:20:00\n";
        let (bytes, _, unmappable) = encoding_rs::GBK.encode(text);
        assert!(!unmappable);
        assert!(
            std::str::from_utf8(&bytes).is_err(),
            "fixture must not be valid UTF-8"
        );
        let cue = parse_cue(&bytes).unwrap();
        assert_eq!(cue.files[0].file, "七里香.flac");
        assert_eq!(cue.files[0].sheet.performer.as_deref(), Some("周杰伦"));
        assert_eq!(cue.files[0].sheet.tracks[2].title.as_deref(), Some("借口"));
    }

    #[test]
    fn shift_jis_cue_is_decoded() {
        let text = "PERFORMER \"玉置浩二\"\nTITLE \"田園\"\nFILE \"田園.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"田園\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"行かないで\"\n    INDEX 01 05:00:00\n";
        let (bytes, _, unmappable) = encoding_rs::SHIFT_JIS.encode(text);
        assert!(!unmappable);
        let cue = parse_cue(&bytes).unwrap();
        assert_eq!(
            cue.files[0].sheet.tracks[1].title.as_deref(),
            Some("行かないで")
        );
    }

    #[test]
    fn utf8_bom_and_utf16_cues_are_decoded() {
        let body = "FILE \"a.flac\" WAVE\n TRACK 01 AUDIO\n  TITLE \"T\"\n  INDEX 01 00:00:00\n TRACK 02 AUDIO\n  INDEX 01 01:00:00\n";
        let mut bom = vec![0xef, 0xbb, 0xbf];
        bom.extend_from_slice(body.as_bytes());
        assert_eq!(parse_cue(&bom).unwrap().files[0].sheet.tracks.len(), 2);
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(body.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(parse_cue(&utf16).unwrap().files[0].sheet.tracks.len(), 2);
    }

    #[test]
    fn each_file_entry_is_its_own_image_with_times_restarting_at_zero() {
        let cue = "FILE \"d1.flac\" WAVE\n TRACK 01 AUDIO\n  INDEX 01 00:00:00\n TRACK 02 AUDIO\n  INDEX 01 02:00:00\nFILE \"d2.flac\" WAVE\n TRACK 03 AUDIO\n  INDEX 01 00:00:00\n TRACK 04 AUDIO\n  INDEX 01 03:00:00\n";
        let cue = parse_cue(cue.as_bytes()).unwrap();
        assert_eq!(cue.files.len(), 2);
        assert_eq!(cue.files[1].file, "d2.flac");
        assert_eq!(cue.files[1].sheet.tracks[0].number, 3);
        assert_eq!(cue.files[1].sheet.tracks[0].start, CdTime(0));
        assert!(cue.files.iter().all(|f| f.sheet.track_total == 4));
    }

    #[test]
    fn cue_without_index_01_or_with_decreasing_starts_is_rejected() {
        let missing = "FILE \"a.flac\" WAVE\n TRACK 01 AUDIO\n  INDEX 00 00:00:00\n";
        assert!(parse_cue(missing.as_bytes()).is_err());
        let decreasing = "FILE \"a.flac\" WAVE\n TRACK 01 AUDIO\n  INDEX 01 05:00:00\n TRACK 02 AUDIO\n  INDEX 01 01:00:00\n";
        assert!(parse_cue(decreasing.as_bytes()).is_err());
    }

    #[test]
    fn eac_txt_durations_become_cumulative_starts() {
        let txt = "CD: George Michael - Faith\r\nYEAR: 1987\r\n\r\n01. Faith    [0:03:16.35]\r\n02. Father Figure    [0:05:36.00]\r\n03. I Want Your Sex    [0:04:40.37]\r\n";
        let sheet = parse_eac_track_list(txt.as_bytes()).unwrap();
        assert_eq!(sheet.performer.as_deref(), Some("George Michael"));
        assert_eq!(sheet.album.as_deref(), Some("Faith"));
        assert_eq!(sheet.date.as_deref(), Some("1987"));
        let first = (3 * 60 + 16) * 75 + 35;
        let second = first + 5 * 60 * 75 + 36 * 75;
        assert_eq!(
            tracks(&sheet),
            vec![
                (1, Some("Faith"), 0),
                (2, Some("Father Figure"), first),
                (3, Some("I Want Your Sex"), second)
            ]
        );
        assert_eq!(sheet.track_total, 3);
    }

    #[test]
    fn eac_txt_accepts_minutes_only_clock_and_ignores_prose() {
        let txt =
            "Notes about the rip\n01. One [3:16]\n02. Two [4:00.74]\nwww.example.com : visit us\n";
        let sheet = parse_eac_track_list(txt.as_bytes()).unwrap();
        assert_eq!(sheet.tracks.len(), 2);
        assert_eq!(sheet.tracks[1].start, CdTime(196 * 75));
        assert!(parse_eac_track_list(b"just an advert, no tracks").is_none());
        // Frame counts of 75 or more are not valid durations.
        assert!(parse_eac_track_list(b"01. A [3:16.99]").is_none());
    }

    #[test]
    fn samples_are_exact_for_44100_and_floor_for_odd_rates() {
        assert_eq!(CdTime(75).to_samples(44_100), 44_100);
        assert_eq!(CdTime(1).to_samples(44_100), 588);
        assert_eq!(CdTime(1).to_samples(32_000), 426);
    }
}
