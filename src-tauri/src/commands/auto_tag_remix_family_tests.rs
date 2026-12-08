use super::paired_tests::make_track;
use super::*;
fn reply(mut output: Value) -> String {
    output["selectionReason"] = Value::Null;
    json!({"model":"scripted/album-first","choices":[{"message":{"content":output.to_string()},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":20,"completion_tokens":10,"total_tokens":30}}).to_string()
}
use crate::state::{providers::ProviderState, sqlite::CacheState};

const RELEASE: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MAIN: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const CLEAN: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const LATER: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
pub(super) fn credits() -> Value {
    json!([{"name":"Arlen Lake"},{"name":"Mira Vale"}])
}
pub(super) fn recording(id: &str, suffix: &str, year: &str) -> Value {
    json!({"id":id,"title":format!("Glass Harbour (remix){suffix}"),"length":4000,
        "artist-credit":credits(),"first-release-date":year,"releases":[{"id":RELEASE,"date":"2014","status":"Promotion"}]})
}
pub(super) fn search() -> Value {
    json!({"count":3,"offset":0,"recordings":[recording(MAIN," (main)","2014"),
        recording(CLEAN," (clean)","2014"),recording(LATER,"","2019")]})
}
pub(super) fn detail() -> Value {
    json!({"id":RELEASE,"title":"Glass Harbour promotional programme","status":"Promotion","date":"2014-03",
    "artist-credit":credits(),"media":[{"position":1,"format":"CD","track-count":2,"track-offset":0,"tracks":[
        {"position":1,"title":"Glass Harbour (remix) (main)","length":4000,"artist-credit":credits(),
            "recording":{"id":MAIN,"title":"Glass Harbour (remix) (main)","length":4000,"artist-credit":credits()}},
        {"position":2,"title":"Glass Harbour (remix) (clean)","length":4000,"artist-credit":credits(),
            "recording":{"id":CLEAN,"title":"Glass Harbour (remix) (clean)","length":4000,"artist-credit":credits()}}
    ]}]})
}

async fn ordinary_fixture(accept: bool, compact_credit: bool) {
    let root = super::super::tests::temp_root();
    let album = root.join("Compilations/Local programme");
    let queue = WriteQueue::default();
    let mut files = Vec::new();
    for i in 0..5 {
        let title = if i == 4 {
            "Glass Harbour (Remix)".to_owned()
        } else {
            if compact_credit {
                format!("0{i} Earlier song")
            } else {
                format!("Earlier song {i}")
            }
        };
        let mut path = make_track(
            &queue,
            &album,
            &title,
            "Local programme",
            "Arlen Lake & Mira Vale",
            4,
            false,
        )
        .await;
        if compact_credit && i == 4 {
            let compact = album.join("Arlen Lake_Mira Vale-Glass Harbour (Remix).mp3");
            std::fs::copy(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../test/fixtures/tauri/album-context/remix-family-silence.mp3"),
                &compact,
            )
            .unwrap();
            std::fs::remove_file(&path).unwrap();
            path = compact;
            write_track_queued(&queue,path.clone(),serde_json::from_value(json!({"title":title,"album":"Local programme",
                "artist":"Arlen Lake&Mira Vale","artists":null,"comment":"preserve sentinel","musicbrainzTrackId":null})).unwrap()).await.unwrap();
        }
        write_track_queued(
            &queue,
            path.clone(),
            serde_json::from_value(json!({"albumArtist":"Various Artists","genre":"Soul",
            "discNumber":1,"trackNumber":i+1,"year":if i<4 {Some("2001")}else{None}}))
            .unwrap(),
        )
        .await
        .unwrap();
        files.push(path);
    }
    let target = &files[4];
    let before = read_track_metadata_without_lyrics(target).unwrap();
    let payload = crate::commands::mutations::track_payload_digest(target).unwrap();
    let seconds = before.duration;
    if compact_credit {
        assert_eq!(before.artist.as_deref(), Some("Arlen Lake&Mira Vale"));
        assert!(crate::commands::tracks::read_extra_tags(target)
            .iter()
            .all(|row| !row.key.eq_ignore_ascii_case("ARTISTS")));
        assert!(before.musicbrainz_track_id.is_none());
    }
    let packets = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = packets.clone();
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = calls.clone();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(
        move |request| {
            observed
                .lock()
                .unwrap()
                .push(request.lines().next().unwrap().to_owned());
            if request.starts_with("POST /v1/chat/completions ") {
                let body: Value =
                    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                let packet: Value =
                    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                let reference = packet["estimateReferences"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|r| r["track"] == 4 && r["values"] == json!(["2014"]))
                    .map(|r| r["ref"].clone());
                captured.lock().unwrap().push(packet);
                return (
                    "200 OK".into(),
                    reply(
                        json!({"candidate":null,"genre":null,"year":null,"discOrder":[],"trackGenres":[],
                "trackYears":[{"track":4,"year":reference.as_ref().filter(|_|accept).map(|_|"2014"),"interpretation":"documented-circulation",
                    "ref":reference,"basis":"Dated compatible collaboration remix family; main/clean and later appearances do not identify this cut or pressing"}]}),
                    ),
                );
            }
            if request.starts_with("GET /mb/recording?") {
                let mut body = search();
                if compact_credit {
                    for row in body["recordings"].as_array_mut().unwrap() {
                        row["length"] = json!((seconds * 1000.0).round() as u64);
                    }
                }
                return ("200 OK".into(), body.to_string());
            }
            if request.starts_with(&format!("GET /mb/release/{RELEASE}?")) {
                let mut body = detail();
                if compact_credit {
                    for row in body["media"][0]["tracks"].as_array_mut().unwrap() {
                        row["length"] = json!((seconds * 1000.0).round() as u64);
                        row["recording"]["length"] = row["length"].clone();
                    }
                }
                return ("200 OK".into(), body.to_string());
            }
            (
                "200 OK".into(),
                json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}})
                    .to_string(),
            )
        },
    );
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/dg"),
    );
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let mut request = build_lookup_request(&album).unwrap();
    for (track, path) in request.tracks.iter_mut().zip(&files) {
        track.source = Some(RecordingSource::capture(path).unwrap());
    }
    let result = apply(
        &album,
        &request,
        &field_sources::CatalogEvidence {
            request: Some(request.clone()),
            ..Default::default()
        },
        &AutoTagConfig {
            album_first_fallback: true,
            remote_lookup_enabled: Some(true),
            llm_api_key: Some("test-only".into()),
            llm_base_url: Some(format!("{base}/v1")),
            llm_provider: Some("openai".into()),
            llm_model: Some("scripted/album-first".into()),
            ..Default::default()
        },
        AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &root.join("aliases.json"),
        },
        &AtomicBool::new(false),
        None,
        AutoTagRunResult::default(),
    )
    .await
    .unwrap();
    drop(stop);
    server.join().unwrap();
    let after = read_track_metadata_without_lyrics(target).unwrap();
    assert_eq!(
        after.year.as_deref(),
        // Its own referenced year is only offered for review. When it differs from the
        // year the other local songs agree on, the remix stays blank for review.
        (!accept).then_some("2001"),
        "uncovered final track needs its own acquired reference: {:?}",
        result.diagnostics
    );
    assert_eq!(after.artist, before.artist);
    assert_eq!(after.artists, before.artists);
    assert_eq!(after.album_artist, before.album_artist);
    assert_eq!(after.genre, before.genre);
    assert_eq!(after.track_number, before.track_number);
    assert_eq!(after.disc_number, before.disc_number);
    assert_eq!(after.musicbrainz_track_id, before.musicbrainz_track_id);
    assert_eq!(after.comment, before.comment);
    assert_eq!(
        crate::commands::mutations::track_payload_digest(target).unwrap(),
        payload
    );
    assert_eq!(
        result
            .field_review
            .iter()
            .filter(|r| r.field == Field::Year && r.status == "applied")
            .count(),
        usize::from(!accept)
    );
    let offered = result.field_review.iter().map(|r| serde_json::json!(r))
        .find(|r| r["field"] == "year" && r["fileName"].as_str() == target.file_name().and_then(|n| n.to_str())).unwrap();
    assert_eq!(offered["suggestion"]["value"].as_str(), accept.then_some("2014"),
        "the remix's referenced year stays visible as a review suggestion");
    let packets = packets.lock().unwrap();
    let packet = packets.last().unwrap();
    assert_eq!(packet["estimateReferences"][0]["track"], 4);
    assert_eq!(
        packet["estimateReferences"][0]["source"]["kind"],
        "circulation-recording-year"
    );
    assert!(
        packet.to_string().contains("2019"),
        "credible later catalogue alternative must remain visible"
    );
    for private in [
        "inputSource",
        "nativeYearReceipt",
        "responseBody",
        root.to_str().unwrap(),
    ] {
        assert!(!packet.to_string().contains(private));
    }
    if let Some(dir) = std::env::var_os("SOUNDROBE_REMIX_FAMILY_AUDIT_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let label = if compact_credit {
            "compact-mp3"
        } else if accept {
            "accepted"
        } else {
            "null"
        };
        std::fs::write(
            dir.join(format!("{label}-public-packet.json")),
            serde_json::to_vec_pretty(packet).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join(format!("{label}-native-audit.json")),serde_json::to_vec_pretty(&json!({"before":before,"after":after,
            "payloadBefore":payload,"payloadAfter":crate::commands::mutations::track_payload_digest(target).unwrap(),"fieldReview":result.field_review,"diagnostics":result.diagnostics})).unwrap()).unwrap();
    }
    let calls = calls.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|r| r.starts_with("GET /mb/recording?"))
            .count(),
        1
    );
    assert!(
        calls
            .iter()
            .filter(|r| r.starts_with("GET /mb/release/"))
            .count()
            <= 2
    );
}

#[tokio::test]
async fn remix_family_uncovered_fifth_track_reaches_ordinary_native_write_without_claiming_audio_identity(
) {
    ordinary_fixture(true, false).await;
}
#[tokio::test]
async fn remix_family_native_reference_does_not_force_a_null_model_answer() {
    ordinary_fixture(false, false).await;
}

#[tokio::test]
async fn remix_family_no_target_preserves_every_public_packet_byte_and_makes_no_new_provider_call()
{
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Unrelated programme");
    let queue = WriteQueue::default();
    let path = make_track(
        &queue,
        &album,
        "Unrelated Song",
        "Unrelated programme",
        "Solo",
        4,
        false,
    )
    .await;
    write_track_queued(
        &queue,
        path.clone(),
        serde_json::from_value(
            json!({"albumArtist":"Solo","genre":"Soul","discNumber":1,"trackNumber":1}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let packets = captured.clone();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = calls.clone();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(
        move |request| {
            if request.starts_with("POST /v1/chat/completions ") {
                let body: Value =
                    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                packets
                    .lock()
                    .unwrap()
                    .push(body["messages"][1]["content"].as_str().unwrap().to_owned());
                return (
                    "200 OK".into(),
                    reply(
                        json!({"candidate":null,"genre":null,"year":null,"discOrder":[],"trackGenres":[],"trackYears":[
                {"track":0,"year":null,"ref":null,"interpretation":"program","basis":"Unresolved unrelated programme"}]}),
                    ),
                );
            }
            observed.fetch_add(1, Ordering::SeqCst);
            (
                "200 OK".into(),
                json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}})
                    .to_string(),
            )
        },
    );
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/dg"),
    );
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let mut request = build_lookup_request(&album).unwrap();
    request.tracks[0].source = Some(RecordingSource::capture(&path).unwrap());
    for disabled in [true, false] {
        let starting = AutoTagRunResult {
            diagnostics: vec![
                json!({"stage":"album_first_circulation_context","evidence":{"contexts":[],"attempts":[
            {"track":0,"status":"unavailable"}]}}),
            ],
            ..Default::default()
        };
        let result = remix_family_context::DISABLED
            .scope(
                disabled,
                apply(
                    &album,
                    &request,
                    &field_sources::CatalogEvidence {
                        request: Some(request.clone()),
                        ..Default::default()
                    },
                    &AutoTagConfig {
                        album_first_fallback: true,
                        remote_lookup_enabled: Some(true),
                        llm_api_key: Some("test-only".into()),
                        llm_base_url: Some(format!("{base}/v1")),
                        llm_provider: Some("openai".into()),
                        llm_model: Some("scripted/album-first".into()),
                        ..Default::default()
                    },
                    AutoTagServices {
                        providers: &providers,
                        cache: &cache,
                        queue: &queue,
                        alias_file: &root.join("aliases.json"),
                    },
                    &AtomicBool::new(false),
                    None,
                    starting,
                ),
            )
            .await
            .unwrap();
        assert!(result
            .field_review
            .iter()
            .all(|row| row.status != "applied"));
    }
    drop(stop);
    server.join().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let packets = captured.lock().unwrap();
    assert_eq!(packets.len(), 2);
    assert_eq!(
        packets[0], packets[1],
        "an ineligible collector must not spend the unrelated album's byte budget"
    );
    if let Some(dir) = std::env::var_os("SOUNDROBE_REMIX_FAMILY_AUDIT_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (index, packet) in packets.iter().enumerate() {
            std::fs::write(
                dir.join(format!("no-target-{index}-public-packet.json")),
                packet,
            )
            .unwrap();
        }
    }
    let packet: Value = serde_json::from_str(&packets[1]).unwrap();
    assert_eq!(
        packet["lookupStatus"],
        json!([{"provider":"musify","track":0,"status":"unavailable"}])
    );
    assert_eq!(packet["recordingContexts"], json!([]));
    assert!(packet["estimateReferences"]
        .as_array()
        .is_none_or(Vec::is_empty));
}

#[tokio::test]
async fn remix_family_compact_single_tpe1_and_underscore_filename_reach_ordinary_year_without_changing_credit(
) {
    ordinary_fixture(true, true).await;
}
