//! The investigation snapshot describes collection shape, never catalog truth.
#[cfg(unix)]
#[path = "auto_tag_coverage_v3_tests.rs"]
mod coverage_v3;
#[path = "auto_tag_track_core_tests.rs"]
mod track_core;
use super::*;
use crate::commands::tracks::read_track_metadata;
use std::{fs, process::Command};

#[tokio::test]
async fn explicit_edition_keeps_independently_aligned_performer_credits() {
    run_edition_credit_controls(&[
        "richer",
        "genre_gap",
        "wrong_title",
        "wrong_duration",
        "conflicting_credit",
    ])
    .await;
}

#[tokio::test]
async fn automatic_enrichment_preserves_captured_positions_not_filename_or_array_order() {
    run_edition_credit_controls(&["protected_numbering", "multi_disc_positions"]).await;
}

#[tokio::test]
async fn automatic_enrichment_preserves_unchanged_collaborator_presentation() {
    run_edition_credit_controls(&["protected_presentation", "composite_presentation"]).await;
}

#[tokio::test]
async fn automatic_enrichment_holds_incompatible_protected_credit_representations() {
    run_edition_credit_controls(&["inconsistent_credit", "conflicting_selected_credit"]).await;
}

#[tokio::test]
async fn automatic_enrichment_does_not_protect_placeholders_as_performers() {
    run_edition_credit_controls(&["placeholder_credit"]).await;
}

#[tokio::test]
async fn automatic_enrichment_keeps_explicit_compound_band_entities() {
    run_edition_credit_controls(&["band_presentation"]).await;
}

#[tokio::test]
async fn automatic_enrichment_matches_compound_identity_without_masking_artist_text() {
    run_edition_credit_controls(&["compound_spelling"]).await;
}

#[tokio::test]
async fn automatic_enrichment_rejects_literal_text_in_place_of_a_compound_identity() {
    run_edition_credit_controls(&["mask_collision"]).await;
}

#[tokio::test]
async fn automatic_enrichment_preserves_literal_artist_text_beside_a_compound_identity() {
    run_edition_credit_controls(&["literal_credit"]).await;
}

#[tokio::test]
async fn automatic_enrichment_preserves_a_separately_billed_compound_member() {
    run_edition_credit_controls(&["compound_member"]).await;
}

#[tokio::test]
async fn automatic_enrichment_reconciles_reordered_overlapping_compound_names() {
    run_edition_credit_controls(&["overlapping_compounds"]).await;
}

async fn run_edition_credit_controls(controls: &[&'static str]) {
    for &control in controls {
        let root = super::tests::temp_root();
        let album = root.join("Lead/dont stop");
        fs::create_dir_all(&album).unwrap();
        let queue = WriteQueue::default();
        for (index, title) in ["First", "Second"].into_iter().enumerate() {
            let mut wav = fs::read(super::tests::corpus_wav()).unwrap();
            wav.resize(44 + 176400, 0);
            wav[4..8].copy_from_slice(&176436_u32.to_le_bytes());
            wav[40..44].copy_from_slice(&176400_u32.to_le_bytes());
            let file = album.join(format!("{:02} - {title}.wav", index + 1));
            fs::write(&file, wav).unwrap();
            let artists = match (index, control) {
                (1, "conflicting_credit" | "conflicting_selected_credit") => {
                    vec!["Lead", "Original guest"]
                }
                (1, "protected_presentation" | "inconsistent_credit") => vec!["GUEST", "Lead"],
                (1, "composite_presentation") => vec!["GUEST feat. Lead"],
                (1, "placeholder_credit") => vec!["Lead", "???"],
                (1, "band_presentation") => vec!["Earth, Wind & Fire", "Lead"],
                (1, "compound_spelling") => vec!["AC/DC", "Lead"],
                (1, "mask_collision") => vec!["Earth & Fire", "Lead"],
                (1, "literal_credit") => vec!["Earth & Fire", "soundrobecredit0", "Lead"],
                (1, "compound_member") => vec!["Daryl Hall & John Oates", "Daryl Hall", "Lead"],
                (1, "overlapping_compounds") => {
                    vec!["Earth & Fire", "X & Earth", "Fire & Y", "Lead"]
                }
                _ => vec!["Lead"],
            };
            let display = if index == 1 && control == "inconsistent_credit" {
                "Lead feat. Different Guest".into()
            } else if index == 1 && control == "compound_spelling" {
                "AC / DC feat. Lead".into()
            } else if index == 1 && control == "mask_collision" {
                "soundrobecredit0 & Lead".into()
            } else if index == 1 && control == "overlapping_compounds" {
                "X & Earth & Fire & Y & Earth & Fire & Lead".into()
            } else if index == 1
                && matches!(control, "protected_presentation" | "composite_presentation")
            {
                "GUEST feat. Lead".into()
            } else {
                artists.join(" & ")
            };
            write_track_queued(&queue, file, serde_json::from_value(serde_json::json!({
            "title":title,"artist":display,"artists":artists,"albumArtist":"Lead",
            "trackNumber":match control {"protected_numbering" => Some(22-index), "multi_disc_positions" => Some(1), _ => None},
            "trackTotal":matches!(control,"protected_numbering"|"multi_disc_positions").then_some(24),
            "discNumber":(control=="multi_disc_positions").then_some(index+1),
            "discTotal":(control=="multi_disc_positions").then_some(2),
            "album":"Don't Stop","year":"2019","discogsReleaseId":if control == "genre_gap" {None} else {Some("37")},
            "musicbrainzAlbumId":if control == "genre_gap" {Some("full")} else {None},
            "discogsArtistId":"42","musicbrainzArtistId":"mb-lead"
        })).unwrap()).await.unwrap();
        }
        let files = collect_audio_files(&album);
        let originals = files
            .iter()
            .map(fs::read)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let payloads = files
            .iter()
            .map(|file| track_payload_digest(Path::new(file)).unwrap())
            .collect::<Vec<_>>();
        let (base, stop, server) = review_fixture_server(move |request| {
            let path = request.split_whitespace().nth(1).unwrap();
            let body = if path.starts_with("/discogs/releases/37")
                || path.starts_with("/discogs/releases/38")
            {
                let donor = path.starts_with("/discogs/releases/38");
                serde_json::json!({"id":if donor {38} else {37},"title":"Don't Stop","year":2019,"artists":[{"name":"Lead","id":42}],
                "genres":if donor {vec!["Rock"]} else {vec!["Pop"]},"tracklist":[
                    {"position":"1","title":"First","duration":"0:02","type_":"track"},
                    {"position":"2","title":"Second","duration":"0:02","type_":"track",
                    "artists":if control=="conflicting_selected_credit" {serde_json::json!([{"name":"Lead"},{"name":"Different Guest"}])} else {serde_json::Value::Null}}]})
            } else if control == "genre_gap" && path.starts_with("/discogs/database/search") {
                serde_json::json!({"pagination":{"page":1,"pages":1,"items":1},"results":[
                    {"id":38,"title":"Lead - Don't Stop","year":2019,"type":"release"}]})
            } else if path.starts_with("/mb/release?") && path.contains("artist=mb-lead") {
                serde_json::json!({"release-count":1,"release-offset":0,"releases":[
                {"id":"full","title":"dont stop","date":"2019","artist-credit":[{"name":"Lead"}],
                    "media":[{"track-count":2}]}]})
            } else if path.starts_with("/mb/release/full?") {
                let second_title = if matches!(control, "wrong_title" | "placeholder_credit") {
                    "Unrelated"
                } else {
                    "Second"
                };
                let second_length = if control == "wrong_duration" {
                    200000
                } else {
                    2000
                };
                serde_json::json!({"id":"full","title":"dont stop","date":"2019","artist-credit":[{"name":"Lead"}],
                "media":[{"position":1,"track-count":2,"tracks":[
                    {"number":"1","title":"First","length":2000,"recording":{"id":"first","title":"First","length":2000,"artist-credit":[{"name":"Lead"}]}},
                    {"number":"2","title":second_title,"length":second_length,"recording":{"id":"second","title":second_title,"length":second_length,
                        "artist-credit":[{"name":"Lead","joinphrase":" & "},{"name":match control {"band_presentation" => "Earth, Wind & Fire", "compound_spelling" => "AC/DC", "mask_collision"|"literal_credit"|"overlapping_compounds" => "Earth & Fire", "compound_member" => "Daryl Hall & John Oates", _ => "Guest"}}]}}]}]})
            } else if path.starts_with("/mb/release?") {
                serde_json::json!({"release-count":0,"releases":[]})
            } else {
                return ("404 Not Found".into(), "{}".into());
            };
            ("200 OK".into(), body.to_string())
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let result = resolve_and_apply_album(
            &album,
            &AutoTagConfig {
                acoustid_enabled: Some(false),
                lyrics_download_enabled: Some(false),
                ..Default::default()
            },
            AutoTagServices {
                providers: &providers,
                cache: &cache,
                queue: &queue,
                alias_file: &root.join("aliases.json"),
            },
            &AtomicBool::new(false),
            |_, _| {},
            |_, _, _| {},
        )
        .await
        .unwrap();
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        if matches!(
            control,
            "conflicting_credit"
                | "inconsistent_credit"
                | "conflicting_selected_credit"
                | "mask_collision"
        ) {
            assert_eq!(result.written, 0);
            assert_eq!(
                result.reason_code.as_deref(),
                Some("provider_credit_conflict")
            );
            assert_eq!(
                files
                    .iter()
                    .map(fs::read)
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap(),
                originals
            );
            fs::remove_dir_all(root).unwrap();
            continue;
        }
        assert_eq!(result.written, 2);
        let written = read_track_metadata(Path::new(&files[1])).unwrap();
        assert_eq!(written.genre.as_deref(), Some(if control == "genre_gap" {"Rock"} else {"Pop"}),
                   "compatible provider genre precedes optional assistance without changing the selected edition");
        if control == "genre_gap" {
            assert!(result
                .diagnostics
                .iter()
                .any(|row| row["stage"] == "provider_field"
                    && row["field"] == "genre"
                    && row["releaseId"] == "38"));
            assert!(result.candidate.as_ref().unwrap().assisted_genre.is_none());
        }
        if control == "band_presentation" {
            assert_eq!(written.artist.as_deref(), Some("Earth, Wind & Fire & Lead"));
            assert_eq!(written.artists, ["Earth, Wind & Fire", "Lead"]);
        } else if control == "compound_spelling" {
            assert_eq!(written.artist.as_deref(), Some("AC / DC feat. Lead"));
            assert_eq!(written.artists, ["AC/DC", "Lead"]);
        } else if control == "literal_credit" {
            assert_eq!(
                written.artist.as_deref(),
                Some("Earth & Fire & soundrobecredit0 & Lead")
            );
            assert_eq!(
                written.artists,
                ["Earth & Fire", "soundrobecredit0", "Lead"]
            );
        } else if control == "compound_member" {
            assert_eq!(
                written.artist.as_deref(),
                Some("Daryl Hall & John Oates & Daryl Hall & Lead")
            );
            assert_eq!(
                written.artists,
                ["Daryl Hall & John Oates", "Daryl Hall", "Lead"]
            );
        } else if control == "overlapping_compounds" {
            assert_eq!(
                written.artist.as_deref(),
                Some("X & Earth & Fire & Y & Earth & Fire & Lead")
            );
            assert_eq!(
                written.artists,
                ["Earth & Fire", "X & Earth", "Fire & Y", "Lead"]
            );
        } else if matches!(control, "protected_presentation" | "composite_presentation") {
            assert_eq!(
                written.artist.as_deref(),
                Some("GUEST feat. Lead"),
                "{control}"
            );
            assert_eq!(
                written.artists,
                if control == "composite_presentation" {
                    vec!["GUEST feat. Lead"]
                } else {
                    vec!["GUEST", "Lead"]
                },
                "{control}"
            );
        } else if matches!(
            control,
            "richer" | "genre_gap" | "protected_numbering" | "multi_disc_positions"
        ) {
            assert_eq!(
                written.artists,
                ["Lead", "Guest"],
                "an explicit edition does not erase fuller recording credits"
            );
            if control == "richer" {
                assert!(result
                    .diagnostics
                    .iter()
                    .any(|row| row["stage"] == "provider_track_credits"
                        && row["releaseId"] == "full"));
            }
        } else {
            assert_eq!(
                written.artists,
                ["Lead"],
                "{control} cannot donate performer credits"
            );
        }
        if control == "genre_gap" {
            assert_eq!(
                written.musicbrainz_album_id.as_deref(),
                Some("full"),
                "borrowing genre must not replace the selected MusicBrainz edition"
            );
        } else {
            assert_eq!(
                written.discogs_release_id.as_deref(),
                Some("37"),
                "credit evidence must not replace the edition"
            );
        }
        assert_eq!(
            read_track_metadata(Path::new(&files[0])).unwrap().artists,
            ["Lead"]
        );
        if matches!(control, "protected_numbering" | "multi_disc_positions") {
            for (index, file) in files.iter().enumerate() {
                let read = read_track_metadata(Path::new(file)).unwrap();
                assert_eq!(
                    read.track_number,
                    Some(if control == "protected_numbering" {
                        22 - index as u32
                    } else {
                        1
                    }),
                    "{control}: physical binding"
                );
                assert_eq!(
                    read.track_total,
                    Some(24),
                    "captured total is not physical file count"
                );
                if control == "multi_disc_positions" {
                    assert_eq!(read.disc_number, Some(index as u32 + 1));
                    assert_eq!(read.disc_total, Some(2));
                }
            }
        }
        for (file, payload) in files.iter().zip(payloads) {
            assert_eq!(track_payload_digest(Path::new(file)).unwrap(), payload);
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn album_version_discovery_recovers_before_a_crowded_artist_catalog_spends_the_budget() {
    let root = super::tests::temp_root();
    let album = root.join("Lead/2000 - Test Record");
    fs::create_dir_all(&album).unwrap();
    let queue = WriteQueue::default();
    for (index, (title, seconds)) in [("Song", 2_u32), ("Second", 3)].into_iter().enumerate() {
        let mut wav = fs::read(super::tests::corpus_wav()).unwrap();
        let bytes = seconds * 88_200;
        wav.resize(44 + bytes as usize, 0);
        wav[4..8].copy_from_slice(&(36 + bytes).to_le_bytes());
        wav[40..44].copy_from_slice(&bytes.to_le_bytes());
        let file = album.join(format!("{:02} - {title}.wav", index + 1));
        fs::write(&file, wav).unwrap();
        write_track_queued(
            &queue,
            file,
            serde_json::from_value(
                serde_json::json!({"artist":"Lead", "album":"Test Record", "discogsArtistId":"42"}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    }
    let files = collect_audio_files(&album);
    let payloads = files
        .iter()
        .map(|file| track_payload_digest(Path::new(file)).unwrap())
        .collect::<Vec<_>>();
    let (base, stop, server) = review_fixture_server(|request| {
        let path = request.split_whitespace().nth(1).unwrap();
        let body = if path.starts_with("/discogs/artists/42/releases?") {
            let releases = (1..=41).map(|id| serde_json::json!({"id":id,"type":"release","title":"Test Record","artist":"Lead","year":2000})).collect::<Vec<_>>();
            serde_json::json!({"pagination":{"pages":1,"items":41},"releases":releases})
        } else if path.starts_with("/discogs/database/search?") {
            if path.contains("type=master") {
                serde_json::json!({"pagination":{"items":1},"results":[{"id":100,"type":"master","title":"Lead - Test Record"}]})
            } else {
                serde_json::json!({"pagination":{"items":0},"results":[]})
            }
        } else if path.starts_with("/discogs/masters/100/versions?") {
            serde_json::json!({"pagination":{"pages":1},"versions":[{"id":999,"title":"Test Record","released":"2000"}]})
        } else if path.starts_with("/discogs/releases/") {
            let id = path.rsplit('/').next().unwrap().parse::<u32>().unwrap();
            let mut tracks = vec![
                serde_json::json!({"position":"1","title":"Song","duration":"0:02","type_":"track"}),
            ];
            if id == 999 {
                tracks.push(serde_json::json!({"position":"2","title":"Second","duration":"0:03","type_":"track"}));
            }
            serde_json::json!({"id":id,"title":"Test Record","year":2000,"artists":[{"id":42,"name":"Lead"}],"tracklist":tracks})
        } else {
            return ("404 Not Found".into(), "{}".into());
        };
        ("200 OK".into(), body.to_string())
    });
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/discogs"),
    );
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let result = resolve_and_apply_album(
        &album,
        &AutoTagConfig {
            remote_lookup_enabled: Some(false),
            discogs_enabled: Some(true),
            acoustid_enabled: Some(false),
            lyrics_download_enabled: Some(false),
            ..Default::default()
        },
        AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &root.join("aliases.json"),
        },
        &AtomicBool::new(false),
        |_, _| {},
        |_, _, _| {},
    )
    .await;
    stop.store(true, Ordering::Release);
    server.join().unwrap();
    let result = result.unwrap();
    assert_eq!(
        result.outcome,
        AutoTagOutcome::Applied,
        "{:?}",
        result.provider_attempts
    );
    assert_eq!(result.written, 2);
    for (index, (file, title)) in files.iter().zip(["Song", "Second"]).enumerate() {
        let actual = read_track_metadata(Path::new(file)).unwrap();
        assert_eq!(actual.title.as_deref(), Some(title));
        assert_eq!(actual.track_number, Some(index as u32 + 1));
        assert_eq!(
            track_payload_digest(Path::new(file)).unwrap(),
            payloads[index]
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn album_content_fallback_writes_basic_tags_without_guessing_an_edition() {
    run_album_content_controls(&[
        "clear_year",
        "preserve_mixed_year",
        "clear_genre",
        "confirmed",
        "clear_title",
        "aligned",
        "wrong_song",
        "wrong_version",
        "wrong_duration",
    ])
    .await;
}

#[tokio::test]
async fn album_content_preserves_a_captured_edition_title_without_confirming_it() {
    run_album_content_controls(&["tagged_edition"]).await;
}

#[tokio::test]
async fn album_content_uses_provider_title_instead_of_captured_disc_subtitle() {
    run_album_content_controls(&["captured_disc_subtitle"]).await;
}

#[tokio::test]
async fn album_content_uses_provider_title_when_it_already_names_the_deluxe_edition() {
    run_album_content_controls(&["provider_deluxe_title"]).await;
}

#[tokio::test]
async fn album_content_does_not_apply_one_files_edition_label_to_the_folder() {
    run_album_content_controls(&["mixed_edition", "partial_edition"]).await;
}

#[tokio::test]
async fn content_enrichment_preserves_captured_numbering_and_credit_presentation() {
    run_album_content_controls(&["protected_content", "content_conflict"]).await;
}

#[tokio::test]
async fn content_cleanup_still_clears_captured_disc_totals() {
    run_album_content_controls(&["clear_disc_total"]).await;
}

#[tokio::test]
async fn content_construction_preserves_composite_collaborator_presentation() {
    run_album_content_controls(&["composite_preserved"]).await;
}

#[tokio::test]
async fn content_composite_preservation_keeps_fallback_conflict_and_cleanup_boundaries() {
    run_album_content_controls(&[
        "album_fallback",
        "composite_missing",
        "composite_conflict",
        "composite_cleanup",
    ])
    .await;
}

async fn run_album_content_controls(modes: &[&'static str]) {
    for &mode in modes {
        let root = super::tests::temp_root();
        let provider_album = if mode == "provider_deluxe_title" {
            "Test Record (deluxe)"
        } else {
            "Test Record"
        };
        let composite = mode.starts_with("composite_");
        let album_artist = if mode == "composite_missing" {
            "Billie Eilish"
        } else if composite {
            "Billie Eilish & Rosalía"
        } else {
            "Lead"
        };
        let album = root.join(if composite {
            "Billie Eilish/2000 - Test Record (Germany)"
        } else {
            "Lead/2000 - Test Record (Germany)"
        });
        fs::create_dir_all(&album).unwrap();
        for (name, seconds) in [("01 - Song (Live).wav", 2_u32), ("02 - Second.wav", 3)] {
            let mut wav = fs::read(super::tests::corpus_wav()).unwrap();
            let bytes = seconds * 88_200;
            wav.resize(44 + bytes as usize, 0);
            wav[4..8].copy_from_slice(&(36 + bytes).to_le_bytes());
            wav[40..44].copy_from_slice(&bytes.to_le_bytes());
            fs::write(album.join(name), wav).unwrap();
            if matches!(
                mode,
                "aligned" | "confirmed" | "clear_genre" | "clear_disc_total"
            ) {
                write_track_queued(&WriteQueue::default(), album.join(name),
                    serde_json::from_value(serde_json::json!({"genre":if seconds == 2 {"Rock"} else {"Pop"}, "discTotal":seconds})).unwrap()
                ).await.unwrap();
            }
            let captured_album = match (mode, seconds) {
                ("captured_disc_subtitle", _) => Some("Test Record (CD2 - Clouds)"),
                ("provider_deluxe_title", _) => Some("Test Record (Deluxe Version)"),
                ("mixed_edition", 3) => Some("Test Record (Standard Edition)"),
                ("mixed_edition" | "partial_edition", 2) | ("tagged_edition" | "confirmed", _) => {
                    Some("Test Record (Deluxe)")
                }
                _ => None,
            };
            if let Some(captured_album) = captured_album {
                write_track_queued(
                    &WriteQueue::default(),
                    album.join(name),
                    serde_json::from_value(serde_json::json!({"album":captured_album})).unwrap(),
                )
                .await
                .unwrap();
            }
            if seconds == 2 && matches!(mode, "clear_year" | "preserve_mixed_year") {
                write_track_queued(
                    &WriteQueue::default(),
                    album.join(name),
                    serde_json::from_value(serde_json::json!({
                        "year":"1999",
                        "musicbrainzTrackId":"44444444-4444-4444-8444-444444444444"
                    })).unwrap(),
                )
                .await
                .unwrap();
            }
            if matches!(mode, "protected_content" | "content_conflict") {
                write_track_queued(&WriteQueue::default(), album.join(name),
                    serde_json::from_value(serde_json::json!({
                        "artist":if seconds==3 {"GUEST feat. Lead"} else {"Lead"},
                        "artists":if seconds==3 {vec![if mode=="content_conflict" {"Different Guest"} else {"GUEST"},"Lead"]} else {vec!["Lead"]},
                        "albumArtist":"Lead", "trackNumber":if seconds==2 {22} else {21},
                        "trackTotal":24, "discNumber":seconds-1, "discTotal":2
                    })).unwrap()
                ).await.unwrap();
            }
            if composite && mode != "composite_missing" {
                let display = if mode == "composite_conflict" && seconds == 3 {
                    "Billie Eilish | Different Guest"
                } else {
                    "Billie Eilish | ROSALÍA"
                };
                write_track_queued(
                    &WriteQueue::default(),
                    album.join(name),
                    serde_json::from_value(serde_json::json!({
                        "artist":display, "artists":[display], "albumArtist":"Billie Eilish",
                        "trackNumber":if seconds==2 {22} else {21}, "discTotal":2
                    }))
                    .unwrap(),
                )
                .await
                .unwrap();
                let captured = read_track_metadata(&album.join(name)).unwrap();
                assert_eq!(captured.artist.as_deref(), Some(display));
                assert_eq!(captured.artists, vec![display]);
            }
        }
        let files = collect_audio_files(&album);
        let before = files
            .iter()
            .map(|path| {
                (
                    fs::read(path).unwrap(),
                    track_payload_digest(Path::new(path)).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let model_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen_model_calls = Arc::clone(&model_calls);
        let (base, stop, server) = review_fixture_server(move |request| {
            if request.starts_with("POST ") {
                seen_model_calls.fetch_add(1, Ordering::SeqCst);
                return ("400 Bad Request".into(), "{}".into());
            }
            let ids = [
                "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            ];
            let body = if request.contains("/release/") {
                let id = if request.contains(ids[0]) {
                    ids[0]
                } else {
                    ids[1]
                };
                let title = match mode {
                    "wrong_song" => "Other Song",
                    "wrong_version" => "Song (Remix)",
                    _ => "Song (Live)",
                };
                let composite_credits = serde_json::json!([{"name":"Billie Eilish","joinphrase":" & "},{"name":"Rosalía"}]);
                serde_json::json!({"id":id,"title":provider_album,"date":if mode == "confirmed" {"2000"} else {"1991"},"country":if mode == "confirmed" {"DE"} else {"JP"},
                    "artist-credit":[{"name":album_artist}], "media":[{"position":1,"track-count":2,"tracks":[
                        {"position":"1","title":"Second","recording":{"id":"22222222-2222-4222-8222-222222222222","title":"Second","length":3000,"artist-credit":if composite {composite_credits.clone()} else if mode=="album_fallback" {serde_json::json!([])} else if matches!(mode,"protected_content"|"content_conflict") {serde_json::json!([{"name":"Lead","joinphrase":" & "},{"name":"Guest"}])} else {serde_json::json!([{"name":"Lead"}])}}},
                        {"position":"2","title":title,"recording":{"id":"11111111-1111-4111-8111-111111111111","title":title,"length":if mode == "wrong_duration" {99000} else {2000},"artist-credit":if composite {composite_credits} else if mode=="album_fallback" {serde_json::json!([])} else {serde_json::json!([{"name":"Lead","joinphrase":" feat. "},{"name":"Guest"}])}}}
                    ]}]}).to_string()
            } else if request.contains("/release?") {
                let releases = ids[..if mode == "confirmed" {1} else {2}].iter().map(|id|serde_json::json!({"id":id,"title":"Test Record","media":[{"track-count":2}]})).collect::<Vec<_>>();
                serde_json::json!({"release-count":releases.len(),"release-offset":0,"releases":releases}).to_string()
            } else if request.contains("/artist/?") {
                serde_json::json!({"artists":[],"count":0,"offset":0}).to_string()
            } else {
                "{}".into()
            };
            ("200 OK".into(), body)
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let result = resolve_and_apply_album(
            &album,
            &AutoTagConfig {
                remote_lookup_enabled: Some(true),
                llm_api_key: mode.ends_with("conflict").then(|| "offline-fixture".into()),
                llm_model: mode.ends_with("conflict").then(|| "mock".into()),
                llm_base_url: mode.ends_with("conflict").then(|| format!("{base}/model")),
                discogs_enabled: Some(false),
                acoustid_enabled: Some(false),
                lyrics_download_enabled: Some(false),
                clear_tags_enabled: Some(mode.starts_with("clear_") || mode == "composite_cleanup"),
                clear_tags: Some(vec![if mode == "clear_title" {
                    "title".into()
                } else if mode == "clear_genre" {
                    "genre".into()
                } else if matches!(mode, "clear_disc_total" | "composite_cleanup") {
                    "discTotal".into()
                } else {
                    "year".into()
                }]),
                ..Default::default()
            },
            AutoTagServices {
                providers: &providers,
                cache: &cache,
                queue: &WriteQueue::default(),
                alias_file: &root.join("aliases.json"),
            },
            &AtomicBool::new(false),
            |_, _| {},
            |_, _, _| {},
        )
        .await;
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        let result = result.unwrap();
        if mode.starts_with("wrong_") || mode.ends_with("conflict") || mode == "clear_title" {
            assert!(super::tests::only_local_conventions_written(&result), "{mode}: {result:?}");
            if mode.ends_with("conflict") {
                assert_eq!(
                    model_calls.load(Ordering::SeqCst),
                    0,
                    "protected-credit rejection is not absence of provider evidence"
                );
                assert_eq!(
                    result.reason_code.as_deref(),
                    Some("provider_credit_conflict")
                );
            }
            if mode == "clear_title" {
                assert_eq!(result.outcome, AutoTagOutcome::NeedsReview);
                assert_eq!(
                    result.reason_code.as_deref(),
                    Some("basic_tag_clear_conflict")
                );
                assert!(result.completion_basis.is_none());
            }
            // Local conventions may fill blank positions; the audio stays intact.
            for (path, (_, payload)) in files.iter().zip(&before) {
                assert_eq!(track_payload_digest(Path::new(path)).unwrap(), *payload);
            }
        } else {
            assert_eq!(
                result.outcome,
                AutoTagOutcome::Applied,
                "{mode}: {result:?}"
            );
            assert_eq!(result.written, 2);
            let candidate = result.candidate.as_ref().unwrap();
            if mode != "confirmed" {
                assert_eq!(result.completion_basis, Some("album_content"));
                assert!(candidate.musicbrainz_album_id.is_none());
                assert!(
                    result.core_receipts.is_empty(),
                    "metadata alignment is not acoustic proof"
                );
                let coverage = result
                    .diagnostics
                    .iter()
                    .find(|d| d["stage"] == "coverage")
                    .unwrap();
                assert_eq!(coverage["completeAlbum"], false);
                assert_eq!(coverage["completeBasicTags"], true);
                assert_eq!(coverage["providerVerifiedEditionTracks"], 0);
            } else {
                assert_ne!(result.completion_basis, Some("album_content"));
                assert!(
                    candidate.musicbrainz_album_id.is_some(),
                    "confirmed editions retain their identity"
                );
            }
            for (index, path) in files.iter().enumerate() {
                let read = read_track_metadata(Path::new(path)).unwrap();
                assert_eq!(
                    read.title.as_deref(),
                    Some(if index == 0 { "Song (Live)" } else { "Second" })
                );
                assert_eq!(read.album.as_deref(), Some(if mode == "tagged_edition" {
                    "Test Record (Deluxe)"
                } else {
                    provider_album
                }));
                assert_eq!(
                    read.year.as_deref(),
                    match (mode, index) {
                        ("confirmed", _) => Some("2000"),
                        ("preserve_mixed_year", 0) => Some("1999"),
                        _ => None,
                    },
                    "{mode}: a release date requires an edition; captured years survive unless cleared"
                );
                assert_eq!(
                    read.artist.as_deref(),
                    Some(if composite {
                        if mode == "composite_missing" {
                            "Billie Eilish & Rosalía"
                        } else {
                            "Billie Eilish | ROSALÍA"
                        }
                    } else if mode == "album_fallback" {
                        "Lead"
                    } else if index == 0 {
                        "Lead feat. Guest"
                    } else if mode == "protected_content" {
                        "GUEST feat. Lead"
                    } else {
                        "Lead"
                    }),
                    "{mode}: credits must follow the matched song, not provider row order"
                );
                assert_eq!(
                    read.artists,
                    if composite {
                        if mode == "composite_missing" {
                            vec!["Billie Eilish", "Rosalía"]
                        } else {
                            vec!["Billie Eilish", "ROSALÍA"]
                        }
                    } else if mode == "album_fallback" {
                        vec!["Lead"]
                    } else if index == 0 {
                        vec!["Lead", "Guest"]
                    } else if mode == "protected_content" {
                        vec!["GUEST", "Lead"]
                    } else {
                        vec!["Lead"]
                    }
                );
                assert_eq!(read.album_artist.as_deref(), Some(album_artist));
                assert_eq!(
                    read.track_number,
                    Some(
                        if mode == "protected_content" || composite && mode != "composite_missing" {
                            22 - index as u32
                        } else {
                            index as u32 + 1
                        }
                    ),
                    "{mode}: captured position precedes file-order fallback"
                );
                assert_eq!(
                    read.track_total,
                    Some(if mode == "protected_content" { 24 } else { 2 })
                );
                assert_eq!(
                    read.genre.as_deref(),
                    matches!(mode, "aligned" | "confirmed" | "clear_disc_total")
                        .then_some(if index == 0 { "Rock" } else { "Pop" }),
                    "{mode}: preserve distinct file decisions unless genre cleanup was explicitly requested"
                );
                if mode != "confirmed" {
                    assert_eq!(
                        read.disc_total,
                        if matches!(mode, "protected_content" | "composite_preserved") {
                            Some(2)
                        } else if matches!(mode, "aligned" | "clear_genre") {
                            Some(index as u32 + 2)
                        } else {
                            None
                        },
                        "captured per-file totals survive; missing edition totals are not guessed"
                    );
                    assert_eq!(read.disc_number,
                        (mode == "protected_content").then_some(index as u32 + 1),
                        "{mode}: the content-only branch must not invent a disc");
                    assert!(read.musicbrainz_album_id.is_none());
                    assert_eq!(
                        read.musicbrainz_track_id.as_deref(),
                        (index == 0 && matches!(mode, "clear_year" | "preserve_mixed_year"))
                            .then_some("44444444-4444-4444-8444-444444444444"),
                        "content matching preserves an existing recording identifier"
                    );
                }
                if matches!(mode, "composite_preserved" | "composite_cleanup") {
                    assert_eq!(candidate.tracks[index].artist, read.artist);
                    assert_eq!(candidate.tracks[index].artists, read.artists);
                    assert!(
                        result.diagnostics.iter().any(|diagnostic| {
                            diagnostic["fieldEvidence"]
                                .as_array()
                                .is_some_and(|receipts| {
                                    receipts.iter().any(|receipt| {
                                        receipt["stage"] == "local_track_preservation"
                                            && receipt["localIndex"] == index
                                            && receipt["fields"] == serde_json::json!(["artist"])
                                    })
                                })
                        }),
                        "a preservation receipt must be fulfilled by candidate and readback"
                    );
                }
                assert_eq!(
                    track_payload_digest(Path::new(path)).unwrap(),
                    before[index].1
                );
            }
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn exact_flac_copies_reach_shorter_artist_release_and_keep_conflicts_in_review() {
    for (conflict, partial) in [(false, false), (true, false), (false, true)] {
        let root = super::tests::temp_root();
        let album = root.join("Lead/Album");
        fs::create_dir_all(&album).unwrap();
        let queue = WriteQueue::default();
        let release = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let artist = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        for position in 1..=15 {
            let path = album.join(format!("{position:02}.flac"));
            assert!(Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency={}:duration=2", 300 + position * 13),
                    "-c:a",
                    "flac"
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success());
            let patch = serde_json::from_value(serde_json::json!({"title":format!("Song {position}"), "artist":"Lead", "artists":["Lead"], "album":"Album", "trackNumber":position, "musicbrainzArtistId":artist})).unwrap();
            write_track_queued(&queue, path, patch).await.unwrap();
        }
        let copy = album.join("16.flac");
        fs::copy(album.join("04.flac"), &copy).unwrap();
        let patch = serde_json::from_value(serde_json::json!({"title":if conflict {"Wrong song"} else {"Song 4"}, "artist":"Lead feat. Guest", "artists":["Lead", "Guest"]})).unwrap();
        write_track_queued(&queue, copy.clone(), patch)
            .await
            .unwrap();
        assert_eq!(
            read_track_metadata(&copy).unwrap().track_number,
            Some(4),
            "the physical copy retains its captured position, not filename 16"
        );
        let files = collect_audio_files(&album);
        let before = files
            .iter()
            .map(|file| {
                (
                    RecordingSource::capture(Path::new(file)).unwrap(),
                    track_payload_digest(Path::new(file)).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let (base, stop, server) = review_fixture_server(move |request| {
            let count = if partial { 16 } else { 15 };
            let tracks = (1..=count).map(|position| serde_json::json!({"position":position.to_string(), "title":format!("Song {position}"), "recording":{"id":format!("11111111-1111-4111-8111-{position:012x}"),"title":format!("Song {position}"),"length":2000,"artist-credit":[{"name":"Lead"}]}})).collect::<Vec<_>>();
            let body = if request.starts_with(&format!("GET /mb/release/{release}?")) {
                serde_json::json!({"id":release,"title":"Album","artist-credit":[{"name":"Lead","artist":{"id":artist}}],"media":[{"position":1,"track-count":count,"tracks":tracks}]}).to_string()
            } else if request.starts_with("GET /mb/release?") {
                serde_json::json!({"releases":[{"id":release,"title":"Album","media":[{"track-count":count}]}],"release-count":1,"release-offset":0}).to_string()
            } else {
                "{}".into()
            };
            ("200 OK".into(), body)
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let result = resolve_and_apply_album(
            &album,
            &AutoTagConfig {
                remote_lookup_enabled: Some(true),
                discogs_enabled: Some(false),
                acoustid_enabled: Some(false),
                lyrics_download_enabled: Some(false),
                ..AutoTagConfig::default()
            },
            AutoTagServices {
                providers: &providers,
                cache: &cache,
                queue: &queue,
                alias_file: &root.join("aliases.json"),
            },
            &AtomicBool::new(false),
            |_, _| {},
            |_, _, _| {},
        )
        .await;
        stop.store(true, Ordering::Release);
        let requests = server.join().unwrap();
        let result = result.unwrap();
        assert_eq!(collect_audio_files(&album), files);
        assert_eq!(result.written, if conflict { 0 } else { 16 }, "{result:?}");
        assert_eq!(
            result.outcome,
            if conflict {
                AutoTagOutcome::NeedsReview
            } else {
                AutoTagOutcome::Applied
            }
        );
        if conflict {
            assert_eq!(
                result.reason_code.as_deref(),
                Some("duplicate_metadata_conflict")
            );
        }
        if partial {
            assert_eq!(result.completion_basis, Some("album_content"));
            assert_eq!(result.reason_code.as_deref(), Some("edition_unresolved"));
            let written = read_track_metadata(&copy).unwrap();
            assert_eq!(written.title.as_deref(), Some("Song 4"));
            assert_eq!(written.artists, vec!["Lead", "Guest"]);
            assert_eq!(written.track_number, Some(4));
            assert!(written.musicbrainz_album_id.is_none());
            assert!(written.musicbrainz_track_id.is_none());
        }
        let coverage = result
            .diagnostics
            .iter()
            .find(|d| d["stage"] == "coverage")
            .unwrap();
        assert_eq!(coverage["provenAudioGroups"], 15);
        if partial {
            assert_eq!(coverage["completeBasicTags"], true);
            assert_eq!(coverage["completeAlbum"], false);
        }
        assert!(
            requests
                .iter()
                .any(|r| r.starts_with(&format!("GET /mb/release/{release}?"))),
            "shorter release detail must be fetched"
        );
        for (file, (source, payload)) in files.iter().zip(before) {
            assert_eq!(track_payload_digest(Path::new(file)).unwrap(), payload);
            if conflict {
                assert_eq!(RecordingSource::capture(Path::new(file)).unwrap(), source);
            }
        }
        if !conflict && !partial {
            let written = read_track_metadata(&copy).unwrap();
            assert_eq!(written.artists, vec!["Lead", "Guest"]);
            assert_eq!(written.track_number, Some(4));
            let coverage = result
                .diagnostics
                .iter()
                .find(|d| d["stage"] == "coverage")
                .unwrap();
            assert_eq!(coverage["completeAlbum"], true);
            assert_eq!(coverage["coveredProviderOccurrences"], 15);
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn provider_album_apply_rejects_replacement_after_queue_preflight() {
    let root = super::tests::temp_root();
    let album = root.join("Lead/Album");
    fs::create_dir_all(&album).unwrap();
    let file = album.join("Song.wav");
    fs::copy(super::tests::corpus_wav(), &file).unwrap();
    let mut request = build_lookup_request(&album).unwrap();
    request.tracks[0].source = Some(RecordingSource::capture(&file).unwrap());
    let candidate = AlbumCandidate {
        tracks: request.tracks,
        album: Some("Album".into()),
        album_artists: vec!["Lead".into()],
        source: LookupSource::Musicbrainz,
        ..AlbumCandidate::default()
    };
    let queue = WriteQueue::default();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (held, unlock, holder_queue) = (entered.clone(), release.clone(), queue.clone());
    let holder = tokio::spawn(async move {
        holder_queue
            .run(async move {
                held.notify_one();
                unlock.notified().await;
            })
            .await;
    });
    entered.notified().await;
    let mut writer = Box::pin(apply_candidate_tags(&album, &candidate, &queue));
    std::future::poll_fn(|context| {
        use std::future::Future;
        assert!(writer.as_mut().poll(context).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    let mut replacement = fs::read(&file).unwrap();
    let audio = replacement
        .windows(4)
        .position(|bytes| bytes == b"data")
        .unwrap()
        + 8;
    replacement[audio] ^= 1;
    fs::write(&file, &replacement).unwrap();
    release.notify_one();
    holder.await.unwrap();
    assert!(
        writer.await.is_err(),
        "queued replacement must not receive provider tags"
    );
    assert_eq!(fs::read(&file).unwrap(), replacement);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn grouped_album_apply_revalidates_siblings_before_first_queued_write() {
    let root = super::tests::temp_root();
    let album = root.join("Lead/Album");
    fs::create_dir_all(&album).unwrap();
    for name in ["a.wav", "b.wav"] {
        fs::copy(super::tests::corpus_wav(), album.join(name)).unwrap();
    }
    let mut request = build_lookup_request(&album).unwrap();
    for (track, file) in request.tracks.iter_mut().zip(collect_audio_files(&album)) {
        track.source = Some(RecordingSource::capture(Path::new(&file)).unwrap());
    }
    let candidate = AlbumCandidate {
        tracks: request.tracks.clone(),
        album: Some("Album".into()),
        album_artists: vec!["Lead".into()],
        source: LookupSource::Musicbrainz,
        accepted_match: Some(editions::AcceptedMatch {
            tracks: request.tracks,
            provider_tracks: Vec::new(),
            coverage: 1,
            remote_indices: vec![Some(0), Some(0)],
            evidence: vec![Some(MatchEvidence::TagTitle); 2],
            local_year: None,
            release_year: None,
            duration_exception: None,
        }),
        ..AlbumCandidate::default()
    };
    let original = fs::read(album.join("a.wav")).unwrap();
    let queue = WriteQueue::default();
    let (entered, release) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    let (held, unlock, holder_queue) = (entered.clone(), release.clone(), queue.clone());
    let holder = tokio::spawn(async move {
        holder_queue
            .run(async move {
                held.notify_one();
                unlock.notified().await;
            })
            .await;
    });
    entered.notified().await;
    let mut writer = Box::pin(apply_candidate_tags(&album, &candidate, &queue));
    std::future::poll_fn(|context| {
        use std::future::Future;
        assert!(writer.as_mut().poll(context).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    let file = album.join("b.wav");
    let mut replacement = fs::read(&file).unwrap();
    let audio = replacement
        .windows(4)
        .position(|bytes| bytes == b"data")
        .unwrap()
        + 8;
    replacement[audio] ^= 1;
    fs::write(&file, &replacement).unwrap();
    release.notify_one();
    holder.await.unwrap();
    assert!(writer.await.is_err());
    assert_eq!(
        fs::read(album.join("a.wav")).unwrap(),
        original,
        "a stale sibling invalidates the dependent assignment before any write"
    );
    assert_eq!(fs::read(&file).unwrap(), replacement);
    fs::remove_dir_all(root).unwrap();
}

pub(super) struct ReviewFixtureStop(std::sync::Arc<AtomicBool>);

impl std::ops::Deref for ReviewFixtureStop {
    type Target = std::sync::Arc<AtomicBool>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for ReviewFixtureStop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(super) fn review_fixture_server(
    mut respond: impl FnMut(&str) -> (String, String) + Send + 'static,
) -> (
    String,
    ReviewFixtureStop,
    std::thread::JoinHandle<Vec<String>>,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        loop {
            // Read before accepting: a stop ends the loop only once every
            // connection made before it has been accounted for.
            let stopping = stopped.load(Ordering::Acquire);
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    if !review_fixture_request_arrives(&stream, &stopped) {
                        requests.push(String::new());
                        continue;
                    }
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    stream
                        .set_write_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let request = super::tests::read_http_request(&mut stream);
                    let (status, body) = respond(&request);
                    super::tests::write_http_response(&mut stream, &status, &body);
                    requests.push(request);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if stopping {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("fixture accept: {error}"),
            }
        }
        requests
    });
    (base, ReviewFixtureStop(stop), server)
}

/// A client whose deadline expires between connect and write never sends a
/// byte: it hangs up, or parks the connection in its pool until the test ends.
fn review_fixture_request_arrives(stream: &std::net::TcpStream, stopped: &AtomicBool) -> bool {
    stream
        .set_read_timeout(Some(Duration::from_millis(5)))
        .unwrap();
    let silent_limit = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match stream.peek(&mut [0]) {
            Ok(count) => return count > 0,
            // A read timeout is WouldBlock on Unix and TimedOut on Windows.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if stopped.load(Ordering::Acquire) {
                    return false;
                }
                assert!(
                    std::time::Instant::now() < silent_limit,
                    "client connected but sent nothing for 5 s while the test still ran"
                );
            }
            Err(error) => panic!("fixture read: {error}"),
        }
    }
}

#[cfg(unix)]
#[test]
fn review_fixture_stops_when_a_test_unwinds_without_sending_requests() {
    let (_, stop, server) = review_fixture_server(|_| unreachable!());
    let cleanup = std::sync::Arc::clone(&stop);
    assert!(std::panic::catch_unwind(move || {
        let _stop = stop;
        panic!("simulate a failed resolver assertion");
    })
    .is_err());
    let (sent, received) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        server.join().unwrap();
        sent.send(()).unwrap();
    });
    let stopped = received.recv_timeout(Duration::from_secs(1)).is_ok();
    cleanup.store(true, Ordering::Release);
    waiter.join().unwrap();
    assert!(stopped, "fixture outlived its failed test");
}

#[cfg(unix)]
#[test]
fn review_fixture_counts_connections_abandoned_before_a_request() {
    use std::io::{Read, Write};
    let (base, stop, server) = review_fixture_server(|request| {
        assert!(
            request.starts_with("GET /after "),
            "only a sent request is routed: {request:?}"
        );
        ("200 OK".into(), "{}".into())
    });
    let address = base.trim_start_matches("http://");
    drop(std::net::TcpStream::connect(address).unwrap());
    let parked = std::net::TcpStream::connect(address).unwrap();
    // Loopback is in order, so once this connects the two above are acceptable.
    let mut client = std::net::TcpStream::connect(address).unwrap();
    write!(client, "GET /after HTTP/1.1\r\nHost: fixture\r\n\r\n").unwrap();
    drop(stop);
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    assert!(
        response.starts_with("HTTP/1.1 200 OK"),
        "a request sent before the stop is still answered: {response:?}"
    );
    assert_eq!(
        server.join().unwrap(),
        ["", "", "GET /after HTTP/1.1\r\nHost: fixture\r\n\r\n"],
        "every connection reached the provider once; the abandoned ones carried no request"
    );
    drop(parked);
}

#[cfg(unix)]
fn review_fixture_release(recording: &str) -> String {
    serde_json::json!({"id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa","title":"Album","artist-credit":[{"name":"Lead","artist":{"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"}}],"media":[{"position":1,"tracks":[{"position":"1","title":"Song","recording":{"id":recording,"title":"Song","length":2000,"artist-credit":[{"name":"Lead"}]}}]}]}).to_string()
}

#[cfg(unix)]
#[tokio::test]
async fn album_content_accepts_country_and_recording_id_differences_but_not_incomplete_discovery() {
    for (case, release_count, conflicting_recording, unavailable) in [
        ("consensus", 2, false, false),
        ("one edition", 1, false, false),
        ("conflicting recording", 2, true, false),
        ("incomplete discovery", 3, false, true),
    ] {
        let root = super::tests::temp_root();
        let album = root.join("Lead/2000 - Album (Germany)");
        fs::create_dir_all(&album).unwrap();
        let file = album.join("Song.wav");
        let mut wav = fs::read(super::tests::corpus_wav()).unwrap();
        wav.resize(44 + 176400, 0);
        wav[4..8].copy_from_slice(&176436_u32.to_le_bytes());
        wav[40..44].copy_from_slice(&176400_u32.to_le_bytes());
        fs::write(&file, wav).unwrap();
        let queue = WriteQueue::default();
        let patch = serde_json::from_value(serde_json::json!({"title":"Song (Demo)","artist":"Lead","album":"Album","year":"2000","trackNumber":7,"musicbrainzArtistId":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"})).unwrap();
        write_track_queued(&queue, file.clone(), patch)
            .await
            .unwrap();
        let before = read_track_metadata(&file).unwrap();
        assert!(before.album_artist.is_none());
        let before_bytes = fs::read(&file).unwrap();
        let payload = track_payload_digest(&file).unwrap();
        let duration = build_lookup_request(&album).unwrap().tracks[0]
            .length
            .unwrap()
            * 1000.0;
        let (base, stop, server) = review_fixture_server(move |request| {
            let releases = (1..=release_count).map(|n| serde_json::json!({
                "id":format!("aaaaaaaa-aaaa-4aaa-8aaa-{n:012x}"),"title":"Album","date":"2000","country":"CA",
                "artist-credit":[{"name":"Lead","artist":{"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"}}],
                "media":[{"position":1,"track-count":1,"tracks":[{"position":"1","title":"Song (Demo)",
                    "recording":{"id":if conflicting_recording && n == 2 {"22222222-2222-4222-8222-222222222222"} else {"11111111-1111-4111-8111-111111111111"},
                    "title":"Song (Demo)","length":duration,"artist-credit":[{"name":"Lead"}]}}]}]
            })).collect::<Vec<_>>();
            if request.starts_with("GET /mb/release?") {
                return ("200 OK".into(), serde_json::json!({"release-count":release_count,"release-offset":0,"releases":releases}).to_string());
            }
            if let Some(release) = releases.iter().find(|r| {
                request.starts_with(&format!("GET /mb/release/{}?", r["id"].as_str().unwrap()))
            }) {
                if unavailable && release["id"].as_str().unwrap().ends_with("000000000003") {
                    return ("404 Not Found".into(), "{}".into());
                }
                return ("200 OK".into(), release.to_string());
            }
            ("200 OK".into(), "{}".into())
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        for phase in ["cold", "warm"] {
            if phase == "warm" {
                fs::write(&file, &before_bytes).unwrap();
            }
            let result = resolve_and_apply_album(
                &album,
                &AutoTagConfig {
                    remote_lookup_enabled: Some(true),
                    discogs_enabled: Some(false),
                    acoustid_enabled: Some(false),
                    lyrics_download_enabled: Some(false),
                    ..AutoTagConfig::default()
                },
                AutoTagServices {
                    providers: &providers,
                    cache: &cache,
                    queue: &queue,
                    alias_file: &root.join("aliases.json"),
                },
                &AtomicBool::new(false),
                |_, _| {},
                |_, _, _| {},
            )
            .await
            .unwrap();
            assert_eq!(
                result.outcome,
                if unavailable {
                    AutoTagOutcome::NeedsReview
                } else {
                    AutoTagOutcome::Applied
                },
                "{case}/{phase}"
            );
            if unavailable {
                assert!(super::tests::only_local_conventions_written(&result), "{case}/{phase}: {result:?}");
            } else {
                assert_eq!(result.written, 1, "{case}/{phase}: {result:?}");
            }
            assert_eq!(
                result.completion_basis,
                (!unavailable).then_some("album_content")
            );
            let after = read_track_metadata(&file).unwrap();
            assert_eq!(after.album, before.album);
            assert_eq!(
                after.album_artist.as_deref(),
                (!unavailable).then_some("Lead"),
                "{case}/{phase}: only complete discovery can fill the missing album artist"
            );
            assert_eq!(after.year, before.year);
            assert_eq!(after.disc_number, unavailable.then_some(1),
                "{case}/{phase}: only the local disc-folder convention may fill a blank disc");
            assert_eq!(after.musicbrainz_artist_id, before.musicbrainz_artist_id);
            assert_eq!(
                after.track_number,
                Some(7),
                "automatic enrichment retains the captured physical-file position"
            );
            assert_eq!(after.title.as_deref(), Some("Song (Demo)"));
            assert!(after.musicbrainz_album_id.is_none() && after.discogs_release_id.is_none());
            assert!(
                after.musicbrainz_track_id.is_none(),
                "metadata alignment must not assert a recording ID"
            );
            assert_eq!(track_payload_digest(&file).unwrap(), payload);
        }
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn provider_tagging_retains_existing_cross_provider_artist_identity() {
    for extension in ["wav", "flac", "mp3"] {
        let root = super::tests::temp_root();
        let album = root.join("Lead/Album");
        fs::create_dir_all(&album).unwrap();
        let path = album.join(format!("Song.{extension}"));
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../test/fixtures/tauri/media-corpus")
                .join(format!("minimal.{extension}")),
            &path,
        )
        .unwrap();
        if extension == "mp3" {
            let bytes = fs::read(&path).unwrap();
            let tag_size = bytes[6..10]
                .iter()
                .fold(0_usize, |size, byte| (size << 7) | usize::from(*byte));
            fs::write(&path, bytes[10 + tag_size..].repeat(8)).unwrap();
        }
        let recording = "11111111-1111-4111-8111-111111111111";
        let patch: TrackPatch = serde_json::from_value(serde_json::json!({
            "title": "Song", "artist": "Lead", "album": "Album", "genre": "Pop",
            "musicbrainzTrackId": recording,
            "musicbrainzAlbumId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            "musicbrainzArtistId": "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            "discogsArtistId": "52835"
        }))
        .unwrap();
        let queue = WriteQueue::default();
        write_track_queued(&queue, path.clone(), patch)
            .await
            .unwrap();
        assert_eq!(
            build_lookup_request(&album)
                .unwrap()
                .discogs_artist_id
                .as_deref(),
            Some("52835")
        );
        let (base, stop, server) = review_fixture_server(move |request| {
            let body = if request.starts_with("GET /mb/release/") {
                review_fixture_release(recording)
            } else {
                r#"{"releases":[],"release-count":0,"release-offset":0}"#.into()
            };
            ("200 OK".into(), body)
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let result = resolve_and_apply_album(
            &album,
            &AutoTagConfig {
                remote_lookup_enabled: Some(true),
                discogs_enabled: Some(false),
                lyrics_download_enabled: Some(false),
                ..AutoTagConfig::default()
            },
            AutoTagServices {
                providers: &providers,
                cache: &cache,
                queue: &queue,
                alias_file: &root.join("aliases.json"),
            },
            &AtomicBool::new(false),
            |_, _| {},
            |_, _, _| {},
        )
        .await;
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        let result = result.unwrap();
        assert_eq!(result.outcome, AutoTagOutcome::Applied);
        assert_eq!(result.written, 1);
        let written = read_track_metadata(&path).unwrap();
        assert_eq!(written.musicbrainz_track_id.as_deref(), Some(recording));
        assert_eq!(written.discogs_artist_id.as_deref(), Some("52835"));
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn duplicate_encodings_preserve_each_files_own_collaborators() {
    for guests in [["Guest A", "Guest B"], ["Guest B", "Guest A"]] {
        let root = super::tests::temp_root();
        let album = root.join("Lead/Album");
        fs::create_dir_all(&album).unwrap();
        for name in ["a.wav", "b.wav"] {
            fs::copy(super::tests::corpus_wav(), album.join(name)).unwrap();
        }
        let mut request = build_lookup_request(&album).unwrap();
        for (track, guest) in request.tracks.iter_mut().zip(guests) {
            track.artist = Some(format!("Lead feat. {guest}"));
            track.artists = vec!["Lead".into(), guest.into()];
        }
        let recording = "11111111-1111-4111-8111-111111111111";
        let (base, stop, server) = review_fixture_server(move |request| {
            let body = if request.starts_with("POST /lookup ") {
                serde_json::json!({"status":"ok","results":[{"score":0.99,"recordings":[{"id":recording,"releases":[{"id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"}]}]}]}).to_string()
            } else if request.starts_with("GET /mb/recording/") {
                serde_json::json!({"id":recording,"title":"Song","length":2000,"artist-credit":[{"name":"Lead"}]}).to_string()
            } else {
                review_fixture_release(recording)
            };
            ("200 OK".into(), body)
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let client =
            crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
        let fpcalc = root.join("fpcalc");
        super::tests::fake_fpcalc(&fpcalc);
        let result = super::super::auto_tag_acoustid::resolve_with(
            &request,
            Some("test-key"),
            &providers,
            &AtomicBool::new(false),
            &client,
            &fpcalc,
        )
        .await;
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        let super::super::auto_tag_acoustid::AcoustidResolution::Candidate { candidate, .. } =
            result
        else {
            panic!("complete duplicate group must resolve");
        };
        let tracks = candidate.accepted_match.unwrap().tracks;
        for (track, guest) in tracks.iter().zip(guests) {
            assert_eq!(
                track.artists,
                ["Lead", guest],
                "a duplicate's credit must not spread or disappear"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn acoustic_cooldown_stops_new_track_requests_and_retains_pending_evidence() {
    let root = super::tests::temp_root();
    let album = root.join("Unknown");
    fs::create_dir_all(&album).unwrap();
    for name in ["a.wav", "b.wav"] {
        fs::copy(super::tests::corpus_wav(), album.join(name)).unwrap();
    }
    let (base, stop, server) = review_fixture_server(|_| {
        (
            "429 Too Many Requests\r\nRetry-After: 300".into(),
            "{}".into(),
        )
    });
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/discogs"),
    );
    let client =
        crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
    let fpcalc = root.join("fpcalc");
    super::tests::fake_fpcalc(&fpcalc);
    let result = super::super::auto_tag_acoustid::resolve_with(
        &build_lookup_request(&album).unwrap(),
        Some("test-key"),
        &providers,
        &AtomicBool::new(false),
        &client,
        &fpcalc,
    )
    .await;
    stop.store(true, Ordering::Release);
    let requests = server.join().unwrap();
    assert_eq!(
        requests.len(),
        1,
        "provider cooldown must apply to subsequent tracks too"
    );
    let super::super::auto_tag_acoustid::AcoustidResolution::Recordings {
        evidence,
        retryable,
        retry_after_seconds,
        ..
    } = result
    else {
        panic!("cooldown must remain retryable");
    };
    assert!(retryable);
    assert_eq!(retry_after_seconds, Some(300));
    assert_eq!(evidence.track_matches.len(), 2);
    assert_eq!(
        evidence.track_matches[1].reason.as_deref(),
        Some("provider_cooldown_pending")
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
async fn identified_single_track_case(
    key: Option<String>,
    fingerprint_match: bool,
    fpcalc_available: bool,
) {
    let root = super::tests::temp_root();
    let album = root.join("Lead/Album");
    fs::create_dir_all(&album).unwrap();
    let file = album.join("Song.wav");
    // Two seconds keeps this fixture outside the matcher's short-duration
    // unit heuristic, so the ordinary provider map is genuinely credible.
    let mut wav = fs::read(super::tests::corpus_wav()).unwrap();
    wav.resize(44 + 176400, 0);
    wav[4..8].copy_from_slice(&176436_u32.to_le_bytes());
    wav[40..44].copy_from_slice(&176400_u32.to_le_bytes());
    fs::write(&file, wav).unwrap();
    let queue = WriteQueue::default();
    write_track_queued(&queue, file.clone(), serde_json::from_value(serde_json::json!({"title":"Song","artist":"Lead","album":"Album","musicbrainzAlbumId":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa","musicbrainzArtistId":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"})).unwrap()).await.unwrap();
    let art = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../test/fixtures/tauri/library-scan/Artist One/Album A/cover.jpg");
    fs::copy(&art, album.join("cover.jpg")).unwrap();
    fs::copy(&art, album.parent().unwrap().join("artist.jpg")).unwrap();
    let recording = "11111111-1111-4111-8111-111111111111";
    let mut release_requests = 0;
    let (base, stop, server) = review_fixture_server(move |request| {
        let body = if request.starts_with("POST /lookup ") {
            if fingerprint_match {
                serde_json::json!({"status":"ok","results":[{"score":0.99,"recordings":[{"id":recording,"releases":[{"id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"}]}]}]}).to_string()
            } else {
                r#"{"status":"ok","results":[]}"#.into()
            }
        } else if request.starts_with("GET /mb/recording/") {
            serde_json::json!({"id":recording,"title":"Song","length":2000,"artist-credit":[{"name":"Lead"}]}).to_string()
        } else if request.starts_with("GET /mb/release/") {
            release_requests += 1;
            review_fixture_release(if fingerprint_match && release_requests > 1 {
                "22222222-2222-4222-8222-222222222222"
            } else {
                recording
            })
        } else {
            r#"{"releases":[],"release-count":0,"release-offset":0}"#.into()
        };
        ("200 OK".into(), body)
    });
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/discogs"),
    );
    let client =
        crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let fpcalc = root.join("fpcalc");
    if fpcalc_available {
        super::tests::fake_fpcalc(&fpcalc);
    }
    let result = resolve_and_apply_album_with_acoustid_override(
        &album,
        &AutoTagConfig {
            acoustid_enabled: Some(true),
            acoustid_api_key: key,
            remote_lookup_enabled: Some(true),
            discogs_enabled: Some(false),
            lyrics_download_enabled: Some(false),
            ..AutoTagConfig::default()
        },
        AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &root.join("aliases"),
        },
        &AtomicBool::new(false),
        None,
        |_| Ok(()),
        Some((&client, &fpcalc)),
        None,
        |_, _| {},
        |_, _, _| {},
    )
    .await
    .unwrap();
    stop.store(true, Ordering::Release);
    let requests = server.join().unwrap();
    assert!(
        requests
            .iter()
            .any(|request| request.starts_with("GET /mb/release/")),
        "optional unavailable/empty fingerprinting must not block a known provider ID"
    );
    if fingerprint_match {
        assert!(
            requests
                .iter()
                .filter(|request| request.starts_with("GET /mb/release/"))
                .count()
                >= 2,
            "exercise both acoustic and ordinary provider maps: {:?}",
            result.diagnostics
        );
    }
    assert_eq!(result.written, 1);
    assert_eq!(
        read_track_metadata(&file)
            .unwrap()
            .musicbrainz_track_id
            .as_deref(),
        Some(recording)
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn identified_single_track_uses_provider_ids_when_acoustic_evidence_is_absent() {
    for key in [None, Some("test-key".to_string())] {
        identified_single_track_case(key, false, true).await;
    }
    identified_single_track_case(Some("test-key".into()), false, false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn verified_acoustic_identity_survives_a_conflicting_provider_recording_map() {
    identified_single_track_case(Some("test-key".into()), true, true).await;
}

fn manifest() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../../test/fixtures/tauri/autotag-collections/manifest.json"
    ))
    .unwrap()
}

#[test]
fn investigation_corpus_covers_all_folders_and_preserves_healthy_subset_risk() {
    let manifest = manifest();
    let albums = manifest["albums"].as_array().unwrap();
    assert_eq!(albums.len(), 66);
    assert_eq!(
        albums
            .iter()
            .map(|album| album["tracks"].as_array().unwrap().len())
            .sum::<usize>(),
        453
    );
    assert_eq!(
        albums
            .iter()
            .filter(|album| album["tracks"].as_array().unwrap().len() == 1
                && album["observedStatus"] != "healthy")
            .count(),
        26
    );
    assert_eq!(
        albums
            .iter()
            .filter(|album| album["observedStatus"] == "healthy")
            .count(),
        6
    );
    assert_eq!(
        albums
            .iter()
            .filter(|album| album["observedStatus"] == "healthy"
                && album["tracks"].as_array().unwrap().len() == 1)
            .count(),
        4
    );
    assert!(!serde_json::to_string(&manifest)
        .unwrap()
        .contains("/Users/"));
}

fn file_hash(path: &Path) -> String {
    // Use the optimized system SHA256 implementation for the 8.4GB gate;
    // debug Rust hashing dominates this test without improving its assertion.
    let output = Command::new("shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success(), "file hash failed");
    let output = String::from_utf8(output.stdout).unwrap();
    let hash = output.split_whitespace().next().unwrap();
    assert!(hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
    hash.to_string()
}

fn audio_hash(path: &Path) -> String {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-map", "0:a:0", "-c:a", "copy", "-f", "hash", "-hash", "sha256", "-",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "audio hash failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn audio_hashes(files: &[String]) -> Vec<String> {
    // Bound decoder processes while keeping the large copied-media gate practical.
    std::thread::scope(|scope| {
        let workers: Vec<_> = files
            .chunks(files.len().div_ceil(4).max(1))
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|file| audio_hash(Path::new(file)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect()
    })
}

/// Explicitly selected, network-free safety gate. The supplied recording rows
/// echo local fixture text; they test omission and media safety, NOT recognition.
#[tokio::test]
#[ignore = "requires independent copies of all 66 folders in SOUNDROBE_COPIED_FIXTURE_ROOT; ffmpeg; no provider calls"]
async fn copied_66_folder_recording_patch_preserves_audio_unresolved_fields_and_idempotence() {
    let root = PathBuf::from(
        std::env::var("SOUNDROBE_COPIED_FIXTURE_ROOT").expect("copied fixture root required"),
    )
    .canonicalize()
    .unwrap();
    assert!(
        root.to_string_lossy()
            .starts_with("/private/tmp/soundrobe-autotag-copies-"),
        "refuse any original library path"
    );
    let queue = WriteQueue::default();
    let manifest = manifest();
    let mut total = 0;
    let mut verified_fields = 0;
    for album in manifest["albums"].as_array().unwrap() {
        let path = root.join(album["id"].as_str().unwrap());
        let files = collect_audio_files(&path);
        assert_eq!(files.len(), album["tracks"].as_array().unwrap().len());
        let mut before = Vec::new();
        let mut rows = Vec::new();
        let original_audio = audio_hashes(&files);
        for (file, audio) in files.iter().zip(original_audio) {
            let file = Path::new(file);
            assert!(!fs::symlink_metadata(file).unwrap().file_type().is_symlink());
            assert!(file.canonicalize().unwrap().starts_with(&root));
            let track = read_track_metadata(file).unwrap();
            rows.push(TrackCandidate {
                title: track.title.clone(),
                artist: track.artist.clone(),
                artists: track.artists.clone(),
                musicbrainz_track_id: Some(
                    track
                        .musicbrainz_track_id
                        .clone()
                        .unwrap_or_else(|| "00000000-0000-4000-8000-000000000001".into()),
                ),
                ..TrackCandidate::default()
            });
            before.push((track, audio));
        }
        verified_fields += apply_recording_tags(&path, &rows, &queue, None, &[])
            .await
            .unwrap()
            .0;
        let mut once = Vec::new();
        let after_audio = audio_hashes(&files);
        for ((file, (original, audio)), observed_audio) in
            files.iter().zip(&before).zip(after_audio)
        {
            let after = read_track_metadata(Path::new(file)).unwrap();
            assert_eq!(&observed_audio, audio);
            assert_eq!(after.album, original.album);
            assert_eq!(after.album_artist, original.album_artist);
            assert_eq!(after.album_artists, original.album_artists);
            assert_eq!(after.track_number, original.track_number);
            assert_eq!(after.track_total, original.track_total);
            assert_eq!(after.disc_number, original.disc_number);
            assert_eq!(after.disc_total, original.disc_total);
            assert_eq!(after.year, original.year);
            assert_eq!(after.musicbrainz_album_id, original.musicbrainz_album_id);
            assert_eq!(after.discogs_release_id, original.discogs_release_id);
            assert_eq!(after.title, original.title, "version text must survive");
            assert_eq!(
                after.artist, original.artist,
                "display credits must survive"
            );
            once.push(file_hash(Path::new(file)));
            total += 1;
        }
        apply_recording_tags(&path, &rows, &queue, None, &[])
            .await
            .unwrap();
        for (file, expected) in files.iter().zip(once) {
            assert_eq!(file_hash(Path::new(file)), expected);
        }
    }
    assert_eq!(total, 453);
    println!("copied safety coverage: 66 folders / {total} files, {verified_fields} fixture recording patches; complete album assignments 0; live identity coverage unmeasured");
}

#[cfg(unix)]
#[tokio::test]
async fn verified_collection_core_finishes_without_changing_edition_fields() {
    use super::tests::{
        corpus_wav, fake_fpcalc, read_http_request, temp_root, wav_audio_payload,
        write_http_response,
    };
    use std::{net::TcpListener, thread};
    let root = temp_root();
    let album = root.join("Personal Collection");
    fs::create_dir_all(&album).unwrap();
    let file = album.join("01 Song (Demo).wav");
    fs::copy(corpus_wav(), &file).unwrap();
    let queue = WriteQueue::default();
    let patch = serde_json::from_value(serde_json::json!({"title":"Song (Demo)","artist":"Lead feat. Guest","album":"My Collection","albumArtist":"Collector","trackNumber":7,"year":"1999","musicbrainzAlbumId":"existing-edition"})).unwrap();
    write_track_queued(&queue, file.clone(), patch)
        .await
        .unwrap();
    let audio = wav_audio_payload(&file);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let id = "11111111-1111-4111-8111-111111111111";
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        assert!(read_http_request(&mut stream).starts_with("POST /lookup "));
        write_http_response(
            &mut stream,
            "200 OK",
            &serde_json::json!({"status":"ok","results":[{"score":0.99,"recordings":[{"id":id}]}]})
                .to_string(),
        );
        let (mut stream, _) = listener.accept().unwrap();
        assert!(read_http_request(&mut stream).starts_with("GET /mb/recording/"));
        write_http_response(&mut stream, "200 OK", &serde_json::json!({"id":id,"title":"Verified Song (Demo)","length":10,"artist-credit":[{"name":"Lead","joinphrase":" feat. "},{"name":"Guest"}]}).to_string());
    });
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/discogs"),
    );
    let client =
        crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let fpcalc = root.join("fpcalc");
    fake_fpcalc(&fpcalc);
    let config = AutoTagConfig {
        acoustid_enabled: Some(true),
        acoustid_api_key: Some("test-key".into()),
        clear_tags_enabled: Some(true),
        clear_tags: Some(vec!["album".into()]),
        ..AutoTagConfig::default()
    };
    let mut checkpoints = 0;
    let result = resolve_and_apply_album_with_acoustid_override(
        &album,
        &config,
        AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &root.join("aliases"),
        },
        &AtomicBool::new(false),
        None,
        |_| {
            checkpoints += 1;
            Ok(())
        },
        Some((&client, &fpcalc)),
        None,
        |_, _| {},
        |_, _, _| {},
    )
    .await
    .unwrap();
    server.join().unwrap();
    assert_eq!(result.outcome, AutoTagOutcome::Applied,
        "every physical file has verified core tags even though its collection has no unique edition");
    assert_eq!(result.completion_basis, Some("verified_track_core"));
    let coverage = result
        .diagnostics
        .iter()
        .find(|row| row["stage"] == "coverage")
        .unwrap();
    assert_eq!(coverage["completeTrackCore"], true);
    assert_eq!(coverage["completeAlbum"], false);
    assert_eq!(coverage["providerVerifiedAlbumTracks"], 0);
    assert_eq!(coverage["providerVerifiedEditionTracks"], 0);
    assert_eq!(result.written, 1);
    assert_eq!(
        checkpoints, 1,
        "review intent must precede recording-only writes, including a complete core"
    );
    let after = read_track_metadata(&file).unwrap();
    assert_eq!(after.title.as_deref(), Some("Verified Song (Demo)"));
    assert_eq!(after.artist.as_deref(), Some("Lead feat. Guest"));
    assert_eq!(after.artists, ["Lead", "Guest"]);
    assert_eq!(after.album.as_deref(), Some("My Collection"));
    assert_eq!(after.album_artist.as_deref(), Some("Collector"));
    assert_eq!(after.year.as_deref(), Some("1999"));
    assert_eq!(after.track_number, Some(7));
    assert_eq!(
        after.musicbrainz_album_id.as_deref(),
        Some("existing-edition")
    );
    assert_eq!(after.musicbrainz_track_id.as_deref(), Some(id));
    assert_eq!(wav_audio_payload(&file), audio);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn acoustic_long_retry_after_returns_a_durable_deferral_without_spending_total_budget() {
    use super::tests::{corpus_wav, fake_fpcalc, temp_root};
    use std::time::Instant;
    let root = temp_root();
    let album = root.join("Unknown");
    fs::create_dir_all(&album).unwrap();
    fs::copy(corpus_wav(), album.join("01.wav")).unwrap();
    let (response_sent, response_time) = std::sync::mpsc::channel();
    let (base, stop, server) = review_fixture_server(move |request| {
        if request.starts_with("POST /lookup ") {
            return (
                "200 OK".into(),
                r#"{"status":"ok","results":[{"score":0.99,"recordings":[{"id":"11111111-1111-4111-8111-111111111111"}]}]}"#.into(),
            );
        }
        assert!(request.starts_with("GET /mb/recording/"));
        response_sent.send(Instant::now()).unwrap();
        (
            "503 Service Unavailable\r\nRetry-After: 300".into(),
            "{}".into(),
        )
    });
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/discogs"),
    );
    let client =
        crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
    let fpcalc = root.join("fpcalc");
    fake_fpcalc(&fpcalc);
    let request = build_lookup_request(&album).unwrap();
    let result = super::super::auto_tag_acoustid::resolve_with(
        &request,
        Some("test-key"),
        &providers,
        &AtomicBool::new(false),
        &client,
        &fpcalc,
    )
    .await;
    stop.store(true, Ordering::Release);
    let requests = tokio::task::spawn_blocking(move || server.join().unwrap())
        .await
        .unwrap();
    assert!(
        matches!(
            &result,
            super::super::auto_tag_acoustid::AcoustidResolution::Recordings {
                retryable: true,
                retry_after_seconds: Some(300),
                ..
            }
        ),
        "{result:?}"
    );
    assert_eq!(requests.len(), 2);
    assert!(
        response_time.try_recv().unwrap().elapsed() < Duration::from_secs(3),
        "long provider deadline must defer immediately"
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn coverage_v2_candidate_details_resolve_duration_but_not_unknown_or_true_ties() {
    for mode in [
        "duration",
        "unavailable",
        "genuine_tie",
        "near_threshold",
        "near_threshold_loser",
    ] {
        let root = super::tests::temp_root();
        let album = root.join("Collection");
        fs::create_dir_all(&album).unwrap();
        fs::copy(super::tests::corpus_wav(), album.join("Song (Live).wav")).unwrap();
        let mut request = build_lookup_request(&album).unwrap();
        request.tracks[0].length = Some(125.0);
        request.tracks[0].title = None;
        request.tracks[0].artist = None;
        request.tracks[0].artists.clear();
        request.tracks[0].musicbrainz_track_id = None;
        let a = "11111111-1111-4111-8111-111111111111";
        let b = "22222222-2222-4222-8222-222222222222";
        let (base, stop, server) = review_fixture_server(move |request| {
            if request.starts_with("POST /lookup ") {
                let results = if mode.starts_with("near_threshold") {
                    serde_json::json!([{"id":"acoustic-cluster","score":0.905,"recordings":[{"id":a}]},{"id":"competitor-cluster","score":0.895,"recordings":[{"id":b}]}])
                } else {
                    serde_json::json!([{"id":"acoustic-cluster","score":0.99,"recordings":[{"id":b},{"id":a}]}])
                };
                return (
                    "200 OK".into(),
                    serde_json::json!({"status":"ok","results":results}).to_string(),
                );
            }
            let second = request.contains(b);
            if second && mode == "unavailable" {
                return ("503 Unavailable".into(), "{}".into());
            }
            ("200 OK".into(), serde_json::json!({"id":if second {b} else {a},"title":"Song","disambiguation":"live, from Tour","length":if (second && mode == "duration") || (!second && mode == "near_threshold_loser") {300000} else {125000},"artist-credit":[{"name":"Singer"}]}).to_string())
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let client =
            crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
        let fpcalc = root.join("fpcalc");
        super::tests::fake_fpcalc(&fpcalc);
        fs::write(
            &fpcalc,
            "#!/bin/sh\nprintf '%s' '{\"duration\":125,\"fingerprint\":\"fixture-fingerprint\"}'\n",
        )
        .unwrap();
        let result = super::super::auto_tag_acoustid::resolve_with(
            &request,
            Some("fixture"),
            &providers,
            &AtomicBool::new(false),
            &client,
            &fpcalc,
        )
        .await;
        stop.store(true, Ordering::Release);
        let requests = server.join().unwrap();
        let super::super::auto_tag_acoustid::AcoustidResolution::Recordings {
            tracks,
            evidence,
            ..
        } = result
        else {
            panic!("recording-only outcome required");
        };
        if mode == "duration" {
            assert_eq!(tracks[0].musicbrainz_track_id.as_deref(), Some(a));
            assert_eq!(tracks[0].title.as_deref(), Some("Song (Live)"));
            assert_eq!(
                requests
                    .iter()
                    .filter(|r| r.contains(&format!("/recording/{a}")))
                    .count(),
                1,
                "authoritative details reused for patch construction"
            );
        } else {
            assert!(
                tracks[0].musicbrainz_track_id.is_none(),
                "unknown competitor or two genuine identities cannot be guessed"
            );
        }
        assert_eq!(evidence.track_matches[0].candidates.len(), 2);
        assert_eq!(
            evidence.track_matches[0].candidates[0]["resultIds"][0],
            "acoustic-cluster"
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn coverage_v2_editions_resume_eight_uncached_details_per_pass() {
    let root = super::tests::temp_root();
    let album = root.join("Lead/Album");
    fs::create_dir_all(&album).unwrap();
    fs::copy(super::tests::corpus_wav(), album.join("Song.wav")).unwrap();
    let mut request = build_lookup_request(&album).unwrap();
    request.artist_hint = None;
    request.album_hint = Some("Album".into());
    let recording = "11111111-1111-4111-8111-111111111111";
    let release_ids: Vec<_> = (0..20)
        .map(|i| format!("aaaaaaaa-aaaa-4aaa-8aaa-{i:012x}"))
        .collect();
    let (base, stop, server) = review_fixture_server(move |request| {
        let body = if request.starts_with("POST /lookup ") {
            serde_json::json!({"status":"ok","results":[{"score":0.99,"recordings":[{"id":recording,"releases":release_ids.iter().map(|id|serde_json::json!({"id":id})).collect::<Vec<_>>()}]}]}).to_string()
        } else if request.contains("/release/") {
            let id = request
                .split("/release/")
                .nth(1)
                .unwrap()
                .split('?')
                .next()
                .unwrap();
            let mut release: serde_json::Value =
                serde_json::from_str(&review_fixture_release(recording)).unwrap();
            release["id"] = id.into();
            release.to_string()
        } else {
            serde_json::json!({"id":recording,"title":"Song","length":2000,"artist-credit":[{"name":"Lead"}]}).to_string()
        };
        ("200 OK".into(), body)
    });
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/discogs"),
    );
    let client =
        crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
    let fpcalc = root.join("fpcalc");
    super::tests::fake_fpcalc(&fpcalc);
    let cache_dir = root.join("cache");
    let cache = CacheState::new_in(cache_dir.clone());
    assert!(cache.initialize(None));
    for (pass, remaining) in [12, 4, 0].into_iter().enumerate() {
        let reopened = CacheState::new_in(cache_dir.clone());
        assert!(reopened.initialize(None));
        let result = super::super::auto_tag_acoustid::resolve_with_cache(
            &request,
            Some("fixture"),
            &providers,
            &AtomicBool::new(false),
            &client,
            &fpcalc,
            Some(&reopened),
        )
        .await;
        let super::super::auto_tag_acoustid::AcoustidResolution::Recordings {
            evidence,
            reason_code,
            shared_album,
            ..
        } = result
        else {
            panic!("twenty indistinguishable editions cannot select one pressing");
        };
        assert_eq!(evidence.pending_candidates.len(), remaining);
        if pass < 2 {
            assert_eq!(reason_code, "discovery_budget_limited");
            assert!(
                shared_album.is_none(),
                "unexamined editions block consensus"
            );
        } else {
            assert!(shared_album.is_some());
        }
    }
    stop.store(true, Ordering::Release);
    let requests = server.join().unwrap();
    assert_eq!(
        requests.iter().filter(|r| r.contains("/release/")).count(),
        20,
        "cached details survive reopen; no repeated network work"
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn coverage_v2_verified_redirect_aliases_resume_but_body_mismatches_never_do() {
    for redirected in [true, false] {
        let root = super::tests::temp_root();
        let album = root.join("Collection");
        fs::create_dir_all(&album).unwrap();
        fs::copy(super::tests::corpus_wav(), album.join("Song.wav")).unwrap();
        let mut request = build_lookup_request(&album).unwrap();
        let a = "11111111-1111-4111-8111-111111111111";
        let b = "22222222-2222-4222-8222-222222222222";
        let canonical = "33333333-3333-4333-8333-333333333333";
        request.tracks[0].musicbrainz_track_id = Some(a.into());
        request.tracks[0].artist = None;
        request.tracks[0].artists.clear();
        let (base, stop, server) = review_fixture_server(move |request| {
            if request.starts_with("POST /lookup ") {
                return ("200 OK".into(),serde_json::json!({"status":"ok","results":[{"score":0.99,"recordings":[{"id":a},{"id":b}]}]}).to_string());
            }
            if redirected && !request.contains(canonical) {
                return (
                    format!("302 Found\r\nLocation: /mb/recording/{canonical}"),
                    "".into(),
                );
            }
            ("200 OK".into(),serde_json::json!({"id":canonical,"title":"Song","length":1000,"artist-credit":[{"name":"Singer"}]}).to_string())
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let client =
            crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
        let fpcalc = root.join("fpcalc");
        super::tests::fake_fpcalc(&fpcalc);
        let cache_dir = root.join("cache");
        let mut results = Vec::new();
        for _ in 0..3 {
            let cache = CacheState::new_in(cache_dir.clone());
            assert!(cache.initialize(None));
            results.push(
                super::super::auto_tag_acoustid::resolve_with_cache(
                    &request,
                    Some("fixture"),
                    &providers,
                    &AtomicBool::new(false),
                    &client,
                    &fpcalc,
                    Some(&cache),
                )
                .await,
            );
        }
        request.tracks[0].title = Some("Song (Other Remix)".into());
        let cache = CacheState::new_in(cache_dir.clone());
        assert!(cache.initialize(None));
        let changed = super::super::auto_tag_acoustid::resolve_with_cache(
            &request,
            Some("fixture"),
            &providers,
            &AtomicBool::new(false),
            &client,
            &fpcalc,
            Some(&cache),
        )
        .await;
        stop.store(true, Ordering::Release);
        let requests = server.join().unwrap();
        let super::super::auto_tag_acoustid::AcoustidResolution::Recordings {
            tracks: changed_tracks,
            ..
        } = changed
        else {
            panic!("changed local version requires review");
        };
        assert!(
            changed_tracks[0].musicbrainz_track_id.is_none(),
            "cached provider data must be reevaluated against changed local evidence"
        );
        for result in results {
            let super::super::auto_tag_acoustid::AcoustidResolution::Recordings { tracks, .. } =
                result
            else {
                panic!("recordings expected");
            };
            assert_eq!(
                tracks[0].musicbrainz_track_id.as_deref(),
                redirected.then_some(canonical),
                "only verified redirect aliases may supersede an existing ID"
            );
        }
        if redirected {
            assert_eq!(requests.iter().filter(|r|r.starts_with(&format!("GET /mb/recording/{a}")) ||r.starts_with(&format!("GET /mb/recording/{b}"))).count(),2,"validated public details survive cache reopen and do not consume the next pass's budget");
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn coverage_v2_aliases_cannot_bypass_full_audio_conflicts_across_files() {
    let root = super::tests::temp_root();
    let album = root.join("Collection");
    fs::create_dir_all(&album).unwrap();
    for name in ["1.wav", "2.wav", "3.wav", "4.wav"] {
        fs::copy(super::tests::corpus_wav(), album.join(name)).unwrap();
    }
    let mut request = build_lookup_request(&album).unwrap();
    for track in &mut request.tracks {
        track.length = Some(240.0);
        track.artist = None;
        track.artists.clear();
        track.musicbrainz_track_id = None;
    }
    let a = "11111111-1111-4111-8111-111111111111";
    let b = "22222222-2222-4222-8222-222222222222";
    let canonical = "33333333-3333-4333-8333-333333333333";
    let other = "44444444-4444-4444-8444-444444444444";
    let mut lookup = 0;
    let (base, stop, server) = review_fixture_server(move |request| {
        if request.starts_with("POST /lookup ") {
            let id = [a, b, other, other][lookup];
            lookup += 1;
            return ("200 OK".into(),serde_json::json!({"status":"ok","results":[{"score":0.99,"recordings":[{"id":id}]}]}).to_string());
        }
        if request.starts_with(&format!("GET /mb/recording/{a}"))
            || request.starts_with(&format!("GET /mb/recording/{b}"))
        {
            return (
                format!("302 Found\r\nLocation: /mb/recording/{canonical}"),
                "".into(),
            );
        }
        let id = if request.starts_with(&format!("GET /mb/recording/{canonical}")) {
            canonical
        } else {
            other
        };
        ("200 OK".into(),serde_json::json!({"id":id,"title":"Song","length":240000,"artist-credit":[{"name":"Singer"}]}).to_string())
    });
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/discogs"),
    );
    let client =
        crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
    let fpcalc = root.join("fpcalc");
    super::tests::fake_fpcalc(&fpcalc);
    let a_frames: Vec<_> = (0..300u32).map(|i| i.wrapping_mul(2654435761)).collect();
    let b_frames: Vec<_> = a_frames.iter().map(|v| !v).collect();
    let other_frames: Vec<_> = a_frames.iter().map(|v| v.rotate_left(13)).collect();
    fs::write(&fpcalc,format!("#!/bin/sh\nif [ \"$2\" = '-raw' ]; then\nfor audio do :; done\ncase \"$audio\" in\n*1.wav) printf '%s' '{{\"fingerprint\":{}}}';;\n*2.wav) printf '%s' '{{\"fingerprint\":{}}}';;\n*) printf '%s' '{{\"fingerprint\":{}}}';;\nesac\nelse printf '%s' '{{\"duration\":240,\"fingerprint\":\"same-prefix\"}}'; fi\n",serde_json::to_string(&a_frames).unwrap(),serde_json::to_string(&b_frames).unwrap(),serde_json::to_string(&other_frames).unwrap())).unwrap();
    let result = super::super::auto_tag_acoustid::resolve_with(
        &request,
        Some("fixture"),
        &providers,
        &AtomicBool::new(false),
        &client,
        &fpcalc,
    )
    .await;
    stop.store(true, Ordering::Release);
    server.join().unwrap();
    let super::super::auto_tag_acoustid::AcoustidResolution::Recordings {
        tracks, evidence, ..
    } = result
    else {
        panic!("recordings expected");
    };
    assert!(
        tracks[..2]
            .iter()
            .all(|track| track.musicbrainz_track_id.is_none()),
        "canonical aliases with conflicting full audio cannot receive an identity"
    );
    assert!(
        tracks[2..]
            .iter()
            .all(|track| track.musicbrainz_track_id.as_deref() == Some(other)),
        "an unrelated compatible duplicate group still receives its verified identity"
    );
    assert_eq!(
        evidence.track_matches[0].reason.as_deref(),
        Some("recording_audio_conflict")
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn recording_only_consensus_preserves_grouping_without_claiming_an_edition() {
    let root = super::tests::temp_root();
    let album = root.join("Collection");
    fs::create_dir_all(&album).unwrap();
    let file = album.join("Song.wav");
    fs::copy(super::tests::corpus_wav(), &file).unwrap();
    let request = build_lookup_request(&album).unwrap();
    let mut track = request.tracks[0].clone();
    track.source = Some(RecordingSource::capture(&file).unwrap());
    track.title = Some("Song".into());
    track.artist = Some("Singer".into());
    track.artists = vec!["Singer".into()];
    let shared = AlbumCandidate {
        album: Some("Consensus album".into()),
        album_artist: Some("Singer".into()),
        album_artists: vec!["Singer".into()],
        source: LookupSource::Musicbrainz,
        ..AlbumCandidate::default()
    };
    let evidence = super::super::auto_tag_acoustid::AcoustidEvidence {
        release_id: String::new(),
        decision_rule_version: 2,
        validation_complete: true,
        track_matches: vec![],
        candidate_count: 2,
        checked_candidates: 2,
        rejections: vec![],
        pending_candidates: vec![],
    };
    let resolution = super::super::auto_tag_acoustid::AcoustidResolution::Recordings {
        tracks: vec![track],
        shared_album: Some(Box::new(shared)),
        evidence,
        reason_code: "ambiguous_edition".into(),
        retryable: false,
        retry_after_seconds: None,
    };
    let result = apply_recording_resolution(
        &album,
        &request,
        resolution,
        &AutoTagConfig::default(),
        &WriteQueue::default(),
        &mut |_| Ok(()),
    )
    .await
    .unwrap();
    assert_eq!(
        read_track_metadata(&file).unwrap().album.as_deref(),
        None,
        "recording-only facts do not authorize replacing the existing grouping"
    );
    let coverage = result
        .diagnostics
        .iter()
        .find(|row| row["stage"] == "coverage")
        .unwrap();
    assert_eq!(
        coverage["providerVerifiedAlbumTracks"], 0,
        "retained shared catalog facts are not verified on-disk grouping"
    );
    assert_eq!(
        coverage["providerVerifiedEditionTracks"], 0,
        "consensus never invents a pressing identity"
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn coverage_v2_live_disambiguation_supports_a_complete_album_but_studio_does_not() {
    for (live, alias) in [(true, false), (true, true), (false, false)] {
        let root = super::tests::temp_root();
        let album = root.join("Lead/Album");
        fs::create_dir_all(&album).unwrap();
        fs::copy(super::tests::corpus_wav(), album.join("Song (Live).wav")).unwrap();
        let mut request = build_lookup_request(&album).unwrap();
        request.artist_hint = Some("Lead".into());
        request.album_hint = Some("Album".into());
        let id = "11111111-1111-4111-8111-111111111111";
        let canonical = if alias {
            "22222222-2222-4222-8222-222222222222"
        } else {
            id
        };
        if alias {
            request.tracks[0].musicbrainz_track_id = Some(id.into());
        }
        let (base, stop, server) = review_fixture_server(move |request| {
            if alias && request.starts_with(&format!("GET /mb/recording/{id}")) {
                return (
                    format!("302 Found\r\nLocation: /mb/recording/{canonical}"),
                    "".into(),
                );
            }
            let body = if request.starts_with("POST /lookup ") {
                serde_json::json!({"status":"ok","results":[{"score":0.99,"recordings":[{"id":id,"releases":[{"id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"}]}]}]}).to_string()
            } else if request.starts_with("GET /mb/recording/") {
                serde_json::json!({"id":canonical,"title":"Song","disambiguation":if live {"live, from Tour"}else{"studio recording"},"length":2000,"artist-credit":[{"name":"Lead"}]}).to_string()
            } else {
                review_fixture_release(canonical)
            };
            ("200 OK".into(), body)
        });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );
        let client =
            crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
        let fpcalc = root.join("fpcalc");
        super::tests::fake_fpcalc(&fpcalc);
        let result = super::super::auto_tag_acoustid::resolve_with(
            &request,
            Some("fixture"),
            &providers,
            &AtomicBool::new(false),
            &client,
            &fpcalc,
        )
        .await;
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        if live {
            let super::super::auto_tag_acoustid::AcoustidResolution::Candidate {
                candidate, ..
            } = result
            else {
                panic!("verified live context supports the complete release mapping");
            };
            assert_eq!(
                candidate.accepted_match.unwrap().tracks[0].title.as_deref(),
                Some("Song (Live)")
            );
        } else {
            let super::super::auto_tag_acoustid::AcoustidResolution::Recordings { tracks, .. } =
                result
            else {
                panic!("studio conflicts require review");
            };
            assert!(tracks[0].musicbrainz_track_id.is_none());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
