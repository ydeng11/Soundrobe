use super::*;

fn album_fixture() -> (LookupRequest, AlbumCandidate) {
    let request: LookupRequest = serde_json::from_str(include_str!(
        "../../../test/fixtures/tauri/discogs-editions/local.json"
    ))
    .unwrap();
    let release: serde_json::Value = serde_json::from_str(include_str!(
        "../../../test/fixtures/tauri/discogs-editions/release-16211782.json"
    ))
    .unwrap();
    let mut tracks = request.tracks.clone();
    tracks.sort_by_key(|track| track.track_number);
    for (track, remote) in tracks.iter_mut().zip(
        release["tracklist"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["type_"] == "track"),
    ) {
        track.title = remote["title"].as_str().map(str::to_string);
        track.filename = None;
        let (minutes, seconds) = remote["duration"]
            .as_str()
            .unwrap()
            .split_once(':')
            .unwrap();
        track.length =
            Some(minutes.parse::<f64>().unwrap() * 60.0 + seconds.parse::<f64>().unwrap());
        track.track_total = Some(18);
    }
    let candidate = AlbumCandidate {
        source: LookupSource::Discogs,
        artist: Some("Ariana Grande".into()),
        album_artist: Some("Ariana Grande".into()),
        album: Some("My Everything".into()),
        year: Some("2020".into()),
        discogs_release_id: Some("16211782".into()),
        tracks,
        ..Default::default()
    };
    (request, candidate)
}

#[test]
fn discogs_edition_accepts_complete_reissue_with_one_small_timing_error() {
    let (request, candidate) = album_fixture();
    assert!(provider_candidate_credibility(&request, &candidate).is_ok());
    let selected = select_credible_provider_candidate(&request, vec![candidate]).unwrap();
    let protected = protect_candidate_tracks(&request, &selected);
    for (local, written) in request.tracks.iter().zip(&protected.tracks) {
        assert_eq!(written.track_number, local.track_number);
        assert_eq!(written.track_total, Some(18));
    }
}

#[test]
fn discogs_edition_rejects_weak_or_conflicting_album_evidence() {
    let (request, candidate) = album_fixture();
    for case in [
        "two_durations",
        "large_duration",
        "missing_duration",
        "order",
        "duplicate",
        "missing_track",
        "remix",
        "version",
        "live",
        "remaster",
    ] {
        let mut changed = candidate.clone();
        match case {
            "two_durations" => changed.tracks[0].length = Some(89.0),
            "large_duration" => changed.tracks[16].length = Some(230.0),
            "missing_duration" => changed.tracks[0].length = None,
            "order" => changed.tracks[0].track_number = Some(2),
            "duplicate" => changed.tracks[1].title = changed.tracks[0].title.clone(),
            "missing_track" => {
                changed.tracks.pop();
            }
            "remix" => changed.tracks[17].title = Some("Baby I (Remix)".into()),
            "version" => changed.tracks[17].title = Some("Baby I (Radio Version)".into()),
            "live" => changed.tracks[17].title = Some("Baby I (Live)".into()),
            "remaster" => changed.tracks[17].title = Some("Baby I (2020 Remaster)".into()),
            _ => unreachable!(),
        }
        assert!(
            provider_candidate_credibility(&request, &changed).is_err(),
            "{case}"
        );
    }
}

#[test]
fn discogs_edition_prefers_matching_year() {
    let (request, reissue) = album_fixture();
    let mut original = reissue.clone();
    original.year = Some("2014".into());
    original.discogs_release_id = Some("7138564".into());
    let selected = select_credible_provider_candidate(&request, vec![reissue, original]).unwrap();
    assert_eq!(selected.year.as_deref(), Some("2014"));
}

#[test]
fn discogs_edition_keeps_identity_constraints_and_never_trusts_cached_mapping() {
    let (request, candidate) = album_fixture();
    for field in ["artist", "album", "country", "disc"] {
        let mut changed = candidate.clone();
        let mut request = request.clone();
        match field {
            "artist" => changed.album_artist = Some("Wrong Artist".into()),
            "album" => changed.album = Some("My Everything / Another Album".into()),
            "country" => {
                request.country_hint = Some("US".into());
                changed.country = Some("Japan".into());
            }
            "disc" => request.selected_disc_number = Some(2),
            _ => unreachable!(),
        }
        if field == "disc" {
            for track in &mut changed.tracks {
                track.disc_number = Some(1);
            }
        }
        assert!(
            provider_candidate_credibility(&request, &changed).is_err(),
            "{field}"
        );
    }
    let selected = select_credible_provider_candidate(&request, vec![candidate]).unwrap();
    assert!(selected.accepted_match.is_some());
    let cached: AlbumCandidate =
        serde_json::from_value(serde_json::to_value(selected).unwrap()).unwrap();
    assert!(cached.accepted_match.is_none());
}

#[test]
fn discogs_edition_preserves_collaborators_missing_from_provider() {
    let (request, mut candidate) = album_fixture();
    for track in &mut candidate.tracks {
        track.artist = Some("Ariana Grande".into());
        track.artists = vec!["Ariana Grande".into()];
    }
    let selected = select_credible_provider_candidate(&request, vec![candidate]).unwrap();
    let mapped = protect_candidate_tracks(&request, &selected);
    for (local, mapped) in request.tracks.iter().zip(mapped.tracks) {
        assert_eq!(
            split_collaborative_artists(&local.artist, &local.artists),
            mapped.artists
        );
    }
}

#[tokio::test]
async fn discogs_edition_discovery_expands_versions_and_reuses_cache() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut paths = Vec::new();
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0; 4096];
            let size = stream.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..size]);
            let path = request.split_whitespace().nth(1).unwrap().to_string();
            let body = if path.starts_with("/database/search?") {
                assert!(path.contains("type=master"));
                assert!(!path.contains("year="));
                serde_json::json!({"pagination":{"items":1},"results":[{"id":723794,"type":"master","title":"Ariana Grande (2) - My Everything"}]})
            } else if path.contains("/versions?") {
                let second = path.contains("page=2");
                serde_json::json!({"pagination":{"pages":2},"versions":[{"id":if second {16211782} else {1},"title":"My Everything","country":"Japan","released":if second {"2020"} else {"2014"}}]})
            } else {
                assert_eq!(path, "/releases/16211782");
                serde_json::from_str(include_str!(
                    "../../../test/fixtures/tauri/discogs-editions/release-16211782.json"
                ))
                .unwrap()
            };
            let body = body.to_string();
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            paths.push(path);
        }
        paths
    });
    let root = std::env::temp_dir().join(format!(
        "soundrobe-edition-discovery-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let cache = CacheState::new(root.clone());
    assert!(cache.initialize(Some(root.join("cache.db").to_str().unwrap())));
    let (request, mut unsuitable) = album_fixture();
    unsuitable.discogs_release_id = Some("1".into());
    unsuitable.tracks.pop();
    let client = DiscogsClient::at(reqwest::Client::new(), None, &base);
    let cancelled = AtomicBool::new(false);
    for _ in 0..2 {
        let mut discovery = editions::DiscogsDiscovery::new(&client, &cache, &cancelled);
        discovery.remember(&unsuitable);
        let found = discovery.expand(&request).await.unwrap();
        assert_eq!(
            found.last().unwrap().discogs_release_id.as_deref(),
            Some("16211782")
        );
        assert!(provider_candidate_credibility(&request, found.last().unwrap()).is_ok());
    }
    assert_eq!(server.join().unwrap().len(), 4);
    std::fs::remove_dir_all(root).unwrap();
}

/// Explicit native integration gate: all mutations are confined to fresh copies.
#[tokio::test]
#[ignore = "requires the original 18-track album and live providers"]
async fn live_discogs_edition_smoke() {
    let source = PathBuf::from(std::env::var("SOUNDROBE_EDITION_SOURCE").expect("source required"));
    run_live_edition_smoke(source, "Ariana Grande", 18).await;
}

pub(super) async fn run_live_edition_smoke(source: PathBuf, artist: &str, track_count: usize) {
    use crate::state::config::{load_from, ProcessEnv};
    use std::fs;
    let root = PathBuf::from("/private/tmp")
        .join(format!("soundrobe-edition-smoke-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    println!("Smoke temp root: {}", root.display());
    let hash_files = |folder: &Path, audio_only: bool| {
        collect_audio_files(folder)
            .into_iter()
            .map(|path| {
                let bytes = fs::read(&path).unwrap();
                let mut offset = 0;
                if audio_only {
                    assert_eq!(&bytes[..4], b"fLaC");
                    offset = 4;
                    loop {
                        let last = bytes[offset] & 0x80 != 0;
                        let size = ((bytes[offset + 1] as usize) << 16)
                            | ((bytes[offset + 2] as usize) << 8)
                            | bytes[offset + 3] as usize;
                        offset += 4 + size;
                        if last {
                            break;
                        }
                    }
                }
                (
                    Path::new(&path)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    format!("{:x}", Sha256::digest(&bytes[offset..])),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let original_hashes = hash_files(&source, false);
    let audio_hashes = hash_files(&source, true);
    assert_eq!(original_hashes.len(), track_count);
    fs::write(
        root.join("source-hashes.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "files": original_hashes, "audioPayloads": audio_hashes,
        }))
        .unwrap(),
    )
    .unwrap();
    let config_text =
        fs::read_to_string(dirs::home_dir().unwrap().join(".soundrobe/config.yaml")).unwrap();
    let mut config = load_from(&config_text, &ProcessEnv);
    // This gate must demonstrate provider authority, without AI assistance.
    config.llm_api_key = None;
    config.remote_lookup_enabled = Some(true);
    config.discogs_enabled = Some(true);
    config.lyrics_download_enabled = Some(false);
    let cache = CacheState::new(root.clone());
    assert!(cache.initialize(Some(root.join("cache.db").to_str().unwrap())));
    let baseline = std::env::var_os("SOUNDROBE_EDITION_BASELINE").is_some();
    let mut selected = None;
    for phase in if baseline {
        vec!["baseline"]
    } else {
        vec!["cold", "warm"]
    } {
        let album = root
            .join(phase)
            .join(artist)
            .join(source.file_name().unwrap());
        fs::create_dir_all(&album).unwrap();
        for path in collect_audio_files(&source) {
            fs::copy(&path, album.join(Path::new(&path).file_name().unwrap())).unwrap();
        }
        assert_eq!(hash_files(&album, false), original_hashes);
        let before = build_lookup_request(&album).unwrap();
        assert!(before.discogs_release_id.is_none());
        assert!(before.musicbrainz_album_id.is_none());
        let cancelled = Arc::new(AtomicBool::new(false));
        let result = resolve_and_apply_album_with_retry_context(
            &album,
            &config,
            AutoTagServices {
                providers: &ProviderState::new(),
                cache: &cache,
                queue: &WriteQueue::default(),
                alias_file: &root.join("aliases.json"),
            },
            &cancelled,
            Some(AutoTagRetryContexts::new(Arc::clone(&cancelled))),
            |_, message| println!("{phase}: {message}"),
            |kind, message, data| println!("{kind}: {message} {}", data.unwrap_or_default()),
        )
        .await
        .unwrap();
        fs::write(
            root.join(format!("{phase}.json")),
            serde_json::to_vec_pretty(&result).unwrap(),
        )
        .unwrap();
        println!("SMOKE_RESULT {}", serde_json::to_string(&result).unwrap());
        assert_eq!(
            hash_files(&source, false),
            original_hashes,
            "originals changed"
        );
        assert_eq!(
            hash_files(&album, true),
            audio_hashes,
            "audio payload changed"
        );
        if baseline {
            assert_eq!(result.outcome, AutoTagOutcome::NeedsReview);
        } else {
            assert_eq!(result.outcome, AutoTagOutcome::Applied);
            assert_eq!(result.written, track_count);
            let candidate = result.candidate.unwrap();
            assert_ne!(candidate.source, LookupSource::Llm);
            assert_eq!(candidate.tracks.len(), track_count);
            assert!(provider_candidate_credibility(&before, &candidate).is_ok());
            let after = build_lookup_request(&album).unwrap();
            assert!(after.discogs_release_id.is_some() || after.musicbrainz_album_id.is_some());
            let identity = (
                candidate.discogs_release_id.clone(),
                candidate.musicbrainz_album_id.clone(),
                candidate.year.clone(),
            );
            if let Some(expected) = &selected {
                assert_eq!(&identity, expected);
            }
            selected = Some(identity);
            for (old, new) in before.tracks.iter().zip(&after.tracks) {
                assert_eq!(new.track_total, Some(track_count as u32));
                assert!(new.title.as_ref().is_some_and(|title| !title.is_empty()));
                let old_artists = split_collaborative_artists(&old.artist, &old.artists);
                let new_artists = split_collaborative_artists(&new.artist, &new.artists);
                assert!(
                    new_artists.len() >= old_artists.len(),
                    "lost collaborators: {:?}",
                    old.title
                );
            }
            // Read persisted numbering directly: build_lookup_request deliberately
            // prefers filename numbers, which could conceal a wrong bonus mapping.
            for (file, mapped) in collect_audio_files(&album).iter().zip(&candidate.tracks) {
                let read = crate::commands::tracks::read_track_metadata(Path::new(&file)).unwrap();
                assert_eq!(read.year, candidate.year);
                assert_eq!(read.title, mapped.title);
                assert_eq!(read.track_number, mapped.track_number);
                assert_eq!(read.discogs_release_id, candidate.discogs_release_id);
                assert_eq!(read.musicbrainz_album_id, candidate.musicbrainz_album_id);
            }
        }
    }
    println!(
        "Smoke temp root: {} (removed after verification)",
        root.display()
    );
    fs::remove_dir_all(&root).expect("remove successful smoke temp root");
}

/// Jewel, "This Way", the 2001 Japanese release (MusicBrainz 2a87fe6c), and
/// a rip of it whose tags carry the edition in the album name and "Bonus
/// Track" notes in the titles.
fn timed_fixture() -> (LookupRequest, AlbumCandidate) {
    let rows = [
        ("Standing Still", "Standing Still", 270.893),
        ("Jesus Loves You", "Jesus Loves You", 200.866),
        ("Everybody Needs Someone Sometime", "Everybody Needs Someone Sometime", 248.906),
        ("Break Me", "Break Me", 244.2),
        ("Do You Want To Play?", "Do You Want to Play?", 175.96),
        ("Till We Run Out of Road", "Till We Run Out of Road", 286.0),
        ("Serve The Ego", "Serve the Ego", 298.24),
        ("This Way", "This Way", 256.959),
        ("Cleveland", "Cleveland", 250.066),
        ("I Won't Walk Away", "I Won’t Walk Away", 286.706),
        ("Love Me, Just Leave Me Alone", "Love Me, Just Leave Me Alone", 227.76),
        ("The New Wild West", "The New Wild West", 306.266),
        ("Grey Matter (Live)", "Grey Matter (live)", 280.866),
        ("Sometimes It Be That Way (Live) (Bonus Track)", "Sometimes It Be That Way (live)", 253.773),
        ("A Long Slow Slide (Live) (Bonus Track For Japan)", "A Long Slow Slide", 231.266),
    ];
    let track = |index: usize, title: &str, length: f64| TrackCandidate {
        title: Some(title.into()),
        artist: Some("Jewel".into()),
        artists: vec!["Jewel".into()],
        track_number: Some(index as u32 + 1),
        track_total: Some(15),
        disc_number: Some(1),
        length: Some(length),
        ..Default::default()
    };
    let request = LookupRequest {
        artist_hint: Some("Jewel".into()),
        album_hint: Some("This Way".into()),
        tagged_album_hint: Some("This Way (Japan)".into()),
        year_hint: Some("2001".into()),
        country_hint: Some("JP".into()),
        tracks: rows.iter().enumerate().map(|(i, row)| TrackCandidate {
            // The real file name of track 13 has a note its title tag lacks.
            filename: Some(format!("{:02} - {}{}", i + 1, row.0, if i == 12 { " (Bonus Track)" } else { "" })),
            ..track(i, row.0, row.2)
        }).collect(),
        ..Default::default()
    };
    // MusicBrainz lengths arrive in milliseconds.
    let mut tracks: Vec<_> = rows.iter().enumerate().map(|(i, row)| TrackCandidate {
        musicbrainz_track_id: Some(format!("recording-{i}")),
        ..track(i, row.1, row.2 * 1000.0)
    }).collect();
    tracks[14].length = Some(231_013.0);
    // This recording is timed from another release, so only the release's own
    // track length agrees with the file.
    tracks[13].release_length = tracks[13].length.replace(223_706.0);
    let candidate = AlbumCandidate {
        source: LookupSource::Musicbrainz,
        artist: Some("Jewel".into()),
        album_artist: Some("Jewel".into()),
        album: Some("This Way".into()),
        year: Some("2001".into()),
        country: Some("JP".into()),
        musicbrainz_album_id: Some("2a87fe6c-df2a-4c2a-9dc8-01dd653bb28f".into()),
        tracks,
        ..Default::default()
    };
    (request, candidate)
}

#[test]
fn timed_release_matches_when_every_length_agrees_despite_title_notes() {
    let (request, candidate) = timed_fixture();
    let selected = select_credible_provider_candidate(&request, vec![candidate])
        .expect("fifteen matching lengths identify the release");
    let written = protect_candidate_tracks(&request, &selected);
    assert_eq!(written.album.as_deref(), Some("This Way"));
    assert_eq!(written.tracks[13].title.as_deref(), Some("Sometimes It Be That Way (live)"));
    // The catalogue does not say this take is live; the file does.
    assert_eq!(
        written.tracks[14].title.as_deref(),
        Some("A Long Slow Slide (Live) (Bonus Track For Japan)")
    );
    assert_eq!(written.tracks[13].musicbrainz_track_id.as_deref(), Some("recording-13"));
    assert_eq!(written.tracks[14].musicbrainz_track_id, None, "the titles may name two recordings");
}

#[test]
fn timed_release_keeps_the_local_title_where_the_catalogue_disagrees() {
    // MusicBrainz really lists "Low Slow Slide" for Jewel's "Long Slow Slide",
    // so a timing match must not import provider spelling errors.
    let (request, mut candidate) = timed_fixture();
    candidate.tracks[3].title = Some("Brake Me".into());
    candidate.tracks[14].title = request.tracks[14].title.clone();
    let selected = select_credible_provider_candidate(&request, vec![candidate]).unwrap();
    assert_eq!(selected.accepted_match.unwrap().tracks[3].title.as_deref(), Some("Break Me"));
}

#[test]
fn timed_release_rejects_other_recordings_editions_and_weak_evidence() {
    for case in [
        "length", "missing_length", "order", "missing_track", "many_titles", "instrumental_tracks",
        "chinese_instrumental_tracks", "single_versions", "inst_tracks", "backing_tracks",
        "japanese_tracks", "kana_karaoke_tracks", "korean_instrumental_tracks", "instrumental_album",
        "inst_album", "other_namesake", "instrumental_files",
        "chinese_instrumental_album", "local_instrumental_album", "album", "artist", "year", "country",
        "release_id", "short_release",
    ] {
        let (mut request, mut candidate) = timed_fixture();
        match case {
            "length" => candidate.tracks[2].length = Some(250_906.0),
            "missing_length" => candidate.tracks[2].length = None,
            "order" => candidate.tracks.swap(0, 1),
            "missing_track" => {
                candidate.tracks.pop();
            }
            "many_titles" => {
                for track in &mut candidate.tracks[..4] {
                    track.title = Some("Something Else".into());
                }
            }
            // An instrumental disc has the original's lengths.
            "instrumental_tracks" => {
                for track in &mut candidate.tracks {
                    track.title = track.title.take().map(|title| format!("{title} (Instrumental)"));
                }
            }
            "chinese_instrumental_tracks" | "single_versions" | "inst_tracks" | "backing_tracks"
            | "japanese_tracks" | "kana_karaoke_tracks" | "korean_instrumental_tracks" => {
                let note = match case {
                    "chinese_instrumental_tracks" => "伴奏",
                    "single_versions" => "Single Version",
                    "inst_tracks" => "Inst.",
                    "backing_tracks" => "Backing Track",
                    "japanese_tracks" => "Japanese Ver.",
                    "kana_karaoke_tracks" => "カラオケ",
                    _ => "반주",
                };
                for track in &mut candidate.tracks {
                    track.title = track.title.take().map(|title| format!("{title} ({note})"));
                }
            }
            // Plain titles, but the files say what they are.
            "instrumental_files" => {
                for track in &mut request.tracks {
                    track.filename = track.filename.take().map(|name| format!("{name} (Instrumental)"));
                }
            }
            "inst_album" => candidate.album = Some("This Way (Inst.)".into()),
            // "Peter Gabriel (Melt)" is not "Peter Gabriel".
            "other_namesake" => candidate.album = Some("This Way (Melt)".into()),
            "chinese_instrumental_album" => candidate.album = Some("This Way (伴奏)".into()),
            "instrumental_album" => candidate.album = Some("This Way (Instrumentals)".into()),
            "local_instrumental_album" => {
                request.tagged_album_hint = Some("This Way (Instrumentals)".into())
            }
            "album" => candidate.album = Some("That Way".into()),
            "artist" => candidate.album_artist = Some("Someone Else".into()),
            "year" => candidate.year = Some("2013".into()),
            "country" => candidate.country = Some("AU".into()),
            "release_id" => request.musicbrainz_album_id = Some("another-release".into()),
            "short_release" => {
                request.tracks.truncate(3);
                candidate.tracks.truncate(3);
                // One odd title in three is too much to overlook.
                request.tracks[0].title = Some("Something Else".into());
                request.tracks[0].filename = None;
            }
            _ => unreachable!(),
        }
        assert!(
            provider_candidate_credibility(&request, &candidate).is_err(),
            "{case}"
        );
    }
}

#[test]
fn timed_release_accepts_an_album_version_word_only_when_the_tracks_carry_it() {
    let (mut request, mut candidate) = timed_fixture();
    request.tagged_album_hint = Some("This Way".into());
    candidate.album = Some("This Way (Live)".into());
    assert!(
        provider_candidate_credibility(&request, &candidate).is_err(),
        "three live bonus tracks do not make a live album"
    );
    for tracks in [&mut request.tracks, &mut candidate.tracks] {
        for track in &mut tracks[..12] {
            track.title = track.title.take().map(|title| format!("{title} (Live)"));
        }
    }
    assert!(provider_candidate_credibility(&request, &candidate).is_ok());
    candidate.album = Some("This Way (Karaoke)".into());
    assert!(provider_candidate_credibility(&request, &candidate).is_err());
}

#[test]
fn timed_release_ignores_notes_that_only_describe_the_edition_or_venue() {
    let (mut request, candidate) = timed_fixture();
    request.tracks[0].title = Some("Standing Still (The Forum, London 10th May 2004)".into());
    request.tracks[1].title = Some("Jesus Loves You (Japan Only Bonus Track)".into());
    for album in ["This Way (2005 Island 9870873)", "This Way [LP]", "This Way (Japan)"] {
        request.tagged_album_hint = Some(album.into());
        let (_, accepted) = provider_candidate_evaluation(&request, &candidate).expect(album);
        let ids = accepted.unwrap().tracks;
        assert_eq!(ids[0].musicbrainz_track_id.as_deref(), Some("recording-0"));
        assert_eq!(ids[1].musicbrainz_track_id.as_deref(), Some("recording-1"));
    }
}

#[test]
fn timed_release_keeps_the_local_artist_of_a_track_whose_title_differs() {
    let (mut request, mut candidate) = timed_fixture();
    request.tracks[14].artist = Some("Jewel".into());
    candidate.tracks[14].artist = Some("Jewel & Someone Else".into());
    candidate.tracks[14].artists = vec!["Jewel".into(), "Someone Else".into()];
    let (_, accepted) = provider_candidate_evaluation(&request, &candidate).unwrap();
    let track = &accepted.unwrap().tracks[14];
    assert_eq!(track.artist.as_deref(), Some("Jewel"));
    assert_eq!(track.artists, ["Jewel"]);
}

#[test]
fn releases_with_the_same_timings_are_rivals_unless_one_matches_by_name() {
    let (mut request, timed) = timed_fixture();
    request.year_hint = None;
    request.country_hint = None;
    let mut sibling = timed.clone();
    sibling.musicbrainz_album_id = Some("sibling".into());
    let ids = |found: Vec<AlbumCandidate>| {
        found.iter().map(|one| provider_stable_id(one).to_string()).collect::<Vec<_>>()
    };
    let both = [timed.clone(), sibling.clone()];
    assert_eq!(ids(rival_releases(&request, &both, LookupSource::Musicbrainz)).len(), 2);

    request.tracks[12].filename = None;
    let mut named = sibling;
    named.musicbrainz_album_id = Some("named".into());
    named.album = request.tagged_album_hint.clone();
    for (track, local) in named.tracks.iter_mut().zip(&request.tracks) {
        track.title = local.title.clone();
        track.length = track.release_length.or(track.length);
    }
    let found = rival_releases(&request, &[timed, named], LookupSource::Musicbrainz);
    assert_eq!(ids(found), ["named"]);
}

#[test]
fn timed_rejection_keeps_the_code_of_the_conflict_that_caused_it() {
    let (request, candidate) = timed_fixture();
    for (field, code) in [("album", "title_conflict"), ("artist", "artist_conflict"),
        ("year", "year_conflict"), ("country", "country_conflict")] {
        let mut changed = candidate.clone();
        let mut request = request.clone();
        request.tagged_album_hint = Some("This Way".into());
        match field {
            "album" => changed.album = Some("That Way".into()),
            "artist" => changed.album_artist = Some("Someone Else".into()),
            "year" => changed.year = Some("2013".into()),
            _ => changed.country = Some("AU".into()),
        }
        let reason = provider_candidate_credibility(&request, &changed).unwrap_err();
        assert_eq!(provider_rejection_code(&reason), code, "{reason}");
    }
}
