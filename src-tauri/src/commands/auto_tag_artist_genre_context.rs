//! Career-wide genre votes for an exactly credited artist, as model context only.
use super::*;
use crate::state::providers::MusicBrainzClient;
use std::time::Duration;
use uuid::Uuid;

const CACHE_SCOPE: &str = "musicbrainz-artist-genres-v1";
const MAX_ARTISTS: usize = 2;
const MAX_GENRES: usize = 64;

#[derive(Debug, PartialEq)]
pub(super) struct Target {
    artist_id: Uuid,
    performer: String,
    pub(super) tracks: Vec<usize>,
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn matches_name(value: &Value, performer: &str) -> bool {
    safe_text(value.as_str()).is_some_and(|name| exact_artist_identity(name, performer))
}

fn needs_version_specific_genre(name: &str) -> bool {
    static VERSION: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| Regex::new(
        r"(?i)\b(remix|dub|medley|acoustic|instrumental|karaoke|a\s*capp?ella|featuring|feat)\b|\bft\.|(?:[\[(]|\s[-–—]\s)\s*live\b",
    ).unwrap()).is_match(name)
}

fn occurrence_artist(body: &Value, recording_id: &str, performer: &str) -> Option<Uuid> {
    let mut occurrences = array(&body["media"])
        .iter()
        .filter(|m| !crate::state::providers::is_video_medium(m["format"].as_str()))
        .flat_map(|m| array(&m["tracks"]))
        .filter(|r| r["recording"]["id"] == recording_id && r["recording"]["video"] != true);
    let row = occurrences.next()?;
    if occurrences.next().is_some()
        || [&row["title"], &row["recording"]["title"]]
            .into_iter()
            .filter_map(Value::as_str)
            .any(needs_version_specific_genre)
        || row["recording"]["disambiguation"]
            .as_str()
            .is_some_and(|label| needs_version_specific_genre(&format!("({label})")))
    {
        return None;
    }
    // Either occurrence or recording credit may supply the ID. All
    // available credits must agree on the exact solo display name and ID.
    let mut artist_ids = BTreeSet::new();
    for credits in [&row["artist-credit"], &row["recording"]["artist-credit"]] {
        if credits.is_null() {
            continue;
        }
        let [credit] = array(credits) else {
            return None;
        };
        if !matches_name(&credit["name"], performer) {
            return None;
        }
        if let Some(artist) = credit.get("artist") {
            if !matches_name(&artist["name"], performer) {
                return None;
            }
            artist_ids.insert(artist["id"].as_str()?.parse::<Uuid>().ok()?);
        }
    }
    if artist_ids.len() != 1 {
        return None;
    }
    artist_ids.into_iter().next()
}

pub(super) fn targets(
    groups: &[Group],
    request: &LookupRequest,
    packet: &Value,
    mappings: &[choice::Mapping],
    release_bodies: &BTreeMap<usize, Value>,
) -> Vec<Target> {
    let mut artists = BTreeMap::<Uuid, Target>::new();
    for (index, (track, local)) in groups
        .iter()
        .flat_map(|g| &g.tracks)
        .zip(&request.tracks)
        .enumerate()
    {
        if local.source.as_ref() != Some(&track.bound)
            || local
                .title
                .iter()
                .chain(&local.filename)
                .any(|name| needs_version_specific_genre(name))
            || !needs_artist_context(packet, index)
        {
            continue;
        }
        let Some(credits) =
            validated_recording_credit(track.data.artist.as_deref(), &track.data.artists)
        else {
            continue;
        };
        let [performer] = credits.as_slice() else {
            continue;
        };
        let Some(performer) = safe_text(Some(performer)) else {
            continue;
        };
        let mut identities = BTreeSet::new();
        for (body, row) in mappings
            .iter()
            .filter_map(|m| Some((release_bodies.get(&m.row)?, m.tracks.get(index)?.as_ref()?)))
        {
            // All mapped MusicBrainz candidates must agree on both the recording
            // and exact solo credit. Incomplete or conflicting credits stay out.
            let identity = row.musicbrainz_track_id.as_deref().and_then(|recording| {
                occurrence_artist(body, recording, performer).map(|artist| (artist, recording))
            });
            identities.insert(identity);
        }
        let (Some(Some((artist_id, _))), None) = (identities.pop_first(), identities.first())
        else {
            continue;
        };
        if track
            .data
            .musicbrainz_artist_id
            .as_deref()
            .is_some_and(|stored| stored.parse::<Uuid>().ok() != Some(artist_id))
        {
            continue;
        }
        let target = artists.entry(artist_id).or_insert_with(|| Target {
            artist_id,
            performer: performer.to_owned(),
            tracks: Vec::new(),
        });
        if exact_artist_identity(&target.performer, performer) {
            target.tracks.push(index);
        }
    }
    let mut artists: Vec<_> = artists.into_values().collect();
    artists.sort_by_key(|target| (std::cmp::Reverse(target.tracks.len()), target.tracks[0]));
    artists.truncate(MAX_ARTISTS);
    artists
}

pub(super) fn web_targets(
    groups: &[Group],
    request: &LookupRequest,
    packet: &Value,
    artists: &[Target],
    holds: &BTreeMap<usize, &str>,
) -> Vec<usize> {
    const MAX_WEB_TRACKS: usize = 3;
    let career_tracks: BTreeSet<_> = artists
        .iter()
        .flat_map(|target| target.tracks.iter().copied())
        .collect();
    groups
        .iter()
        .flat_map(|group| &group.tracks)
        .zip(&request.tracks)
        .enumerate()
        .filter_map(|(index, (track, local))| {
            if holds.contains_key(&index)
                || Field::Genre.present(&track.data)
                || !needs_artist_context(packet, index)
                || local.source.as_ref() != Some(&track.bound)
            {
                return None;
            }
            if career_tracks.contains(&index) {
                return Some(index);
            }
            let title = safe_text(track.data.title.as_deref())?;
            let album = safe_text(track.data.album.as_deref());
            if !track.data.duration.is_finite()
                || track.data.duration <= 0.0
                || safe_text(local.title.as_deref()) != Some(title)
                || (!needs_version_specific_genre(title)
                    && year_context::local_version(title, album).is_none())
            {
                return None;
            }
            // The packet carries the stored display credit. Both that display
            // and the filename-checked lookup must preserve the captured names.
            let performer = safe_text(track.data.artist.as_deref())?;
            let captured = validated_recording_credit(Some(performer), &track.data.artists)?;
            let displayed = validated_recording_credit(Some(performer), &[])?;
            let filename = field_sources::licensed_context::local_credit(&recording_program::canonical(local))?;
            (same_credit_names(&captured, &displayed) && same_credit_names(&captured, &filename))
                .then_some(index)
        })
        .take(MAX_WEB_TRACKS)
        .collect()
}

fn needs_artist_context(packet: &Value, index: usize) -> bool {
    let has = |value: &Value| !array(value).is_empty();
    let mapped_with_genre = array(&packet["candidates"]).iter().any(|candidate| {
        array(&candidate["localMapping"])
            .iter()
            .any(|m| m["track"] == index && m["status"] == "mapped")
            && (safe_text(candidate["genre"].as_str()).is_some()
                || has(&candidate["catalogRows"]["genres"])
                || has(&candidate["catalogRows"]["styles"]))
    });
    array(&packet["fieldTasks"]).iter().any(|task| {
        task["track"] == index && task["field"] == "genre" && task["referenceRequired"] != true
    }) && !mapped_with_genre
        && !array(&packet["fieldEvidence"]).iter().any(|row| {
            row["track"] == index && row["field"] == "genre" && has(&row["observedValues"])
        })
        && !array(&packet["recordingContexts"])
            .iter()
            .any(|row| row["track"] == index && has(&row["genres"]))
}

fn project(body: &Value, target: &Target) -> Option<Vec<Value>> {
    if body["id"].as_str()?.parse::<Uuid>().ok()? != target.artist_id
        || !matches_name(&body["name"], &target.performer)
    {
        return None;
    }
    let mut names = BTreeMap::<&str, u64>::new();
    for row in body["genres"].as_array()? {
        if let (Some(name), Some(count)) = (
            safe_text(row["name"].as_str()).filter(|name| name.len() <= 80),
            row["count"]
                .as_u64()
                .filter(|count| (1..=i32::MAX as u64).contains(count)),
        ) {
            names
                .entry(name)
                .and_modify(|other| *other = (*other).max(count))
                .or_insert(count);
        }
    }
    let mut sorted: Vec<_> = names.into_iter().collect();
    sorted.sort_by_key(|&(name, count)| (std::cmp::Reverse(count), name));
    Some(
        sorted
            .into_iter()
            .take(MAX_GENRES)
            .map(|(name, count)| json!({"name":name,"count":count}))
            .collect(),
    )
}

pub(super) async fn gather(
    targets: Vec<Target>,
    services: AutoTagServices<'_>,
    client: &MusicBrainzClient,
    cancelled: &AtomicBool,
) -> (Vec<Value>, Vec<Value>) {
    let mut contexts = Vec::new();
    let mut lookups = Vec::new();
    for target in targets {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let key = format!(
            "{}:{}",
            services.providers.musicbrainz_base(),
            target.artist_id
        );
        let cached = services
            .cache
            .release_detail(CACHE_SCOPE, &key)
            .and_then(|body| project(&body, &target))
            .filter(|genres| !genres.is_empty());
        let result = if let Some(genres) = cached {
            Ok(genres)
        } else {
            let fetch = tokio::time::timeout(
                Duration::from_secs(12),
                client.artist_genre_evidence_json(target.artist_id),
            );
            tokio::select! {
                biased;
                _ = wait_for_cancellation(cancelled) => break,
                response = fetch => response
                    .map_err(|_| "timeout".to_owned())
                    .and_then(|response| response)
                    .and_then(|body| {
                        let genres = project(&body, &target)
                            .ok_or_else(|| "invalid_or_incomplete_artist_evidence".to_owned())?;
                        if !genres.is_empty() && !cancelled.load(Ordering::Acquire) {
                            let cached_body = json!({"id":target.artist_id.to_string(),"name":body["name"],"genres":genres});
                            let _ = services.cache.set_release_detail(CACHE_SCOPE, &key, &cached_body);
                        }
                        Ok(genres)
                    })
            }
        };
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let mut lookup = json!({"provider":"musicbrainz","kind":"artist_genres","artistId":target.artist_id.to_string()});
        match result {
            Ok(genres) if !genres.is_empty() => {
                lookup["status"] = json!("available");
                contexts.push(json!({"provider":"musicbrainz","artistId":target.artist_id.to_string(),"performer":target.performer,
                    "tracks":target.tracks,"genres":genres,"scope":"artist_genres_context_only_not_recording_classification"}));
            }
            Ok(_) => lookup["status"] = json!("no_classification"),
            Err(reason) => {
                lookup["status"] = json!("unavailable");
                lookup["reason"] = json!(reason);
            }
        }
        lookups.push(lookup);
    }
    (contexts, lookups)
}

async fn wait_for_cancellation(cancelled: &AtomicBool) {
    while !cancelled.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const ARTIST: &str = "aa000000-0000-4000-8000-000000000001";
    const OTHER: &str = "aa000000-0000-4000-8000-000000000002";
    const RECORDING: &str = "bb000000-0000-4000-8000-000000000001";

    fn credit(artist_id: &str, name: &str) -> Value {
        json!({"name":name,"artist":{"id":artist_id,"name":name}})
    }

    fn release(credits: Value) -> Value {
        json!({"media":[{"format":"CD","tracks":[
            {"recording":{"id":RECORDING,"artist-credit":credits}}
        ]}]})
    }

    fn target() -> Target {
        Target {
            artist_id: ARTIST.parse().unwrap(),
            performer: "Solo".into(),
            tracks: vec![0],
        }
    }

    #[test]
    fn artist_context_requires_one_complete_recording_credit_for_the_bound_genre_task() {
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("target");
        std::fs::write(&path, b"source").unwrap();
        let bound = RecordingSource::capture(&path).unwrap();
        let mut data = crate::commands::tracks::unreadable_track_data(&path, 6, "A Song".into());
        data.artist = Some("Solo".into());
        data.artists.push("Solo".into());
        let mut groups = vec![Group {
            path: root,
            tracks: vec![Track {
                bound: bound.clone(),
                data,
            }],
        }];
        let mut request = LookupRequest {
            tracks: vec![TrackCandidate {
                source: Some(bound.clone()),
                title: Some("A Song".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let maps = |count| {
            (0..count)
                .map(|row| choice::Mapping {
                    row,
                    tracks: vec![Some(TrackCandidate {
                        musicbrainz_track_id: Some(RECORDING.into()),
                        ..Default::default()
                    })],
                    entries: vec![],
                    covered: 1,
                })
                .collect::<Vec<_>>()
        };
        let mut packet = json!({"fieldTasks":[{"track":0,"field":"genre"}]});
        let correct = release(json!([credit(ARTIST, "Solo")]));
        let single = BTreeMap::from([(0, correct.clone())]);
        assert_eq!(
            targets(&groups, &request, &packet, &maps(1), &single),
            vec![target()]
        );

        for alternative in [
            release(json!([credit(OTHER, "Solo")])),
            release(json!([credit(ARTIST, "Different name")])),
            release(json!([credit(ARTIST, "Solo"), credit(OTHER, "Guest")])),
            release(json!([{"name":"Solo"}])),
        ] {
            let disputed = BTreeMap::from([(0, correct.clone()), (1, alternative)]);
            assert!(targets(&groups,&request,&packet,&maps(2),&disputed).is_empty(),
                "another plausible release must never conceal conflicting or incomplete recording credit");
        }
        assert!(
            targets(&groups, &request, &packet, &[], &single).is_empty(),
            "the same-name release alone cannot bind a recording"
        );
        groups[0].tracks[0].data.artists = vec!["Other".into()];
        assert!(
            targets(&groups, &request, &packet, &maps(1), &single).is_empty(),
            "conflicting scalar and structured local credit blocks artist attribution"
        );
        groups[0].tracks[0].data.artists = vec!["Solo".into()];
        request.tracks[0].filename = Some("A Song (instrumental)".into());
        assert!(
            targets(&groups, &request, &packet, &maps(1), &single).is_empty(),
            "a catalog credit does not classify an alternate arrangement"
        );
        request.tracks[0].filename = None;
        request.tracks[0].source = None;
        assert!(
            targets(&groups, &request, &packet, &maps(1), &single).is_empty(),
            "unbound inventories cannot provide context"
        );
        request.tracks[0].source = Some(bound);
        packet["fieldTasks"][0]["referenceRequired"] = json!(true);
        assert!(
            targets(&groups, &request, &packet, &maps(1), &single).is_empty(),
            "career votes cannot satisfy a specific evidence requirement"
        );
        packet["fieldTasks"][0]["referenceRequired"] = json!(false);
        packet["fieldEvidence"] =
            json!([{"track":0,"field":"genre","observedValues":["Blues","Rock"]}]);
        assert!(
            targets(&groups, &request, &packet, &maps(1), &single).is_empty(),
            "artist votes cannot settle conflicting classifications"
        );
        packet["fieldEvidence"] = Value::Null;
        packet["candidates"] =
            json!([{"genre":"Blues","localMapping":[{"track":0,"status":"mapped"}]}]);
        assert!(
            targets(&groups, &request, &packet, &maps(1), &single).is_empty(),
            "direct mapped genre takes precedence"
        );
        packet["candidates"][0]["localMapping"][0]["status"] = json!("unmapped");
        assert_eq!(
            targets(&groups, &request, &packet, &maps(1), &single),
            vec![target()],
            "unrelated release classifications must not suppress research"
        );
        packet["fieldTasks"] = json!([]);
        assert!(
            targets(&groups, &request, &packet, &maps(1), &single).is_empty(),
            "a filled genre is outside this lookup"
        );
    }

    #[test]
    fn artist_context_detects_performance_labels_without_treating_song_words_as_versions() {
        let mut body = release(json!([credit(ARTIST, "Solo")]));
        body["media"][0]["tracks"][0]["title"] = json!("Live My Life");
        assert_eq!(
            occurrence_artist(&body, RECORDING, "Solo"),
            Some(ARTIST.parse().unwrap())
        );
        assert!(!needs_version_specific_genre("01 Live My Life"));
        for title in [
            "Live My Life (Live)",
            "Live My Life - Live at the Hall",
            "A Track (Dub)",
            "A Track (Remix)",
            "A Track feat. Guest",
        ] {
            assert!(needs_version_specific_genre(title), "{title}");
        }
        body["media"][0]["tracks"][0]["recording"]["disambiguation"] = json!("live, 2011");
        assert!(occurrence_artist(&body, RECORDING, "Solo").is_none());
    }

    #[test]
    fn artist_votes_are_complete_within_the_bound_and_preserve_conflicting_genres() {
        let target = target();
        let votes = (0..80)
            .rev()
            .map(|count| json!({"name":format!("Genre {count}"),"count":count}))
            .chain([
                json!({"name":"Genre 79","count":25}),
                json!({"name":"Unpopular","count":-5}),
                json!({"name":"/private/sentinel","count":1000}),
            ])
            .collect::<Vec<_>>();
        let mut body = json!({"id":ARTIST,"name":"Solo","genres":votes,"tags":[{"name":"Ignore me","count":5000}]});
        let projected = project(&body, &target).unwrap();
        assert_eq!(projected.len(), MAX_GENRES);
        assert_eq!(projected[0], json!({"name":"Genre 79","count":79}));
        assert_eq!(
            projected[MAX_GENRES - 1],
            json!({"name":"Genre 16","count":16})
        );
        body["name"] = json!("Other");
        assert!(project(&body, &target).is_none());
        body["name"] = json!("Solo");
        body["id"] = json!(OTHER);
        assert!(project(&body, &target).is_none());
        body["id"] = json!(ARTIST);
        body["genres"] = Value::Null;
        assert!(project(&body, &target).is_none());
    }

    #[tokio::test]
    async fn artist_lookup_failures_are_visible_and_only_validated_positive_votes_are_cached() {
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let (base, stop, server) =
            crate::commands::auto_tag::collection_tests::review_fixture_server(move |request| {
                assert!(request.starts_with(&format!(
                    "GET /musicbrainz/artist/{ARTIST}?fmt=json&inc=genres "
                )));
                match calls.fetch_add(1, Ordering::SeqCst) {
                    0 => ("503 Service Unavailable".into(), "{}".into()),
                    1 => (
                        "200 OK".into(),
                        json!({"id":OTHER,"name":"Solo","genres":[{"name":"Rock","count":100}]})
                            .to_string(),
                    ),
                    2 => (
                        "200 OK".into(),
                        json!({"id":ARTIST,"name":"Solo","genres":[]}).to_string(),
                    ),
                    _ => (
                        "200 OK".into(),
                        json!({"id":ARTIST,"name":"Solo","genres":[{"name":"Blues","count":4}]})
                            .to_string(),
                    ),
                }
            });
        let root = crate::commands::auto_tag::tests::temp_root();
        let mb = format!("{base}/musicbrainz");
        let providers =
            ProviderState::at(ProviderState::new().http(), &mb, &format!("{base}/discogs"));
        let client = MusicBrainzClient::at(providers.http(), &mb);
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let queue = WriteQueue::default();
        let services = AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &root.join("alias.json"),
        };
        let cache_key = format!("{mb}:{ARTIST}");
        cache
            .set_release_detail(
                CACHE_SCOPE,
                &cache_key,
                &json!({
                    "id":ARTIST,"name":"Wrong solo","genres":[{"name":"Poisoned","count":200}]
                }),
            )
            .unwrap();

        let cancelled = AtomicBool::new(true);
        assert_eq!(
            gather(vec![target()], services, &client, &cancelled).await,
            (vec![], vec![])
        );
        assert_eq!(count.load(Ordering::SeqCst), 0);
        cancelled.store(false, Ordering::Release);
        for (status, reason) in [
            ("unavailable", Some("http_503")),
            ("unavailable", Some("invalid_or_incomplete_artist_evidence")),
            ("no_classification", None),
        ] {
            let (contexts, lookups) = gather(vec![target()], services, &client, &cancelled).await;
            assert!(contexts.is_empty());
            assert_eq!(lookups[0]["status"], status);
            assert_eq!(lookups[0]["reason"].as_str(), reason);
        }
        for _ in 0..2 {
            let (contexts, lookups) = gather(vec![target()], services, &client, &cancelled).await;
            assert_eq!(lookups[0]["status"], "available");
            assert_eq!(contexts[0]["genres"], json!([{"name":"Blues","count":4}]));
        }
        assert_eq!(
            count.load(Ordering::SeqCst),
            4,
            "only valid positive evidence is reused"
        );
        drop(stop);
        server.join().unwrap();
    }
}
