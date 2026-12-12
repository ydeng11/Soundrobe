//! Why an album that waits for review is filed wrongly in the library.
//!
//! Read-only diagnosis: nothing here moves, renames or retags a file. The
//! library files albums as `{artist}/{album}/` or `Compilations/{album}/`, so
//! a wrong folder is a likely reason the tagger could not settle the album.

use serde::{Deserialize, Serialize};

use super::auto_tag::AlbumCandidate;
use super::tracks::TrackData;
use crate::infra::text::normalized_release_identity;
use crate::state::library_layout::{is_compilation_folder, AlbumLayout};
use crate::state::providers::fuzzy_similarity;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum LayoutFinding {
    ArtistFolderMisspelt { folder: String, provider_artist: String },
    CompilationInArtistFolder { folder_artist: String },
    AlbumArtistConflict { expected: String, found: Vec<String> },
    UnplaceablePath,
}

impl LayoutFinding {
    /// Every code `code()` can return; the worker clears stale flags by these.
    pub const CODES: &'static [&'static str] = &[
        "artist_folder_misspelt",
        "compilation_in_artist_folder",
        "album_artist_conflict",
        "unplaceable_path",
    ];

    pub fn code(&self) -> &'static str {
        match self {
            Self::ArtistFolderMisspelt { .. } => Self::CODES[0],
            Self::CompilationInArtistFolder { .. } => Self::CODES[1],
            Self::AlbumArtistConflict { .. } => Self::CODES[2],
            Self::UnplaceablePath => Self::CODES[3],
        }
    }
}

/// Names this close (percent, by `fuzzy_similarity`) are one name misspelt.
const MISSPELLING_SIMILARITY: u32 = 90;

/// The first reason, in order, that the folder is the likely problem.
pub fn diagnose(
    layout: &AlbumLayout,
    tracks: &[TrackData],
    best: Option<&AlbumCandidate>,
) -> Option<LayoutFinding> {
    if matches!(layout, AlbumLayout::Unknown) {
        return Some(LayoutFinding::UnplaceablePath);
    }
    if let (AlbumLayout::Artist(folder), Some(best)) = (layout, best) {
        let credit = best
            .album_artist
            .as_deref()
            .or_else(|| best.album_artists.first().map(String::as_str))
            .map(str::trim)
            .filter(|credit| !credit.is_empty());
        if let Some(credit) = credit {
            if is_compilation_folder(credit) {
                return Some(LayoutFinding::CompilationInArtistFolder {
                    folder_artist: folder.clone(),
                });
            }
            if folder != credit && is_one_name(folder, credit) {
                return Some(LayoutFinding::ArtistFolderMisspelt {
                    folder: folder.clone(),
                    provider_artist: credit.to_string(),
                });
            }
        }
    }
    let expected = layout.album_artist_credit()?;
    let mut found = tracks
        .iter()
        .flat_map(|track| track.album_artist.iter().chain(&track.album_artists))
        .map(|value| value.trim())
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case(expected))
        .map(str::to_string)
        .collect::<Vec<_>>();
    found.sort();
    found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    (!found.is_empty()).then(|| LayoutFinding::AlbumArtistConflict {
        expected: expected.to_string(),
        found,
    })
}

/// Whether two differently written names are one name: the same up to case,
/// punctuation and a leading article, or close enough to be a typo.
fn is_one_name(left: &str, right: &str) -> bool {
    let left = without_article(normalized_release_identity(left));
    let right = without_article(normalized_release_identity(right));
    left == right || fuzzy_similarity(&left, &right) >= MISSPELLING_SIMILARITY
}

fn without_article(name: String) -> String {
    name.strip_prefix("the ").map(str::to_string).unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::tracks::unreadable_track_data;
    use std::path::Path;

    fn artist(name: &str) -> AlbumLayout {
        AlbumLayout::Artist(name.into())
    }

    fn candidate(album_artist: &str) -> AlbumCandidate {
        AlbumCandidate {
            album_artist: Some(album_artist.into()),
            album_artists: vec![album_artist.into()],
            ..Default::default()
        }
    }

    fn tagged(values: &[Option<&str>]) -> Vec<TrackData> {
        values
            .iter()
            .map(|value| {
                let mut track = unreadable_track_data(Path::new("a.flac"), 0, "a".into());
                track.album_artist = value.map(str::to_string);
                track
            })
            .collect()
    }

    fn misspelt(folder: &str, provider: &str) -> Option<LayoutFinding> {
        Some(LayoutFinding::ArtistFolderMisspelt {
            folder: folder.into(),
            provider_artist: provider.into(),
        })
    }

    // A one-letter typo is the commonest way a hand-made folder stops
    // matching the catalogue, and the fix is to rename the folder.
    #[test]
    fn a_typo_in_the_folder_is_a_misspelling_of_the_catalogue_name() {
        assert_eq!(
            diagnose(&artist("The killer"), &[], Some(&candidate("The Killers"))),
            misspelt("The killer", "The Killers")
        );
    }

    #[test]
    fn a_folder_that_differs_only_by_case_is_a_misspelling() {
        assert_eq!(
            diagnose(&artist("the killers"), &[], Some(&candidate("The Killers"))),
            misspelt("the killers", "The Killers")
        );
    }

    #[test]
    fn a_folder_missing_the_leading_article_is_a_misspelling() {
        assert_eq!(
            diagnose(&artist("Killers"), &[], Some(&candidate("The Killers"))),
            misspelt("Killers", "The Killers")
        );
    }

    // Nothing is wrong with a folder that already names the artist exactly,
    // so the diagnosis must stay silent rather than blame the layout.
    #[test]
    fn an_identical_name_is_not_a_misspelling() {
        assert_eq!(diagnose(&artist("The Killers"), &[], Some(&candidate("The Killers"))), None);
    }

    // A clearly different artist is a different problem (wrong release
    // chosen), not a typo; renaming the folder to it would be wrong.
    #[test]
    fn a_clearly_different_artist_is_not_a_misspelling() {
        assert_eq!(diagnose(&artist("Blur"), &[], Some(&candidate("Oasis"))), None);
        assert_eq!(diagnose(&artist("Abba"), &[], Some(&candidate("Abbe Lincoln"))), None);
    }

    #[test]
    fn a_various_artists_release_in_an_artist_folder_is_a_misfiled_compilation() {
        assert_eq!(
            diagnose(&artist("Some Artist"), &[], Some(&candidate("Various Artists"))),
            Some(LayoutFinding::CompilationInArtistFolder { folder_artist: "Some Artist".into() })
        );
    }

    #[test]
    fn a_compilation_release_in_the_compilations_folder_is_fine() {
        assert_eq!(diagnose(&AlbumLayout::Compilation, &[], Some(&candidate("Various Artists"))), None);
    }

    #[test]
    fn a_folder_outside_the_layout_cannot_be_placed() {
        assert_eq!(
            diagnose(&AlbumLayout::Unknown, &[], Some(&candidate("Whoever"))),
            Some(LayoutFinding::UnplaceablePath)
        );
        assert_eq!(diagnose(&AlbumLayout::Unknown, &[], None), Some(LayoutFinding::UnplaceablePath));
    }

    // Tags that name someone else than the folder are the evidence the
    // operator needs to decide which of the two is right.
    #[test]
    fn album_artist_tags_that_disagree_with_the_folder_are_a_conflict() {
        let tracks = tagged(&[Some("Zed"), Some("  Adam "), Some("zed"), None, Some("Folder Artist")]);
        assert_eq!(
            diagnose(&artist("Folder Artist"), &tracks, None),
            Some(LayoutFinding::AlbumArtistConflict {
                expected: "Folder Artist".into(),
                found: vec!["Adam".into(), "Zed".into()],
            })
        );
    }

    #[test]
    fn a_compilation_folder_expects_various_artists_in_the_tags() {
        let tracks = tagged(&[Some("Someone")]);
        assert_eq!(
            diagnose(&AlbumLayout::Compilation, &tracks, None),
            Some(LayoutFinding::AlbumArtistConflict {
                expected: "Various Artists".into(),
                found: vec!["Someone".into()],
            })
        );
    }

    #[test]
    fn tags_that_agree_with_the_folder_ignoring_case_are_no_conflict() {
        let tracks = tagged(&[Some("folder artist"), Some(" FOLDER ARTIST "), None]);
        assert_eq!(diagnose(&artist("Folder Artist"), &tracks, None), None);
        assert_eq!(diagnose(&AlbumLayout::Compilation, &[], None), None);
    }

    // The folder is the more actionable fix, so it is reported before the
    // tags it would also contradict.
    #[test]
    fn the_misspelt_folder_outranks_a_tag_conflict() {
        let tracks = tagged(&[Some("The Killers")]);
        assert_eq!(
            diagnose(&artist("The killer"), &tracks, Some(&candidate("The Killers"))),
            misspelt("The killer", "The Killers")
        );
    }

    #[test]
    fn codes_are_stable_snake_case_and_listed() {
        let findings = [
            misspelt("a", "b").unwrap(),
            LayoutFinding::CompilationInArtistFolder { folder_artist: "a".into() },
            LayoutFinding::AlbumArtistConflict { expected: "a".into(), found: vec![] },
            LayoutFinding::UnplaceablePath,
        ];
        let codes = findings.iter().map(LayoutFinding::code).collect::<Vec<_>>();
        assert_eq!(codes, LayoutFinding::CODES);
    }

    // The renderer and the worker row both read this JSON, so its shape is
    // the contract.
    #[test]
    fn findings_serialise_as_tagged_camel_case_json_and_round_trip() {
        let finding = misspelt("The killer", "The Killers").unwrap();
        let json = serde_json::to_value(&finding).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind":"artistFolderMisspelt","folder":"The killer","providerArtist":"The Killers"})
        );
        assert_eq!(serde_json::from_value::<LayoutFinding>(json).unwrap(), finding);
        assert_eq!(
            serde_json::to_value(LayoutFinding::UnplaceablePath).unwrap(),
            serde_json::json!({"kind":"unplaceablePath"})
        );
    }
}
