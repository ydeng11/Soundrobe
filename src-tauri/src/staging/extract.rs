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

/// The name an archive extracts to: the file name without its archive
/// extension, and for a split set without the volume marker either.
fn archive_stem(path: &Path) -> String {
    static VOLUME_MARKER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive");
    let lower = name.to_ascii_lowercase();
    let stem = 'stem: {
        for suffix in [".tar.gz", ".tgz"] {
            if lower.ends_with(suffix) {
                break 'stem name[..name.len() - suffix.len()].to_string();
            }
        }
        path.file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("archive")
            .to_string()
    };
    let marker = VOLUME_MARKER
        .get_or_init(|| regex::Regex::new(r"(?i)\.(?:part\d+|7z|zip)$").expect("static regex"));
    let trimmed = marker.replace(&stem, "");
    if trimmed.is_empty() {
        stem
    } else {
        trimmed.into_owned()
    }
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

fn zip_is_encrypted(archive: &Path) -> Result<bool> {
    let file = File::open(archive).map_err(io_err("open", archive))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| StagingError::Archive(e.to_string()))?;
    for index in 0..zip.len() {
        let entry = zip
            .by_index_raw(index)
            .map_err(|e| StagingError::Archive(e.to_string()))?;
        if entry.encrypted() {
            return Ok(true);
        }
    }
    Ok(false)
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

/// One archive member as the listing tools report it.
#[derive(Debug, PartialEq, Eq)]
struct Member {
    name: String,
    link: bool,
}

/// A name that is absolute, climbs out with `..`, or starts at a drive. Unlike
/// [`safe_relative`] a `:` elsewhere in a name is fine: it is a legal filename
/// character on the systems these archives come from.
fn escapes_the_extraction_dir(name: &str) -> bool {
    let normalized = name.replace('\\', "/");
    let drive = {
        let mut chars = normalized.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':')
    };
    normalized.starts_with('/') || drive || normalized.split('/').any(|part| part == "..")
}

/// Refuses an archive that holds a link or a name leading out of the
/// extraction dir. The extractors would write through such a link, so this has
/// to run on the listing, before they extract anything.
fn vet_members(archive: &Path, members: &[Member]) -> Result<()> {
    let archive_name = archive
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    for member in members {
        if member.link {
            return Err(StagingError::UnsafeArchivePath(format!(
                "symlink or hard link {:?} in {archive_name}",
                member.name
            )));
        }
        if escapes_the_extraction_dir(&member.name) {
            return Err(StagingError::UnsafeArchivePath(format!(
                "{:?} in {archive_name} leads outside the extraction folder",
                member.name
            )));
        }
    }
    Ok(())
}

/// Members from `7z l -slt`: `Key = value` blocks after a `----------` rule.
/// A link shows as a `Symbolic Link`/`Hard Link` value or as an `l` mode
/// (`A_ lrwxrwxrwx`, `lrwxr-xr-x`).
fn parse_7z_listing(text: &str) -> Vec<Member> {
    let mut members = Vec::new();
    let mut current: Option<Member> = None;
    let mut in_members = false;
    for line in text.lines() {
        if !in_members {
            in_members = line.trim() == "----------";
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else {
            if line.trim().is_empty() {
                members.extend(current.take());
            }
            continue;
        };
        match key.trim() {
            "Path" => {
                members.extend(current.take());
                current = Some(Member {
                    name: value.to_string(),
                    link: false,
                });
            }
            "Symbolic Link" | "Hard Link" | "Link" if !value.trim().is_empty() => {
                if let Some(member) = &mut current {
                    member.link = true;
                }
            }
            "Attributes" | "Mode" => {
                let unix_mode = value.split_whitespace().last().unwrap_or_default();
                if unix_mode.len() == 10 && unix_mode.starts_with('l') {
                    if let Some(member) = &mut current {
                        member.link = true;
                    }
                }
            }
            _ => {}
        }
    }
    members.extend(current);
    members
}

fn parse_lsar_listing(json: &[u8]) -> Result<Vec<Member>> {
    let listing: serde_json::Value = serde_json::from_slice(json)
        .map_err(|e| StagingError::Archive(format!("unreadable lsar listing: {e}")))?;
    let truthy = |value: Option<&serde_json::Value>| match value {
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(serde_json::Value::Number(number)) => number.as_i64().unwrap_or(0) != 0,
        _ => false,
    };
    let contents = listing
        .get("lsarContents")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| StagingError::Archive("lsar listing has no contents".into()))?;
    Ok(contents
        .iter()
        .filter(|entry| !truthy(entry.get("XADIsResourceFork")))
        .map(|entry| Member {
            name: entry
                .get("XADFileName")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            link: truthy(entry.get("XADIsLink")) || truthy(entry.get("XADIsHardLink")),
        })
        .collect())
}

/// Runs one extractor with the empty password first, then each configured one.
/// The empty password is passed explicitly so the tool never prompts for one
/// (stdin is null as well). Returns `Ok(true)` once an attempt succeeds. An
/// archive refused as unsafe ends the whole extraction: no other tool or
/// password gets to try it.
fn extract_with_passwords(
    into: &Path,
    tools: &Tools,
    failures: &mut Vec<String>,
    password_needed: &mut bool,
    run: impl Fn(&str) -> Result<()>,
) -> Result<bool> {
    for password in std::iter::once("").chain(tools.passwords.iter()) {
        reset_dir(into)?;
        match run(password) {
            Ok(()) => return Ok(true),
            Err(error @ StagingError::UnsafeArchivePath(_)) => return Err(error),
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
                    let mut password_arg = std::ffi::OsString::from("-p");
                    password_arg.push(pw);
                    let listing = run_tool(
                        "7z",
                        seven_zip,
                        &[
                            "l".as_ref(),
                            "-slt".as_ref(),
                            password_arg.as_os_str(),
                            archive.as_os_str(),
                        ],
                    )?;
                    vet_members(
                        archive,
                        &parse_7z_listing(&String::from_utf8_lossy(&listing.stdout)),
                    )?;
                    let mut out_arg = std::ffi::OsString::from("-o");
                    out_arg.push(into);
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
                    .map(drop)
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
                    let lsar = tools
                        .lsar
                        .as_ref()
                        .ok_or_else(|| StagingError::ToolMissing {
                            tool: "lsar".into(),
                            hint: "the archive cannot be inspected before unar extracts it; \
                               set SOUNDROBE_LSAR_PATH or install unar with lsar"
                                .into(),
                        })?;
                    let listing = run_tool(
                        "lsar",
                        lsar,
                        &[
                            "-j".as_ref(),
                            "-p".as_ref(),
                            pw.as_ref(),
                            archive.as_os_str(),
                        ],
                    )?;
                    vet_members(archive, &parse_lsar_listing(&listing.stdout)?)?;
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
                    .map(drop)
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
        // The built-in reader cannot decrypt, so a protected zip goes through
        // the external tools and the password loop like a RAR.
        ArchiveKind::Zip if zip_is_encrypted(archive)? => {
            extract_external(archive, &partial, tools)
        }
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

#[cfg(all(test, unix))]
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
    fn zip_with_a_symlink_entry_is_rejected_and_writes_nothing() {
        // A symlink member could point later staging writes outside the
        // extraction directory, so the built-in reader refuses the archive.
        let dir = TempDir::new();
        let archive = dir.join("linked.zip");
        let mut writer = zip::ZipWriter::new(File::create(&archive).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("ok.flac", options).unwrap();
        writer.write_all(b"audio").unwrap();
        writer.add_symlink("escape", "/etc", options).unwrap();
        writer.finish().unwrap();
        let err = extract_archive(&archive, ArchiveKind::Zip, &tools()).unwrap_err();
        assert!(
            matches!(&err, StagingError::Unsupported(m) if m == "symlink in archive: escape"),
            "{err}"
        );
        assert_eq!(tree(dir.path()), ["linked.zip"]);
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
            &format!("[ \"$1\" = l ] && exit 0\nout=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) out=\"$2\"; shift;; -o*) out=\"${{1#-o}}\";; esac; shift; done\n{body}\n"),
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
        tools.lsar = Some(fake_lsar(&dir.join("fakelsar"), "[]"));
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
                "[ \"$1\" = l ] && exit 0\nout=\npw=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o*) out=\"${{1#-o}}\";; -p*) pw=\"${{1#-p}}\";; esac; shift; done\necho \"[$pw]\" >> '{log}'\nif [ \"$pw\" = 'hunter2' ]; then mkdir -p \"$out\"; echo ok > \"$out/x.flac\"; exit 0; fi\necho 'ERROR: Wrong password' >&2\nexit 2\n",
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

    /// A zip whose entries carry the encryption flag, as `zip -P` writes them.
    /// The built-in reader cannot decrypt, so only the flag matters here.
    fn encrypted_zip(path: &Path) {
        zip_with(path, &[("Album/01.flac", "audio")]);
        let mut bytes = fs::read(path).unwrap();
        for (signature, flags_at) in [(b"PK\x03\x04", 6), (b"PK\x01\x02", 8)] {
            let starts: Vec<_> = bytes
                .windows(4)
                .enumerate()
                .filter(|(_, w)| w == signature)
                .map(|(i, _)| i)
                .collect();
            for start in starts {
                bytes[start + flags_at] |= 1;
            }
        }
        fs::write(path, bytes).unwrap();
    }

    fn glued_password_7z(path: &Path, secret: &str, log: &Path) {
        write_script(
            path,
            &format!(
                "[ \"$1\" = l ] && exit 0\nout=\npw=\nwhile [ $# -gt 0 ]; do case \"$1\" in -o*) out=\"${{1#-o}}\";; -p*) pw=\"${{1#-p}}\";; esac; shift; done\necho \"[$pw]\" >> '{log}'\nif [ \"$pw\" = '{secret}' ]; then mkdir -p \"$out\"; echo ok > \"$out/x.flac\"; exit 0; fi\necho 'ERROR: Wrong password' >&2\nexit 2\n",
                log = log.display()
            ),
        );
    }

    #[test]
    fn a_password_protected_zip_is_opened_with_the_configured_password() {
        let dir = TempDir::new();
        let archive = dir.join("Album.zip");
        encrypted_zip(&archive);
        let log = dir.join("seven.log");
        let seven = dir.join("fake7z");
        glued_password_7z(&seven, "hunter2", &log);
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.passwords = Passwords::new(vec!["nope".into(), "hunter2".into()]);
        let out = extract_archive(&archive, ArchiveKind::Zip, &tools).unwrap();
        assert!(out.join("x.flac").is_file());
        assert_eq!(fs::read_to_string(&log).unwrap(), "[]\n[nope]\n[hunter2]\n");
    }

    #[test]
    fn a_password_protected_zip_no_configured_password_opens_waits_for_one() {
        let dir = TempDir::new();
        let archive = dir.join("Album.zip");
        encrypted_zip(&archive);
        let seven = dir.join("fake7z");
        glued_password_7z(&seven, "hunter2", &dir.join("seven.log"));
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.passwords = Passwords::new(vec!["nope".into()]);
        let error = extract_archive(&archive, ArchiveKind::Zip, &tools).unwrap_err();
        assert!(
            matches!(error, StagingError::PasswordRequired(_)),
            "{error}"
        );
        assert!(!dir.join("Album").exists());
    }

    #[test]
    fn rar5_that_p7zip_cannot_read_falls_to_unar_with_the_password() {
        let dir = TempDir::new();
        let seven = dir.join("fake7z");
        let seven_calls = dir.join("seven.log");
        write_script(
            &seven,
            &format!(
                "echo call >> '{}'\necho 'ERROR: Unsupported Method' >&2\nexit 2\n",
                seven_calls.display()
            ),
        );
        let unar_log = dir.join("unar.log");
        let unar = dir.join("fakeunar");
        password_gated(&unar, "-p", "hunter2", &unar_log);
        let archive = dir.join("Album.rar");
        fs::write(&archive, "Rar!").unwrap();
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.unar = Some(unar);
        tools.lsar = Some(fake_lsar(&dir.join("fakelsar"), "[]"));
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
        tools.lsar = Some(fake_lsar(&dir.join("fakelsar"), "[]"));
        tools.passwords = Passwords::new(vec!["wrong".into()]);
        let err = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap_err();
        assert!(
            matches!(&err, StagingError::PasswordRequired(name) if name == "Album.rar"),
            "{err}"
        );
        assert!(
            !err.to_string().contains("wrong"),
            "a tried password never reaches error text: {err}"
        );
        assert_eq!(
            tree(dir.path()),
            ["Album.rar", "fakelsar", "fakeunar", "unar.log"]
        );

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

    /// A 7z stand-in that answers `l -slt` with `listing` and logs every
    /// other invocation (an extraction) to `log`.
    fn listing_7z(path: &Path, listing: &str, log: &Path) {
        write_script(
            path,
            &format!(
                "if [ \"$1\" = l ]; then cat <<'LISTING'\n{listing}\nLISTING\nexit 0; fi\necho \"$*\" >> '{log}'\nexit 0\n",
                log = log.display()
            ),
        );
    }

    fn listing_entry(path: &str, attributes: &str) -> String {
        format!("Path = {path}\nSize = 4\nAttributes = {attributes}\nCRC = 00000000\n\n")
    }

    #[test]
    fn an_archive_whose_listing_holds_a_symlink_is_refused_before_anything_is_extracted() {
        // `a -> /config` followed by `a/staging.json` would write through the
        // link, outside the extraction dir, before any after-the-fact check runs.
        let dir = TempDir::new();
        let log = dir.join("calls.log");
        let seven = dir.join("fake7z");
        let listing = format!(
            "Path = evil.rar\nType = Rar\n\n----------\n{}{}",
            listing_entry("a", "A_ lrwxrwxrwx"),
            listing_entry("a/staging.json", "A_ -rw-r--r--")
        );
        listing_7z(&seven, &listing, &log);
        let unar_log = dir.join("unar.log");
        let unar = dir.join("fakeunar");
        write_script(&unar, &format!("echo \"$*\" >> '{}'\n", unar_log.display()));
        let archive = dir.join("evil.rar");
        fs::write(&archive, "Rar!").unwrap();
        let mut tools = tools();
        tools.seven_zip = Some(seven);
        tools.unar = Some(unar);
        tools.lsar = Some(fake_lsar(&dir.join("fakelsar"), "[]"));
        let err = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap_err();
        assert!(
            matches!(&err, StagingError::UnsafeArchivePath(m) if m.contains("symlink") && m.contains('a')),
            "{err}"
        );
        assert!(!log.exists(), "7z must never be asked to extract");
        assert!(
            !unar_log.exists(),
            "an unsafe archive is refused, not retried with another tool"
        );
        assert_eq!(tree(dir.path()).len(), 4, "{:?}", tree(dir.path()));
    }

    #[test]
    fn listed_hard_links_absolute_paths_and_parent_traversal_are_refused_too() {
        for (name, entry) in [
            (
                "hard link",
                "Path = h\nSize = 4\nAttributes = A_ -rw-r--r--\nHard Link = other\n\n",
            ),
            (
                "symbolic link key",
                "Path = s\nSize = 4\nSymbolic Link = /etc\n\n",
            ),
            ("absolute", "Path = /etc/cron.d/x\nSize = 4\n\n"),
            ("traversal", "Path = ok/../../x\nSize = 4\n\n"),
            ("backslash traversal", "Path = ..\\x\nSize = 4\n\n"),
        ] {
            let dir = TempDir::new();
            let log = dir.join("calls.log");
            let seven = dir.join("fake7z");
            listing_7z(&seven, &format!("Path = a.7z\n\n----------\n{entry}"), &log);
            let archive = dir.join("a.7z");
            fs::write(&archive, "7z").unwrap();
            let mut tools = tools();
            tools.seven_zip = Some(seven);
            tools.unar = None;
            let err = extract_archive(&archive, ArchiveKind::SevenZip, &tools).unwrap_err();
            assert!(
                matches!(err, StagingError::UnsafeArchivePath(_)),
                "{name}: {err}"
            );
            assert!(!log.exists(), "{name}: nothing may be extracted");
        }
    }

    #[test]
    fn unar_archives_are_vetted_through_lsar_before_unar_extracts() {
        let dir = TempDir::new();
        let unar_log = dir.join("unar.log");
        let unar = dir.join("fakeunar");
        write_script(&unar, &format!("echo \"$*\" >> '{}'\n", unar_log.display()));
        let mut tools = tools();
        tools.seven_zip = None;
        tools.unar = Some(unar);
        let archive = dir.join("evil.rar");
        fs::write(&archive, "Rar!").unwrap();

        tools.lsar = Some(fake_lsar(
            &dir.join("fakelsar"),
            r#"{"lsarContents":[{"XADFileName":"a","XADIsLink":true,"XADLinkDestination":"/etc"},{"XADFileName":"a/staging.json"}]}"#,
        ));
        let err = extract_archive(&archive, ArchiveKind::Rar, &tools).unwrap_err();
        assert!(matches!(err, StagingError::UnsafeArchivePath(_)), "{err}");
        assert!(!unar_log.exists(), "unar must never be asked to extract");

        tools.lsar = None;
        let err = extract_archive(&archive, ArchiveKind::Rar, &tools)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("lsar not found"),
            "no way to inspect the archive means no extraction: {err}"
        );
        assert!(!unar_log.exists());
    }

    #[test]
    fn real_7z_listings_mark_links_whichever_format_reports_them() {
        // Captured from p7zip 17.05: a 7z reports a link only as an `l` mode,
        // a tar also fills `Symbolic Link`.
        let sevenz = "Path = t.7z\nType = 7z\n\n----------\nPath = src\nAttributes = D_ drwxr-xr-x\n\nPath = src/a\nAttributes = A_ lrwxr-xr-x\nCRC = 08E1E5AF\n\nPath = src/real/f.txt\nAttributes = A_ -rw-r--r--\n\n";
        let tar = "Path = t.tar\nType = tar\n\n----------\nPath = a\nMode = lrwxr-xr-x\nSymbolic Link = /etc\nHard Link = \n\nPath = f\nMode = -rw-r--r--\nSymbolic Link = \nHard Link = \n";
        let links = |text: &str| -> Vec<String> {
            parse_7z_listing(text)
                .into_iter()
                .filter(|m| m.link)
                .map(|m| m.name)
                .collect()
        };
        assert_eq!(links(sevenz), ["src/a"]);
        assert_eq!(links(tar), ["a"]);
        assert_eq!(parse_7z_listing(sevenz).len(), 3);
        assert_eq!(parse_7z_listing(tar).len(), 2);
    }

    #[test]
    fn split_archives_extract_into_a_folder_named_without_the_volume_marker() {
        for (name, stem) in [
            ("Album.part1.rar", "Album"),
            ("Album.PART01.rar", "Album"),
            ("Album.7z.001", "Album"),
            ("Album.zip.001", "Album"),
            ("Album.rar", "Album"),
            ("Album.2020.rar", "Album.2020"),
        ] {
            assert_eq!(archive_stem(Path::new(name)), stem, "{name}");
        }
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
