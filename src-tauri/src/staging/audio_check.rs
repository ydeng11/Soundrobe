//! Decode checks for the FLAC tracks of a prepared release.
//!
//! `flac -t` decodes every frame and compares the result with the MD5 in
//! STREAMINFO. A failure is one of three things:
//!
//! - every sample decoded and then stray bytes after the last frame: the track
//!   plays in full, and a lossless re-encode repairs it;
//! - the decode stopped before the declared total: audio is lost, and the
//!   release waits for the operator instead of entering the library;
//! - the file cannot be decoded at all: the release waits too.
//!
//! How far the audio got comes from a strict decode, counted in samples, not
//! from flac's messages: flac 1.5 names the sample count in its error, the 1.4
//! line the server image ships does not.
//!
//! A damaged file is never repaired or moved: the operator decides about it.

use super::pipeline::list_files;
use super::{extension_lower, io_err, run_tool, Result, StagingError, Tools};
use crate::infra::hash::Sha256;
use std::cmp::Ordering;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioCheck {
    Sound,
    /// Every sample decoded, then the decoder hit bytes after the last frame.
    TrailingJunk,
    /// The decode stopped after `decoded` of the `total` samples STREAMINFO declares.
    MissingAudio {
        decoded: u64,
        total: u64,
    },
    Unreadable {
        error: String,
    },
}

/// Read a failed `flac -t`: its stderr, the samples a strict decode wrote
/// before its first error, and the total STREAMINFO declares (`None` when
/// either is unknown).
pub(crate) fn classify(stderr: &str, decoded: Option<u64>, total: Option<u64>) -> AudioCheck {
    let error = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("flac could not decode the file")
        .to_string();
    // Every sample may decode and still not be the audio that was encoded.
    if stderr.contains("while decoding metadata") || stderr.contains("MD5 signature mismatch") {
        return AudioCheck::Unreadable { error };
    }
    match (decoded, total) {
        (Some(decoded), Some(total)) => match decoded.cmp(&total) {
            Ordering::Equal => AudioCheck::TrailingJunk,
            Ordering::Less => AudioCheck::MissingAudio { decoded, total },
            // More than STREAMINFO declares: the header cannot be trusted.
            Ordering::Greater => AudioCheck::Unreadable { error },
        },
        _ => AudioCheck::Unreadable { error },
    }
}

/// The sample total STREAMINFO declares, read from the file's own header.
/// `None` when the header is unreadable or declares no total.
fn total_samples(path: &Path) -> Option<u64> {
    let mut file = fs::File::open(path).ok()?;
    let mut head = [0u8; 10];
    file.read_exact(&mut head).ok()?;
    // An ID3v2 tag may precede the stream marker; its size is syncsafe.
    let skip = if &head[..3] == b"ID3" {
        let size = head[6..10]
            .iter()
            .fold(0u64, |size, byte| (size << 7) | u64::from(byte & 0x7f));
        10 + size
    } else {
        0
    };
    file.seek(SeekFrom::Start(skip)).ok()?;
    // "fLaC", the block header (type 0 is STREAMINFO), then its 34 bytes.
    let mut block = [0u8; 4 + 4 + 34];
    file.read_exact(&mut block).ok()?;
    if &block[..4] != b"fLaC" || block[4] & 0x7f != 0 {
        return None;
    }
    let packed = u64::from_be_bytes(block[18..26].try_into().ok()?);
    Some(packed & 0xF_FFFF_FFFF).filter(|total| *total > 0)
}

/// Decode-check one FLAC now.
pub fn check_file(path: &Path, tools: &Tools) -> Result<AudioCheck> {
    let args = ["-t".as_ref(), "-s".as_ref(), path.as_os_str()];
    match run_tool("flac", &tools.flac, &args) {
        Ok(_) => Ok(AudioCheck::Sound),
        Err(StagingError::ToolFailed { stderr, .. }) => {
            // flac prefixes each message with the path it was given.
            let stderr = stderr.replace(&format!("{}: ", path.display()), "");
            Ok(classify(
                &stderr,
                decoded_samples(path, tools)?,
                total_samples(path),
            ))
        }
        Err(other) => Err(other),
    }
}

/// Re-encode a FLAC whose audio is complete but followed by stray bytes, and
/// swap it in once the new file decodes cleanly to the same samples. The
/// original is copied under `originals_dir` first, so a crash at any point
/// leaves it in place or kept.
fn repair_trailing_junk(
    path: &Path,
    work_dir: &Path,
    originals_dir: &Path,
    tools: &Tools,
) -> Result<()> {
    let temp = path.with_file_name(format!(".repair-{}.flac", uuid::Uuid::new_v4().simple()));
    let outcome = reencode_verified(path, &temp, tools).and_then(|()| {
        let rel = path.strip_prefix(work_dir).map_err(|_| {
            StagingError::Unsupported(format!("{} is outside the work dir", path.display()))
        })?;
        let kept = originals_dir.join(rel);
        if let Some(parent) = kept.parent() {
            fs::create_dir_all(parent).map_err(io_err("create", parent))?;
        }
        fs::copy(path, &kept).map_err(io_err("copy", path))?;
        fs::rename(&temp, path).map_err(io_err("rename", &temp))
    });
    let _ = fs::remove_file(&temp);
    outcome
}

fn reencode_verified(source: &Path, temp: &Path, tools: &Tools) -> Result<()> {
    let args = [
        "-s".as_ref(),
        "-8".as_ref(),
        "-f".as_ref(),
        "-o".as_ref(),
        temp.as_os_str(),
        source.as_os_str(),
    ];
    run_tool("flac", &tools.flac, &args)?;
    if check_file(temp, tools)? != AudioCheck::Sound {
        return Err(StagingError::Unsupported(
            "the re-encoded file does not decode cleanly".into(),
        ));
    }
    if pcm_digest(source, true, tools)? != pcm_digest(temp, false, tools)? {
        return Err(StagingError::Unsupported(
            "the re-encoded file decodes to different audio".into(),
        ));
    }
    Ok(())
}

/// SHA-256 of the decoded samples, streamed. `through_errors` decodes past
/// the bytes that follow the audio in the damaged original.
fn pcm_digest(path: &Path, through_errors: bool, tools: &Tools) -> Result<[u8; 32]> {
    let mut args = vec!["--force-raw-format", "--endian=little", "--sign=signed"];
    if through_errors {
        args.push("-F");
    }
    let mut hasher = Sha256::new();
    let clean = decode(path, &args, tools, |chunk| hasher.update(chunk))?;
    if !through_errors && !clean {
        return Err(StagingError::Unsupported(format!(
            "flac could not decode {}",
            path.display()
        )));
    }
    Ok(hasher.finalize().into())
}

/// How many samples a strict decode writes before its first error, so a
/// decode that stops at the last frame tells stray bytes from lost audio.
/// RF64 rather than WAV keeps a stream past 4 GiB decodable, and its header
/// gives the bytes per sample for any bit depth. `None` when no header came
/// out, as for a file that is not FLAC.
fn decoded_samples(path: &Path, tools: &Tools) -> Result<Option<u64>> {
    const HEAD: usize = 512;
    let mut head = Vec::with_capacity(HEAD);
    let mut written = 0u64;
    decode(path, &["--force-rf64-format"], tools, |chunk| {
        let room = HEAD - head.len();
        head.extend_from_slice(&chunk[..chunk.len().min(room)]);
        written += chunk.len() as u64;
    })?;
    Ok(rf64_samples_start(&head).map(|(start, block_align)| (written - start) / block_align))
}

/// Where the samples start in an RF64 stream and how many bytes one sample
/// of every channel takes, from its `fmt ` and `data` chunks.
fn rf64_samples_start(head: &[u8]) -> Option<(u64, u64)> {
    if head.get(..4)? != b"RF64" || head.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut at = 12;
    let mut block_align = None;
    loop {
        let id = head.get(at..at + 4)?;
        let size = u32::from_le_bytes(head.get(at + 4..at + 8)?.try_into().ok()?) as usize;
        let body = at + 8;
        match id {
            b"fmt " => {
                let bytes = head.get(body + 12..body + 14)?;
                block_align = Some(u16::from_le_bytes(bytes.try_into().ok()?));
            }
            b"data" => {
                let block_align = block_align.filter(|align| *align > 0)?;
                return Some((body as u64, u64::from(block_align)));
            }
            _ => {}
        }
        at = body + size + size % 2;
    }
}

/// Run `flac -s -d -c` with `args` on `path`, handing its output to `sink` as
/// it streams. Whether flac decoded the file without error.
fn decode(path: &Path, args: &[&str], tools: &Tools, mut sink: impl FnMut(&[u8])) -> Result<bool> {
    let mut child = Command::new(&tools.flac)
        .args(["-s", "-d", "-c"])
        .args(args)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => StagingError::ToolMissing {
                tool: "flac".into(),
                hint: format!("looked for {}", tools.flac.display()),
            },
            _ => StagingError::Io {
                op: "run",
                path: tools.flac.clone(),
                source: error,
            },
        })?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = stdout.read(&mut buffer).map_err(io_err("read", path))?;
        if read == 0 {
            break;
        }
        sink(&buffer[..read]);
    }
    let status = child.wait().map_err(io_err("run", &tools.flac))?;
    Ok(status.success())
}

/// Checks every FLAC in a release. Trailing junk is repaired in place, the
/// original kept under `originals_dir` at its path relative to `work_dir`.
/// Returns what is wrong when any FLAC is missing audio, cannot be decoded, or
/// has stray bytes that could not be removed losslessly. A missing `flac`
/// binary is an error, not a verdict on the files.
pub fn check_release(
    release_dir: &Path,
    originals_dir: &Path,
    work_dir: &Path,
    tools: &Tools,
) -> Result<Option<String>> {
    let mut problems = Vec::new();
    for path in list_files(release_dir)? {
        if extension_lower(&path) != "flac" {
            continue;
        }
        let name = path
            .strip_prefix(release_dir)
            .unwrap_or(&path)
            .display()
            .to_string();
        match check_file(&path, tools)? {
            AudioCheck::Sound => {}
            AudioCheck::TrailingJunk => {
                match repair_trailing_junk(&path, work_dir, originals_dir, tools) {
                    Ok(()) => {}
                    Err(error @ StagingError::ToolMissing { .. }) => return Err(error),
                    Err(error) => problems.push(format!("{name} could not be repaired: {error}")),
                }
            }
            AudioCheck::MissingAudio { decoded, total } => problems.push(format!(
                "{name} stops at {}% of its audio",
                decoded * 100 / total
            )),
            AudioCheck::Unreadable { error } => {
                problems.push(format!("{name} cannot be decoded: {error}"))
            }
        }
    }
    Ok((!problems.is_empty()).then(|| problems.join("; ")))
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    /// Stray bytes after the last frame, as the source's downloads carry them.
    fn append_junk(path: &Path) {
        let mut bytes = fs::read(path).unwrap();
        bytes.extend((0..3000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8));
        fs::write(path, bytes).unwrap();
    }

    /// Cut off mid-stream, as an interrupted download leaves it.
    fn truncate(path: &Path) {
        let bytes = fs::read(path).unwrap();
        fs::write(path, &bytes[..bytes.len() * 6 / 10]).unwrap();
    }

    /// The decoded samples, for comparing audio across a re-encode.
    fn pcm(path: &Path) -> Vec<u8> {
        Command::new("flac")
            .args([
                "-s",
                "-d",
                "-F",
                "-c",
                "--force-raw-format",
                "--endian=little",
                "--sign=signed",
            ])
            .arg(path)
            .output()
            .unwrap()
            .stdout
    }

    /// A release in a work dir, with an originals dir beside it.
    struct Fixture {
        dir: TempDir,
    }

    impl Fixture {
        fn new(tracks: u32) -> Self {
            let dir = TempDir::new();
            track_folder(&dir.join("work/Album"), tracks, 16);
            Self { dir }
        }
        fn track(&self, n: u32) -> PathBuf {
            self.dir.join(&format!("work/Album/{n:02}.flac"))
        }
        fn originals(&self) -> PathBuf {
            self.dir.join("originals")
        }
        fn check(&self) -> Result<Option<String>> {
            check_release(
                &self.dir.join("work/Album"),
                &self.originals(),
                &self.dir.join("work"),
                &tools(),
            )
        }
    }

    #[test]
    fn a_failed_test_is_read_from_how_far_a_strict_decode_got() {
        let lost = "*** Got error code 0:FLAC__STREAM_DECODER_ERROR_STATUS_LOST_SYNC\n\nERROR during decoding\n";
        // Every sample came out before the error: only bytes after the audio are bad.
        assert_eq!(
            classify(lost, Some(100), Some(100)),
            AudioCheck::TrailingJunk
        );
        assert_eq!(
            classify(lost, Some(60), Some(100)),
            AudioCheck::MissingAudio {
                decoded: 60,
                total: 100
            }
        );
        let metadata = "*** Got error code 4:FLAC__STREAM_DECODER_ERROR_STATUS_BAD_METADATA\n\nERROR while decoding metadata\n";
        assert!(matches!(
            classify(metadata, Some(0), Some(100)),
            AudioCheck::Unreadable { .. }
        ));
        assert!(matches!(
            classify(lost, Some(101), Some(100)),
            AudioCheck::Unreadable { .. }
        ));
        // Without a sample count in STREAMINFO nothing says how much is missing.
        assert!(matches!(
            classify(lost, Some(60), None),
            AudioCheck::Unreadable { .. }
        ));
        // Nothing decoded into a stream at all.
        assert!(matches!(
            classify(lost, None, Some(100)),
            AudioCheck::Unreadable { .. }
        ));
    }

    #[test]
    fn real_flac_files_check_as_sound_junk_missing_or_unreadable() {
        let fixture = Fixture::new(4);
        append_junk(&fixture.track(2));
        truncate(&fixture.track(3));
        fs::write(fixture.track(4), b"not a flac file at all").unwrap();
        let tools = tools();

        assert_eq!(
            check_file(&fixture.track(1), &tools).unwrap(),
            AudioCheck::Sound
        );
        assert_eq!(
            check_file(&fixture.track(2), &tools).unwrap(),
            AudioCheck::TrailingJunk
        );
        let AudioCheck::MissingAudio { decoded, total } =
            check_file(&fixture.track(3), &tools).unwrap()
        else {
            panic!("a truncated file is missing audio");
        };
        assert_eq!(total, 44_100);
        assert!(decoded > 0 && decoded < total, "{decoded} of {total}");
        assert!(matches!(
            check_file(&fixture.track(4), &tools).unwrap(),
            AudioCheck::Unreadable { .. }
        ));
    }

    /// Damaged in the middle: the decoder resyncs after the bad bytes, but the
    /// frames they covered are gone.
    fn corrupt_middle(path: &Path) {
        let mut bytes = fs::read(path).unwrap();
        let middle = bytes.len() / 2;
        for (offset, byte) in bytes[middle..middle + 200].iter_mut().enumerate() {
            *byte = (offset as u32).wrapping_mul(2_654_435_761).to_be_bytes()[1];
        }
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn the_verdict_does_not_depend_on_how_this_flac_words_its_errors() {
        // flac 1.4.x, the version the Linux server image ships, reports a lost
        // sync without the "after processing N samples" that 1.5 adds. A
        // stand-in that strips it must not change what a damaged file is.
        let fixture = Fixture::new(3);
        // 24-bit, so the count does not lean on two bytes a sample.
        write_flac_image(&fixture.track(1), 44_100, 24, &[tone(220.0, 1.0)]);
        append_junk(&fixture.track(1));
        truncate(&fixture.track(2));
        corrupt_middle(&fixture.track(3));
        let shim = fixture.dir.join("flac-1.4");
        write_script(
            &shim,
            "err=$(mktemp)\nflac \"$@\" 2>\"$err\"\nstatus=$?\nsed 's/ after processing [0-9]* samples//' \"$err\" >&2\nrm -f \"$err\"\nexit $status\n",
        );
        let mut tools = tools();
        tools.flac = shim;

        assert_eq!(
            check_file(&fixture.track(1), &tools).unwrap(),
            AudioCheck::TrailingJunk
        );
        for n in [2, 3] {
            let AudioCheck::MissingAudio { decoded, total } =
                check_file(&fixture.track(n), &tools).unwrap()
            else {
                panic!("track {n} has lost audio");
            };
            assert_eq!(total, 44_100);
            assert!(decoded > 0 && decoded < total, "{decoded} of {total}");
        }
    }

    #[test]
    fn audio_that_decodes_to_other_samples_than_were_encoded_is_unreadable() {
        // Every frame decodes, but not to the audio whose MD5 the encoder
        // stored. A re-encode would bless the wrong samples, so it is not
        // treated as stray bytes after the audio.
        let fixture = Fixture::new(1);
        let track = fixture.track(1);
        let mut bytes = fs::read(&track).unwrap();
        // "fLaC", the STREAMINFO block header, 18 bytes of STREAMINFO, then its MD5.
        bytes[4 + 4 + 18] ^= 0xff;
        fs::write(&track, bytes).unwrap();

        let AudioCheck::Unreadable { error } = check_file(&track, &tools()).unwrap() else {
            panic!("an MD5 mismatch is unreadable");
        };
        assert!(error.contains("MD5"), "{error}");
    }

    #[test]
    fn a_missing_flac_binary_is_a_missing_tool_not_a_damaged_file() {
        let fixture = Fixture::new(1);
        let mut tools = tools();
        tools.flac = PathBuf::from("/nonexistent/flac");
        let error = check_file(&fixture.track(1), &tools).unwrap_err();
        assert!(matches!(error, StagingError::ToolMissing { .. }), "{error}");
    }

    #[test]
    fn a_truncated_track_holds_its_release_with_how_much_audio_survives() {
        let fixture = Fixture::new(3);
        truncate(&fixture.track(2));
        let before = fs::read(fixture.track(2)).unwrap();

        let detail = fixture.check().unwrap().expect("damage is reported");

        assert!(detail.contains("02.flac stops at"), "{detail}");
        assert!(detail.contains("% of its audio"), "{detail}");
        assert!(!detail.contains("01.flac"), "{detail}");
        // The operator decides about a damaged file; nothing touches it.
        assert_eq!(fs::read(fixture.track(2)).unwrap(), before);
        assert!(!fixture.originals().exists());
    }

    #[test]
    fn a_file_flac_cannot_decode_holds_its_release_with_the_reason() {
        let fixture = Fixture::new(2);
        fs::write(fixture.track(2), b"not a flac file at all").unwrap();

        let detail = fixture.check().unwrap().expect("damage is reported");

        assert!(detail.contains("02.flac cannot be decoded"), "{detail}");
        assert!(
            !detail.contains(fixture.dir.path().to_str().unwrap()),
            "{detail}"
        );
        assert_eq!(
            fs::read(fixture.track(2)).unwrap(),
            b"not a flac file at all"
        );
    }

    #[test]
    fn every_damaged_track_is_named_in_one_detail() {
        let fixture = Fixture::new(3);
        truncate(&fixture.track(1));
        fs::write(fixture.track(3), b"junk").unwrap();

        let detail = fixture.check().unwrap().unwrap();

        assert!(detail.contains("01.flac stops at"), "{detail}");
        assert!(detail.contains("03.flac cannot be decoded"), "{detail}");
    }

    #[test]
    fn trailing_junk_is_repaired_keeping_every_sample_tag_and_the_original() {
        let fixture = Fixture::new(2);
        let track = fixture.track(1);
        tag_flac(&track, &[("TITLE", "Keep Me"), ("ARTIST", "Someone")]);
        let clean_audio = pcm(&track);
        append_junk(&track);
        let damaged = fs::read(&track).unwrap();

        assert_eq!(fixture.check().unwrap(), None);

        assert_eq!(check_file(&track, &tools()).unwrap(), AudioCheck::Sound);
        assert_eq!(pcm(&track), clean_audio, "no sample may change");
        use lofty::file::TaggedFileExt;
        let tagged = lofty::read_from_path(&track).unwrap();
        let tag = tagged.primary_tag().expect("tags survive the re-encode");
        use lofty::tag::Accessor;
        assert_eq!(tag.title().as_deref(), Some("Keep Me"));
        assert_eq!(tag.artist().as_deref(), Some("Someone"));
        assert_eq!(
            fs::read(fixture.originals().join("Album/01.flac")).unwrap(),
            damaged
        );
        let leftovers: Vec<_> = fs::read_dir(fixture.dir.join("work/Album"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_repair_whose_audio_would_differ_is_refused_and_holds_the_release() {
        // A stand-in `flac` that re-encodes into a different signal must not
        // replace the original: the check compares decoded samples.
        let fixture = Fixture::new(1);
        let track = fixture.track(1);
        append_junk(&track);
        let before = fs::read(&track).unwrap();
        let other = fixture.dir.join("other.flac");
        write_flac_image(&other, 44_100, 16, &[tone(999.0, 1.0)]);
        let shim = fixture.dir.join("flac-shim");
        // Encoding (-8) hands back the other signal; every other call is the real flac.
        write_script(
            &shim,
            &format!(
                "for a in \"$@\"; do [ \"$a\" = -8 ] && enc=1; done\nif [ -n \"$enc\" ]; then prev=; for a in \"$@\"; do [ \"$prev\" = -o ] && out=\"$a\"; prev=\"$a\"; done; cp '{}' \"$out\"; else exec flac \"$@\"; fi\n",
                other.display()
            ),
        );
        let mut tools = tools();
        tools.flac = shim;

        let detail = check_release(
            &fixture.dir.join("work/Album"),
            &fixture.originals(),
            &fixture.dir.join("work"),
            &tools,
        )
        .unwrap()
        .expect("an unverified repair holds the release");

        assert!(detail.contains("01.flac could not be repaired"), "{detail}");
        assert_eq!(fs::read(&track).unwrap(), before);
        assert!(!fixture.originals().exists());
    }
}
