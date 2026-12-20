use super::*;

fn target<'a>(bound:&'a RecordingSource, title:&'a str, album:&'a str, artist:&'a str, seconds:f64)->Target<'a> {
    Target { track:0,title,album:Some(album),performer:artist,seconds,
        credits:vec![artist.to_owned()],bound,version:version(title,Some(album)).unwrap() }
}
fn binding() -> RecordingSource {
    let root=crate::commands::auto_tag::tests::temp_root();let path=root.join("bound.bin");
    std::fs::write(&path,b"source-bound metadata").unwrap();RecordingSource::capture(&path).unwrap()
}
fn lead()->Lead { Lead { track:0,url:"https://borderlinemusic.com/products/independent-fixture".into(),
    heading_quote:"Arlen Lake - Glass Harbour - Remix CD Single".into(),
    row_quote:"Rowan Vale & North Cape Club Dub - 6:11".into(),
    program_quote:"Import DJ service CD with remixes.".into() } }

#[test]
fn public_arrangement_estimate_requires_exact_names_dub_role_and_a_complete_bound_row() {
    let bound=binding();let t=target(&bound,"Glass Harbour (Rowan Vale & North Cape Dub)","Glass Harbour","Arlen Lake",370.678);
    let html=include_str!("../../../test/fixtures/tauri/version-genre/independent-product.html");
    let context=product_context(&t,&lead(),html).unwrap();
    assert_eq!(context.values,vec!["Dance","Electronic"]);
    assert_eq!(context.source["classificationScope"],"authored_broad_club_remix_family_estimate_not_published_genre_or_original_pressing");
    for replacement in ["North Cape &amp; Rowan Vale Club Dub - 6:11", "Rowan Vale &amp; Different Person Club Dub - 6:11", "Rowan Vale &amp; North Cape Club Mix - 6:11",
        "Rowan Vale &amp; North Cape Club Dub - 6:18", "Rowan Vale &amp; North Cape Dub - 6:11"] {
        assert!(product_context(&t,&lead(),&html.replace("Rowan Vale &amp; North Cape Club Dub - 6:11",replacement)).is_err(),
            "another collaborator, vocal mix, duration or bare dub cannot authorize a club-family classification: {replacement}");
    }
    assert!(product_context(&target(&bound,t.title,"Glass Harbour","Other Artist",370.678),&lead(),html).is_err());
    assert!(product_context(&t,&lead(),&html.replace("with remixes","without classifications")).is_err());
    assert!(product_context(&t,&lead(),&html.replace("Compiled and printed via DJ Service.","Reggae dub programme.")).is_err(),
        "dub is also a reggae role; it must never imply Electronic when credible programme context conflicts");
    let mut unmatched=lead();unmatched.row_quote="invented source row".into();assert!(product_context(&t,&unmatched,html).is_err());
}

#[test]
fn product_adapter_rejects_private_or_unapproved_urls_and_hidden_quotes() {
    for url in ["http://borderlinemusic.com/products/a","https://borderlinemusic.com@127.0.0.1/products/a",
        "https://borderlinemusic.com.evil.test/products/a","https://borderlinemusic.com/products/a?q=secret",
        "https://borderlinemusic.com/products/a#row","https://borderlinemusic.com:444/products/a",
        "https://borderlinemusic.com/products/../private","https://borderlinemusic.com/products/a%2fb"] {
        assert!(allowed_url(url).is_none(),"URL must match the declared native source adapter: {url}");
    }
    let bound=binding();let t=target(&bound,"Glass Harbour (Rowan Vale & North Cape Dub)","Glass Harbour","Arlen Lake",370.678);
    let html=include_str!("../../../test/fixtures/tauri/version-genre/independent-product.html");
    assert!(product_context(&t,&lead(),&format!("<script>{html}</script>")).is_err(),"model quotes must be fetched visible blocks, never scripts or metadata snippets");
}

#[tokio::test]
async fn provider_remix_role_expands_abbreviated_title_without_changing_the_arrangement() {
    let raw=include_str!("../../../test/fixtures/tauri/version-genre/diva-discogs.json").to_owned();
    let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |_|("200 OK".into(),raw.clone()));
    let album=crate::state::providers::DiscogsClient::at(ProviderState::new().http(),None,&base)
        .release_metadata_result("6489492").await.unwrap();drop(stop);server.join().unwrap();
    let candidate=discogs_candidate(album);let bound=binding();
    let t=target(&bound,"Diva (Maurice Joshua Mojo Remix)","Diva","Beyoncé",413.68);
    let found=catalog_context(&t,&candidate).expect("the exact Mojo vocal row and explicit Maurice Joshua remix role establish a broad release family");
    assert_eq!(found.values,vec!["Electronic"]);
    assert_eq!(found.source["position"],"5");assert_eq!(found.source["alternativeStyles"],json!(["Tribal House","House","Electro House"]));
    for title in ["Diva (Maurice Joshua Mojo Dub)","Diva (Karmatronic Mojo Remix)","Diva (Maurice Joshua Remix)"] {
        assert!(catalog_context(&target(&bound,title,"Diva","Beyoncé",413.68),&candidate).is_none(),
            "the separate dub, remixer or unnamed Mojo version cannot borrow this row: {title}");
    }
    let mut hiphop=candidate.clone();let receipt=hiphop.discogs_release_receipt.as_mut().unwrap();
    let mut body:Value=serde_json::from_str(&receipt.response_body).unwrap();body["genres"]=json!(["Hip Hop"]);
    receipt.response_body=body.to_string();
    receipt.response_sha256=format!("{:x}",Sha256::digest(receipt.response_body.as_bytes()));
    assert_eq!(catalog_context(&t,&hiphop).unwrap().values,vec!["Hip Hop"],
        "a named remix retaining Hip Hop remains valid when the actual compatible source supports that broad family");
}

#[test]
fn same_arrangement_scope_never_accepts_a_different_field_track_value_or_stale_file() {
    let bound=binding();
    let t=target(&bound,"Glass Harbour (Rowan Vale & North Cape Dub)","Glass Harbour","Arlen Lake",370.678);
    let context=product_context(&t,&lead(),include_str!("../../../test/fixtures/tauri/version-genre/independent-product.html")).unwrap();
    let mut scope=estimate_scope::Scope::default();scope.add_version_genres(&[context]);
    let response=|genre,reference|serde_json::from_value::<Recommendation>(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":genre,"ref":reference}]})).unwrap();
    assert_eq!(scope.validate(&response("Electronic",json!(0)),None,&[])[&(0,Field::Genre)].value.as_deref(),Some("Electronic"));
    for (genre,reference,reason) in [("Hip Hop",json!(0),"unsupported_value"),("Dance-pop, R&B, Bounce",json!(0),"unsupported_value"),
        ("Electronic",Value::Null,"missing_reference"),("Electronic",json!(99),"unknown_reference")] {
        let decision=scope.validate(&response(genre,reference),None,&[]);
        assert!(decision[&(0,Field::Genre)].value.is_none());assert_eq!(decision[&(0,Field::Genre)].receipt["reason"],reason);
    }
    let shared:Recommendation=serde_json::from_value(json!({"genre":"Electronic","discOrder":[],"trackGenres":[]})).unwrap();
    assert!(scope.validate(&shared,None,&[])[&(0,Field::Genre)].value.is_none(),"shared values cannot bypass a version-bound per-field task");
    std::fs::write(&bound.path,b"changed after evidence acquisition").unwrap();
    assert_eq!(scope.validate(&response("Electronic",json!(0)),None,&[])[&(0,Field::Genre)].receipt["reason"],"stale_source");
}

async fn review_repair_candidate(body: Value, id: &str) -> AlbumCandidate {
    retained_programme_candidate(&body.to_string(),id).await
}
async fn retained_programme_candidate(raw: &str, id: &str) -> AlbumCandidate {
    let body=raw.to_owned();
    let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |_|("200 OK".into(),body.clone()));
    let album=crate::state::providers::DiscogsClient::at(ProviderState::new().http(),None,&base)
        .release_metadata_result(id).await.unwrap();drop(stop);server.join().unwrap();
    let candidate=discogs_candidate(album);
    assert_eq!(candidate.discogs_release_receipt.as_ref().unwrap().response_body,raw,"replay retains exact received bytes rather than JSON reserialization");
    candidate
}

fn review_repair_release(names: &[&str]) -> Value {
    json!({"id":42,"title":"Glass Harbour","year":2009,"genres":["Electronic"],"artists":[{"id":19,"name":"Arlen Lake"}],
        "tracklist":[{"position":"1","title":"Glass Harbour (Rowan Vale & North Cape Remix)","duration":"6:11","type_":"track",
            "extraartists":names.iter().map(|name|json!({"name":name,"role":"Remix"})).collect::<Vec<_>>()}]})
}

#[tokio::test]
async fn quality_closure_discogs_numeric_artist_suffix_is_not_a_remix_name_word() {
    let bound=binding();
    let local=target(&bound,"Glass Harbour (Rowan Remix)","Glass Harbour","Arlen Lake",370.678);
    for (name,id,accepted) in [("Rowan (5)",19,true),("Rowan (5)",0,false),
        ("Rowan (Live)",19,false),("Rowan 5",19,false),("Other (5)",19,false),
        ("Rowan (1)",19,false),("Rowan (0)",19,false)] {
        let mut body=review_repair_release(&[name]);
        body["tracklist"][0]["title"]=json!("Glass Harbour (Rowan Remix)");
        body["tracklist"][0]["extraartists"][0]["id"]=json!(id);
        let candidate=review_repair_candidate(body,"42").await;
        let context=catalog_context(&local,&candidate);
        assert_eq!(context.is_some(),accepted,"only a numbered Discogs profile suffix is non-musical: {name}/{id}");
        if let Some(context)=context {
            assert_eq!(context.source["remixCredits"][0]["name"],name);
            assert_eq!(context.source["remixCredits"][0]["id"],id);
        }
    }
}

#[tokio::test]
#[ignore = "requires the retained public Discogs response; zero upstream calls"]
async fn quality_closure_retained_kito_arrangement_context() {
    let path=std::env::var("SOUNDROBE_KITO_RESPONSE").unwrap();
    let raw=std::fs::read_to_string(path).unwrap();
    assert_eq!(format!("{:x}",Sha256::digest(raw.as_bytes())),"d2bccf56d9a9b11a367c6f423f37c1cc69500ff490a40c5ebd6bb1b8a35cfd43");
    let candidate=retained_programme_candidate(&raw,"7782793").await;
    let bound=binding();
    let local=target(&bound,"Run the World (Girls) (Kito remix)","Run The World (Girls)","Beyoncé",217.287);
    let found=catalog_context(&local,&candidate).expect("retained exact 3:37 Kito row supplies broad release context");
    assert_eq!(found.source["position"],"1");
    assert_eq!(found.source["remixCredits"][0]["name"],"Kito (5)");
    assert_eq!(found.source["remixCredits"][0]["id"],1407300);
    assert_eq!(found.values,vec!["Electronic","Hip Hop","Funk / Soul"]);
    assert_eq!(found.source["classificationScope"],"compatible_arrangement_release_family_estimate_not_original_pressing");
    for (title,seconds) in [("Run the World (Girls) (Other remix)",217.287),
        ("Run the World (Girls) (Kito dub)",217.287),("Run the World (Girls) (Kito remix)",384.836)] {
        assert!(catalog_context(&target(&bound,title,"Run The World (Girls)","Beyoncé",seconds),&candidate).is_none());
    }
}

#[tokio::test]
async fn review_repair_exact_caption_cannot_hide_a_wrong_explicit_remix_credit() {
    let candidate=review_repair_candidate(review_repair_release(&["Different Person"]),"42").await;
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Remix)","Glass Harbour","Arlen Lake",370.678);
    assert!(catalog_context(&local,&candidate).is_none(),
        "an exactly matching caption must not override a contradictory actual Remix-role identity");
}

#[tokio::test]
async fn review_repair_abbreviation_cannot_ignore_an_additional_contradictory_remixer() {
    let mut body:Value=serde_json::from_str(include_str!("../../../test/fixtures/tauri/version-genre/diva-discogs.json")).unwrap();
    body["tracklist"][4]["extraartists"].as_array_mut().unwrap().push(json!({"name":"Karmatronic","role":"Remix"}));
    let candidate=review_repair_candidate(body,"6489492").await;
    let bound=binding();let local=target(&bound,"Diva (Maurice Joshua Mojo Remix)","Diva","Beyoncé",413.68);
    assert!(catalog_context(&local,&candidate).is_none(),
        "one agreeing Maurice Joshua credit cannot erase a contradictory actual Remix credit on the same row");
}

#[tokio::test]
async fn review_repair_multiple_remix_credits_preserve_complete_ordered_identities() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Remix)","Glass Harbour","Arlen Lake",370.678);
    let good=review_repair_candidate(review_repair_release(&["Rowan Vale","North Cape"]),"42").await;
    assert!(catalog_context(&local,&good).is_some(),"separate complete ordered remix-credit rows are a supported collaboration");
    for names in [vec!["North Cape","Rowan Vale"],vec!["Vale Rowan","North Cape"],
        vec!["Rowan Vale","Different Person"],vec!["Rowan Vale","North Cape","Rowan Vale"]] {
        let bad=review_repair_candidate(review_repair_release(&names),"42").await;
        assert!(catalog_context(&local,&bad).is_none(),"caption agreement cannot reorder, replace or silently deduplicate actual remix identities: {names:?}");
    }
}

#[tokio::test]
async fn review_repair_incomplete_raw_remix_credit_cannot_disappear_in_projection() {
    let mut body=review_repair_release(&["Rowan Vale","North Cape"]);
    body["tracklist"][0]["extraartists"].as_array_mut().unwrap().push(json!({"role":"Remix"}));
    let candidate=review_repair_candidate(body,"42").await;
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Remix)","Glass Harbour","Arlen Lake",370.678);
    assert!(catalog_context(&local,&candidate).is_none(),"an unnamed actual Remix credit makes the complete source context unbound even if compact projection omits it");
}

#[tokio::test]
async fn canonical_repair_arrangement_filter_cannot_erase_a_credited_name_word() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Remix)","Glass Harbour","Arlen Lake",370.678);
    for name in ["Rowan Club","And Rowan"] {
        let mut body=review_repair_release(&[name]);body["tracklist"][0]["title"]=json!("Glass Harbour (Rowan Remix)");
        let candidate=review_repair_candidate(body,"42").await;
        assert!(catalog_context(&local,&candidate).is_none(),
            "a complete canonical Remix identity must occur in the local version; role filtering cannot turn {name} into Rowan");
    }
}

#[tokio::test]
async fn canonical_repair_retains_complete_proper_names_and_real_role_qualifiers() {
    let bound=binding();
    for (name,caption) in [("And Rowan","And Rowan Remix"),("The Rowan","The Rowan Remix"),
        ("Rowan Club","Rowan Club Remix"),("Rowan","Rowan Club Remix"),("Rowan","Rowan Vocal Remix")] {
        let title=format!("Glass Harbour ({caption})");
        let mut body=review_repair_release(&[name]);body["tracklist"][0]["title"]=json!(title);
        let candidate=review_repair_candidate(body,"42").await;
        assert!(catalog_context(&target(&bound,&title,"Glass Harbour","Arlen Lake",370.678),&candidate).is_some(),
            "complete canonical names remain valid, and real Club/Vocal qualifiers remain arrangement context: {name}/{caption}");
    }
}

fn public_name_role_repair_context(title: &str, source_caption: &str) -> bool {
    let bound=binding();let local=target(&bound,title,"Glass Harbour","Arlen Lake",370.678);
    let quote=format!("{source_caption} - 6:11");
    let body=include_str!("../../../test/fixtures/tauri/version-genre/independent-product.html")
        .replace("Rowan Vale &amp; North Cape Club Dub - 6:11",&quote);
    let mut source=lead();source.row_quote=quote;product_context(&local,&source,&body).is_ok()
}
#[test]
fn public_name_role_repair_does_not_reorder_an_internal_club_name_word() {
    assert!(!public_name_role_repair_context("Glass Harbour (Club Killers Dub)","Killers Club Dub"),
        "Club Killers is a different name from Killers with a trailing Club arrangement qualifier");
}
#[test]
fn public_name_role_repair_does_not_erase_and_from_a_proper_name() {
    assert!(!public_name_role_repair_context("Glass Harbour (And One Dub)","One Club Dub"),
        "a proper-name And cannot disappear as though it were an arrangement qualifier");
}
#[test]
fn public_name_role_repair_requires_club_as_an_actual_arrangement_qualifier() {
    assert!(!public_name_role_repair_context("Glass Harbour (Club Rowan Dub)","Club Rowan Dub"),
        "a Club word in a person's name supplies no Club arrangement evidence for the authored genre convention");
}
#[test]
fn public_name_role_repair_dub_inside_a_name_is_not_a_dub_arrangement() {
    assert!(!public_name_role_repair_context("Glass Harbour (Dub Poet Remix)","Poet Club Dub"),
        "a vocal remix by Dub Poet must not bind Poet's different dub arrangement");
    assert!(public_name_role_repair_context("Glass Harbour (Dub Poet Remix)","Dub Poet Club Mix"),
        "the full Dub Poet name can retain a compatible vocal Club Mix classification");
}

#[test]
fn hosted_routing_repair_actual_lead_holds_catalog_position_and_binds_only_explicit_local_index() {
    let raw:Value=serde_json::from_str(include_str!("../../../test/fixtures/tauri/version-genre/hosted-discovery-lead.json")).unwrap();
    let mut lead:Lead=serde_json::from_value(raw["leads"][0].clone()).unwrap();
    let html=include_str!("../../../test/fixtures/tauri/version-genre/hosted-discovery-product.html");
    let bound=binding();let local=target(&bound,"Single Ladies (Put A Ring On It Escape _ Dom Capello Dub)",
        "Single Ladies (Put A Ring On It)","Beyoncé",370.678);
    assert!(matches!(product_context(&local,&lead,html),Err("wrong_track")),"the actual hosted catalogue-position identifier must never be silently remapped");
    lead.track=0; // Test-only clone: establish whether the retained public text can bind after correct routing.
    let context=product_context(&local,&lead,html).unwrap();
    assert_eq!(context.source["heading"],lead.heading_quote);assert_eq!(context.source["row"],lead.row_quote);
    assert_eq!(context.source["programme"],lead.program_quote);
    assert_eq!(context.values,vec!["Dance","Electronic"]);
}

#[tokio::test]
async fn hosted_routing_repair_schema_keeps_exact_noncontiguous_local_identifiers() {
    let seen=std::sync::Arc::new(std::sync::Mutex::new(Value::Null));let captured=seen.clone();
    let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |request| {
        let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        *captured.lock().unwrap()=envelope["response_format"]["json_schema"]["schema"]["properties"]["leads"]["items"]["properties"]["track"].clone();
        ("200 OK".into(),json!({"choices":[{"message":{"content":"{\"leads\":[]}"}}]}).to_string())
    });
    let root=crate::commands::auto_tag::tests::temp_root();let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let bound=binding();let mut a=target(&bound,"Glass Harbour (Rowan Vale Dub)","Glass Harbour","Arlen Lake",370.678);a.track=2;
    let mut b=target(&bound,"Harbour Road (North Cape Dub)","Harbour Road","Arlen Lake",370.678);b.track=9;
    let client=tag_correction_client(&AutoTagConfig{remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),
        llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("scripted/album-first:online".into()),..Default::default()},2).unwrap();
    let evidence=discover(&client,&[a,b],&cache,&AtomicBool::new(false)).await;
    assert!(evidence.contexts.is_empty());drop(stop);server.join().unwrap();
    assert_eq!(*seen.lock().unwrap(),json!({"type":"integer","enum":[2,9]}),
        "structured discovery must allow only the exact requested local IDs, never catalogue positions or a renumbered dense range");
}

#[tokio::test]
async fn hosted_routing_repair_ordinary_schema_guides_the_actual_lead_to_a_verified_fill() {
    hosted_routing_repair_ordinary(true,true).await;
}
#[tokio::test]
async fn hosted_routing_repair_ordinary_never_remaps_the_actual_invalid_identifier() {
    hosted_routing_repair_ordinary(false,true).await;
}
#[tokio::test]
async fn quality_closure_base_model_can_propose_a_fetched_exact_dub_product() {
    hosted_routing_repair_ordinary(true,false).await;
    hosted_routing_repair_ordinary(false,false).await;
}
async fn hosted_routing_repair_ordinary(follow_schema: bool, hosted: bool) {
    let root=crate::commands::auto_tag::tests::temp_root();
    let album=root.join("Beyoncé/Single Ladies (Put A Ring On It)");let queue=WriteQueue::default();
    let path=super::super::paired_tests::make_track(&queue,&album,"Single Ladies (Put A Ring On It Escape _ Dom Capello Dub)",
        "Single Ladies (Put A Ring On It)","Beyoncé",371,false).await;
    crate::commands::mutations::write_track_queued(&queue,path.clone(),serde_json::from_value(json!({
        "albumArtist":"Beyoncé","artists":["Beyoncé"],"trackNumber":1,"discNumber":1,"year":"2009"
    })).unwrap()).await.unwrap();
    let before=read_track_metadata_without_lyrics(&path).unwrap();let bytes=std::fs::read(&path).unwrap();
    let payload=crate::commands::mutations::track_payload_digest(&path).unwrap();
    let actual:Value=serde_json::from_str(include_str!("../../../test/fixtures/tauri/version-genre/hosted-discovery-lead.json")).unwrap();
    let url=actual["leads"][0]["url"].as_str().unwrap().to_owned();
    let replay=BTreeMap::from([(url,(200,include_str!("../../../test/fixtures/tauri/version-genre/hosted-discovery-product.html").to_owned()))]);
    let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |request| {
        let output=if request.starts_with("POST /v1/chat/completions ") {
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            match envelope["response_format"]["json_schema"]["name"].as_str().unwrap() {
                "AlbumFirstGenreDiscovery"=>{
                    if !hosted {
                        assert_eq!(envelope["model"],"scripted/album-first");
                        assert!(envelope.get("plugins").is_none(),"a base-model URL lead must not enable paid hosted search");
                    }
                    let mut response=actual.clone();
                    let allowed=&envelope["response_format"]["json_schema"]["schema"]["properties"]["leads"]["items"]["properties"]["track"]["enum"];
                    if follow_schema && allowed==&json!([0]) {response["leads"][0]["track"]=json!(0);}
                    response
                },
                "AlbumFirstFallback"=>{
                    let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
                    let reference=packet["estimateReferences"].as_array().into_iter().flatten().find(|r|r["track"]==0 && r["field"]=="genre");
                    json!({"candidate":null,"selectionReason":null,"genre":null,"year":null,"discOrder":[],"albumCredit":null,"trackYears":[],
                        "trackGenres":[{"track":0,"genre":reference.map(|_|"Electronic"),"ref":reference.map(|r|r["ref"].clone())}]})
                },
                other=>panic!("unexpected completion {other}"),
            }
        }else{return ("200 OK".into(),json!({"count":0,"artists":[],"recordings":[],"releases":[],"results":[],"pagination":{"items":0,"pages":0}}).to_string());};
        ("200 OK".into(),json!({"choices":[{"message":{"content":output.to_string()}}]}).to_string())
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let result=REPLAY.scope(replay,resolve_and_apply_album(&album,&AutoTagConfig{album_first_fallback:true,remote_lookup_enabled:Some(true),
        discogs_enabled:Some(true),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
        llm_model:Some(if hosted{"scripted/album-first:online"}else{"scripted/album-first"}.into()),..Default::default()},
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},&AtomicBool::new(false),|_,_|{},|_,_,_|{})).await.unwrap();
    drop(stop);server.join().unwrap();let after=read_track_metadata_without_lyrics(&path).unwrap();
    assert_eq!(after.genre.as_deref(),if follow_schema{Some("Electronic")}else{None},
        "exact local schema IDs must route research to the guarded native fill; an explicit catalogue-position response remains held: {:?}",result.diagnostics);
    assert_eq!(after.artist,before.artist);assert_eq!(after.artists,before.artists);assert_eq!(after.year,before.year);assert_eq!(after.album_artist,before.album_artist);
    assert_eq!(after.track_number,before.track_number);assert_eq!(after.disc_number,before.disc_number);assert_eq!(after.comment,before.comment);
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),payload);
    if follow_schema {assert!(result.field_review.iter().any(|r|r.field==Field::Genre && r.status=="applied" && json!(r)["origin"]=="modelEstimate"));}
    else {assert_eq!(std::fs::read(&path).unwrap(),bytes,"an explicitly invalid identifier must cause no media mutation");}
}

#[tokio::test]
async fn hosted_routing_repair_emits_the_real_native_reference_projection_contract() {
    let root=crate::commands::auto_tag::tests::temp_root();let album=root.join("Arlen Lake/Glass Harbour");let queue=WriteQueue::default();
    let title="Glass Harbour (Rowan Vale & North Cape Remix)";
    let path=super::super::paired_tests::make_track(&queue,&album,title,"Glass Harbour","Arlen Lake",4,false).await;
    let (groups,_)=inventory(&album,&queue).unwrap();let mut request=build_lookup_request(&album).unwrap();
    request.tracks[0].source=Some(groups[0].tracks[0].bound.clone());
    let mut body=review_repair_release(&["Rowan Vale","North Cape"]);body["tracklist"][0]["duration"]=json!("0:04");
    let candidate=review_repair_candidate(body,"42").await;
    let bound=&groups[0].tracks[0].bound;let local=target(bound,title,"Glass Harbour","Arlen Lake",4.0);
    let mut context=catalog_context(&local,&candidate).unwrap();
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let pointer=retain_candidate(&candidate,&cache).unwrap();
    context.source["cacheKey"]=pointer["cacheKey"].clone();context.source["documentCache"]=pointer["documentCache"].clone();
    let mut scope=estimate_scope::Scope::default();scope.add_version_genres(&[context]);
    let mut program=json!({"provider":"kuwo","releaseId":"1234","year":"2016",
        "localBindings":[{"track":0,"inputSha256":bound.content_sha256(),"sourceRowId":"987","title":title,
            "date":"2016-01-17","proof":"ordered_credits_duration_mpeg_asset_and_artwork"}]});
    assert!(bind_year_context(&mut program["localBindings"][0],bound,"2016",OrdinaryYearKind::DistributorAsset,
        json!({"provider":"kuwo","releaseId":"1234","sourceRowId":"987","date":"2016-01-17"}),
        json!({"native":"test_validated_asset"}),&cache));
    scope.add_ordinary_year_contexts(&groups,&request,&[json!({"stage":"album_first_source_context","program":program})],&cache);
    let public=scope.public();
    let genre=public.iter().find(|r|r["field"]=="genre").unwrap();let year=public.iter().find(|r|r["field"]=="year").unwrap();
    let answer:Recommendation=serde_json::from_value(json!({"discOrder":[],
        "trackGenres":[{"track":0,"genre":"Electronic","ref":genre["ref"]}],
        "trackYears":[{"track":0,"year":"2016","interpretation":"program","basis":"Fictional source programme for projection only","ref":year["ref"]}]})).unwrap();
    let decisions=scope.validate(&answer,Some("Glass Harbour"),&groups);
    let native_genre=&decisions[&(0,Field::Genre)].receipt;let native_year=&decisions[&(0,Field::Year)].receipt;
    assert_eq!(native_genre["reason"],"accepted");assert_eq!(native_year["reason"],"accepted");
    assert_eq!(native_genre["source"]["title"],title);assert!(genre["source"].get("title").is_none());
    assert_eq!(native_genre["source"]["seconds"],"0:04");assert!(genre["source"].get("seconds").is_none());
    assert!(genre.get("interpretations").is_none(),"an empty interpretation list is omitted by the actual Reference::public serializer");
    assert_eq!(year["interpretations"],json!(["program"]));assert!(year["source"].get("title").is_none());
    assert!(year["source"].get("sourceReceipts").is_none(),"native null source members are omitted from public references");
    println!("RUST_REFERENCE_PUBLIC_CONTRACT {}",json!({"fixtureScope":"fictional_metadata_projection_only_not_upstream_truth",
        "genre":{"nativeDecision":native_genre,"publicReference":genre},"program":{"nativeDecision":native_year,"publicReference":year}}));
    assert_eq!(read_track_metadata_without_lyrics(&path).unwrap().genre,None,"projection fixtures do not apply a tag");
}

#[tokio::test]
async fn terminal_failure_repair_public_metadata_get_identifies_the_application() {
    use std::io::{Read,Write};
    let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let base=format!("http://{}",listener.local_addr().unwrap());
    let server=std::thread::spawn(move || {
        let (mut stream,_)=listener.accept().unwrap();stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let mut data=Vec::new();
        while !data.windows(4).any(|w|w==b"\r\n\r\n") {
            let mut chunk=[0u8;2048];let n=stream.read(&mut chunk).unwrap();assert!(n>0 && data.len()+n<=16384);data.extend_from_slice(&chunk[..n]);
        }
        let request=String::from_utf8(data).unwrap();
        let identifying=request.to_ascii_lowercase().lines().any(|line|line.starts_with("user-agent: soundrobe/"));
        let status=if identifying{"200 OK"}else{"403 Forbidden"};let body="<html>metadata source</html>";
        write!(stream,"HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();request
    });
    let http=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(std::time::Duration::from_secs(4)).build().unwrap();
    let fetched=fetch(&http,&reqwest::Url::parse(&base).unwrap()).await;
    let request=server.join().unwrap();
    assert!(fetched.is_ok(),"the native bounded GET must identify Soundrobe: the actual source returns403 for an empty agent and200 for an identifying app agent");
    assert!(request.to_ascii_lowercase().contains("user-agent: soundrobe/"));
}

#[tokio::test]
async fn http_rate_control_repair_real429_preserves_cooldown_and_defers_same_origin_without_a_write() {
    http_rate_control_case(None).await;
}
#[tokio::test]
async fn http_rate_control_repair_service_aliases_share_the_same_cooldown() {
    http_rate_control_case(Some(false)).await;
    http_rate_control_case(Some(true)).await;
}
async fn http_rate_control_case(first_www: Option<bool>) {
    use std::io::Write;
    let root=crate::commands::auto_tag::tests::temp_root();let album=root.join("Arlen Lake/Glass Harbour");let queue=WriteQueue::default();
    let path=super::super::paired_tests::make_track(&queue,&album,"Glass Harbour (Rowan Vale Dub)","Glass Harbour","Arlen Lake",4,false).await;
    crate::commands::mutations::write_track_queued(&queue,path.clone(),serde_json::from_value(json!({
        "albumArtist":"Arlen Lake","artists":["Arlen Lake"],"trackNumber":1,"discNumber":1,"year":"2009"
    })).unwrap()).await.unwrap();
    let bytes=std::fs::read(&path).unwrap();let audio=crate::commands::mutations::track_payload_digest(&path).unwrap();
    let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();listener.set_nonblocking(true).unwrap();let base=format!("http://{}",listener.local_addr().unwrap());
    let hosts=match first_www {Some(true)=>["www.borderlinemusic.com","www.borderlinemusic.com","borderlinemusic.com"],
        Some(false)=>["borderlinemusic.com","borderlinemusic.com","www.borderlinemusic.com"],None=>["borderlinemusic.com";3]};
    let urls=["one","two","three"].into_iter().zip(hosts).map(|(slug,host)|format!("https://{host}/products/{slug}")).collect::<Vec<_>>();
    let discovery_urls=urls.clone();
    let (stop,stopped)=std::sync::mpsc::channel::<()>();
    let server=std::thread::spawn(move || {
        let mut requests=Vec::new();
        loop {
            if matches!(stopped.try_recv(),Err(std::sync::mpsc::TryRecvError::Disconnected)){break;}
            match listener.accept() {
                Ok((mut stream,_))=>{
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    let request=crate::commands::auto_tag::tests::read_http_request(&mut stream);
                    let (status,headers,body)=if request.starts_with("GET /source/") {
                        ("429 Too Many Requests","Content-Type: text/html\r\nRetry-After: 60\r\n","<html>Too many requests</html>".to_owned())
                    }else if request.starts_with("POST /v1/chat/completions ") {
                        let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                        let answer=match envelope["response_format"]["json_schema"]["name"].as_str().unwrap() {
                            "AlbumFirstGenreDiscovery"=>json!({"leads":discovery_urls.iter().map(|url|json!({"track":0,
                                "url":url,"headingQuote":"Arlen Lake - Glass Harbour",
                                "rowQuote":"Rowan Vale Club Dub - 0:04","programQuote":"DJ service remix programme"})).collect::<Vec<_>>()}),
                            "AlbumFirstFallback"=>json!({"candidate":null,"selectionReason":null,"genre":"Pop","year":null,"discOrder":[],
                                "albumCredit":null,"trackYears":[],"trackGenres":[{"track":0,"genre":"Pop","ref":null}]}),
                            other=>panic!("unexpected scripted completion {other}"),
                        };
                        ("200 OK","Content-Type: application/json\r\n",json!({"choices":[{"message":{"content":answer.to_string()}}]}).to_string())
                    }else{("200 OK","Content-Type: application/json\r\n",json!({"count":0,"artists":[],"recordings":[],"releases":[],"results":[],"pagination":{"items":0,"pages":0}}).to_string())};
                    write!(stream,"HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();requests.push(request);
                },
                Err(error) if error.kind()==std::io::ErrorKind::WouldBlock=>std::thread::sleep(Duration::from_millis(2)),
                Err(error)=>panic!("fixture accept {error}"),
            }
        }
        requests
    });
    let replay=urls.into_iter().enumerate().map(|(index,url)|(url,
        reqwest::Url::parse(&format!("{base}/source/{index}")).unwrap())).collect();
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let result=HTTP_REPLAY.scope(replay,resolve_and_apply_album(&album,&AutoTagConfig{album_first_fallback:true,remote_lookup_enabled:Some(true),
        discogs_enabled:Some(false),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
        llm_model:Some("scripted/album-first:online".into()),..Default::default()},
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},&AtomicBool::new(false),|_,_|{},|_,_,_|{})).await;
    drop(stop);let requests=server.join().unwrap();let result=result.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(),bytes,"a blocked source must preserve all tags and bytes; parent Pop cannot replace missing same-version evidence");
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),audio);
    assert!(!result.field_review.iter().any(|row|row.field==Field::Genre && row.status=="applied"));
    let attempts=result.diagnostics.iter().find(|row|row["stage"]=="album_first_model").unwrap()["genreContextDiscovery"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(),3);
    let expected_fetches=1;
    assert_eq!((attempts[0]["httpStatus"].clone(),attempts[0]["retryAfterSeconds"].clone(),
        requests.iter().filter(|r|r.starts_with("GET /source/")).count()),(json!(429),json!(60),expected_fetches),
        "the real429 status/cooldown must remain visible and prevent additional same-origin fetches");
    assert_eq!(attempts[0]["reason"],"rate_limited");
    for attempt in &attempts[1..] {
        assert_eq!(attempt["status"],"deferred");assert_eq!(attempt["reason"],"origin_rate_limited");
        assert_eq!(attempt["retryAfterSeconds"],60);assert_eq!(attempt["deferralScope"],"current_batch");
        assert!(attempt.get("httpStatus").is_none(),"a deferred lead has not received a response");
    }
    assert_eq!(requests.iter().filter(|r|r.starts_with("GET /source/")).count(),expected_fetches,"Retry-After forbids fetching later leads from the same origin in this bounded batch");
    assert!(attempts.iter().all(|row|row.get("cacheKey").is_none() && row.get("source").is_none()),"rate-limit pages never become retained metadata proof");
}

#[tokio::test]
async fn http_rate_control_repair_other_http_failures_and_timeouts_remain_distinct() {
    use std::io::Write;
    for status in [403,503,429] {
        let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let url=reqwest::Url::parse(&format!("http://{}",listener.local_addr().unwrap())).unwrap();
        let server=std::thread::spawn(move || {
            let(mut stream,_)=listener.accept().unwrap();crate::commands::auto_tag::tests::read_http_request(&mut stream);
            write!(stream,"HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let http=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(1)).build().unwrap();
        let (reason,observed,hint)=fetch(&http,&url).await.unwrap_err();server.join().unwrap();
        assert_eq!(observed,Some(status));assert_eq!(hint,None,"absent Retry-After may not become an invented cooldown");
        assert_eq!(reason,if status==429{"rate_limited"}else{"http_error"});
    }
    let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let url=reqwest::Url::parse(&format!("http://{}",listener.local_addr().unwrap())).unwrap();
    let server=std::thread::spawn(move || {let(mut stream,_)=listener.accept().unwrap();crate::commands::auto_tag::tests::read_http_request(&mut stream);
        std::thread::sleep(Duration::from_millis(300));let _=stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");});
    let http=reqwest::Client::builder().no_proxy().timeout(Duration::from_millis(100)).build().unwrap();
    assert_eq!(fetch(&http,&url).await.unwrap_err(),("timeout",None,None),"timeout is unavailable acquisition, not a catalog no-match or HTTP429");server.join().unwrap();
}


// Fictional metadata tests acquisition and native writes, not upstream truth.
#[tokio::test]
async fn archive_recovery_ordinary_binds_exact_capture_and_keeps_original_source_failure() {
    archive_recovery_ordinary("valid").await;
}
#[tokio::test]
async fn archive_recovery_ordinary_acquires_unique_archived_programme_without_claiming_unfetched_packaging() {
    archive_recovery_ordinary("archive_programme").await;
}
#[tokio::test]
async fn archive_recovery_ordinary_holds_unbound_or_unavailable_archival_evidence() {
    for case in ["wrong_original","future","invalid_date","no_index","index_failure","source_failure",
        "club_mix","remixer","reggae","duplicate","duplicate_programme","other_programme"] { archive_recovery_ordinary(case).await; }
}
async fn archive_recovery_ordinary(case: &str) {
    use std::io::Write;
    let root=crate::commands::auto_tag::tests::temp_root();let album=root.join("Arlen Lake/Glass Harbour");let queue=WriteQueue::default();
    let path=super::super::paired_tests::make_track(&queue,&album,"Glass Harbour (Rowan Vale & North Cape Dub)","Glass Harbour","Arlen Lake",4,false).await;
    crate::commands::mutations::write_track_queued(&queue,path.clone(),serde_json::from_value(json!({
        "albumArtist":"Arlen Lake","artists":["Arlen Lake"],"trackNumber":1,"discNumber":1,"year":"2009","comment":"Keep unrelated metadata"
    })).unwrap()).await.unwrap();
    let sidecar=album.join("local-receipt.txt");std::fs::write(&sidecar,b"Keep local programme receipt").unwrap();
    let before=read_track_metadata_without_lyrics(&path).unwrap();let bytes=std::fs::read(&path).unwrap();
    let audio=crate::commands::mutations::track_payload_digest(&path).unwrap();
    let original="https://borderlinemusic.com/products/independent-fixture";
    let timestamp=match case {"future"=>"29990101000000","invalid_date"=>"20250230010547",_=>"20250122010547"};
    let capture=format!("https://web.archive.org/web/{timestamp}id_/{original}");
    let mut index=reqwest::Url::parse("https://web.archive.org/cdx/search/cdx").unwrap();
    index.query_pairs_mut().extend_pairs([("url",original),("matchType","exact"),("output","json"),
        ("fl","timestamp,original,mimetype,statuscode,digest"),("filter","statuscode:200"),("filter","mimetype:text/html"),("limit","-1"),("gzip","false")]);
    let mut html=include_str!("../../../test/fixtures/tauri/version-genre/independent-product.html").replace("6:11","0:04");
    match case {
        "club_mix"=>html=html.replace("North Cape Club Dub","North Cape Club Mix"),
        "remixer"=>html=html.replace("North Cape Club Dub","Other Person Club Dub"),
        "reggae"=>html=html.replace("Compiled and printed via DJ Service.","Reggae dub programme."),
        "duplicate"=>html.push_str("<p>Rowan Vale &amp; North Cape Club Dub - 0:04</p>"),
        "duplicate_programme"=>html.push_str("<p>Second DJ service CD with remixes.</p>"),
        "other_programme"=>html=html.replace("Import DJ service CD with remixes.","Ordinary retail CD."),_=>{}
    }
    let sha1=ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY,html.as_bytes());
    let alphabet=b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";let mut cdx_digest=String::new();let mut bits=0u32;let mut count=0;
    for byte in sha1.as_ref() { bits=(bits<<8)|u32::from(*byte);count+=8;
        while count>=5 {count-=5;cdx_digest.push(alphabet[((bits>>count)&31) as usize] as char);}
    }
    let index_body=if case=="no_index"{json!([])}else{json!([["timestamp","original","mimetype","statuscode","digest"],
        [timestamp,if case=="wrong_original"{"https://borderlinemusic.com/products/another-program"}else{original},"text/html","200",cdx_digest]])};
    let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();listener.set_nonblocking(true).unwrap();let base=format!("http://{}",listener.local_addr().unwrap());
    let (stop,stopped)=std::sync::mpsc::channel::<()>();let fixture_case=case.to_owned();
    let server=std::thread::spawn(move || {
        let mut requests=Vec::new();
        loop {
            if matches!(stopped.try_recv(),Err(std::sync::mpsc::TryRecvError::Disconnected)){break;}
            let (mut stream,_)=match listener.accept(){Ok(s)=>s,Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>{
                std::thread::sleep(Duration::from_millis(2));continue;},Err(e)=>panic!("fixture accept {e}")};
            stream.set_nonblocking(false).unwrap();stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let request=crate::commands::auto_tag::tests::read_http_request(&mut stream);
            let (status,headers,body)=if request.starts_with("GET /source/primary ") {
                ("429 Too Many Requests","Content-Type: text/html\r\nRetry-After: 60\r\n","rate limited".into())
            }else if request.starts_with("GET /source/index ") {
                (if fixture_case=="index_failure"{"503 Unavailable"}else{"200 OK"},"Content-Type: application/json\r\n",index_body.to_string())
            }else if request.starts_with("GET /source/capture ") {
                (if fixture_case=="source_failure"{"503 Unavailable"}else{"200 OK"},"Content-Type: text/html\r\n",html.clone())
            }else if request.starts_with("POST /v1/chat/completions ") {
                let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                let answer=match envelope["response_format"]["json_schema"]["name"].as_str().unwrap() {
                    "AlbumFirstGenreDiscovery"=>json!({"leads":[{"track":0,"url":original,
                        "headingQuote":"Arlen Lake - Glass Harbour - Remix CD Single","rowQuote":"Rowan Vale & North Cape Club Dub - 0:04",
                        "programQuote":if fixture_case=="archive_programme"{"Import DJ service CD with remixes. Compiled and printed via DJ Service. Housed in a slim case with cover art."}else{"Import DJ service CD with remixes."}}]}),
                    "AlbumFirstFallback"=>{
                        let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
                        let reference=packet["estimateReferences"].as_array().into_iter().flatten().find(|r|r["track"]==0 && r["field"]=="genre");
                        json!({"candidate":null,"selectionReason":null,"genre":null,"year":null,"discOrder":[],"albumCredit":null,"trackYears":[],
                            "trackGenres":[{"track":0,"genre":reference.map(|_|"Electronic"),"ref":reference.map(|r|r["ref"].clone())}]})
                    },other=>panic!("unexpected completion {other}"),
                };
                ("200 OK","Content-Type: application/json\r\n",json!({"choices":[{"message":{"content":answer.to_string()}}]}).to_string())
            }else{("200 OK","Content-Type: application/json\r\n",json!({"count":0,"artists":[],"recordings":[],"releases":[],"results":[],"pagination":{"items":0,"pages":0}}).to_string())};
            write!(stream,"HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();requests.push(request);
        }
        requests
    });
    let replay=[(original.to_owned(),"primary"),(index.to_string(),"index"),(capture.clone(),"capture")].into_iter()
        .map(|(url,route)|(url,reqwest::Url::parse(&format!("{base}/source/{route}")).unwrap())).collect();
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let result=HTTP_REPLAY.scope(replay,resolve_and_apply_album(&album,&AutoTagConfig{album_first_fallback:true,remote_lookup_enabled:Some(true),
        discogs_enabled:Some(false),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),
        llm_model:Some("scripted/album-first:online".into()),..Default::default()},
        AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},&AtomicBool::new(false),|_,_|{},|_,_,_|{})).await;
    drop(stop);let requests=server.join().unwrap();let result=result.unwrap();let after=read_track_metadata_without_lyrics(&path).unwrap();
    let success=matches!(case,"valid"|"archive_programme");
    assert_eq!(after.genre.as_deref(),if success{Some("Electronic")}else{None},"archival source must authorize only the exact compatible classification: {case}; {:?}",result.diagnostics);
    let mut all_before=json!(before);let mut all_after=json!(after);
    for metadata in [&mut all_before,&mut all_after] { for field in ["genre","sizeBytes","bitrate"] { metadata.as_object_mut().unwrap().remove(field); } }
    assert_eq!(all_after,all_before,"all unrelated decoded metadata must survive: {case}");
    assert_eq!(std::fs::read(&sidecar).unwrap(),b"Keep local programme receipt");
    assert_eq!(after.artist,before.artist);assert_eq!(after.artists,before.artists);assert_eq!(after.year,before.year);assert_eq!(after.album_artist,before.album_artist);
    assert_eq!(after.track_number,before.track_number);assert_eq!(after.disc_number,before.disc_number);assert_eq!(after.comment,before.comment);
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),audio);
    if !success {assert_eq!(std::fs::read(&path).unwrap(),bytes,"held archival evidence must not mutate bytes: {case}");}
    let attempts=result.diagnostics.iter().find(|row|row["stage"]=="album_first_model").unwrap()["genreContextDiscovery"]["attempts"].as_array().unwrap();
    assert_eq!(attempts[0]["httpStatus"],429);assert_eq!(attempts[0]["retryAfterSeconds"],60);
    assert_eq!(requests.iter().filter(|r|r.starts_with("GET /source/primary ")).count(),1,"never retry a live429");
    assert_eq!(requests.iter().filter(|r|r.starts_with("GET /source/index ")).count(),1);
    let expect_capture=!["wrong_original","future","invalid_date","no_index","index_failure"].contains(&case);
    assert_eq!(requests.iter().filter(|r|r.starts_with("GET /source/capture ")).count(),usize::from(expect_capture));
    if success {
        let attempt=&attempts[0];assert_eq!(attempt["archive"]["status"],"validated");assert_eq!(attempt["source"]["url"],capture);
        let receipt=cache.release_detail(DOCUMENT_CACHE,attempt["cacheKey"].as_str().unwrap()).unwrap();
        assert_eq!(receipt["originalProductUrl"],original);assert_eq!(receipt["captureTimestamp"],timestamp);
        assert_eq!(receipt["archiveIndex"]["httpStatus"],200);assert_eq!(receipt["archiveIndex"]["requestedUrl"],index.as_str());
        assert_eq!(receipt["archiveIndex"]["responseSha256"],format!("{:x}",Sha256::digest(receipt["archiveIndex"]["json"].as_str().unwrap().as_bytes())));
        assert_eq!(attempt["archive"]["programmeQuoteDiffers"],case=="archive_programme");
        assert_eq!(attempt["archive"]["programmeBinding"],"unique_visible_dj_remix_programme");
        assert!(attempt["archive"]["requestedProgrammeQuote"].as_str().is_some());
        assert_eq!(receipt["requestedUrl"],capture);assert_eq!(receipt["finalUrl"],capture);assert_eq!(receipt["httpStatus"],200);
        assert_eq!(receipt["bodySha256"],format!("{:x}",Sha256::digest(receipt["html"].as_str().unwrap().as_bytes())));
        assert!(result.field_review.iter().any(|r|r.field==Field::Genre && r.status=="applied" && json!(r)["origin"]=="modelEstimate"));
    }
    println!("ARCHIVE_ORDINARY_CASE {}",json!({"case":case,"genre":after.genre,"audioPreserved":true,"attempts":attempts,
        "primaryRequests":1,"indexRequests":1,"captureRequests":usize::from(expect_capture)}));
}

#[test]
fn archive_recovery_index_rejects_unrelated_rows_or_invalid_capture_metadata() {
    let original=allowed_url(&lead().url).unwrap();
    let valid=json!([["timestamp","original","mimetype","statuscode","digest"],
        ["20250122010547",original.as_str(),"text/html","200","ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"]]);
    assert_eq!(archive_capture(&original,&valid.to_string()).unwrap().0.as_str(),
        format!("https://web.archive.org/web/20250122010547id_/{original}"));
    for (column,value) in [(0,"2025012201054"),(0,"2025012201054x"),(0,"20250230010547"),(0,"29990101000000"),
        (1,"https://borderlinemusic.com/products/other"),(1,"http://borderlinemusic.com/products/independent-fixture"),
        (1,"https://BORDERLINEMUSIC.com/products/independent-fixture"),(2,"application/json"),(3,"302"),(4,"-"),(4,"malformed")] {
        let mut row=valid.clone();row[1][column]=json!(value);
        assert!(archive_capture(&original,&row.to_string()).is_err(),"capture metadata must bind exactly: column{column}/{value}");
    }
    for invalid in [json!([]),json!([valid[0]]),json!([valid[0],valid[1],valid[1]]),json!({"url":"https://web.archive.org/web/20250122010547id_/invented"})] {
        assert!(archive_capture(&original,&invalid.to_string()).is_err(),"only a single exact CDX capture is eligible");
    }
}

#[tokio::test]
async fn archive_recovery_transport_enforces_response_type_size_and_redirect_boundaries() {
    use std::io::Write;
    for (headers,body,reason) in [
        ("Content-Type: text/html\r\n","[]","unexpected_content_type"),
        ("Content-Type: application/json\r\n","oversize","body_too_large"),
        ("Content-Type: application/json\r\nLocation: http://127.0.0.1:1/forbidden\r\n","redirect","http_error")
    ] {
        let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let url=reqwest::Url::parse(&format!("http://{}",listener.local_addr().unwrap())).unwrap();
        let server=std::thread::spawn(move || {
            let(mut stream,_)=listener.accept().unwrap();crate::commands::auto_tag::tests::read_http_request(&mut stream);
            let status=if body=="redirect"{"302 Found"}else{"200 OK"};
            write!(stream,"HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        let http=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        assert_eq!(fetch_bounded(&http,&url,"application/json",3,Some(Duration::from_secs(1))).await.unwrap_err().0,reason);
        server.join().unwrap();
    }
}

#[tokio::test]
async fn archive_recovery_shares_one_exact_document_across_local_tracks() {
    use std::io::Write;
    let root=crate::commands::auto_tag::tests::temp_root();let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let bound=binding();
    let second_path=root.join("second.bin");std::fs::write(&second_path,b"second independent source").unwrap();let second=RecordingSource::capture(&second_path).unwrap();
    let a=target(&bound,"Glass Harbour (Rowan Vale & North Cape Dub)","Glass Harbour","Arlen Lake",370.678);
    let mut b=target(&second,a.title,"Glass Harbour","Arlen Lake",370.678);b.track=1;
    let original=allowed_url(&lead().url).unwrap();let index=archive_index_url(&original);
    let raw=json!([["timestamp","original","mimetype","statuscode","digest"],
        ["20250122010547",original.as_str(),"text/html","200","PLIYGNSV4DIN5TYBFEDXPT6JJQURCDL2"]]).to_string();
    let capture=archive_capture(&original,&raw).unwrap().0;
    let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();listener.set_nonblocking(true).unwrap();let base=format!("http://{}",listener.local_addr().unwrap());
    let (stop,stopped)=std::sync::mpsc::channel::<()>();
    let server=std::thread::spawn(move || {
        let mut requests=Vec::new();
        while !matches!(stopped.try_recv(),Err(std::sync::mpsc::TryRecvError::Disconnected)) {
            let (mut stream,_)=match listener.accept(){Ok(s)=>s,Err(e) if e.kind()==std::io::ErrorKind::WouldBlock=>{
                std::thread::sleep(Duration::from_millis(2));continue;},Err(e)=>panic!("fixture accept {e}")};
            stream.set_nonblocking(false).unwrap();stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let request=crate::commands::auto_tag::tests::read_http_request(&mut stream);
            let (status,mime,body)=if request.starts_with("GET /primary "){("429 Too Many Requests","text/html","limited".to_owned())}
                else if request.starts_with("GET /index "){("200 OK","application/json",raw.clone())}
                else{("200 OK","text/html",include_str!("../../../test/fixtures/tauri/version-genre/independent-product.html").into())};
            write!(stream,"HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();requests.push(request);
        }
        requests
    });
    let (model,model_stop,model_server)=crate::commands::auto_tag::collection_tests::review_fixture_server(|_|("200 OK".into(),
        json!({"choices":[{"message":{"content":json!({"leads":([0,1].into_iter().map(|track|json!({"track":track,
            "url":lead().url,"headingQuote":lead().heading_quote,"rowQuote":lead().row_quote,"programQuote":lead().program_quote})).collect::<Vec<_>>())}).to_string()}}]}).to_string()));
    let client=tag_correction_client(&AutoTagConfig{remote_lookup_enabled:Some(true),llm_api_key:Some("test-only".into()),
        llm_base_url:Some(format!("{model}/v1")),llm_provider:Some("openai".into()),llm_model:Some("scripted/album-first:online".into()),..Default::default()},2).unwrap();
    let replay=[(original,"primary"),(index,"index"),(capture,"capture")].into_iter()
        .map(|(url,route)|(url.to_string(),reqwest::Url::parse(&format!("{base}/{route}")).unwrap())).collect();
    let evidence=HTTP_REPLAY.scope(replay,discover(&client,&[a,b],&cache,&AtomicBool::new(false))).await;
    drop(stop);let requests=server.join().unwrap();drop(model_stop);model_server.join().unwrap();
    assert_eq!(evidence.contexts.len(),2,"one exact fetched programme can bind two independently captured local files");
    assert_eq!(requests.len(),3,"one primary, one index and one capture per exact original URL, even for multiple target tracks");
    assert_ne!(evidence.contexts[0].bound.content_sha256(),evidence.contexts[1].bound.content_sha256());
}

#[tokio::test]
async fn archive_recovery_cancellation_prevents_index_and_capture_requests() {
    let root=crate::commands::auto_tag::tests::temp_root();let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let original=allowed_url(&lead().url).unwrap();let mut diagnostic=json!({"status":"held"});
    let http=reqwest::Client::new();
    let result=HTTP_REPLAY.scope(BTreeMap::new(),archived_document(&http,&original,&cache,&AtomicBool::new(true),&mut diagnostic)).await;
    assert!(result.is_none());assert_eq!(diagnostic["reason"],"cancelled");
    assert!(diagnostic.get("indexHttpStatus").is_none());assert!(diagnostic.get("httpStatus").is_none());
}

#[test]
fn quality_four_parenthesized_album_caption_keeps_the_named_dub_target() {
    let parsed=version("Single Ladies (Put A Ring On It Escape & Dom Capello Dub)",Some("Single Ladies (Put A Ring On It)")).unwrap();
    assert_eq!(parsed.base,"single ladies put a ring on it");
    assert_eq!(parsed.names,vec!["escape","dom","capello"]);
    assert_eq!(parsed.caption,"escape dom capello dub");
    let bound=binding();let actual=target(&bound,"Single Ladies (Put A Ring On It Escape & Dom Capello Dub)","Single Ladies (Put A Ring On It)","Beyoncé",370.678);
    assert!(same_version(&actual,"Escape & Dom Capello Club Dub",None));
    assert!(!same_version(&actual,"Escape & Dom Capello Club Mix",None));
    assert!(!same_version(&actual,"Other Person Club Dub",None));
    let independent=version("The Road (At Dawn Rowan Vale & North Cape Dub)",Some("The Road (At Dawn)")).unwrap();
    assert_eq!(independent.base,"the road at dawn");assert_eq!(independent.names,vec!["rowan","vale","north","cape"]);
}

#[tokio::test]
async fn quality_four_non_online_model_still_acquires_exact_discogs_arrangement_context() {
    quality_four_catalog_case("valid").await;
}

#[tokio::test]
async fn quality_four_catalog_no_match_failure_disable_and_cancel_are_distinct_without_forbidding_estimates() {
    for case in ["no_match","failed","disabled","cancelled"] { quality_four_catalog_case(case).await; }
}

async fn quality_four_catalog_case(case: &str) {
    let root=crate::commands::auto_tag::tests::temp_root();let album=root.join("Glass Harbour");std::fs::create_dir_all(&album).unwrap();
    let queue=WriteQueue::default();
    super::super::paired_tests::make_track(&queue,&album,"Glass Harbour (Rowan Vale & North Cape Remix)","Glass Harbour","Arlen Lake",4,false).await;
    let name=case.to_owned();
    let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |request| {
        if request.starts_with("POST /v1/chat/completions ") {
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(envelope["response_format"]["json_schema"]["name"],"AlbumFirstGenreDiscovery");
            assert_eq!(envelope["model"],"configured/deepseek");
            assert!(envelope.get("plugins").is_none());
            return ("200 OK".into(),json!({"choices":[{"message":{"content":"{\"leads\":[]}"}}]}).to_string());
        }
        if name=="failed" {return ("429 Too Many Requests".into(),"rate limited".into());}
        let body=if request.starts_with("GET /database/search?") {
            if name=="no_match"{json!({"pagination":{"items":0,"pages":0},"results":[]})}else{json!({"pagination":{"items":1,"pages":1},"results":[{"id":42,"title":"Arlen Lake - Glass Harbour","type":"release"}]})}
        }else if request.starts_with("GET /releases/42 ") {
            let mut body=review_repair_release(&["Rowan Vale","North Cape"]);body["tracklist"][0]["duration"]=json!("0:04");body
        }else {panic!("offline acquisition must only use deterministic Discogs tools: {request}")};
        ("200 OK".into(),body.to_string())
    });
    let providers=ProviderState::at(ProviderState::new().http(),&base,&base);
    let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let config=AutoTagConfig{remote_lookup_enabled:Some(true),discogs_enabled:Some(case!="disabled"),llm_api_key:Some("test-only".into()),
        llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("configured/deepseek".into()),..Default::default()};
    let client=tag_correction_client(&config,1).unwrap();assert!(client.online_model_base().is_none());
    let album=album.canonicalize().unwrap();
    let (groups,_)=inventory(&album,&queue).unwrap();let (_,mut request)=lookup(&album,&queue).unwrap();
    for (local,track) in request.tracks.iter_mut().zip(groups.iter().flat_map(|group|&group.tracks)) { local.source=Some(track.bound.clone()); }
    assert_eq!(targets(&groups,&request,&BTreeMap::new()).len(),1,"test target must actually enter acquisition: data={} request={}",json!(groups[0].tracks[0].data),json!(request));
    let services=AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")};
    let found=gather(&client,&groups,&request,&[],&config,&services,&AtomicBool::new(case=="cancelled"),&BTreeMap::new(),&BTreeSet::new()).await;
    drop(stop);let requests=server.join().unwrap();
    assert!(found.held.is_empty(),"a bounded no-match or failure cannot revoke authorized contextual genre estimates");
    if case!="valid" {
        assert!(found.contexts.is_empty());
        assert_eq!(found.diagnostic["unresolvedTracks"],json!([0]),"acquisition failures remain visible even without a hosted-search hold");
        assert_eq!(found.diagnostic["publicDiscovery"],if case=="cancelled"{"cancelled"}else{"base_model_url_leads_fetched_independently"});
        if case=="cancelled" {assert!(requests.is_empty());}
        else {assert_eq!(requests.iter().filter(|r|r.starts_with("POST /v1/chat/completions ")).count(),1);}
        if case=="disabled" {assert_eq!(requests.len(),1,"disabled Discogs must not receive provider requests");}
        let attempts=found.diagnostic["providerAttempts"].as_array().unwrap();
        if case=="no_match" {assert_eq!(attempts[0]["status"],"no_match");}
        if case=="failed" {assert_eq!(attempts[0]["status"],"unavailable");assert!(attempts[0]["reason"].as_str().is_some());}
        return;
    }
    assert_eq!(requests.len(),2,"one bounded search and one detail");
    assert_eq!(found.contexts.len(),1,"catalog acquisition cannot depend on a hosted web-search suffix: {}",found.diagnostic);
    assert_eq!(found.contexts[0].values,vec!["Electronic"]);
}

#[tokio::test]
async fn quality_four_backing_style_reference_is_genre_only_private_and_guarded_by_raw_receipts() {
    for case in ["valid","raw_tamper","other_row","preview_mismatch","wrong_credit","duration","wrong_response_url","wrong_input_sha","stale"] {
        let root=crate::commands::auto_tag::tests::temp_root();let album=root.join("Glass Harbour");let queue=WriteQueue::default();
        let path=super::super::paired_tests::make_track(&queue,&album,"Glass Harbour (Official Instrumental with Background Vocals)","Glass Harbour","Arlen Lake",4,false).await;
        let album=album.canonicalize().unwrap();let (groups,_)=inventory(&album,&queue).unwrap();let (_,mut request)=lookup(&album,&queue).unwrap();
        request.tracks[0].source=Some(groups[0].tracks[0].bound.clone());
        let hash=groups[0].tracks[0].bound.content_sha256().to_owned();
        let preview="https://audio-ssl.itunes.apple.com/clip.m4a";
        let mut raw=json!({"results":[{"wrapperType":"track","kind":"song","trackId":2,"collectionId":1,
            "trackName":"Glass Harbour","artistName":"Arlen Lake","collectionName":"Sessions","trackTimeMillis":4000,
            "releaseDate":"2003-10-28T07:00:00Z","primaryGenreName":"Pop","previewUrl":preview}]});
        match case {"other_row"=>raw["results"][0]["trackId"]=json!(3),"wrong_credit"=>raw["results"][0]["artistName"]=json!("Other Singer"),
            "duration"=>raw["results"][0]["trackTimeMillis"]=json!(6500),_=>{}}
        let body=raw.to_string();let digest=format!("{:x}",Sha256::digest(body.as_bytes()));
        let request_url="https://itunes.apple.com/search?term=Glass+Harbour";
        let key=field_sources::source_cache_identity(request_url,&digest);
        let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let receipt=json!({"requestedUrl":request_url,"responseUrl":if case=="wrong_response_url"{"https://other.example/search"}else{request_url},
            "httpStatus":203,"responseSha256":digest,"responseBody":if case=="raw_tamper"{"tampered"}else{&body}});
        cache.set_release_detail("licensed-backing-style-catalog-v1",&key,&receipt).unwrap();
        let row=json!({"track":0,"provider":"apple","sourceId":"2","collectionId":"1","title":"Glass Harbour","performer":"Arlen Lake",
            "seconds":4.0,"program":"Sessions","genre":"Pop","scope":"underlying_backing_arrangement_style_preview_match","kind":"licensed-backing-style",
            "inputSha256":if case=="wrong_input_sha"{"stale"}else{&hash},"catalogReceipts":[{"cacheScope":"licensed-backing-style-catalog-v1","cacheKey":key,"responseSha256":digest}],
            "previewReceipt":{"requestedUrl":preview,"responseUrl":preview,"httpStatus":200,"bodyBytes":1000,"bodySha256":"a".repeat(64),
                "matched":case!="preview_mismatch","alignmentOffsetSeconds":0.0}});
        let providers=ProviderState::new().with_apple_catalog("https://itunes.apple.com");let services=AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")};
        let contexts=licensed_backing_contexts(&groups,&request,&[json!({"stage":"album_first_licensed_context","evidence":{"styleContexts":[row]}})],&services);
        if !["valid","stale"].contains(&case) { assert!(contexts.is_empty(),"unproven style must not enter model references: {case}");continue; }
        assert_eq!(contexts.len(),1);let public=json!(contexts[0].source);
        for private in ["inputSha256","previewReceipt","date","year","trackNumber","discNumber"] {assert!(public.get(private).is_none(),"private/local and date/position facts cannot enter style projection: {private}");}
        let mut scope=estimate_scope::Scope::default();scope.add_version_genres(&contexts);
        let response:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":"Pop","ref":0}]})).unwrap();
        let before=std::fs::read(&path).unwrap();let audio=crate::commands::mutations::track_payload_digest(&path).unwrap();
        if case=="stale" {std::fs::write(&path,b"changed after native evidence").unwrap();}
        let decisions=scope.validate(&response,None,&groups);
        assert!(decisions.keys().all(|(_,field)|*field==Field::Genre),"shared backing never supplies vocal dates or positions");
        if case=="stale" {assert_eq!(decisions[&(0,Field::Genre)].receipt["reason"],"stale_source");continue;}
        let value=decisions[&(0,Field::Genre)].value.clone().unwrap();
        let policy=PolicyValues::from([((path.file_name().unwrap().to_str().unwrap().to_owned(),Field::Genre),PolicyValue {
            input_sha256:hash,value:json!(value),origin:PolicyOrigin::ModelEstimate,source:"model:genre".into()})]);
        let result=fields::review_album_with_policy(&album,fields::FieldReviewRequest{apply:true,observations:vec![]},&policy,&queue,&AtomicBool::new(false)).await.unwrap();
        assert_eq!(result.written,1);let after=read_track_metadata_without_lyrics(&path).unwrap();assert_eq!(after.genre.as_deref(),Some("Pop"));
        assert_eq!(after.artist.as_deref(),Some("Arlen Lake"));assert_eq!(after.comment.as_deref(),Some("preserve sentinel"));
        assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),audio);assert_ne!(std::fs::read(&path).unwrap(),before);
    }
}

#[tokio::test]
async fn backing_style_leads_preserve_failed_preview_and_never_create_native_authority() {
    for case in ["valid","preview_unavailable","local_fingerprint_unavailable","other_version","credit_order","missing_guest","duration",
        "stale","wrong_input_sha","changed_attempt","track_index","raw_tamper","wrong_origin","missing_receipt","too_many_receipts",
        "oversize_receipt","missing_style","leaking_style","leaking_program","spoofed_mismatch","accepted_preview","ordinary_instrumental","existing_genre"] {
        let root=crate::commands::auto_tag::tests::temp_root();let album=root.join("Arlen Lake/Glass Harbour");let queue=WriteQueue::default();
        let title=if case=="ordinary_instrumental"{"Glass Harbour (Instrumental)"}else{"Glass Harbour (Official Instrumental with Background Vocals)"};
        let path=super::super::paired_tests::make_track(&queue,&album,title,"Glass Harbour","Arlen Lake & Mira Moss",4,false).await;
        if case=="existing_genre" {crate::commands::mutations::write_track_queued(&queue,path.clone(),serde_json::from_value(json!({"genre":"Instrumental"})).unwrap()).await.unwrap();}
        let (groups,_)=inventory(&album,&queue).unwrap();let (_,mut request)=lookup(&album,&queue).unwrap();
        request.tracks[0].source=Some(groups[0].tracks[0].bound.clone());
        let mut raw=json!({"results":[{"wrapperType":"track","kind":"song","trackId":2,"collectionId":1,"trackName":"Glass Harbour (feat. Mira Moss)",
            "artistName":"Arlen Lake","collectionName":"Night Sessions","trackTimeMillis":4000,"releaseDate":"2018-05-04T00:00:00Z",
            "primaryGenreName":"R&B/Soul","previewUrl":"https://audio-ssl.itunes.apple.com/clip.m4a"}]});
        match case {
            "other_version"=>raw["results"][0]["trackName"]=json!("Glass Harbour (Remix) (feat. Mira Moss)"),
            "credit_order"=>{raw["results"][0]["artistName"]=json!("Mira Moss");raw["results"][0]["trackName"]=json!("Glass Harbour (feat. Arlen Lake)");},
            "missing_guest"=>raw["results"][0]["trackName"]=json!("Glass Harbour"),
            "duration"=>raw["results"][0]["trackTimeMillis"]=json!(6500),
            "missing_style"=>raw["results"][0]["primaryGenreName"]=json!(""),
            "leaking_style"=>raw["results"][0]["primaryGenreName"]=json!("/Users/private/style.txt"),
            "leaking_program"=>raw["results"][0]["collectionName"]=json!("https://private.example/token"),
            "oversize_receipt"=>raw["padding"]=json!("x".repeat(2*1024*1024)),
            _=>{}
        }
        let body=raw.to_string();let digest=format!("{:x}",Sha256::digest(body.as_bytes()));let url="https://itunes.apple.com/search?term=Glass+Harbour";
        let key=field_sources::source_cache_identity(url,&digest);let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let receipt=json!({"requestedUrl":url,"responseUrl":if case=="wrong_origin"{"https://other.example/search"}else{url},"httpStatus":200,
            "responseSha256":digest,"responseBody":if case=="raw_tamper"{"tampered"}else{&body}});
        if case!="missing_receipt" {cache.set_release_detail("licensed-backing-style-catalog-v1",&key,&receipt).unwrap();}
        let raw_row=&raw["results"][0];
        let pointer=json!({"cacheScope":"licensed-backing-style-catalog-v1","cacheKey":key,"responseSha256":digest});
        let mut row=json!({"track":0,"provider":"apple","sourceId":"2","collectionId":"1","title":raw_row["trackName"],"performer":raw_row["artistName"],
            "seconds":raw_row["trackTimeMillis"].as_f64().unwrap()/1000.0,"program":raw_row["collectionName"],"genre":raw_row["primaryGenreName"],
            "scope":"underlying_backing_arrangement_style_preview_match","kind":"licensed-backing-style",
            "inputSha256":if case=="wrong_input_sha"{"stale"}else{groups[0].tracks[0].bound.content_sha256()},"catalogReceipts":if case=="too_many_receipts"{vec![pointer.clone();3]}else{vec![pointer]},
            "previewReceipt":{"matched":case=="spoofed_mismatch"||case=="accepted_preview"},
            "untrustedExtra":{"privatePath":"/Users/private/secret","year":"2099","discNumber":9}});
        let status=match case {"preview_unavailable"|"local_fingerprint_unavailable"=>{row["previewReceipt"]=Value::Null;case},"accepted_preview"=>"preview_match",_=>"preview_mismatch"};
        let check=json!({"status":status,"metadata":row});
        let diagnostic=json!({"stage":"album_first_licensed_context","evidence":{"contexts":[],"styleContexts":[],"attempts":[{
            "track":if case=="track_index"{1}else{0},"status":if case=="changed_attempt"{"source_changed"}else{"held"},"checks":vec![check;3]}]}});
        if case=="stale" {std::fs::write(&path,b"changed after catalog research").unwrap();}
        let providers=ProviderState::new().with_apple_catalog("https://itunes.apple.com");let services=AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")};
        let leads=licensed_backing_leads(&groups,&request,std::slice::from_ref(&diagnostic),&services);
        assert!(licensed_backing_contexts(&groups,&request,&[diagnostic],&services).is_empty(),"a held preview cannot become an accepted context: {case}");
        if !["valid","preview_unavailable","local_fingerprint_unavailable"].contains(&case) {assert!(leads.is_empty(),"incompatible, stale or unsafe evidence cannot become a lead: {case}: {leads:?}");continue;}
        assert_eq!(leads.len(),2,"only the existing first two checked rows may reach the model");
        assert_eq!(leads[0]["classification"],"R&B/Soul","independent artist/catalog style must remain actual data");
        assert_eq!(leads[0]["previewStatus"],status);assert_eq!(leads[0]["authority"],"unverified_metadata_only_genre_lead");
        assert_eq!(leads[0]["contextualGenreOnly"],true);
        let mut scope=estimate_scope::Scope::default();
        scope.hold_unavailable_version_genres(&[(0,&groups[0].tracks[0].bound)]);
        assert!(scope.public().is_empty(),"leads cannot create estimate references");
        for reference in [Value::Null,json!(0)] {
            let answer:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":"R&B/Soul","ref":reference}]})).unwrap();
            let decisions=scope.validate(&answer,None,&groups);
            assert!(decisions[&(0,Field::Genre)].value.is_none(),"an unverified lead cannot satisfy a reference-required field, even with a fabricated ref");
            assert!(decisions.keys().all(|(_,field)|*field==Field::Genre));
        }
        for private in ["inputSha256","responseSha256","catalogReceipts","previewReceipt","untrustedExtra","privatePath","year","discNumber","previewUrl"] {
            assert!(leads.iter().all(|lead|lead.get(private).is_none()),"allowlist must discard private/unrelated evidence: {private}");
        }
    }
}


// Fictional independent-artist metadata isolates acquisition, not catalogue truth.
fn competition_release(id: u64, homogeneous: bool, seconds: &str) -> Value {
    let remix=json!({"name":"Rowan Vale & North Cape","role":"Remix","tracks":""});
    let club=json!({"position":"A","type_":"track","title":"Glass Harbour (Rowan Vale & North Cape Club Mix)","duration":seconds});
    if homogeneous {
        json!({"id":id,"master_id":71,"title":"Glass Harbour (Dance Mixes)","year":2009,"genres":["Electronic"],"styles":["House"],
            "artists":[{"id":19,"name":"Arlen Lake"}],"extraartists":[remix],"tracklist":[club,
            {"position":"B","type_":"track","title":"Glass Harbour (Rowan Vale & North Cape Dub)","duration":"7:21"}]})
    } else {
        let mut club=club;club["extraartists"]=json!([remix]);
        json!({"id":id,"master_id":71,"title":"Glass Harbour","year":2009,"genres":["Hip Hop"],"styles":["Pop Rap"],
            "artists":[{"id":19,"name":"Arlen Lake"}],"tracklist":[
            {"position":"1","type_":"track","title":"Glass Harbour","duration":"3:28"},
            {"position":"2","type_":"track","title":"Glass Harbour (Featuring Guest)","duration":"3:47"},club]})
    }
}
#[tokio::test]
async fn version_competition_complete_release_remix_credit_binds_only_the_exact_cut() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Club Mix)","Glass Harbour","Arlen Lake",578.220);
    let good=review_repair_candidate(competition_release(43,true,"9:38"),"43").await;
    assert_eq!(catalog_context(&local,&good).expect("a complete two-cut same-remixer programme provides stronger contextual classification").values,vec!["Electronic"]);
    let mut incorrectly_bound=Vec::new();
    for case in ["wrong_artist","scoped","other_remixer","unknown_qualifier","edit","duration","duplicate","unexamined","guest","guest_rap","scoped_other_row","duplicate_other_row"] {
        let mut body=competition_release(43,true,"9:38");
        match case {
            "wrong_artist"=>body["artists"][0]["name"]=json!("Other Artist"),
            "scoped"=>body["extraartists"][0]["tracks"]=json!("B"),
            "other_remixer"=>body["tracklist"][1]["extraartists"]=json!([{"name":"Other Person","role":"Remix"}]),
            "unknown_qualifier"=>body["tracklist"][0]["title"]=json!("Glass Harbour (Rowan Vale & North Cape Club Mix MMX)"),
            "edit"=>body["tracklist"][0]["title"]=json!("Glass Harbour (Rowan Vale & North Cape Club Mix Edit)"),
            "duration"=>body["tracklist"][0]["duration"]=json!("7:21"),
            "duplicate"=>{let row=body["tracklist"][0].clone();body["tracklist"].as_array_mut().unwrap().push(row);},
            "unexamined"=>body["tracklist"].as_array_mut().unwrap().push(json!({"type_":"heading","title":"Unknown"})),
            "guest"=>body["tracklist"][1]["extraartists"]=json!([{"name":"Rowan Vale & North Cape","role":"Remix"},{"name":"Other Performer","role":"Featuring"}]),
            "guest_rap"=>body["tracklist"][1]["extraartists"]=json!([{"name":"Rowan Vale & North Cape","role":"Remix"},{"name":"Other Performer","role":"Rap"}]),
            "scoped_other_row"=>body["tracklist"][0]["extraartists"]=json!([{"name":"Rowan Vale & North Cape","role":"Remix","tracks":"B"}]),
            "duplicate_other_row"=>{let row=body["tracklist"][1].clone();body["tracklist"].as_array_mut().unwrap().push(row);},_=>unreachable!()
        }
        let candidate=review_repair_candidate(body,"43").await;
        if catalog_context(&local,&candidate).is_some(){incorrectly_bound.push(case);}
    }
    assert!(incorrectly_bound.is_empty(),"complete programme proof cannot ignore {incorrectly_bound:?}");
    let mut production=competition_release(43,true,"9:38");
    production["tracklist"][1]["extraartists"]=json!([{"name":"Rowan Vale & North Cape","role":"Remix"},{"name":"Other Producer","role":"Producer, Written-By"}]);
    let production=review_repair_candidate(production,"43").await;
    assert!(catalog_context(&local,&production).is_some(),"ordinary production and writing credits do not imply a foreign performer or invalidate the complete programme");
    assert!(catalog_context(&target(&bound,"Glass Harbour (Rowan Vale & North Cape Dub)","Glass Harbour","Arlen Lake",537.809),&good).is_none());
}
#[tokio::test]
async fn version_competition_later_disjoint_sources_invalidate_old_ids_without_renumbering() {
    let bound=binding();let mut scope=estimate_scope::Scope::default();
    let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Club Mix)","Glass Harbour","Arlen Lake",578.22);
    let first=review_repair_candidate(competition_release(42,false,"9:38"),"42").await;
    let mut body=competition_release(44,false,"9:38");body["genres"]=json!(["Electronic"]);
    let second=review_repair_candidate(body,"44").await;
    scope.add_version_genres(&[catalog_context(&local,&first).unwrap()]);
    scope.add_version_genres(&[catalog_context(&local,&second).unwrap()]);
    let answer:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":"Hip Hop","ref":0}]})).unwrap();
    assert!(scope.validate(&answer,None,&[])[&(0,Field::Genre)].value.is_none(),"earlier global reference0 must not bypass a later equally specific independent-artist catalogue conflict");
    assert_eq!(scope.public()[0]["ref"],0,"historical references retain their global IDs for audit");
}

#[tokio::test]
async fn version_competition_gather_acquires_master_competition_before_stopping_at_mixed_family() {
    let root=crate::commands::auto_tag::tests::temp_root();let album=root.join("Glass Harbour");let queue=WriteQueue::default();
    super::super::paired_tests::make_track(&queue,&album,"Glass Harbour (Rowan Vale & North Cape Club Mix)","Glass Harbour","Arlen Lake",4,false).await;
    let mixed=review_repair_candidate(competition_release(42,false,"0:04"),"42").await;
    let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |request|{
        let body=if request.starts_with("GET /masters/71/versions?"){json!({"pagination":{"pages":2},"versions":[
            {"id":42,"title":"Glass Harbour"},{"id":44,"title":"Glass Harbour"},{"id":43,"title":"Glass Harbour (Dance Mixes)"}]})}
        else if request.starts_with("GET /releases/43 "){competition_release(43,true,"0:04")}
        else if request.starts_with("GET /releases/44 "){competition_release(44,false,"0:04")}
        else {panic!("only bounded master comparison is allowed: {request}")};("200 OK".into(),body.to_string())
    });
    let providers=ProviderState::at(ProviderState::new().http(),&base,&base);let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let config=AutoTagConfig{discogs_enabled:Some(true),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("configured/deepseek".into()),..Default::default()};
    let client=tag_correction_client(&config,1).unwrap();let album=album.canonicalize().unwrap();let (groups,_)=inventory(&album,&queue).unwrap();let (_,mut request)=lookup(&album,&queue).unwrap();request.tracks[0].source=Some(groups[0].tracks[0].bound.clone());
    let services=AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")};
    let evidence=gather(&client,&groups,&request,&[&mixed],&config,&services,&AtomicBool::new(false),&BTreeMap::new(),&BTreeSet::new()).await;
    drop(stop);let requests=server.join().unwrap();
    assert!(evidence.contexts.iter().any(|c|c.values==vec!["Electronic"]),"the mixed source must not suppress bounded dedicated-programme comparison: {}",evidence.diagnostic);
    assert!(evidence.contexts.iter().any(|c|c.values==vec!["Hip Hop"]),"retain competing broad source rather than deleting it");
    assert!(requests[0].starts_with("GET /masters/71/versions?"));assert!(requests[1].starts_with("GET /releases/43 "),"programme summary ranking affects acquisition only");
    assert!(requests.len()<=4,"one summary plus at most three details");
    assert_eq!(evidence.diagnostic["providerAttempts"].as_array().unwrap().iter().find(|a|a["status"]=="bounded_master_versions").unwrap()["pages"],2,"partial coverage remains explicit");
}


#[tokio::test]
async fn version_competition_retained_actual_bodies_expose_context_without_binding_the_long_dub() {
    let bound=binding();let local=target(&bound,"Naughty Girl (Calderone Quayle Club Mix)","Naughty Girl","Beyoncé",578.220);
    let mixed=retained_programme_candidate(include_str!("../../../test/fixtures/tauri/version-genre/mixed-programme-discogs.json"),"997190").await;
    let dedicated=retained_programme_candidate(include_str!("../../../test/fixtures/tauri/version-genre/same-remixer-programme-discogs.json"),"426644").await;
    let qualified=retained_programme_candidate(include_str!("../../../test/fixtures/tauri/version-genre/qualified-programme-discogs.json"),"4381062").await;
    let broad=catalog_context(&local,&mixed).unwrap();let exact=catalog_context(&local,&dedicated).unwrap();
    assert_eq!(broad.values,vec!["Hip Hop","Funk / Soul"]);assert_eq!(exact.values,vec!["Electronic"]);
    assert_eq!(exact.source["remixCreditScope"],"complete_release_programme");
    assert!(catalog_context(&local,&qualified).is_none(),"MMX remains a distinct, unresolved qualifier");
    let long=target(&bound,"Naughty Girl (Calderone Quayle Naughty Dub)","Naughty Girl","Beyoncé",537.809);
    assert!(catalog_context(&long,&dedicated).is_none(),"7:21 cannot bind an8:57.809 recording");
    let mut scope=estimate_scope::Scope::default();scope.add_version_genres(&[broad,exact]);
    let response:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":"Electronic","ref":1}]})).unwrap();
    let result=scope.validate(&response,None,&[]);assert_eq!(result[&(0,Field::Genre)].value.as_deref(),Some("Electronic"));
    println!("RETAINED_PROGRAMME_PROOF {}",json!({"evidence":"frozen_public_bodies_contextual_estimate_not_original_pressing","sources":scope.public(),"decision":result[&(0,Field::Genre)].receipt}));
}
#[test]
fn version_competition_order_independent_priority_and_equal_conflict_keep_global_ids_and_other_tracks() {
    let bound=binding();let other=binding();
    let context=|track,value:&str,strong,binding|Context{track,bound:binding,values:vec![value.to_owned()],source:json!({"kind":"version-genre","provider":"discogs","classificationScope":if strong{"homogeneous_same_remixer_programme_family_estimate_not_original_pressing"}else{"compatible_arrangement_release_family_estimate_not_original_pressing"}})};
    for reverse in [false,true] {for separate in [false,true] {
        let mut scope=estimate_scope::Scope::default();
        let mut contexts=vec![context(0,"Hip Hop",false,&bound),context(0,"Electronic",true,&bound)];if reverse{contexts.reverse();}
        if separate{for row in contexts{scope.add_version_genres(&[row]);}}else{scope.add_version_genres(&contexts);}
        let expected=if reverse{0}else{1};let mut tasks=vec![json!({"track":0,"field":"genre"})];scope.mark_tasks(&mut tasks);assert_eq!(tasks[0]["refs"],json!([expected]));
        let answer=|genre,reference|serde_json::from_value::<Recommendation>(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":genre,"ref":reference}]})).unwrap();
        assert_eq!(scope.validate(&answer("Electronic",expected),None,&[])[&(0,Field::Genre)].value.as_deref(),Some("Electronic"));
        assert!(scope.validate(&answer("Hip Hop",1-expected),None,&[])[&(0,Field::Genre)].value.is_none());
        scope.add_version_genres(&[context(1,"Hip Hop",false,&other)]);
        assert_eq!(scope.public()[2]["ref"],2);assert_eq!(scope.public()[0]["ref"],0);
        scope.add_version_genres(&[context(0,"Hip Hop",true,&bound)]);
        assert!(scope.validate(&answer("Electronic",expected),None,&[])[&(0,Field::Genre)].value.is_none(),"equally specific contradictory sources hold even an earlier ID");
        scope.mark_tasks(&mut tasks);assert_eq!(tasks[0]["refs"],json!([]));
        let hiphop:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":1,"genre":"Hip Hop","ref":2}]})).unwrap();
        assert_eq!(scope.validate(&hiphop,None,&[])[&(1,Field::Genre)].value.as_deref(),Some("Hip Hop"),"a legitimate same-version rap classification remains eligible");
        let foreign:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":1,"genre":"Electronic","ref":expected}]})).unwrap();
        assert!(scope.validate(&foreign,None,&[])[&(1,Field::Genre)].value.is_none());
    }}
}
#[test]
fn version_competition_foreign_binding_and_partial_allowed_value_intersection_are_held() {
    let bound=binding();let foreign=binding();let mut scope=estimate_scope::Scope::default();
    let context=|binding,values|Context{track:0,bound:binding,values,source:json!({"kind":"version-genre"})};
    scope.add_version_genres(&[context(&bound,vec!["Electronic".into(),"Hip Hop".into()]),context(&bound,vec!["Electronic".into()])]);
    let answer=|genre|serde_json::from_value::<Recommendation>(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":genre,"ref":0}]})).unwrap();
    assert!(scope.validate(&answer("Hip Hop"),None,&[])[&(0,Field::Genre)].value.is_none());
    assert_eq!(scope.validate(&answer("Electronic"),None,&[])[&(0,Field::Genre)].value.as_deref(),Some("Electronic"));
    scope.add_version_genres(&[context(&foreign,vec!["Electronic".into()])]);
    assert!(scope.validate(&answer("Electronic"),None,&[])[&(0,Field::Genre)].value.is_none(),"equal labels do not hide incompatible input bindings");
}

#[tokio::test]
async fn version_competition_ordinary_guarded_write_uses_supported_reference_and_preserves_audio() {
    // Both tracks share one song family, so the club mix reaches this context
    // only after fpcalc tells the two apart; without it the track is held.
    assert!(std::process::Command::new(crate::infra::acoustid::fpcalc_executable()).arg("-version").output().is_ok_and(|o|o.status.success()),
        "requires Chromaprint fpcalc (libchromaprint-tools); an unfingerprinted version family holds the club mix as local_version_audio_unavailable");
    let root=crate::commands::auto_tag::tests::temp_root();let album=root.join("Arlen Lake/Glass Harbour");let queue=WriteQueue::default();
    let title="Glass Harbour (Rowan Vale & North Cape Club Mix)";
    let path=super::super::paired_tests::make_track(&queue,&album,title,"Glass Harbour","Arlen Lake",4,true).await;
    crate::commands::mutations::write_track_queued(&queue,path.clone(),serde_json::from_value(json!({"albumArtist":"Arlen Lake","artists":["Arlen Lake"],"trackNumber":3,"discNumber":1,"year":"2009"})).unwrap()).await.unwrap();
    let sentinel=super::super::paired_tests::make_track(&queue,&album,"Glass Harbour (Original)","Glass Harbour","Arlen Lake",3,false).await;
    crate::commands::mutations::write_track_queued(&queue,sentinel.clone(),serde_json::from_value(json!({"albumArtist":"Arlen Lake","trackNumber":1,"discNumber":1,"year":"2009","genre":"Hip Hop"})).unwrap()).await.unwrap();
    let before_file=root.join("independent-before.wav");std::fs::copy(&path,&before_file).unwrap();
    let before=read_track_metadata_without_lyrics(&path).unwrap();let original_audio=crate::commands::mutations::track_payload_digest(&path).unwrap();let sentinel_bytes=std::fs::read(&sentinel).unwrap();
    let artwork=album.join("cover.png");image::RgbImage::from_pixel(2,2,image::Rgb([21,42,84])).save(&artwork).unwrap();let artwork_bytes=std::fs::read(&artwork).unwrap();
    let sidecar=album.join("receipt.txt");std::fs::write(&sidecar,b"unaltered original programme receipt").unwrap();
    let captured=std::sync::Arc::new(std::sync::Mutex::new(Value::Null));let observed=captured.clone();
    let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |request|{
        let body=if request.starts_with("GET /dg/releases/42 "){competition_release(42,false,"0:04")}
        else if request.starts_with("GET /dg/releases/43 "){competition_release(43,true,"0:04")}
        else if request.starts_with("GET /dg/masters/71/versions?"){json!({"pagination":{"pages":1},"versions":[{"id":42,"title":"Glass Harbour"},{"id":43,"title":"Glass Harbour (Dance Mixes)"}]})}
        else if request.starts_with("POST /v1/chat/completions "){
            let envelope:Value=serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(envelope["response_format"]["json_schema"]["name"],"AlbumFirstFallback");
            let packet:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            let reference=packet["estimateReferences"].as_array().into_iter().flatten().find(|r|r["field"]=="genre"&&r["values"]==json!(["Electronic"]));
            let answer=json!({"candidate":null,"selectionReason":"Use complete same-remixer programme as contextual classification; mixed family retained","genre":null,"year":null,"discOrder":[],"trackGenres":[{"track":packet["fieldTasks"].as_array().unwrap().iter().find(|task|task["field"]=="genre").unwrap()["track"],"genre":"Electronic","ref":reference.map(|r|r["ref"].clone())}],"trackYears":[],"albumCredit":null});
            *observed.lock().unwrap()=packet;
            json!({"choices":[{"message":{"content":answer.to_string()}}]})
        }else{json!({"count":0,"artists":[],"recordings":[],"releases":[],"results":[],"pagination":{"items":0,"pages":0}})};
        ("200 OK".into(),body.to_string())
    });
    let providers=ProviderState::at(ProviderState::new().http(),&format!("{base}/mb"),&format!("{base}/dg"));let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let result=resolve_and_apply_album(&album,&AutoTagConfig{album_first_fallback:true,remote_lookup_enabled:Some(true),discogs_enabled:Some(true),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("scripted/offline-only".into()),..Default::default()},AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},&AtomicBool::new(false),|_,_|{},|_,_,_|{}).await.unwrap();
    drop(stop);let requests=server.join().unwrap();let after=read_track_metadata_without_lyrics(&path).unwrap();
    assert_eq!(after.genre.as_deref(),Some("Electronic"),"ordinary guarded write must use the newly acquired programme reference: {:?}",result.diagnostics);
    assert_eq!(after.title,before.title);assert_eq!(after.artist,before.artist);assert_eq!(after.artists,before.artists);assert_eq!(after.album_artist,before.album_artist);assert_eq!(after.year,before.year);assert_eq!(after.track_number,before.track_number);assert_eq!(after.disc_number,before.disc_number);assert_eq!(after.comment,before.comment);assert_eq!(after.musicbrainz_album_id,before.musicbrainz_album_id);assert_eq!(after.discogs_release_id,before.discogs_release_id);
    assert_eq!(crate::commands::mutations::track_payload_digest(&path).unwrap(),original_audio);assert_eq!(std::fs::read(&sentinel).unwrap(),sentinel_bytes);assert_eq!(std::fs::read(&sidecar).unwrap(),b"unaltered original programme receipt");assert_eq!(std::fs::read(&artwork).unwrap(),artwork_bytes);
    assert!(result.field_review.iter().any(|r|r.field==Field::Genre&&r.status=="applied"&&json!(r)["origin"]=="modelEstimate"));
    println!("ORDINARY_PROGRAMME_PROOF {}",json!({"scope":"fictional_offline_native_workflow_not_hosted_classification","path":path,"beforeFile":before_file,"artworkPath":artwork,"artworkSha256":format!("{:x}",Sha256::digest(&artwork_bytes)),"packet":captured.lock().unwrap().clone(),"fieldReview":result.field_review,"requests":requests.iter().map(|r|r.lines().next().unwrap()).collect::<Vec<_>>(),"readbackGenre":after.genre,"audioPreserved":true,"populatedSentinelPreserved":true}));
}


#[test]
fn version_competition_unaffected_nineteen_genre_tasks_keep_the_original_packet_shape() {
    let bound=binding();let mut scope=estimate_scope::Scope::default();
    let contexts=(0..19).map(|track|Context{track,bound:&bound,values:vec!["Instrumental".into()],source:json!({"kind":"version-genre"})}).collect::<Vec<_>>();
    scope.add_version_genres(&contexts);
    let mut tasks=(0..19).map(|track|json!({"track":track,"field":"genre"})).collect::<Vec<_>>();
    let expected=(0..19).map(|track|json!({"track":track,"field":"genre","referenceRequired":true})).collect::<Vec<_>>();
    scope.mark_tasks(&mut tasks);assert_eq!(serde_json::to_vec(&tasks).unwrap(),serde_json::to_vec(&expected).unwrap(),"unaffected slots must not grow the packet near its existing54KB limit");
    assert!(scope.public().iter().all(|row|row.get("eligible").is_none()&&row.get("observedValues").is_none()),"eligibility is internal, not a new public reference contract");
}
#[test]
fn version_competition_publisher_style_is_equal_authority_and_never_loses_to_programme_priority() {
    let bound=binding();let mut scope=estimate_scope::Scope::default();
    let context=|value:&str,source|Context{track:0,bound:&bound,values:vec![value.to_owned()],source};
    scope.add_version_genres(&[context("Pop",json!({"kind":"licensed-backing-style"}))]);
    scope.add_version_genres(&[context("Hip Hop",json!({"kind":"version-genre","provider":"discogs","classificationScope":"compatible_arrangement_release_family_estimate_not_original_pressing"})),context("Electronic",json!({"kind":"version-genre","provider":"discogs","classificationScope":"homogeneous_same_remixer_programme_family_estimate_not_original_pressing"}))]);
    for (value,reference) in [("Pop",0),("Hip Hop",1),("Electronic",2)] {
        let answer:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":value,"ref":reference}]})).unwrap();
        assert!(scope.validate(&answer,None,&[])[&(0,Field::Genre)].value.is_none(),"cross-kind evidence is not a lower-ranked mixed release: {value}");
    }
}

#[tokio::test]
async fn version_competition_caps_detail_acquisition_and_reports_partial_failure_without_calls_to_models() {
    for case in ["cap","429","timeout","cancelled"] {
        let root=crate::commands::auto_tag::tests::temp_root();let queue=WriteQueue::default();let bound=binding();
        let mut data=crate::commands::tracks::unreadable_track_data(&bound.path,0,"synthetic classification target".into());
        data.title=Some("Glass Harbour (Rowan Vale & North Cape Club Mix)".into());data.album=Some("Glass Harbour".into());data.artist=Some("Arlen Lake".into());data.duration=578.22;
        let groups=vec![Group{path:root.clone(),tracks:vec![Track{bound,data}]}];let request=LookupRequest{tracks:vec![TrackCandidate{source:Some(groups[0].tracks[0].bound.clone()),..Default::default()}],..Default::default()};
        let mixed=review_repair_candidate(competition_release(42,false,"9:38"),"42").await;
        let named=case.to_owned();
        let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |request| {
            if named=="429"{return("429 Too Many Requests".into(),"rate limited".into());}
            if named=="timeout"{std::thread::sleep(Duration::from_millis(200));}
            let body=if request.starts_with("GET /masters/71/versions?"){json!({"pagination":{"pages":3},"versions":(43..50).map(|id|json!({"id":id,"title":"Glass Harbour (Dance Mixes)"})).collect::<Vec<_>>()})}
                else if request.starts_with("GET /releases/"){competition_release(43,true,"7:21")}
                else{panic!("provider comparison must not call an assistant: {request}")};
            ("200 OK".into(),body.to_string())
        });
        let http=reqwest::Client::builder().no_proxy().timeout(Duration::from_millis(80)).build().unwrap();
        let providers=ProviderState::at(http,&base,&base);let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let config=AutoTagConfig{discogs_enabled:Some(true),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("configured/deepseek".into()),..Default::default()};
        let client=tag_correction_client(&config,1).unwrap();let services=AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")};
        let found=gather(&client,&groups,&request,&[&mixed],&config,&services,&AtomicBool::new(case=="cancelled"),&BTreeMap::new(),&BTreeSet::new()).await;
        drop(stop);let requests=server.join().unwrap();let attempts=found.diagnostic["providerAttempts"].as_array().unwrap();
        assert!(found.contexts.iter().any(|c|c.values==vec!["Hip Hop"]),"failed competition never deletes authentic retained broad-family evidence");
        if case=="cap"{assert_eq!(requests.len(),4);assert!(attempts.iter().any(|a|a["status"]=="bounded_master_versions"&&a["pages"]==3&&a["unexamined"]==4));}
        else if case=="cancelled"{assert!(requests.is_empty());assert!(attempts.iter().any(|a|a["status"]=="cancelled"));}
        else{assert_eq!(requests.len(),1);assert!(attempts.iter().any(|a|a["status"]=="unavailable"&&a["reason"].as_str().is_some()),"provider failure must remain visible: {}",found.diagnostic);}
    }
}


#[tokio::test]
async fn version_competition_release_credit_preserves_club_inside_an_ordered_remixer_name() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Club Club Mix)","Glass Harbour","Arlen Lake",578.22);
    let body:Value=serde_json::from_str(&competition_release(43,true,"9:38").to_string().replace("North Cape","North Cape Club")).unwrap();
    let candidate=review_repair_candidate(body,"43").await;
    assert!(catalog_context(&local,&candidate).is_some(),"a remixer's actual credited Club name word must survive role filtering");
}


#[tokio::test]
async fn version_competition_actual_master_page_reuses_bodies_and_caps_the_target_set() {
    let root=crate::commands::auto_tag::tests::temp_root();let queue=WriteQueue::default();
    let tracks=(0..4).map(|index| {
        let path=root.join(format!("synthetic-metadata-{index}.bin"));std::fs::write(&path,format!("distinct immutable source {index}")).unwrap();
        let mut data=crate::commands::tracks::unreadable_track_data(&path,0,"synthetic target".into());
        data.title=Some("Naughty Girl (Calderone Quayle Club Mix)".into());data.album=Some("Naughty Girl".into());data.artist=Some("Beyoncé".into());data.duration=578.22;
        Track{bound:RecordingSource::capture(&path).unwrap(),data}
    }).collect::<Vec<_>>();
    let request=LookupRequest{tracks:tracks.iter().map(|t|TrackCandidate{source:Some(t.bound.clone()),..Default::default()}).collect(),..Default::default()};
    let groups=vec![Group{path:root.clone(),tracks}];
    let mixed=retained_programme_candidate(include_str!("../../../test/fixtures/tauri/version-genre/mixed-programme-discogs.json"),"997190").await;
    let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |request|{
        let body=if request.starts_with("GET /masters/41208/versions?"){include_str!("../../../test/fixtures/tauri/version-genre/same-remixer-master-discogs.json")}
        else if request.starts_with("GET /releases/426644 "){include_str!("../../../test/fixtures/tauri/version-genre/same-remixer-programme-discogs.json")}
        else if request.starts_with("GET /releases/4381062 "){include_str!("../../../test/fixtures/tauri/version-genre/qualified-programme-discogs.json")}
        else if request.starts_with("GET /releases/"){return ("503 Unavailable".into(),"uncaptured bounded comparison detail".into());}
        else{panic!("retained raw-page replay must be loopback provider metadata only: {request}")};
        ("200 OK".into(),body.into())
    });
    let providers=ProviderState::at(ProviderState::new().http(),&base,&base);let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
    let config=AutoTagConfig{discogs_enabled:Some(true),llm_api_key:Some("test-only".into()),llm_base_url:Some(format!("{base}/v1")),llm_provider:Some("openai".into()),llm_model:Some("configured/deepseek".into()),..Default::default()};
    let client=tag_correction_client(&config,1).unwrap();let services=AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")};
    let found=gather(&client,&groups,&request,&[&mixed],&config,&services,&AtomicBool::new(false),&BTreeMap::new(),&BTreeSet::new()).await;
    drop(stop);let requests=server.join().unwrap();
    assert_eq!(found.contexts.iter().filter(|c|c.values==vec!["Electronic"]).count(),3,"one actual fetched programme must be reused for the three admitted source-bound targets");
    assert!(found.contexts.iter().all(|c|c.track<3),"LIMIT=3 remains in force for four eligible targets");
    assert_eq!(requests.len(),4,"one summary and three detail attempts in total; later targets reuse all retained bodies");
    assert!(requests[1].starts_with("GET /releases/426644 "),"the retained row9 programme is acquired inside the existing detail budget");
    assert!(found.diagnostic["providerAttempts"].as_array().unwrap().iter().any(|a|a["releaseId"]=="4381062"&&a["status"]=="incompatible_or_unbound_arrangement"),"retain the MMX competitor and its rejected status");
    println!("ACTUAL_MASTER_ACQUISITION_PROOF {}",json!({"scope":"frozen_public_catalogue_replay_synthetic_local_metadata_no_model_or_tag_write","diagnostic":found.diagnostic,"contexts":found.contexts.iter().map(|c|json!({"track":c.track,"values":c.values,"source":c.source})).collect::<Vec<_>>(),"requests":requests.iter().map(|r|r.lines().next().unwrap()).collect::<Vec<_>>()}));
}
#[tokio::test]
async fn version_competition_homogeneous_hiphop_programme_remains_a_supported_choice_for_another_artist() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Kestrel & City Base Club Mix)","Glass Harbour","Mira Stone",578.22);
    let mut body:Value=serde_json::from_str(&competition_release(43,true,"9:38").to_string().replace("Arlen Lake","Mira Stone").replace("Rowan Vale & North Cape","Kestrel & City Base")).unwrap();body["genres"]=json!(["Hip Hop"]);
    let candidate=review_repair_candidate(body,"43").await;let context=catalog_context(&local,&candidate).unwrap();assert_eq!(context.values,vec!["Hip Hop"]);
    let mut scope=estimate_scope::Scope::default();scope.add_version_genres(&[context]);
    let answer:Recommendation=serde_json::from_value(json!({"discOrder":[],"trackGenres":[{"track":0,"genre":"Hip Hop","ref":0}]})).unwrap();
    assert_eq!(scope.validate(&answer,None,&[])[&(0,Field::Genre)].value.as_deref(),Some("Hip Hop"),"a complete named Remix programme never implies Electronic by itself");
}


#[tokio::test]
async fn proof_repair_release_performance_credits_cannot_hide_a_foreign_programme_performer() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Club Mix)","Glass Harbour","Arlen Lake",578.220);
    let mut incorrectly_bound=Vec::new();
    for role in ["Featuring","Rap","Vocals"] {
        for scope in ["","B"] {
            let mut body=competition_release(43,true,"9:38");
            body["extraartists"].as_array_mut().unwrap().push(json!({"name":"Other Performer","role":role,"tracks":scope}));
            let candidate=review_repair_candidate(body,"43").await;
            if catalog_context(&local,&candidate).is_some(){incorrectly_bound.push((role,scope));}
        }
    }
    assert!(incorrectly_bound.is_empty(),"a homogeneous programme must inspect release-wide and sibling-scoped performance credits: {incorrectly_bound:?}");
}

#[tokio::test]
async fn proof_repair_release_nonperformance_and_existing_performer_credits_remain_supported() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Club Mix)","Glass Harbour","Arlen Lake",578.220);
    for (name,role,scope) in [("Other Producer","Producer",""),("Other Writer","Written-By","B"),("Arlen Lake","Vocals","")] {
        let mut body=competition_release(43,true,"9:38");
        body["extraartists"].as_array_mut().unwrap().push(json!({"name":name,"role":role,"tracks":scope}));
        let candidate=review_repair_candidate(body,"43").await;
        assert!(catalog_context(&local,&candidate).is_some(),"{role} by {name} does not introduce an unexamined performer");
    }
}

#[tokio::test]
async fn proof_repair_sibling_caption_requires_the_complete_ordered_remixer_identity() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Club Mix)","Glass Harbour","Arlen Lake",578.220);
    let mut incorrectly_bound=Vec::new();
    for caption in ["Rowan Vale & North Cape & Other Person Dub","Rowan Vale & North Cape Other Dub",
        "Rowan Vale & Other Person Dub","North Cape & Rowan Vale Dub","Rowan Vale & North Cape Club Mix Edit"] {
        let mut body=competition_release(43,true,"9:38");
        body["tracklist"][1]["title"]=json!(format!("Glass Harbour ({caption})"));
        let candidate=review_repair_candidate(body,"43").await;
        if catalog_context(&local,&candidate).is_some(){incorrectly_bound.push(caption);}
    }
    assert!(incorrectly_bound.is_empty(),"another collaborator, reordered credit or unsupported arrangement cannot borrow homogeneous priority: {incorrectly_bound:?}");
}

#[tokio::test]
async fn proof_repair_sibling_arrangements_preserve_role_words_in_complete_credited_names() {
    let bound=binding();
    for name in ["North Cape Club","North Cape Mix","North Cape Dub","North Cape Vocal","North Cape Version","North Cape Remix"] {
        let title=format!("Glass Harbour (Rowan Vale & {name} Club Mix)");
        let local=target(&bound,&title,"Glass Harbour","Arlen Lake",578.220);
        let body:Value=serde_json::from_str(&competition_release(43,true,"9:38").to_string().replace("North Cape",name)).unwrap();
        let candidate=review_repair_candidate(body,"43").await;
        assert!(catalog_context(&local,&candidate).is_some(),"the complete credited {name} identity must survive arrangement extraction on both cuts");
    }
}


#[tokio::test]
async fn proof_repair_title_qualifier_preserves_the_complete_credit_before_a_named_arrangement() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Club Mix)","Glass Harbour","Arlen Lake",578.220);
    for caption in ["Rowan Vale & North Cape Glass Dub","Rowan Vale & North Cape Glass Harbour Dub"] {
        let mut body=competition_release(43,true,"9:38");
        body["tracklist"][1]["title"]=json!(format!("Glass Harbour ({caption})"));
        let candidate=review_repair_candidate(body,"43").await;
        assert!(catalog_context(&local,&candidate).is_some(),"an exact leading title sequence may qualify a sibling arrangement without becoming an added remixer: {caption}");
    }
    let title="Glass Harbour (Rowan Vale & North Cape Club Club Mix)";
    let local=target(&bound,title,"Glass Harbour","Arlen Lake",578.220);
    let mut body:Value=serde_json::from_str(&competition_release(43,true,"9:38").to_string().replace("North Cape","North Cape Club")).unwrap();
    body["tracklist"][1]["title"]=json!("Glass Harbour (Rowan Vale & North Cape Club Glass Dub)");
    let candidate=review_repair_candidate(body,"43").await;
    assert!(catalog_context(&local,&candidate).is_some(),"a title qualifier must not consume a role word inside the complete remixer name");
}

#[tokio::test]
async fn proof_repair_title_words_cannot_disguise_an_added_collaborator_or_unsupported_qualifier() {
    let bound=binding();let local=target(&bound,"Glass Harbour (Rowan Vale & North Cape Club Mix)","Glass Harbour","Arlen Lake",578.220);
    let mut incorrectly_bound=Vec::new();
    for caption in ["Rowan Vale & North Cape & Glass Dub","Rowan Vale & North Cape and Glass Dub",
        "Rowan Vale & North Cape & Glass Harbour Dub","Rowan Vale & North Cape, Glass Dub",
        "Rowan Vale & North Cape AddedGlassname Dub","Rowan Vale & North CapeGlass Dub",
        "Rowan Vale & North Cape Other Dub","Rowan Vale & North Cape Glass Dub Edit"] {
        let mut body=competition_release(43,true,"9:38");
        body["tracklist"][1]["title"]=json!(format!("Glass Harbour ({caption})"));
        let candidate=review_repair_candidate(body,"43").await;
        if catalog_context(&local,&candidate).is_some(){incorrectly_bound.push(caption);}
    }
    assert!(incorrectly_bound.is_empty(),"a title-derived label requires an unambiguous whitespace boundary, exact title words and supported arrangement suffix: {incorrectly_bound:?}");
}
