//! SACD ISO conversion: `sacd_extract` pulls DSF tracks out of the image and
//! ffmpeg turns each into 24-bit / 88.2 kHz FLAC (the toolbox `dsf-to-flac`
//! defaults).

use super::{extension_lower, io_err, run_tool, sanitize_component, Result, StagingError, Tools};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

fn find_dsf(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(io_err("read", dir))? {
        let path = entry.map_err(io_err("read", dir))?.path();
        if path.is_dir() {
            find_dsf(&path, out)?;
        } else if extension_lower(&path) == "dsf" {
            out.push(path);
        }
    }
    Ok(())
}

/// Converts `iso` into FLAC tracks and returns them.
///
/// Tracks land next to the ISO (where artwork and logs usually sit), or in a
/// `<stem>/` subfolder when the folder holds several ISOs so discs cannot
/// overwrite each other. Extraction happens in a hidden scratch directory and
/// each FLAC is renamed into place, so a rerun overwrites cleanly.
pub fn convert_sacd(iso: &Path, tools: &Tools) -> Result<Vec<PathBuf>> {
    let extractor = tools
        .sacd_extract
        .as_ref()
        .ok_or_else(|| StagingError::ToolMissing {
            tool: "sacd_extract".into(),
            hint: "set SOUNDROBE_SACD_EXTRACT_PATH or install sacd_extract".into(),
        })?;
    let parent = iso.parent().unwrap_or_else(|| Path::new("."));
    let stem = iso.file_stem().and_then(|s| s.to_str()).unwrap_or("disc");
    let isos = fs::read_dir(parent)
        .map_err(io_err("read", parent))?
        .filter_map(|e| e.ok())
        .filter(|e| extension_lower(&e.path()) == "iso")
        .count();
    let out_dir = if isos > 1 {
        parent.join(sanitize_component(stem))
    } else {
        parent.to_path_buf()
    };

    let scratch = parent.join(format!(".sacd-{}.partial", sanitize_component(stem)));
    let _ = fs::remove_dir_all(&scratch);
    fs::create_dir_all(&scratch).map_err(io_err("create", &scratch))?;
    let result = convert_into(extractor, iso, &scratch, &out_dir, tools);
    let _ = fs::remove_dir_all(&scratch);
    result
}

fn convert_into(
    extractor: &Path,
    iso: &Path,
    scratch: &Path,
    out_dir: &Path,
    tools: &Tools,
) -> Result<Vec<PathBuf>> {
    run_tool(
        "sacd_extract",
        extractor,
        &[
            "-2".as_ref(),
            "-s".as_ref(),
            "-c".as_ref(),
            "-i".as_ref(),
            iso.as_os_str(),
            "-y".as_ref(),
            scratch.as_os_str(),
        ],
    )?;
    let mut dsf = Vec::new();
    find_dsf(scratch, &mut dsf)?;
    dsf.sort();
    if dsf.is_empty() {
        return Err(StagingError::Unsupported(format!(
            "sacd_extract produced no DSF tracks from {}",
            iso.display()
        )));
    }
    fs::create_dir_all(out_dir).map_err(io_err("create", out_dir))?;
    let mut outputs = Vec::new();
    for track in dsf {
        let stem = track
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("track");
        let name = format!("{}.flac", sanitize_component(stem));
        let target = out_dir.join(&name);
        let temp = out_dir.join(format!(".{name}.tmp.flac"));
        let mut args: Vec<OsString> = ["-nostdin", "-v", "error", "-y", "-i"]
            .map(OsString::from)
            .into();
        args.push(track.into());
        args.extend(
            [
                "-map",
                "0:a:0",
                "-af",
                "lowpass=f=30000,aresample=osr=88200",
                "-sample_fmt",
                "s32",
                "-bits_per_raw_sample",
                "24",
                "-map_metadata",
                "0",
                "-c:a",
                "flac",
            ]
            .map(OsString::from),
        );
        args.push(temp.clone().into());
        let refs: Vec<&std::ffi::OsStr> = args.iter().map(OsString::as_os_str).collect();
        if let Err(error) = run_tool("ffmpeg", &tools.ffmpeg, &refs) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        fs::rename(&temp, &target).map_err(io_err("rename", &temp))?;
        outputs.push(target);
    }
    Ok(outputs)
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use lofty::file::AudioFile;

    /// A stand-in for `sacd_extract`: records its arguments and drops two
    /// synthetic DSF tracks under the `-y` directory, in an album subfolder as
    /// the real tool does.
    fn fake_extractor(dir: &Path) -> (PathBuf, PathBuf) {
        let dsf = dir.join("fixture.dsf");
        write_dsf(&dsf, 22);
        let script = dir.join("sacd_extract");
        let args = dir.join("args.txt");
        write_script(
            &script,
            &format!(
                "echo \"$@\" > '{args}'\nwhile [ $# -gt 0 ]; do [ \"$1\" = -y ] && out=\"$2\"; shift; done\nmkdir -p \"$out/Album Stereo\"\ncp '{dsf}' \"$out/Album Stereo/01. First.dsf\"\ncp '{dsf}' \"$out/Album Stereo/02. Second.dsf\"\n",
                args = args.display(),
                dsf = dsf.display()
            ),
        );
        (script, args)
    }

    #[test]
    fn iso_becomes_24_bit_88k_flac_tracks_next_to_the_iso() {
        let dir = TempDir::new();
        let album = dir.join("Album SACD");
        fs::create_dir_all(&album).unwrap();
        let iso = album.join("Album.iso");
        fs::write(&iso, "iso").unwrap();
        touch(&album.join("Artwork/front.jpg"), "jpg");
        let (script, args) = fake_extractor(dir.path());
        let mut tools = tools();
        tools.sacd_extract = Some(script);

        let tracks = convert_sacd(&iso, &tools).unwrap();

        assert_eq!(
            tracks,
            [album.join("01. First.flac"), album.join("02. Second.flac")]
        );
        let recorded = fs::read_to_string(args).unwrap();
        assert!(
            recorded.starts_with(&format!("-2 -s -c -i {} -y ", iso.display())),
            "{recorded}"
        );
        let props = lofty::read_from_path(&tracks[0]).unwrap();
        assert_eq!(props.properties().sample_rate(), Some(88_200));
        assert_eq!(props.properties().bit_depth(), Some(24));
        assert!(
            props.properties().duration().as_millis() > 200,
            "audio must survive the conversion"
        );
        assert_eq!(
            tree(&album),
            [
                "01. First.flac",
                "02. Second.flac",
                "Album.iso",
                "Artwork/front.jpg"
            ]
        );
        assert_eq!(
            tree(dir.path())
                .iter()
                .filter(|p| p.contains(".sacd-"))
                .count(),
            0,
            "scratch is removed"
        );
    }

    #[test]
    fn several_isos_in_one_folder_get_their_own_subfolder() {
        let dir = TempDir::new();
        let album = dir.join("Box");
        fs::create_dir_all(&album).unwrap();
        fs::write(album.join("Disc1.iso"), "a").unwrap();
        fs::write(album.join("Disc2.iso"), "b").unwrap();
        let (script, _) = fake_extractor(dir.path());
        let mut tools = tools();
        tools.sacd_extract = Some(script);
        let one = convert_sacd(&album.join("Disc1.iso"), &tools).unwrap();
        let two = convert_sacd(&album.join("Disc2.iso"), &tools).unwrap();
        assert_eq!(one[0], album.join("Disc1/01. First.flac"));
        assert_eq!(two[0], album.join("Disc2/01. First.flac"));
    }

    #[test]
    fn missing_sacd_extract_is_an_explicit_error_naming_the_binary() {
        let dir = TempDir::new();
        let iso = dir.join("a.iso");
        fs::write(&iso, "iso").unwrap();
        let mut tools = tools();
        tools.sacd_extract = None;
        let err = convert_sacd(&iso, &tools).unwrap_err().to_string();
        assert!(
            err.contains("sacd_extract not found") && err.contains("SOUNDROBE_SACD_EXTRACT_PATH"),
            "{err}"
        );
    }

    #[test]
    fn extractor_failure_or_empty_output_fails_loudly_and_leaves_no_scratch() {
        let dir = TempDir::new();
        let iso = dir.join("a.iso");
        fs::write(&iso, "iso").unwrap();
        let mut tools = tools();
        let broken = dir.join("broken");
        write_script(&broken, "echo 'not an SACD' >&2\nexit 1\n");
        tools.sacd_extract = Some(broken);
        let err = convert_sacd(&iso, &tools).unwrap_err().to_string();
        assert!(
            err.contains("sacd_extract failed") && err.contains("not an SACD"),
            "{err}"
        );

        let empty = dir.join("empty");
        write_script(&empty, "exit 0\n");
        tools.sacd_extract = Some(empty);
        let err = convert_sacd(&iso, &tools).unwrap_err().to_string();
        assert!(err.contains("no DSF tracks"), "{err}");
        assert_eq!(tree(dir.path()), ["a.iso", "broken", "empty"]);
    }
}
