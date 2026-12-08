use super::*;

const URL: &str = "https://downloadsofthejulio.blogspot.com/2017/04/independent-programme.html";
const HEADING: &str = "River Artist - Quartz Road (At Dawn)";
const ROW: &str = "08). Quartz Road (At Dawn) (North & South Dub) - 06:10";

fn fixture() -> (String, Value) {
    let content = format!("<span>{HEADING}</span><br/>The Remixes [2016/2017]<br/><span>07). Quartz Road (At Dawn) (North &amp; South Club Mix) - 06:57</span><br/><span>{ROW}</span><br/>Other Artist - Foreign Programme [2016]<br/>01). Quartz Road (At Dawn) (North &amp; South Dub) - 06:10");
    (
        format!(
            r#"<link rel='canonical' href='{}'><meta itemprop='postId' content='234'><a rel='bookmark' href='{URL}'><abbr itemprop='datePublished' title='2017-04-12T10:00:00-07:00'>date</abbr></a>{content}"#,
            URL.replacen("https://", "http://", 1)
        ),
        json!({"entry":{"id":{"$t":"tag:blogger.com,1999:blog-123.post-234"},
            "published":{"$t":"2017-04-12T10:00:00.000-07:00"},"updated":{"$t":"2017-04-12T11:00:00.000-07:00"},
            "link":[{"rel":"alternate","type":"text/html","href":URL}],"content":{"type":"html","$t":content}}}),
    )
}

fn fixture_target(bound: &RecordingSource) -> Target<'_> {
    Target {
        track: 0,
        title: "Quartz Road (At Dawn North & South Dub)",
        album: Some("Quartz Road (At Dawn)"),
        performer: "River Artist",
        album_artist: Some("River Artist"),
        seconds: 370.639,
        recording_id: None,
        credits: vec!["River Artist".into()],
        bound,
    }
}
fn lead() -> Lead {
    Lead {
        track: 0,
        url: URL.into(),
        title_quote: HEADING.into(),
        circulation_quote: ROW.into(),
        published: "2017-04-12".into(),
        version_credit: "North & South".into(),
    }
}
fn bound() -> RecordingSource {
    let root = crate::commands::auto_tag::tests::temp_root();
    let path = root.join("bound.bin");
    std::fs::write(&path, b"source").unwrap();
    RecordingSource::capture(&path).unwrap()
}

fn search_response(entry: Value, artist: &str) -> Value {
    let url = search_url(artist);
    json!({"feed":{"id":{"$t":"tag:blogger.com,1999:blog-123"},
        "link":[{"rel":"self","type":"application/atom+xml","href":format!("https://www.blogger.com/feeds/123/posts/default?{}", url.query().unwrap())}],
        "openSearch$totalResults":{"$t":"1"},"openSearch$startIndex":{"$t":"1"},
        "openSearch$itemsPerPage":{"$t":"3"},"entry":[entry]}})
}

#[test]
fn programme_native_query_uses_only_the_single_stored_artist_and_exact_dub() {
    let bound = bound();
    let target = Target {
        performer: "Márta O’Neil",
        credits: vec!["Márta O’Neil".into()],
        ..fixture_target(&bound)
    };
    assert_eq!(queried_artist(&target).as_deref(), Some("Marta ONeil"));
    assert_eq!(
        search_url(&queried_artist(&target).unwrap()).as_str(),
        "https://downloadsofthejulio.blogspot.com/feeds/posts/default?alt=json&max-results=3&q=Marta+ONeil"
    );
    for (artist, credits, title) in [
        ("Márta O’Neil", vec!["Another Performer"], target.title),
        ("Márta O’Neil", vec!["Márta O’Neil", "Guest"], target.title),
        ("江河", vec!["江河"], target.title),
        (
            target.performer,
            vec![target.performer],
            "Quartz Road (At Dawn North & South Club Mix)",
        ),
        (
            target.performer,
            vec![target.performer],
            "Quartz Road (North & South Dub)",
        ),
    ] {
        assert!(queried_artist(&Target {
            performer: artist,
            credits: credits.into_iter().map(str::to_owned).collect(),
            title,
            ..fixture_target(&bound)
        })
        .is_none());
    }
}

#[test]
fn programme_native_feed_rejects_query_mismatch_truncation_and_foreign_entries() {
    let (_, feed) = fixture();
    let url = search_url("River Artist");
    let valid = search_response(feed["entry"].clone(), "River Artist");
    let mut receipt = json!({});
    assert_eq!(search_entries(&valid, &url, &mut receipt).unwrap().len(), 1);
    assert_eq!(
        receipt,
        json!({"returnedCount":1,"totalResults":1,"truncated":false})
    );
    let mut bad_query = search_response(feed["entry"].clone(), "Different Artist");
    bad_query["feed"]["link"][0]["href"] = json!("https://www.blogger.com/feeds/123/posts/default?alt=json&max-results=3&q=River%20Artist#ignored");
    let mut truncated = valid.clone();
    truncated["feed"]["openSearch$totalResults"]["$t"] = json!("2");
    let mut oversized = valid.clone();
    oversized["feed"]["entry"] = json!(vec![feed["entry"].clone(); 4]);
    oversized["feed"]["openSearch$totalResults"]["$t"] = json!("4");
    let mut missing_total = valid.clone();
    missing_total["feed"]
        .as_object_mut()
        .unwrap()
        .remove("openSearch$totalResults");
    let mut invalid_total = valid.clone();
    invalid_total["feed"]["openSearch$totalResults"]["$t"] = json!("+1");
    let mut foreign = valid.clone();
    foreign["feed"]["entry"][0]["id"]["$t"] = json!("tag:blogger.com,1999:blog-456.post-234");
    for (response, reason) in [
        (bad_query, "search_query_mismatch"),
        (truncated, "truncated_search"),
        (oversized, "invalid_search_pagination"),
        (invalid_total, "invalid_search_pagination"),
        (missing_total, "unknown_search_coverage"),
        (foreign, "search_entry_blog_mismatch"),
    ] {
        assert_eq!(
            search_entries(&response, &url, &mut json!({})).unwrap_err(),
            reason
        );
    }
}

#[tokio::test]
async fn programme_native_search_rejects_disagreement_and_retains_only_bounded_public_proof() {
    let bound = bound();
    let (html, feed) = fixture();
    let artist = "River Artist";
    let url = search_url(artist);
    let post = allowed_url(URL).unwrap();
    let entry_url = identity(&post, &html).unwrap().feed;
    let search = search_response(feed["entry"].clone(), artist);
    let cache = CacheState::new_in(crate::commands::auto_tag::tests::temp_root().join("cache"));
    assert!(cache.initialize(None));
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let altered = |changed: String| {
        let mut entry = search.clone();
        entry["feed"]["entry"][0]["content"]["$t"] = json!(changed);
        entry
    };
    let content = feed["entry"]["content"]["$t"].as_str().unwrap();
    let harmless_attribute =
        altered(content.replace("<span>08).", "<span data-signed='rotated'>08)."));
    let visible_tamper = altered(content.replace("[2016/2017]", "[2015/2017]"));
    let hidden = altered(content.replace("<span>08).", "<span hidden>08)."));
    let wrong_artist = altered(content.replace(HEADING, "Other Artist - Quartz Road (At Dawn)"));
    let mut bad_entry_url = search.clone();
    bad_entry_url["feed"]["entry"][0]["link"][0]["href"] =
        json!("https://wrong.example/2017/04/programme.html");
    let mut wrong_date = search.clone();
    wrong_date["feed"]["entry"][0]["updated"]["$t"] = json!("2017-04-12T12:00:00.000-07:00");
    let mut duplicate = search.clone();
    let alternative_url = URL.replace("independent-programme", "different-issue");
    let competing: Value = serde_json::from_str(
        &feed["entry"]
            .to_string()
            .replace(URL, &alternative_url)
            .replace("post-234", "post-235")
            .replace("2017-04-12", "2016-04-12"),
    )
    .unwrap();
    duplicate["feed"]["entry"]
        .as_array_mut()
        .unwrap()
        .push(competing);
    duplicate["feed"]["openSearch$totalResults"]["$t"] = json!("2");
    for (case, query, status, expected) in [
        (
            "agree including rotated attributes",
            harmless_attribute,
            200,
            "validated",
        ),
        (
            "visible projection changed",
            visible_tamper,
            200,
            "search_and_post_entry_disagreement",
        ),
        (
            "publication metadata changed",
            wrong_date,
            200,
            "search_and_post_entry_disagreement",
        ),
        ("row hidden", hidden, 200, "no_compatible_search_programme"),
        (
            "wrong performer",
            wrong_artist,
            200,
            "no_compatible_search_programme",
        ),
        (
            "unapproved post",
            bad_entry_url,
            200,
            "no_compatible_search_programme",
        ),
        (
            "two compatible entries",
            duplicate,
            200,
            "ambiguous_search_programme",
        ),
        ("unavailable", search, 503, "http_error"),
    ] {
        let mut remaining = 3;
        let raw = query.to_string();
        let fixtures = BTreeMap::from([
            (url.to_string(), (status, raw.clone())),
            (URL.to_owned(), (200, html.clone())),
            (entry_url.to_string(), (200, feed.to_string())),
        ]);
        let targets = [fixture_target(&bound)];
        let (results, conflicts, diagnostics) = REPLAY
            .scope(
                fixtures,
                super::search(&targets, &http, &cache, &mut remaining),
            )
            .await;
        let lookup = &diagnostics["searches"][0];
        let attempt = &diagnostics["attempts"][0];
        let actual = attempt["reason"]
            .as_str()
            .or(lookup["reason"].as_str())
            .unwrap_or("validated");
        assert_eq!(actual, expected, "{case}: {diagnostics}");
        if status == 200 {
            let retained = cache
                .release_detail(DOCUMENT_CACHE, lookup["cacheKey"].as_str().unwrap())
                .unwrap();
            assert_eq!(retained["json"], raw, "{case}");
            assert_eq!(retained["bodySha256"], lookup["bodySha256"], "{case}");
        }
        if expected == "validated" {
            assert_eq!(results[0].year, "2017");
            let source = &results[0].source;
            let proof = &source["searchProof"];
            assert_eq!(source["leadOrigin"], NATIVE_ORIGIN);
            assert_eq!(
                proof["selectedEntryId"],
                "tag:blogger.com,1999:blog-123.post-234"
            );
            assert_eq!(
                proof["selectedProjectionSha256"],
                source["contentProjectionSha256"]
            );
            assert_ne!(proof["selectedContentSha256"], source["contentSha256"]);
            assert_eq!(source["programmeDateClaim"], "The Remixes [2016/2017]");
            assert_eq!(attempt["inputSha256"], bound.content_sha256());
            assert_eq!(remaining, 2);
        } else {
            assert!(results.is_empty(), "{case}");
            if expected == "ambiguous_search_programme"
                || expected == "search_and_post_entry_disagreement"
            {
                assert!(conflicts.contains(&0), "{case}");
            }
            assert_eq!(
                remaining,
                if expected == "search_and_post_entry_disagreement" {
                    2
                } else {
                    3
                },
                "{case}"
            );
        }
    }
}

#[tokio::test]
async fn programme_native_search_reuses_queries_and_respects_the_detail_budget() {
    let bound = bound();
    let (html, feed) = fixture();
    let artist = "River Artist";
    let search = search_response(feed["entry"].clone(), artist);
    let post = allowed_url(URL).unwrap();
    let entry_url = identity(&post, &html).unwrap().feed;
    let cache = CacheState::new_in(crate::commands::auto_tag::tests::temp_root().join("cache"));
    assert!(cache.initialize(None));
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let fixtures = BTreeMap::from([
        (search_url(artist).to_string(), (200, search.to_string())),
        (URL.to_owned(), (200, html)),
        (entry_url.to_string(), (200, feed.to_string())),
    ]);
    let targets: Vec<_> = (0..4)
        .map(|track| Target {
            track,
            ..fixture_target(&bound)
        })
        .collect();
    let mut remaining = 3;
    let (results, _, diagnostics) = REPLAY
        .scope(
            fixtures,
            super::search(&targets, &http, &cache, &mut remaining),
        )
        .await;
    assert_eq!(results.len(), 3);
    assert_eq!(remaining, 0);
    assert_eq!(diagnostics["searches"].as_array().unwrap().len(), 1);
    assert_eq!(diagnostics["attempts"][3]["reason"], "programme_post_limit");
}

#[test]
fn programme_policy_only_accepts_exact_secure_dated_posts_and_native_feed_paths() {
    assert!(allowed_url(URL).is_some());
    for url in [
        URL.replace("https://", "http://"),
        URL.replace("downloadsofthejulio", "anotherblog"),
        URL.replace(".com/", ".com.evil.example/"),
        URL.replace(".com/", ".com:443/"),
        format!("{URL}?alt=json"),
        format!("{URL}#row"),
        URL.replace("independent", "%69ndependent"),
        URL.replace("/04/", "/14/"),
        URL.replace("/2017/", "/2017/../2017/"),
        "https://downloadsofthejulio.blogspot.com/feeds/posts/default/234?alt=json".into(),
    ] {
        assert!(allowed_url(&url).is_none(), "{url}");
    }
}

#[test]
fn programme_binds_unique_version_row_without_borrowing_range_or_neighbouring_programme() {
    let bound = bound();
    let target = fixture_target(&bound);
    let lead = lead();
    let url = allowed_url(URL).unwrap();
    let (html, feed) = fixture();
    let id = identity(&url, &html).unwrap();
    let source = evidence(&target, &lead, &url, &id, &feed.to_string()).unwrap();
    assert_eq!(source["kind"], KIND);
    assert_eq!(source["published"], "2017-04-12T10:00:00.000-07:00");
    assert_eq!(source["programmeDateClaim"], "The Remixes [2016/2017]");
    assert_eq!(source["reportedSeconds"], 370.0);
    assert_eq!(source["mutableSource"], true);
    assert_eq!(source["recordingOrOriginalPressingVerified"], false);
    assert_eq!(source["alternativeRows"].as_array().unwrap().len(), 1);
    let (text, _) = projection(feed["entry"]["content"]["$t"].as_str().unwrap());
    for field in ["programmeExcerpt", "rowExcerpt"] {
        let row = &source[field];
        let start = row["start"].as_u64().unwrap() as usize;
        let end = row["end"].as_u64().unwrap() as usize;
        assert_eq!(&text[start..end], row["text"].as_str().unwrap());
    }
    for (from, to) in [
        ("North & South Dub", "South & North Dub"),
        ("North & South Dub", "North & South Vocal"),
        ("North & South Dub", "North & South Club Mix"),
        ("06:10", "06:12"),
        (HEADING, "Different Artist - Quartz Road (At Dawn)"),
        (HEADING, "River Artist - Another Programme"),
        ("<span>08).", "<span hidden>08)."),
    ] {
        let mut bad = feed.clone();
        bad["entry"]["content"]["$t"] = json!(feed["entry"]["content"]["$t"]
            .as_str()
            .unwrap()
            .replace(from, to));
        assert!(
            evidence(&target, &lead, &url, &id, &bad.to_string()).is_err(),
            "{from} -> {to}"
        );
    }
    let mut duplicate = feed.clone();
    duplicate["entry"]["content"]["$t"] = json!(format!(
        "<span>{HEADING}</span><br/>{ROW}<br/>{}<br/>{ROW}",
        feed["entry"]["content"]["$t"].as_str().unwrap()
    ));
    assert!(evidence(&target, &lead, &url, &id, &duplicate.to_string()).is_err());
    let mut duplicate = feed.clone();
    duplicate["entry"]["content"]["$t"] = json!(feed["entry"]["content"]["$t"]
        .as_str()
        .unwrap()
        .replace(ROW, &format!("{ROW}<br/>{ROW}")));
    assert!(evidence(&target, &lead, &url, &id, &duplicate.to_string()).is_err());
    for seconds in [368.9, 371.1] {
        assert!(evidence(
            &Target {
                seconds,
                ..fixture_target(&bound)
            },
            &lead,
            &url,
            &id,
            &feed.to_string()
        )
        .is_err());
    }
    assert!(
        evidence(
            &Target {
                seconds: 371.0,
                ..fixture_target(&bound)
            },
            &lead,
            &url,
            &id,
            &feed.to_string()
        )
        .is_ok(),
        "reuse the existing one-second metadata rounding policy"
    );
}

#[test]
fn programme_requires_bound_publication_and_same_day_update_not_url_year_or_later_history() {
    let bound = bound();
    let target = fixture_target(&bound);
    let lead = lead();
    let url = allowed_url(URL).unwrap();
    let (html, feed) = fixture();
    let id = identity(&url, &html).unwrap();
    for (field, value) in [
        ("published", "2016-04-12T10:00:00-07:00"),
        ("published", "2017-02-30T10:00:00-07:00"),
        ("published", "2999-04-12T10:00:00-07:00"),
        ("updated", "2999-04-12T11:00:00-07:00"),
        ("updated", "2017-04-13T11:00:00-07:00"),
        ("updated", "2017-04-12T09:59:59-07:00"),
        ("updated", "2017-04-12T23:30:00-12:00"),
    ] {
        let mut bad = feed.clone();
        bad["entry"][field]["$t"] = json!(value);
        assert!(
            evidence(&target, &lead, &url, &id, &bad.to_string()).is_err(),
            "{field} {value}"
        );
    }
    for bad in [
        html.replace("itemprop='postId'", "itemprop='other'"),
        html.replace("content='234'", "content='235'"),
        html.replace("itemprop='datePublished'", "itemprop='other'"),
        html.replace(
            "http://downloadsofthejulio.blogspot.com",
            "http://evil.example",
        ),
        format!("{html}<meta itemprop='postId' content='234'>"),
    ] {
        assert!(identity(&url, &bad)
            .and_then(|id| evidence(&target, &lead, &url, &id, &feed.to_string()))
            .is_err());
    }
    for (path, value) in [
        ("id", json!({"$t":"tag:blogger.com,1999:blog-123.post-235"})),
        (
            "link",
            json!([{"rel":"alternate","type":"text/html","href":"https://downloadsofthejulio.blogspot.com/2017/04/other.html"}]),
        ),
        ("content", json!({"type":"text","$t":ROW})),
        ("published", Value::Null),
        ("updated", Value::Null),
    ] {
        let mut bad = feed.clone();
        bad["entry"][path] = value;
        assert!(
            evidence(&target, &lead, &url, &id, &bad.to_string()).is_err(),
            "{path}"
        );
    }
    assert!(evidence(&target, &lead, &url, &id, "not json").is_err());
}

#[test]
fn programme_visible_projection_excludes_hidden_attribute_and_script_or_link_quotes() {
    let (text, nodes) = projection(
        r#"<script><meta itemprop='postId' content='9'>secret</script><span style='display: none'>hidden</span><span aria-hidden='true'>also hidden</span><span hidden>hidden too</span><a href='secret'>Visible &amp; text</a><br/>Next"#,
    );
    assert_eq!(text, "Visible & text\nNext");
    assert!(nodes.iter().all(|(_, s)| !s.contains("postId")));
}

#[tokio::test]
#[ignore = "requires retained native search/post/entry documents and original-seed copy; run explicitly with SOUNDROBE_TEST_PROGRAMME_RETAINED_DIR, SOUNDROBE_TEST_PROGRAMME_SEARCH_DOC and SOUNDROBE_TEST_PROGRAMME_MEDIA"]
async fn programme_retained_native_documents_bind_the_actual_seed_metadata() {
    let dir = PathBuf::from(
        std::env::var_os("SOUNDROBE_TEST_PROGRAMME_RETAINED_DIR").expect("retained documents"),
    );
    let path = PathBuf::from(
        std::env::var_os("SOUNDROBE_TEST_PROGRAMME_MEDIA").expect("original seed media"),
    );
    let html = std::fs::read_to_string(dir.join("post.body")).unwrap();
    let feed = std::fs::read_to_string(dir.join("entry.body")).unwrap();
    let post: Value =
        serde_json::from_slice(&std::fs::read(dir.join("post.json")).unwrap()).unwrap();
    let data = read_track_metadata_without_lyrics(&path).unwrap();
    let bound = RecordingSource::capture(&path).unwrap();
    let credits = validated_recording_credit(data.artist.as_deref(), &data.artists).unwrap();
    let target = Target {
        track: 0,
        title: data.title.as_deref().unwrap(),
        performer: data.artist.as_deref().unwrap(),
        album: data.album.as_deref(),
        album_artist: data.album_artist.as_deref(),
        seconds: data.duration,
        recording_id: None,
        credits,
        bound: &bound,
    };
    let search = std::fs::read_to_string(
        std::env::var_os("SOUNDROBE_TEST_PROGRAMME_SEARCH_DOC").expect("retained search response"),
    )
    .unwrap();
    let url = allowed_url(
        post["url"]
            .as_str()
            .or_else(|| post["requestedUrl"].as_str())
            .or_else(|| post["finalUrl"].as_str())
            .unwrap(),
    )
    .unwrap();
    let id = identity(&url, &html).unwrap();
    let query = search_url(&queried_artist(&target).unwrap());
    let replay = BTreeMap::from([
        (query.to_string(), (200, search)),
        (url.to_string(), (200, html.clone())),
        (id.feed.to_string(), (200, feed)),
    ]);
    let cache = CacheState::new_in(crate::commands::auto_tag::tests::temp_root().join("cache"));
    assert!(cache.initialize(None));
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let targets = [target];
    let (contexts, conflicts, diagnostics) = REPLAY
        .scope(replay, super::search(&targets, &http, &cache, &mut 3))
        .await;
    assert!(conflicts.is_empty(), "{diagnostics}");
    assert_eq!(contexts.len(), 1, "{diagnostics}");
    let source = &contexts[0].source;
    assert_eq!(contexts[0].year, "2009");
    assert_eq!(
        source["searchProof"]["selectedProjectionSha256"],
        source["contentProjectionSha256"]
    );
    assert_ne!(
        source["searchProof"]["selectedContentSha256"],
        source["contentSha256"]
    );
    let (post_text, _) = projection(&html);
    assert!(post_text.contains(source["programmeExcerpt"]["text"].as_str().unwrap()));
    assert!(post_text.contains(source["rowExcerpt"]["text"].as_str().unwrap()));
    assert_eq!(source["published"], "2009-08-15T11:48:00.000-07:00");
    assert_eq!(
        source["programmeDateClaim"],
        "(The Deluxe Edition Remixes) (Double Disc) [2008/2009]"
    );
    assert_eq!(source["reportedSeconds"], 370.0);
    assert!(source["alternativeRows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str().unwrap().contains("Club Mix")));
    println!("RETAINED_PROGRAMME_NATIVE_PARSER {}", source);
}

#[tokio::test]
async fn programme_year_reference_rejects_missing_wrong_field_value_and_stale_file() {
    let root = crate::commands::auto_tag::tests::temp_root();
    let album = root.join("River Artist/Quartz Road");
    let queue = WriteQueue::default();
    let path = paired_tests::make_track(
        &queue,
        &album,
        "Quartz Road (North & South Dub)",
        "Quartz Road",
        "River Artist",
        4,
        false,
    )
    .await;
    let (mut groups, _) = inventory(&album, &queue).unwrap();
    let mut scope = estimate_scope::Scope::default();
    scope.add_public_year_contexts(&[Context {
        track: 0,
        bound: &groups[0].tracks[0].bound,
        year: "2017".into(),
        source: json!({"kind":KIND}),
    }]);
    scope.add_version_genres(&[version_genre_context::Context {
        track: 0,
        bound: &groups[0].tracks[0].bound,
        values: vec!["Electronic".into()],
        source: json!({"kind":"version-genre"}),
    }]);
    for (reference, year, interpretation, reason) in [
        (Value::Null, "2017", INTERPRETATION, "unknown_reference"),
        (json!(1), "2017", INTERPRETATION, "wrong_field_reference"),
        (json!(0), "2016", INTERPRETATION, "unsupported_value"),
        (
            json!(0),
            "2017",
            "program",
            "unsupported_date_interpretation",
        ),
        (json!(0), "2017", INTERPRETATION, "accepted"),
    ] {
        let answer = Recommendation {
            track_years: vec![TrackYear {
                confidence: None,
                track: 0,
                year: Some(year.into()),
                interpretation: Some(interpretation.into()),
                basis: Some("Mutable programme publication-era estimate only".into()),
                reference: Some(reference),
            }],
            ..Default::default()
        };
        let decisions = scope.validate(&answer, Some("Quartz Road"), &groups);
        let receipt = &decisions[&(0, Field::Year)].receipt;
        assert_eq!(receipt["reason"], reason);
        if reason == "accepted" {
            assert!(receipt["inputSha256"].is_string());
        }
    }
    let answer = Recommendation {
        track_years: vec![TrackYear {
                confidence: None,
            track: 0,
            year: Some("2017".into()),
            interpretation: Some(INTERPRETATION.into()),
            basis: Some("Mutable programme publication-era estimate only".into()),
            reference: None,
        }],
        ..Default::default()
    };
    assert_eq!(
        scope.validate(&answer, Some("Quartz Road"), &groups)[&(0, Field::Year)].receipt["reason"],
        "missing_reference"
    );
    std::fs::write(&path, b"changed after source capture").unwrap();
    let mut answer = answer;
    answer.track_years[0].reference = Some(json!(0));
    assert_eq!(
        scope.validate(&answer, Some("Quartz Road"), &groups)[&(0, Field::Year)].receipt["reason"],
        "stale_source"
    );
    drop(scope);
    groups[0].tracks[0].data.year = Some("1999".into());
    assert!(
        targets(
            &groups,
            &LookupRequest::default(),
            &json!({}),
            &estimate_scope::Scope::default(),
            &[],
            &BTreeMap::new()
        )
        .is_empty(),
        "a populated year is never a programme research task"
    );
}

#[tokio::test]
async fn programme_native_fetch_enforces_mime_bounds_status_redirect_and_cancellable_streams() {
    use std::io::{Read, Write};
    for (response,expected) in [
        ("HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned(),None),
        ("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned(),Some("unexpected_content_type")),
        ("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),Some("http_error")),
        ("HTTP/1.1 302 Found\r\nLocation: https://evil.example/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),Some("http_error")),
        ("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 1048577\r\nConnection: close\r\n\r\n".to_owned(),Some("body_too_large")),
        (format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}","x".repeat(1048577)),Some("body_too_large")),
    ] {
        let listener=std::net::TcpListener::bind("127.0.0.1:0").unwrap();let url=reqwest::Url::parse(&format!("http://{}",listener.local_addr().unwrap())).unwrap();
        let server=std::thread::spawn(move || {let (mut stream,_)=listener.accept().unwrap();let mut request=[0;4096];let _=stream.read(&mut request);let _=stream.write_all(response.as_bytes());});
        let http=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(2)).build().unwrap();
        let result=fetch_document(&http,&url,"application/json").await;server.join().unwrap();
        if let Some(reason)=expected {assert_eq!(result.unwrap_err().0,reason);}else{assert_eq!(result.unwrap().2,"application/json; charset=UTF-8");}
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = reqwest::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4096];
        let _ = stream.read(&mut request);
        let _=stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{");
        std::thread::sleep(Duration::from_millis(120));
        let _ = stream.write_all(b"}");
    });
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    assert!(
        tokio::time::timeout(
            Duration::from_millis(30),
            fetch_document(&http, &url, "application/json")
        )
        .await
        .is_err(),
        "the parent cancellation select must be able to drop a pending document stream"
    );
    server.join().unwrap();
}
