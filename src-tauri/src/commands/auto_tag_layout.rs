//! Why an album that waits for review is filed wrongly in the library.
//!
//! Read-only diagnosis: nothing here moves, renames or retags a file. The
//! library files albums as `{artist}/{album}/` or `Compilations/{album}/`, so
//! a wrong folder is a likely reason the tagger could not settle the album.

use std::path::Path;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::auto_tag::{AlbumCandidate, AutoTagOutcome, AutoTagRunResult, LookupRequest};
use super::tracks::TrackData;
use crate::infra::text::normalized_release_identity;
use crate::state::library_layout::{is_compilation_folder, AlbumLayout};
use crate::state::providers::fuzzy_similarity;
use crate::state::worker::LayoutFlag;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum LayoutFinding {
    ArtistFolderMisspelt { folder: String, provider_artist: String },
    CompilationInArtistFolder { folder_artist: String },
    AlbumArtistConflict {
        expected: String,
        found: Vec<String>,
        /// The name every tag agrees on, when the folder looks like a
        /// misspelling of it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder_rename: Option<String>,
    },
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

/// Diagnose a run that ended in review. Only local files are read; no
/// provider is called. An album outside an enrolled library has no layout.
pub(crate) fn attach_finding(album_path: &Path, request: &LookupRequest, result: &mut AutoTagRunResult) {
    if result.outcome != AutoTagOutcome::NeedsReview || result.reason_code.as_deref() == Some("cancelled") {
        return;
    }
    let Some(layout) = &request.layout else {
        return;
    };
    let tracks = super::tracks::read_album(album_path)
        .map(|album| album.tracks)
        .unwrap_or_default();
    result.layout_finding = diagnose(layout, &tracks, result.candidate.as_ref());
}

impl AutoTagRunResult {
    /// What saving this run does to the album's layout flag. No finding
    /// retires an earlier one only when the run could have made it again: a
    /// cancelled run, or one still waiting on a provider, could not.
    pub(crate) fn layout_flag(&self) -> LayoutFlag<'_> {
        match &self.layout_finding {
            Some(finding) => LayoutFlag::Raise(finding),
            None if self.reason_code.as_deref() == Some("cancelled")
                || self.provider_attempts.iter().any(|attempt| attempt.retryable) =>
            {
                LayoutFlag::Keep
            }
            None => LayoutFlag::Clear,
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
            if !names_folder(credit, folder) && is_one_name(folder, credit) {
                return Some(LayoutFinding::ArtistFolderMisspelt {
                    folder: folder.clone(),
                    provider_artist: credit.to_string(),
                });
            }
        }
    }
    let expected = layout.album_artist_credit()?;
    let credits = tracks
        .iter()
        .flat_map(|track| track.album_artist.iter().chain(&track.album_artists))
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    let mut found = credits
        .iter()
        .filter(|value| !value.eq_ignore_ascii_case(expected) && !names_folder(value, expected))
        .map(|value| value.to_string())
        .collect::<Vec<_>>();
    let unanimous = found.len() == credits.len();
    found.sort();
    found.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let folder_rename = match (layout, found.as_slice()) {
        (AlbumLayout::Artist(folder), [name]) if unanimous && is_one_name(folder, name) => {
            Some(name.clone())
        }
        _ => None,
    };
    (!found.is_empty()).then(|| LayoutFinding::AlbumArtistConflict {
        expected: expected.to_string(),
        found,
        folder_rename,
    })
}

/// Whether `folder` is `name` spelled as closely as a disk allows: "AC/DC"
/// can only be filed as `AC_DC`. Compared in NFC, because macOS returns
/// folder names decomposed while tags are usually precomposed.
fn names_folder(name: &str, folder: &str) -> bool {
    let name = name.nfc().collect::<String>();
    let folder = folder.nfc().collect::<String>();
    name == folder || crate::staging::sanitize_component(&name) == folder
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
    use crate::commands::auto_tag::{complete_auto_tag_run, ProviderAttempt, ProviderAttemptStatus};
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

    fn needs_review(candidate: Option<AlbumCandidate>) -> AutoTagRunResult {
        AutoTagRunResult {
            outcome: AutoTagOutcome::NeedsReview,
            reason_code: Some("ambiguous_edition".into()),
            candidate,
            ..AutoTagRunResult::default()
        }
    }

    fn request_in(layout: Option<AlbumLayout>) -> LookupRequest {
        LookupRequest { layout, ..LookupRequest::default() }
    }

    fn temp_album() -> std::path::PathBuf {
        let album = std::env::temp_dir().join(format!(
            "soundrobe-layout-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&album).unwrap();
        album
    }

    // The finding rides on the run result so terminal persistence can store
    // it without a second pass over the files or the providers.
    #[test]
    fn a_review_run_in_a_library_carries_the_finding() {
        let album = temp_album();
        let mut result = needs_review(Some(candidate("The Killers")));
        attach_finding(&album, &request_in(Some(artist("The killer"))), &mut result);
        assert_eq!(result.layout_finding, misspelt("The killer", "The Killers"));
        std::fs::remove_dir_all(album).unwrap();
    }

    // Outside a library there is no layout to blame, and an applied or
    // cancelled run is not waiting on the operator for a layout reason.
    #[test]
    fn only_a_review_run_with_a_layout_is_diagnosed() {
        let album = temp_album();
        let mut no_layout = needs_review(None);
        attach_finding(&album, &request_in(None), &mut no_layout);
        assert_eq!(no_layout.layout_finding, None);
        let mut applied = needs_review(None);
        applied.outcome = AutoTagOutcome::Applied;
        attach_finding(&album, &request_in(Some(AlbumLayout::Unknown)), &mut applied);
        assert_eq!(applied.layout_finding, None);
        let mut cancelled = needs_review(None);
        cancelled.reason_code = Some("cancelled".into());
        attach_finding(&album, &request_in(Some(AlbumLayout::Unknown)), &mut cancelled);
        assert_eq!(cancelled.layout_finding, None);
        std::fs::remove_dir_all(album).unwrap();
    }

    // A misspelling is only visible with a catalogue match. A run the
    // catalogue did not answer cannot say the folder is fixed, so it must not
    // retire what an earlier run found.
    #[test]
    fn a_run_still_waiting_on_a_provider_does_not_retire_a_finding() {
        let mut waiting = needs_review(None);
        assert!(matches!(waiting.layout_flag(), LayoutFlag::Clear));
        waiting.provider_attempts = vec![ProviderAttempt {
            retryable: true,
            provider: "musicbrainz",
            status: ProviderAttemptStatus::Unavailable,
            diagnostic: None,
            retry_count: 0,
            retry_after_seconds: None,
        }];
        assert!(matches!(waiting.layout_flag(), LayoutFlag::Keep));
    }

    // The operator sees the finding only if terminal persistence stores it,
    // and a fixed folder must stop being reported on the next run.
    #[tokio::test]
    async fn terminal_persistence_stores_then_clears_the_finding() {
        use crate::state::{tasks::TaskRegistry, worker::WorkerStore, write_queue::WriteQueue};
        let root = temp_album();
        let album = root.join("Artist/Album");
        std::fs::create_dir_all(&album).unwrap();
        let queue = WriteQueue::for_profile(&root.join("profile"), None).unwrap();
        let tasks = TaskRegistry::default();
        let worker = WorkerStore::new_in(root.join("state"));
        assert!(worker.initialize());
        let mut flagged = needs_review(None);
        flagged.layout_finding = misspelt("The killer", "The Killers");
        let clean = needs_review(None);
        for (result, has_finding) in [(&flagged, true), (&clean, false)] {
            worker.enqueue(std::slice::from_ref(&album), "manual").unwrap();
            let run = tasks.create("run", 1, "Running");
            worker.mark_running(&album, &run).unwrap();
            complete_auto_tag_run(&worker, &tasks, &queue, &album, &run, result, serde_json::json!({}))
                .await
                .unwrap();
            let reviews = worker.actionable_reviews().unwrap();
            assert_eq!(reviews.len(), 1);
            assert_eq!(reviews[0].reason.as_deref(), Some("ambiguous_edition"));
            assert_eq!(reviews[0].detail.is_some(), has_finding);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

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

    // A folder cannot hold a slash. Reporting the closest legal spelling would
    // ask for a rename that has already been made.
    #[test]
    fn a_folder_spelled_as_the_disk_allows_is_not_a_misspelling() {
        let tracks = tagged(&[Some("AC/DC")]);
        assert_eq!(diagnose(&artist("AC_DC"), &tracks, Some(&candidate("AC/DC"))), None);
    }

    // macOS hands back folder names decomposed ("e" + U+0301) while tags and
    // providers write the precomposed "é". Both are the same name, so blaming
    // the folder would send the operator after a rename that changes nothing.
    #[test]
    fn a_folder_in_another_unicode_form_is_not_a_misspelling() {
        let decomposed = "Beyonce\u{301}";
        let precomposed = "Beyonc\u{e9}";
        assert_eq!(diagnose(&artist(decomposed), &[], Some(&candidate(precomposed))), None);
        assert_eq!(diagnose(&artist(precomposed), &[], Some(&candidate(decomposed))), None);
    }

    #[test]
    fn tags_in_another_unicode_form_than_the_folder_are_no_conflict() {
        let decomposed = "Beyonce\u{301}";
        let precomposed = "Beyonc\u{e9}";
        assert_eq!(diagnose(&artist(decomposed), &tagged(&[Some(precomposed)]), None), None);
        assert_eq!(diagnose(&artist(precomposed), &tagged(&[Some(decomposed)]), None), None);
    }

    // Normalising the form must not erase a real difference: tags that lost
    // the accent still disagree with the folder.
    #[test]
    fn tags_missing_an_accent_still_conflict_with_the_folder() {
        assert_eq!(
            diagnose(&artist("Beyonce\u{301}"), &tagged(&[Some("Beyonce")]), None),
            Some(LayoutFinding::AlbumArtistConflict {
                expected: "Beyonce\u{301}".into(),
                found: vec!["Beyonce".into()],
                folder_rename: None,
            })
        );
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
                folder_rename: None,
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
                folder_rename: None,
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
            LayoutFinding::AlbumArtistConflict { expected: "a".into(), found: vec![], folder_rename: None },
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

    fn folder_rename(folder: &str, tags: &[Option<&str>]) -> Option<String> {
        match diagnose(&artist(folder), &tagged(tags), None) {
            Some(LayoutFinding::AlbumArtistConflict { folder_rename, .. }) => folder_rename,
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    // Without a catalogue answer the only fix would write the folder's typo
    // into every tag. Tags that agree on a near-identical name are the better
    // witness.
    #[test]
    fn tags_agreeing_on_a_near_identical_name_suggest_renaming_the_folder() {
        assert_eq!(
            folder_rename("Kings of Leone", &[Some("Kings of Leon"), Some("Kings of Leon"), None]),
            Some("Kings of Leon".into())
        );
    }

    // A different artist, or tags that do not agree, say nothing about how the
    // folder is spelled; renaming it would move every album to a wrong name.
    #[test]
    fn unlike_or_disagreeing_tags_do_not_suggest_a_rename() {
        assert_eq!(folder_rename("Blur", &[Some("Oasis")]), None);
        assert_eq!(folder_rename("Kings of Leone", &[Some("Kings of Leon"), Some("Kings of Leona")]), None);
        assert_eq!(folder_rename("Kings of Leone", &[Some("Kings of Leon"), Some("Kings of Leone")]), None);
    }

    // `Various Artists` is the credit of the Compilations folder, not a name
    // an artist folder could be renamed from.
    #[test]
    fn a_compilation_folder_is_never_renamed_from_its_tags() {
        let found = diagnose(&AlbumLayout::Compilation, &tagged(&[Some("Various Artist")]), None);
        assert!(matches!(
            found,
            Some(LayoutFinding::AlbumArtistConflict { folder_rename: None, .. })
        ));
    }
}
