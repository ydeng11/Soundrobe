//! User-learned artist alias persistence shared by audit and auto-tag.

#[cfg(all(test, unix))]
use crate::infra::mock_run_authority::storage::files as fs;
#[cfg(not(all(test, unix)))]
use std::fs;
use std::io;
use std::path::Path;

/// The aliases saved at `path`. One that cannot be read or parsed still holds
/// the user's aliases, so it is an error, and a save fails instead of
/// replacing them. A missing or empty one holds none.
pub fn read_aliases(path: &Path) -> io::Result<serde_json::Map<String, serde_json::Value>> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(serde_json::Map::new()),
        Ok(text) => serde_json::from_str(&text).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not a JSON object: {error}", path.display()),
            )
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(serde_json::Map::new()),
        Err(error) => Err(error),
    }
}

pub fn save_alias(path: &Path, hint: &str, alias: &str) -> Result<(), io::Error> {
    let hint = hint.trim().to_lowercase();
    let alias = alias.trim();
    if hint.is_empty() || alias.is_empty() || hint == alias.to_lowercase() {
        return Ok(());
    }
    let mut aliases = read_aliases(path)?;
    let existing = aliases
        .entry(hint)
        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    let Some(existing) = existing.as_array_mut() else {
        return Ok(());
    };
    if existing.iter().any(|value| {
        value
            .as_str()
            .is_some_and(|value| value.trim().eq_ignore_ascii_case(alias))
    }) {
        return Ok(());
    }
    existing.push(serde_json::Value::String(alias.to_string()));
    let contents = serde_json::to_string_pretty(&aliases).map_err(io::Error::other)?;
    crate::infra::fs::replace_file(path, contents.as_bytes(), 0o666)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_root() -> std::path::PathBuf {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "soundrobe-aliases-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn save_alias_normalizes_keys_deduplicates_and_preserves_existing_entries() {
        let root = temp_root();
        let path = root.join("artist-aliases.json");
        fs::write(&path, r#"{"existing":["Keep"]}"#).unwrap();

        save_alias(&path, " 周杰倫 ", " Jay Chou ").unwrap();
        save_alias(&path, "周杰倫", "jay chou").unwrap();

        let aliases: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(aliases["existing"][0], "Keep");
        assert_eq!(aliases["周杰倫"], serde_json::json!(["Jay Chou"]));
        fs::remove_dir_all(root).unwrap();
    }

    /// A hand-edited file with a stray comma, a file that is not an object,
    /// or one saved in another encoding still holds the user's aliases. The
    /// save fails rather than replace them with the one new alias.
    #[test]
    fn an_alias_file_that_cannot_be_read_or_parsed_is_kept_and_the_save_fails() {
        let root = temp_root();
        let path = root.join("artist-aliases.json");
        let cases: [&[u8]; 3] = [
            br#"{"existing":["Keep"],}"#,
            br#"["Keep"]"#,
            b"{\"\xd6\xdc\xbd\xdc\xc2\xd7\":[\"Jay Chou\"]}",
        ];
        for original in cases {
            fs::write(&path, original).unwrap();

            let result = save_alias(&path, "周杰倫", "Jay Chou");

            assert!(result.is_err(), "{}", String::from_utf8_lossy(original));
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A file an interrupted save of an earlier version left empty holds no
    /// aliases, so learning starts again from it.
    #[test]
    fn an_empty_alias_file_is_saved_over() {
        let root = temp_root();
        let path = root.join("artist-aliases.json");
        fs::write(&path, "").unwrap();

        save_alias(&path, "周杰倫", "Jay Chou").unwrap();

        let aliases: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(aliases, serde_json::json!({"周杰倫": ["Jay Chou"]}));
        fs::remove_dir_all(root).unwrap();
    }

    /// Only a save reads the file, and audit and auto-tag can run two at
    /// once. A save that reads while another writes must see every alias
    /// saved so far, never an emptied file it would start again from.
    #[test]
    fn a_reader_never_sees_a_partly_written_alias_file() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        let root = temp_root();
        let path = root.join("artist-aliases.json");
        save_alias(&path, "first", "First Artist").unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let reader = {
            let (path, done) = (path.clone(), done.clone());
            std::thread::spawn(move || {
                let mut torn = 0;
                while !done.load(Ordering::Relaxed) {
                    let text = fs::read_to_string(&path).unwrap();
                    if serde_json::from_str::<serde_json::Map<_, _>>(&text).is_err() {
                        torn += 1;
                    }
                }
                torn
            })
        };
        for n in 0..400 {
            save_alias(&path, "hint", &format!("Alias {n}")).unwrap();
        }
        done.store(true, Ordering::Relaxed);

        assert_eq!(reader.join().unwrap(), 0, "torn reads");
        let aliases: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(aliases["hint"].as_array().unwrap().len(), 400);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
