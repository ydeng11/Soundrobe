//! Splits a single-file album image into per-track FLACs, sample exact.

use super::sheet::TrackSheet;
use super::{io_err, run_tool, sanitize_component, Result, StagingError};
use lofty::file::AudioFile;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Output file name for a track: `NN - Title.flac`.
pub fn track_file_name(number: u32, title: Option<&str>) -> String {
    let title = title.map_or_else(|| format!("Track {number:02}"), sanitize_component);
    format!("{number:02} - {title}.flac")
}

/// Cuts `image` into one FLAC per track of `sheet` inside `out_dir`.
///
/// Boundaries are `frames * sample_rate / 75` samples, applied with ffmpeg's
/// `atrim`, so tracks tile the image exactly (no gap, no overlap, last track
/// runs to the end). Each file is written under a temporary name and renamed,
/// so a rerun after a crash overwrites cleanly.
pub fn split_image(
    ffmpeg: &Path,
    image: &Path,
    sheet: &TrackSheet,
    disc: Option<u32>,
    out_dir: &Path,
) -> Result<Vec<PathBuf>> {
    let props = lofty::read_from_path(image).map_err(|error| {
        StagingError::Unsupported(format!("cannot read {}: {error}", image.display()))
    })?;
    let rate = props.properties().sample_rate().ok_or_else(|| {
        StagingError::Unsupported(format!("no sample rate in {}", image.display()))
    })?;
    let image_samples = props.properties().duration().as_millis() as u64 * u64::from(rate) / 1000;
    let starts: Vec<u64> = sheet
        .tracks
        .iter()
        .map(|t| t.start.to_samples(rate))
        .collect();
    if starts.last().is_some_and(|&last| last >= image_samples) {
        return Err(StagingError::Sheet(format!(
            "track list does not fit {}: last track starts past the end of the image",
            image.display()
        )));
    }

    std::fs::create_dir_all(out_dir).map_err(io_err("create", out_dir))?;
    let mut outputs = Vec::new();
    for (index, track) in sheet.tracks.iter().enumerate() {
        let trim = match starts.get(index + 1) {
            Some(end) => format!(
                "atrim=start_sample={}:end_sample={end},asetpts=PTS-STARTPTS",
                starts[index]
            ),
            None => format!("atrim=start_sample={},asetpts=PTS-STARTPTS", starts[index]),
        };
        let name = track_file_name(track.number, track.title.as_deref());
        let target = out_dir.join(&name);
        let temp = out_dir.join(format!(".{name}.tmp.flac"));

        let mut args: Vec<OsString> = ["-nostdin", "-v", "error", "-y", "-i"]
            .map(OsString::from)
            .into();
        args.push(image.into());
        args.extend(["-map", "0:a:0", "-af"].map(OsString::from));
        args.push(trim.into());
        args.extend(["-map_metadata", "-1", "-c:a", "flac"].map(OsString::from));
        let performer = track.performer.as_ref().or(sheet.performer.as_ref());
        let tags = [
            ("TITLE", track.title.clone()),
            ("ARTIST", performer.cloned()),
            ("ALBUM", sheet.album.clone()),
            ("ALBUMARTIST", sheet.performer.clone()),
            ("TRACKNUMBER", Some(track.number.to_string())),
            (
                "TRACKTOTAL",
                Some(sheet.track_total.max(sheet.tracks.len() as u32).to_string()),
            ),
            ("DISCNUMBER", disc.map(|d| d.to_string())),
            ("DATE", sheet.date.clone()),
            ("GENRE", sheet.genre.clone()),
        ];
        for (key, value) in tags {
            if let Some(value) = value {
                args.push("-metadata".into());
                args.push(format!("{key}={value}").into());
            }
        }
        args.push(temp.clone().into());
        let refs: Vec<&std::ffi::OsStr> = args.iter().map(OsString::as_os_str).collect();
        if let Err(error) = run_tool("ffmpeg", ffmpeg, &refs) {
            let _ = std::fs::remove_file(&temp);
            return Err(error);
        }
        std::fs::rename(&temp, &target).map_err(io_err("rename", &temp))?;
        outputs.push(target);
    }
    Ok(outputs)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::sheet::{parse_cue, parse_eac_track_list};
    use super::super::test_support::*;
    use super::*;
    use lofty::prelude::*;

    /// Three tracks of distinct pitch at frame offsets that are not whole
    /// seconds, so an off-by-N-samples cut changes the decoded content.
    fn image_fixture(dir: &Path, ext: &str) -> (PathBuf, u64) {
        let rate = 44_100;
        let tones = [
            tone(440.0, 2.0),
            tone(880.0, 187.0 / 75.0),
            tone(1760.0, 113.0 / 75.0),
        ];
        let image = dir.join(format!("Album.{ext}"));
        if ext == "wav" {
            write_wav(&image, rate, 16, &tones);
        } else {
            write_flac_image(&image, rate, 16, &tones);
        }
        (image, 6 * u64::from(rate))
    }

    const CUE: &str = "REM DATE 1987\nREM GENRE Pop\nPERFORMER \"The Band\"\nTITLE \"The Album\"\nFILE \"Album.flac\" WAVE\n\
  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n\
  TRACK 02 AUDIO\n    TITLE \"Two: Part/1\"\n    PERFORMER \"Guest\"\n    INDEX 00 00:01:70\n    INDEX 01 00:02:00\n\
  TRACK 03 AUDIO\n    TITLE \"Three\"\n    INDEX 01 00:04:37\n";

    #[test]
    fn split_tiles_the_image_exactly_and_cuts_at_the_sheet_boundaries() {
        let dir = TempDir::new();
        let (image, image_samples) = image_fixture(dir.path(), "flac");
        let sheet = parse_cue(CUE.as_bytes()).unwrap().files.remove(0).sheet;
        let out = dir.join("out");
        let files = split_image(&tools().ffmpeg, &image, &sheet, None, &out).unwrap();

        let names: Vec<_> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            ["01 - One.flac", "02 - Two_ Part_1.flac", "03 - Three.flac"]
        );
        let total: u64 = files.iter().map(|f| flac_total_samples(f)).sum();
        assert_eq!(
            total, image_samples,
            "tracks must neither lose nor repeat samples"
        );
        // Track 2 starts at INDEX 01 = 2:00 exactly, so it is pure 880 Hz
        // from its very first sample; INDEX 00 (pregap) must not move it.
        let two = decode_s16(&files[1]);
        assert_eq!(two.len() as u64, flac_total_samples(&files[1]));
        for window in [&two[..2000], &two[two.len() - 2000..]] {
            let hz = dominant_hz(window, 44_100);
            assert!((hz - 880.0).abs() < 25.0, "track 2 edge is {hz} Hz");
        }
        let three = decode_s16(&files[2]);
        let hz = dominant_hz(&three[..2000], 44_100);
        assert!((hz - 1760.0).abs() < 50.0, "track 3 begins with {hz} Hz");
    }

    #[test]
    fn split_writes_the_tags_the_sheet_describes() {
        let dir = TempDir::new();
        let (image, _) = image_fixture(dir.path(), "flac");
        let sheet = parse_cue(CUE.as_bytes()).unwrap().files.remove(0).sheet;
        let files =
            split_image(&tools().ffmpeg, &image, &sheet, Some(2), &dir.join("out")).unwrap();

        let tagged = lofty::read_from_path(&files[1]).unwrap();
        let tag = tagged.primary_tag().expect("vorbis comments");
        let get = |key: ItemKey| tag.get_string(key).map(str::to_string);
        assert_eq!(get(ItemKey::TrackTitle).as_deref(), Some("Two: Part/1"));
        assert_eq!(get(ItemKey::TrackArtist).as_deref(), Some("Guest"));
        assert_eq!(get(ItemKey::AlbumTitle).as_deref(), Some("The Album"));
        assert_eq!(get(ItemKey::AlbumArtist).as_deref(), Some("The Band"));
        assert_eq!(get(ItemKey::TrackNumber).as_deref(), Some("2"));
        assert_eq!(get(ItemKey::TrackTotal).as_deref(), Some("3"));
        assert_eq!(get(ItemKey::DiscNumber).as_deref(), Some("2"));
        assert_eq!(get(ItemKey::Genre).as_deref(), Some("Pop"));
        assert!(get(ItemKey::RecordingDate)
            .or(get(ItemKey::Year))
            .is_some_and(|d| d.starts_with("1987")));
        // Track without its own PERFORMER falls back to the album performer.
        let first = lofty::read_from_path(&files[0]).unwrap();
        assert_eq!(
            first
                .primary_tag()
                .unwrap()
                .get_string(ItemKey::TrackArtist),
            Some("The Band")
        );
    }

    #[test]
    fn wav_images_split_too_since_ffmpeg_decodes_every_image_codec() {
        let dir = TempDir::new();
        let (image, image_samples) = image_fixture(dir.path(), "wav");
        let sheet = parse_cue(CUE.as_bytes()).unwrap().files.remove(0).sheet;
        let files = split_image(&tools().ffmpeg, &image, &sheet, None, &dir.join("out")).unwrap();
        assert_eq!(
            files.iter().map(|f| flac_total_samples(f)).sum::<u64>(),
            image_samples
        );
    }

    #[test]
    fn eac_txt_durations_split_the_image_like_a_cue() {
        let dir = TempDir::new();
        let (image, image_samples) = image_fixture(dir.path(), "flac");
        let txt = "CD: The Band - The Album\nYEAR: 1987\n01. One [0:00:02.00]\n02. Two [0:00:02.37]\n03. Three [0:00:01.38]\n";
        let sheet = parse_eac_track_list(txt.as_bytes()).unwrap();
        let files = split_image(&tools().ffmpeg, &image, &sheet, None, &dir.join("out")).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(
            files.iter().map(|f| flac_total_samples(f)).sum::<u64>(),
            image_samples
        );
        assert_eq!(flac_total_samples(&files[0]), 2 * 44_100);
    }

    #[test]
    fn a_track_list_longer_than_the_image_is_refused_instead_of_cutting_garbage() {
        let dir = TempDir::new();
        let (image, _) = image_fixture(dir.path(), "flac");
        let txt = "01. One [0:10:00.00]\n02. Two [0:10:00.00]\n";
        let sheet = parse_eac_track_list(txt.as_bytes()).unwrap();
        let err = split_image(&tools().ffmpeg, &image, &sheet, None, &dir.join("out")).unwrap_err();
        assert!(err.to_string().contains("does not fit"), "{err}");
        assert!(!dir.join("out").exists() || tree(&dir.join("out")).is_empty());
    }

    #[test]
    fn split_keeps_24_bit_depth() {
        let dir = TempDir::new();
        let image = dir.join("hires.flac");
        write_flac_image(&image, 96_000, 24, &[tone(440.0, 1.0), tone(880.0, 1.0)]);
        let txt = "01. One [0:00:01.00]\n02. Two [0:00:01.00]\n";
        let sheet = parse_eac_track_list(txt.as_bytes()).unwrap();
        let files = split_image(&tools().ffmpeg, &image, &sheet, None, &dir.join("out")).unwrap();
        let props = lofty::read_from_path(&files[0]).unwrap();
        assert_eq!(props.properties().bit_depth(), Some(24));
        assert_eq!(props.properties().sample_rate(), Some(96_000));
        assert_eq!(
            files.iter().map(|f| flac_total_samples(f)).sum::<u64>(),
            192_000
        );
    }

    #[test]
    fn missing_ffmpeg_is_an_explicit_error() {
        let dir = TempDir::new();
        let (image, _) = image_fixture(dir.path(), "flac");
        let sheet = parse_cue(CUE.as_bytes()).unwrap().files.remove(0).sheet;
        let err = split_image(
            Path::new("/nonexistent/ffmpeg"),
            &image,
            &sheet,
            None,
            &dir.join("out"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("ffmpeg not found"), "{err}");
    }
}
