//! Recover invariant positions or a partial single by corroborating complete programs.
use super::interlude_program::{
    aligned_preview_match, programs, same_layout, Program, ProgramEvidence,
};
use super::*;
use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};
use crate::state::providers::{ProviderRetryMetrics, ReleaseGroupFailure, SingleMediumGroup};
use crate::infra::hash::Sha256;

const RELEASE_GROUP_CACHE_SECONDS: i64 = 24 * 60 * 60;

#[derive(Deserialize, serde::Serialize)]
struct CachedReleaseGroup {
    fetched_at: i64,
    key: Value,
    group: SingleMediumGroup,
}

impl CachedReleaseGroup {
    fn read(cache: &crate::state::sqlite::CacheState, hash: &str, key: &Value) -> Option<Self> {
        let saved: Self = serde_json::from_value(cache.lookup(hash)?).ok()?;
        let age = time::OffsetDateTime::now_utc().unix_timestamp().checked_sub(saved.fetched_at)?;
        if &saved.key != key || !(0..=RELEASE_GROUP_CACHE_SECONDS).contains(&age)
            || !(1..=25).contains(&saved.group.releases.len())
            || uuid::Uuid::parse_str(&saved.group.id).is_err()
        {
            return None;
        }
        Some(saved)
    }
}

async fn deluxe_group(
    client: &MusicBrainzClient,
    cache: &crate::state::sqlite::CacheState,
    key: Value,
    artist: &str,
    album: &str,
    cancelled: &AtomicBool,
) -> Result<(SingleMediumGroup, &'static str), String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    let hash = format!("{:x}", Sha256::digest(key.to_string()));
    let response = client.single_medium_release_group(artist, album).await;
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    match response {
        Ok(group) => {
            let saved = CachedReleaseGroup {
                fetched_at: time::OffsetDateTime::now_utc().unix_timestamp(),
                key,
                group,
            };
            if let Ok(value) = serde_json::to_value(&saved) {
                if let Err(error) = cache.set_lookup(&hash, &saved.key, &value, "musicbrainz-field-group") {
                    tracing::debug!(%error, "Could not cache complete MusicBrainz release group");
                }
            }
            Ok((saved.group, "live"))
        }
        Err(ReleaseGroupFailure::Unavailable { reason, group }) => {
            if let Some((group, saved)) = group.as_ref().zip(CachedReleaseGroup::read(cache, &hash, &key)) {
                if *group == saved.group.id {
                    return Ok((saved.group, "cache_after_unavailability"));
                }
                invalidate_group_cache(cache, &hash, &key);
            }
            Err(reason)
        }
        Err(ReleaseGroupFailure::Rejected(reason)) => {
            invalidate_group_cache(cache, &hash, &key);
            Err(reason)
        }
    }
}

fn invalidate_group_cache(cache: &crate::state::sqlite::CacheState, hash: &str, key: &Value) {
    if let Err(error) = cache.set_lookup(hash, key, &Value::Null, "musicbrainz-field-group") {
        tracing::debug!(%error, "Could not invalidate incomplete MusicBrainz release-group evidence");
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Deluxe,
    RadioSingle,
}

fn mode(local: &LocalTrack) -> Option<(Mode, String)> {
    let (base, annotation) = local.album.trim().strip_suffix(')')?.rsplit_once('(')?;
    let base = title_key(base);
    let annotation = annotation.to_ascii_lowercase();
    if base.is_empty()
        || local.musicbrainz_release_id.is_some()
        || local.discogs_release_id.is_some()
    {
        return None;
    }
    if matches!(
        annotation.as_str(),
        "deluxe" | "deluxe version" | "deluxe edition"
    ) && local.year.is_some()
        && local.fields.contains(&Field::DiscNumber)
    {
        return Some((Mode::Deluxe, base));
    }
    if (annotation == "mixes" || annotation.ends_with(" mixes"))
        && local
            .track
            .title
            .as_deref()
            .and_then(|title| title.trim().strip_suffix(')'))
            .and_then(|title| title.rsplit_once('('))
            .is_some_and(|(name, suffix)| {
                title_key(name) == base && suffix.eq_ignore_ascii_case("radio edit")
            })
        && local.fields.iter().any(|field| {
            matches!(
                field,
                Field::AlbumArtist | Field::DiscNumber | Field::TrackNumber
            )
        })
    {
        return Some((Mode::RadioSingle, base));
    }
    None
}

fn catalog_title(title: &str) -> String {
    let key = title_key(title);
    key.strip_suffix(" single").unwrap_or(&key).to_owned()
}

fn live_title(title: &str) -> Option<String> {
    let (base, version) = title.trim().strip_suffix(')')?.rsplit_once('(')?;
    let version = version.trim().to_ascii_lowercase();
    (version == "live" || version.starts_with("live from ")).then(|| title_key(base))
}

fn has_sidecar(album: &Path, artist: &str, title: &str) -> bool {
    std::fs::read_dir(album).ok().is_some_and(|entries| {
        entries.take(128).flatten().any(|entry| {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("lrc")
                || !entry.file_type().is_ok_and(|kind| kind.is_file())
                || !entry
                    .metadata()
                    .is_ok_and(|metadata| (1..=1024 * 1024).contains(&metadata.len()))
            {
                return false;
            }
            let named = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.split_once('-'))
                .is_some_and(|(credit, song)| {
                    exact_artist_identity(credit.trim(), artist) && title_key(song) == title
                });
            named
                && std::fs::read(&path)
                    .ok()
                    .and_then(|data| crate::commands::lyrics::decode_lyrics_bytes(&data).ok())
                    .is_some_and(|text| {
                        let header = |prefix| {
                            text.lines().find_map(|line| {
                                line.trim().strip_prefix(prefix)?.strip_suffix(']')
                            })
                        };
                        header("[ar:").is_some_and(|name| exact_artist_identity(name, artist))
                            && header("[ti:").is_some_and(|name| title_key(name) == title)
                    })
        })
    })
}

fn recording_for_apple(local: &LocalTrack, track: &AppleTrack) -> bool {
    matched_recording(
        local,
        &TrackCandidate {
            title: Some(track.track_name.clone()),
            artist: Some(track.artist_name.clone()),
            length: Some(track.track_time_millis),
            ..Default::default()
        },
        true,
    ) == RecordingMatch::Exact
}

fn release_artist(release: &AlbumCandidate) -> Option<&str> {
    release
        .album_artist
        .as_deref()
        .or(release.artist.as_deref())
}

fn native_competes(local: &LocalTrack, release: &AlbumCandidate, track: &TrackCandidate) -> bool {
    !is_video_medium(track.media_type.as_deref())
        && matched_recording(local, track, release.source == LookupSource::Musicbrainz)
            != RecordingMatch::None
}

fn corroborating<'a>(
    folder: &Path,
    local: &LocalTrack,
    mode: Mode,
    program: &Program<'_>,
    apple: &AppleTrack,
    native: &[&'a AlbumCandidate],
) -> Option<&'a AlbumCandidate> {
    match mode {
        Mode::Deluxe => {
            if local.year.as_deref() != Some(program.year)
                || local.track.disc_total.is_some_and(|total| total != 1)
                || local.track.tagged_track_total.is_some_and(|total| {
                    !native.iter().any(|release| {
                        release.source == LookupSource::Musicbrainz
                            && release.year.as_deref() == Some(program.year)
                            && release.tracks.len() == total as usize
                            && release.tracks.iter().any(|track| {
                                native_competes(local, release, track)
                                    && track.disc_number == Some(1)
                            })
                    })
                })
                || (local.track.tagged_track_number.is_some()
                    && local.track.tagged_track_number != apple.track_number)
                || native.iter().any(|release| {
                    release.tracks.iter().any(|track| {
                        native_competes(local, release, track) && track.disc_number != Some(1)
                    })
                })
            {
                return None;
            }
            native.iter().copied().find(|release| {
                release.source == LookupSource::Musicbrainz
                    && release_artist(release)
                        .is_some_and(|artist| exact_artist_identity(artist, &local.album_artist))
                    && same_layout(program, release)
                    && release.tracks.iter().any(|track| {
                        native_competes(local, release, track)
                            && track.track_number == apple.track_number
                    })
            })
        }
        Mode::RadioSingle => {
            let [first, second] = program.tracks.as_slice() else {
                return None;
            };
            if first.track_id != apple.track_id
                || local.track.disc_number.is_some_and(|n| n != 1)
                || local.track.tagged_track_number.is_some_and(|n| n != 1)
                || local.track.tagged_track_total.is_some_and(|n| n != 2)
                || local.track.disc_total.is_some_and(|n| n != 1)
            {
                return None;
            }
            let b_side = live_title(&second.track_name)?;
            if !has_sidecar(folder, &local.album_artist, &b_side) {
                return None;
            }
            let carries_b_side = |release: &AlbumCandidate| {
                release.tracks.iter().any(|track| {
                    track.title.as_deref().and_then(live_title).as_ref() == Some(&b_side)
                })
            };
            if native.iter().any(|release| {
                carries_b_side(release)
                    && release.tracks.iter().any(|track| {
                        native_competes(local, release, track)
                            && (track.disc_number != Some(1) || track.track_number != Some(1))
                    })
            }) {
                return None;
            }
            native.iter().copied().find(|release| {
                let [lead, tail] = release.tracks.as_slice() else {
                    return false;
                };
                release.source == LookupSource::Musicbrainz
                    && release.country.as_deref() == Some("GB")
                    && lead.disc_number == Some(1)
                    && lead.track_number == Some(1)
                    && tail.disc_number == Some(1)
                    && tail.track_number == Some(2)
                    && matched_recording(local, lead, true) == RecordingMatch::Exact
                    && tail.title.as_deref().and_then(live_title).as_ref() == Some(&b_side)
                    && tail
                        .artist
                        .as_deref()
                        .is_some_and(|artist| exact_artist_identity(artist, &second.artist_name))
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn gather(
    folder: &Path,
    local: &LocalTrack,
    initial: &[AlbumCandidate],
    supplemental: &[AlbumCandidate],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
    retry: Option<ProviderRetryContext>,
) -> ProgramEvidence {
    let mut evidence = ProgramEvidence::default();
    let Some((mode, base)) = mode(local) else {
        return evidence;
    };
    let country = if mode == Mode::RadioSingle {
        "GB"
    } else {
        "US"
    };
    let term = format!("{} {}", local.album_artist, base);
    let query = [
        ("term", term.as_str()),
        ("entity", "album"),
        ("country", country),
        ("limit", "40"),
    ];
    let search = match apple_rows(services, "search", &query).await {
        Ok(rows) => rows,
        Err(reason) => {
            evidence.diagnostic = json!({"status":"search_unavailable","reason":reason});
            return evidence;
        }
    };
    let ids: BTreeSet<_> = search
        .iter()
        .filter(|row| {
            row.wrapper_type == "collection"
                && row.collection_id != 0
                && catalog_title(&row.collection_name) == base
                && exact_artist_identity(&row.artist_name, &local.album_artist)
        })
        .map(|row| row.collection_id)
        .collect();
    if ids.is_empty() || ids.len() > 5 || cancelled.load(Ordering::Acquire) {
        evidence.diagnostic = json!({"status":"program_search_inconclusive","collections":ids});
        return evidence;
    }
    let ids_parameter = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let rows = match apple_rows(
        services,
        "lookup",
        &[
            ("id", &ids_parameter),
            ("entity", "song"),
            ("country", country),
            ("limit", "200"),
        ],
    )
    .await
    {
        Ok(rows) => rows,
        Err(reason) => {
            evidence.diagnostic = json!({"status":"lookup_unavailable","reason":reason});
            return evidence;
        }
    };
    let Some(programs) = programs(&ids, &rows) else {
        evidence.diagnostic = json!({"status":"incomplete_programs","collections":ids});
        return evidence;
    };
    let scoped = |release: &&AlbumCandidate| {
        release
            .album
            .as_deref()
            .is_some_and(|name| catalog_title(name) == base)
            && release_artist(release)
                .is_some_and(|artist| exact_artist_identity(artist, &local.album_artist))
    };
    let mut group = Vec::new();
    let mut acquisition = Value::Null;
    let mut client = MusicBrainzClient::at(
        services.providers.http(),
        services.providers.musicbrainz_base(),
    );
    let metrics = ProviderRetryMetrics::default();
    if let Some(retry) = retry {
        client = client.with_retry_context(retry.with_metrics(metrics.clone()));
    }
    if mode == Mode::Deluxe {
        let key = json!(["musicbrainz-single-medium-group-v1", services.providers.musicbrainz_base(),
            local.album_artist, programs[0].album]);
        group = match deluxe_group(&client, services.cache, key, &local.album_artist,
            programs[0].album, cancelled).await {
            Ok((inventory, source)) => {
                acquisition = json!({"id":inventory.id,"source":source,"retries":metrics.retry_count(),
                    "releaseCount":inventory.releases.len()});
                inventory.releases.into_iter().map(musicbrainz_candidate).collect()
            }
            Err(reason) => {
                evidence.diagnostic = json!({"status":"release_group_unavailable_or_incomplete",
                    "reason":reason,"retries":metrics.retry_count(),
                    "retryAfterSeconds":metrics.max_retry_after_seconds()});
                return evidence;
            }
        };
    }
    let native: Vec<_> = group
        .iter()
        .chain(initial.iter().chain(supplemental).filter(scoped))
        .collect();
    evidence.diagnostic = json!({"status":"no_corroborated_program","collections":ids,"nativeCandidates":native.len(),
        "releaseGroupAcquisition":acquisition});
    let Some(path) = local.track.source.as_ref().map(|source| &source.path) else {
        return evidence;
    };
    for program in &programs {
        let mut matching = program
            .tracks
            .iter()
            .copied()
            .filter(|track| recording_for_apple(local, track));
        let Some(apple) = matching.next() else {
            continue;
        };
        if matching.next().is_some() {
            continue;
        }
        let Some(release) = corroborating(folder, local, mode, program, apple, &native) else {
            continue;
        };
        let Some(mb_id) = release.musicbrainz_album_id.as_deref() else {
            continue;
        };
        if mode == Mode::RadioSingle {
            if local
                .year
                .as_deref()
                .is_some_and(|year| year != program.year && release.year.as_deref() != Some(year))
            {
                continue;
            }
            let result = tokio::time::timeout(
                Duration::from_secs(12),
                client.single_medium_release_by_id(mb_id),
            )
            .await;
            let Ok(Ok(detail)) = result else {
                evidence.diagnostic =
                    json!({"status":"single_medium_unavailable_or_incomplete","release":mb_id});
                continue;
            };
            let complete = musicbrainz_candidate(detail);
            if corroborating(folder, local, mode, program, apple, &[&complete]).is_none() {
                continue;
            }
        }
        let Ok(full) = raw_fingerprint_file_with(&fpcalc_executable(), path, cancelled).await
        else {
            continue;
        };
        match aligned_preview_match(&apple.preview_url, &full, cancelled).await {
            Some(true) => {}
            outcome => {
                let status = if outcome.is_none() {
                    "preview_unavailable"
                } else {
                    "preview_did_not_match"
                };
                evidence.diagnostic = json!({"status":status,"collection":program.id,
                    "releaseGroupAcquisition":acquisition});
                continue;
            }
        }
        let apple_url = format!(
            "https://music.apple.com/{}/album/{}?i={}",
            country.to_ascii_lowercase(),
            program.id,
            apple.track_id
        );
        let mb_url = format!("https://musicbrainz.org/release/{mb_id}");
        let mut values = vec![(Field::DiscNumber, json!(apple.disc_number))];
        if mode == Mode::RadioSingle {
            values.push((Field::TrackNumber, json!(apple.track_number)));
            values.push((Field::AlbumArtist, json!(release_artist(release))));
        } else if programs
            .iter()
            .flat_map(|program| program.tracks.iter())
            .all(|other| {
                !recording_for_apple(local, other) || other.track_number == apple.track_number
            })
            && native.iter().all(|release| {
                release.tracks.iter().all(|track| {
                    !native_competes(local, release, track)
                        || track.track_number == apple.track_number
                })
            })
        {
            values.push((Field::TrackNumber, json!(apple.track_number)));
        }
        for (field, value) in values {
            observe(
                local,
                &mut evidence.observations,
                field,
                value.clone(),
                "Apple",
                &apple_url,
            );
            observe(
                local,
                &mut evidence.observations,
                field,
                value,
                "MusicBrainz",
                &mb_url,
            );
        }
        evidence.diagnostic = json!({"status":"verified_preview_and_program","apple":apple_url,
            "musicbrainz":mb_url,"completeFamilyReleases":group.len(),
            "releaseGroupAcquisition":acquisition});
        break;
    }
    evidence
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn complete_group_cache_only_recovers_unavailable_provider_evidence() {
        use crate::commands::auto_tag::{collection_tests::review_fixture_server, tests::temp_root};
        use std::sync::{atomic::AtomicU8, Arc};

        let root = temp_root();
        let cache = crate::state::sqlite::CacheState::new_in(root.clone());
        assert!(cache.initialize(None));
        let phase = Arc::new(AtomicU8::new(0));
        let served = Arc::clone(&phase);
        let (base, stop, server) = review_fixture_server(move |request| {
            let mode = served.load(Ordering::Acquire);
            if mode == 6 || ((mode == 1 || mode == 5) && request.contains("release-group="))
                || (mode == 0 && served.compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire).is_ok())
            {
                return ("503 Service Unavailable".into(), "{}".into());
            }
            let body = if request.contains("query=") {
                json!({"count":1,"releases":[{"title":"Program","release-group":{
                    "id":if mode == 5 {"33333333-3333-4333-8333-333333333333"} else {"11111111-1111-4111-8111-111111111111"}}}]})
            } else {
                json!({"release-count":if mode == 3 {2} else {1},"release-offset":0,"releases":[{
                    "id":"22222222-2222-4222-8222-222222222222","title":"Program",
                    "media":[{"position":1,"format":"Digital Media","track-count":1,
                        "tracks":[{"position":1,"title":"Song","recording":{"id":"song","length":120000}}]}]
                }]})
            };
            ("200 OK".into(), body.to_string())
        });
        let key = json!(["musicbrainz-single-medium-group-v1", base, "Artist", "Program"]);
        let cancelled = Arc::new(AtomicBool::new(false));
        let hash = format!("{:x}", Sha256::digest(key.to_string()));
        let mut saved = None;
        for (attempt, mode) in [0, 1, 5, 6, 2, 3, 1, 4].into_iter().enumerate() {
            phase.store(mode, Ordering::Release);
            let metrics = ProviderRetryMetrics::default();
            let client = MusicBrainzClient::at(reqwest::Client::new(), &base).with_retry_context(
                ProviderRetryContext::new(Arc::clone(&cancelled), metrics.clone()),
            );
            if mode == 4 {
                cancelled.store(true, Ordering::Release);
            }
            let result = deluxe_group(&client, &cache, key.clone(), "Artist", "Program", &cancelled).await;
            match mode {
                0 => {
                    let (group, source) = result.unwrap();
                    assert_eq!(source, "live");
                    assert_eq!(group.releases[0].tracks[0].disc_number, Some(1));
                    assert_eq!(metrics.retry_count(), 1);
                    saved = cache.lookup(&hash);
                }
                1 if attempt == 1 => {
                    let (_, source) = result.unwrap();
                    assert_eq!(source, "cache_after_unavailability");
                    assert_eq!(metrics.retry_count(), 2);
                }
                1 | 5 | 6 => assert!(result.is_err(), "unconfirmed or contradicted discovery cannot recover a cache entry ({mode})"),
                2 => assert_eq!(result.unwrap().1, "live"),
                3 => assert_eq!(result.err().as_deref(), Some("release group inventory is incomplete")),
                4 => assert_eq!(result.err().as_deref(), Some("cancelled")),
                _ => unreachable!(),
            }
        }
        let mut stale = saved.unwrap();
        stale["fetched_at"] = (time::OffsetDateTime::now_utc().unix_timestamp() - RELEASE_GROUP_CACHE_SECONDS - 1).into();
        cache.set_lookup(&hash, &key, &stale, "test").unwrap();
        assert!(CachedReleaseGroup::read(&cache, &hash, &key).is_none());
        drop(stop);
        assert_eq!(server.join().unwrap().len(), 22);
        drop(cache);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_radio_edit_requires_the_matching_live_companion_and_keeps_conflicts() {
        let folder =
            std::env::temp_dir().join(format!("soundrobe-single-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let sidecar = folder.join("Lead-Companion.lrc");
        let local = LocalTrack {
            file_name: "Lead-Song.mp3".into(),
            binding: "fixture".into(),
            fields: vec![Field::DiscNumber, Field::AlbumArtist, Field::TrackNumber],
            album: "Song (Alternate Mixes)".into(),
            album_artist: "Lead".into(),
            year: None,
            musicbrainz_release_id: None,
            discogs_release_id: None,
            track: TrackCandidate {
                title: Some("Song (Radio Edit)".into()),
                artist: Some("Lead".into()),
                length: Some(100.0),
                ..Default::default()
            },
        };
        let lead = AppleTrack {
            track_id: 1,
            artist_name: "Lead".into(),
            track_name: "Song (Radio Edit)".into(),
            track_number: Some(1),
            disc_number: Some(1),
            track_time_millis: 100_000.0,
            ..Default::default()
        };
        let tail = AppleTrack {
            track_id: 2,
            artist_name: "Lead".into(),
            track_name: "Companion (Live from the Hall)".into(),
            track_number: Some(2),
            disc_number: Some(1),
            ..Default::default()
        };
        let program = Program {
            id: 17,
            album: "Song - Single",
            year: "2004",
            tracks: vec![&lead, &tail],
        };
        let release = AlbumCandidate {
            source: LookupSource::Musicbrainz,
            country: Some("GB".into()),
            album: Some("Song".into()),
            album_artist: Some("Lead".into()),
            tracks: vec![
                TrackCandidate {
                    title: Some("Song (radio edit)".into()),
                    artist: Some("Lead".into()),
                    track_number: Some(1),
                    disc_number: Some(1),
                    length: Some(100_000.0),
                    ..Default::default()
                },
                TrackCandidate {
                    title: Some("Companion (live)".into()),
                    artist: Some("Lead".into()),
                    track_number: Some(2),
                    disc_number: Some(1),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(matches!(mode(&local), Some((Mode::RadioSingle, _))));
        let matches = |rows: &[&AlbumCandidate]| {
            corroborating(&folder, &local, Mode::RadioSingle, &program, &lead, rows).is_some()
        };
        assert!(!matches(&[&release]));
        std::fs::write(&sidecar, "[ar:Lead]\n[ti:Other]\n[00:01.00]Companion").unwrap();
        assert!(!matches(&[&release]));
        std::fs::write(&sidecar, "[ar:Lead]\n[ti:Companion]\n[00:01.00]Companion").unwrap();
        assert!(matches(&[&release]));
        let mut competitor = release.clone();
        competitor.tracks[0].disc_number = Some(2);
        assert!(!matches(&[&release, &competitor]));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
