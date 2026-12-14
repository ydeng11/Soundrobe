//! The library's folder layout: `{artist}/{album}/{track}`, with compilations
//! under `Compilations/{album}/{track}`.
//!
//! The one place that reads an album's position in that layout, or names a
//! position in it.

use std::path::{Path, PathBuf};

use regex::Regex;

use crate::infra::text::normalized_release_identity;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum AlbumLayout {
    Artist(String),
    Compilation,
    Unknown,
}

impl AlbumLayout {
    pub(crate) fn album_artist_credit(&self) -> Option<&str> {
        match self {
            Self::Artist(artist) => Some(artist),
            Self::Compilation => Some("Various Artists"),
            Self::Unknown => None,
        }
    }
}

/// Where `album` sits in the library rooted at `library`.
///
/// A trailing disc folder is read as part of its album. An artist folder
/// whose cleaned name is a placeholder ("Unknown Artist")
/// credits nobody, so it reads as `Unknown`.
pub(crate) fn classify(library: &Path, album: &Path) -> AlbumLayout {
    let Some(relative) = album.strip_prefix(library).ok() else {
        return AlbumLayout::Unknown;
    };
    let mut parts = without_disc(relative).iter();
    let Some(category) = parts.next().and_then(|part| part.to_str()) else {
        return AlbumLayout::Unknown;
    };
    let Some(album_or_wrapper) = parts.next().and_then(|part| part.to_str()) else {
        return AlbumLayout::Unknown;
    };
    if is_album_container(category)
        || (parts.next().is_some() && (!is_album_container(album_or_wrapper) || parts.next().is_some()))
    {
        return AlbumLayout::Unknown;
    }
    if is_compilation_folder(category) {
        return AlbumLayout::Compilation;
    }
    usable_identity_hint(Some(clean_folder_name(category)))
        .map(AlbumLayout::Artist)
        .unwrap_or(AlbumLayout::Unknown)
}

/// A disc folder (`Album/CD1`) is part of its album, not a level of its own.
fn without_disc(relative: &Path) -> &Path {
    match (relative.parent(), relative.file_name().and_then(|name| name.to_str())) {
        (Some(album), Some(name))
            if relative.iter().count() > 2 && crate::staging::plan::disc_number(name).is_some() =>
        {
            album
        }
        _ => relative,
    }
}

/// The folder of the whole album `album` belongs to: itself, or the folder
/// above it when it is one disc of a set.
#[cfg(feature = "server")]
pub(crate) fn album_folder(library: &Path, album: &Path) -> Option<PathBuf> {
    Some(library.join(without_disc(album.strip_prefix(library).ok()?)))
}

pub(crate) enum Home<'a> {
    Artist(&'a str),
    Compilations,
}

impl<'a> Home<'a> {
    /// Where albums credited to `album_artist` belong.
    pub(crate) fn of(album_artist: &'a str) -> Self {
        if is_compilation_folder(album_artist) {
            Self::Compilations
        } else {
            Self::Artist(album_artist)
        }
    }
}

/// The folder in `library` that holds the albums of `home`.
pub(crate) fn home_dir(library: &Path, home: Home) -> PathBuf {
    library.join(match home {
        Home::Artist(name) => crate::staging::sanitize_component(name),
        Home::Compilations => "Compilations".to_string(),
    })
}

/// A name that identifies something, or nothing when it is empty or a
/// placeholder such as "Unknown Artist".
pub(crate) fn usable_identity_hint(value: Option<String>) -> Option<String> {
    value.filter(|value| {
        let normalized = normalized_release_identity(value);
        !normalized.is_empty()
            && !matches!(
                normalized.as_str(),
                "unknown"
                    | "unknown artist"
                    | "unknown album"
                    | "untitled"
                    | "no artist"
                    | "no album"
                    | "artist"
                    | "album"
                    | "tracks"
                    | "audio"
                    | "music"
                    | "n a"
                    | "none"
                    | "null"
            )
    })
}

pub(crate) fn is_album_container(name: &str) -> bool {
    ["single", "singles", "albums", "keep"]
        .iter()
        .any(|container| name.eq_ignore_ascii_case(container))
}

pub(crate) fn clean_folder_name(name: &str) -> String {
    let mut cleaned = name.to_string();
    cleaned = Regex::new(r"^\d{4}\s*[.-]\s*")
        .expect("valid folder year prefix regex")
        .replace(&cleaned, "")
        .to_string();
    cleaned = cleaned.replace(['《', '》', '「', '」', '【', '】', '[', ']'], "");
    cleaned = Regex::new(
        r"(?i)\s*(?:香港首版|台湾首版|引进版|日本版|欧版|美版|内地版|中国大陆版|大陆版|德国版|澳洲版|新加坡版|马来西亚版|韩版)\s*",
    )
    .expect("valid edition regex")
    .replace_all(&cleaned, " ")
    .to_string();
    cleaned = Regex::new(r"(?i)\s*[,\-]?\s*(?:flac|mp3|wav|aac|ogg|m4a|wma|ape)(?:\s*分轨)?\s*$")
        .expect("valid format suffix regex")
        .replace(&cleaned, "")
        .trim()
        .to_string();
    cleaned
}

pub(crate) fn is_compilation_folder(name: &str) -> bool {
    let normalized = Regex::new(r"[ _]+")
        .expect("valid compilation whitespace regex")
        .replace_all(name.trim(), " ")
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "compilations"
            | "compilation"
            | "various artists"
            | "various"
            | "va"
            | "soundtracks"
            | "soundtrack"
            | "ost"
            | "samplers"
            | "sampler"
            | "christmas"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The album artist fallback depends on this reading: a wrapper folder
    /// must never be mistaken for the artist or the album.
    #[test]
    fn classify_reads_artist_and_compilation_positions() {
        let root = Path::new("/Library");
        for (relative, expected) in [
            ("Beyoncé/XO", AlbumLayout::Artist("Beyoncé".into())),
            ("Beyoncé/Singles", AlbumLayout::Artist("Beyoncé".into())),
            ("Beyoncé/keep/XO", AlbumLayout::Artist("Beyoncé".into())),
            ("Compilations/Albums", AlbumLayout::Compilation),
            ("Compilations/TV OST", AlbumLayout::Compilation),
            ("Various_Artists/keep/TV OST", AlbumLayout::Compilation),
            ("Enya/Watermark/CD1", AlbumLayout::Artist("Enya".into())),
            ("Compilations/TV OST/Disc 2", AlbumLayout::Compilation),
            ("Enya/CD1", AlbumLayout::Artist("Enya".into())),
            ("Singles/XO", AlbumLayout::Unknown),
            ("Unknown Artist/XO", AlbumLayout::Unknown),
            ("Beyoncé/Unknown wrapper/XO", AlbumLayout::Unknown),
            ("Loose Album", AlbumLayout::Unknown),
        ] {
            assert_eq!(classify(root, &root.join(relative)), expected, "{relative}");
        }
        assert_eq!(classify(root, Path::new("/Elsewhere/A/B")), AlbumLayout::Unknown);
    }

    #[test]
    fn compilation_layout_credits_various_artists() {
        assert_eq!(AlbumLayout::Compilation.album_artist_credit(), Some("Various Artists"));
        assert_eq!(AlbumLayout::Artist("Enya".into()).album_artist_credit(), Some("Enya"));
        assert_eq!(AlbumLayout::Unknown.album_artist_credit(), None);
    }
}
