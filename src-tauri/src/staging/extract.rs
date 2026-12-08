//! Archive extraction. zip, tar and tar.gz are read natively with path
//! traversal rejected; rar and 7z shell out to `7z`, falling back to `unar`.

use super::sheet::decode_text;
use super::{io_err, run_tool, Result, StagingError, Tools};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveKind {
    Zip,
    Tar,
    TarGz,
    Rar,
    SevenZip,
}

impl ArchiveKind {
    pub fn detect(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            return Some(Self::TarGz);
        }
        match name.rsplit_once('.')?.1 {
            "zip" => Some(Self::Zip),
            "tar" => Some(Self::Tar),
            "rar" => Some(Self::Rar),
            "7z" => Some(Self::SevenZip),
            _ => None,
        }
    }
}

const MARKER: &str = ".staging-extracted";

fn archive_stem(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive");
    let lower = name.to_ascii_lowercase();
    for suffix in [".tar.gz", ".tgz"] {
        if lower.ends_with(suffix) {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    path.file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("archive")
        .to_string()
}

/// Turns an archive member name into a relative path, rejecting anything that
/// could land outside the extraction directory.
pub fn safe_relative(name: &str) -> Result<PathBuf> {
    let unsafe_path = || StagingError::UnsafeArchivePath(name.to_string());
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(unsafe_path());
    }
    let mut out = PathBuf::new();
    for part in normalized.split('/') {
        match Path::new(part).components().next() {
            None | Some(Component::CurDir) => {}
            Some(Component::Normal(_)) if !part.contains(':') => out.push(part),
            _ => return Err(unsafe_path()),
        }
    }
    Ok(out)
}

/// Zip names without the UTF-8 flag are often GBK or Shift-JIS; decode them
/// together so the guess has enough text to work with.
fn decode_names(raw: &[Vec<u8>]) -> Vec<String> {
    if raw.iter().all(|name| std::str::from_utf8(name).is_ok()) {
        return raw
            .iter()
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect();
    }
    let joined = raw.join(&b'\n');
    let decoded = decode_text(&joined);
    let lines: Vec<String> = decoded.split('\n').map(str::to_string).collect();
    if lines.len() == raw.len() {
        lines
    } else {
        raw.iter().map(|name| decode_text(name)).collect()
    }
}

fn write_member(reader: &mut impl Read, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(io_err("create", parent))?;
    }
    let mut file = File::create(target).map_err(io_err("create", target))?;
    io::copy(reader, &mut file).map_err(io_err("write", target))?;
    Ok(())
}

fn extract_zip(archive: &Path, into: &Path) -> Result<()> {
    let file = File::open(archive).map_err(io_err("open", archive))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| StagingError::Archive(e.to_string()))?;
    let mut raw = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        let entry = zip
            .by_index_raw(index)
            .map_err(|e| StagingError::Archive(e.to_string()))?;
        raw.push(entry.name_raw().to_vec());
    }
    let names = decode_names(&raw);
    for (index, name) in names.iter().enumerate() {
        let relative = safe_relative(name)?;
        let mut entry = zip
            .by_index(index)
            .map_err(|e| StagingError::Archive(format!("{name}: {e}")))?;
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(StagingError::Unsupported(format!(
                "symlink in archive: {name}"
            )));
        }
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = into.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(io_err("create", &target))?;
        } else {
            write_member(&mut entry, &target)?;
        }
    }
    Ok(())
}

fn extract_tar(reader: impl Read, into: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|e| StagingError::Archive(e.to_string()))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| StagingError::Archive(e.to_string()))?;
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let relative = safe_relative(&name)?;
        let kind = entry.header().entry_type();
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = into.join(&relative);
        if kind.is_dir() {
            fs::create_dir_all(&target).map_err(io_err("create", &target))?;
        } else if kind.is_file() {
            write_member(&mut entry, &target)?;
        } else if !(kind.is_pax_global_extensions()
            || kind.is_pax_local_extensions()
            || kind.is_gnu_longname()
            || kind.is_gnu_longlink())
        {
            return Err(StagingError::Unsupported(format!(
                "unsupported tar entry type for {name}"
            )));
        }
    }
    Ok(())
}

fn reject_symlinks(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(io_err("read", dir))? {
        let path = entry.map_err(io_err("read", dir))?.path();
        let meta = fs::symlink_metadata(&path).map_err(io_err("stat", &path))?;
        if meta.file_type().is_symlink() {
            return Err(StagingError::UnsafeArchivePath(format!(
                "symlink {}",
                path.display()
            )));
        }
        if meta.is_dir() {
            reject_symlinks(&path)?;
        }
    }
    Ok(())
}

/// A failure that names a password or encryption can be fixed by another
/// password; anything else (an unsupported method, a corrupt volume) cannot.
fn failure_mentions_password(error: &StagingError) -> bool {
    let StagingError::ToolFailed { stderr, .. } = error else {
        return false;
    };
    let text = stderr.to_ascii_lowercase();
    text.contains("password") || text.contains("encrypted")
}

fn reset_dir(dir: &Path) -> Result<()> {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).map_err(io_err("create", dir))
}

/// Runs one extractor with the empty password first, then each configured one.
/// The empty password is passed explicitly so the tool never prompts for one
/// (stdin is null as well). Returns `Ok(true)` once an attempt succeeds.
fn extract_with_passwords(
    into: &Path,
    tools: &Tools,
    failures: &mut Vec<String>,
    password_needed: &mut bool,
    run: impl Fn(&str) -> Result<std::process::Output>,
) -> Result<bool> {
    for password in std::iter::once("").chain(tools.passwords.iter()) {
        reset_dir(into)?;
        match run(password) {
            Ok(_) => return Ok(true),
            Err(error) => {
                let retryable = failure_mentions_password(&error);
                *password_needed |= retryable;
                let message = error.to_string();
                if !failures.contains(&message) {
                    failures.push(message);
                }
                if !retryable {
                    break;
                }
            }
        }
    }
    Ok(false)
}

fn extract_external(archive: &Path, into: &Path, tools: &Tools) -> Result<()> {
    let mut failures = Vec::new();
    let mut password_needed = false;
    match &tools.seven_zip {
        Some(seven_zip) => {
            let done =
                extract_with_passwords(into, tools, &mut failures, &mut password_needed, |pw| {
                    let mut out_arg = std::ffi::OsString::from("-o");
                    out_arg.push(into);
                    let mut password_arg = std::ffi::OsString::from("-p");
                    password_arg.push(pw);
                    run_tool(
                        "7z",
                        seven_zip,
                        &[
                            "x".as_ref(),
                            "-y".as_ref(),
                            out_arg.as_os_str(),
                            password_arg.as_os_str(),
                            archive.as_os_str(),
                        ],
                    )
                })?;
            if done {
                return reject_symlinks(into);
            }
        }
        None => failures.push("7z not found (set SOUNDROBE_7Z_PATH or install 7z)".to_string()),
    }
    match &tools.unar {
        Some(unar) => {
            let done =
                extract_with_passwords(into, tools, &mut failures, &mut password_needed, |pw| {
                    run_tool(
                        "unar",
                        unar,
                        &[
                            "-q".as_ref(),
                            "-f".as_ref(),
                            "-D".as_ref(),
                            "-p".as_ref(),
                            pw.as_ref(),
                            "-o".as_ref(),
                            into.as_os_str(),
                            archive.as_os_str(),
                        ],
                    )
                })?;
            if done {
                return reject_symlinks(into);
            }
        }
        None => {
            failures.push("unar not found (set SOUNDROBE_UNAR_PATH or install unar)".to_string())
        }
    }
    if password_needed {
        let name = archive
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        return Err(StagingError::PasswordRequired(name.to_string()));
    }
    Err(StagingError::Archive(failures.join("; ")))
}

/// Extracts `archive` next to itself into `<stem>/` and returns that directory.
///
/// Content is written to a hidden partial directory and renamed into place
/// together with a marker naming the archive, so a rerun after a crash finds
/// the finished directory instead of extracting twice or colliding with it.
pub fn extract_archive(archive: &Path, kind: ArchiveKind, tools: &Tools) -> Result<PathBuf> {
    let parent = archive.parent().unwrap_or_else(|| Path::new("."));
    let archive_name = archive
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let stem = archive_stem(archive);

    let mut dest = parent.join(&stem);
    let mut attempt = 1;
    while dest.exists() {
        if fs::read_to_string(dest.join(MARKER)).is_ok_and(|marked| marked == archive_name) {
            return Ok(dest);
        }
        attempt += 1;
        dest = parent.join(format!("{stem} ({attempt})"));
    }

    let partial = parent.join(format!(".{stem}.partial"));
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial).map_err(io_err("create", &partial))?;
    let result = match kind {
        ArchiveKind::Zip => extract_zip(archive, &partial),
        ArchiveKind::Tar => File::open(archive)
            .map_err(io_err("open", archive))
            .and_then(|f| extract_tar(f, &partial)),
        ArchiveKind::TarGz => File::open(archive)
            .map_err(io_err("open", archive))
            .and_then(|f| extract_tar(flate2::read::GzDecoder::new(f), &partial)),
        ArchiveKind::Rar | ArchiveKind::SevenZip => extract_external(archive, &partial, tools),
    };
    let result = result.and_then(|()| {
        fs::write(partial.join(MARKER), &archive_name).map_err(io_err("write", &partial))
    });
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&partial);
        return Err(error);
    }
    fs::rename(&partial, &dest).map_err(io_err("rename", &partial))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::Passwords;
    use super::*;
    use std::io::Write;

    fn zip_with(path: &Path, entries: &[(&str, &str)]) {
        let mut writer = zip::ZipWriter::new(File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in entries {
            if name.ends_with('/') {
                writer.add_directory(*name, options).unwrap();
            } else {
                writer.start_file(*name, options).unwrap();
                writer.write_all(body.as_bytes()).unwrap();
            }
        }
        writer.finish().unwrap();
    }

    fn tar_gz_with(path: &Path, entries: &[(&str, &str)], gzip: bool) {
        let mut buffer = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut buffer);
            for (name, body) in entries {
                let mut header = tar::Header::new_gnu();
                header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
                header.set_size(body.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append(&header, body.as_bytes()).unwrap();
            }
            builder.finish().unwrap();
        }
        if gzip {
            let mut encoder = flate2::write::GzEncoder::new(
                File::create(path).unwrap(),
                flate2::Compression::fast(),
            );
            encoder.write_all(&buffer).unwrap();
            encoder.finish().unwrap();
        } else {
            fs::write(path, buffer).unwrap();
        }
    }

    #[test]
    fn zip_extracts_into_a_stem_dir_with_nested_folders() {
        let dir = TempDir::new();
        let archive = dir.join("Faith.zip");
        zip_with(
            &archive,
            &[
                ("1987 - Faith/", ""),
                ("1987 - Faith/01.flac", "audio"),
                ("1987 - Faith/Scans/front.png", "png"),
            ],
        );
        let out = extract_archive(&archive, ArchiveKind::Zip, &tools()).unwrap();
        assert_eq!(out, dir.join("Faith"));
        assert_eq!(
            fs::read_to_string(out.join("1987 - Faith/Scans/front.png")).unwrap(),
            "png"
        );
        assert_eq!(
            fs::read_to_string(out.join("1987 - Faith/01.flac")).unwrap(),
            "audio"
        );
    }

    #[test]
    fn zip_with_a_traversal_entry_is_rejected_and_writes_nothing_outside() {
        let dir = TempDir::new();
        let sandbox = dir.join("sandbox");
        fs::create_dir(&sandbox).unwrap();
        let archive = sandbox.join("evil.zip");
        zip_with(&archive, &[("ok.flac", "a"), ("../evil.txt", "pwned")]);
        let err = extract_archive(&archive, ArchiveKind::Zip, &tools()).unwrap_err();
        assert!(matches!(err, StagingError::UnsafeArchivePath(_)), "{err}");
        assert!(!dir.join("evil.txt").exists());
        assert!(
            !sandbox.join("evil").exists(),
            "a rejected archive leaves no half-extracted dir"
        );
        assert_eq!(tree(&sandbox), ["evil.zip"]);
    }

    #[test]
    fn tar_gz_and_plain_tar_extract_and_reject_traversal() {
        let dir = TempDir::new();
        let tgz = dir.join("album.tar.gz");
        tar_gz_with(&tgz, &[("a/01.flac", "x"), ("a/cover.jpg", "y")], true);
        let out = extract_archive(&tgz, ArchiveKind::TarGz, &tools()).unwrap();
        assert_eq!(out, dir.join("album"));
        assert_eq!(
            tree(&out),
            [".staging-extracted", "a/01.flac", "a/cover.jpg"]
        );

        let plain = dir.join("plain.tar");
        tar_gz_with(&plain, &[("../../evil.txt", "pwned")], false);
        let err = extract_archive(&plain, ArchiveKind::Tar, &tools()).unwrap_err();
        assert!(matches!(err, StagingError::UnsafeArchivePath(_)), "{err}");
        assert!(!dir.join("plain").exists());
    }

    #[test]
    fn absolute_drive_and_backslash_traversal_names_are_unsafe() {
        for bad in [
            "/etc/passwd",
            "C:\\Windows\\x",
            "a/../../b",
            "..\\b",
            "a/C:/x",
        ] {
            assert!(safe_relative(bad).is_err(), "{bad}");
        }
        assert_eq!(safe_relative("./a//b/").unwrap(), PathBuf::from("a/b"));
        assert_eq!(
            safe_relative("a\\b.flac").unwrap(),
            PathBuf::from("a/b.flac")
        );
    }

    #[test]
    fn non_utf8_zip_names_are_decoded_as_gbk() {
        let names = [
            "七里香/01.我的地盘.flac",
            "七里香/02.七里香.flac",
            "七里香/03.借口.flac",
        ];
        let raw: Vec<Vec<u8>> = names
            .iter()
            .map(|n| encoding_rs::GBK.encode(n).0.into_owned())
            .collect();
        assert!(raw.iter().any(|n| std::str::from_utf8(n).is_err()));
        assert_eq!(decode_names(&raw), names);
    }

    #[test]
    fn rerun_after_a_crash_before_the_archive_was_consumed_reuses_the_finished_dir() {
        let dir = TempDir::new();
        let archive = dir.join("a.zip");
        zip_with(&archive, &[("x.flac", "1")]);
        let first = extract_archive(&archive, ArchiveKind::Zip, &tools()).unwrap();
        fs::write(first.join("x.flac"), "edited since").unwrap();
        let second = extract_archive(&archive, ArchiveKind::Zip, &tools()).unwrap();
        assert_eq!(first, second);
        assert_eq!(
            fs::read_to_string(second.join("x.flac")).unwrap(),
            "edited since",
            "must not extract over the dir"
        );
    }

    #[test]
    fn an_unrelated_dir_with_the_archive_stem_is_not_overwritten() {
        let dir = TempDir::new();
        touch(&dir.join("a/mine.txt"), "keep");
        let archive = dir.join("a.zip");
        zip_with(&archive, &[("x.flac", "1")]);
        let out = extract_archive(&archive, ArchiveKind::Zip, &tools()).unwrap();
        assert_eq!(out, dir.join("a (2)"));
        assert_eq!(fs::read_to_string(dir.join("a/mine.txt")).unwrap(), "keep");
    }

    fn fake_extractor(path: &Path, body: &str) {
        // Both 7z (`-o<dir>`) and unar (`-o <dir>`) name the output after -o.
        write_script(
            path,
            &format!("out=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) out=\"$2\"; shift;; -o*) out=\"${{1#-o}}\";; esac; shift; done\n{body}\n"),
        );
    }

    #[test]
    fn rar_goes_through_the_overridable_7z_binary() {
        let dir = TempDir::new();
        let seven = dir.join("fake7z");
        fake_extractor(
            &seven,
            "mkdir -p \"$out/Album SACD/Artwork\"\necho iso > \"$out/Album SACD/X.iso\"",
        );
        let archive = dir.join("Tamaki.rar");
        fs::write(&archive, "Rar!").unwrap();
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        let out = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap();
        assert_eq!(out, dir.join("Tamaki"));
        assert!(out.join("Album SACD/X.iso").is_file());
    }

    #[test]
    fn unar_is_the_fallback_when_7z_fails_and_both_missing_names_both() {
        let dir = TempDir::new();
        let seven = dir.join("fake7z");
        write_script(&seven, "echo boom >&2\nexit 2\n");
        let unar = dir.join("fakeunar");
        fake_extractor(&unar, "mkdir -p \"$out\"\necho from-unar > \"$out/x.flac\"");
        let archive = dir.join("a.7z");
        fs::write(&archive, "7z").unwrap();
        let mut tools = tools();
        tools.seven_zip = Some(seven.clone());
        tools.unar = Some(unar);
        let out = extract_archive(&archive, ArchiveKind::SevenZip, &tools).unwrap();
        assert_eq!(
            fs::read_to_string(out.join("x.flac")).unwrap().trim(),
            "from-unar"
        );

        let archive = dir.join("b.rar");
        fs::write(&archive, "Rar!").unwrap();
        tools.seven_zip = None;
        tools.unar = None;
        let err = extract_archive(&archive, ArchiveKind::Rar, &tools)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("7z not found") && err.contains("unar not found"),
            "{err}"
        );
    }

    /// A 7z/unar stand-in that extracts only when handed `secret`, and says
    /// the way the real tools do that a password is the problem otherwise.
    fn password_gated(path: &Path, flag: &str, secret: &str, log: &Path) {
        write_script(
            path,
            &format!(
                "out=\npw=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) out=\"$2\"; shift;; -o*) out=\"${{1#-o}}\";; {flag}) pw=\"$2\"; shift;; esac; shift; done\n\
echo \"[$pw]\" >> '{log}'\n\
if [ \"$pw\" = '{secret}' ]; then mkdir -p \"$out\"; echo ok > \"$out/x.flac\"; exit 0; fi\n\
echo 'ERROR: Wrong password' >&2\nexit 2\n",
                log = log.display()
            ),
        );
    }

    #[test]
    fn the_configured_password_that_opens_the_archive_is_found() {
        let dir = TempDir::new();
        let log = dir.join("seven.log");
        let seven = dir.join("fake7z");
        // 7z takes the password glued on (`-pSECRET`); the script splits it.
        write_script(
            &seven,
            &format!(
                "out=\npw=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o*) out=\"${{1#-o}}\";; -p*) pw=\"${{1#-p}}\";; esac; shift; done\necho \"[$pw]\" >> '{log}'\nif [ \"$pw\" = 'hunter2' ]; then mkdir -p \"$out\"; echo ok > \"$out/x.flac\"; exit 0; fi\necho 'ERROR: Wrong password' >&2\nexit 2\n",
                log = log.display()
            ),
        );
        let archive = dir.join("Album.rar");
        fs::write(&archive, "Rar!").unwrap();
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.passwords = Passwords::new(vec!["nope".into(), "hunter2".into()]);
        let out = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap();
        assert!(out.join("x.flac").is_file());
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "[]\n[nope]\n[hunter2]\n",
            "an explicit empty password goes first so the tool never prompts, then each configured one in order"
        );
    }

    #[test]
    fn rar5_that_p7zip_cannot_read_falls_to_unar_with_the_password() {
        let dir = TempDir::new();
        let seven = dir.join("fake7z");
        let seven_calls = dir.join("seven.log");
        write_script(
            &seven,
            &format!("echo call >> '{}'\necho 'ERROR: Unsupported Method' >&2\nexit 2\n", seven_calls.display()),
        );
        let unar_log = dir.join("unar.log");
        let unar = dir.join("fakeunar");
        password_gated(&unar, "-p", "hunter2", &unar_log);
        let archive = dir.join("Album.rar");
        fs::write(&archive, "Rar!").unwrap();
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.unar = Some(unar);
        tools.passwords = Passwords::new(vec!["hunter2".into()]);
        let out = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap();
        assert!(out.join("x.flac").is_file());
        assert_eq!(
            fs::read_to_string(&seven_calls).unwrap().lines().count(),
            1,
            "a failure that does not name a password cannot be fixed by one, so 7z is not retried"
        );
        assert_eq!(fs::read_to_string(&unar_log).unwrap(), "[]\n[hunter2]\n");
    }

    #[test]
    fn no_working_password_is_a_distinct_error_and_leaves_nothing_behind() {
        let dir = TempDir::new();
        let unar = dir.join("fakeunar");
        password_gated(&unar, "-p", "hunter2", &dir.join("unar.log"));
        let archive = dir.join("Album.rar");
        fs::write(&archive, "Rar!").unwrap();
        let mut tools = tools();
        tools.seven_zip = None;
        tools.unar = Some(unar);
        tools.passwords = Passwords::new(vec!["wrong".into()]);
        let err = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap_err();
        assert!(
            matches!(&err, StagingError::PasswordRequired(name) if name == "Album.rar"),
            "{err}"
        );
        assert!(
            !err.to_string().contains("wrong"),
            "configured passwords never reach error text: {err}"
        );
        assert_eq!(tree(dir.path()), ["Album.rar", "fakeunar", "unar.log"]);

        tools.passwords = Passwords::default();
        let err = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap_err();
        assert!(matches!(err, StagingError::PasswordRequired(_)), "{err}");
    }

    #[test]
    fn passwords_are_redacted_from_debug_output() {
        let tools = Tools {
            passwords: Passwords::new(vec!["hunter2".into()]),
            ..tools()
        };
        assert!(!format!("{tools:?}").contains("hunter2"));
    }

    #[test]
    fn external_extractor_that_plants_a_symlink_is_rejected() {
        let dir = TempDir::new();
        let seven = dir.join("fake7z");
        fake_extractor(&seven, "ln -s /etc \"$out/escape\"");
        let archive = dir.join("a.rar");
        fs::write(&archive, "Rar!").unwrap();
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.unar = None;
        let err = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap_err();
        assert!(err.to_string().contains("symlink"), "{err}");
        assert!(!dir.join("a").exists());
    }

    #[test]
    fn detect_recognizes_archive_kinds_case_insensitively() {
        let kind = |name: &str| ArchiveKind::detect(Path::new(name));
        assert_eq!(kind("A.ZIP"), Some(ArchiveKind::Zip));
        assert_eq!(kind("a.tar.gz"), Some(ArchiveKind::TarGz));
        assert_eq!(kind("a.tgz"), Some(ArchiveKind::TarGz));
        assert_eq!(kind("a.RAR"), Some(ArchiveKind::Rar));
        assert_eq!(kind("a.7z"), Some(ArchiveKind::SevenZip));
        assert_eq!(kind("a.flac"), None);
    }
}
