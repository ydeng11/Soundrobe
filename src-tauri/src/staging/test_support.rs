//! Synthetic media for the staging tests. The repository holds no music: WAV
//! and DSF bytes are written here, and FLAC images are encoded by ffmpeg at
//! test time. ffmpeg is required, matching the other native-media tests, so a
//! missing binary fails loudly instead of skipping.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!("staging-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn tools() -> super::Tools {
    super::Tools::from_lookup(|_| None, Vec::new())
}

/// A stretch of sine wave; each segment gets a distinct frequency so a track
/// boundary that is off by even a few samples shows up in the decoded audio.
pub(crate) struct Tone {
    pub hz: f64,
    pub seconds: f64,
}

pub(crate) fn tone(hz: f64, seconds: f64) -> Tone {
    Tone { hz, seconds }
}

/// Mono PCM WAV at 16 or 24 bits.
pub(crate) fn write_wav(path: &Path, sample_rate: u32, bits: u16, tones: &[Tone]) {
    let bytes_per_sample = usize::from(bits / 8);
    let mut data = Vec::new();
    for tone in tones {
        let frames = (tone.seconds * f64::from(sample_rate)).round() as u64;
        for n in 0..frames {
            let value = (2.0 * std::f64::consts::PI * tone.hz * n as f64 / f64::from(sample_rate))
                .sin()
                * 0.5;
            let scaled = (value * f64::from((1u32 << (bits - 1)) - 1)) as i32;
            data.extend_from_slice(&scaled.to_le_bytes()[..bytes_per_sample]);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * u32::from(bits / 8)).to_le_bytes());
    out.extend_from_slice(&(bits / 8).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, out).unwrap();
}

fn ffmpeg(args: &[&std::ffi::OsStr]) {
    let output = Command::new(crate::infra::acoustid::ffmpeg_executable())
        .args(["-nostdin", "-v", "error", "-y"])
        .args(args)
        .output()
        .expect("installed ffmpeg is required");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Writes a mono FLAC made of `tones`, encoded by ffmpeg from a PCM WAV.
pub(crate) fn write_flac_image(path: &Path, sample_rate: u32, bits: u16, tones: &[Tone]) {
    let wav = path.with_extension("src.wav");
    write_wav(&wav, sample_rate, bits, tones);
    ffmpeg(&[
        "-i".as_ref(),
        wav.as_os_str(),
        "-c:a".as_ref(),
        "flac".as_ref(),
        path.as_os_str(),
    ]);
    fs::remove_file(wav).unwrap();
}

pub(crate) fn decode_s16(path: &Path) -> Vec<i16> {
    let output = Command::new(crate::infra::acoustid::ffmpeg_executable())
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(path)
        .args(["-f", "s16le", "-ac", "1", "-"])
        .output()
        .expect("installed ffmpeg is required");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
        .stdout
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i16::from_le_bytes(b))
        .collect()
}

/// Frequency estimated from rising zero crossings.
pub(crate) fn dominant_hz(samples: &[i16], sample_rate: u32) -> f64 {
    let crossings = samples.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
    crossings as f64 * f64::from(sample_rate) / samples.len() as f64
}

/// Total samples from the FLAC STREAMINFO block.
pub(crate) fn flac_total_samples(path: &Path) -> u64 {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[..4], b"fLaC");
    let packed = u64::from_be_bytes(bytes[18..26].try_into().unwrap());
    packed & 0xF_FFFF_FFFF
}

/// Minimal valid stereo DSF (DSD64) of silence, `blocks` blocks per channel.
pub(crate) fn write_dsf(path: &Path, blocks: u32) {
    const BLOCK: u32 = 4096;
    let data_len = u64::from(blocks) * u64::from(BLOCK) * 2;
    let total = 28 + 52 + 12 + data_len;
    let mut out = Vec::new();
    out.extend_from_slice(b"DSD ");
    out.extend_from_slice(&28u64.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&52u64.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&2_822_400u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(u64::from(blocks) * u64::from(BLOCK) * 8).to_le_bytes());
    out.extend_from_slice(&BLOCK.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(12 + data_len).to_le_bytes());
    out.extend(std::iter::repeat_n(0x69u8, data_len as usize));
    fs::write(path, out).unwrap();
}

pub(crate) fn write_script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

/// An `lsar` stand-in that prints `json` for `-j`.
pub(crate) fn fake_lsar(path: &Path, json: &str) -> PathBuf {
    let json = if json == "[]" {
        r#"{"lsarContents":[]}"#
    } else {
        json
    };
    write_script(path, &format!("cat <<'JSON'\n{json}\nJSON\n"));
    path.to_path_buf()
}

pub(crate) fn touch(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

pub(crate) fn tree(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for entry in entries {
            if entry.is_dir() {
                walk(&entry, root, out);
            } else {
                out.push(
                    entry
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// A download like an uploader ships: `<entry>/1987 - Faith/` holding one
/// FLAC image of three tracks and its CUE, with ad files beside the album.
#[cfg(feature = "server")]
pub(crate) fn single_image_entry(entry: &Path) {
    let faith = entry.join("1987 - Faith");
    write_flac_image(
        &faith.join("Faith.flac"),
        44_100,
        16,
        &[tone(440.0, 2.0), tone(880.0, 2.0), tone(1760.0, 2.0)],
    );
    let mut cue = String::from(
        "REM DATE 1987\nPERFORMER \"George Michael\"\nTITLE \"Faith\"\nFILE \"Faith.flac\" WAVE\n",
    );
    for (n, start) in ["00:00:00", "00:02:00", "00:04:00"].iter().enumerate() {
        cue += &format!(
            "  TRACK {0:02} AUDIO\n    TITLE \"Song {0}\"\n    INDEX 01 {start}\n",
            n + 1
        );
    }
    touch(&faith.join("Faith.cue"), &cue);
    touch(&faith.join("Scans/front.png"), "png");
    touch(&entry.join("a_必读内容(重要).jpg"), "an uploader ad");
    touch(&entry.join("a_xxx.url"), "[InternetShortcut]");
    touch(&entry.join("readme.docx"), "docx");
}

/// A decodable one-second FLAC at `dir/sample.flac`, for fake extractors and
/// archives that must hand the pipeline real audio: every release is
/// decode-checked before it can be imported.
pub(crate) fn real_flac(dir: &Path) -> PathBuf {
    let path = dir.join("sample.flac");
    write_flac_image(&path, 44_100, 16, &[tone(440.0, 1.0)]);
    path
}

/// `count` finished one-second FLAC tracks at `bits`, as an already-split rip.
pub(crate) fn track_folder(dir: &Path, count: u32, bits: u16) {
    for n in 1..=count {
        write_flac_image(
            &dir.join(format!("{n:02}.flac")),
            44_100,
            bits,
            &[tone(220.0 * f64::from(n), 1.0)],
        );
    }
}

/// Writes Vorbis comments to a FLAC, as a tagger or the splitter leaves them.
pub(crate) fn tag_flac(path: &Path, tags: &[(&str, &str)]) {
    use lofty::tag::TagExt;
    let mut comments = lofty::ogg::tag::VorbisComments::new();
    for (key, value) in tags {
        comments.push((*key).into(), (*value).into());
    }
    comments
        .save_to_path(path, lofty::config::WriteOptions::new())
        .unwrap();
}

/// Seeded pseudo-random Chromaprint frames, the stand-in for a recording.
pub(crate) fn noise_frames(seed: u32, length: usize) -> Vec<u32> {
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

/// `frames` with `bits` low bits flipped in every frame of `range`: a rip that
/// differs a little (`bits` 1 or 2 over everything) or a version that differs
/// in one section, such as a guest verse (`bits` 10 over a few seconds).
pub(crate) fn flip_frames(frames: &[u32], range: std::ops::Range<usize>, bits: u32) -> Vec<u32> {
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

/// A stand-in `fpcalc` that answers `-json -raw` from a table, so a test says
/// which recording a file is without needing audio that fingerprints well. A
/// file is looked up as `<folder>@<name>`, then as `<name>`, where `name` is
/// the file name without its extension; any other file is unreadable.
pub(crate) fn fake_fpcalc(dir: &Path, prints: &[(&str, f64, Vec<u32>)]) -> PathBuf {
    let table = dir.join("fpcalc-table");
    fs::create_dir_all(&table).unwrap();
    for (key, duration, frames) in prints {
        let frames: Vec<String> = frames.iter().map(u32::to_string).collect();
        fs::write(
            table.join(format!("{key}.json")),
            format!(
                "{{\"duration\":{duration},\"fingerprint\":[{}]}}",
                frames.join(",")
            ),
        )
        .unwrap();
    }
    let script = dir.join("fake-fpcalc");
    write_script(
        &script,
        &format!(
            "for last; do :; done\n\
             name=$(basename \"$last\"); name=${{name%.*}}\n\
             folder=$(basename \"$(dirname \"$last\")\")\n\
             for key in \"$folder@$name\" \"$name\"; do\n\
             [ -f '{table}/'\"$key\".json ] && exec cat '{table}/'\"$key\".json\n\
             done\nexit 1\n",
            table = table.display()
        ),
    );
    script
}
