#[tokio::test]
async fn structured_album_credits_block_conflicting_compilation_choices(){
    for divergent in [false,true]{
        let root=super::super::tests::temp_root();let album=root.join("Lead/Sessions");let queue=WriteQueue::default();
        for(i,artist)in ["Lead","Lead","Other","Third"].into_iter().enumerate(){
            let path=make_track(&queue,&album,&format!("Song {i}"),"Sessions",artist,(i+1)as u32,false).await;
            if i<2{
                let mut patch=json!({"albumArtists":if i==0{vec!["Lead"]}else{vec!["Different Program"]}});
                if divergent{patch["albumArtist"]=json!("Lead");}
                write_track_queued(&queue,path,serde_json::from_value(patch).unwrap()).await.unwrap();
            }
        }
        let(groups,_)=inventory(&album,&queue).unwrap();
        assert!(album_credit_options(&groups,Some("Lead")).is_empty(),"structured-only or scalar/list disagreement must block guesses about compilation or shared program credits");
    }
}

#[tokio::test]
async fn compilation_credit_keeps_conflicting_and_single_joint_credits_held() {
    for conflicting in [false,true]{
        let root=super::super::tests::temp_root();let album=root.join("Lead/Sessions");let queue=WriteQueue::default();
        for(i,artist)in ["Lead","Guest","Guest",if conflicting{"Other"}else{"Guest"}].into_iter().enumerate(){
            let path=make_track(&queue,&album,&format!("Song {i}"),"Sessions",artist,(i+1)as u32,false).await;
            if i==0||conflicting&&i==1{
                write_track_queued(&queue,path,serde_json::from_value(json!({"albumArtist":if i==0{"Lead & Guest"}else{"Other credit"}})).unwrap()).await.unwrap();
            }
        }
        let(groups,_)=inventory(&album,&queue).unwrap();
        assert!(!album_credit_options(&groups,Some("Lead")).iter().any(|v|v.kind=="compilation"),
            "conflicting captured credits or a partially captured joint album cannot become a compilation");
    }
}

#[tokio::test]
async fn per_track_year_requires_its_own_interpretation_and_basis() {
    let root=super::super::tests::temp_root();let album=root.join("Lead/Sessions");let queue=WriteQueue::default();
    make_track(&queue,&album,"Song","Sessions","Lead",1,false).await;
    let(groups,_)=inventory(&album,&queue).unwrap();
    let row=|interpretation:Option<&str>,basis:Option<&str>|TrackYear{confidence:None,track:0,year:Some("2021".into()),interpretation:interpretation.map(Into::into),basis:basis.map(Into::into),reference:None};
    for value in [row(None,None),row(Some("program"),Some(" ")),row(Some("unknown"),Some("A dated compatible program"))]{
        assert!(track_year_estimate(&value,Some("Sessions"),&groups).is_none(),"a value alone cannot masquerade as a contextual estimate");
    }
    assert_eq!(track_year_estimate(&row(Some("program"),Some("The compatible source program is dated 2021")),Some("Sessions"),&groups).as_deref(),Some("2021"));
    let answer:Recommendation=serde_json::from_value(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],"trackGenres":[],"albumCredit":0,"trackYears":[
        {"track":0,"year":null,"interpretation":"commercial-release","basis":"No supported version-specific date"},
        {"track":1,"year":"2021","interpretation":"program","basis":"A dated compatible program"}
    ]})).expect("one explicitly unresolved year must not invalidate independent album credit or another valid estimate");
    assert_eq!(answer.album_credit,Some(0));
    assert!(track_year_estimate(&answer.track_years[0],Some("Sessions"),&groups).is_none());
    assert_eq!(track_year_estimate(&answer.track_years[1],Some("Sessions"),&groups).as_deref(),Some("2021"));
}

use super::*;
use crate::commands::mutations::write_track_queued;

#[test]
fn backing_style_leads_only_reach_missing_unscoped_genre_tasks() {
    for tasks in [json!([]),json!([{"track":0,"field":"year"}]),json!([{"track":0,"field":"trackNumber"}]),
        json!([{"track":0,"field":"discNumber"}]),json!([{"track":1,"field":"genre"}]),json!([{"track":0,"field":"genre","referenceRequired":true}])] {
        let mut leads=vec![json!({"track":0,"classification":"R&B/Soul"})];
        let mut packet=json!({"fieldTasks":tasks,"licensedStyleLeads":leads});
        retain_unscoped_style_leads(&mut packet,&mut leads);
        assert!(leads.is_empty()&&packet.get("licensedStyleLeads").is_none(),"a lead must not supplement a scoped, populated, unrelated or non-genre task: {packet}");
    }
    let mut leads=vec![json!({"track":0,"classification":"R&B/Soul"})];let mut packet=json!({"fieldTasks":[{"track":0,"field":"genre"}]});
    retain_unscoped_style_leads(&mut packet,&mut leads);assert_eq!(packet["licensedStyleLeads"],json!(leads));
    packet["fieldTasks"][0]["referenceRequired"]=json!(true);
    retain_unscoped_style_leads(&mut packet,&mut leads);
    assert!(leads.is_empty()&&packet.get("licensedStyleLeads").is_none(),"a scope discovered later must remove the earlier lead before dispatch");
}

#[tokio::test]
async fn backing_style_held_preview_reaches_ordinary_model_as_unverified_genre_lead() {
    use crate::infra::hash::Sha256;
    let root=super::super::tests::temp_root();let album=root.join("Lady Gaga/Telephone");let queue=WriteQueue::default();
    make_track(&queue,&album,"Telephone (Official Instrumental with Background Vocals)","Telephone","Lady Gaga & Beyoncé",4,false).await;
    let (groups,_)=inventory(&album,&queue).unwrap();let (_,mut request)=lookup(&album,&queue).unwrap();
    request.tracks[0].source=Some(groups[0].tracks[0].bound.clone());
    let raw=json!({"results":[{"wrapperType":"track","kind":"song","trackId":2,"collectionId":1,
        "trackName":"Telephone (feat. Beyoncé)","artistName":"Lady Gaga","collectionName":"The Fame Monster (Deluxe Edition)",
        "trackTimeMillis":4000,"releaseDate":"2009-11-18T07:00:00Z","primaryGenreName":"Pop",
        "previewUrl":"https://audio-ssl.itunes.apple.com/clip.m4a"}]}).to_string();
    let digest=format!("{:x}",Sha256::digest(raw.as_bytes()));let url="https://itunes.apple.com/search?term=Telephone";
    let key=field_sources::source_cache_identity(url,&digest);let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    cache.set_release_detail("licensed-backing-style-catalog-v1",&key,&json!({"requestedUrl":url,"responseUrl":url,"httpStatus":200,
        "responseSha256":digest,"responseBody":raw})).unwrap();
    let context=json!({"track":0,"provider":"apple","sourceId":"2","collectionId":"1","title":"Telephone (feat. Beyoncé)",
        "performer":"Lady Gaga","seconds":4.0,"program":"The Fame Monster (Deluxe Edition)","genre":"Pop",
        "scope":"underlying_backing_arrangement_style_preview_match","kind":"licensed-backing-style",
        "inputSha256":groups[0].tracks[0].bound.content_sha256(),"catalogReceipts":[{"cacheScope":"licensed-backing-style-catalog-v1","cacheKey":key,"responseSha256":digest}],
        "previewReceipt":{"requestedUrl":"https://audio-ssl.itunes.apple.com/clip.m4a","responseUrl":"https://audio-ssl.itunes.apple.com/clip.m4a",
            "httpStatus":200,"bodyBytes":1000,"bodySha256":"a".repeat(64),"matched":false}});
    let diagnostic=json!({"stage":"album_first_licensed_context","evidence":{"contexts":[],"styleContexts":[],
        "attempts":[{"track":0,"status":"held","checks":[{"status":"preview_mismatch","metadata":context}]}]}});
    let captured=Arc::new(std::sync::Mutex::new(None));let seen=captured.clone();
    let (base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
        if request.starts_with("POST /v1/chat/completions ") {
            let body:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
            let has_lead=packet["licensedStyleLeads"][0]["classification"]=="Pop";
            *seen.lock().unwrap()=Some(body);
            return ("200 OK".into(),reply(json!({"candidate":null,"selectionReason":"Unverified compatible catalog style; preview mismatch remains unresolved",
                "genre":null,"year":null,"discOrder":[],"trackGenres":[{"track":0,"genre":if has_lead{"Pop"}else{"Instrumental"}}],"trackYears":[],"albumCredit":null})));
        }
        ("200 OK".into(),json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string())
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg")).with_apple_catalog("https://itunes.apple.com");
    let config=AutoTagConfig{remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),
        llm_provider:Some("openai".into()),llm_model:Some("scripted/album-first".into()),..Default::default()};
    let (answer,model_diagnostic,_)=research_album(&groups,&request,&[],&[],&[],&[diagnostic],&config,
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},None,&AtomicBool::new(false),&BTreeMap::new()).await;
    drop(stop);server.join().unwrap();
    let body=captured.lock().unwrap().clone().expect("ordinary research packet");
    let packet:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(packet["licensedStyleLeads"][0]["classification"],"Pop","held native preview evidence currently disappears before ordinary genre judgment: {packet}");
    assert_eq!(packet["licensedStyleLeads"][0]["previewStatus"],"preview_mismatch");
    assert_eq!(model_diagnostic["licensedStyleLeads"],packet["licensedStyleLeads"],"retain the actual safe lead context in native model provenance");
    let prompt=body["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("UNVERIFIED metadata-only")&&prompt.contains("Only a genre task without referenceRequired"));
    assert!(prompt.contains("separate them with \"; \""),"album-wide genres must reach the writer \";\"-separated");
    assert!(packet.get("licensedStyleContexts").is_none());
    assert!(!packet["estimateReferences"].as_array().is_some_and(|rows|rows.iter().any(|r|r["source"]["kind"]=="licensed-backing-style")));
    let public=packet["licensedStyleLeads"].to_string();
    for private in ["inputSha256","responseSha256","catalogReceipts","previewReceipt","bodyBytes","previewUrl","httpStatus","date","year","position","disc",root.to_str().unwrap()] {
        assert!(!public.contains(private),"classification lead must not expose private proof or authorize dates/positions: {private}");
    }
    assert_eq!(answer.track_genres[0].genre.as_deref(),Some("Pop"));
    assert!(answer.track_years.is_empty()&&answer.year.is_none()&&answer._disc_order.is_empty()&&answer.candidate.is_none(),"style research creates no dates, positions or edition choice");
    assert!(answer.scoped_estimates.is_empty(),"unverified leads cannot become native reference authority");
}

#[tokio::test]
async fn public_release_context_reaches_year_judgment_with_the_competing_program_date() {
    let root = super::super::tests::temp_root();
    let album = root.join("Beyoncé/God Bless The USA!");
    let queue = WriteQueue::default();
    make_track(&queue, &album, "God Bless The USA", "God Bless The USA!", "Beyoncé", 4, false).await;
    let (groups, _) = inventory(&album, &queue).unwrap();
    let request = build_lookup_request(&album).unwrap();
    let context = json!({"track":0,"title":"God Bless The USA","performer":"Beyoncé","seconds":4.0,
        "scope":"commercial_release_context_only_not_original_edition",
        "sources":[{"authority":"Sony Music","published":"2011-05-09"},
            {"authority":"CNN Press Room","published":"2011-05-05"}],
        "alternatives":[{"provider":"kuwo","date":"2008-01-01","scope":"related_program_date_unbound_cut"}]});
    let expected = json!([context]);
    let comparison = expected.clone();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        assert!(request.starts_with("POST /v1/chat/completions "));
        let body:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        let packet:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let seen = packet["publicReleaseContexts"] == comparison;
        ("200 OK".into(), reply(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],
            "trackGenres":[],"trackYears":[{"track":0,"year":if seen{json!("2011")}else{Value::Null},
                "interpretation":"commercial-release","basis":"Sony charity sale and CNN premiere; 2008 is a related unbound program"}]})))
    });
    let providers = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"));
    let cache = CacheState::new_in(root.join("cache")); assert!(cache.initialize(None));
    let config = AutoTagConfig { remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),
        llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
        llm_model:Some("scripted/album-first".into()),..Default::default() };
    let (answer, diagnostic, _) = research_album(&groups, &request, &[], &[], &[],
        &[json!({"stage":"album_first_public_release_context","evidence":{"contexts":expected}})],
        &config, AutoTagServices {providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},
        None, &AtomicBool::new(false), &BTreeMap::new()).await;
    drop(stop); server.join().unwrap();
    assert_eq!(answer.track_years[0].year.as_deref(), Some("2011"),
        "ordinary research must pass both primary reports and the alternative before the model can estimate a commercial year");
    assert_eq!(diagnostic["yearEstimates"][0]["interpretation"], "commercial-release");
}

const MB: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

#[tokio::test]
async fn ordinary_candidate_packet_reports_strict_full_local_coverage() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions");
    let queue = WriteQueue::default();
    let mut paths = Vec::new();
    for index in 0..3 {
        paths.push(make_track(&queue, &album, &format!("Song {index}"), "Sessions", "Solo", 2, false).await);
    }
    for (index, path) in paths.iter().enumerate() {
        write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
            "albumArtist":"Solo","year":"2007","trackNumber":index+1,"discNumber":1
        })).unwrap()).await.unwrap();
    }
    let (groups, _) = inventory(&album, &queue).unwrap();
    let (_, base_request) = lookup(&album, &queue).unwrap();
    let candidate = AlbumCandidate {
        source: LookupSource::Musicbrainz,
        musicbrainz_album_id: Some(MB.into()),
        album: Some("Sessions".into()),
        artist: Some("Solo".into()),
        ..Default::default()
    };
    let cases = [
        // Initial provider credibility can include only a subset of local recordings.
        ("partial", Some(2), 200, true, None, false, false, false, true),
        // Strict provider mapping is authoritative even without initial credibility.
        ("full", Some(3), 200, false, None, false, false, true, true),
        ("zero", Some(0), 200, true, None, false, false, false, false),
        ("unavailable", None, 503, true, None, false, false, false, false),
        ("held_track", Some(3), 200, true, Some(2), false, false, false, true),
        // A held position field does not unbind a uniquely matched recording.
        ("held_position", Some(3), 200, true, None, true, false, true, true),
        ("version_mismatch", Some(3), 200, true, None, false, true, false, true),
    ];

    for (label, remote_count, http_status, initially_credible, held_track, held_position, version_mismatch, expected_full, expected_eligible) in cases {
        let mut request = base_request.clone();
        if held_position {
            request.tracks[0].disc_number = Some(2);
        }
        let release = json!({
            "id":MB,"title":"Sessions","date":"2007-01-01","status":"Official",
            "artist-credit":[{"name":"Solo","artist":{"name":"Solo"}}],
            "media":[{"position":1,"format":"CD","track-count":remote_count.unwrap_or(0),
                "tracks":(0..remote_count.unwrap_or(0)).map(|index|json!({
                    "position":index+1,"number":(index+1).to_string(),"title":if version_mismatch && index == 2 {"Song 2 (Live)".to_owned()} else {format!("Song {index}")},
                    "length":2000,"artist-credit":[{"name":"Solo"}],
                    "recording":{"id":format!("11000000-0000-4000-8000-{index:012x}"),"title":format!("Song {index}"),
                        "length":2000,"video":false,"artist-credit":[{"name":"Solo","artist":{"name":"Solo"}}]}
                })).collect::<Vec<_>>()
            }]
        });
        let captured = Arc::new(std::sync::Mutex::new(None));
        let seen = captured.clone();
        let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |wire| {
            if wire.starts_with("GET /mb/release/") {
                (if http_status == 200 { "200 OK" } else { "503 Service Unavailable" }.into(), release.to_string())
            } else if wire.starts_with("GET /mb/artist/") {
                ("200 OK".into(), json!({"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb","name":"Solo","genres":[]}).to_string())
            } else if wire.starts_with("POST /v1/chat/completions ") {
                let body:Value=serde_json::from_str(wire.split_once("\r\n\r\n").unwrap().1).unwrap();
                let packet:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                *seen.lock().unwrap()=Some(packet);
                ("200 OK".into(),reply(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],
                    "trackGenres":[],"trackYears":[],"albumCredit":null})))
            } else {
                ("200 OK".into(),json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string())
            }
        });
        let providers = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"))
            .with_apple_catalog(&format!("{base}/apple"));
        let cache = CacheState::new_in(root.join(format!("cache-{label}")));
        assert!(cache.initialize(None));
        let config = AutoTagConfig {
            remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),
            llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
            llm_model:Some("scripted/album-first".into()),..Default::default()
        };
        let initial_matches = if initially_credible {
            vec![Match { row:0, album:&candidate, tracks:Vec::new() }]
        } else { Vec::new() };
        let holds = held_track.map(|index| BTreeMap::from([(index, "recording_identity_hold")])).unwrap_or_default();
        let (_, diagnostic, _) = research_album(&groups, &request, &[&candidate], &initial_matches, &[], &[],
            &config, AutoTagServices {providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},
            None, &AtomicBool::new(false), &holds).await;
        drop(stop);
        server.join().unwrap();
        let packet = captured.lock().unwrap().clone().expect("ordinary album research packet");
        let row = &packet["candidates"][0];
        assert_eq!(row["releaseId"], MB, "{label}: candidate identity must be retained");
        assert_eq!(row["fullLocalMatch"], expected_full, "{label}: {row}");
        assert_eq!(row["closestEligible"], expected_eligible, "{label}: partial matches remain eligible");
        println!("candidate coverage {label}: {}", json!({"releaseId":row["releaseId"],
            "fullLocalMatch":row["fullLocalMatch"],"closestEligible":row["closestEligible"],"localMapping":row["localMapping"]}));
        match label {
            "partial" => {
                assert_eq!(row["localMapping"].as_array().unwrap().len(), 3);
                assert_eq!(row["localMapping"][0]["status"], "mapped");
                assert_eq!(row["localMapping"][1]["status"], "mapped");
                assert_eq!(row["localMapping"][2]["status"], "unmapped");
            }
            "zero" => assert!(row["localMapping"].as_array().unwrap().iter().all(|entry| entry["status"] == "unmapped")),
            "unavailable" => assert!(row["localMapping"].as_array().unwrap().is_empty(), "unavailable raw evidence must remain absent"),
            "held_track" => assert_eq!(row["localMapping"][2]["reason"], "recording_identity_hold"),
            "held_position" => assert_eq!(row["localMapping"][0]["heldFields"], json!(["trackNumber"])),
            "version_mismatch" => assert_eq!(row["localMapping"][2]["reason"], "recording_title_credit_version_or_duration_mismatch"),
            _ => assert!(row["localMapping"].as_array().unwrap().iter().all(|entry| entry["status"] == "mapped")),
        }
        assert_eq!(diagnostic["status"], "received", "{label}: the loopback model response should complete the packet path");
    }
}

#[tokio::test]
async fn joint_album_credits_are_not_mistaken_for_a_local_compilation() {
    let root=super::super::tests::temp_root();let album=root.join("Lead/Shared Sessions");let queue=WriteQueue::default();
    for(i,artist)in ["Lead","Guest","Guest","Guest"].into_iter().enumerate(){
        let path=make_track(&queue,&album,&format!("Song {i}"),"Shared Sessions",artist,(i+1)as u32,false).await;
        if i<2{write_track_queued(&queue,path,serde_json::from_value(json!({"albumArtist":"Lead & Guest"})).unwrap()).await.unwrap();}
    }
    let(groups,_)=inventory(&album,&queue).unwrap();
    assert!(!album_credit_options(&groups,Some("Lead")).iter().any(|v|v.kind=="compilation"),
        "alternating the named joint artists does not turn their album into Various Artists");
}

#[tokio::test]
async fn duplicate_positions_do_not_block_an_independent_year_estimate_or_change_positions() {
    Box::pin(duplicate_year_case("positions",true)).await;
    Box::pin(duplicate_year_case("title",false)).await;
    Box::pin(duplicate_year_case("year",false)).await;
    Box::pin(duplicate_year_case("recording-id",false)).await;
    Box::pin(duplicate_year_case("performer",false)).await;
    Box::pin(duplicate_year_case("unrelated-year",false)).await;
    Box::pin(duplicate_year_case("unrelated-blank",true)).await;
}

async fn duplicate_year_case(case:&str,allowed:bool){
    let root=super::super::tests::temp_root();let album=root.join("Solo/Sessions");std::fs::create_dir_all(&album).unwrap();
    let queue=WriteQueue::default();let paths=[album.join("A.flac"),album.join("B.flac")];
    assert!(std::process::Command::new("ffmpeg").args(["-nostdin","-v","error","-f","lavfi","-i","sine=frequency=437:duration=2","-c:a","flac"])
        .arg(&paths[0]).status().unwrap().success());
    std::fs::copy(&paths[0],&paths[1]).unwrap();
    for(i,path)in paths.iter().enumerate(){
        let mut patch=json!({"title":if case=="title"&&i==1{"Other Song"}else{"Song"},
            "artist":if case=="performer"&&i==1{"Other"}else{"Solo"},"album":"Sessions","albumArtist":"Solo","trackNumber":i+1,"discNumber":1,"genre":"Pop"});
        if i==1&&case!="unrelated-year"{patch["year"]=json!(if case=="year"{"2022"}else{"2021"});}
        if case=="recording-id"{patch["musicbrainzTrackId"]=json!(if i==0{"10000000-0000-4000-8000-000000000001"}else{"20000000-0000-4000-8000-000000000001"});}
        write_track_queued(&queue,path.clone(),serde_json::from_value(patch).unwrap()).await.unwrap();
    }
    let other=album.join("C.flac");
    if matches!(case,"unrelated-year"|"unrelated-blank"){
        assert!(std::process::Command::new("ffmpeg").args(["-nostdin","-v","error","-f","lavfi","-i","sine=frequency=733:duration=2","-c:a","flac"]).arg(&other).status().unwrap().success());
        let mut patch=json!({"title":"Unrelated","artist":"Solo","album":"Sessions","albumArtist":"Solo","trackNumber":3,"discNumber":1,"genre":"Pop"});
        if case=="unrelated-year"{patch["year"]=json!("2021");}
        write_track_queued(&queue,other.clone(),serde_json::from_value(patch).unwrap()).await.unwrap();
    }
    let other_before=other.exists().then(||std::fs::read(&other).unwrap());
    let sibling=std::fs::read(&paths[1]).unwrap();
    let(base,stop,server)=super::super::collection_tests::review_fixture_server(|request|{
        let body=if request.starts_with("POST /v1/chat/completions "){
            reply(json!({"candidate":null,"genre":null,"year":"2021","discOrder":[],"trackGenres":[]}))
        }else{json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()};
        ("200 OK".into(),body)
    });
    let result=run(&root,&album,&queue,&base).await;drop(stop);server.join().unwrap();
    let tags=read_track_metadata_without_lyrics(&paths[0]).unwrap();
    assert_eq!(tags.year.as_deref(),allowed.then_some("2021"),
        "position conflict remains protected while an independently scoped, matching year may be estimated: {case}");
    assert_eq!(tags.track_number,Some(1));assert_eq!(std::fs::read(&paths[1]).unwrap(),sibling);
    assert!(result.diagnostics.iter().any(|d|d["stage"]=="duplicate_metadata_conflict"));
    if let Some(before)=other_before{assert_eq!(std::fs::read(&other).unwrap(),before,"a duplicate proof cannot authorize an unrelated recording");}
    if allowed{
        assert_eq!(result.reason_code.as_deref(),Some("duplicate_metadata_conflict"));
        assert!(result.field_review.iter().any(|r|r.field==Field::Year&&r.status=="applied"&&json!(r)["origin"]=="modelEstimate"));
    }
}

#[tokio::test]
async fn model_compilation_credit_and_track_years_preserve_companions_and_performers() {
    let root=super::super::tests::temp_root();let album=root.join("Lead/Mixed Sessions");let queue=WriteQueue::default();
    let mut paths=Vec::new();
    for(i,(title,artist))in [("North","Lead feat. Guest"),("South","Lead"),("West","Other"),("East","Third")].into_iter().enumerate(){
        let path=make_track(&queue,&album,title,"Mixed Sessions",artist,(i+1)as u32,false).await;
        let mut patch=json!({"trackNumber":i+1,"discNumber":1,"genre":"Pop"});
        if i<2{patch["albumArtist"]=json!("Lead");patch["year"]=json!("2020");}
        write_track_queued(&queue,path.clone(),serde_json::from_value(patch).unwrap()).await.unwrap();paths.push(path);
    }
    let untouched:Vec<_>=paths[..2].iter().map(|p|crate::commands::mutations::track_payload_digest(p).unwrap()).collect();
    let result=credit_fixture_run(&root,&album,&queue,"compilation",false).await;
    for(i,path)in paths.iter().enumerate(){
        let tags=read_track_metadata_without_lyrics(path).unwrap();
        assert_eq!(tags.album_artist.as_deref(),Some(if i<2{"Lead"}else{"Various Artists"}),
            "AI may classify the mixed local album, but cannot borrow its containing artist for unrelated blank credits");
        assert_eq!(tags.year.as_deref(),Some("2020"),
            "preserve captured dates; blanks take only the year two distinct local songs agree on, never the model's");
    }
    // Companions keep their credit and date; the joined-credit split may rewrite their performer list only.
    for(path,payload)in paths[..2].iter().zip(&untouched){assert_eq!(&crate::commands::mutations::track_payload_digest(path).unwrap(),payload);}
    assert_eq!(read_track_metadata_without_lyrics(&paths[2]).unwrap().artist.as_deref(),Some("Other"));
    assert!(result.field_review.iter().filter(|r|r.status=="applied").all(|r|matches!(json!(r)["origin"].as_str(),Some("modelEstimate"|"libraryInference"))));
}

#[tokio::test]
async fn model_can_choose_a_unanimous_companion_album_credit_without_rewriting_performers() {
    let root=super::super::tests::temp_root();let album=root.join("Lead/Shared Sessions");let queue=WriteQueue::default();
    let mut paths=Vec::new();
    for(i,artist)in ["Lead","Guest","Lead"].into_iter().enumerate(){
        let path=make_track(&queue,&album,&format!("Song {i}"),"Shared Sessions",artist,(i+1)as u32,false).await;
        let mut patch=json!({"trackNumber":i+1,"discNumber":1,"year":"2020","genre":"Pop"});
        if i<2{patch["albumArtist"]=json!("Lead & Guest");}
        write_track_queued(&queue,path.clone(),serde_json::from_value(patch).unwrap()).await.unwrap();paths.push(path);
    }
    let before=std::fs::read(&paths[0]).unwrap();
    credit_fixture_run(&root,&album,&queue,"companion-credit",false).await;
    let tags=read_track_metadata_without_lyrics(&paths[2]).unwrap();
    assert_eq!(tags.album_artist.as_deref(),Some("Lead & Guest"),"the local album credit is independent of a solo track performer");
    assert_eq!(tags.artist.as_deref(),Some("Lead"));assert_eq!(std::fs::read(&paths[0]).unwrap(),before);
}

#[tokio::test]
async fn model_credit_choice_rejects_arbitrary_indices_and_a_single_unrelated_outlier() {
    for invalid in [false,true]{
        let root=super::super::tests::temp_root();let album=root.join("Lead/Sessions");let queue=WriteQueue::default();
        let mut paths=Vec::new();
        for(i,artist)in ["Lead","Lead feat. Guest","Other"].into_iter().enumerate(){
            let path=make_track(&queue,&album,&format!("Song {i}"),"Sessions",artist,(i+1)as u32,false).await;
            let mut patch=json!({"trackNumber":i+1,"discNumber":1,"year":"2020","genre":"Pop"});
            if i<2{patch["albumArtist"]=json!("Lead");}
            write_track_queued(&queue,path.clone(),serde_json::from_value(patch).unwrap()).await.unwrap();paths.push(path);
        }
        credit_fixture_run(&root,&album,&queue,"compilation",invalid).await;
        assert_eq!(read_track_metadata_without_lyrics(&paths[2]).unwrap().album_artist.as_deref(),Some("Lead"),
            "one foreign performer does not establish a compilation and an unknown option can never become an album credit; \
             the blank takes only the credit the other local songs agree on");
    }
}

async fn credit_fixture_run(root:&Path,album:&Path,queue:&WriteQueue,kind:&'static str,invalid:bool)->AutoTagRunResult{
    let(base,stop,server)=super::super::collection_tests::review_fixture_server(move|request|{
        let body=if request.starts_with("POST /v1/chat/completions "){
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            let local=packet["groups"].as_array().unwrap().iter().flat_map(|g|g["tracks"].as_array().unwrap());
            assert!(local.clone().any(|r|r["albumArtist"].is_string()),
                "the model must see existing album credits separately from performers before classifying a local collection");
            assert!(local.clone().all(|r|r["albumArtists"].is_array()),"captured structured credits remain explicit context");
            let choice=packet["albumCreditOptions"].as_array().into_iter().flatten()
                .find(|v|v["kind"]==kind).map(|v|v["id"].clone()).unwrap_or(Value::Null);
            let years=packet["groups"].as_array().into_iter().flatten()
                .flat_map(|g|g["tracks"].as_array().into_iter().flatten())
                .filter_map(|row|match row["title"].as_str(){
                    Some("West")=>Some(json!({"track":row["track"],"year":"2014","interpretation":"documented-circulation","basis":"Dated exact remix program"})),
                    Some("East")=>Some(json!({"track":row["track"],"year":"2012","interpretation":"commercial-release","basis":"Dated compatible commercial recording"})),_=>None}).collect::<Vec<_>>();
            reply(json!({"candidate":null,"selectionReason":null,"genre":null,"year":null,"discOrder":[],"trackGenres":[],
                "albumCredit":if invalid{json!(999)}else{choice},
                "trackYears":if kind=="compilation"{json!(years)}else{json!([])}}))
        }else{json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()};
        ("200 OK".into(),body)
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"))
        .with_apple_catalog(&format!("{base}/apple"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let result=resolve_and_apply_album(album,&AutoTagConfig{album_first_fallback:true,remote_lookup_enabled:Some(true),
        discogs_enabled:Some(false),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),
        llm_provider:Some("openai".into()),llm_model:Some("scripted/album-first".into()),..Default::default()},
        AutoTagServices{providers:&providers,cache:&cache,queue,alias_file:&root.join("aliases.json")},
        &AtomicBool::new(false),|_,_|{},|_,_,_|{}).await.unwrap();
    drop(stop);server.join().unwrap();result
}

#[test]
fn recording_program_context_reaches_estimates_with_its_single_recording_scope() {
    let context=json!({"provider":"kuwo","releaseId":"42","album":"Sessions (Night Remix)",
        "artist":"Solo","year":"2021","reason":"compatible_recording_program_context_only_not_original_pressing",
        "trackCount":1,"matchedTracks":1,"matchedAssets":1,
        "tracks":[{"title":"Song (Night Remix)","artist":"Solo","durationMs":200000.0,"track":1,"year":"2021"}]});
    assert_eq!(source_album_context(&[json!({"stage":"album_first_source_context","program":context.clone()})]),vec![context],
        "single-recording estimate context must not disappear at the old four-asset compilation gate");
}

#[test]
fn local_note_packet_projects_only_safe_unverified_metadata() {
    let context=json!({"album":"Sessions","artist":"Solo","date":"2021-04-07",
        "scope":"unverified_local_note_date_claim","privateNote":"operator /Users/private/file"});
    let packet=|context:Value|source_local_note_context(&[json!({"stage":"album_first_local_note_context","context":context})]);
    let mut safe=context.clone();safe.as_object_mut().unwrap().remove("privateNote");
    assert_eq!(packet(context.clone()),Some(safe));
    for (field,value) in [("album","/Users/private/file"),("artist","https://private.example"),
        ("date","private"),("scope","verified_release_fact")] {
        let mut invalid=context.clone();invalid[field]=json!(value);assert!(packet(invalid).is_none());
    }
}

#[tokio::test]
async fn dated_exact_album_note_reaches_year_judgment_as_an_unverified_claim() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions (Night Remix)");
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, "Target (Night Remix)", "Sessions (Night Remix)", "Solo", 4, false).await;
    write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
        "albumArtist":"Solo","discNumber":1,"trackNumber":1,"genre":"Electronic"
    })).unwrap()).await.unwrap();
    let note = "2021年04月07日Solo发行专辑《Sessions (Night Remix)》。 private operator note";
    let (bytes, _, _) = encoding_rs::GB18030.encode(note);
    std::fs::write(album.join("Sessions (Night Remix)简介.txt"), bytes).unwrap();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(|request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            let context = &packet["localReleaseContext"];
            let valid = context == &json!({"album":"Sessions (Night Remix)","artist":"Solo",
                "date":"2021-04-07","scope":"unverified_local_note_date_claim"});
            assert!(!packet.to_string().contains("private operator") && !packet.to_string().contains("简介.txt"));
            reply(json!({"candidate":null,"genre":null,"year":if valid {json!("2021")}else{Value::Null},
                "discOrder":[],"trackGenres":[]}))
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(),body)
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"))
        .with_apple_catalog(&format!("{base}/apple"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let result=resolve_and_apply_album(&album,&AutoTagConfig {album_first_fallback:true,
        remote_lookup_enabled:Some(true),discogs_enabled:Some(false),llm_api_key:Some("test-only".into()),
        llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
        llm_model:Some("scripted/album-first".into()),..Default::default()},
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},
        &AtomicBool::new(false),|_,_|{},|_,_,_|{}).await.unwrap();
    drop(stop);server.join().unwrap();
    assert_eq!(read_track_metadata_without_lyrics(&path).unwrap().year,None,
        "an unverified local note still reaches judgment but cannot authorize a date without a bound source");
    assert!(!result.field_review.iter().any(|r|r.field==Field::Year&&r.status=="applied"));
}

#[tokio::test]
async fn hosted_field_worklist_identifies_missing_genre_without_retagging_context() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions");
    let queue = WriteQueue::default();
    let existing = make_track(&queue, &album, "A Context", "Sessions", "Solo", 2, false).await;
    let missing = make_track(&queue, &album, "B Target", "Sessions", "Solo", 4, false).await;
    for (i,path) in [&existing, &missing].into_iter().enumerate() {
        let mut patch=json!({"albumArtist":"Solo","discNumber":1,"trackNumber":i+1,"year":"2007"});
        if i==0 { patch["genre"]=json!("Rock"); }
        write_track_queued(&queue,path.clone(),serde_json::from_value(patch).unwrap()).await.unwrap();
    }
    let context_before=std::fs::read(&existing).unwrap();
    let (base,stop,server)=super::super::collection_tests::review_fixture_server(|request| {
        let body=if request.starts_with("GET /apple/search?") {
            json!({"results":[{"wrapperType":"track","kind":"song","collectionId":1,"trackId":2,
                "collectionName":"Sessions","artistName":"Solo","trackName":"B Target",
                "trackTimeMillis":4000,"primaryGenreName":"Pop"}]}).to_string()
        } else if request.starts_with("POST /v1/chat/completions ") {
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(envelope["model"], "scripted/album-first",
                "an unbounded recommendation must not enable OpenRouter's implicit web plugin");
            assert!(envelope.get("tools").is_none());
            assert!(envelope.get("plugins").is_none());
            assert!(packet.get("webGenreResearchTracks").is_none(),
                "a genre observation without a mapped unclassified recording must not enable explicit search");
            // The assistant receives a complete album for judgment, but must
            // know which fields require work rather than repeat tagged context.
            let tasks=packet["fieldTasks"]==json!([{"track":1,"field":"genre"}]);
            reply(json!({"candidate":null,"genre":"Rock","year":null,"discOrder":[],
                "trackGenres":if tasks {json!([{"track":1,"genre":"Pop"}])}else{json!([])}}))
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(),body)
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"))
        .with_apple_catalog(&format!("{base}/apple"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let result=resolve_and_apply_album(&album,&AutoTagConfig {album_first_fallback:true,
        remote_lookup_enabled:Some(true),discogs_enabled:Some(false),llm_api_key:Some("test-only".into()),
        llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
        llm_model:Some("scripted/album-first:online".into()),..Default::default()},
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},
        &AtomicBool::new(false),|_,_|{},|_,_,_|{}).await.unwrap();
    drop(stop);server.join().unwrap();
    assert_eq!(read_track_metadata_without_lyrics(&missing).unwrap().genre.as_deref(),Some("Pop"),
        "the native missing-field worklist must reach the assistant and its guarded apply path");
    assert_eq!(std::fs::read(&existing).unwrap(),context_before);
    assert!(result.field_review.iter().any(|r|r.file_name=="B Target.wav"&&r.field==Field::Genre
        &&r.status=="applied"&&json!(r)["origin"]=="modelEstimate"));
}

#[tokio::test]
async fn ordinary_genre_fallback_allows_context_for_mapped_unclassified_recording() {
    const PERFORMER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const RECORDING: &str = "14000000-0000-4000-8000-000000000001";
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Evening Single");
    let queue = WriteQueue::default();
    let studio = make_track(&queue, &album, "A Evening", "Evening Single", "Solo", 4, false).await;
    let dub = make_track(&queue, &album, "B Evening (dub)", "Evening Single", "Solo", 7, false).await;
    let existing = make_track(&queue, &album, "C Companion", "Evening Single", "Solo", 9, false).await;
    for (index, path) in [&studio, &dub, &existing].into_iter().enumerate() {
        let mut patch = json!({"albumArtist":"Solo","discNumber":1,"trackNumber":index+1,"year":"2007"});
        if index == 0 {
            patch["musicbrainzAlbumId"] = json!(MB);
            patch["musicbrainzTrackId"] = json!(RECORDING);
        }
        if index == 2 {
            patch["genre"] = json!("Soul");
        }
        write_track_queued(&queue, path.clone(), serde_json::from_value(patch).unwrap()).await.unwrap();
    }
    let payload = crate::commands::mutations::track_payload_digest(&studio).unwrap();
    let dub_before = std::fs::read(&dub).unwrap();
    let existing_before = std::fs::read(&existing).unwrap();
    let release = json!({"id":MB,"title":"Evening Single","date":"2007-01-01","status":"Official",
        "artist-credit":[{"name":"Solo","artist":{"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb","name":"Solo"}}],
        "media":[{"position":1,"format":"Digital Media","track-count":1,"tracks":[
            {"position":1,"number":"1","title":"A Evening","length":4000,"artist-credit":[{"name":"Solo"}],
                "recording":{"id":RECORDING,"title":"A Evening","length":4000,"video":false,
                    "artist-credit":[{"name":"Solo","artist":{"id":PERFORMER,"name":"Solo"}}]}}
        ]}]});
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("GET /mb/release/aaaaaaaa-") {
            release.to_string()
        } else if request.starts_with("GET /mb/artist/bbbbbbbb-") {
            json!({"id":PERFORMER,"name":"Solo","genres":[{"name":"Soul","count":3},{"name":"Pop","count":5},
                {"name":"Rock","count":-1}],"tags":[{"name":"Charts","count":500}]}).to_string()
        } else if request.starts_with("POST /v1/chat/completions ") {
            // Script an estimate and a hold independently of the prompt under test.
            reply(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],
                "trackGenres":[{"track":0,"genre":"Soul"}]}))
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = run_with_model(&root, &album, &queue, &base, "scripted/album-first:online").await;
    drop(stop);
    let requests = server.join().unwrap();
    let model = requests.iter().find(|request| request.starts_with("POST /v1/chat/completions ")).unwrap();
    let envelope: Value = serde_json::from_str(model.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert!(envelope.get("tools").is_none());
    assert_eq!(envelope["model"], "scripted/album-first");
    assert_eq!(envelope["response_format"]["json_schema"]["name"], "AlbumFirstFallback");
    assert!(envelope.get("plugins").is_none());
    let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(packet["fieldTasks"], json!([{"track":0,"field":"genre"},{"track":1,"field":"genre"}]));
    assert_eq!(packet["googleOverview"]["status"], "unavailable");
    assert_eq!(packet["groups"][0]["tracks"][0]["recordingId"], RECORDING);
    assert_eq!(packet["groups"][0]["tracks"][2]["genre"], "Soul");
    assert_eq!(packet["artistGenreContexts"], json!([{
        "provider":"musicbrainz","artistId":PERFORMER,"performer":"Solo","tracks":[0],
        "genres":[{"name":"Pop","count":5},{"name":"Soul","count":3}],
        "scope":"artist_genres_context_only_not_recording_classification"
    }]), "the request must supply all positive bounded artist genre votes for only the recording-bound missing genre");
    assert_eq!(requests.iter().filter(|request| request.starts_with("GET /mb/artist/bbbbbbbb-")).count(), 1);
    let candidate = packet["candidates"].as_array().unwrap().iter().find(|row| row["releaseId"] == MB).unwrap();
    assert!(candidate["genre"].is_null());
    assert_eq!(candidate["localMapping"][0]["status"], "mapped");
    assert_eq!(candidate["localMapping"][1]["status"], "unmapped");

    let tags = read_track_metadata_without_lyrics(&studio).unwrap();
    assert_eq!(tags.genre, None);
    assert_eq!(tags.artist.as_deref(), Some("Solo"));
    assert_eq!(tags.comment.as_deref(), Some("preserve sentinel"));
    assert_eq!(crate::commands::mutations::track_payload_digest(&studio).unwrap(), payload);
    assert_eq!(std::fs::read(&dub).unwrap(), dub_before);
    assert_eq!(std::fs::read(&existing).unwrap(), existing_before);
    assert!(result.field_review.iter().any(|row| row.file_name == "A Evening.wav" && row.field == Field::Genre
        && row.status == "held" && json!(row)["suggestion"]["value"] == "Soul"));
    assert!(result.field_review.iter().any(|row| row.file_name == "B Evening (dub).wav" && row.field == Field::Genre
        && row.status == "held"));

    let prompt = envelope["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("Give one short explanation grounded in supplied context or identify the value as a guess"),
        "unsourced review suggestions must be allowed but labelled");
    assert!(!prompt.contains("Use the web search tool"));
    assert!(prompt.contains("Missing catalog genre does not by itself require null"),
        "the request must explicitly permit an estimate for an identified recording without a catalog genre");
    assert!(prompt.contains("estimate a broad musical family")
        && prompt.contains("the exact version is uncertain and could change the classification")
        && prompt.contains("track-specific classifications remain unresolved"),
        "the permission applies to broad, supported estimates and keeps version and track conflicts eligible for holds");
}

#[tokio::test]
async fn user_authorized_local_order_fills_held_positions_without_claiming_provider_truth() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions");
    let queue = WriteQueue::default();
    let known = make_track(&queue, &album, "Known", "Sessions", "Solo", 2, false).await;
    let unknown = make_track(&queue, &album, "Unknown", "Sessions", "Solo", 4, false).await;
    for path in [&known, &unknown] {
        write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
            "albumArtist":"Solo", "discNumber":1, "year":"2007", "genre":"Rock"
        })).unwrap()).await.unwrap();
    }
    let before = std::fs::read(&known).unwrap();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(|request| {
        let body = if request.starts_with("GET /apple/search?") {
            json!({"results":[{"wrapperType":"track","kind":"song","collectionId":1,"trackId":2,
                "collectionName":"Sessions","artistName":"Solo","trackName":"Known",
                "trackTimeMillis":2000,"trackNumber":7,"discNumber":2}]}).to_string()
        } else if request.starts_with("POST /v1/chat/completions ") {
            reply(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],"trackGenres":[]}))
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let providers = ProviderState::at(ProviderState::new().http(),
        &format!("{base}/mb"), &format!("{base}/dg"))
        .with_apple_catalog(&format!("{base}/apple"));
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let result = resolve_and_apply_album(&album, &AutoTagConfig {
        album_first_fallback:true, remote_lookup_enabled:Some(true), discogs_enabled:Some(false),
        ..Default::default()
    }, AutoTagServices {providers:&providers,cache:&cache,queue:&queue,
        alias_file:&root.join("aliases.json")}, &AtomicBool::new(false), |_,_|{}, |_,_,_|{}).await.unwrap();
    drop(stop);
    server.join().unwrap();
    assert!(result.diagnostics.iter().any(|d| d["companionPositionConflicts"].as_array()
        .is_some_and(|rows| !rows.is_empty())), "the catalog order was observed, then held");
    assert_eq!(read_track_metadata_without_lyrics(&known).unwrap().track_number, Some(1));
    assert_eq!(read_track_metadata_without_lyrics(&unknown).unwrap().track_number, Some(2));
    assert_ne!(std::fs::read(&known).unwrap(), before);
    assert!(result.field_review.iter().any(|r|r.file_name=="Known.wav"&&r.field==Field::TrackNumber
        &&json!(r)["origin"]=="localOrdering"));
}

#[tokio::test]
async fn estimate_context_excludes_private_paths_and_urls_in_provider_values() {
    let root = super::super::tests::temp_root();
    let album = root.join("Artist/Record");
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, "Song", "Record", "Artist", 1, false).await;
    let (groups, _) = inventory(&album, &queue).unwrap();
    let source = RecordingSource::capture(&path).unwrap();
    for unsafe_value in ["/Users/name/private", "https://example.org/private", r"C:\private\folder"] {
        let observations: Vec<_> = ["Apple", "Discogs"].into_iter().map(|authority| fields::Observation {
            file_name: "Song.wav".into(), input_sha256: source.content_sha256().into(),
            field: Field::Genre, value: json!(unsafe_value), authority: authority.into(),
            source: format!("https://example.org/{authority}"), scope: Field::Genre.scope(),
        }).collect();
        let preview = fields::review_album(&album, fields::FieldReviewRequest {
            apply: false, observations: observations.clone(),
        }, &queue, &AtomicBool::new(false)).await.unwrap();
        assert!(preview.field_review.iter().any(|row| row.field == Field::Genre && row.status == "proposed"));
        let context = field_evidence_context(&groups, &preview.field_review, &observations);
        assert!(!context.iter().any(|row| row["field"] == "genre"),
            "private provider values cannot enter native model context: {context:?}");
    }
}

#[tokio::test]
async fn estimate_context_includes_corroborated_fields_without_applying_or_hiding_conflicts() {
    let root = super::super::tests::temp_root();
    let album = root.join("Artist/Record");
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, "Song", "Record", "Artist", 1, false).await;
    let other = make_track(&queue, &album, "Other", "Record", "Artist", 1, false).await;
    let (groups, _) = inventory(&album, &queue).unwrap();
    let source = RecordingSource::capture(&path).unwrap();
    let vote = |field, value, authority: &str| fields::Observation {
        file_name: "Song.wav".into(), input_sha256: source.content_sha256().into(),
        field, value, authority: authority.into(), source: format!("https://example.org/{authority}"),
        scope: field.scope(),
    };
    let mut observations = vec![
        vote(Field::Year, json!("2007"), "Apple"),
        vote(Field::Year, json!("2007"), "MusicBrainz"),
        vote(Field::Genre, json!("Pop"), "Apple"),
        vote(Field::Genre, json!("R&B"), "Discogs"),
    ];
    let mut stale = observations[0].clone();
    stale.file_name = "Other.wav".into();
    stale.input_sha256 = "stale source".into();
    observations.push(stale);
    let before = std::fs::read(&path).unwrap();
    let other_before = std::fs::read(&other).unwrap();
    let preview = fields::review_album(&album, fields::FieldReviewRequest {
        apply: false, observations: observations.clone(),
    }, &queue, &AtomicBool::new(false)).await.unwrap();
    let context = field_evidence_context(&groups, &preview.field_review, &observations);
    let song = groups.iter().flat_map(|g| &g.tracks).position(|t| name(t) == "Song.wav").unwrap();
    let other_index = groups.iter().flat_map(|g| &g.tracks).position(|t| name(t) == "Other.wav").unwrap();
    let year = context.iter().find(|row| row["track"] == song && row["field"] == "year").unwrap();
    assert_eq!(year["status"], "proposed");
    assert_eq!(year["reason"], "corroborated_missing_field");
    assert_eq!(year["value"], "2007");
    assert_eq!(year["observedValues"], json!(["2007"]));
    let genre = context.iter().find(|row| row["track"] == song && row["field"] == "genre").unwrap();
    assert_eq!(genre["status"], "held");
    assert_eq!(genre["reason"], "conflicting_evidence");
    assert!(genre["value"].is_null());
    assert_eq!(genre["observedValues"], json!(["Pop", "R&B"]));
    assert!(!context.iter().any(|row| row["track"] == other_index && row["field"] == "year"),
        "stale evidence cannot become estimate context");
    let text = json!(context).to_string();
    assert!(!text.contains(".wav") && !text.contains("inputSha256") && !text.contains("/Users/"));
    assert_eq!(preview.written, 0);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read(&other).unwrap(), other_before);
}

#[tokio::test]
async fn lone_second_cd_preserves_its_incomplete_context_and_embedded_release_id() {
    let root = super::super::tests::temp_root();
    let group = root.join("Artist/Archive/CD 02");
    let album = group.parent().unwrap();
    let queue = WriteQueue::default();
    let path = make_track(
        &queue,
        &group,
        "Unknown source medium",
        "Archive",
        "Artist",
        1,
        true,
    )
    .await;
    let (_, request) = lookup(album, &queue).unwrap();
    assert_eq!(request.musicbrainz_album_id.as_deref(), Some(MB));
    assert_eq!(request.discogs_release_id.as_deref(), Some("42"));
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(|_| {
        ("500 Internal Server Error".into(), String::new())
    });
    let providers = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"));
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let report = resolve_and_apply_album(
        album,
        &AutoTagConfig {
            album_first_fallback: true,
            remote_lookup_enabled: Some(false),
            llm_api_key: Some("test-only".into()),
            llm_base_url: Some(format!("{base}/v1")),
            llm_model: Some("scripted/album-first:online".into()),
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
    drop(stop);
    assert!(server.join().unwrap().iter().all(|request| !request.starts_with("POST ")),
        "disabled remote lookup takes precedence over the :online model setting");
    let tags = read_track_metadata_without_lyrics(&path).unwrap();
    assert_eq!(tags.disc_number, Some(2), "CD 02 supplies a local position: {:?}", report.field_review);
    assert_eq!(tags.musicbrainz_album_id.as_deref(), Some(MB));
    assert_eq!(tags.discogs_release_id.as_deref(), Some("42"));
}

pub(super) async fn make_track(
    queue: &WriteQueue,
    dir: &Path,
    name: &str,
    album: &str,
    artist: &str,
    seconds: u32,
    ids: bool,
) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{name}.wav"));
    let n = 88200 * seconds;
    let mut wav = std::fs::read(super::super::tests::corpus_wav()).unwrap();
    wav.resize(44 + n as usize, 0);
    wav[4..8].copy_from_slice(&(36 + n).to_le_bytes());
    wav[40..44].copy_from_slice(&n.to_le_bytes());
    std::fs::write(&path, wav).unwrap();
    let mut patch =
        json!({"title":name,"album":album,"artist":artist,"comment":"preserve sentinel"});
    if ids {
        patch["musicbrainzAlbumId"] = json!(MB);
        patch["discogsReleaseId"] = json!("42");
    }
    write_track_queued(queue, path.clone(), serde_json::from_value(patch).unwrap())
        .await
        .unwrap();
    path
}

async fn run(root: &Path, album: &Path, queue: &WriteQueue, base: &str) -> AutoTagRunResult {
    run_with_model(root, album, queue, base, "scripted/album-first").await
}

async fn run_with_model(
    root: &Path, album: &Path, queue: &WriteQueue, base: &str, model: &str,
) -> AutoTagRunResult {
    let providers = ProviderState::at(
        ProviderState::new().http(),
        &format!("{base}/mb"),
        &format!("{base}/dg"),
    );
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    resolve_and_apply_album(
        album,
        &AutoTagConfig {
            album_first_fallback: true,
            remote_lookup_enabled: Some(true),
            discogs_enabled: Some(true),
            llm_api_key: Some("test-only".into()),
            llm_base_url: Some(format!("{base}/v1")),
            llm_provider: Some("openai".into()),
            llm_model: Some(model.into()),
            ..Default::default()
        },
        AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue,
            alias_file: &root.join("aliases.json"),
        },
        &AtomicBool::new(false),
        |_, _| {},
        |_, _, _| {},
    )
    .await
    .unwrap()
}

fn reply(mut output: Value) -> String {
    output["selectionReason"] = if output["candidate"].is_null() {Value::Null}
        else {json!("Selected the closest supplied ordered album program using the compatible recording rows.")};
    json!({"model":"scripted/album-first","choices":[{"message":{"content":output.to_string()},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":20,"completion_tokens":10,"total_tokens":30}}).to_string()
}

async fn final_completion_fixture(final_content: String) -> (Recommendation, Value) {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions");
    let path = album.join("Song.wav");
    let mut data = crate::commands::tracks::unreadable_track_data(&path, 0, "Song".into());
    data.album = Some("Sessions".into());
    data.artist = Some("Solo".into());
    data.album_artist = Some("Solo".into());
    data.genre = Some("Soul".into());
    data.track_number = Some(1);
    data.disc_number = Some(1);
    let groups = [Group {
        path: album,
        tracks: vec![Track {
            bound: RecordingSource { path, fingerprint: "fixture".into(), physical_identity: None },
            data,
        }],
    }];
    let request = LookupRequest {
        album_hint: Some("Sessions".into()),
        folder_artist_hint: Some("Solo".into()),
        tracks: vec![TrackCandidate {
            title: Some("Song".into()),
            artist: Some("Solo".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut call = 0;
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        assert!(request.starts_with("POST /v1/chat/completions "));
        let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(envelope["response_format"]["json_schema"]["name"], "AlbumFirstFallback");
        assert_eq!(envelope["max_tokens"], 1100);
        call += 1;
        let (id, content, prompt_tokens) = if call == 1 {
            ("gen-scripted-original", "private first response text", 20)
        } else {
            assert_eq!(call, 2, "only one schema repair is allowed");
            ("gen-scripted-repair", final_content.as_str(), 21)
        };
        ("200 OK".into(), json!({
            "id": id, "model": "scripted/album-first",
            "choices": [{"message": {"content": content}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": 10},
            "unrecognized": "private provider metadata"
        }).to_string())
    });
    let providers = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"));
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let config = AutoTagConfig {
        llm_api_key: Some("private-test-api-key".into()),
        llm_base_url: Some(format!("{base}/v1")),
        llm_provider: Some("openai".into()),
        llm_model: Some("scripted/album-first".into()),
        ..Default::default()
    };
    let (answer, diagnostic, _) = research_album(
        &groups, &request, &[], &[], &[], &[], &config,
        AutoTagServices {
            providers: &providers, cache: &cache, queue: &WriteQueue::default(),
            alias_file: &root.join("aliases.json"),
        },
        None, &AtomicBool::new(false), &BTreeMap::new(),
    ).await;
    drop(stop);
    assert_eq!(server.join().unwrap().len(), 2);
    let serialized = diagnostic.to_string();
    for private in ["private-test-api-key", "private first response text", "private final response text", "private provider metadata"] {
        assert!(!serialized.contains(private), "private request/response data must stay out of the receipt");
    }
    (answer, diagnostic)
}

#[tokio::test]
async fn final_completion_receipt_distinguishes_repair_from_consumed_response() {
    let (answer, diagnostic) = final_completion_fixture(json!({
        "candidate": null, "selectionReason": null, "genre": null, "year": null, "discOrder": [],
        "trackGenres": [], "trackYears": [{"track": 0, "year": "2014",
            "interpretation": "recording-first-release", "basis": "Fixture date"}],
        "albumCredit": null
    }).to_string()).await;
    assert_eq!(answer.track_years[0].year.as_deref(), Some("2014"));
    assert_eq!(diagnostic["status"], "received");
    assert_eq!(diagnostic["yearEstimates"][0]["year"], "2014");
    let attempts = diagnostic["completion"]["attempts"].as_array()
        .expect("the fallback must identify the generation it actually consumed");
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0]["generation_id"], "gen-scripted-original");
    assert_eq!(attempts[0]["schema_repair"], 0);
    let consumed = &attempts[1];
    assert_eq!(consumed["generation_id"], "gen-scripted-repair");
    assert_eq!(consumed["schema_repair"], 1);
    assert_eq!(consumed["status"], 200);
    assert_eq!(consumed["resolved_model"], diagnostic["model"]);
    assert_eq!(consumed["prompt_tokens"], diagnostic["promptTokens"]);
    assert_eq!(consumed["completion_tokens"], diagnostic["completionTokens"]);
}

#[tokio::test]
async fn final_completion_receipt_retains_attempts_after_terminal_validation_failure() {
    for (content, status, reason) in [
        ("private final response text", "unavailable", "ai_malformed"),
        (r#"{"discOrder":"private final response text"}"#, "validation_failed", "recommendation_schema"),
        (r#"{"year":2020,"discOrder":[],"trackGenres":[]}"#, "validation_failed", "recommendation_schema"),
        (r#"{"year":"2020","discOrder":[[0]],"trackGenres":[]}"#, "validation_failed", "recommendation_schema"),
        (r#"{"discOrder":[],"trackGenres":[],"trackYears":[{"track":0,"year":2020,"interpretation":"program","basis":"Dated program"}]}"#,
            "received", "estimate_row_schema"),
    ] {
        let (answer, diagnostic) = final_completion_fixture(content.into()).await;
        assert_eq!(diagnostic["status"], status);
        if status == "received" {
            assert_eq!(answer.track_years.len(), 1);
            assert!(answer.track_years[0].year.is_none(), "a malformed per-track year is an explicit hold, never shared-year authority");
            assert_eq!(diagnostic["rejectedEstimateRows"][0]["reason"], reason);
            assert_eq!(diagnostic["rejectedEstimateRows"][0]["quarantine"], "track");
            assert!(diagnostic["yearEstimates"][0]["year"].is_null());
        } else {
            assert!(answer.track_years.is_empty());
            assert_eq!(diagnostic["reason"], reason);
        }
        let attempts = diagnostic["completion"]["attempts"].as_array()
            .expect("charged attempts must remain visible when neither response is usable");
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0]["generation_id"], "gen-scripted-original");
        assert_eq!(attempts[1]["generation_id"], "gen-scripted-repair");
    }
}

#[tokio::test]
async fn selected_edition_uses_bound_sibling_recordings_for_parent_and_second_cd() {
    for child in [false,true] {
        let root=super::super::tests::temp_root();let album=root.join("Solo/Sessions");
        let queue=WriteQueue::default();
        let a=make_track(&queue,&album.join("CD1"),"Open Roads","Sessions","Solo",2,true).await;
        let b=make_track(&queue,&album.join("CD2"),"Blue River","Sessions","Solo",4,true).await;
        let mb=json!({"id":MB,"title":"Sessions","date":"2002-02-02","status":"Official",
            "artist-credit":[{"name":"Solo","artist":{"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb","name":"Solo"}}],
            "media":[{"position":1,"format":"CD","track-count":1,"tracks":[
                {"position":3,"number":"3","title":"Open Roads","length":2000,"artist-credit":[{"name":"Solo"}],
                "recording":{"id":"11000000-0000-4000-8000-000000000001","title":"Open Roads","video":false}}]},
                {"position":2,"format":"CD","track-count":1,"tracks":[
                {"position":8,"number":"8","title":"Blue River","length":4000,"artist-credit":[{"name":"Solo"}],
                "recording":{"id":"11000000-0000-4000-8000-000000000002","title":"Blue River","video":false}}]}]});
        let dg=json!({"id":42,"title":"Sessions","year":2002,"artists":[{"id":19,"name":"Solo"}],
            "formats":[{"name":"CD","qty":"2"}],"tracklist":[
                {"position":"1-4","title":"Open Roads","duration":"0:02","type_":"track"},
                {"position":"2-7","title":"Blue River","duration":"0:04","type_":"track"}]});
        let (base,stop,server)=super::super::collection_tests::review_fixture_server(move|request| {
            let body=if request.starts_with("GET /mb/release/aaaaaaaa-"){mb.to_string()}
                else if request.starts_with("GET /dg/releases/42 ")||request.starts_with("GET /dg/releases/42?"){dg.to_string()}
                else if request.starts_with("POST /v1/chat/completions ") {
                    let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                    let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
                    let selected=packet["candidates"].as_array().unwrap().iter().find(|r|r["provider"]=="musicbrainz").unwrap()["index"].clone();
                    reply(json!({"candidate":selected,"genre":null,"year":null,"discOrder":[],"trackGenres":[]}))
                } else {json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()};
            ("200 OK".into(),body)
        });
        let target=if child {album.join("CD2")}else{album.clone()};
        let result=run(&root,&target,&queue,&base).await;
        drop(stop);server.join().unwrap();
        let tags=read_track_metadata_without_lyrics(&b).unwrap();
        assert_eq!((tags.track_number,tags.disc_number),(Some(8),Some(2)),"child={child}: {:?}",result.field_review);
        let tags=read_track_metadata_without_lyrics(&a).unwrap();
        assert_eq!((tags.track_number,tags.disc_number),if child {(None,None)}else{(Some(3),Some(1))});
    }
}

#[tokio::test]
async fn real_resolver_uses_ai_selected_edition_despite_other_catalog_order() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions");
    let queue = WriteQueue::default();
    let a = make_track(&queue, &album, "Open Roads", "Sessions", "Solo", 2, true).await;
    let b = make_track(&queue, &album, "Blue River", "Sessions", "Solo", 4, true).await;
    let unmatched = make_track(&queue, &album, "Unmatched demo", "Sessions", "Solo", 3, true).await;
    let mb = json!({"id":MB,"title":"Sessions","date":"2002-02-02","status":"Official",
    "artist-credit":[{"name":"Solo","artist":{"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb","name":"Solo"}}],
    "media":[{"position":1,"format":"CD","track-count":2,"tracks":[
        {"position":1,"number":"1","title":"Open Roads","length":2000,"artist-credit":[{"name":"Solo"}],
            "recording":{"id":"11000000-0000-4000-8000-000000000001","title":"Open Roads","length":2000,"video":false}},
        {"position":2,"number":"2","title":"Blue River","length":4000,"artist-credit":[{"name":"Solo"}],
            "recording":{"id":"11000000-0000-4000-8000-000000000002","title":"Blue River","length":4000,"video":false}}
    ]}]});
    let dg = json!({"id":42,"title":"Sessions","year":2002,"genres":["Electronic"],"artists":[{"id":19,"name":"Solo"}],
    "formats":[{"name":"CD","qty":"1"}],"tracklist":[
        {"position":"1","title":"Blue River","duration":"0:04","type_":"track"},
        {"position":"2","title":"Open Roads","duration":"0:02","type_":"track"}
    ]});
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(
        move |request| {
            let body = if request.starts_with("GET /mb/release/aaaaaaaa-") {
                mb.to_string()
            } else if request.starts_with("GET /dg/releases/42 ")
                || request.starts_with("GET /dg/releases/42?")
            {
                dg.to_string()
            } else if request.starts_with("POST /v1/chat/completions ") {
                let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
                let chosen=packet["candidates"].as_array().unwrap().iter()
                    .find(|row|row["provider"]=="discogs"&&row["releaseId"]=="42").unwrap()["index"].clone();
                reply(json!({"candidate":chosen,"genre":"Rock","year":null,"discOrder":[],
                    "trackGenres":[{"track":1,"genre":"Folk"}]}))
            } else {
                json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}})
                    .to_string()
            };
            ("200 OK".into(), body)
        },
    );
    let result = run(&root, &album, &queue, &base).await;
    drop(stop);
    let requests = server.join().unwrap();
    let model = requests
        .iter()
        .find(|request| request.starts_with("POST"))
        .expect("model route not exercised");
    assert!(model.contains("AlbumFirstFallback"));
    let envelope: Value = serde_json::from_str(model.split_once("\r\n\r\n").unwrap().1).unwrap();
    let packet: Value =
        serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert!(packet["candidates"].as_array().unwrap().iter().all(|row|
        row["catalogRows"]["complete"] != true || row["audioTracklist"].is_null()),
        "complete catalog tracklists must not be duplicated before the bounded hosted request");
    assert!(
        packet["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["provider"] == "musicbrainz" && row["catalogRows"]["complete"] == true),
        "{packet}"
    );
    assert!(
        packet["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["provider"] == "discogs" && row["catalogRows"]["complete"] == true),
        "{packet}"
    );
    assert_eq!(packet["groups"][0]["tracks"].as_array().unwrap().len(), 3);
    assert!(!model.contains(root.to_str().unwrap()));
    let decisions = serde_json::to_value(&result.field_review).unwrap();
    // The unmatched demo shares the album's agreed genre; the model's Rock stays visible as a suggestion.
    assert!(
        decisions
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["field"] == "genre"
                && row["fileName"] == "Unmatched demo.wav"
                && row["value"] == "Electronic"
                && row["origin"] == "libraryInference"
                && row["suggestion"]["value"] == "Rock"),
        "{decisions}"
    );
    for path in [&a, &b] {
        let tags = read_track_metadata_without_lyrics(path).unwrap();
        assert_eq!(
            tags.track_number, Some(if path == &a { 2 } else { 1 }),
            "AI-selected Discogs positions must survive competing MusicBrainz order: {decisions}"
        );
        assert_eq!(tags.artist.as_deref(), Some("Solo"));
        assert_eq!(tags.discogs_release_id.as_deref(), Some("42"));
        assert_eq!(tags.year.as_deref(), Some("2002"));
    }
    let local = read_track_metadata_without_lyrics(&unmatched).unwrap();
    assert_eq!(local.track_number, Some(3), "an unmapped recording receives stable local order, reserving selected positions");
    assert_eq!(local.disc_number, Some(1));
    assert!(decisions.as_array().unwrap().iter().any(|r| r["fileName"]=="Unmatched demo.wav"
        &&r["field"]=="trackNumber"&&r["origin"]=="localOrdering"));
    // The selected, compatible provider family must win over both the
    // model's shared Rock and its per-track Folk recommendation.
    assert_eq!(
        read_track_metadata_without_lyrics(&b)
            .unwrap()
            .genre
            .as_deref(),
        Some("Electronic")
    );
    assert_eq!(
        read_track_metadata_without_lyrics(&a)
            .unwrap()
            .genre
            .as_deref(),
        Some("Electronic")
    );
    assert!(decisions.as_array().unwrap().iter().any(|r|r["field"]=="genre"
        && r["origin"]=="aiSelectedEdition" && r["value"]=="Electronic" && r["status"]=="applied"),
        "existing selected-provider genre precedence must survive scoped estimate additions");
    println!(
        "ALBUM_FIRST_PROVIDER_PROOF {}",
        json!({"decisions":decisions,"modelRequests":1,"candidateEvidence":packet["candidates"]})
    );
}

#[tokio::test]
async fn rejected_catalogue_credit_does_not_reserve_a_position_or_lend_a_year() {
    let root=super::super::tests::temp_root();let album=root.join("Solo/Sessions");
    let queue=WriteQueue::for_profile(&root.join("profile"),None).unwrap();
    let known=make_track(&queue,&album,"A Known","Sessions","Solo",2,true).await;
    let uncredited=make_track(&queue,&album,"B Uncredited","Sessions","Solo",4,true).await;
    let demo=make_track(&queue,&album,"C Demo","Sessions","Solo",3,true).await;
    let payload=crate::commands::mutations::track_payload_digest(&uncredited).unwrap();
    let mb=json!({"id":MB,"title":"Sessions","date":"2002-02-02","status":"Official",
        "artist-credit":[{"name":"Solo","artist":{"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb","name":"Solo"}}],
        "media":[{"position":1,"format":"CD","track-count":2,"tracks":[
            {"position":2,"number":"2","title":"A Known","length":2000,"artist-credit":[{"name":"Solo"}],
                "recording":{"id":"11000000-0000-4000-8000-000000000001","title":"A Known","video":false}},
            {"position":3,"number":"3","title":"B Uncredited","length":4000,
                "artist-credit":[{"name":"Solo","joinphrase":" feat. "},{"name":"Guest"}],
                "recording":{"id":"11000000-0000-4000-8000-000000000002","title":"B Uncredited","video":false}}
        ]}]});
    let (base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
        let body=if request.starts_with("GET /mb/release/aaaaaaaa-") {mb.to_string()}
        else if request.starts_with("POST /v1/chat/completions ") {
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            let selected=packet["candidates"].as_array().unwrap().iter()
                .find(|r|r["provider"]=="musicbrainz").unwrap()["index"].clone();
            reply(json!({"candidate":selected,"genre":null,"year":null,"discOrder":[],"trackGenres":[]}))
        }else {json!({"count":0,"artists":[],"recordings":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()};
        ("200 OK".into(),body)
    });
    let result=year_context::REPLAY.scope(BTreeMap::new(),version_genre_context::REPLAY.scope(
        BTreeMap::new(),run(&root,&album,&queue,&base))).await;
    drop(stop);let requests=server.join().unwrap();
    assert_eq!(requests.iter().filter(|r|r.starts_with("POST /v1/chat/completions ")).count(),1);
    let accepted=read_track_metadata_without_lyrics(&known).unwrap();
    assert_eq!((accepted.track_number,accepted.year.as_deref()),(Some(2),Some("2002")));
    let rejected=read_track_metadata_without_lyrics(&uncredited).unwrap();
    assert_eq!((rejected.track_number,rejected.year.as_deref()),(Some(1),None),
        "a missing guest rejects only that occurrence; neither its position nor date is authority");
    let remaining=read_track_metadata_without_lyrics(&demo).unwrap();
    assert_eq!((remaining.track_number,remaining.year.as_deref()),(Some(3),None),
        "rejected remote position3 must not remain reserved and force this local assignment to4");
    assert_eq!(rejected.artist.as_deref(),Some("Solo"));
    assert_eq!(rejected.comment.as_deref(),Some("preserve sentinel"));
    assert_eq!(crate::commands::mutations::track_payload_digest(&uncredited).unwrap(),payload);
    let decisions=serde_json::to_value(&result.field_review).unwrap();
    assert!(decisions.as_array().unwrap().iter().any(|r|r["fileName"]=="B Uncredited.wav"
        &&r["field"]=="trackNumber"&&r["origin"]=="localOrdering"&&r["status"]=="applied"));
    assert!(!decisions.as_array().unwrap().iter().any(|r|r["fileName"]=="B Uncredited.wav"
        &&r["origin"]=="aiSelectedEdition"&&r["status"]=="applied"));
}

#[tokio::test]
async fn tied_groups_keep_local_order_and_genre_but_hold_unsupported_years() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Studio Sessions");
    let queue = WriteQueue::default();
    let a = make_track(
        &queue,
        &album.join("CD 1"),
        "North",
        "Studio Sessions",
        "Solo",
        2,
        false,
    )
    .await;
    let b = make_track(
        &queue,
        &album.join("CD 2"),
        "South",
        "Studio Sessions",
        "Solo",
        4,
        false,
    )
    .await;
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(
        move |request| {
            let body = if request.starts_with("POST /v1/chat/completions ") {
                reply(
                    json!({"candidate":null,"genre":"Jazz","year":"2003","discOrder":[1,0],"trackGenres":[]}),
                )
            } else {
                json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}})
                    .to_string()
            };
            ("200 OK".into(), body)
        },
    );
    let result = run(&root, &album, &queue, &base).await;
    drop(stop);
    let requests = server.join().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.starts_with("POST"))
            .count(),
        1
    );
    for (path, disc) in [(a, 1), (b, 2)] {
        let tags = read_track_metadata_without_lyrics(&path).unwrap();
        assert_eq!(tags.disc_number, Some(disc), "{:?}", result.field_review);
        assert_eq!(tags.year,None,"a model album year without a bound source must remain held");
        assert_eq!(tags.genre, None);
    }
    let decisions = serde_json::to_value(result.field_review).unwrap();
    let rows = decisions.as_array().unwrap();
    assert_eq!(rows.iter().filter(|row| row["field"] == "discNumber"
        && row["origin"] == "localOrdering" && row["status"] == "applied").count(), 2);
    assert_eq!(rows.iter().filter(|row| row["field"] == "genre"
        && row["suggestion"]["value"] == "Jazz" && row["status"] == "held").count(), 2);
    assert_eq!(rows.iter().filter(|row| row["field"] == "year" && row["status"] == "held"
        && row["suggestion"]["value"].as_str().is_some()
        && row["suggestion"]["confidence"].is_null()).count(), 2);

    println!(
        "ALBUM_FIRST_TIE_PROOF {}",
        json!({"decisions":decisions,"modelRequests":1})
    );
}

#[tokio::test]
async fn named_folder_inference_requires_the_folder_artist_in_the_track_credit() {
    let root = super::super::tests::temp_root();
    let album = root.join("Café Ensemble/keep/Mixed Set");
    let queue = WriteQueue::default();
    let paths = [
        (
            "Collaboration",
            "Cafe\u{301} Ensemble featuring Guest",
            Some("Café Ensemble"),
        ),
        ("Unrelated", "Another Band & Guest", None),
        ("Café Ensemble Club Remix", "Café Ensemble Tribute Band", None),
        ("Uncredited", "", None),
    ];
    for (index, (title, artist, _)) in paths.iter().enumerate() {
        make_track(&queue, &album, title, "Mixed Set", artist, index as u32 + 1, false).await;
    }
    let (providers, _outage) = unavailable_providers();
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let report = resolve_and_apply_album(
        &album,
        &AutoTagConfig {
            album_first_fallback: true,
            remote_lookup_enabled: Some(false),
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
    for (title, artist, expected) in paths {
        let file_name = format!("{title}.wav");
        let tags = read_track_metadata_without_lyrics(&album.join(&file_name)).unwrap();
        assert_eq!(tags.album_artist.as_deref(), expected, "{title}");
        assert_eq!(
            tags.artist.as_deref().filter(|s| !s.is_empty()),
            (!artist.is_empty()).then_some(artist)
        );
        assert!(
            tags.track_number.is_some(),
            "the folder rule only guards album artist: {title} {report:#?}"
        );
        if expected.is_none() {
            assert!(
                report.field_review.iter().any(|row| row.file_name == file_name
                    && row.field == Field::AlbumArtist
                    && row.status == "held"
                    && row.reason == "folder_artist_not_in_track_credit"),
                "{:#?}",
                report.field_review
            );
        }
    }
}

#[test]
fn unresolved_competing_media_prevent_a_local_disc_default() {
    let evidence = vec![json!({"unboundDiscEvidence":[
        {"fileName":"a.flac","observations":[{"value":1},{"value":2}]},
        {"fileName":"b.flac","observations":[{"value":1},{"value":1}]}
    ]})];
    assert!(conflicting_disc_evidence(&evidence, "a.flac"));
    assert!(!conflicting_disc_evidence(&evidence, "b.flac"));
    assert!(!conflicting_disc_evidence(&evidence, "c.flac"));
    let rerun = vec![json!({"companionPositionConflicts":[
        {"fileName":"a.flac","observations":[
            {"field":"discNumber","value":1},{"field":"discNumber","value":2},
            {"field":"trackNumber","value":6}
        ]}
    ]})];
    assert!(conflicting_disc_evidence(&rerun, "a.flac"));
}

#[tokio::test]
async fn a_complete_single_track_context_holds_an_unsupported_shared_year() {
    let root=super::super::tests::temp_root();let album=root.join("Solo/Sessions");
    let queue=WriteQueue::default();let path=make_track(&queue,&album,"Song","Sessions","Solo",2,false).await;
    write_track_queued(&queue,path.clone(),serde_json::from_value(json!({
        "albumArtist":"Solo","discNumber":1,"trackNumber":1,"genre":"Rock"})).unwrap()).await.unwrap();
    let (base,stop,server)=super::super::collection_tests::review_fixture_server(|request| {
        let body=if request.starts_with("POST /v1/chat/completions ") {
            reply(json!({"candidate":null,"genre":null,"year":"2013","discOrder":[],"trackGenres":[]}))
        } else {json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()};
        ("200 OK".into(),body)
    });
    let result=run(&root,&album,&queue,&base).await;
    drop(stop);server.join().unwrap();
    assert_eq!(read_track_metadata_without_lyrics(&path).unwrap().year,None,
        "album/title/duration alone cannot support a date under the user's hold-unsupported-years policy");
    assert!(!result.field_review.iter().any(|r|r.field==Field::Year&&r.status=="applied"));
    let data=read_track_metadata_without_lyrics(&path).unwrap();
    assert_eq!(data.artist.as_deref(),Some("Solo"));assert_eq!(data.genre.as_deref(),Some("Rock"));
}

#[tokio::test]
async fn quality_closure_unreferenced_year_rationale_cannot_write_a_date() {
    for reference in [Value::Null,json!(999)] {
        let root=super::super::tests::temp_root();let album=root.join("Solo/Sessions");
        let queue=WriteQueue::for_profile(&root.join("profile"),None).unwrap();
        let path=make_track(&queue,&album,"Different Arrangement","Sessions","Solo",2,false).await;
        write_track_queued(&queue,path.clone(),serde_json::from_value(json!({
            "albumArtist":"Solo","discNumber":1,"trackNumber":1,"genre":"Rock"})).unwrap()).await.unwrap();
        let before=std::fs::read(&path).unwrap();
        let (base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
            let body=if request.starts_with("POST /v1/chat/completions ") {
                reply(json!({"candidate":null,"genre":null,"year":"2006","discOrder":[],"trackGenres":[],
                    "trackYears":[{"track":0,"year":"2004","ref":reference,
                        "interpretation":"recording-first-release",
                        "basis":"Discogs release 256205 (2004) includes Naughty Girl (Instrumental) with matching title and duration; earliest documented compatible recording."}]}))
            } else {json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()};
            ("200 OK".into(),body)
        });
        let result=run(&root,&album,&queue,&base).await;drop(stop);server.join().unwrap();
        assert_eq!(read_track_metadata_without_lyrics(&path).unwrap().year,None,
            "the retained wrong-arrangement rationale is prose, not a bound source; a shared year cannot rescue it");
        assert_eq!(std::fs::read(&path).unwrap(),before,"unsupported year must not cause a native media write");
        assert!(result.field_review.iter().any(|r|r.field==Field::Year&&json!(r)["reason"]=="unsupported_year_source"));
    }
}

#[tokio::test]
#[ignore = "requires the explicit six-case retained-input manifest; disposable copies only"]
async fn quality_closure_six_retained_year_claims_hold_on_fresh_copies() {
    use crate::infra::hash::Sha256;
    let manifest=std::env::var("SOUNDROBE_YEAR_CASES").expect("explicit bounded manifest");
    let cases:Value=serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    let cases=cases.as_array().unwrap();assert_eq!(cases.len(),6);
    let root=super::super::tests::temp_root();
    let queue=WriteQueue::for_profile(&root.join("profile"),None).unwrap();
    let mut results=Vec::new();
    for(index,case)in cases.iter().enumerate(){
        let source=PathBuf::from(case["source"].as_str().unwrap());
        let original=std::fs::read(&source).unwrap();
        assert_eq!(format!("{:x}",Sha256::digest(&original)),case["inputSha256"]);
        let album=root.join(format!("case-{index}"));std::fs::create_dir_all(&album).unwrap();
        let path=album.join(source.file_name().unwrap());std::fs::copy(&source,&path).unwrap();
        let before=read_track_metadata_without_lyrics(&path).unwrap();assert!(before.year.is_none());
        let payload=crate::commands::mutations::track_payload_digest(&path).unwrap();
        let calls=Arc::new(std::sync::atomic::AtomicUsize::new(0));let count=calls.clone();
        let mut choice=case["actualModelChoice"].clone();assert!(choice["ref"].is_null());choice["track"]=json!(0);
        let(base,stop,server)=super::super::collection_tests::review_fixture_server(move|request|{
            let body=if request.starts_with("POST /v1/chat/completions "){
                let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                if envelope["response_format"]["json_schema"]["name"]=="AlbumFirstFallback" {
                    count.fetch_add(1,Ordering::SeqCst);
                    reply(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],"albumCredit":null,
                        "trackGenres":[],"trackYears":[choice]}))
                }else{json!({"choices":[{"message":{"content":"{\"leads\":[]}"}}]}).to_string()}
            }else{json!({"count":0,"artists":[],"recordings":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()};
            ("200 OK".into(),body)
        });
        let result=year_context::REPLAY.scope(BTreeMap::new(),version_genre_context::REPLAY.scope(
            BTreeMap::new(),run(&root,&album,&queue,&base))).await;
        drop(stop);server.join().unwrap();assert_eq!(calls.load(Ordering::SeqCst),1,"exercise actual ordinary model response consumption");
        let after=read_track_metadata_without_lyrics(&path).unwrap();assert!(after.year.is_none());
        assert_eq!(after.title,before.title);assert_eq!(after.artist,before.artist);assert_eq!(after.artists,before.artists);
        assert_eq!(after.album,before.album);assert_eq!(after.genre,before.genre);assert_eq!(after.comment,before.comment);
        if before.album_artist.is_some(){assert_eq!(after.album_artist,before.album_artist);}
        if before.track_number.is_some(){assert_eq!(after.track_number,before.track_number);}
        if before.disc_number.is_some(){assert_eq!(after.disc_number,before.disc_number);}
        assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),payload);
        assert_eq!(std::fs::read(&source).unwrap(),original);
        assert!(!result.field_review.iter().any(|r|r.field==Field::Year&&r.status=="applied"));
        results.push(json!({"case":index,"inputSha256":case["inputSha256"],"yearHeld":true,
            "originalUnchanged":true,"audioUnchanged":true,"modelResponsesConsumed":calls.load(Ordering::SeqCst)}));
    }
    std::fs::write(root.join("results.json"),serde_json::to_vec_pretty(&results).unwrap()).unwrap();
    println!("Retained year-copy results: {}",root.join("results.json").display());
}

#[tokio::test]
async fn year_schema_constrains_hosted_output_without_relaxing_native_validation() {
    let root=super::super::tests::temp_root();let album=root.join("Solo/Sessions");
    let queue=WriteQueue::default();
    make_track(&queue,&album,"First","Sessions","Solo",2,false).await;
    make_track(&queue,&album,"Second","Sessions","Solo",4,false).await;
    let captured=std::sync::Arc::new(std::sync::Mutex::new(Value::Null));let sink=captured.clone();
    let (base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
        let body=if request.starts_with("POST /v1/chat/completions ") {
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            *sink.lock().unwrap()=envelope["response_format"]["json_schema"]["schema"]["properties"]["year"].clone();
            reply(json!({"candidate":null,"genre":null,"year":"، 2014","discOrder":[],"trackGenres":[]}))
        } else {json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()};
        ("200 OK".into(),body)
    });
    let result=run(&root,&album,&queue,&base).await;drop(stop);server.join().unwrap();
    assert!(!result.field_review.iter().any(|r|r.field==Field::Year&&r.status=="applied"),
        "even a nonconforming model response must not write malformed years");
    let schema=captured.lock().unwrap();
    assert_eq!(schema["pattern"],json!("^[0-9]{4}$"),
        "request four ASCII digits so hosted structured output cannot spend a year task on prefixed punctuation");
}

#[test]
fn compatible_source_context_reaches_estimates_as_metadata_without_becoming_a_candidate() {
    let source=json!({"provider":"kuwo","releaseId":"21","album":"Collection","artist":"Solo","year":"2009",
        "reason":"compatible_program_context_only_not_original_pressing","trackCount":5,"matchedTracks":5,"matchedAssets":4,
        "tracks":(1..=5).map(|i|json!({"title":format!("Song {i}"),"artist":"Solo","durationMs":200500.0,"track":i,"year":"2009"})).collect::<Vec<_>>()});
    let diagnostics=[json!({"stage":"album_first_source_context","program":source})];
    let context=source_album_context(&diagnostics);
    assert_eq!(context.len(),1,"the ordinary field collector's compatible program must not disappear before hosted year judgment");
    assert_eq!(context[0]["year"],json!("2009"));
    assert!(context[0].get("closestEligible").is_none(),"context cannot nominate an unvalidated edition candidate");
    let mut mismatched=diagnostics[0].clone();mismatched["program"]["trackCount"]=json!(6);
    assert!(source_album_context(&[mismatched]).is_empty(),"a claimed complete source roster must carry the advertised number of rows");
    let mut inflated=diagnostics[0].clone();inflated["program"]["matchedAssets"]=json!(6);
    assert!(source_album_context(&[inflated]).is_empty(),"asset witnesses cannot exceed local compatible matches");

    for private in ["/Users/name/private", "https://example.org/private", r"C:\private\folder"] {
        let mut unsafe_row=diagnostics[0].clone();unsafe_row["program"]["tracks"][0]["title"]=json!(private);
        assert!(source_album_context(&[unsafe_row]).is_empty(),"source context must obey native metadata privacy bounds");
    }
}

#[test]
fn bound_program_catalog_genres_survive_public_projection_as_context_only() {
    let mut program=json!({"provider":"kuwo","releaseId":"21","album":"New Artist Collection","artist":"New Artist","year":"2009",
        "reason":"compatible_recording_program_context_only_not_original_pressing","trackCount":1,"matchedTracks":1,"matchedAssets":1,
        "tracks":[{"title":"New Arrangement","artist":"New Artist","durationMs":200500.0,"track":1,"year":"2009"}],
        "localBindings":[{"track":0,"sourceRowId":"99","title":"New Arrangement","date":"2009-01-01","proof":"ordered_credits_duration_mpeg_asset_and_artwork"}],
        "sourceReceipts":{"fixture":"producer source receipts"},"catalogGenres":["Electroacoustic","Leftfield"]});
    let project=|p:Value|source_album_context(&[json!({"stage":"album_first_source_context","program":p})]);
    let context=project(program.clone());assert_eq!(context[0]["catalogGenres"],program["catalogGenres"],
        "unfamiliar source labels must reach the model; no filename-specific genre mapping");
    assert!(context[0].get("genre").is_none());
    for invalid in [json!(["/Users/private"]),json!(["https://example.org"]),json!([" Leftfield"]),json!(["Leftfield","Leftfield"]),json!(["z","a"]),json!("Pop")] {
        program["catalogGenres"]=invalid;
        let context=project(program.clone());assert_eq!(context[0]["year"],"2009");
        assert!(context[0].get("catalogGenres").is_none(),"bad optional style context must not invalidate otherwise valid programme-year context");
    }
    program["catalogGenres"]=json!(["Leftfield"]);program["localBindings"]=json!([]);
    assert!(project(program.clone())[0].get("catalogGenres").is_none(),"an unbound programme cannot lend a classification to a local file");
    program["localBindings"]=json!([{"track":0,"sourceRowId":"99","title":"New Arrangement","date":"2009-01-01","proof":"ordered_credits_duration_mpeg_asset_and_artwork"}]);
    program["catalogGenres"]=json!([]);
    assert!(project(program.clone())[0].get("catalogGenres").is_none(),"a bound programme with no catalog genre, as with XO, must not acquire an invented classification");
    program["matchedAssets"]=json!(0);assert!(project(program).is_empty(),"classification cannot bypass the asset binding gate");
}

#[tokio::test]
async fn bound_program_genre_reaches_ordinary_judgment_and_can_still_be_held() {
    let root=super::super::tests::temp_root();
    let album=root.join("Lady Gaga/Telephone (Official Instrumental with Background Vocals)");
    let queue=WriteQueue::default();
    make_track(&queue,&album,"Telephone (Official Instrumental with Background Vocals)",
        "Telephone (Official Instrumental with Background Vocals)","Lady Gaga & Beyoncé",220,false).await;
    let (groups,_)=inventory(&album,&queue).unwrap();
    let request=build_lookup_request(&album).unwrap();
    let program=json!({"provider":"kuwo","releaseId":"4425002",
        "album":"Telephone (Official Instrumental with Background Vocals)","artist":"Lady Gaga & Beyoncé",
        "year":"2013","reason":"compatible_recording_program_context_only_not_original_pressing",
        "trackCount":1,"matchedTracks":1,"matchedAssets":1,
        "tracks":[{"title":"Telephone (Official Instrumental with Background Vocals)",
            "artist":"Lady Gaga & Beyoncé","durationMs":220000.0,"track":1,"year":"2013"}],
        "localBindings":[{"track":0,"sourceRowId":"30365448",
            "title":"Telephone (Official Instrumental with Background Vocals)","date":"2013-09-06",
            "proof":"ordered_credits_duration_mpeg_asset_and_artwork"}],
        "sourceReceipts":{"program":{"fixture":"captured distributor response"},
            "artwork":{"fixture":"matched programme artwork"}},
        "catalogGenres":["舞曲流行Dance Pop"]});
    let diagnostic=json!({"stage":"album_first_source_context","program":program});
    let captured=Arc::new(std::sync::Mutex::new(None));
    let seen=captured.clone();
    let (base,stop,server)=super::super::collection_tests::review_fixture_server(move |request|{
        if request.starts_with("POST /v1/chat/completions "){
            let body:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            *seen.lock().unwrap()=Some(body);
            let recommendation=json!({"candidate":null,
                "selectionReason":"The bound programme lists Dance Pop, but it does not resolve whether this instrumental backing arrangement fits that family; hold pending compatible style evidence.",
                "genre":null,"year":null,"discOrder":[],
                "trackGenres":[{"track":0,"genre":null,"ref":null}],"trackYears":[],"albumCredit":null});
            return ("200 OK".into(),json!({"id":"q11-catalog-genre-hold","model":"scripted/album-first",
                "choices":[{"message":{"content":recommendation.to_string()},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":20,"completion_tokens":20}}).to_string());
        }
        ("200 OK".into(),json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string())
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let config=AutoTagConfig{remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),
        llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
        llm_model:Some("scripted/album-first".into()),..Default::default()};
    let(answer,model_diagnostic,_)=research_album(&groups,&request,&[],&[],&[],&[diagnostic],&config,
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},
        None,&AtomicBool::new(false),&BTreeMap::new()).await;
    drop(stop);server.join().unwrap();
    let body=captured.lock().unwrap().clone().expect("ordinary album recommendation request");
    eprintln!("Q11_CAPTURED_ORDINARY_REQUEST={body}");
    let packet:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(packet["albumContext"][0]["catalogGenres"],json!(["舞曲流行Dance Pop"]));
    assert_eq!(packet["albumContext"][0]["localBindings"][0]["track"],0);
    assert_eq!(packet["fieldTasks"][0],json!({"track":0,"field":"genre"}));
    assert!(packet["fieldTasks"][0].get("referenceRequired").is_none(),
        "programme classifications are same-track context, not a fabricated genre reference");
    assert_eq!(model_diagnostic["selectionReason"],
        "The bound programme lists Dance Pop, but it does not resolve whether this instrumental backing arrangement fits that family; hold pending compatible style evidence.");
    assert!(answer.track_genres.iter().any(|row|row.track==0&&row.genre.is_none()),
        "the model may retain a hold when the bound classification does not resolve this arrangement");

    let prompt=body["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("albumContext.catalogGenres")
        && prompt.contains("same local index in localBindings")
        && prompt.contains("does not by itself establish the local genre")
        && prompt.contains("independently of candidate selection")
        && prompt.contains("cannot satisfy or replace a task's referenceRequired same-track genre reference")
        && prompt.contains("explain in selectionReason why a supplied classification is insufficient"),
        "the actual ordinary model request must explain the scope and limits of a bound programme classification");
}

#[tokio::test]
async fn recording_linked_program_reaches_estimates_without_becoming_an_edition() {
    let root=super::super::tests::temp_root();let album=root.join("Independent Artist/Live Sessions");let queue=WriteQueue::default();
    make_track(&queue,&album,"Song (instrumental)","Live Sessions","Independent Artist",2,false).await;
    let(groups,_)=inventory(&album,&queue).unwrap();let request=build_lookup_request(&album).unwrap();
    let context=json!({"provider":"musicbrainz","releaseId":MB,"program":"Different Instrumental Program","performer":"Independent Artist",
        "date":"2018-05-01","year":"2018","trackCount":1,"tracks":[{"track":0,"title":"Song (instrumental)","performer":"Independent Artist","seconds":2.0,"recordingId":MB,
        "scope":"compatible_recording_metadata_not_audio_or_original_pressing"}],"scope":"dated_recording_program_context_only_not_source_edition"});
    let expected=json!([context]);let check=expected.clone();
    let(base,stop,server)=super::super::collection_tests::review_fixture_server(move|request|{
        let body:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        let packet:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        let seen=packet["recordingProgramContexts"]==check;
        let prompt=body["messages"][0]["content"].as_str().unwrap();
        let genre_rule=prompt.contains("An empty observedValues list means unclassified");
        ("200 OK".into(),reply(json!({"candidate":null,"genre":if genre_rule{json!("Instrumental")}else{Value::Null},"year":null,"discOrder":[],"trackGenres":[],
            "trackYears":[{"track":0,"year":if seen{json!("2018")}else{Value::Null},"interpretation":"recording-first-release","confidence":0.7,"ref":null,"basis":"Different instrumental program; source edition unproven"}],
            "albumCredit":null,"genreConfidence":if genre_rule{json!(0.7)}else{Value::Null},"yearConfidence":null,"suggestions":[]})))
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let config=AutoTagConfig{remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("scripted/album-first".into()),..Default::default()};
    let(answer,diagnostic,closest)=research_album(&groups,&request,&[],&[],&[],&[json!({"stage":"album_first_recording_program_context","evidence":{"contexts":expected}})],&config,
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},None,&AtomicBool::new(false),&BTreeMap::new()).await;
    drop(stop);server.join().unwrap();assert_eq!(answer.track_years[0].year.as_deref(),Some("2018"));assert_eq!(answer.genre.as_deref(),Some("Instrumental"));
    assert!(closest.is_empty()&&answer.candidate.is_none(),"recording context must not authorize source-edition positions");assert_eq!(diagnostic["status"],"received");
}

#[tokio::test]
async fn ordinary_mixed_program_estimates_require_evidence_for_each_field_and_recording() {
    const SEED: &str = "24000000-0000-4000-8000-000000000001";
    const LIVE: &str = "24000000-0000-4000-8000-000000000002";
    const EARLIER: &str = "24000000-0000-4000-8000-000000000003";
    const LATER: &str = "24000000-0000-4000-8000-000000000004";
    let root = super::super::tests::temp_root();
    let album = root.join("Independent Quartet/Concert Selection");
    let queue = WriteQueue::default();
    let cases = [
        // Referenced programme years are offered for review, not written.
        ("A Theme (instrumental)", 2, None, Some("Instrumental")),
        ("B Evening (live)", 4, None, None),
        ("C No Reference (live)", 6, None, None),
        ("D Invalid Reference (live)", 8, None, None),
        ("E Conflicting Medley (live)", 12, None, None),
        ("F Null (live)", 14, None, None),
        ("G Duplicate (live)", 16, None, None),
        ("H Existing (live)", 18, Some("2008"), Some("Soul")),
        ("I No Recommendation (live)", 20, None, None),
        ("J Different Performer (live)", 22, None, None),
        ("K Later Issue (live)", 24, None, None),
        ("L Interpretation (live)", 26, None, None),
        ("M Coda Jazz Medley (live)", 28, None, Some("Jazz")),
        ("N Live My Life (PO Clean Edit)", 30, None, None),
    ];
    let mut copies = Vec::new();
    for (index, (title, seconds, _, _)) in cases.iter().enumerate() {
        let path = make_track(&queue, &album, title, "Concert Selection", "Independent Quartet", *seconds, false).await;
        let mut patch = json!({"albumArtist":"Independent Quartet","trackNumber":index+1,"discNumber":1});
        match index {
            0 => patch["musicbrainzTrackId"] = json!(SEED),
            1 => patch["musicbrainzAlbumId"] = json!(EARLIER),
            7 => { patch["year"] = json!("2008"); patch["genre"] = json!("Soul"); }
            9 => patch["musicbrainzAlbumId"] = json!(LATER),
            _ => {}
        }
        write_track_queued(&queue, path.clone(), serde_json::from_value(patch).unwrap()).await.unwrap();
        copies.push(path);
    }
    let existing = std::fs::read(&copies[7]).unwrap();
    let audio = copies.iter().map(|path| crate::commands::mutations::track_payload_digest(path).unwrap()).collect::<Vec<_>>();
    let row = |position: u32, title: &str, length, id, detail, artist| json!({
        "title":title,"position":position,"number":position.to_string(),"length":length,"artist-credit":[{"name":artist}],
        "recording":{"id":id,"title":title,"video":false,"disambiguation":detail,"artist-credit":[{"name":artist}]}
    });
    let detail = |id, title, date, rows: Vec<Value>| json!({
        "id":id,"title":title,"date":date,"status":"Official","artist-credit":[{"name":"Independent Quartet",
            "artist":{"id":"24000000-0000-4000-8000-000000000005","name":"Independent Quartet"}}],
        "media":[{"position":1,"format":"CD","track-count":rows.len(),"tracks":rows}]
    });
    let instrumental = detail(MB, "Concert Selection Instrumentals", "2010",
        vec![row(1_u32, "A Theme (instrumental)", 2000, SEED, "", "Independent Quartet"),
             row(2, "B Evening (instrumental)", 4000, "24000000-0000-4000-8000-000000000006", "", "Independent Quartet")]);
    let live_rows = vec![row(1_u32, "B Evening", 4053, LIVE, "live, 2009-06-01: Theatre", "Independent Quartet"),
        row(2, "E Conflicting Medley", 9250, "24000000-0000-4000-8000-000000000007", "live, 2009-06-01: Theatre", "Independent Quartet"),
        row(3, "J Different Performer", 22000, "24000000-0000-4000-8000-000000000008", "live", "Different Quartet"),
        row(4, "K Later Issue", 24000, "24000000-0000-4000-8000-000000000009", "live", "Independent Quartet"),
        row(5, "C No Reference", 6000, "24000000-0000-4000-8000-000000000010", "live", "Independent Quartet"),
        row(6, "L Interpretation", 26000, "24000000-0000-4000-8000-000000000011", "live", "Independent Quartet"),
        row(7, "M Coda (Jazz Medley)", 32000, "24000000-0000-4000-8000-000000000012", "live, 2009-08-02: Theatre", "Independent Quartet"),
        row(8, "N Live My Life", 30000, "24000000-0000-4000-8000-000000000013", "live", "Independent Quartet")];
    let live = detail(EARLIER, "Concert Selection", "2009-10-02", live_rows.clone());
    let reissue = detail(LATER, "Concert Selection", "2010", live_rows);
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            // This scripted model reads the supplied task IDs rather than
            // reproducing a fragile join over the full album reference list.
            let reference = |track: usize, field: &str| {
                if field == "year" {
                    return packet["fieldTasks"].as_array().unwrap().iter()
                        .find(|task| task["track"] == track && task["field"] == field)
                        .and_then(|task| task["refs"].as_array())
                        .and_then(|refs| refs.first()).cloned().unwrap_or_default();
                }
                packet["estimateReferences"].as_array().unwrap().iter()
                    .find(|row| row["track"] == track && row["field"] == field)
                    .map(|row| row["ref"].clone()).unwrap_or_default()
            };
            let year_ref = reference(0, "year");
            let genre_ref = reference(0, "genre");
            let live_ref = reference(1, "year");
            let earlier_ref = reference(10, "year");
            assert!(!year_ref.is_null() && !genre_ref.is_null() && !live_ref.is_null() && !earlier_ref.is_null(), "{packet}");
            assert_eq!(packet["fieldTasks"].as_array().unwrap().iter().filter(|row| row["referenceRequired"] == true).count(), 26);
            assert!(reference(12, "year").is_null() && !reference(12, "genre").is_null());
            assert!(reference(13, "year").is_null() && reference(13, "genre").is_null(),
                "live in the song title cannot bind a live-performance occurrence");
            assert!(packet["candidates"].as_array().unwrap().iter().all(|row| row["closestEligible"] == false),
                "estimate-only live projections must not make an edition eligible");
            reply(json!({"candidate":null,"genre":"Pop","year":"2010","discOrder":[],
                "trackGenres":[{"confidence":0.6,"track":0,"genre":"Instrumental","ref":genre_ref},
                    {"confidence":0.6,"track":1,"genre":"Pop","ref":live_ref},{"confidence":0.6,"track":4,"genre":"Pop","ref":null},
                    {"confidence":0.6,"track":5,"genre":null,"ref":null},{"confidence":0.6,"track":7,"genre":"Pop","ref":genre_ref},
                    {"confidence":0.6,"track":12,"genre":"Jazz","ref":reference(12,"genre")}],
                "trackYears":[
                    {"confidence":0.6,"track":0,"year":"2010","interpretation":"program","basis":"Dated instrumental program","ref":year_ref},
                    {"confidence":0.6,"track":1,"year":"2009","interpretation":"recording-first-release","basis":"Earlier compatible live CD","ref":live_ref},
                    {"confidence":0.6,"track":2,"year":"2010","interpretation":"commercial-release","ref":null,"basis":"Dated program seen for another track"},
                    {"confidence":0.6,"track":3,"year":"2010","interpretation":"commercial-release","basis":"Dated program seen for another track","ref":year_ref},
                    {"confidence":0.6,"track":4,"year":"2010","interpretation":"commercial-release","ref":null,"basis":"Dated program seen for another cut"},
                    {"confidence":0.6,"track":5,"year":null,"interpretation":"commercial-release","ref":null,"basis":"No date for this cut"},
                    {"confidence":0.6,"track":6,"year":"2010","interpretation":"program","ref":null,"basis":"Duplicate response one"},
                    {"confidence":0.6,"track":6,"year":"2009","interpretation":"recording-first-release","ref":null,"basis":"Duplicate response two"},
                    {"confidence":0.6,"track":7,"year":"2010","interpretation":"program","ref":null,"basis":"Already populated"},
                    {"confidence":0.6,"track":9,"year":"2009","interpretation":"recording-first-release","basis":"Wrong artist on CD","ref":9999},
                    {"confidence":0.6,"track":10,"year":"2010","interpretation":"recording-first-release","basis":"Later reissue","ref":earlier_ref},
                    {"confidence":0.6,"track":11,"year":"2009","interpretation":"commercial-release","basis":"Misstated convention","ref":reference(11,"year")}
                ],"albumCredit":null,"genreConfidence":0.6,"yearConfidence":0.6,"suggestions":[]}))
        } else if request.starts_with(&format!("GET /mb/release/{EARLIER}")) {
            live.to_string()
        } else if request.starts_with(&format!("GET /mb/release/{LATER}")) {
            reissue.to_string()
        } else if request.starts_with(&format!("GET /mb/release/{MB}")) {
            instrumental.to_string()
        } else if request.starts_with("GET /mb/release?") && request.contains(&format!("recording={SEED}")) {
            json!({"release-count":1,"release-offset":0,"releases":[{"id":MB,"date":"2010","status":"Official"}]}).to_string()
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = run(&root, &album, &queue, &base).await;
    drop(stop);
    let calls = server.join().unwrap();
    assert_eq!(calls.iter().filter(|call| call.starts_with("POST /v1/chat/completions ")).count(), 1);
    assert!(calls.last().is_some_and(|call| call.starts_with("POST /v1/chat/completions ")),
        "validating a proposal must not make more provider or model calls");
    assert_eq!(std::fs::read(&copies[7]).unwrap(), existing);
    for ((path, expected_audio), (title, _, year, genre)) in copies.iter().zip(audio).zip(cases) {
        assert_eq!(crate::commands::mutations::track_payload_digest(path).unwrap(), expected_audio, "{title}");
        let tags = read_track_metadata_without_lyrics(path).unwrap();
        assert_eq!(tags.year.as_deref(), year, "year on {title}: {:?}", result.diagnostics);
        assert_eq!(tags.genre.as_deref(), genre, "genre on {title}: {:?}", result.diagnostics);
        assert_eq!(tags.artist.as_deref(), Some("Independent Quartet"));
        assert_eq!(tags.comment.as_deref(), Some("preserve sentinel"));
    }
    assert_year_offered(&result, "A Theme", "2010");
    assert_year_offered(&result, "B Evening", "2009");
    let native = result.diagnostics.iter().find(|row| row["stage"] == "album_first_model").unwrap();
    let decisions = native["estimateDecisions"].as_array().unwrap();
    for (track, field, reason) in [
        (1, "genre", "wrong_field_reference"), (2, "year", "missing_reference"),
        (3, "year", "wrong_track_reference"), (4, "year", "no_compatible_timed_cut"),
        (4, "genre", "no_compatible_timed_cut"), (5, "year", "explicit_hold"),
        (5, "genre", "explicit_hold"), (6, "year", "duplicate_recommendation"),
        (8, "year", "omitted_recommendation"), (8, "genre", "omitted_recommendation"),
        (9, "year", "unknown_reference"), (10, "year", "unsupported_value"),
        (11, "year", "unsupported_date_interpretation"),
    ] {
        assert!(decisions.iter().any(|row| row["track"] == track && row["field"] == field
            && row["reason"] == reason), "missing {track}/{field}/{reason}: {native}");
    }
    let live = decisions.iter().find(|row| row["track"] == 1 && row["field"] == "year").unwrap();
    assert_eq!(live["source"]["releaseId"], EARLIER);
    assert_eq!(live["source"]["recordingId"], LIVE);
    assert_eq!(live["source"]["medium"], 1);
    assert_eq!(live["source"]["position"], 1);
    for (track, field) in [(0, Field::Genre), (12, Field::Genre)] {
        let file_name = copies[track].file_name().unwrap().to_str().unwrap();
        assert!(result.field_review.iter().any(|row| row.file_name == file_name
            && row.field == field && row.status == "applied" && json!(row)["origin"] == "modelEstimate"
            && json!(row)["research"]["reason"] == "accepted"));
    }
}

#[tokio::test]
async fn malformed_researched_genre_is_reported_and_never_applied() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions");
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, "Target", "Sessions", "Solo", 4, false).await;
    write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
        "albumArtist":"Solo","discNumber":1,"trackNumber":1,"year":"2007"
    })).unwrap()).await.unwrap();
    let before = std::fs::read(&path).unwrap();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(|request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            // A researched value still cannot bypass the closed native contract.
            reply(json!({"trackGenres":[{"track":0,"genre":"Soul","basis":"catalog classification"}]}))
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = run(&root, &album, &queue, &base).await;
    drop(stop);
    server.join().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(result.field_review.iter().any(|row|row.field==Field::Genre&&row.status=="held"));
    assert!(result.diagnostics.iter().any(|row|row["stage"]=="album_first_model"
        &&row["status"]=="validation_failed"&&row["reason"]=="recommendation_schema"),
        "a malformed researched reply must be visible instead of silently becoming no recommendation");
}

#[tokio::test]
async fn unrequested_malformed_year_cannot_veto_a_requested_genre() {
    for year_missing in [false, true] {
        let root = super::super::tests::temp_root();
        let album = root.join("Solo/Sessions");
        let queue = WriteQueue::default();
        let path = make_track(&queue, &album, "Target", "Sessions", "Solo", 4, false).await;
        let mut patch = json!({"albumArtist":"Solo","discNumber":1,"trackNumber":1});
        if !year_missing { patch["year"] = json!("2007"); }
        write_track_queued(&queue, path.clone(), serde_json::from_value(patch).unwrap()).await.unwrap();
        let before = std::fs::read(&path).unwrap();
        let payload = crate::commands::mutations::track_payload_digest(&path).unwrap();
        let (base, stop, server) = super::super::collection_tests::review_fixture_server(|request| {
            let body = if request.starts_with("POST /v1/chat/completions ") {
                reply(json!({"candidate":null,"genre":null,"year":2008,"discOrder":[],
                    "trackGenres":[{"track":0,"genre":"Soul","confidence":0.6}],"trackYears":[
                        {"track":0,"year":2008,"interpretation":"recording-program-year","basis":"catalog date"}],
                    "albumCredit":null,"genreConfidence":null,"yearConfidence":null,"suggestions":[]}))
            } else {
                json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
            };
            ("200 OK".into(), body)
        });
        let result = run(&root, &album, &queue, &base).await;
        drop(stop);
        server.join().unwrap();
        let tags = read_track_metadata_without_lyrics(&path).unwrap();
        if year_missing {
            assert_eq!(std::fs::read(&path).unwrap(), before,
                "a requested malformed date must still fail the closed native contract");
            assert!(result.diagnostics.iter().any(|row|row["status"]=="validation_failed"));
        } else {
            assert_eq!(tags.genre, None);
            assert_eq!(tags.year.as_deref(), Some("2007"));
            assert_eq!(tags.artist.as_deref(), Some("Solo"));
            assert_eq!(tags.comment.as_deref(), Some("preserve sentinel"));
            assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(), payload);
            assert!(result.field_review.iter().any(|row|row.field==Field::Genre&&row.status=="held"
                &&json!(row)["suggestion"]["value"]=="Soul"));
            assert!(result.diagnostics.iter().any(|row|row["discardedUnrequestedDates"]==true));
        }
    }
}

#[tokio::test]
async fn ordinary_auto_tag_can_estimate_a_video_program_year_without_mapping_a_cd() {
    const BARCODE: &str = "4006381333931";
    const RELEASE: &str = "71023";
    const YEAR: &str = "2014";
    const ALBUM: &str = "Harbour Theatre";
    const ARTIST: &str = "North Quartet";
    const TRACKS: [(&str, u32); 4] = [
        ("A Overture (live)", 4),
        ("B Harbour Breakdown Medley (live)", 8),
        ("C Eclipse Medley (live)", 14),
        ("D Signed Out (instrumental)", 5),
    ];
    let root = super::super::tests::temp_root();
    let album = root.join(ARTIST).join(ALBUM);
    let queue = WriteQueue::default();
    let mut copies = Vec::new();
    for (index, (title, seconds)) in TRACKS.into_iter().enumerate() {
        let path = make_track(&queue, &album, title, ALBUM, ARTIST, seconds, index == 0).await;
        let mut patch = json!({"albumArtist":ARTIST,"trackNumber":index + 17,"discNumber":2});
        if index == 0 || index == 3 { patch["genre"] = json!("Soul"); }
        if index == 0 || index == 3 { patch["year"] = json!("2012"); }
        write_track_queued(&queue, path.clone(), serde_json::from_value(patch).unwrap()).await.unwrap();
        copies.push(path);
    }
    let before = copies.iter().map(|path| std::fs::read(path).unwrap()).collect::<Vec<_>>();
    let audio = copies.iter().map(|path| crate::commands::mutations::track_payload_digest(path).unwrap()).collect::<Vec<_>>();
    let row = |position: u32, title, length, id, video| json!({
        "title": title, "position": position, "number": position.to_string(), "length": length, "artist-credit":[{"name":ARTIST}],
        "recording":{"id":id,"title":title,"video":video,"disambiguation":"live, 2014: Harbour Theatre","artist-credit":[{"name":ARTIST}]}
    });
    let live = json!({"id": MB,"title":ALBUM,"date":"2014-12-20","status":"Official","barcode":BARCODE,
        "artist-credit":[{"name":ARTIST}],"media":[
            {"position":1,"format":"CD","track-count":3,"tracks":[
                row(1,"A Overture",4000,"24000000-0000-4000-8000-000000000001",false),
                row(2,"B Harbour Breakdown Medley",12000,"24000000-0000-4000-8000-000000000002",false),
                row(3,"C Eclipse Medley",11000,"24000000-0000-4000-8000-000000000003",false)]},
            {"position":2,"format":"DVD-Video","track-count":2,"tracks":[
                row(1,"B Harbour Breakdown Medley",0,"24000000-0000-4000-8000-000000000004",true),
                row(2,"C Eclipse Medley",0,"24000000-0000-4000-8000-000000000005",true)]}]});
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            let source = json!({"kind":"video-program","provider":"musik-sammler","releaseId":RELEASE,"date":YEAR,"medium":2,"position":1});
            let reference = packet["estimateReferences"].as_array().unwrap().iter()
                .find(|r| r["track"] == 1 && r["field"] == "year" && r["source"] == source);
            let reference_id = reference.map(|r| r["ref"].clone()).unwrap_or_default();
            reply(json!({"candidate":null,"albumCredit":null,"genre":null,"year":null,"discOrder":[],
                "trackYears":[{"track":1,"year":reference.map(|_| YEAR),"interpretation":"program",
                    "basis":"Same named and timed live video programme", "ref":reference_id},
                    {"track":2,"year":YEAR,"interpretation":"program","basis":"Different timed cut","ref":reference_id}],
                "trackGenres":[{"track":1,"genre":"Soul","ref":reference_id},{"track":2,"genre":"Soul","ref":reference_id}]}))
        } else if request.starts_with(&format!("GET /search/?query={BARCODE} ")) {
            return (format!("302 Found\r\nLocation: /search/{BARCODE}/"), String::new());
        } else if request.starts_with(&format!("GET /search/{BARCODE}/ ")) {
            format!("<li class=\"coll-row\"><span class=\"success label\">Tonträger</span><a href=\"/release/{RELEASE}/\">Harbour Theatre</a><strong>EAN</strong>: {BARCODE},<br></li>")
        } else if request.starts_with(&format!("GET /release/{RELEASE}/ ")) {
            return (format!("301 Moved Permanently\r\nLocation: /release/north-quartet-harbour-theatre-2-cd-dvd-{RELEASE}/"), String::new());
        } else if request.starts_with(&format!("GET /release/north-quartet-harbour-theatre-2-cd-dvd-{RELEASE}/ ")) {
            VIDEO_PROGRAM_HTML.to_owned()
        } else if request.starts_with(&format!("GET /mb/release/{MB}")) {
            live.to_string()
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = run(&root, &album, &queue, &base).await;
    drop(stop);
    let calls = server.join().unwrap();
    for (index, path) in copies.iter().enumerate() {
        let after = read_track_metadata_without_lyrics(path).unwrap();
        // Track 1's programme year is only offered for review, and because it differs
        // from the year the other songs agree on, track 1 stays blank rather than take it.
        assert_eq!(after.year.as_deref(), [Some("2012"), None, Some("2012"), Some("2012")][index],
            "a timed live video occurrence offers its programme year without writing it: {:?}", result.diagnostics);
        assert_eq!(after.genre.as_deref(), Some("Soul"));
        assert_eq!(after.artist.as_deref(), Some(ARTIST));
        assert_eq!(after.comment.as_deref(), Some("preserve sentinel"));
        assert_eq!(after.track_number, Some(index as u32 + 17));
        assert_eq!(after.disc_number, Some(2));
        assert_eq!(crate::commands::mutations::track_payload_digest(path).unwrap(), audio[index]);
        if index == 0 || index == 3 { assert_eq!(std::fs::read(path).unwrap(), before[index]); }
    }
    let paths = calls.iter().filter_map(|call| {
        let path = call.strip_prefix("GET ")?.split_whitespace().next()?;
        (path.starts_with("/search/") || path.starts_with("/release/")).then_some(path)
    }).collect::<Vec<_>>();
    assert_eq!(paths, [format!("/search/?query={BARCODE}"), format!("/search/{BARCODE}/"),
        format!("/release/{RELEASE}/"), format!("/release/north-quartet-harbour-theatre-2-cd-dvd-{RELEASE}/")]);
    let receipt = result.field_review.iter().map(|row| json!(row))
        .find(|row| row["field"] == "year" && row["fileName"].as_str().unwrap().starts_with("B ")).unwrap();
    assert_eq!(receipt["status"], "held");
    assert_eq!(receipt["suggestion"]["value"], YEAR);
    assert_eq!(receipt["research"]["source"]["kind"], "video-program");
    assert_eq!(receipt["research"]["source"]["releaseId"], RELEASE);
    assert_eq!(receipt["research"]["interpretation"], "program");
    let native = result.diagnostics.iter().find(|row| row["stage"] == "album_first_model").unwrap();
    let decisions = native["estimateDecisions"].as_array().unwrap();
    assert!(decisions.iter().any(|r| r["track"] == 1 && r["field"] == "genre" && r["reason"] == "wrong_field_reference"));
    assert!(decisions.iter().any(|r| r["track"] == 2 && r["field"] == "year" && r["reason"] == "wrong_track_reference"));
    assert!(decisions.iter().any(|r| r["track"] == 1 && r["field"] == "year" && r["cutLeads"][0]["format"] == "CD"));
}

pub(super) const VIDEO_PROGRAM_HTML: &str = r#"<!doctype html>
<html><head><link rel="canonical" href="https://www.musik-sammler.de/release/north-quartet-harbour-theatre-2-cd-dvd-71023/"></head><body>
<h1><span class="header-span" itemprop="byArtist"><a href="/artist/north-quartet/">North Quartet</a></span><span itemprop="name">Harbour Theatre</span><br><small>2-CD + DVD, 2014, Live</small></h1>
<input type="hidden" id="mid" value="71023">
<table class="compact-table">
<tr><th class="text-left">Veröffentlichungs-Jahr</th><td>2014</td></tr>
<tr><th class="text-left">EAN-Nr.</th><td>4006381333931</td></tr>
</table>
<span itemprop="track" itemscope itemtype="http://schema.org/ItemList">
<table class="compact-table">
<thead><tr><th colspan="4">CD 1</th></tr></thead>
<tbody>
<tr itemprop="itemListElement"><td itemprop="position" class="text-right track-position">1.</td><td class="text-left track-title"><span itemprop="name">B Harbour Breakdown Medley</span></td><td class="text-center track-time">0:12</td><td class="text-center track-attributes"><span class="badge warning" title="Live">L</span></td></tr>
</tbody></table>
<table class="compact-table">
<thead><tr><th colspan="4">DVD</th></tr></thead>
<tbody>
<tr itemprop="itemListElement"><td itemprop="position" class="text-right track-position">1.</td><td class="text-left track-title"><span itemprop="name">B Harbour Breakdown Medley</span></td><td class="text-center track-time">0:09</td><td class="text-center track-attributes"><span class="badge warning" title="Live">L</span></td></tr>
<tr itemprop="itemListElement"><td itemprop="position" class="text-right track-position">2.</td><td class="text-left track-title"><span itemprop="name">C Eclipse Medley</span></td><td class="text-center track-time">0:11</td><td class="text-center track-attributes"><span class="badge warning" title="Live">L</span></td></tr>
</tbody></table>
</span>
</body></html>
"#;

#[tokio::test]
async fn ordinary_live_distributor_program_scopes_the_missing_year_and_style() {
    ordinary_live_distributor_program(false).await;
}

#[tokio::test]
async fn ordinary_live_distributor_program_estimates_without_album_artist() {
    ordinary_live_distributor_program(true).await;
}

async fn ordinary_live_distributor_program(missing_album_artist: bool) {
    const ARTIST: &str = "Harbor Singers";
    const ALBUM: &str = "A North Hall Evening";
    const YEAR: &str = "2016";
    const DATE: &str = "2016-05-04";
    const STYLE: &str = "Gospel";
    let root = super::super::tests::temp_root();
    let album = root.join(ARTIST).join(ALBUM);
    let queue = WriteQueue::default();
    let mut copies = Vec::new();
    for (index, (title, seconds)) in [
        ("A Sunrise (live)", 4),
        ("B River Medley (live)", 8),
        ("C Alternate Cut (live)", 14),
        ("D House Theme (instrumental)", 5),
    ].into_iter().enumerate() {
        let path = make_track(&queue, &album, title, ALBUM, ARTIST, seconds, index == 0).await;
        let mut tag = json!({"trackNumber":index+9,"discNumber":2,"comment":"酷我音乐"});
        if index != 1 || !missing_album_artist {
            tag["albumArtist"] = json!(ARTIST);
        }
        if index == 0 || index == 3 {
            tag["genre"] = json!("Existing genre");
            tag["year"] = json!(YEAR);
        }
        write_track_queued(&queue, path.clone(), serde_json::from_value(tag).unwrap()).await.unwrap();
        copies.push(path);
    }
    let before = copies.iter().map(std::fs::read).collect::<Result<Vec<_>,_>>().unwrap();
    let target_before = read_track_metadata_without_lyrics(&copies[1]).unwrap();
    assert_eq!(target_before.album_artist.as_deref(), (!missing_album_artist).then_some(ARTIST));
    if missing_album_artist {
        assert!(target_before.album_artists.is_empty());
    }
    let audio = copies.iter().map(|p| crate::commands::mutations::track_payload_digest(p).unwrap()).collect::<Vec<_>>();
    let row = |position: u32, title, length, recording| json!({
        "title":title,"position":position,"number":position.to_string(),"length":length,"artist-credit":[{"name":ARTIST}],
        "recording":{"id":recording,"title":title,"video":false,"disambiguation":"live, 2016: North Hall","artist-credit":[{"name":ARTIST}]}
    });
    let mb = json!({"id":MB,"title":ALBUM,"date":DATE,"status":"Official","artist-credit":[{"name":ARTIST}],
        "media":[{"position":1,"format":"CD","track-count":3,"tracks":[
            row(1,"A Sunrise",4000,"99999999-0000-4000-8000-000000000001"),
            row(2,"B River (medley)",12000,"99999999-0000-4000-8000-000000000002"),
            row(3,"C Alternate Cut",17000,"99999999-0000-4000-8000-000000000003")]}]});
    let dg = json!({"id":42,"title":ALBUM,"year":2016,"artists":[{"id":19,"name":ARTIST}],
        "formats":[{"name":"CD","qty":"1"}],"styles":[STYLE],"genres":["Funk / Soul"],"tracklist":[
            {"position":"1","title":"A Sunrise","duration":"0:04","type_":"track"},
            {"position":"2","title":"B River Medley","duration":"","type_":"track"},
            {"position":"3","title":"A Different Performance","duration":"0:14","type_":"track"}]});
    let distributor_row = |album_id, musicrid, songname, duration, track| json!({
        "albumId":album_id,"musicrid":musicrid,"songname":songname,"artist":ARTIST,"duration":duration,
        "track":track,"releasedate":DATE,"MINFO":"rate:128k,format:mp3,size:1M"
    });
    let main = json!({"albumid":"701","name":ALBUM,"artist":ARTIST,"pub":DATE,"hts_img":"","songnum":"4","musiclist":[
        distributor_row(701,"1","A Sunrise (live)","4","1"),
        distributor_row(701,"2","B River Medley (live) - live (Live)","9","2"),
        distributor_row(701,"3","C Alternate Cut (Instrumental)","14","3"),
        distributor_row(701,"4","An Unrelated Title (Live)","14","4")]});
    let sparse = json!({"albumid":"702","name":ALBUM,"artist":ARTIST,"pub":DATE,"hts_img":"","songnum":"1",
        "musiclist":[distributor_row(702,"11","D House Theme (Instrumental)","5","1")]});
    let fixture = root.clone();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let body = request.split_once("\r\n\r\n").unwrap().1;
            std::fs::write(fixture.join("native-model-request.json"), body).unwrap();
            let envelope: Value = serde_json::from_str(body).unwrap();
            let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            if missing_album_artist {
                assert!(packet["fieldTasks"].as_array().unwrap().iter()
                    .any(|r| r["track"] == 1 && r["field"] == "albumArtist"));
            }
            let reference = |field, kind| packet["estimateReferences"].as_array().unwrap().iter()
                .find(|r| r["track"] == 1 && r["field"] == field && r["source"]["kind"] == kind);
            let year = reference("year","distributor-live-program");
            let style = reference("genre","distributor-live-program-style");
            if let Some(r) = year {
                assert_eq!(r["source"], json!({"kind":"distributor-live-program","provider":"kuwo","releaseId":"701","assetId":"2","date":DATE,"position":2}));
            }
            if let Some(r) = style {
                assert_eq!(r["source"], json!({"kind":"distributor-live-program-style","provider":"discogs","releaseId":"42","date":YEAR}));
                assert_eq!(r["values"], json!([STYLE]));
            }
            let year_id = year.map(|r| r["ref"].clone()).unwrap_or_default();
            let style_id = style.map(|r| r["ref"].clone()).unwrap_or_default();
            reply(json!({"candidate":null,"albumCredit":null,"genre":null,"year":null,"discOrder":[],
                "trackYears":[{"track":1,"year":year.map(|_|YEAR),"interpretation":"program","basis":"Timed named live programme","ref":year_id},
                    {"track":2,"year":YEAR,"interpretation":"program","basis":"Wrong recording","ref":year_id}],
                "trackGenres":[{"track":1,"genre":style.map(|_|STYLE),"ref":style_id},
                    {"track":2,"genre":STYLE,"ref":style_id}]}))
        } else if request.starts_with("GET /mb/release/aaaaaaaa-") {
            let body = mb.to_string();
            std::fs::write(fixture.join("musicbrainz-release.raw.json"), &body).unwrap();
            body
        } else if request.starts_with("GET /dg/releases/42 ") || request.starts_with("GET /dg/releases/42?") {
            dg.to_string()
        } else if request.starts_with("GET /kuwo/r.s?") {
            let route = request.split_whitespace().nth(1).unwrap();
            let url = reqwest::Url::parse(&format!("http://fixture{route}")).unwrap();
            let query = url.query_pairs().collect::<BTreeMap<_,_>>();
            match query.get("albumid").map(|id| id.as_ref()) {
                Some("701") => main.to_string(),
                Some("702") => sparse.to_string(),
                None => {
                    assert_eq!(query.get("all").map(|term| term.as_ref()), Some("Harbor Singers A North Hall Evening"));
                    json!({"pn":"0","total":"2","albumlist":[
                        {"albumid":"701","name":ALBUM,"artist":ARTIST},{"albumid":"702","name":ALBUM,"artist":ARTIST}
                    ]}).to_string()
                }
                _ => panic!("unexpected distributor detail: {route}"),
            }
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = run(&root, &album, &queue, &base).await;
    drop(stop);
    let calls = server.join().unwrap();
    for (i, path) in copies.iter().enumerate() {
        let tags = read_track_metadata_without_lyrics(path).unwrap();
        // Track 1 takes its own programme style; its programme year is only offered,
        // so it and the remaining blank take the year the other local songs agree on.
        // Their genres disagree, so none is shared.
        assert_eq!(tags.year.as_deref(), Some(YEAR),
            "the isolated distributor row and independent programme evidence must support the exact local live track: {:?}", result.diagnostics);
        assert_eq!(tags.genre.as_deref(), [Some("Existing genre"),Some(STYLE),None,Some("Existing genre")][i]);
        assert_eq!(tags.artist.as_deref(), Some(ARTIST));
        assert_eq!(tags.album_artist.as_deref(), Some(ARTIST));
        assert_eq!(tags.comment.as_deref(), Some("酷我音乐"));
        assert_eq!(tags.track_number, Some(i as u32 + 9));
        assert_eq!(tags.disc_number, Some(2));
        assert_eq!(crate::commands::mutations::track_payload_digest(path).unwrap(), audio[i]);
        if i == 0 || i == 3 { assert_eq!(std::fs::read(path).unwrap(), before[i]); }
    }
    assert_eq!(calls.iter().filter(|r| r.starts_with("GET /kuwo/r.s?")).count(), 3);
    let diagnostic = result.diagnostics.iter().find(|r| r["stage"] == "album_first_model").unwrap();
    let attempts = diagnostic["distributorLiveProgramEvidence"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 3);
    assert!(attempts.iter().all(|row| row["response"]["fresh"] == true));
    assert!(attempts.iter().any(|row| row["status"] == "no_match" && row["trackCount"] == 1));
    let decisions = diagnostic["estimateDecisions"].as_array().unwrap();
    for field in ["year", "genre"] {
        assert!(decisions.iter().any(|r| r["track"] == 2 && r["field"] == field && r["reason"] == "wrong_track_reference"));
    }
    assert!(result.field_review.iter().map(|r| json!(r)).any(|r| r["fileName"] == "B River Medley (live).wav"
        && r["field"] == "genre" && r["origin"] == "modelEstimate" && r["status"] == "applied"));
    assert!(result.field_review.iter().map(|r| json!(r)).any(|r| r["fileName"] == "B River Medley (live).wav"
        && r["field"] == "year" && r["origin"] == "libraryInference" && r["status"] == "applied"
        && r["suggestion"]["value"] == YEAR), "the programme year is offered alongside the agreed album year");
    let mut proof = json!({"model":diagnostic,"fieldReview":result.field_review});
    if missing_album_artist {
        let tag_proof = |tags: &TrackData| json!({"albumArtist":tags.album_artist,"albumArtists":tags.album_artists,
            "artist":tags.artist,"artists":tags.artists,"title":tags.title,"album":tags.album,
            "year":tags.year,"genre":tags.genre,"track":tags.track_number,"disc":tags.disc_number});
        let target_after = read_track_metadata_without_lyrics(&copies[1]).unwrap();
        assert_eq!(target_before.artists, target_after.artists);
        assert!(result.field_review.iter().map(|r| json!(r)).any(|r| r["fileName"] == "B River Medley (live).wav"
            && r["field"] == "albumArtist" && r["origin"] == "libraryInference" && r["status"] == "applied"));
        let audio_after = crate::commands::mutations::track_payload_digest(&copies[1]).unwrap();
        proof["target"] = json!({"before":tag_proof(&target_before),"after":tag_proof(&target_after),
            "beforeAudio":audio[1],"afterAudio":audio_after});
    }
    std::fs::write(root.join("live-program-regression.json"), serde_json::to_vec_pretty(&proof).unwrap()).unwrap();
    let label = if missing_album_artist { "MISSING_ALBUM_ARTIST_REGRESSION" } else { "LIVE_PROGRAM_REGRESSION" };
    println!("{label} {}", root.display());
}

#[tokio::test]
async fn distributor_live_context_requires_a_captured_live_file_and_primary_programme() {
    use crate::commands::auto_tag::field_sources::distributor_live_program::target;
    let root = super::super::tests::temp_root();
    let album = root.join("North Singer").join("Hall Performance");
    let queue = WriteQueue::default();
    let path = make_track(&queue,&album,"Opening Medley (live)","Hall Performance","North Singer",8,false).await;
    write_track_queued(&queue,path.clone(),serde_json::from_value(json!({"albumArtist":"North Singer","comment":"酷我音乐"})).unwrap()).await.unwrap();
    let bound = RecordingSource::capture(&path).unwrap();
    let live = json!({"scope":"live_occurrence_estimate_only","provider":"musicbrainz","program":"Hall Performance",
        "performer":"North Singer","year":"2016","date":"2016-11-13","releaseId":MB,"cutLeads":[
            {"track":0,"title":"Opening (Medley)","performer":"North Singer","seconds":13.0,
                "recordingId":"99999999-0000-4000-8000-000000000001","catalogOccurrence":{"format":"CD","medium":1,"position":1}}
        ]});
    let data = read_track_metadata_without_lyrics(&path).unwrap();
    let mut req = build_lookup_request(&album).unwrap().tracks.remove(0);
    assert!(target(0,&bound,&data,&req,Some("Hall Performance"),std::slice::from_ref(&live)).is_none());
    req.source = Some(bound.clone());
    assert!(target(0,&bound,&data,&req,Some("Hall Performance"),std::slice::from_ref(&live)).is_some());
    assert!(target(0,&bound,&data,&req,Some("Hall Performance"),&[]).is_none());
    assert!(target(0,&bound,&data,&req,Some("Another Show"),std::slice::from_ref(&live)).is_none());
    let accepts = |file: &TrackData, request: &TrackCandidate, catalogue: &Value| {
        target(0, &bound, file, request, Some("Hall Performance"), std::slice::from_ref(catalogue)).is_some()
    };
    for (scalar, structured, expected) in [
        (None, vec![], true),
        (Some(" "), vec![], true),
        (None, vec!["North Singer"], true),
        (None, vec!["Other Artist"], false),
        (Some("Other Artist"), vec![], false),
        (Some("North Singer"), vec!["Other Artist"], false),
        (Some("Various Artists"), vec![], false),
    ] {
        let mut changed = data.clone();
        changed.album_artist = scalar.map(str::to_owned);
        changed.album_artists = structured.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(accepts(&changed, &req, &live), expected, "{scalar:?} {structured:?}");
    }

    let mut guest = data.clone();
    guest.album_artist = None;
    guest.album_artists.clear();
    let guest_names = vec!["North Singer".to_owned(), "Guest Singer".to_owned()];
    let guest_display = "North Singer & Guest Singer";
    guest.artist = Some(guest_display.to_owned());
    guest.artists = guest_names.clone();
    let mut guest_request = req.clone();
    guest_request.artist = guest.artist.clone();
    guest_request.artists = guest_names.clone();
    assert!(!accepts(&guest, &guest_request, &live), "a solo programme cannot corroborate a guest credit");
    let mut joint = live.clone();
    joint["performer"] = json!(guest_display);
    assert!(!accepts(&guest, &guest_request, &joint), "the independently credited row must also name the guest");
    joint["cutLeads"][0]["performer"] = json!(guest_display);
    assert!(accepts(&guest, &guest_request, &joint));
    guest.album_artists = vec!["North Singer".to_owned()];
    assert!(!accepts(&guest, &guest_request, &joint), "a partial structured album credit stays a conflict");
    guest.album_artists = guest_names.clone().into_iter().rev().collect();
    assert!(!accepts(&guest, &guest_request, &joint), "a reversed structured album credit stays a conflict");
    guest.album_artists.clear();
    guest.artist = Some("North Singer".to_owned());
    assert!(!accepts(&guest, &guest_request, &joint), "a partial performer display cannot seed an exact search");
    let mut conflicting = data.clone();
    conflicting.musicbrainz_album_id = Some(MB.into());
    assert!(target(0,&bound,&conflicting,&req,Some("Hall Performance"),std::slice::from_ref(&live)).is_none());
    conflicting.musicbrainz_album_id = None;
    conflicting.title = Some("Opening Medley (Instrumental)".into());
    assert!(target(0,&bound,&conflicting,&req,Some("Hall Performance"),std::slice::from_ref(&live)).is_none());
    req.musicbrainz_track_id = Some(MB.into());
    assert!(target(0,&bound,&data,&req,Some("Hall Performance"),std::slice::from_ref(&live)).is_none());
    req.musicbrainz_track_id = None;
    let other = root.join("other.bin");
    std::fs::write(&other,b"stale input").unwrap();
    req.source = Some(RecordingSource::capture(&other).unwrap());
    assert!(target(0,&bound,&data,&req,Some("Hall Performance"),&[live]).is_none());
}

fn research_packet_fixture() -> (Value, Value) {
    let original = json!({
        "groups":[{"tracks":[{"track":0,"title":"Blue Room (live)","year":null}]}],
        "fieldTasks":[{"track":0,"field":"year","referenceRequired":true}],
        "estimateReferences":[{"ref":0,"track":0,"field":"year","values":["2015"],
            "source":{"kind":"live-occurrence","provider":"musicbrainz","releaseId":"retained-id","medium":1,"position":7}}],
        "lookupStatus":[{"provider":"discogs","status":"unavailable"}],
        "fieldEvidence":[{"field":"year","known":null,"values":["2014","2015"]}],
        "candidates":[
            {"provider":"musicbrainz","year":null,"catalogRows":{"complete":true,"media":[
                {"medium":1,"format":"DVD","tracks":[{"title":"Blue Room","position":7,
                    "duration":null,"lengthMs":null,"recordingId":"video-id","recordingTitle":"Blue Room",
                    "disambiguation":"live, 2015: Grand Hall","type":null,"video":true,
                    "recordingCredits":["Solo"],"credits":["Solo"]}]},
                {"medium":2,"format":"CD","tracks":[{"title":"Blue Room (Studio)","position":7,
                    "lengthMs":240000,"duration":null,"video":false,"recordingId":"studio-id",
                    "recordingTitle":"Blue Room","disambiguation":null,"type":null,
                    "recordingCredits":[],"credits":["Solo"]}]}]}},
            {"provider":"discogs","catalogRows":{"complete":true,"genres":["Jazz"],"styles":[],"tracklist":[
                {"title":"Blue Room","type":"index","position":null,"duration":null,"credits":[],
                    "subtracks":[{"title":"Blue Room","type":"track","position":"A1","duration":"4:00","video":null,
                        "lengthMs":null,"credits":[],"recordingCredits":[],"disambiguation":null},
                        {"title":"Blue Room (Live)","position":"A2","type":"track","duration":"4:08","recordingTitle":null,
                        "credits":["Solo","Guest"],"recordingCredits":[]}]},
                {"title":"Silver Room","type":"track","position":"B1","duration":null,"credits":[],"recordingCredits":[]}]}},
            {"provider":"discogs","catalogRows":null,"audioTracklist":[{"title":"Fallback","duration":null}]}
        ]
    });
    let mut expected = original.clone();
    let remove = |occurrence: &mut Value, absent: &[&str]| {
        for key in absent {
            assert_eq!(occurrence.as_object_mut().unwrap().remove(*key), Some(Value::Null));
        }
    };
    let candidates = expected["candidates"].as_array_mut().unwrap();
    let media = &mut candidates[0]["catalogRows"]["media"];
    remove(&mut media[0]["tracks"][0], &["duration","lengthMs","type"]);
    remove(&mut media[1]["tracks"][0], &["duration","disambiguation","type"]);
    let tracks = &mut candidates[1]["catalogRows"]["tracklist"];
    remove(&mut tracks[0], &["duration"]);
    remove(&mut tracks[0]["subtracks"][0], &["video","lengthMs","disambiguation"]);
    remove(&mut tracks[0]["subtracks"][1], &["recordingTitle"]);
    remove(&mut tracks[1], &["duration"]);
    (original, expected)
}

#[test]
fn oversized_research_packet_keeps_complete_catalogue_rows_and_exact_references() {
    let (mut packet, expected) = research_packet_fixture();
    let original_bytes = packet.to_string().len();
    let compacted_bytes = expected.to_string().len();
    let (before, after, body) = encode_research_packet(&mut packet, compacted_bytes);
    assert!(before > compacted_bytes && before == original_bytes);
    assert_eq!(after, compacted_bytes, "the exact user cap is inclusive");
    assert_eq!(serde_json::from_str::<Value>(&body.unwrap()).unwrap(), expected);
    assert_eq!(packet, expected,
        "only optional null occurrence properties may change; source rows, positions, claims, and targets stay in order");
}

#[test]
fn research_packet_keeps_small_wire_metadata_and_holds_when_compaction_cannot_fit() {
    let (original, compacted) = research_packet_fixture();
    let mut packet = original.clone();
    let original_body = original.to_string();
    let (before, after, body) = encode_research_packet(&mut packet, original_body.len());
    assert_eq!((before, after, body), (original_body.len(), original_body.len(), Some(original_body)));
    assert_eq!(packet, original);
    let cap = compacted.to_string().len() - 1;
    let (_, actual, body) = encode_research_packet(&mut packet, cap);
    assert!(actual > cap && body.is_none(), "an oversized complete packet must still hold");
    assert_eq!(packet, compacted, "a hold cannot trigger data removal beyond the optional null projection");
}

#[tokio::test]
async fn year_only_gap_requests_bounded_discovery_and_keeps_the_frozen_null_without_fetched_support() {
    let captured: Value = serde_json::from_str(include_str!(
        "../../../test/fixtures/tauri/album-context/year-discovery-f2-response.json"
    )).unwrap();
    let frozen = captured["choices"][0]["message"]["content"].as_str().unwrap();
    let row: Recommendation = serde_json::from_str(frozen).unwrap();
    assert!(row.year.is_none() && row.track_years[0].year.is_none());
    let root = super::super::tests::temp_root();
    let title = "Drunk in Love (The Weeknd Remix)";
    let album = root.join("Beyoncé").join(title);
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, title, title, "Beyoncé", 209, false).await;
    write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
        "albumArtist":"Beyoncé", "discNumber":1, "trackNumber":1, "genre":"Contemporary R&B"
    })).unwrap()).await.unwrap();
    let before = std::fs::read(&path).unwrap();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            match envelope["response_format"]["json_schema"]["name"].as_str().unwrap() {
                "AlbumFirstYearDiscovery" => {
                    assert_eq!(envelope["model"], "scripted/album-first");
                    assert!(envelope.get("tools").is_none());
                    assert!(envelope.get("plugins").is_none());
                    assert!(!envelope["messages"][1]["content"].as_str().unwrap().contains("/private/"));
                    json!({"choices":[{"message":{"content":"{\"leads\":[]}"}}]}).to_string()
                }
                "AlbumFirstFallback" => {
                    assert_eq!(envelope["model"], "scripted/album-first");
                    assert!(envelope.get("tools").is_none());
                    assert!(envelope.get("plugins").is_none());
                    captured.to_string()
                }
                other => panic!("unexpected completion {other}"),
            }
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let plain = run_with_model(&root, &album, &queue, &base, "scripted/album-first").await;
    let native = plain.diagnostics.iter().find_map(|row| row.get("yearContextDiscovery"))
        .expect("native programme acquisition remains visible for a plain model");
    assert_eq!(native["hostedDiscoveryRequested"], false,
        "native acquisition must not opt a plain model into hosted discovery");
    assert_eq!(std::fs::read(&path).unwrap(), before,
        "a native acquisition diagnostic alone cannot authorize a year write");
    let result = run_with_model(&root, &album, &queue, &base, "scripted/album-first:online").await;
    drop(stop);
    let requests = server.join().unwrap();
    let completions: Vec<Value> = requests.iter().filter(|r| r.starts_with("POST /v1/chat/completions "))
        .map(|r| serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap()).collect();
    assert_eq!(completions.len(), 3);
    assert_eq!(completions[0]["response_format"]["json_schema"]["name"], "AlbumFirstFallback");
    assert!(completions[0].get("tools").is_none(),
        "the plain pass sends only the ordinary recommendation, with zero hosted discovery requests");
    assert_eq!(std::fs::read(&path).unwrap(), before, "the retained null must leave existing tags and the audio untouched");
    assert!(!result.field_review.iter().any(|row| row.field == Field::Year && row.status == "applied"));
    assert_eq!(requests.iter().filter(|r| r.contains("\"name\":\"AlbumFirstYearDiscovery\"")).count(), 1,
        "ordinary year-only fallback held the field without requesting bounded discovery");
}

#[tokio::test]
async fn year_context_replayed_publishers_reach_ordinary_guarded_field_write() {
    let fixture: Vec<Value> = serde_json::from_str(include_str!(
        "../../../test/fixtures/tauri/album-context/year-discovery-publishers.json"
    )).unwrap();
    let mut documents = BTreeMap::new();
    let retained = std::env::var_os("SOUNDROBE_TEST_RETAINED_YEAR_DOCUMENTS").map(PathBuf::from);
    for (row, filename) in fixture.iter().zip(["fader", "pitchfork"]) {
        let url = row["url"].as_str().unwrap().to_owned();
        let body = if let Some(dir) = &retained {
            let path = dir.join(format!("{filename}.html"));
            let contents = std::fs::read_to_string(&path).unwrap();
            let manifest: Value = serde_json::from_slice(
                &std::fs::read(path.with_extension("json")).unwrap()
            ).unwrap();
            use crate::infra::hash::Sha256;
            assert_eq!(manifest["sha256"], format!("{:x}", Sha256::digest(contents.as_bytes())));
            assert_eq!(manifest["finalUrl"], url);
            contents
        } else {
            row["html"].as_str().unwrap().to_owned()
        };
        documents.insert(url, (200, body));
    }
    let root = super::super::tests::temp_root();
    let title = "Drunk in Love (The Weeknd Remix)";
    let album = root.join("Beyoncé").join(title);
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, title, title, "Beyoncé", 209, false).await;
    write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
        "albumArtist":"Beyoncé","trackNumber":1,"discNumber":1,"genre":"Contemporary R&B"
    })).unwrap()).await.unwrap();
    let note_path = album.join(format!("{title}简介.txt"));
    let (note, _, _) = encoding_rs::GB18030.encode("2014年03月07日Beyoncé发行专辑《Drunk in Love (The Weeknd Remix)》。");
    std::fs::write(&note_path, &note).unwrap();
    let payload = crate::commands::mutations::track_payload_digest(&path).unwrap();
    let before = read_track_metadata_without_lyrics(&path).unwrap();
    assert!(before.year.is_none());
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(envelope["model"],"scripted/album-first");
            match envelope["response_format"]["json_schema"]["name"].as_str().unwrap() {
                "AlbumFirstYearDiscovery" => {
                    assert!(envelope.get("tools").is_none());
                    assert!(envelope.get("plugins").is_none());
                    assert_eq!(packet["tracks"][0]["title"], title);
                    assert_eq!(packet["tracks"][0]["performer"], "Beyoncé");
                    let leads: Vec<_> = fixture.iter().map(|row| json!({
                        "track":0,"url":row["url"],"titleQuote":row["heading"],"circulationQuote":row["heading"],
                        "published":"2014-02-16","versionCredit":"The Weeknd"
                    })).collect();
                    json!({"choices":[{"message":{"content":json!({"leads":leads}).to_string()}}]}).to_string()
                }
                "AlbumFirstFallback" => {
                    assert!(envelope.get("tools").is_none());
                    assert_eq!(packet["localReleaseContext"]["date"], "2014-03-07");
                    assert_eq!(packet["fieldTasks"][0]["referenceRequired"], true);
                    let refs = packet["estimateReferences"].as_array().unwrap();
                    assert_eq!(refs.len(), 2, "both independently fetched articles must survive");
                    assert!(refs.iter().all(|row| row["source"]["versionCreditDiffersFromStoredPerformer"] == true
                        && row["source"]["recordingOrOriginalPressingVerified"] == false
                        && row["source"].get("html").is_none()));
                    reply(json!({"candidate":null,"year":null,"genre":null,"discOrder":[],"trackGenres":[],"trackYears":[{
                        "track":0,"year":refs[0]["values"][0],"ref":refs[0]["ref"],"interpretation":"documented-circulation",
                        "basis":"Contemporary Fader circulation report. Named remixer differs from the local performer credit. The March note is unverified."
                    }]}))
                }
                other => panic!("unexpected model request {other}"),
            }
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = year_context::REPLAY.scope(documents, run_with_model(
        &root, &album, &queue, &base, "scripted/album-first:online",
    )).await;
    drop(stop);
    let requests = server.join().unwrap();
    assert_eq!(requests.iter().filter(|r| r.starts_with("POST /v1/chat/completions ")).count(), 2);
    let tags = read_track_metadata_without_lyrics(&path).unwrap();
    // A circulation report dates the recording, not the owned edition, so the
    // model's referenced year is offered for review and never written.
    assert_eq!(tags.year, None);
    let year = result.field_review.iter().find(|row| row.field == Field::Year).unwrap();
    assert_eq!(year.status, "held");
    assert_eq!(year.reason, "unsupported_year_source");
    assert_eq!(json!(year)["suggestion"]["value"], "2014");
    assert_eq!(tags.title, before.title);
    assert_eq!(tags.artist, before.artist);
    assert_eq!(tags.artists, before.artists);
    assert_eq!(tags.album, before.album);
    assert_eq!(tags.album_artist, before.album_artist);
    assert_eq!(tags.album_artists, before.album_artists);
    assert_eq!(tags.track_number, before.track_number);
    assert_eq!(tags.disc_number, before.disc_number);
    assert_eq!(tags.genre, before.genre);
    assert_eq!(tags.comment, before.comment);
    assert_eq!(std::fs::read(note_path).unwrap(), note.as_ref());
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(), payload);
    let model = result.diagnostics.iter().find(|row| row["stage"] == "album_first_model").unwrap();
    assert_eq!(model["yearContextDiscovery"]["status"], "context_found");
    let accepted = &model["estimateDecisions"][0];
    assert_eq!(accepted["reason"], "accepted");
    assert_eq!(accepted["source"]["published"], "2014-02-16");
    assert!(accepted["source"]["eventDate"].is_null());
    assert!(accepted["inputSha256"].is_string());
    let discovery = &model["yearContextDiscovery"];
    let cache_scope = discovery["documentCache"].as_str().unwrap();
    assert_eq!(cache_scope, year_context::DOCUMENT_CACHE);
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    for attempt in discovery["attempts"].as_array().unwrap() {
        use crate::infra::hash::Sha256;
        let key = attempt["cacheKey"].as_str().unwrap();
        let doc = cache.release_detail(cache_scope,key).expect("an exact retained publisher body");
        let bytes = doc["html"].as_str().unwrap().as_bytes();
        assert_eq!(doc["bodyBytes"], bytes.len());
        assert_eq!(doc["bodySha256"], format!("{:x}", Sha256::digest(bytes)));
        assert_eq!(doc["bodySha256"], attempt["source"]["bodySha256"]);
        assert_eq!(doc["finalUrl"], attempt["url"]);
        assert_eq!(doc["httpStatus"], attempt["httpStatus"]);
        if retained.is_some() {
            println!("Retained publisher document {} {} {}", doc["finalUrl"], doc["bodySha256"], key);
        }
    }
}

#[tokio::test]
async fn dated_recording_budget_reaches_uncovered_years_before_genre_only_gaps() {
    let root = super::super::tests::temp_root();
    let album = root.join("Other Artist/Collection");
    let queue = WriteQueue::default();
    make_track(&queue, &album, "Song", "Collection", "Other Artist", 1, false).await;
    let (groups, _) = inventory(&album, &queue).unwrap();
    let seed = &groups[0].tracks[0];
    let mut request = build_lookup_request(&album).unwrap();
    let local = request.tracks[0].clone();
    let tracks = (0..6).map(|index| {
        let mut data = seed.data.clone();
        data.title = Some(format!("Song {index}"));
        data.genre = None;
        data.year = (index < 3).then(|| "2020".into());
        Track { bound: seed.bound.clone(), data }
    }).collect::<Vec<_>>();
    request.tracks = tracks.iter().map(|track| {
        let mut row = local.clone();
        row.title = track.data.title.clone();
        row.filename = row.title.clone();
        row
    }).collect();
    let diagnostics = [json!({"stage":"album_first_field_preview","fields":[
        {"track":5,"field":"year","reason":"corroborated_missing_field","value":"2020"}
    ]})];
    let order = recording_context_order(&tracks, &request, &[], &diagnostics);
    assert_eq!(&order[..3], &[3,4,0],
        "dated research must reach both unsupported years within the unchanged three-track cap, before earlier style-only gaps");
    assert_eq!(order, vec![3,4,0,1,2,5],
        "covered dates must not consume the scarce date-research slots; style-only gaps retain stable local order");
}

#[tokio::test]
async fn one_bound_program_year_does_not_cover_other_recordings() {
    let root = super::super::tests::temp_root();
    let album = root.join("Other Artist/Collection");
    let queue = WriteQueue::default();
    for title in ["A", "B", "C"] {
        make_track(&queue, &album, title, "Collection", "Other Artist", 1, false).await;
    }
    let (mut groups, _) = inventory(&album, &queue).unwrap();
    let tracks = &mut groups[0].tracks;
    for track in tracks.iter_mut() {
        track.data.year = None;
        track.data.genre = Some("Pop".into());
    }
    let mut request = build_lookup_request(&album).unwrap();
    for (local, track) in request.tracks.iter_mut().zip(tracks.iter()) {
        local.source = Some(track.bound.clone());
    }
    let context = json!({"stage":"album_first_source_context","program":{"programs":[{
        "provider":"kuwo","releaseId":"123","album":"Collection","artist":"Other Artist",
        "year":"2021","reason":"compatible_recording_program_context_only_not_original_pressing",
        "trackCount":1,"matchedTracks":1,"matchedAssets":1,
        "tracks":[{"title":"B","artist":"Other Artist","durationMs":1000,"track":1,"year":"2021"}],
        "localBindings":[{"track":0,"date":"2021-01-01","inputSource":request.tracks[1].source,
            "nativeYearReceipt":{"cacheScope":"ordinary-year-context-v1","cacheKey":"a".repeat(64)}}]
    }]}});
    assert_eq!(recording_context_order(tracks, &request, &[], std::slice::from_ref(&context)), vec![0,2,1],
        "only the exact source-bound B year is covered; A and C still require dated recording research");
    let mut unrelated = context;
    unrelated["program"]["programs"][0]["localBindings"][0]["inputSource"]["fingerprint"] = json!("foreign-file");
    assert_eq!(recording_context_order(tracks, &request, &[], &[unrelated]), vec![0,1,2],
        "an unrelated or changed file must not suppress a pending year lookup");
}

#[tokio::test]
async fn research_collection_order_preserves_the_slots_for_uncovered_fields() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions");
    let queue = WriteQueue::default();
    make_track(&queue, &album, "Song", "Sessions", "Solo", 1, false).await;
    let (groups, _) = inventory(&album, &queue).unwrap();
    let seed = &groups[0].tracks[0];
    let mut request = build_lookup_request(&album).unwrap();
    let local = request.tracks[0].clone();
    let tracks: Vec<_> = (0..8).map(|i| {
        let mut data = seed.data.clone();
        data.title = Some(format!("Song {i}"));
        data.genre = (i != 3).then(|| "Pop".into());
        data.year = (i == 7).then(|| "2021".into());
        Track { bound:seed.bound.clone(), data }
    }).collect();
    request.tracks = tracks.iter().map(|track| {
        let mut row = local.clone();
        row.title = track.data.title.clone();
        row.filename = row.title.clone();
        row
    }).collect();
    let provider = AlbumCandidate {
        source:LookupSource::Musicbrainz, album:Some("Sessions".into()),
        year:Some("2021".into()),
        tracks:[0,1,3].into_iter().map(|i| TrackCandidate {
            title:Some(format!("Song {i}")), artist:Some("Solo".into()), length:Some(1000.0),
            ..Default::default()
        }).collect(),
        ..Default::default()
    };
    let diagnostics = [json!({"stage":"album_first_field_preview","fields":[
        {"track":2,"field":"year","status":"proposed","reason":"corroborated_missing_field","value":"2021"},
        {"track":4,"field":"year","status":"held","reason":"conflicting_evidence","value":null},
    ]})];
    let order = recording_context_order(&tracks, &request, &[&provider], &diagnostics);
    assert_eq!(&order[..3], &[4,5,6],
        "a conflicting year remains uncovered and must reach dated research before a genre-only gap");
    assert_eq!(order, vec![4,5,6,3,0,1,2],
        "a year witness does not cover genre, but uncovered dates get the bounded slots first; each priority remains stable");
}

#[tokio::test]
async fn research_collection_admits_three_licensed_lookups_in_supplied_order() {
    let root = super::super::tests::temp_root();
    let album = root.join("Solo/Sessions");
    let queue = WriteQueue::default();
    for name in ["A", "B", "C", "D", "E"] {
        make_track(&queue, &album, name, "Sessions", "Solo", 1, false).await;
    }
    let mut request = build_lookup_request(&album).unwrap();
    for (name, track) in ["A", "B", "C", "D", "E"].into_iter().zip(&mut request.tracks) {
        track.source = Some(RecordingSource::capture(&album.join(format!("{name}.wav"))).unwrap());
    }
    request.tracks[2].source = None;
    request.tracks[4].filename = Some("Incompatible Title".into());
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(|request| {
        assert!(request.starts_with("GET /apple/search?"), "{request}");
        ("200 OK".into(), json!({"results":[]}).to_string())
    });
    let providers = ProviderState::at(
        ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"),
    ).with_apple_catalog(&format!("{base}/apple"));
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let contexts = field_sources::licensed_context::gather(&request, &[4,2,0,3,1],
        &AutoTagServices { providers:&providers, cache:&cache, queue:&queue, alias_file:&root.join("aliases.json") },
        &AtomicBool::new(false),
    ).await;
    drop(stop);
    let wire = server.join().unwrap();
    assert_eq!(wire.len(), 3);
    assert!(["Solo+A", "Solo+D", "Solo+B"].iter().zip(wire.iter()).all(|(term, request)| request.contains(&format!("term={term}"))));
    let attempts = contexts["attempts"].as_array().unwrap();
    assert_eq!(attempts.iter().map(|r| r["track"].as_u64().unwrap()).collect::<Vec<_>>(), vec![4,2,0,3,1]);
    assert_eq!(attempts[0]["reason"],"local_recording_metadata_or_filename_incompatible");
    assert_eq!(attempts[1]["reason"],"missing_local_recording_source");
    assert_eq!(contexts["trackLimit"],3);
    assert_eq!(contexts["previewLimit"],2);
}

#[tokio::test]
async fn bounded_dub_genre_research_reaches_ordinary_unmapped_named_versions() {
    for (title, filename, artist, expected_genre) in [
        (
            "Single Ladies (Put A Ring On It Escape & Dom Capello Dub)",
            "Unknown Singer-Single Ladies (Put A Ring On It Escape _ Dom Capello Dub)",
            "Beyoncé", "Dance",
        ),
        ("Harbour Road (Night Ensemble Dub)", "Harbour Road (Night Ensemble Dub)", "North Singer", "Electronic"),
    ] {
        let root = super::super::tests::temp_root();
        let album = root.join(artist).join("Sessions");
        let queue = WriteQueue::default();
        let file = make_track(&queue, &album, filename, "Sessions", artist, 4, false).await;
        write_track_queued(&queue, file.clone(), serde_json::from_value(json!({
            "title":title,"albumArtist":artist,"discNumber":1,"trackNumber":1,"year":"2008"
        })).unwrap()).await.unwrap();
        let audio = crate::commands::mutations::track_payload_digest(&file).unwrap();
        let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
            let body = if request.starts_with("POST /v1/chat/completions ") {
                let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
                if envelope["response_format"]["json_schema"]["name"] == "AlbumFirstGenreDiscovery" {
                    return ("200 OK".into(), json!({"choices":[{"message":{"content":"{\"leads\":[]}"}}]}).to_string());
                }
                assert_eq!(packet["groups"][0]["tracks"][0]["title"], title);
                assert_eq!(packet["groups"][0]["tracks"][0]["performer"], artist);
                assert_eq!(packet["fieldTasks"], json!([{"track":0,"field":"genre","referenceRequired":true}]));
                assert!(packet.get("artistGenreContexts").is_none());
                let scoped = envelope["model"] == "scripted/album-first"
                    && envelope.get("tools").is_none()
                    && envelope.get("plugins").is_none();
                reply(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],
                    "trackGenres": if scoped { json!([{"track":0,"genre":expected_genre}]) } else { json!([]) }}))
            } else {
                json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
            };
            ("200 OK".into(),body)
        });
        let result = run_with_model(&root, &album, &queue, &base, "scripted/album-first:online").await;
        drop(stop);
        let requests = server.join().unwrap();
        assert_eq!(requests.iter().filter(|r| r.starts_with("POST /v1/chat/completions ")).count(),2);
        assert!(result.diagnostics.iter().any(|r| r["genreContextDiscovery"]["heldTracks"] == json!([0])),
            "a named dub with unavailable provider evidence and no validated public lead stays held rather than copying a parent-song genre");
        let tags = read_track_metadata_without_lyrics(&file).unwrap();
        assert_eq!(tags.genre,None);
        assert_eq!(tags.artist.as_deref(), Some(artist));
        assert_eq!(tags.year.as_deref(), Some("2008"));
        assert_eq!(crate::commands::mutations::track_payload_digest(&file).unwrap(), audio);
        assert!(!result.field_review.iter().any(|r| r.field == Field::Genre && r.status == "applied"));
    }
}

#[tokio::test]
async fn year_context_album_only_remix_reaches_ordinary_fallback_with_both_credits() {
    const TITLE: &str = "Glass Harbour";
    const ALBUM: &str = "Glass Harbour (Rowan Vale Remix)";
    const PERFORMER: &str = "Rowan Vale&Arlen Lake";
    const HEADING: &str = "Listen: Arlen Lake’s Glass Harbour (Rowan Vale Remix)";
    const URL: &str = "https://pitchfork.com/news/fixture-glass-harbour/";
    let root = super::super::tests::temp_root();
    let album = root.join("Arlen Lake").join(ALBUM);
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, TITLE, ALBUM, PERFORMER, 4, false).await;
    write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
        "artists":["Rowan Vale","Arlen Lake"],"trackNumber":1,"discNumber":1,"genre":"Pop"
    })).unwrap()).await.unwrap();
    let before = read_track_metadata_without_lyrics(&path).unwrap();
    let audio = crate::commands::mutations::track_payload_digest(&path).unwrap();
    let replay = BTreeMap::from([(URL.to_owned(), (200, format!(
        r#"<meta property="article:published_time" content="2016-05-11"><h1>{HEADING}</h1>"#
    )))]);
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(envelope["model"], "scripted/album-first");
            match envelope["response_format"]["json_schema"]["name"].as_str().unwrap() {
                "AlbumFirstYearDiscovery" => {
                    let target = &packet["tracks"][0];
                    assert_eq!(target["title"], TITLE);
                    assert_eq!(target["album"], ALBUM);
                    assert_eq!(target["performer"], PERFORMER);
                    assert_eq!(target.as_object().unwrap().keys().map(String::as_str).collect::<BTreeSet<_>>(),
                        BTreeSet::from(["album","albumArtist","performer","recordingId","seconds","title","track"]));
                    json!({"choices":[{"message":{"content":json!({"leads":[{
                        "track":0,"url":URL,"titleQuote":HEADING,"circulationQuote":HEADING,
                        "published":"2016-05-11","versionCredit":"Rowan Vale"
                    }]}).to_string()}}]}).to_string()
                }
                "AlbumFirstFallback" => {
                    assert!(envelope.get("tools").is_none());
                    let references = packet["estimateReferences"].as_array();
                    let track_years = references.map(|rows| json!([{
                        "track":0,"year":rows[0]["values"][0],"ref":rows[0]["ref"],
                        "interpretation":"documented-circulation","basis":"Dated reporting identifies the named remix and both performers."
                    }])).unwrap_or_else(|| json!([]));
                    reply(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],
                        "trackGenres":[],"trackYears":track_years}))
                }
                other => panic!("unexpected completion {other}"),
            }
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = year_context::REPLAY.scope(replay, run_with_model(
        &root, &album, &queue, &base, "scripted/album-first:online",
    )).await;
    drop(stop);
    assert_eq!(server.join().unwrap().iter().filter(|r| r.starts_with("POST /v1/chat/completions ")).count(),
        2, "named album context for the exact base recording should get one discovery and one recommendation");
    let after = read_track_metadata_without_lyrics(&path).unwrap();
    assert_eq!(after.year, None);
    assert_year_offered(&result, "", "2016");
    assert_eq!(after.artist, before.artist);
    assert_eq!(after.artists, before.artists);
    assert_eq!(after.genre, before.genre);
    assert_eq!(after.track_number, before.track_number);
    assert_eq!(after.disc_number, before.disc_number);
    assert!(before.album_artist.is_none());
    assert_eq!(after.album_artist.as_deref(), Some("Arlen Lake"));
    assert!(result.field_review.iter().any(|row| row.field == Field::AlbumArtist
        && row.status == "applied" && json!(row)["origin"] == "libraryInference"));
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(), audio);
}

#[tokio::test]
async fn bounded_genre_research_admits_an_album_only_remix_with_complete_credits() {
    const TITLE: &str = "Glass Harbour";
    const ALBUM: &str = "Glass Harbour (Rowan Vale Remix)";
    const PERFORMER: &str = "Rowan Vale&Arlen Lake";
    let root = super::super::tests::temp_root();
    let album = root.join("Archive").join(ALBUM);
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, "Rowan Vale_Arlen Lake-Glass Harbour", ALBUM, PERFORMER, 4, false).await;
    write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
        "title":TITLE,"artists":["Rowan Vale&Arlen Lake"],"trackNumber":1,"discNumber":1
    })).unwrap()).await.unwrap();
    let before = read_track_metadata_without_lyrics(&path).unwrap();
    let payload = crate::commands::mutations::track_payload_digest(&path).unwrap();
    assert!(before.genre.is_none() && before.year.is_none());
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(envelope["model"], "scripted/album-first");
            match envelope["response_format"]["json_schema"]["name"].as_str().unwrap() {
                "AlbumFirstYearDiscovery" => {
                    assert_eq!(packet["tracks"][0]["performer"], PERFORMER);
                    json!({"choices":[{"message":{"content":"{\"leads\":[]}"}}]}).to_string()
                }
                "AlbumFirstFallback" => {
                    let track = &packet["groups"][0]["tracks"][0];
                    assert_eq!(track["title"], TITLE);
                    assert_eq!(track["album"], ALBUM);
                    assert_eq!(track["performer"], PERFORMER);
                    assert!(packet.get("artistGenreContexts").is_none());
                    assert!(packet.get("estimateReferences").is_none());
                    assert!(packet["fieldTasks"].as_array().unwrap().contains(&json!({"track":0,"field":"year"})));
                    let selected = envelope.get("tools").is_none()
                        && envelope.get("plugins").is_none();
                    reply(json!({"candidate":null,"genre":null,"year":null,"discOrder":[],
                        "trackGenres":if selected {json!([{"track":0,"genre":"Electronic"}])} else {json!([])},
                        "trackYears":[{"track":0,"year":null,"interpretation":"documented-circulation","basis":"No compatible dated source."}]}))
                }
                other => panic!("unexpected completion {other}"),
            }
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = run_with_model(&root, &album, &queue, &base, "scripted/album-first:online").await;
    drop(stop);
    assert_eq!(server.join().unwrap().iter().filter(|r| r.starts_with("POST /v1/chat/completions ")).count(),2);
    let after = read_track_metadata_without_lyrics(&path).unwrap();
    assert_eq!(after.genre, before.genre);
    assert_eq!(after.year, before.year);
    assert_eq!(after.artist, before.artist);
    assert_eq!(after.artists, before.artists);
    assert_eq!(after.track_number, before.track_number);
    assert_eq!(after.disc_number, before.disc_number);
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(), payload);
    assert!(result.field_review.iter().any(|row| row.field == Field::Genre && row.status == "held"
        && json!(row)["suggestion"]["value"] == "Electronic"));
}

#[tokio::test]
async fn ordinary_large_worklist_fits_a_typed_recommendation_without_repair() {
    let root = super::super::tests::temp_root();
    let album = root.join("Sol Ensemble/Collected Sessions");
    let queue = WriteQueue::default();
    let mut files = Vec::new();
    let mut catalog_rows = Vec::new();
    for index in 0..23 {
        let title = format!("Session {index:02}");
        let path = make_track(&queue, &album, &title, "Collected Sessions", "Sol Ensemble", 2 + index, true).await;
        let mut patch = json!({"trackNumber":index+1,"discNumber":1});
        if index != 22 {
            patch["albumArtist"] = json!("Sol Ensemble");
        }
        if index >= 15 {
            patch["genre"] = json!("Folk");
        }
        write_track_queued(&queue, path.clone(), serde_json::from_value(patch).unwrap()).await.unwrap();
        files.push(path);
        catalog_rows.push(json!({"position":index+1,"number":(index+1).to_string(),
            "title":title,"length":(2+index)*1000,"artist-credit":[{"name":"Sol Ensemble"}],
            "recording":{"id":format!("11000000-0000-4000-8000-{index:012}"),
                "title":title,"length":(2+index)*1000,"video":false}}));
    }
    let payloads = files.iter().map(|path| crate::commands::mutations::track_payload_digest(path).unwrap()).collect::<Vec<_>>();
    let mb = json!({"id":MB,"title":"Collected Sessions","status":"Official",
        "artist-credit":[{"name":"Sol Ensemble",
            "artist":{"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb","name":"Sol Ensemble"}}],
        "media":[{"position":1,"format":"CD","track-count":23,"tracks":catalog_rows}]});
    let dg = json!({"id":42,"title":"Collected Sessions","artists":[{"id":19,"name":"Sol Ensemble"}],
        "formats":[{"name":"CD","qty":"1"}],"tracklist":catalog_rows.iter().rev().enumerate()
            .map(|(index,row)| json!({"position":(index+1).to_string(),"title":row["title"],
                "duration":format!("0:{:02}",24-index),"type_":"track"})).collect::<Vec<_>>()});
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        let body = if request.starts_with("GET /mb/release/aaaaaaaa-") {
            mb.to_string()
        } else if request.starts_with("GET /dg/releases/42 ") || request.starts_with("GET /dg/releases/42?") {
            dg.to_string()
        } else if request.starts_with("POST /v1/chat/completions ") {
            let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let prompt = envelope["messages"][0]["content"].as_str().unwrap();
            let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            let tasks = packet["fieldTasks"].as_array().unwrap();
            assert_eq!(
                ["year", "genre", "albumArtist"].map(|field| tasks.iter().filter(|row| row["field"] == field).count()),
                [23, 15, 1],
            );
            let candidates = packet["candidates"].as_array().unwrap();
            for provider in ["musicbrainz", "discogs"] {
                assert!(candidates.iter().any(|row| row["provider"] == provider
                    && row["catalogRows"]["complete"] == true && row["closestEligible"] == true));
            }
            let candidate = candidates.iter().find(|row| row["provider"] == "musicbrainz").unwrap()["index"].clone();
            let typed_contract = ["four ASCII digits", "JSON strings", "Return [] for discOrder",
                "only tracks listed for that field in fieldTasks", "Do not echo", "400 characters", "280 characters",
                "using the supplied schema", "ref is required by the schema"].iter().all(|text| prompt.contains(text));
            if envelope["max_tokens"].as_u64().unwrap() < 1800 {
                json!({"id":"gen-truncated","model":"scripted/album-first",
                    "choices":[{"message":{"content":"{\"candidates\":["},"finish_reason":"length"}]}).to_string()
            } else if !typed_contract {
                reply(json!({"candidate":candidate,"genre":null,"year":2004,"discOrder":[[0]],
                    "trackGenres":[],"trackYears":[],"albumCredit":null}))
            } else {
                reply(json!({"candidate":candidate,"genre":null,"year":null,"discOrder":[],
                    "trackGenres":tasks.iter().filter(|task|task["field"]=="genre")
                        .map(|task|json!({"track":task["track"],"genre":"Jazz","confidence":0.8})).collect::<Vec<_>>(),
                    "trackYears":tasks.iter().filter(|task|task["field"]=="year")
                        .map(|task|json!({"track":task["track"],"year":"2004","interpretation":"recording-first-release","confidence":0.8,
                            "basis":"Documented compatible performance from a dated broadcast; original source uncertain."})).collect::<Vec<_>>(),
                    "albumCredit":null,"genreConfidence":null,"yearConfidence":null,"suggestions":[]}))
            }
        } else {
            json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string()
        };
        ("200 OK".into(), body)
    });
    let result = run(&root, &album, &queue, &base).await;
    drop(stop);
    let requests = server.join().unwrap();
    let model_calls = requests.iter().filter(|req| req.starts_with("POST /v1/chat/completions ")).count();
    let model = result.diagnostics.iter().find(|row| row["stage"] == "album_first_model").unwrap();
    assert_eq!(model["status"], "received", "saved completion must survive typed decoding: {model}");
    assert_eq!(model_calls, 1, "a full worklist should fit in the first request");
    assert!(!model["acceptedCandidate"].is_null());
    assert_eq!(model["yearEstimates"].as_array().unwrap().len(), 23);
    for (path, payload) in files.iter().zip(payloads) {
        let tags = read_track_metadata_without_lyrics(path).unwrap();
        assert_eq!(tags.year,None,"complete catalogues without dates cannot support the model year");
        // The blank genres take the Folk the tagged local songs agree on, ahead of the model's Jazz.
        assert_eq!(tags.genre.as_deref(), Some("Folk"));
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(result.field_review.iter().any(|row| row.file_name == name && row.field == Field::Year
            && row.status == "held" && json!(row)["suggestion"]["value"] == "2004"));

        assert_eq!(tags.artist.as_deref(), Some("Sol Ensemble"));
        assert_eq!(tags.comment.as_deref(), Some("preserve sentinel"));
        assert_eq!(crate::commands::mutations::track_payload_digest(path).unwrap(), payload);
    }
}

#[test]
fn recommendation_budget_counts_output_rows_and_caps_large_worklists() {
    assert_eq!(recommendation_token_budget(&[]), 1100);
    assert_eq!(recommendation_token_budget(&[json!({"track":0,"field":"year","referenceRequired":true})]), 1100);
    let mut tasks = (0..8).map(|track| json!({"track":track,"field":"year"})).collect::<Vec<_>>();
    tasks.extend((0..5).map(|track| json!({"track":track,"field":"genre"})));
    assert_eq!(recommendation_token_budget(&tasks), 1480);
    tasks[0]["referenceRequired"] = json!(true);
    tasks.push(json!({"track":0,"field":"albumArtist"}));
    assert_eq!(recommendation_token_budget(&tasks), 1496,
        "scoped rows need room for a ref while album credit uses a top-level key");
    let largest_album = (0..60).flat_map(|track| ["year", "genre", "albumArtist"].map(|field| {
        json!({"track":track,"field":field,"referenceRequired":field!="albumArtist"})
    })).collect::<Vec<_>>();
    assert_eq!(recommendation_token_budget(&largest_album), 8192);
}

#[test]
fn remix_classification_must_retain_the_credit_that_expands_the_named_version() {
    let body: Value = serde_json::from_str(include_str!("../../../test/fixtures/tauri/version-genre/diva-discogs.json")).unwrap();
    let projected = supplied_rows(&body, false).unwrap();
    let mojo = projected["tracklist"].as_array().unwrap().iter()
        .find(|row| row["position"] == "5").unwrap();
    assert_eq!(mojo["extraartists"][0]["name"], "Maurice Joshua",
        "the abbreviated Mojo title cannot bind the local Maurice Joshua version without its explicit remix-role credit");
    assert_eq!(mojo["extraartists"][0]["role"], "Remix");
}

#[tokio::test]
async fn ordinary_exact_club_dub_context_rejects_parent_genre_and_writes_only_a_referenced_family() {
    for answer_kind in ["valid", "parent", "shared", "wrong-field", "changed-file", "no-leads", "unavailable"] {
        let root=super::super::tests::temp_root();let album=root.join("Arlen Lake/Glass Harbour");let queue=WriteQueue::default();
        let path=make_track(&queue,&album,"Glass Harbour (Rowan Vale & North Cape Dub)","Glass Harbour","Arlen Lake",371,false).await;
        write_track_queued(&queue,path.clone(),serde_json::from_value(json!({
            "albumArtist":"Arlen Lake","artists":["Arlen Lake"],"trackNumber":2,"discNumber":1,"year":"2009"
        })).unwrap()).await.unwrap();
        let before=read_track_metadata_without_lyrics(&path).unwrap();
        let audio=crate::commands::mutations::track_payload_digest(&path).unwrap();
        const URL:&str="https://borderlinemusic.com/products/independent-fixture";
        let html=include_str!("../../../test/fixtures/tauri/version-genre/independent-product.html");
        let replay=BTreeMap::from([(URL.to_owned(),(if answer_kind=="unavailable"{503}else{200},html.to_owned()))]);
        let mutated=path.clone();
        let(base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
            let body=if request.starts_with("POST /v1/chat/completions ") {
                let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
                match envelope["response_format"]["json_schema"]["name"].as_str().unwrap() {
                    "AlbumFirstGenreDiscovery" if answer_kind=="no-leads"=>json!({"choices":[{"message":{"content":"{\"leads\":[]}"}}]}).to_string(),
                    "AlbumFirstGenreDiscovery"=>json!({"choices":[{"message":{"content":json!({"leads":[{"track":0,"url":URL,
                        "headingQuote":"Arlen Lake - Glass Harbour - Remix CD Single",
                        "rowQuote":"Rowan Vale & North Cape Club Dub - 6:11",
                        "programQuote":"Import DJ service CD with remixes."}]}).to_string()}}]}).to_string(),
                    "AlbumFirstFallback"=>{
                        let refs=packet["estimateReferences"].as_array().expect("exact same-arrangement source must constrain this genre");
                        if matches!(answer_kind,"no-leads"|"unavailable") {
                            assert!(refs.is_empty());assert_eq!(packet["fieldTasks"][0]["referenceRequired"],true);
                            return ("200 OK".into(),reply(json!({"candidate":null,"genre":"Dance-pop, R&B, Bounce","year":null,
                                "discOrder":[],"trackGenres":[{"track":0,"genre":"Dance-pop, R&B, Bounce","ref":null}],"trackYears":[]})));
                        }
                        let reference=refs.iter().find(|r|r["track"]==0 && r["field"]=="genre").unwrap();
                        assert_eq!(reference["source"]["classificationScope"],"authored_broad_club_remix_family_estimate_not_published_genre_or_original_pressing");
                        assert_eq!(packet["fieldTasks"][0]["referenceRequired"],true);
                        assert!(!packet.to_string().contains(".wav"),"research context contains public metadata, never local paths");
                        if answer_kind=="changed-file" {
                            use std::io::Write;
                            std::fs::OpenOptions::new().append(true).open(&mutated).unwrap().write_all(b"externally changed source").unwrap();
                        }
                        reply(json!({"candidate":null,"genre":if answer_kind=="shared"{json!("Electronic")}else{Value::Null},
                            "year":null,"discOrder":[],"trackGenres":if answer_kind=="shared"{json!([])}else{json!([{
                                "track":0,"genre":if answer_kind=="parent"{"Dance-pop, R&B, Bounce"}else{"Electronic"},
                                "ref":if answer_kind=="wrong-field"{json!(99)}else{reference["ref"].clone()}
                            }])},"trackYears":[],"albumCredit":null}))
                    },
                    other=>panic!("unexpected completion {other}"),
                }
            }else{json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"items":0,"pages":0}}).to_string()};
            ("200 OK".into(),body)
        });
        let result=version_genre_context::REPLAY.scope(replay,run_with_model(&root,&album,&queue,&base,"scripted/album-first:online")).await;
        drop(stop);server.join().unwrap();
        if answer_kind=="changed-file" {
            assert!(!result.field_review.iter().any(|r|r.field==Field::Genre && r.status=="applied"),"stale captured files may never receive a new genre");
            continue;
        }
        let after=read_track_metadata_without_lyrics(&path).unwrap();
        assert_eq!(after.genre.as_deref(),if answer_kind=="valid"{Some("Electronic")}else{None},
            "a repeated generic parent answer or missing/wrong reference must hold the same-version task: {answer_kind}");
        assert_eq!(after.artist,before.artist);assert_eq!(after.artists,before.artists);assert_eq!(after.year,before.year);
        assert_eq!(after.album_artist,before.album_artist);assert_eq!(after.track_number,before.track_number);assert_eq!(after.disc_number,before.disc_number);
        assert_eq!(after.comment,before.comment);assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),audio);
        if answer_kind=="valid" { assert!(result.field_review.iter().any(|r|r.field==Field::Genre && r.status=="applied" && json!(r)["origin"]=="modelEstimate")); }
    }
}

#[tokio::test]
async fn bound_distributor_program_year_rejects_other_remix_dates_and_interpretations() {
    let root=super::super::tests::temp_root();let album=root.join("Lead/Glass Harbour (Rowan Vale Remix)");let queue=WriteQueue::default();
    let path=make_track(&queue,&album,"Glass Harbour","Glass Harbour (Rowan Vale Remix)","Rowan Vale&Arlen Lake",4,false).await;
    let(groups,_)=inventory(&album,&queue).unwrap();let mut request=build_lookup_request(&album).unwrap();request.tracks[0].source=Some(groups[0].tracks[0].bound.clone());
    let mut program=json!({"provider":"kuwo","releaseId":"1234","year":"2016",
        "localBindings":[{"track":0,"inputSha256":groups[0].tracks[0].bound.content_sha256(),"sourceRowId":"987",
            "title":"Glass Harbour (Rowan Vale Remix)","date":"2016-01-17","proof":"ordered_credits_duration_mpeg_asset_and_artwork"}]});
    let cache = crate::state::sqlite::CacheState::new_in(root.join("cache")); assert!(cache.initialize(None));
    assert!(bind_year_context(&mut program["localBindings"][0], &groups[0].tracks[0].bound, "2016",
        OrdinaryYearKind::DistributorAsset, json!({"provider":"kuwo","releaseId":"1234","sourceRowId":"987","date":"2016-01-17"}),
        json!({"native":"test_validated_asset"}), &cache));
    let diagnostic = |program| json!({"stage":"album_first_source_context","program":program});
    let mut scope=estimate_scope::Scope::default();scope.add_ordinary_year_contexts(&groups,&request,&[diagnostic(program.clone())],&cache);
    assert!(scope.requires_reference(0,Field::Year));assert!(!scope.requires_reference(0,Field::Genre),"a programme date has no genre authority");
    for (year,interpretation,reference,accepted) in [("2016","program",json!(0),true),
        ("2014","program",json!(0),false),("2016","recording-first-release",json!(0),false),("2016","program",Value::Null,false)] {
        let response:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[],"year":"2014","trackYears":[{"track":0,"year":year,
            "interpretation":interpretation,"basis":"Bound compatible programme","ref":reference}]})).unwrap();
        let decisions=scope.validate(&response,Some("Glass Harbour (Rowan Vale Remix)"),&groups);
        assert_eq!(decisions[&(0,Field::Year)].value.is_some(),accepted,"a source programme date must not become another remix's era guess: {year}/{interpretation}");
    }
    let mut incompatible=program.clone();incompatible["year"]=json!("2017");incompatible["localBindings"][0]["date"]=json!("2017-01-17");
    let mut conflict=estimate_scope::Scope::default();conflict.add_ordinary_year_contexts(&groups,&request,
        &[diagnostic(program.clone()),diagnostic(incompatible)],&cache);
    assert_eq!(conflict.public().len(),1,"tampering with a source date cannot mint a new programme reference or revoke valid evidence");
    let mut wrong=program;wrong["localBindings"][0]["inputSha256"]=json!("wrong");
    let mut unbound=estimate_scope::Scope::default();unbound.add_ordinary_year_contexts(&groups,&request,&[diagnostic(wrong)],&cache);
    assert!(unbound.requires_reference(0,Field::Year));assert!(unbound.public().is_empty(),"invalid known same-track proof must hold rather than reopen scalar fallback");
    std::fs::write(&path,b"changed local content").unwrap();
    let response:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[],"trackYears":[{"track":0,"year":"2016","interpretation":"program","basis":"Bound programme","ref":0}]})).unwrap();
    assert_eq!(scope.validate(&response,Some("Glass Harbour (Rowan Vale Remix)"),&groups)[&(0,Field::Year)].receipt["reason"],"stale_source");
}

#[tokio::test]
async fn review_repair_selected_provider_genre_survives_disagreement_and_no_source_hold() {
    review_repair_selected_provider_field(Field::Genre).await;
}
#[tokio::test]
async fn review_repair_selected_provider_year_precedes_distributor_estimate() {
    review_repair_selected_provider_field(Field::Year).await;
}

async fn review_repair_selected_provider_field(field: Field) {
    let root=super::super::tests::temp_root();let album=root.join("Arlen Lake/Night Programme");let queue=WriteQueue::default();
    let title="A Glass Harbour (Rowan Vale Remix)";
    let path=make_track(&queue,&album,title,"Night Programme","Arlen Lake",4,false).await;
    let other=make_track(&queue,&album,"B Unmatched (Other Person Remix)","Night Programme","Arlen Lake",5,false).await;
    for (index,file) in [&path,&other].into_iter().enumerate() {
        write_track_queued(&queue,file.clone(),serde_json::from_value(json!({"albumArtist":"Arlen Lake","artists":["Arlen Lake"],
            "trackNumber":index+1,"discNumber":1,"year":if field==Field::Genre{json!("2001")}else if index==1{json!("1977")}else{Value::Null},
            "genre":if field==Field::Year{json!("Existing genre")}else{Value::Null}})).unwrap()).await.unwrap();
    }
    let before=read_track_metadata_without_lyrics(&path).unwrap();let other_before=std::fs::read(&other).unwrap();
    let payload=crate::commands::mutations::track_payload_digest(&path).unwrap();
    let (base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
        let body=if request.starts_with("GET /dg/releases/42") || request.starts_with("GET /dg/releases/43") {
            let winner=request.starts_with("GET /dg/releases/42");
            json!({"id":if winner{42}else{43},"title":"Night Programme","year":if winner{2009}else{2010},
                "genres":[if winner{"Electronic"}else{"Hip Hop"}],"artists":[{"id":19,"name":"Arlen Lake"}],
                "tracklist":[{"position":"1","title":title,"duration":"0:04","type_":"track"}]}).to_string()
        }else if request.starts_with("POST /v1/chat/completions ") {
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            if envelope["response_format"]["json_schema"]["name"]=="AlbumFirstGenreDiscovery" {
                json!({"choices":[{"message":{"content":"{\"leads\":[]}"}}]}).to_string()
            }else {
                let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
                let chosen=packet["candidates"].as_array().unwrap().iter().find(|r|r["releaseId"]=="42").unwrap()["index"].clone();
                assert!(packet["fieldTasks"].as_array().unwrap().iter().any(|r|r["track"]==0 && r["field"]==json!(field) && r["referenceRequired"]==true),
                    "the selected provider must coexist with the demonstrated contextual fallback scope");
                let year_ref=packet["estimateReferences"].as_array().unwrap().iter().find(|r|r["field"]=="year").map(|r|r["ref"].clone());
                reply(json!({"candidate":chosen,"year":null,"genre":"Dance-pop, R&B, Bounce","discOrder":[],
                    "trackGenres":if field==Field::Genre{json!([{"track":0,"genre":"Dance-pop, R&B, Bounce","ref":null},{"track":1,"genre":"Dance-pop, R&B, Bounce","ref":null}])}else{json!([])},
                    "trackYears":if field==Field::Year{json!([{"track":0,"year":"2016","interpretation":"program","basis":"Bound contextual programme date","ref":year_ref.unwrap()}])}else{json!([])}}))
            }
        }else{json!({"count":0,"artists":[],"recordings":[],"releases":[],"results":[],"pagination":{"items":0,"pages":0}}).to_string()};
        ("200 OK".into(),body)
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
    let client=crate::state::providers::DiscogsClient::at(providers.http(),None,&format!("{base}/dg"));
    let candidates=vec![discogs_candidate(client.release_metadata_result("42").await.unwrap()),discogs_candidate(client.release_metadata_result("43").await.unwrap())];
    let mut request=build_lookup_request(&album).unwrap();
    for (local,file) in request.tracks.iter_mut().zip([&path,&other]) {local.source=Some(RecordingSource::capture(file).unwrap());}
    let mut starting=AutoTagRunResult::default();
    if field==Field::Year {
        starting.diagnostics.push(json!({"stage":"album_first_source_context","program":{
            "provider":"kuwo","releaseId":"1234","album":"Night Programme","artist":"Arlen Lake","year":"2016",
            "reason":"compatible_recording_program_context_only_not_original_pressing","trackCount":1,"matchedTracks":1,"matchedAssets":1,
            "tracks":[{"title":title,"artist":"Arlen Lake","durationMs":4000.0,"track":1,"year":"2016"}],
            "localBindings":[{"track":0,"inputSha256":request.tracks[0].source.as_ref().unwrap().content_sha256(),"sourceRowId":"987",
                "title":title,"date":"2016-01-17","proof":"ordered_credits_duration_mpeg_asset_and_artwork"}]}}));
    }
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    if field==Field::Year {
        assert!(bind_year_context(&mut starting.diagnostics[0]["program"]["localBindings"][0],request.tracks[0].source.as_ref().unwrap(),"2016",
            OrdinaryYearKind::DistributorAsset,json!({"provider":"kuwo","releaseId":"1234","sourceRowId":"987","date":"2016-01-17"}),
            json!({"native":"validated asset fixture"}),&cache));
    }
    let result=apply(&album,&request,&field_sources::CatalogEvidence{request:Some(request.clone()),candidates,..Default::default()},
        &AutoTagConfig{album_first_fallback:true,remote_lookup_enabled:Some(true),discogs_enabled:Some(true),llm_api_key:Some("test-only".into()),
            llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("scripted/album-first:online".into()),..Default::default()},
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},&AtomicBool::new(false),None,starting).await.unwrap();
    drop(stop);server.join().unwrap();let after=read_track_metadata_without_lyrics(&path).unwrap();
    assert_eq!(if field==Field::Genre{after.genre.as_deref()}else{after.year.as_deref()},Some(if field==Field::Genre{"Electronic"}else{"2009"}),
        "valid closest-edition fields must precede contextual fallback after candidate disagreement: {:?}",result.diagnostics);
    assert!(result.field_review.iter().any(|r|r.field==field && r.status=="applied" && json!(r)["origin"]=="aiSelectedEdition"));
    assert_eq!(after.artist,before.artist);assert_eq!(after.artists,before.artists);assert_eq!(after.album_artist,before.album_artist);
    assert_eq!(after.track_number,before.track_number);assert_eq!(after.disc_number,before.disc_number);assert_eq!(after.comment,before.comment);
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),payload);
    assert_eq!(std::fs::read(&other).unwrap(),other_before,"an unmapped track must retain its no-source hold and all existing tags");
}

#[tokio::test]
async fn terminal_failure_repair_actual_xo_bad_genre_does_not_erase_supported_year() {
    terminal_failure_repair_field_case("actual").await;
}
#[tokio::test]
async fn terminal_failure_repair_bad_year_cannot_use_shared_year_or_erase_valid_genre() {
    terminal_failure_repair_field_case("bad-year").await;
}
#[tokio::test]
async fn terminal_failure_repair_unidentifiable_genre_quarantines_only_genre() {
    terminal_failure_repair_field_case("unknown-genre").await;
}
#[tokio::test]
async fn terminal_failure_repair_unknown_refs_duplicate_years_and_local_indices_stay_held() {
    for case in ["unknown-ref","duplicate-year","unknown-year","bad-year-both"] {terminal_failure_repair_field_case(case).await;}
}
#[tokio::test]
async fn terminal_failure_repair_unscoped_genre_cannot_borrow_or_invent_a_reference() {
    for case in ["genre-year-ref","genre-unknown-ref"] {terminal_failure_repair_field_case(case).await;}
}
async fn terminal_failure_repair_field_case(case: &str) {
    let root=super::super::tests::temp_root();let album=root.join("Beyoncé/XO (Cella Remix)");let queue=WriteQueue::default();
    let path=make_track(&queue,&album,"XO","XO (Cella Remix)","Cella&Beyoncé",4,false).await;
    write_track_queued(&queue,path.clone(),serde_json::from_value(json!({"artists":["Cella","Beyoncé"],"albumArtist":"Beyoncé","trackNumber":1,"discNumber":1})).unwrap()).await.unwrap();
    let before=read_track_metadata_without_lyrics(&path).unwrap();let bytes=std::fs::read(&path).unwrap();let payload=crate::commands::mutations::track_payload_digest(&path).unwrap();
    let mut actual:Value=serde_json::from_str(include_str!("../../../test/fixtures/tauri/album-context/xo-r3-response.json")).unwrap();
    match case {
        "bad-year"=>{actual["trackYears"][0].as_object_mut().unwrap().remove("year");actual["trackYears"][0]["value"]=json!("2016");actual["trackGenres"]=json!([{"track":0,"genre":"Electronic","ref":null}]);},
        "unknown-genre"=>actual["trackGenres"][0]["track"]=json!("0"),
        "unknown-ref"=>actual["trackYears"][0]["ref"]=json!(999),
        "duplicate-year"=>{let other=actual["trackYears"][0].clone();actual["trackYears"].as_array_mut().unwrap().push(other);},
        "unknown-year"=>actual["trackYears"][0]["track"]=json!(9),
        "bad-year-both"=>actual["trackYears"][0]["year"]=json!(2016),
        "genre-year-ref"|"genre-unknown-ref"=>actual["trackGenres"]=json!([{"track":0,"genre":"Electronic","ref":if case=="genre-year-ref"{0}else{999}}]),
        "actual"=>{},other=>panic!("unknown case {other}"),
    }
    let (base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
        let body=if request.starts_with("POST /v1/chat/completions ") {
            json!({"choices":[{"message":{"content":actual.to_string()}}]}).to_string()
        }else{json!({"count":0,"artists":[],"recordings":[],"releases":[],"results":[],"pagination":{"items":0,"pages":0}}).to_string()};
        ("200 OK".into(),body)
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let mut request=build_lookup_request(&album).unwrap();request.tracks[0].source=Some(RecordingSource::capture(&path).unwrap());
    let mut starting=AutoTagRunResult{diagnostics:vec![json!({"stage":"album_first_source_context","program":{
        "provider":"kuwo","releaseId":"3889042","album":"XO (Cella Remix)","artist":"Cella&Beyoncé","year":"2016",
        "reason":"compatible_recording_program_context_only_not_original_pressing","trackCount":1,"matchedTracks":1,"matchedAssets":1,
        "tracks":[{"title":"XO (Cella Remix)","artist":"Cella&Beyoncé","durationMs":4000.0,"track":1,"year":"2016"}],
        "localBindings":[{"track":0,"inputSha256":request.tracks[0].source.as_ref().unwrap().content_sha256(),"sourceRowId":"66447788","title":"XO (Cella Remix)",
            "date":"2016-01-17","proof":"ordered_credits_duration_mpeg_asset_and_artwork"}]}})],..Default::default()};
    assert!(bind_year_context(&mut starting.diagnostics[0]["program"]["localBindings"][0],request.tracks[0].source.as_ref().unwrap(),"2016",
        OrdinaryYearKind::DistributorAsset,json!({"provider":"kuwo","releaseId":"3889042","sourceRowId":"66447788","date":"2016-01-17"}),
        json!({"native":"validated asset fixture"}),&cache));
    let result=apply(&album,&request,&field_sources::CatalogEvidence{request:Some(request.clone()),..Default::default()},
        &AutoTagConfig{album_first_fallback:true,remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),
            llm_provider:Some("openai".into()),llm_model:Some("scripted/album-first".into()),..Default::default()},
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},&AtomicBool::new(false),None,starting).await.unwrap();
    drop(stop);server.join().unwrap();let after=read_track_metadata_without_lyrics(&path).unwrap();
    assert_eq!(after.year,None,"a referenced year is never written: {case} {:?}",result.diagnostics);
    if matches!(case,"actual"|"unknown-genre"|"genre-year-ref"|"genre-unknown-ref") {
        // A valid referenced year survives unrelated row quarantine as a review suggestion.
        assert_year_offered(&result,"","2016");
    }
    assert_eq!(after.genre, None);
    if case == "bad-year" {
        assert!(result.field_review.iter().any(|row| row.field == Field::Genre
            && json!(row)["suggestion"]["value"] == "Electronic"));
    }
    assert_eq!(after.artist,before.artist);assert_eq!(after.artists,before.artists);assert_eq!(after.album_artist,before.album_artist);
    assert_eq!(after.title,before.title);assert_eq!(after.album,before.album);assert_eq!(after.track_number,before.track_number);assert_eq!(after.disc_number,before.disc_number);assert_eq!(after.comment,before.comment);
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),payload);
    assert!(case.starts_with("genre-") || result.diagnostics.iter().any(|row|row["rejectedEstimateRows"].as_array().is_some_and(|rows|!rows.is_empty())
        || row["status"]=="validation_failed" && row["reason"]=="recommendation_schema"),"every discarded estimate row must remain diagnostic: {case}");
    if !matches!(case,"actual"|"unknown-genre"|"bad-year"|"genre-year-ref"|"genre-unknown-ref") {assert_eq!(std::fs::read(&path).unwrap(),bytes,"invalid referenced year plus quarantined genre must make no write");}
}

#[test]
fn known_field_rows_repair_populated_extras_do_not_erase_requested_estimates() {
    // Local indices0 and1 exist, but only0 has blanks. An unsolicited row for
    // populated1 must be discarded without poisoning independently valid0.
    let mut data=json!({"candidate":null,"genre":"Pop","year":"2020","discOrder":[],
        "trackGenres":[{"track":0,"genre":"Electronic","ref":null},{"track":1,"genre":"Pop","ref":999}],
        "trackYears":[{"track":0,"year":"2020","interpretation":"program","basis":"Bound program","ref":0},
            {"track":1,"year":2021,"value":"Unrequested malformed field"}]});
    let tasks=vec![json!({"track":0,"field":"genre"}),json!({"track":0,"field":"year"})];
    let diagnostics=quarantine_estimate_rows(&mut data,&tasks,2);
    assert_eq!(data["trackGenres"],json!([{"track":0,"genre":"Electronic","ref":null}]),
        "known populated fields are not tasks and must not erase another track's supported genre");
    assert_eq!(data["trackYears"][0]["year"],"2020");assert_eq!(data["trackYears"].as_array().unwrap().len(),1);
    assert!(diagnostics.iter().all(|row|row["quarantine"]=="discarded_unrequested_field"));
}
#[test]
fn known_field_rows_repair_unknown_or_unidentifiable_indices_still_hold_whole_field() {
    for index in [json!(9),json!("0"),Value::Null] {
        let mut data=json!({"genre":"Pop","year":"2020","discOrder":[],
            "trackGenres":[{"track":0,"genre":"Electronic","ref":null},{"track":index,"genre":"Pop","ref":null}],"trackYears":[]});
        quarantine_estimate_rows(&mut data,&[json!({"track":0,"field":"genre"})],2);
        assert!(data["genre"].is_null());assert_eq!(data["trackGenres"],json!([{"track":0,"genre":null,"ref":null}]),
            "an unknown identifier cannot be assumed to name a populated local field");
        assert_eq!(data["year"],"2020","unknown genre routing cannot erase an independent year");
    }
}

#[tokio::test]
async fn ordinary_openrouter_album_answer_disables_reasoning_without_changing_other_providers() {
    for provider in ["openrouter", "openai"] {
        let root = super::super::tests::temp_root();
        let album = root.join("Lead/Sessions");
        let queue = WriteQueue::default();
        make_track(&queue, &album, "Song", "Sessions", "Lead", 1, false).await;
        let (groups, _) = inventory(&album, &queue).unwrap();
        let request = build_lookup_request(&album).unwrap();
        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = observed.clone();
        let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
            let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            captured.lock().unwrap().push(body);
            ("200 OK".into(), reply(json!({"candidate":null,"selectionReason":null,"genre":null,
                "year":null,"discOrder":[],"trackGenres":[],"trackYears":[],"albumCredit":null})))
        });
        let providers = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"));
        let cache = CacheState::new_in(root.join("cache")); assert!(cache.initialize(None));
        let model = "~deepseek/deepseek-v4-flash-latest";
        let config = AutoTagConfig {remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),
            llm_base_url:Some(format!("{base}/v1")),llm_provider:Some(provider.into()),llm_model:Some(model.into()),
            ..Default::default()};
        let (_, diagnostic, _) = research_album(&groups, &request, &[], &[], &[], &[], &config,
            AutoTagServices {providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},
            None, &AtomicBool::new(false), &BTreeMap::new()).await;
        drop(stop); server.join().unwrap();
        assert_eq!(diagnostic["status"], "received");
        let requests = observed.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let body = &requests[0];
        assert_eq!(body["response_format"]["json_schema"]["name"], "AlbumFirstFallback");
        assert_eq!(body["model"], model, "the configured request alias must remain verbatim");
        assert_eq!(body["max_tokens"], 1100);
        assert_eq!(body["temperature"], 0.0);
        assert!(body.get("provider").is_none());
        assert!(body.get("tools").is_none());
        if provider == "openrouter" {
            assert_eq!(body["reasoning"], json!({"enabled":false}),
                "the ordinary configured OpenRouter request must reserve its bounded budget for the answer");
        } else {
            assert!(body.get("reasoning").is_none(), "other API providers retain their existing wire contract");
        }
    }
}

#[tokio::test]
async fn ordinary_year_recording_program_reference_gates_the_native_write_and_readback() {
    const RELEASE: &str="aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const RECORDING: &str="bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    for valid in [false,true] {
        let root=super::super::tests::temp_root();let album=root.join("Arlen Lake/Sessions");let queue=WriteQueue::default();
        let path=make_track(&queue,&album,"Glass Harbour","Sessions","Arlen Lake",4,false).await;
        write_track_queued(&queue,path.clone(),serde_json::from_value(json!({"albumArtist":"Arlen Lake","genre":"Soul",
            "discNumber":1,"trackNumber":1,"musicbrainzTrackId":RECORDING})).unwrap()).await.unwrap();
        let before=read_track_metadata_without_lyrics(&path).unwrap();
        let payload=crate::commands::mutations::track_payload_digest(&path).unwrap();
        let captured=Arc::new(std::sync::Mutex::new(Value::Null));let seen=captured.clone();
        let(base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
            if request.starts_with("POST /v1/chat/completions ") {
                let body:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                let packet:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                *seen.lock().unwrap()=packet.clone();
                let reference=packet["fieldTasks"].as_array().unwrap().iter().find(|row|row["field"]=="year").unwrap()["refs"][0].clone();
                return("200 OK".into(),reply(json!({"candidate":null,"genre":null,"year":"2008","discOrder":[],"trackGenres":[],
                    "trackYears":[{"track":0,"year":if valid{"2009"}else{"2008"},"interpretation":"recording-first-release",
                        "ref":if valid{reference}else{Value::Null},"basis":if valid{"Its compatible official recording programme"}else{"Another track's 2008 programme"}}]})));
            }
            ("200 OK".into(),json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string())
        });
        let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
        let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        cache.set_release_detail("recording-program-browse-v1",RECORDING,&json!({"release-count":1,"release-offset":0,
            "releases":[{"id":RELEASE,"date":"2009-06-01","status":"Official"}]})).unwrap();
        cache.set_release_detail("recording-program-release-v1",RELEASE,&json!({"id":RELEASE,"title":"Compatible Programme",
            "status":"Official","date":"2009-06-01","artist-credit":[{"name":"Arlen Lake"}],"media":[{
                "position":1,"format":"CD","track-count":1,"tracks":[{"position":1,"number":"1","title":"Glass Harbour","length":4000,
                    "artist-credit":[{"name":"Arlen Lake"}],"recording":{"id":RECORDING,"title":"Glass Harbour","length":4000,
                        "artist-credit":[{"name":"Arlen Lake"}]}}]}]})).unwrap();
        let mut request=build_lookup_request(&album).unwrap();request.tracks[0].source=Some(RecordingSource::capture(&path).unwrap());
        let result=apply(&album,&request,&field_sources::CatalogEvidence{request:Some(request.clone()),..Default::default()},
            &AutoTagConfig{album_first_fallback:true,remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),
                llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("scripted/album-first".into()),..Default::default()},
            AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},
            &AtomicBool::new(false),None,AutoTagRunResult::default()).await.unwrap();
        drop(stop);server.join().unwrap();
        let packet=captured.lock().unwrap();assert_eq!(packet["fieldTasks"][0]["referenceRequired"],true,"{:?}",result.diagnostics);
        assert_eq!(packet["estimateReferences"][0]["source"]["kind"],"recording-program-year");
        for private in ["inputSource","nativeYearReceipt","releaseDetail",root.to_str().unwrap()] {
            assert!(!packet.to_string().contains(private),"native proof cannot leave the process: {private}");
        }
        let after=read_track_metadata_without_lyrics(&path).unwrap();assert_eq!(after.year,None,"{:?}",result.diagnostics);
        if valid { assert_year_offered(&result,"","2009"); }
        assert_eq!(after.artist,before.artist);assert_eq!(after.artists,before.artists);assert_eq!(after.genre,before.genre);
        assert_eq!(after.album_artist,before.album_artist);assert_eq!(after.track_number,before.track_number);assert_eq!(after.disc_number,before.disc_number);
        assert_eq!(after.comment,before.comment);assert_eq!(after.musicbrainz_track_id,before.musicbrainz_track_id);
        assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),payload);
        assert_eq!(result.field_review.iter().filter(|row|row.field==Field::Year&&row.status=="applied").count(),0);
    }
}


#[tokio::test]
async fn initial_packet_admission_reuses_lossless_catalogues_before_holding_year_tasks() {
    // The full188 run held fourteen years before any model call at the initial
    // size gate. This synthetic caller isolates that gate, not its live packet.
    let root = super::super::tests::temp_root();
    let album = root.join("Arlen Lake/Sessions");
    let before_dir = root.join("before");std::fs::create_dir(&before_dir).unwrap();
    let queue = WriteQueue::default();
    let mut tracks = Vec::new();
    for index in 0..14 {
        let path = make_track(&queue,&album,&format!("Song {index:02}"),"Sessions","Arlen Lake",1,false).await;
        write_track_queued(&queue,path.clone(),serde_json::from_value(json!({"albumArtist":"Arlen Lake",
            "genre":"Soul","trackNumber":index+1,"discNumber":1})).unwrap()).await.unwrap();
        std::fs::copy(&path,before_dir.join(path.file_name().unwrap())).unwrap();
        tracks.push(Track {bound:RecordingSource::capture(&path).unwrap(),data:read_track_metadata_without_lyrics(&path).unwrap()});
    }
    let request = LookupRequest { album_hint:Some("Sessions".into()), folder_artist_hint:Some("Arlen Lake".into()),
        tracks:tracks.iter().map(|track|TrackCandidate { source:Some(track.bound.clone()),
            title:track.data.title.clone(), artist:track.data.artist.clone(), length:Some(track.data.duration),
            ..Default::default() }).collect(), ..Default::default() };
    let groups = vec![Group { path:album.clone(), tracks }];
    let ids = [MB, "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"];
    let candidates = ids.iter().enumerate().map(|(index,id)|AlbumCandidate {
        source:LookupSource::Musicbrainz, musicbrainz_album_id:Some((*id).into()),
        album:Some("Sessions".into()), artist:Some("Arlen Lake".into()),
        year:Some((2003+index).to_string()), ..Default::default()
    }).collect::<Vec<_>>();
    let catalogue = json!({"title":"Sessions","media":(0..2).map(|medium|json!({
        "position":medium+1,"format":if medium==0 {"CD"} else {"DVD"},"track-count":70,
        "tracks":(0..70).map(|index|json!({"position":index+1,"title":format!("Song {index:02}"),
            "artist-credit":[{"name":"Arlen Lake"},{"name":"Retained Guest"}],
            "recording":{"title":format!("Song {index:02}"),"video":medium==1,
                "disambiguation":if medium==1 {"alternate live arrangement"} else {"studio arrangement"}}})).collect::<Vec<_>>()
    })).collect::<Vec<_>>()});
    let captured = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let seen = captured.clone();
    let (base,stop,server) = super::super::collection_tests::review_fixture_server(move |request| {
        if request.starts_with("GET /mb/release/") {
            let mut body = catalogue.clone();
            body["id"] = json!(request.split_whitespace().nth(1).unwrap().split('/').nth(3).unwrap().split('?').next().unwrap());
            return ("200 OK".into(),body.to_string());
        }
        assert!(request.starts_with("POST /v1/chat/completions "));
        let envelope:Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        let body = envelope["messages"][1]["content"].as_str().unwrap();
        assert!(body.len() <= RESEARCH_PACKET_LIMIT,"the unchanged wire bound applies after sharing");
        let mut seen = seen.lock().unwrap();seen.push(serde_json::from_str(body).unwrap());
        ("200 OK".into(),reply(json!({"candidate":null,"genre":null,"year":if seen.len()==2 {json!("2003")} else {Value::Null},"discOrder":[],
            "trackGenres":[],"trackYears":[],"albumCredit":null})))
    });
    let providers = ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
    let cache = CacheState::new_in(root.join("cache")); assert!(cache.initialize(None));
    let config = AutoTagConfig { album_first_fallback:true,remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),
        llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
        llm_model:Some("scripted/album-first".into()),..Default::default() };
    let (answer,diagnostic,_) = research_album(&groups,&request,&candidates.iter().collect::<Vec<_>>(),
        &[],&[],&[],&config,AutoTagServices {providers:&providers,cache:&cache,queue:&queue,alias_file:&root},
        None,&AtomicBool::new(false),&BTreeMap::new()).await;
    let oversized = json!({"stage":"album_first_circulation_context","evidence":{
        "contexts":[{"track":0,"sourceNotes":"x".repeat(RESEARCH_PACKET_LIMIT)}]}});
    let (_,held,_) = research_album(&groups,&request,&candidates.iter().collect::<Vec<_>>(),
        &[],&[],&[oversized],&config,AutoTagServices {providers:&providers,cache:&cache,queue:&queue,alias_file:&root},
        None,&AtomicBool::new(false),&BTreeMap::new()).await;
    assert_eq!(diagnostic["status"],"received","a reversible in-budget encoding must be tried before holding fourteen missing years");
    assert_eq!(held["status"],"context_too_large","unshareable evidence must remain held rather than be removed or sent above the limit");
    let packets = captured.lock().unwrap().clone();assert_eq!(packets.len(),1);
    let mut restored = packets[0].clone();
    let rows = restored["candidates"].as_array().unwrap().clone();
    for candidate in restored["candidates"].as_array_mut().unwrap() {
        if let Some(owner) = candidate["catalogRows"]["sameCompleteCatalogueAsCandidate"].as_u64() {
            candidate["catalogRows"] = rows.iter().find(|row|row["index"]==owner).unwrap()["catalogRows"].clone();
        }
    }
    restored.as_object_mut().unwrap().remove("catalogRowsSharing");
    assert!(restored.to_string().len()>RESEARCH_PACKET_LIMIT,"exercise initial NoFit, not an already successful request");
    assert_eq!(restored["fieldTasks"].as_array().unwrap().len(),14);
    for (index,candidate) in restored["candidates"].as_array().unwrap().iter().enumerate() {
        assert_eq!(candidate["releaseId"],ids[index]);
        assert_eq!(candidate["year"],(2003+index).to_string());
        for medium in candidate["catalogRows"]["media"].as_array().unwrap() {
            assert_eq!(medium["tracks"].as_array().unwrap().len(),70);
            assert_eq!(medium["tracks"][69]["credits"],json!(["Arlen Lake","Retained Guest"]));
        }
    }
    assert!(answer.year.is_none() && answer.track_years.is_empty(),"admission must not invent a year when the controlled model holds");
    for track in &groups[0].tracks {
        assert_eq!(std::fs::read(&track.bound.path).unwrap(),std::fs::read(before_dir.join(track.bound.path.file_name().unwrap())).unwrap());
    }
    let evidence = field_sources::CatalogEvidence {request:Some(request.clone()),candidates,..Default::default()};
    let result = apply(&album,&request,&evidence,&config,
        AutoTagServices {providers:&providers,cache:&cache,queue:&queue,alias_file:&root},
        &AtomicBool::new(false),None,AutoTagRunResult::default()).await.unwrap();
    drop(stop);server.join().unwrap();
    assert_eq!(captured.lock().unwrap().len(),2);
    assert_eq!(result.field_review.iter().filter(|row|row.field==Field::Year && row.status=="applied"
        && serde_json::to_value(row).unwrap()["origin"]=="modelEstimate").count(),0,"admission preserves evidence but cannot authorize an unsupported model year");
    for track in &groups[0].tracks {
        let after = read_track_metadata_without_lyrics(&track.bound.path).unwrap();
        assert_eq!(after.year,None,"lossless admission does not turn an unbound date proposal into evidence");
        assert_eq!(after.artist,track.data.artist);assert_eq!(after.genre,track.data.genre);
        assert_eq!(after.comment,track.data.comment);assert_eq!(after.track_number,track.data.track_number);
        assert_eq!(crate::commands::mutations::track_payload_digest(&track.bound.path).unwrap(),
            crate::commands::mutations::track_payload_digest(&before_dir.join(track.bound.path.file_name().unwrap())).unwrap());
    }
    println!("initial admission native write fixture: {}",root.display());
}

#[tokio::test]
async fn ordinary_year_late_packet_projection_preserves_evidence_and_the_hard_limit() {
    // Synthetic caller counterexample: early catalogue bytes fit, but binding
    // ordinary year refs later must reuse the existing lossless projection.
    // This is not a reconstruction of an unretained live model packet.
    let root = super::super::tests::temp_root();
    let queue = WriteQueue::default();
    let tracks = (0..14).map(|index| {
        let path = root.join(format!("{index:02}.bin"));
        std::fs::write(&path, format!("immutable synthetic source {index}")).unwrap();
        let mut data = crate::commands::tracks::unreadable_track_data(&path, 0, format!("Song {index:02}"));
        data.title = Some(format!("Song {index:02}"));
        data.artist = Some("Arlen Lake".into());
        data.album = Some("Sessions".into());
        data.album_artist = Some("Arlen Lake".into());
        data.genre = Some("Soul".into());
        data.duration = 200.0;
        data.track_number = Some(index + 1);
        data.disc_number = Some(1);
        Track { bound: RecordingSource::capture(&path).unwrap(), data }
    }).collect::<Vec<_>>();
    let request = LookupRequest {
        album_hint: Some("Sessions".into()), folder_artist_hint: Some("Arlen Lake".into()),
        tracks: tracks.iter().map(|track| TrackCandidate {
            source: Some(track.bound.clone()), title: track.data.title.clone(),
            artist: track.data.artist.clone(), length: Some(200.0), ..Default::default()
        }).collect(), ..Default::default()
    };
    let groups = vec![Group { path: root.clone(), tracks }];
    let candidate = AlbumCandidate { source: LookupSource::Musicbrainz,
        musicbrainz_album_id: Some(MB.into()), album: Some("Sessions".into()),
        artist: Some("Arlen Lake".into()), ..Default::default() };
    let catalogue = json!({"id":MB,"title":"Sessions","media":(0..2).map(|medium|json!({
        "position":medium+1,"format":if medium==0 {"CD"} else {"DVD"},"track-count":70,
        "tracks":(0..70).map(|index|json!({"position":index+1,"title":format!("Song {index:02}"),
            "artist-credit":[{"name":"Arlen Lake"},{"name":"Retained Guest"}],
            "recording":{"title":format!("Song {index:02}"),"video":medium==1,
                "disambiguation":if medium==1 {"alternate live arrangement"} else {"studio arrangement"}}})).collect::<Vec<_>>()
    })).collect::<Vec<_>>()});
    let captured = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let seen = captured.clone();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        if request.starts_with("GET /mb/release/") {
            return ("200 OK".into(), catalogue.to_string());
        }
        assert!(request.starts_with("POST /v1/chat/completions "), "unexpected fixture request");
        let envelope: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(envelope["response_format"]["json_schema"]["name"], "AlbumFirstFallback");
        let packet: Value = serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
        let answer = json!({"candidate":null,"genre":null,"year":null,"discOrder":[],"trackGenres":[],
            "trackYears":packet["fieldTasks"].as_array().unwrap().iter().filter(|task|task["field"]=="year")
                .map(|task|json!({"track":task["track"],"year":null,"interpretation":null,"basis":null,"ref":null})).collect::<Vec<_>>(),
            "albumCredit":null});
        seen.lock().unwrap().push(packet);
        ("200 OK".into(), reply(answer))
    });
    let providers = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"));
    let cache = CacheState::new_in(root.join("cache")); assert!(cache.initialize(None));
    let config = AutoTagConfig { remote_lookup_enabled: Some(true), llm_api_key: Some("test-only".into()),
        llm_base_url: Some(format!("{base}/v1")), llm_provider: Some("openai".into()),
        llm_model: Some("scripted/album-first".into()), ..Default::default() };
    let circulation = |padding: usize| json!({"stage":"album_first_circulation_context","evidence":{
        "contexts":[{"track":0,"date":"2009-01-01","sourceNotes":"x".repeat(padding)}]}});
    let services = || AutoTagServices { providers:&providers, cache:&cache, queue:&queue, alias_file:&root };
    let (_, diagnostic, _) = research_album(&groups, &request, &[&candidate], &[], &[], &[circulation(0)],
        &config, services(), None, &AtomicBool::new(false), &BTreeMap::new()).await;
    assert_eq!(diagnostic["status"], "received");
    let small = captured.lock().unwrap()[0].clone();
    assert!(small.to_string().len() < RESEARCH_PACKET_LIMIT);
    let padding = RESEARCH_PACKET_LIMIT - 50 - small.to_string().len();
    let (_, diagnostic, _) = research_album(&groups, &request, &[&candidate], &[], &[], &[circulation(padding)],
        &config, services(), None, &AtomicBool::new(false), &BTreeMap::new()).await;
    assert_eq!(diagnostic["status"], "received");
    let initial = captured.lock().unwrap()[1].clone();
    assert_eq!(initial.to_string().len(), RESEARCH_PACKET_LIMIT - 50,
        "the real caller must initially admit all optional catalogue fields byte-for-byte");
    assert!(initial["candidates"][0]["catalogRows"]["media"][0]["tracks"][0].get("duration").is_some());
    assert!(diagnostic.get("latePacketSizing").is_none(), "a small packet needs no projection diagnostic");

    for target in [None, Some(RESEARCH_PACKET_LIMIT), Some(RESEARCH_PACKET_LIMIT + 1), Some(RESEARCH_PACKET_LIMIT + 841)] {
        let bind = |note: usize| {
            (0..22).map(|index| {
                let track = index % 14;
                let mut row = json!({"track":track,"sourceRowId":format!("row-{index}"),"date":"2009-01-17"});
                assert!(bind_year_context(&mut row, &groups[0].tracks[track].bound, "2009",
                    if index < 14 {OrdinaryYearKind::RecordingProgram} else {OrdinaryYearKind::DistributorCohort},
                    json!({"provider":"fixture","sourceRowId":format!("row-{index}"),"date":"2009-01-17",
                        "notes":if index==0 {"y".repeat(note)} else {String::new()}}),
                    json!({"native":"validated synthetic producer fixture"}), &cache));
                row
            }).collect::<Vec<_>>()
        };
        let expand = |rows: Vec<Value>| {
            let diagnostic = json!({"stage":"album_first_source_context","program":{"localBindings":rows}});
            let mut scope = estimate_scope::Scope::default();
            scope.add_ordinary_year_contexts(&groups, &request, std::slice::from_ref(&diagnostic), &cache);
            let mut packet = initial.clone();
            scope.mark_tasks(packet["fieldTasks"].as_array_mut().unwrap());
            packet["estimateReferences"] = json!(scope.public());
            (diagnostic, packet)
        };
        let (_, mut minimum) = expand(bind(0));
        let (_, minimum_bytes, _) = encode_research_packet(&mut minimum, 0);
        let extra = target.map(|limit| limit - minimum_bytes).unwrap_or_default();
        let (ordinary, original) = expand(bind(extra));
        let mut expected = original.clone();
        let (before, projected, body) = encode_research_packet(&mut expected, RESEARCH_PACKET_LIMIT);
        assert!(before > RESEARCH_PACKET_LIMIT && before > projected);
        if let Some(target) = target { assert_eq!(projected, target); }
        let sent_body = body.clone().or_else(|| share_metadata_text(&expected, RESEARCH_PACKET_LIMIT).3);
        let prior_calls = captured.lock().unwrap().len();
        let (answer, diagnostic, _) = research_album(&groups, &request, &[&candidate], &[], &[],
            &[circulation(padding), ordinary], &config, services(), None,
            &AtomicBool::new(false), &BTreeMap::new()).await;
        let calls = captured.lock().unwrap();
        println!("late caller target={target:?} original={before} projected={projected} calls={} diagnostic={diagnostic}", calls.len()-prior_calls);
        let label = target.map(|size|size.to_string()).unwrap_or_else(||"fit".into());
        std::fs::write(root.join(format!("{label}-original.json")), original.to_string()).unwrap();
        std::fs::write(root.join(format!("{label}-projected.json")), expected.to_string()).unwrap();
        std::fs::write(root.join(format!("{label}-diagnostic.json")), diagnostic.to_string()).unwrap();
        if sent_body.is_some() {
            assert_eq!(diagnostic["status"], "received", "late ordinary refs must receive lossless bounded evidence");
            assert_eq!(calls.len()-prior_calls, 1);
            let actual = calls.last().unwrap();
            let restored = if actual.get("metadataText").is_some() {
                restore_metadata_text(&actual.to_string())
            } else { actual.clone() };
            assert_eq!(restored, expected,
                "all evidence, task IDs, credits, media and conflicting rows must survive");
            if body.is_some() { assert_eq!(actual, &expected, "old successful wire stays byte-identical"); }
            assert_eq!(answer.scoped_estimates.len(), 14);
            assert!(answer.scoped_estimates.values().all(|decision| decision.value.is_none()),
                "admission of source evidence cannot create a year when the controlled model explicitly holds it");
        } else {
            assert_eq!(diagnostic["status"], "context_too_large");
            assert_eq!(calls.len()-prior_calls, 0, "a packet that still exceeds the fixed budget must never reach the model");
        }
        assert_eq!(diagnostic["latePacketSizing"], json!({"stage":"ordinary_year_context",
            "originalUserBytes":before,"compactedUserBytes":projected,"sentUserBytes":sent_body.as_ref().map(String::len),
            "limit":RESEARCH_PACKET_LIMIT,"projection":"omit_null_catalog_occurrence_fields"}));
        assert_eq!(expected["estimateReferences"].as_array().unwrap().len(), 22);
        for (index, task) in expected["fieldTasks"].as_array().unwrap().iter().enumerate() {
            assert_eq!(task["track"], index);
            for id in task["refs"].as_array().unwrap() {
                assert_eq!(expected["estimateReferences"][id.as_u64().unwrap() as usize]["track"], index);
            }
        }
        for (index, track) in groups[0].tracks.iter().enumerate() {
            assert_eq!(std::fs::read(&track.bound.path).unwrap(), format!("immutable synthetic source {index}").as_bytes(),
                "packet admission never writes the source files");
        }
    }
    println!("late caller public packet artifacts: {}", root.display());
    drop(stop); server.join().unwrap();
}


#[test]
fn late_complete_catalogue_sharing_recovers_the_public_packet_without_evidence_loss() {
    let mut packet: Value = serde_json::from_str(include_str!(
        "../../../test/fixtures/tauri/album-context/late-complete-catalogues.json")).unwrap();
    let (_, canonical_bytes, old_wire) = encode_research_packet(&mut packet, RESEARCH_PACKET_LIMIT);
    assert_eq!(canonical_bytes, 59_184);
    assert!(old_wire.is_none(), "the recorded business failure is final NoFit");
    let canonical = packet.clone();
    let (aliases, bytes, text) = share_complete_catalogues(&packet, RESEARCH_PACKET_LIMIT);
    let text = text.expect("equal complete catalogues must recover final NoFit without discarding evidence");
    assert_eq!(aliases, 1);
    assert!(bytes <= RESEARCH_PACKET_LIMIT);
    let mut expanded: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(expanded["candidates"][3]["catalogRows"], json!({"sameCompleteCatalogueAsCandidate":33}));
    // Independent expansion oracle: read the marker and locate its direct owner by opaque ID.
    let rows = expanded["candidates"].as_array().unwrap().clone();
    for row in expanded["candidates"].as_array_mut().unwrap() {
        if let Some(owner) = row["catalogRows"]["sameCompleteCatalogueAsCandidate"].as_u64() {
            row["catalogRows"] = rows.iter().find(|r|r["index"]==owner).unwrap()["catalogRows"].clone();
        }
    }
    expanded.as_object_mut().unwrap().remove("catalogRowsSharing");
    assert_eq!(expanded, canonical);
    assert_eq!(packet, canonical, "native consumers retain expanded catalogues");
    assert_eq!(packet["candidates"].as_array().unwrap().iter().map(|r|r["index"].clone()).collect::<Vec<_>>(), vec![json!(3),json!(5),json!(33),json!(40)]);
    assert_eq!(packet["estimateReferences"].as_array().unwrap().len(), 22);
    assert_eq!(packet["fieldTasks"].as_array().unwrap().len(), 14);
    println!("B canonical={canonical_bytes} wire={bytes} aliases={aliases}");
}

fn sharing_fixture() -> Value {
    let catalogue = json!({"complete":true,"genres":["Soul"],"styles":["Contemporary R&B"],"tracklist":[
        {"title":"Écho (Long Mix)","position":"1-1","duration":"4:10","type":"track",
            "credits":["Lead","Guest"],"recordingCredits":[],"version":"Long Mix","medium":"CD",
            "extra":{"known":null},"notes":"catalogue evidence ".repeat(100)},
        {"title":"Return","position":"1-2","duration":"3:55","credits":["Lead"]}]});
    let candidate = |index, release, year| json!({"index":index,"provider":"discogs","releaseId":release,
        "year":year,"artist":format!("credit {index}"),"localMapping":[{"track":index,"position":1}],"catalogRows":catalogue});
    json!({"candidates":[candidate(40,"a","2001"),candidate(3,"b","2002"),candidate(5,"c","2003")],
        "estimateReferences":[{"ref":40,"track":0,"field":"year","values":["2001"]}],"fieldTasks":[]})
}

#[test]
fn late_complete_catalogue_sharing_keeps_first_direct_owner_and_receiver_identity() {
    let packet = sharing_fixture();
    let (aliases, bytes, wire) = share_complete_catalogues(&packet, RESEARCH_PACKET_LIMIT);
    assert_eq!(aliases, 2);
    let wire: Value = serde_json::from_str(&wire.unwrap()).unwrap();
    assert_eq!(wire.to_string().len(), bytes);
    assert_eq!(wire["catalogRowsSharing"], CATALOGUE_SHARING_LEGEND);
    assert_eq!(wire["candidates"][0],packet["candidates"][0]);
    for position in [1,2] {
        let mut expected = packet["candidates"][position].clone();
        expected["catalogRows"] = json!({"sameCompleteCatalogueAsCandidate":40});
        assert_eq!(wire["candidates"][position],expected,
            "distinct release, credit, year and local mapping must survive; aliases never chain");
    }
    assert_eq!(wire["estimateReferences"],packet["estimateReferences"],"candidate IDs are not reference IDs");
}

#[test]
fn late_complete_catalogue_sharing_requires_full_equality_without_normalizing_evidence() {
    let source = sharing_fixture();
    for pointer in ["/tracklist/0/title","/tracklist/0/position","/tracklist/0/duration",
        "/tracklist/0/type","/tracklist/0/credits","/tracklist/0/recordingCredits",
        "/tracklist/0/version","/tracklist/0/medium","/tracklist/0/extra","/genres","/styles"] {
        let mut packet = source.clone(); packet["candidates"].as_array_mut().unwrap().truncate(2);
        *packet["candidates"][1]["catalogRows"].pointer_mut(pointer).unwrap() = json!("changed");
        assert_eq!(share_complete_catalogues(&packet, usize::MAX).0, 0, "{pointer} is evidence");
    }
    for modification in [0,1,2] {
        let mut packet = source.clone(); packet["candidates"].as_array_mut().unwrap().truncate(2);
        let catalogue = &mut packet["candidates"][1]["catalogRows"];
        match modification {
            0 => { catalogue["tracklist"].as_array_mut().unwrap().reverse(); }
            1 => { catalogue["tracklist"][0]["extra"].as_object_mut().unwrap().remove("known"); }
            _ => { catalogue["unknown"] = json!(null); }
        }
        assert_eq!(share_complete_catalogues(&packet, usize::MAX).0,0,"order, null/absence and extra fields are significant");
    }
    let mb = json!({"complete":true,"media":[{"medium":1,"format":"CD","title":"Audio","tracks":[{"position":1,"title":"Song"}]}]});
    let mut packet=source.clone(); packet["candidates"].as_array_mut().unwrap().truncate(2);
    for row in packet["candidates"].as_array_mut().unwrap() {row["provider"]=json!("musicbrainz");row["catalogRows"]=mb.clone();}
    assert_eq!(share_complete_catalogues(&packet,usize::MAX).0,1);
    packet["candidates"][1]["catalogRows"]["media"][0]["medium"]=json!(2);
    assert_eq!(share_complete_catalogues(&packet,usize::MAX).0,0);
}

#[test]
fn late_complete_catalogue_sharing_rejects_invalid_owners_and_preserves_old_successes() {
    for modification in 0..9 {
        let mut packet=sharing_fixture();packet["candidates"].as_array_mut().unwrap().truncate(2);
        match modification {
            0 => packet["candidates"][1]["provider"]=json!("musicbrainz"),
            1 => packet["candidates"][0]["catalogRows"]["complete"]=json!(false),
            2 => packet["candidates"][0]["catalogRows"]=Value::Null,
            3 => packet["candidates"][1]["index"]=json!(40),
            4 => packet["candidates"][1]["index"]=json!(-1),
            5 => packet["candidates"][1]["index"]=json!(true),
            6 => packet["candidates"][1]["catalogRows"]=json!({"sameCompleteCatalogueAsCandidate":40,"complete":true}),
            7 => packet["catalogRowsSharing"]=json!(CATALOGUE_SHARING_LEGEND),
            _ => {for row in packet["candidates"].as_array_mut().unwrap() {row["provider"]=json!("unknown");}}
        }
        let before=packet.clone();let (aliases,_,wire)=share_complete_catalogues(&packet,usize::MAX);
        assert_eq!(aliases,0,"invalid input {modification}");assert!(wire.is_none());assert_eq!(packet,before);
    }
    let mut packet=sharing_fixture();let original=packet.to_string();
    assert_eq!(encode_research_packet(&mut packet,original.len()).2,Some(original),"old successful encodings stay byte-identical, even when sharing could save bytes");
    let tiny=json!({"candidates":[{"index":9,"provider":"discogs","catalogRows":{"complete":true,"tracklist":[]}},
        {"index":1,"provider":"discogs","catalogRows":{"complete":true,"tracklist":[]}}]});
    let (aliases,bytes,wire)=share_complete_catalogues(&tiny,usize::MAX);
    assert_eq!(aliases,1);assert!(bytes>tiny.to_string().len());assert!(wire.is_none(),"legend must not turn tiny duplicates into a larger admitted packet");
}

#[test]
fn late_complete_catalogue_sharing_counts_legend_and_utf8_at_the_wire_boundary() {
    let mut packet=sharing_fixture();packet["padding"]=json!("é");
    let (_,minimum,_) = share_complete_catalogues(&packet,usize::MAX);
    packet["padding"]=json!(format!("é{}","x".repeat(RESEARCH_PACKET_LIMIT-minimum)));
    let (_,bytes,wire)=share_complete_catalogues(&packet,RESEARCH_PACKET_LIMIT);
    assert_eq!(bytes,54_000);assert!(wire.is_some());
    if let Some(s) = packet["padding"].as_str().map(str::to_owned) { packet["padding"]=json!(s+"x"); }
    let (_,bytes,wire)=share_complete_catalogues(&packet,RESEARCH_PACKET_LIMIT);
    assert_eq!(bytes,54_001);assert!(wire.is_none(),"over-limit wire must remain NoFit");
}


#[test]
fn metadata_text_captured_late_nofit_keeps_all_evidence() {
    let mut packet: Value = serde_json::from_str(include_str!(
        "../../../test/fixtures/tauri/album-context/late-diagnostic-text.json")).unwrap();
    let canonical = packet.clone();
    let (_, bytes, old_plain) = encode_research_packet(&mut packet, RESEARCH_PACKET_LIMIT);
    assert_eq!(bytes, 56_669);
    assert!(old_plain.is_none());
    let (aliases, _, old_shared) = share_complete_catalogues(&packet, RESEARCH_PACKET_LIMIT);
    assert_eq!(aliases, 0);
    assert!(old_shared.is_none());
    let (entries, leaves, wire_bytes, shared) = share_metadata_text(&packet, RESEARCH_PACKET_LIMIT);
    assert_eq!((entries, leaves, wire_bytes), (7, 119, 52_553));
    let wire = shared.expect("the actual late NoFit must be admitted losslessly within 54000 bytes");
    let restored = restore_metadata_text(&wire);
    assert_eq!(restored.to_string(), canonical.to_string());
    assert_eq!(restored["estimateReferences"].as_array().unwrap().len(), 27);
    use crate::infra::hash::Sha256;
    assert_eq!(format!("{:x}", Sha256::digest(wire.as_bytes())),
        "baec70b53793d9aaa1bd283ad19afb717030a121ddfdd737a0d219b5c98274c1");
    assert!(wire.len() <= RESEARCH_PACKET_LIMIT);
    assert_eq!(packet, canonical);
}

// Test-only expansion oracle visits the six public collection shapes explicitly.
fn restore_metadata_text(text: &str) -> Value {
    let mut wire: Value = serde_json::from_str(text).unwrap();
    assert_eq!(wire["metadataTextEncoding"], METADATA_TEXT_LEGEND);
    let table = wire.as_object_mut().unwrap().remove("metadataText").unwrap();
    wire.as_object_mut().unwrap().remove("metadataTextEncoding");
    let expand = |row: &mut Value, key: &str| {
        if let Some(token) = row[key].as_str().filter(|token| table.get(*token).is_some()) {
            row[key] = table[token].clone();
        }
    };
    for candidate in wire["candidates"].as_array_mut().into_iter().flatten() {
        for mapping in candidate["localMapping"].as_array_mut().into_iter().flatten() { expand(mapping, "reason"); }
    }
    for reference in wire["estimateReferences"].as_array_mut().into_iter().flatten() {
        expand(&mut reference["source"], "kind"); expand(&mut reference["source"], "proof");
    }
    for context in wire["recordingProgramContexts"].as_array_mut().into_iter().flatten() {
        expand(context, "scope");
        for track in context["tracks"].as_array_mut().into_iter().flatten() { expand(track, "scope"); }
    }
    for context in wire["licensedRecordingContexts"].as_array_mut().into_iter().flatten() { expand(context, "scope"); }
    wire
}

fn metadata_text_fixture() -> Value {
    let text = "literal diagnostic \"quote\", newline\n and decomposed e\u{301} 日本語 ".repeat(5);
    json!({"candidates":[{"index":33,"localMapping":(0..5).map(|track|
        json!({"track":track,"reason":text})).collect::<Vec<_>>(),
        "catalogRows":{"title":"@m0","proof":text,"tracks":[{"scope":text}]}}],
        "estimateReferences":[{"ref":40,"source":{"kind":text,"proof":text}}],
        "recordingProgramContexts":[{"scope":text,"tracks":[{"scope":text}]}],
        "licensedRecordingContexts":[{"scope":text}],"year":"2001","genre":"Soul"})
}

#[test]
fn metadata_text_exact_paths_preserve_unicode_sources_and_literal_titles() {
    let packet = metadata_text_fixture(); let canonical = packet.to_string();
    let (entries, leaves, bytes, shared) = share_metadata_text(&packet, usize::MAX);
    let shared = shared.unwrap(); let wire: Value = serde_json::from_str(&shared).unwrap();
    assert_eq!((entries, leaves), (1, 10)); assert_eq!(bytes, shared.len());
    assert_eq!(wire["candidates"][0]["catalogRows"], packet["candidates"][0]["catalogRows"],
        "source documents and marker-like titles never enter the diagnostic table");
    assert_eq!(restore_metadata_text(&shared).to_string(), canonical);
    assert_eq!(packet.to_string(), canonical, "canonical validation input remains untouched");
    let malformed_shape = json!({"candidates":{"*":{"localMapping":{"*":{"reason":"long diagnostic ".repeat(30)}}}}});
    assert!(share_metadata_text(&malformed_shape, usize::MAX).3.is_none(), "object keys are not array occurrences");
}

#[test]
fn metadata_text_rejects_reserved_keys_literal_collisions_and_malformed_tables() {
    for value in [Value::Null, json!([]), json!("text"), json!({"@m0":"entry"}),
        json!({"@m1":"sparse"}), json!({"@m0":{"nested":"entry"}})] {
        for placement in ["metadataText", "metadataTextEncoding"] {
            for nested in [false, true] {
                let mut packet = metadata_text_fixture();
                if nested {packet["sourceDocument"] = json!({placement:value});}
                else {packet[placement] = value.clone();}
                let before=packet.clone(); assert!(share_metadata_text(&packet,usize::MAX).3.is_none()); assert_eq!(packet,before);
            }
        }
    }
    for literal in ["@m0", "@m00", "@m9999999999999999999999999999999999"] {
        let mut packet=metadata_text_fixture();packet["candidates"][0]["localMapping"][0]["reason"]=json!(literal);
        assert!(share_metadata_text(&packet,usize::MAX).3.is_none());
    }
    let mut packet=metadata_text_fixture();packet["candidates"][0]["localMapping"][0]["reason"]=json!("@m١");
    assert!(share_metadata_text(&packet,usize::MAX).3.is_some(),"ASCII markers do not reinterpret Unicode digits");
}

#[test]
fn metadata_text_checks_entry_count_bytes_depth_nodes_and_canonical_growth() {
    let make = |count: usize, bytes: usize| json!({"estimateReferences":(0..count).map(|index| {
        let text=format!("{index:02}{}","é".repeat((bytes-2)/2));
        json!({"source":{"kind":text,"proof":text}})
    }).collect::<Vec<_>>()});
    let exact=make(1,4096);assert!(share_metadata_text(&exact,usize::MAX).3.is_some());
    assert!(share_metadata_text(&make(1,4098),usize::MAX).3.is_none());
    assert_eq!(share_metadata_text(&make(64,100),usize::MAX).0,64);
    assert!(share_metadata_text(&make(65,100),usize::MAX).3.is_none());
    let mut packet=metadata_text_fixture();let base=packet.to_string().len();
    packet["padding"]=json!("x".repeat(METADATA_TEXT_MAX_CANONICAL_BYTES-base-13));
    assert_eq!(packet.to_string().len(),METADATA_TEXT_MAX_CANONICAL_BYTES);assert!(share_metadata_text(&packet,usize::MAX).3.is_some());
    packet["padding"]=json!(format!("{}x",packet["padding"].as_str().unwrap()));assert!(share_metadata_text(&packet,usize::MAX).3.is_none());
    for depth in [63,64] {
        let mut nesting=Value::Null;for _ in 0..depth {nesting=json!([nesting]);}
        let mut packet=metadata_text_fixture();packet["nested"]=nesting;
        assert_eq!(share_metadata_text(&packet,usize::MAX).3.is_some(),depth==63,"root depth is zero");
    }
    let mut packet=metadata_text_fixture();packet["nodes"]=json!(vec![Value::Null;100_000]);
    assert!(packet.to_string().len()>METADATA_TEXT_MAX_CANONICAL_BYTES || share_metadata_text(&packet,usize::MAX).3.is_none());
    let exactly = json!(vec![json!(0);METADATA_TEXT_MAX_NODES-1]);
    let mut nodes=0;assert!(collect_metadata_text(&exactly,&mut Vec::new(),&mut nodes,&mut BTreeMap::new()).is_some());
    assert_eq!(nodes,METADATA_TEXT_MAX_NODES);
    let over = json!(vec![json!(0);METADATA_TEXT_MAX_NODES]);
    assert!(collect_metadata_text(&over,&mut Vec::new(),&mut 0,&mut BTreeMap::new()).is_none());
    // The wire encoder independently enforces its smaller canonical-byte bound.
    let mut packet=metadata_text_fixture();packet["nodes"]=json!(vec![json!(0);60_000]);
    assert!(packet.to_string().len()<METADATA_TEXT_MAX_CANONICAL_BYTES);assert!(share_metadata_text(&packet,usize::MAX).3.is_some());
}

#[test]
fn metadata_text_accounts_for_legend_profit_and_exact_utf8_wire_limits() {
    for packet in [json!({"candidates":[]}),json!({"estimateReferences":[{"source":{"kind":"a diagnostic".repeat(2)}}]}),
        json!({"estimateReferences":[{"source":{"kind":"0123456789abcdef","proof":"0123456789abcdef"}}]})] {
        assert!(share_metadata_text(&packet,usize::MAX).3.is_none(),"no profitable complete representation means no wire");
    }
    let mut packet=metadata_text_fixture();packet["padding"]=json!("é");
    let minimum=share_metadata_text(&packet,usize::MAX).2;
    packet["padding"]=json!(format!("é{}","x".repeat(RESEARCH_PACKET_LIMIT-minimum)));
    assert_eq!(share_metadata_text(&packet,RESEARCH_PACKET_LIMIT).2,54_000);
    assert!(share_metadata_text(&packet,RESEARCH_PACKET_LIMIT).3.is_some());
    packet["padding"]=json!(format!("{}x",packet["padding"].as_str().unwrap()));
    assert_eq!(share_metadata_text(&packet,RESEARCH_PACKET_LIMIT).2,54_001);
    assert!(share_metadata_text(&packet,RESEARCH_PACKET_LIMIT).3.is_none());
}


#[cfg(unix)]
#[tokio::test]
async fn rooted_folder_fallback_keeps_xo_track_credits_and_compilations_distinct() {
    for album_first_fallback in [false, true] {
        let root = super::super::tests::temp_root();
        let library = root.join("Library");
        let queue = WriteQueue::default();
        let album = library.join("Beyoncé/keep/XO");
        let track = make_track(&queue, &album, "XO (Cella Remix)", "XO", "Beyoncé, Cella", 1, false).await;
        let compilation = library.join("Compilations/TV OST");
        let soundtrack = make_track(&queue, &compilation, "Track", "TV OST", "Cast", 1, false).await;
        let unscoped_album = library.join("Loose Album");
        let unscoped = make_track(&queue, &unscoped_album, "Track", "Loose Album", "Solo", 1, false).await;
        for (path, performer, artists) in [
            (&track, "Beyoncé, Cella", vec!["Beyoncé", "Cella"]),
            (&soundtrack, "Cast", vec!["Cast"]),
            (&unscoped, "Solo", vec!["Solo"]),
        ] {
            let patch = json!({"artist":performer,"artists":artists,
                "trackNumber":1,"discNumber":1,"genre":"Pop","year":"2009"});
            write_track_queued(&queue, path.clone(), serde_json::from_value(patch).unwrap()).await.unwrap();
        }
        crate::state::library_authority::nominate(&library, uuid::Uuid::new_v4()).unwrap();
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let (providers, _outage) = unavailable_providers();
        let config = AutoTagConfig { album_first_fallback, remote_lookup_enabled: Some(false),
            ..Default::default() };
        for (folder, path, expected, artists) in [
            (&album, &track, Some("Beyoncé"), vec!["Beyoncé", "Cella"]),
            (&compilation, &soundtrack, Some("Various Artists"), vec!["Cast"]),
            (&unscoped_album, &unscoped, None, vec!["Solo"]),
        ] {
            let audio = crate::commands::mutations::track_payload_digest(path).unwrap();
            resolve_and_apply_album(folder, &config,
                AutoTagServices { providers: &providers, cache: &cache, queue: &queue,
                    alias_file: &root.join("aliases.json") },
                &AtomicBool::new(false), |_,_|{}, |_,_,_|{}).await.unwrap();
            let tags = read_track_metadata_without_lyrics(path).unwrap();
            assert_eq!(tags.album_artist.as_deref(), expected, "{folder:?}, album first {album_first_fallback}");
            assert_eq!(tags.artists, artists);
            assert_eq!(crate::commands::mutations::track_payload_digest(path).unwrap(), audio);
        }
    }
}

#[tokio::test]
async fn ordinary_model_keeps_unsupported_xo_year_and_low_genre_visible_without_writes() {
    let root = super::super::tests::temp_root();
    let album = root.join("Beyoncé/XO");
    let queue = WriteQueue::default();
    let path = make_track(&queue, &album, "XO (Cella Remix)", "XO", "Beyoncé, Cella", 1, false).await;
    write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
        "artists":["Beyoncé","Cella"], "albumArtist":"Beyoncé", "discNumber":1, "trackNumber":1
    })).unwrap()).await.unwrap();
    let before = std::fs::read(&path).unwrap();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |request| {
        if request.starts_with("POST /v1/chat/completions ") {
            let wire: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            if wire["response_format"]["json_schema"]["name"] == "TagCorrectionResponse" {
                // The unmatched-album proposal comes first; this model has nothing usable for it.
                return ("200 OK".into(), json!({"choices":[{"message":{"content":"not json"},"finish_reason":"stop"}]}).to_string());
            }
            assert_eq!(wire["model"], "fixture/metadata");
            assert!(wire.get("tools").is_none() && wire.get("plugins").is_none());
            assert_eq!(wire["response_format"]["json_schema"]["name"], "FieldResearchResponse");
            let context: Value = serde_json::from_str(wire["messages"][1]["content"].as_str().unwrap()).unwrap();
            assert_eq!(context["googleOverview"]["status"], "unavailable");
            assert_eq!(context["files"][0]["credits"], json!(["Beyoncé","Cella"]));
            assert_eq!(context["files"][0]["albumArtist"], "Beyoncé");
            assert_eq!(context["suggestionTasks"], json!([{"track":0,"field":"year"},{"track":0,"field":"genre"}]));
            assert!(context.get("full_path").is_none());
            let answer = json!({"action":"finish","file":null,"provider":null,"query":null,"releases":[],"fields":[],"suggestions":[
                {"track":0,"field":"year","value":"2014","confidence":0.35,"explanation":"Approximate era only."},
                {"track":0,"field":"genre","value":"Electronic","confidence":0.60,"explanation":"Broad remix estimate."}
            ]});
            return ("200 OK".into(), json!({"choices":[{"message":{"content":answer.to_string()},"finish_reason":"stop"}]}).to_string());
        }
        ("200 OK".into(), json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string())
    });
    let providers = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"));
    let cache = CacheState::new_in(root.join("cache"));
    assert!(cache.initialize(None));
    let config = AutoTagConfig {
        remote_lookup_enabled: Some(true), discogs_enabled: Some(false), acoustid_enabled: Some(false),
        llm_api_key: Some("test-only".into()), llm_model: Some("fixture/metadata:online".into()),
        llm_base_url: Some(format!("{base}/v1")), llm_provider: Some("openai".into()), ..Default::default()
    };
    let result = resolve_and_apply_album(&album, &config,
        AutoTagServices { providers: &providers, cache: &cache, queue: &queue,
            alias_file: &root.join("aliases.json") },
        &AtomicBool::new(false), |_,_|{}, |_,_,_|{}).await.unwrap();
    drop(stop);
    let requests = server.join().unwrap();
    // The unreadable album proposal is separate from the one field research call.
    let chat = |name: &str| requests.iter().filter(|r| r.starts_with("POST /v1/chat/completions ") && r.contains(name)).count();
    assert_eq!(chat("FieldResearchResponse"), 1);
    assert!(chat("TagCorrectionResponse") >= 1);
    assert_eq!(result.outcome, AutoTagOutcome::NeedsReview);
    assert_eq!(result.reason_code.as_deref(), Some("ai_malformed"));
    assert_eq!(result.ai_status.as_deref(), Some("ai_malformed"));
    // "Beyoncé" already names the lead act, so the shared credit writes nothing.
    assert_eq!(result.written, 0);
    for (field, value) in [(Field::Year, "2014"), (Field::Genre, "Electronic")] {
        let row = result.field_review.iter().find(|row| row.field == field).unwrap();
        assert_eq!(row.status, "held");
        assert_eq!(json!(row)["suggestion"]["value"], value, "{:?}", result.diagnostics);
        assert_eq!(json!(row)["suggestion"]["lowConfidence"], true);
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[cfg(unix)]
#[tokio::test]
async fn postverify_joined_xo_repairs_only_the_performer_list() {
    for (album_first_fallback, ape) in [(false, false), (true, false), (false, true)] {
        let root = super::super::tests::temp_root();
        let library = root.join("Library");
        let album = library.join("Beyoncé/XO (Cella Remix)");
        let queue = WriteQueue::default();
        let mut path = make_track(&queue, &album, "XO", "XO (Cella Remix)", "Cella&Beyoncé", 1, true).await;
        if ape {
            std::fs::remove_file(&path).unwrap();
            path.set_extension("ape");
            std::fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../test/fixtures/tauri/media-corpus/ape-id3v1-fallback.ape"),
                &path,
            )
            .unwrap();
            write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
                "title":"XO","album":"XO (Cella Remix)","artist":"Cella&Beyoncé","albumArtist":"Beyoncé"
            })).unwrap()).await.unwrap();
        }
        write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
            "artists":["Cella&Beyoncé"],"discNumber":1,"trackNumber":1,"year":"2009","genre":"Pop"
        })).unwrap()).await.unwrap();
        crate::state::library_authority::nominate(&library, uuid::Uuid::new_v4()).unwrap();
        let before = read_track_metadata_without_lyrics(&path).unwrap();
        let audio = crate::commands::mutations::track_payload_digest(&path).unwrap();
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let (providers, _outage) = unavailable_providers();
        let config = AutoTagConfig { album_first_fallback, remote_lookup_enabled: Some(false), ..Default::default() };
        resolve_and_apply_album(&album, &config, AutoTagServices { providers:&providers, cache:&cache, queue:&queue,
            alias_file:&root.join("aliases.json") }, &AtomicBool::new(false), |_,_|{}, |_,_,_|{}).await.unwrap();
        let after = read_track_metadata_without_lyrics(&path).unwrap();
        assert_eq!(after.artists, ["Beyoncé","Cella"]);
        assert_eq!(after.artist, before.artist);
        assert_eq!(after.discogs_release_id, before.discogs_release_id);
        assert_eq!(after.musicbrainz_album_id, before.musicbrainz_album_id);
        assert_eq!(after.album_artist.as_deref(), Some("Beyoncé"));
        assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(), audio);
    }
}

#[tokio::test]
async fn postverify_track_year_score_survives_a_legacy_estimate_without_suggestions() {
    let (answer, receipt) = final_completion_fixture(json!({
        "candidate": null, "selectionReason": null, "genre": null, "year": null,
        "discOrder": [], "trackGenres": [], "albumCredit": null,
        "trackYears": [{"track": 0, "year": "2014", "confidence": 0.62,
            "interpretation": "recording-first-release", "basis": "Estimated date"}]
    }).to_string()).await;
    assert_eq!(receipt["yearEstimates"][0]["confidence"], 0.62);
    assert_eq!(answer.track_years[0].year.as_deref(), Some("2014"));
}

#[tokio::test]
async fn postverify_estimate_scores_reach_held_fields_without_authorizing_writes() {
    let root = super::super::tests::temp_root();
    let album = root.join("Lead/Sessions");
    let queue = WriteQueue::default();
    let path = make_track(&queue,&album,"Song","Sessions","Lead",1,false).await;
    write_track_queued(&queue,path.clone(),serde_json::from_value(json!({
        "albumArtist":"Lead","trackNumber":1,"discNumber":1
    })).unwrap()).await.unwrap();
    let before = std::fs::read(&path).unwrap();
    let (base,stop,server) = super::super::collection_tests::review_fixture_server(|request| {
        let body = if request.starts_with("POST /v1/chat/completions ") {
            let wire: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(wire["response_format"]["json_schema"]["strict"], true);
            let schema = &wire["response_format"]["json_schema"]["schema"];
            let answer = json!({"candidate":null,"selectionReason":null,"albumCredit":null,"discOrder":[],
                "genre":"Soul","genreConfidence":0.70,"trackGenres":[],"year":null,"yearConfidence":null,"suggestions":[],"trackYears":[
                    {"track":0,"year":"2014","confidence":0.69,"interpretation":"program","basis":"Estimated program date"}]});
            assert!(jsonschema::validator_for(schema).unwrap().is_valid(&answer));
            reply(answer)
        } else { json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string() };
        ("200 OK".into(),body)
    });
    let result = run(&root,&album,&queue,&base).await;
    drop(stop);
    assert_eq!(server.join().unwrap().iter().filter(|r|r.starts_with("POST ")).count(),1);
    for (field,score,low) in [(Field::Genre,0.70,false),(Field::Year,0.69,true)] {
        let row = result.field_review.iter().find(|r|r.field==field).unwrap();
        assert_eq!(row.status,"held");
        assert_eq!(json!(row)["suggestion"]["confidence"], score);
        assert_eq!(json!(row)["suggestion"]["lowConfidence"], low);
    }
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[tokio::test]
async fn album_conventions_share_tagged_fields_and_reserve_existing_positions() {
    for album_first_fallback in [false, true] {
        let root = super::super::tests::temp_root();
        let album = root.join("Library/Collection");
        let queue = WriteQueue::default();
        let mut files = Vec::new();
        for (index, title) in ["Alpha", "Beta", "Gamma"].into_iter().enumerate() {
            files.push(make_track(&queue, &album, title, "Collection", title, (index+1) as u32, false).await);
        }
        for (index, patch) in [
            (0, json!({"genre":"Soul","year":"2012","albumArtist":"Various Artists","trackNumber":2,"discNumber":1})),
            (1, json!({"genre":"Jazz","year":"2012"})),
        ] {
            write_track_queued(&queue, files[index].clone(), serde_json::from_value(patch).unwrap()).await.unwrap();
        }
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let (providers, _outage) = unavailable_providers();
        let config = AutoTagConfig { album_first_fallback, remote_lookup_enabled:Some(false), ..Default::default() };
        let cancelled = AtomicBool::new(false);
        let run = || resolve_and_apply_album(&album, &config,
            AutoTagServices { providers:&providers, cache:&cache, queue:&queue, alias_file:&album },
            &cancelled, |_,_|{}, |_,_,_|{});
        run().await.unwrap();
        for (i, path) in files.iter().enumerate() {
            let tags = read_track_metadata_without_lyrics(path).unwrap();
            assert_eq!(tags.year.as_deref(), Some("2012"), "mode {album_first_fallback}, track {i}");
            assert_eq!(tags.album_artist.as_deref(), Some("Various Artists"));
            assert_eq!(tags.track_number, Some([2,1,3][i]));
            assert_eq!(tags.disc_number, Some(1));
            assert_eq!(tags.genre.as_deref(), [Some("Soul"),Some("Jazz"),None][i]);
        }
        assert_eq!(run().await.unwrap().written, 0);
    }
}

#[tokio::test]
async fn album_conventions_share_only_accepted_current_run_fields_across_disc_groups() {
    let root = super::super::tests::temp_root();
    let album = root.join("Artist/Collection");
    let queue = WriteQueue::default();
    let target = make_track(&queue, &album.join("CD 1"), "First", "Collection", "Guest", 1, false).await;
    let donor = make_track(&queue, &album.join("CD 2"), "Last", "Collection", "Artist", 2, false).await;
    let other = make_track(&queue, &album.join("CD 2"), "Other", "Collection", "Artist", 3, false).await;
    write_track_queued(&queue, other, serde_json::from_value(json!({"genre":"Soul"})).unwrap()).await.unwrap();
    let (groups, _) = inventory(&album, &queue).unwrap();
    let mut policies: Vec<_> = groups.iter().map(|_| PolicyValues::new()).collect();
    let donor_index = groups.iter().position(|group| group.path == donor.parent().unwrap()).unwrap();
    let source = groups[donor_index].tracks.iter().find(|t| t.bound.path.file_name() == donor.file_name()).unwrap();
    put(&mut policies[donor_index], source, Field::Genre, json!("Soul"), PolicyOrigin::ProviderMatch, "catalog:test");
    put(&mut policies[donor_index], source, Field::Year, json!("2013"), PolicyOrigin::ProviderMatch, "catalog:test");
    policies[donor_index].get_mut(&(name(source).into(),Field::Year)).unwrap().input_sha256 = "stale".into();

    conventions::extend(&groups, &mut policies, &[], &[], &queue, &AtomicBool::new(false)).await.unwrap();
    let target_index = groups.iter().position(|group| group.path == target.parent().unwrap()).unwrap();
    let applied = fields::review_album_with_policy(&groups[target_index].path,
        fields::FieldReviewRequest {apply:true, observations:vec![]}, &policies[target_index],
        &queue, &AtomicBool::new(false)).await.unwrap();
    let tags = read_track_metadata_without_lyrics(&target).unwrap();
    assert_eq!(tags.genre.as_deref(), Some("Soul"));
    assert_eq!(tags.year, None);
    assert!(applied.field_review.iter().any(|row| row.field == Field::Genre
        && row.origin == Some(PolicyOrigin::LibraryInference)));
}

#[tokio::test]
async fn album_conventions_reserve_positions_from_current_run_corroboration() {
    let root = super::super::tests::temp_root();
    let folder = root.join("Album");
    let queue = WriteQueue::default();
    let first = make_track(&queue, &folder, "A", "Album", "Artist", 1, false).await;
    let last = make_track(&queue, &folder, "Z", "Album", "Artist", 2, false).await;
    let hash = RecordingSource::capture(&last).unwrap();
    let mut observations = vec![];
    for (field, value) in [(Field::TrackNumber, 1), (Field::DiscNumber, 5)] {
        for authority in ["first", "second"] {
            observations.push(fields::Observation { file_name:"Z.wav".into(),
                input_sha256:hash.content_sha256().into(), field, value:json!(value),
                authority:authority.into(), source:format!("https://example.test/{authority}"), scope:field.scope() });
        }
    }
    let mut policy = PolicyValues::new();
    ordinary_conventions(&folder, &mut policy, &observations, &[], &queue, &AtomicBool::new(false)).await.unwrap();
    fields::review_album_with_policy(&folder, fields::FieldReviewRequest{apply:true, observations},
        &policy, &queue, &AtomicBool::new(false)).await.unwrap();
    let first = read_track_metadata_without_lyrics(&first).unwrap();
    assert_eq!((first.track_number, first.disc_number), (Some(2),Some(5)));
}

#[cfg(unix)]
#[tokio::test]
async fn lost_yo_mind_conflict_keeps_recording_id_held_during_album_research() {
    const DISPUTED: &str = "11111111-1111-4111-8111-111111111111";
    const CLEAN: &str = "22222222-2222-4222-8222-222222222222";
    for album_first_fallback in [true, false] {
        let root = super::super::tests::temp_root();
        let album = root.join("Library/B'Day (Deluxe Edition)");
        let queue = WriteQueue::default();
        let lost = make_track(
            &queue,
            &album,
            "Lost Yo Mind",
            "B'Day (Deluxe Edition)",
            "Beyoncé",
            4,
            false,
        )
        .await;
        let listen = make_track(
            &queue,
            &album,
            "Listen",
            "B'Day (Deluxe Edition)",
            "Beyoncé feat. Guest",
            7,
            false,
        )
        .await;
        let clean = make_track(
            &queue,
            &album,
            "Flaws and All",
            "B'Day (Deluxe Edition)",
            "Beyoncé",
            10,
            false,
        )
        .await;
        write_track_queued(
            &queue,
            listen.clone(),
            serde_json::from_value(json!({"albumArtist":"Beyoncé","musicbrainzTrackId":DISPUTED})).unwrap(),
        )
        .await
        .unwrap();
        let payload = crate::commands::mutations::track_payload_digest(&lost).unwrap();
        let (base, stop, server) = super::super::collection_tests::review_fixture_server(
            |request| {
                if request.starts_with("POST /v1/chat/completions ") {
                    return ("200 OK".into(), reply(json!({"candidate":null,"albumCredit":null,"genre":null,"year":null,
                        "discOrder":[],"trackGenres":[],"trackYears":[]})));
                }
                let body = if request.starts_with("POST /lookup ") {
                    let id = if request.contains("duration=10") {
                        CLEAN
                    } else {
                        DISPUTED
                    };
                    json!({"status":"ok","results":[{"score":0.99,"recordings":[{"id":id}]}]})
                } else if request.contains(&format!("/mb/recording/{CLEAN}")) {
                    json!({"id":CLEAN,"title":"Flaws and All","length":10000,"artist-credit":[{"name":"Beyoncé"}]})
                } else if request.contains("/mb/recording/") {
                    json!({"id":DISPUTED,"title":"Listen","length":5000,"artist-credit":[{"name":"Beyoncé"}]})
                } else {
                    json!({"artists":[],"releases":[],"artist-count":0,"release-count":0,"results":[],"pagination":{"pages":0}})
                };
                ("200 OK".into(), body.to_string())
            },
        );
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/dg"),
        );
        let client =
            crate::infra::acoustid::AcoustidClient::at(providers.http(), format!("{base}/lookup"));
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let fpcalc = root.join("fpcalc");
        super::super::tests::fake_fpcalc(&fpcalc);
        std::fs::write(&fpcalc, r#"#!/bin/sh
for f do :; done
case "$f" in *Listen.wav) n=7;; *All.wav) n=10;; *) n=4;; esac
if [ "$2" = "-raw" ]; then printf '{"fingerprint":[1,2,3]}'; else printf '{"duration":%s,"fingerprint":"fixture"}' "$n"; fi
"#).unwrap();
        let config = AutoTagConfig {
            album_first_fallback,
            remote_lookup_enabled: Some(true),
            acoustid_enabled: Some(true),
            acoustid_api_key: Some("fixture".into()),
            discogs_enabled: Some(false),
            llm_api_key: album_first_fallback.then(|| "test-only".into()),
            llm_base_url: Some(format!("{base}/v1")),
            llm_provider: Some("openai".into()),
            llm_model: Some("scripted/album-first".into()),
            ..Default::default()
        };
        let services = AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &root.join("aliases"),
        };
        let cancel = AtomicBool::new(false);
        let result = resolve_album_with_sources(
            &album,
            &config,
            services,
            &cancel,
            None,
            |_| Ok(()),
            Some((&client, &fpcalc)),
            |_, _| {},
            |_, _, _| {},
        )
        .await
        .unwrap();
        drop(stop);
        let requests = server.join().unwrap();
        if album_first_fallback {
            let packets: Vec<_> = requests.iter().filter(|r| r.starts_with("POST /v1/chat/completions ")).collect();
            assert!(!packets.is_empty(), "album-level model research must run");
            assert!(packets.iter().all(|r| !r.contains(DISPUTED)), "a disputed ID cannot seed model research");
        }
        let donor = read_track_metadata_without_lyrics(&listen).unwrap();
        assert_eq!(donor.musicbrainz_track_id.as_deref(), Some(DISPUTED), "captured IDs are preserved on disk");
        let acoustic = result
            .diagnostics
            .iter()
            .find(|d| d["stage"] == "acoustid")
            .unwrap();
        assert!(
            acoustic["trackMatches"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["fileName"] == "Lost Yo Mind.wav"
                    && r["reason"] == "recording_audio_conflict"),
            "fixture must actually dispute this file"
        );
        let tags = read_track_metadata_without_lyrics(&lost).unwrap();
        assert_eq!(
            tags.album_artist.as_deref(),
            Some("Beyoncé"),
            "a shared album credit is independent of the disputed recording"
        );
        assert!(result
            .field_review
            .iter()
            .any(|r| r.file_name == "Lost Yo Mind.wav"
                && r.field == Field::AlbumArtist
                && r.status == "applied"));
        assert!(
            requests
                .iter()
                .any(|r| r.starts_with("GET /mb/") && !r.contains("/recording/")),
            "album catalogue research must continue"
        );
        assert_eq!(result.outcome, AutoTagOutcome::NeedsReview);
        assert_eq!(result.reason_code.as_deref(), Some("recording_conflict"));
        assert_eq!(tags.musicbrainz_track_id, None);
        assert_eq!(tags.musicbrainz_album_id, None);
        assert_eq!(
            (tags.genre, tags.year),
            (None, None),
            "no independent genre or year was supplied"
        );
        let sibling = read_track_metadata_without_lyrics(&clean).unwrap();
        assert_eq!(sibling.album_artist.as_deref(), Some("Beyoncé"));
        if !album_first_fallback {
            assert!(result.diagnostics.iter().any(|row| row["stage"] == "superseded_recording_receipts"
                && row["receipts"].as_array().is_some_and(|receipts| receipts.iter()
                    .any(|receipt| receipt["accepted"]["musicbrainzTrackId"] == CLEAN))),
                "the original acoustic proof remains auditable after the album credit write");
            for receipt in &result.core_receipts {
                receipt.validate_current(receipt.path()).expect("terminal publication must accept every returned recording receipt");
            }
            assert_eq!(
                sibling.musicbrainz_track_id.as_deref(),
                Some(CLEAN),
                "a verified unrelated recording keeps its own ID"
            );
        }
        assert_eq!(tags.title.as_deref(), Some("Lost Yo Mind"));
        assert_eq!(
            crate::commands::mutations::track_payload_digest(&lost).unwrap(),
            payload
        );
    }
}

#[tokio::test]
async fn album_conventions_summertime_keeps_a_recording_program_year_on_its_matched_cut() {
    let root = super::super::tests::temp_root();
    let album = root.join("Summertime");
    let queue = WriteQueue::default();
    let donor = make_track(
        &queue,
        &album,
        "Summertime (A Capella)",
        "Summertime",
        "Beyoncé",
        1,
        false,
    )
    .await;
    let instrumental = make_track(
        &queue,
        &album,
        "Summertime (Album Version Instrumental)",
        "Summertime",
        "Beyoncé",
        2,
        false,
    )
    .await;
    let remix = make_track(
        &queue,
        &album,
        "Summertime (Remix)",
        "Summertime",
        "Beyoncé feat. Ghostface Killah",
        3,
        false,
    )
    .await;
    for pass in 0..2 {
        let (groups, _) = inventory(&album, &queue).unwrap();
        let mut policy = PolicyValues::new();
        if pass == 0 {
            let matched = groups[0]
                .tracks
                .iter()
                .find(|t| t.bound.path.file_name() == donor.file_name())
                .unwrap();
            put(
                &mut policy,
                matched,
                Field::Year,
                json!("2003"),
                PolicyOrigin::ModelEstimate,
                "model:track-year",
            );
        }
        ordinary_conventions(
            &album,
            &mut policy,
            &[],
            &[],
            &queue,
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
        fields::review_album_with_policy(
            &album,
            fields::FieldReviewRequest {
                apply: true,
                observations: vec![],
            },
            &policy,
            &queue,
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
        assert_eq!(
            read_track_metadata_without_lyrics(&donor)
                .unwrap()
                .year
                .as_deref(),
            Some("2003")
        );
        for target in [&instrumental, &remix] {
            assert_eq!(
                read_track_metadata_without_lyrics(target).unwrap().year,
                None,
                "one programme binding cannot establish another cut's year, including on a rerun"
            );
        }
    }
}

#[tokio::test]
async fn album_conventions_party_does_not_count_two_versions_as_two_genre_donors() {
    let root = super::super::tests::temp_root();
    let album = root.join("Party");
    let queue = WriteQueue::default();
    for (title, credit) in [
        ("Party", "Beyoncé feat. André 3000"),
        ("Party (Remix)", "Beyoncé feat. J. Cole"),
        ("Party Club Radio Edit", "Beyoncé"),
        ("Party Remix 2011", "Beyoncé"),
    ] {
        let path = make_track(&queue, &album, title, "Party", credit, 1, false).await;
        write_track_queued(
            &queue,
            path,
            serde_json::from_value(json!({"genre":"Pop"})).unwrap(),
        )
        .await
        .unwrap();
    }
    let other = make_track(
        &queue,
        &album,
        "Live My Life (PO Clean Edit)",
        "Party",
        "Far East Movement",
        2,
        false,
    )
    .await;
    let target = make_track(
        &queue,
        &album,
        "Birthday Cake (Remix)",
        "Party",
        "Rihanna",
        3,
        false,
    )
    .await;
    for expected in [None, Some("Pop")] {
        if expected.is_some() {
            write_track_queued(
                &queue,
                other.clone(),
                serde_json::from_value(json!({"genre":"Pop"})).unwrap(),
            )
            .await
            .unwrap();
        }
        let mut policy = PolicyValues::new();
        ordinary_conventions(
            &album,
            &mut policy,
            &[],
            &[],
            &queue,
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
        fields::review_album_with_policy(
            &album,
            fields::FieldReviewRequest {
                apply: true,
                observations: vec![],
            },
            &policy,
            &queue,
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
        assert_eq!(
            read_track_metadata_without_lyrics(&target)
                .unwrap()
                .genre
                .as_deref(),
            expected,
            "only agreement across distinct songs establishes the folder genre convention"
        );
    }
}

/// A model-chosen, referenced year dates a recording or circulation rather
/// than the owned edition, so it must reach review as a suggestion only.
fn assert_year_offered(result: &AutoTagRunResult, file_prefix: &str, year: &str) {
    let row = result.field_review.iter().map(|r| json!(r))
        .find(|r| r["field"] == "year" && r["fileName"].as_str().is_some_and(|n| n.starts_with(file_prefix)))
        .unwrap_or_else(|| panic!("no year review row for {file_prefix}: {:?}", result.field_review.iter().map(|r| json!(r)).collect::<Vec<_>>()));
    assert_eq!((row["status"].as_str(), row["suggestion"]["value"].as_str()), (Some("held"), Some(year)),
        "a referenced year is offered for review, not written: {row}");
}

#[cfg(unix)]
#[tokio::test]
async fn folder_fallback_spells_the_album_artist_as_the_tracks_do() {
    for album_first_fallback in [false, true] {
        let root = super::super::tests::temp_root();
        let library = root.join("Library");
        let queue = WriteQueue::default();
        let cased = library.join("The killers/Sawdust");
        let first = make_track(&queue, &cased, "Tranquilize", "Sawdust", "The Killers feat. Lou Reed", 1, false).await;
        let second = make_track(&queue, &cased, "Shadowplay", "Sawdust", "The Killers", 2, false).await;
        // No track credit names this folder, so its own spelling is all there is.
        let other = library.join("Kesha/Animal");
        let unrelated = make_track(&queue, &other, "Stephen", "Animal", "Ke$ha", 1, false).await;
        crate::state::library_authority::nominate(&library, uuid::Uuid::new_v4()).unwrap();
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let (providers, _outage) = unavailable_providers();
        let config = AutoTagConfig { album_first_fallback, remote_lookup_enabled: Some(false), ..Default::default() };
        for (folder, files, expected) in [
            (&cased, vec![&first, &second], "The Killers"),
            (&other, vec![&unrelated], "Kesha"),
        ] {
            let result = resolve_and_apply_album(folder, &config,
                AutoTagServices { providers: &providers, cache: &cache, queue: &queue,
                    alias_file: &root.join("aliases.json") },
                &AtomicBool::new(false), |_,_|{}, |_,_,_|{}).await.unwrap();
            for file in &files {
                let tags = read_track_metadata_without_lyrics(file).unwrap();
                assert_eq!(tags.album_artist.as_deref(), Some(expected), "{folder:?}, album first {album_first_fallback}");
            }
            // The run summary is read from this row, so it must count these
            // writes. Album-first runs do not measure coverage.
            if !album_first_fallback {
                let coverage = result.diagnostics.iter().find(|row| row["stage"] == "coverage").unwrap();
                assert_eq!(coverage["writtenFiles"], files.len());
            }
        }
    }
}

/// Remote lookup off still leaves Discogs enabled by default. Point it at a
/// loopback outage so the run never queues on the shared production budget.
fn unavailable_providers() -> (ProviderState, super::super::collection_tests::ReviewFixtureStop) {
    let (base, stop, _server) = super::super::collection_tests::review_fixture_server(|_| {
        ("503 Service Unavailable".into(), "{}".into())
    });
    (ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg")), stop)
}
