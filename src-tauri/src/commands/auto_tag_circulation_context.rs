//! Read-only circulation metadata for estimates, never source-edition facts.
use super::*;

const ORIGIN: &str = "https://musify.club";
const MAX_BYTES: usize = 1024 * 1024;

fn key(value: &str) -> String {
    crate::infra::text::comparison_text(value)
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn same_credits(left: &str, right: &str) -> bool {
    let split = |s: &str| {
        crate::state::providers::split_artist_name_occurrences(&[
            crate::infra::text::comparison_text(s),
        ])
    };
    let left = split(left);
    let right = split(right);
    !left.is_empty()
        && left.len() == right.len()
        && left
            .iter()
            .zip(&right)
            .all(|(a, b)| exact_artist_identity(a, b))
}
fn track_url(value: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(value).ok()?;
    let path = Regex::new(r"^/track/[a-z0-9][a-z0-9-]*-[1-9][0-9]*$").unwrap();
    (url.origin().ascii_serialization() == ORIGIN
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && path.is_match(url.path()))
    .then_some(url)
}
fn search_links(html: &str, title: &str, artist: &str) -> Vec<String> {
    let tags = Regex::new(r#"(?s)<div\b[^>]*\bdata-widget="grid-player"[^>]*>"#).unwrap();
    let attrs = Regex::new(r#"\b(data-name|data-artist|data-track-id)="([^"]*)""#).unwrap();
    let links = Regex::new(r#"href="(/track/[a-z0-9][a-z0-9-]*-[1-9][0-9]*)""#).unwrap();
    let mut result = Vec::new();
    for tag in tags.find_iter(html) {
        let attributes: BTreeMap<_, _> = attrs
            .captures_iter(tag.as_str())
            .map(|c| (c[1].to_owned(), c[2].to_owned()))
            .collect();
        if attributes
            .get("data-name")
            .is_none_or(|s| key(s) != key(title))
            || attributes
                .get("data-artist")
                .is_none_or(|s| !same_credits(s, artist))
        {
            continue;
        }
        let Some(id) = attributes
            .get("data-track-id")
            .filter(|s| s.parse::<u64>().is_ok_and(|n| n > 0))
        else {
            continue;
        };
        for link in links
            .captures_iter(html)
            .filter(|c| c[1].ends_with(&format!("-{id}")))
        {
            let full = format!("{ORIGIN}{}", &link[1]);
            if track_url(&full).is_some() && !result.contains(&full) {
                result.push(full);
            }
        }
    }
    result
}
fn duration(value: &str) -> Option<f64> {
    let re = Regex::new(r"^PT(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?$").unwrap();
    let c = re.captures(value)?;
    let n = |i| c.get(i).map_or(Some(0), |v| v.as_str().parse::<u32>().ok());
    let seconds = u64::from(n(1)?) * 3600 + u64::from(n(2)?) * 60 + u64::from(n(3)?);
    (seconds > 0 && seconds <= 7200).then_some(seconds as f64)
}
fn recording_context(
    document: &Value,
    url: &str,
    title: &str,
    artist: &str,
    seconds: f64,
) -> Option<Value> {
    let parsed = track_url(url)?;
    if document["@type"] != "MusicRecording"
        || document["url"].as_str() != Some(url)
        || !seconds.is_finite()
        || seconds <= 0.0
        || key(document["name"].as_str()?) != key(title)
    {
        return None;
    }
    let artists = document["byArtist"]
        .as_array()?
        .iter()
        .map(|v| v["name"].as_str())
        .collect::<Option<Vec<_>>>()?;
    if !same_credits(&artists.join("&"), artist) {
        return None;
    }
    let length = duration(document["duration"].as_str()?)?;
    if (length - seconds).abs() > 1.0 {
        return None;
    }
    let date = document["datePublished"].as_str()?;
    let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?;
    let year = time::Date::parse(date, &format).ok()?.year();
    if !(1900..=time::OffsetDateTime::now_utc().year()).contains(&year) {
        return None;
    }
    let program = safe_text(document["inAlbum"]["name"].as_str())?;
    let genres = document["genre"]
        .as_array()?
        .iter()
        .filter_map(|v| safe_text(v.as_str()))
        .take(8)
        .collect::<Vec<_>>();
    Some(
        json!({"provider":"musify","sourceId":parsed.path().rsplit('-').next()?,"title":safe_text(Some(title))?,
        "performer":safe_text(Some(artist))?,"seconds":length,"program":program,"year":year.to_string(),"genres":genres,
        "scope":"documented_circulation_only_not_original_release"}),
    )
}
async fn fetch(http: &reqwest::Client, url: reqwest::Url) -> Result<String, String> {
    for attempt in 0..2 {
        let mut response = match http
            .get(url.clone())
            .header(
                reqwest::header::USER_AGENT,
                concat!(
                    "Soundrobe/",
                    env!("CARGO_PKG_VERSION"),
                    " metadata research"
                ),
            )
            .timeout(Duration::from_secs(9))
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) if attempt == 0 && (error.is_connect() || error.is_timeout()) => {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            Err(_) => return Err("circulation_request_failed".into()),
        };
        if response.url().origin() != url.origin() {
            return Err("circulation_unexpected_origin".into());
        }
        if !response.status().is_success() {
            let code = response.status().as_u16();
            let delay = crate::infra::http::retry_after_seconds(&response).unwrap_or(1);
            if attempt == 0 && matches!(code, 429 | 502 | 503 | 504) && delay <= 3 {
                tokio::time::sleep(Duration::from_secs(delay)).await;
                continue;
            }
            return Err(format!("circulation_http_{code}"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "circulation_body_failed")?
        {
            if bytes.len() + chunk.len() > MAX_BYTES {
                return Err("circulation_body_too_large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        return String::from_utf8(bytes).map_err(|_| "circulation_invalid_utf8".into());
    }
    Err("circulation_request_exhausted".into())
}
async fn acquire(
    http: &reqwest::Client,
    title: &str,
    artist: &str,
    seconds: f64,
) -> Result<Acquisition, String> {
    let mut search = reqwest::Url::parse(&format!("{ORIGIN}/search")).unwrap();
    search
        .query_pairs_mut()
        .append_pair("searchText", &format!("{artist} {title}"));
    let html = fetch(http, search).await?;
    let links = search_links(&html, title, artist);
    if links.len() > 3 {
        return Err("circulation_excessive_exact_candidates".into());
    }
    let mut details = Vec::new();
    for link in links {
        let body = fetch(http, track_url(&link).ok_or("invalid_circulation_url")?).await;
        details.push((link, body));
    }
    Ok(process_details(details, title, artist, seconds))
}

#[derive(Default)]
struct Acquisition {
    contexts: Vec<Value>,
    receipts: Vec<Value>,
    outcomes: Vec<Value>,
}
fn process_details(
    details: Vec<(String, Result<String, String>)>,
    title: &str,
    artist: &str,
    seconds: f64,
) -> Acquisition {
    let scripts = Regex::new(
        r#"(?is)<script\b[^>]*type=["']application/ld\+json["'][^>]*>(.*?)</script\s*>"#,
    )
    .unwrap();
    let mut contexts = Vec::new();
    let mut receipts = Vec::new();
    let mut outcomes = Vec::new();
    for (link, body) in details {
        let body = match body {
            Ok(body) => body,
            Err(reason) => {
                outcomes.push(json!({"sourceUrl":link,"status":"unavailable","reason":reason}));
                continue;
            }
        };
        let rows: Vec<_> = scripts
            .captures_iter(&body)
            .filter_map(|c| serde_json::from_str::<Value>(&c[1]).ok())
            .filter(|v| v["@type"] == "MusicRecording")
            .collect();
        if rows.len() != 1 {
            outcomes.push(json!({"sourceUrl":link,"status":if rows.is_empty(){"malformed_recording_metadata"}else{"ambiguous_recording_metadata"},"bodySha256":format!("{:x}",Sha256::digest(body.as_bytes()))}));
            continue;
        }
        if let Some(context) = recording_context(&rows[0], &link, title, artist, seconds) {
            receipts.push(json!({"sourceUrl":link,"responseBody":body,"bodySha256":format!("{:x}",Sha256::digest(body.as_bytes())),"metadata":context,"recordingDocument":{
                "@type":rows[0]["@type"],"url":rows[0]["url"],"name":rows[0]["name"],
                "byArtist":rows[0]["byArtist"],"duration":rows[0]["duration"],"datePublished":rows[0]["datePublished"],
                "inAlbum":rows[0]["inAlbum"],"genre":rows[0]["genre"]}}));
            contexts.push(context);
            outcomes.push(json!({"sourceUrl":link,"status":"compatible_context"}));
        } else {
            outcomes.push(json!({"sourceUrl":link,"status":"incompatible_recording_metadata","bodySha256":format!("{:x}",Sha256::digest(body.as_bytes()))}));
        }
    }
    Acquisition {
        contexts,
        receipts,
        outcomes,
    }
}
fn research_credit(artist: Option<&str>, artists: &[String]) -> Option<String> {
    let scalar = artist.and_then(|s| safe_text(Some(s)));
    if artist.is_some_and(|s| !s.trim().is_empty()) && scalar.is_none() {
        return None;
    }
    let structured = artists
        .iter()
        .map(|s| safe_text(Some(s)).map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    validated_recording_credit(scalar, &structured).map(|names| names.join("&"))
}
pub(super) async fn gather(tracks: &[Track], order: &[usize], cancelled: &AtomicBool, cache: &crate::state::sqlite::CacheState) -> Value {
    let http = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(http) => http,
        Err(_) => return json!({"contexts":[],"status":"client_unavailable"}),
    };
    const TRACK_LIMIT: usize = 3;
    let mut contexts = Vec::new();
    let mut attempts = Vec::new();
    let mut queried = 0;
    for &index in order {
        if queried == TRACK_LIMIT || cancelled.load(Ordering::Acquire) {
            break;
        }
        let Some(track) = tracks.get(index) else { continue; };
        let (Some(title), Some(artist)) = (
            safe_text(track.data.title.as_deref()),
            research_credit(track.data.artist.as_deref(), &track.data.artists),
        ) else {
            attempts.push(json!({"track":index,"status":"held","reason":"local_recording_metadata_incompatible"}));
            continue;
        };
        if !track.data.duration.is_finite() || track.data.duration <= 0.0 {
            attempts.push(json!({"track":index,"status":"held","reason":"invalid_local_duration"}));
            continue;
        }
        queried += 1;
        match acquire(&http, title, &artist, track.data.duration).await {
            Ok(collected) => {
                let Acquisition {
                    contexts: rows,
                    receipts,
                    outcomes,
                } = collected;
                let incomplete = outcomes.iter().any(|r| {
                    matches!(
                        r["status"].as_str(),
                        Some(
                            "unavailable"
                                | "malformed_recording_metadata"
                                | "ambiguous_recording_metadata"
                        )
                    )
                });
                let status = match (rows.is_empty(), incomplete) {
                    (false, false) => "context_found",
                    (false, true) => "partial_context",
                    (true, true) => "unavailable_or_incomplete",
                    (true, false) => "no_compatible_recording",
                };
                attempts.push(
                    json!({"track":index,"status":status,"receipts":receipts,"lookups":outcomes}),
                );
                for mut context in rows {
                    let proof = receipts.iter().find(|receipt| receipt["metadata"] == context).cloned();
                    context["track"] = json!(index);
                    if let Some(proof) = proof {
                        let allowed_year = context["year"].as_str().unwrap().to_owned();
                        let source = json!({"provider":"musify","sourceId":context["sourceId"],
                            "date":proof["recordingDocument"]["datePublished"]});
                        bind_year_context(&mut context, &track.bound, &allowed_year,
                            OrdinaryYearKind::CirculationRecording, source, proof, cache);
                    }
                    contexts.push(context);
                }
            }
            Err(reason) => {
                attempts.push(json!({"track":index,"status":"unavailable","reason":reason}))
            }
        }
    }
    json!({"contexts":contexts,"attempts":attempts,"searchScope":"bounded_not_exhaustive","eligibleTracks":order.len(),"trackLimit":TRACK_LIMIT})
}

#[cfg(test)]
mod tests {
    use super::*;
    const PAGE: &str =
        include_str!("../../../test/fixtures/tauri/album-context/circulation-recording.json");
    const SEARCH: &str =
        include_str!("../../../test/fixtures/tauri/album-context/circulation-search.html");
    const URL: &str =
        "https://musify.club/track/chris-brown-yeah-x3-robots-with-rayguns-remix-4783742";
    const TITLE: &str = "Yeah X3 (Robots With Rayguns Remix)";
    #[tokio::test]
    async fn circulation_requests_identify_the_app_and_retry_only_bounded_transient_failures() {
        use std::sync::atomic::AtomicUsize;
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let (base, stop, server) =
            super::super::super::collection_tests::review_fixture_server(move |request| {
                let identified = request
                    .lines()
                    .filter_map(|s| s.split_once(':'))
                    .any(|(k, v)| {
                        k.eq_ignore_ascii_case("user-agent") && v.trim().starts_with("Soundrobe/")
                    });
                if !identified {
                    return ("403 Forbidden".into(), "missing app identification".into());
                }
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    ("503 Service Unavailable".into(), "temporary".into())
                } else {
                    ("200 OK".into(), "metadata".into())
                }
            });
        let answer = fetch(&reqwest::Client::new(), reqwest::Url::parse(&base).unwrap()).await;
        drop(stop);
        server.join().unwrap();
        assert_eq!(answer.as_deref(),Ok("metadata"),"a metadata request identifies the app and a single transient recovery must not be treated as an absent recording");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn partial_circulation_failure_retains_available_evidence_and_distinguishes_bad_documents() {
        let body = format!("<script type=\"application/ld+json\">{PAGE}</script>");
        let result = process_details(
            vec![
                (URL.into(), Ok(body)),
                (
                    "https://musify.club/track/alternative-42".into(),
                    Err("circulation_http_503".into()),
                ),
            ],
            TITLE,
            "Chris Brown",
            312.555,
        );
        assert_eq!(result.contexts.len(), 1);
        assert_eq!(result.receipts.len(), 1);
        assert!(result.outcomes.iter().any(|r| r["status"] == "unavailable"));
        let malformed = process_details(
            vec![(URL.into(), Ok("<div>No structured metadata</div>".into()))],
            TITLE,
            "Chris Brown",
            312.555,
        );
        assert!(malformed.contexts.is_empty());
        assert!(
            malformed
                .outcomes
                .iter()
                .any(|r| r["status"] == "malformed_recording_metadata"),
            "malformed data is not evidence that no recording exists"
        );
    }

    #[test]
    fn circulation_binding_keeps_captured_structured_performers() {
        let artist =
            research_credit(Some("Chris Brown"), &["Chris Brown".into(), "Guest".into()]).unwrap();
        let row: Value = serde_json::from_str(PAGE).unwrap();
        assert!(recording_context(&row,URL,TITLE,&artist,312.555).is_none(),"a scalar caption cannot hide an explicitly captured guest when binding recording evidence");
    }

    #[test]
    fn circulation_search_keeps_exact_named_versions_and_performers_without_media_links() {
        assert_eq!(search_links(SEARCH,TITLE,"Chris Brown"),vec![URL.to_owned()],"bounded metadata discovery must find the exact remix before its year can inform an estimate");
        assert!(search_links(SEARCH, "Yeah X3 (Radio Edit)", "Chris Brown").is_empty());
        assert!(search_links(SEARCH, TITLE, "Rihanna").is_empty());
    }
    #[test]
    fn circulation_context_also_binds_an_independent_artist_without_borrowing_credits() {
        let row: Value = serde_json::from_str(include_str!(
            "../../../test/fixtures/tauri/album-context/circulation-pharrell.json"
        ))
        .unwrap();
        let url =
            "https://musify.club/track/pharrell-williams-happy-robots-with-rayguns-remix-4783747";
        assert_eq!(
            recording_context(
                &row,
                url,
                "Happy (Robots With Rayguns Remix)",
                "Pharrell Williams",
                242.75
            )
            .unwrap()["year"],
            "2014"
        );
        assert!(recording_context(
            &row,
            url,
            "Happy (Robots With Rayguns Remix)",
            "Chris Brown",
            242.75
        )
        .is_none());
    }

    #[test]
    fn circulation_date_is_scoped_to_an_exact_recording_tuple_not_an_original_pressing() {
        let row: Value = serde_json::from_str(PAGE).unwrap();
        let found=recording_context(&row,URL,TITLE,"Chris Brown",312.555).expect("source title/credit/duration plus explicit publication date supports only a circulation-year context");
        assert_eq!(found["year"], "2014");
        assert_eq!(
            found["scope"],
            "documented_circulation_only_not_original_release"
        );
        assert!(
            recording_context(&row, URL, "Yeah X3 (Club Mix)", "Chris Brown", 312.555).is_none()
        );
        assert!(recording_context(&row, URL, TITLE, "Other", 312.555).is_none());
        assert!(recording_context(&row, URL, TITLE, "Chris Brown", 219.0).is_none());
        assert!(recording_context(
            &row,
            "https://musify.club.evil/track/entry-4783742",
            TITLE,
            "Chris Brown",
            312.555
        )
        .is_none());
        let mut wrong = row.clone();
        wrong["datePublished"] = json!("2014-99-99");
        assert!(recording_context(&wrong, URL, TITLE, "Chris Brown", 312.555).is_none());
        wrong = row.clone();
        wrong["url"] = json!("https://musify.club/track/other-1");
        assert!(recording_context(&wrong, URL, TITLE, "Chris Brown", 312.555).is_none());
    }
}
