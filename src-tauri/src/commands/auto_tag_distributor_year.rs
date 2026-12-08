//! Recover an issue year from a captured distributor program and corroborating catalog.
use super::interlude_program::{aligned_preview_match, discover, ProgramEvidence};
use super::*;
use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};

const KUWO: &str = "https://search.kuwo.cn/r.s";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_TRACKS: usize = 24;

#[path = "auto_tag_distributor_occurrence.rs"]
mod distributor_occurrence;

#[path = "auto_tag_distributor_credits.rs"]
mod distributor_credits;

#[path = "auto_tag_distributor_live_program.rs"]
pub(in crate::commands::auto_tag) mod distributor_live_program;

// The public catalog writes JSON with single-quoted strings. Normalize only
// that string syntax, then let serde_json validate the complete document.
pub(super) fn distributor_json(payload: &str) -> Option<Value> {
    if let Ok(json) = serde_json::from_str(payload) {
        return Some(json);
    }
    let mut normalized = String::with_capacity(payload.len());
    let mut quoted = false;
    let mut input = payload.chars();
    while let Some(ch) = input.next() {
        match ch {
            '\'' => {
                quoted = !quoted;
                normalized.push('"');
            }
            '\\' if quoted => {
                let escaped = input.next()?;
                if escaped != '\'' {
                    normalized.push('\\');
                }
                normalized.push(escaped);
            }
            '"' if quoted => normalized.push_str("\\\""),
            '"' | '\\' => return None,
            ch => normalized.push(ch),
        }
    }
    if quoted {
        return None;
    }
    serde_json::from_str(&normalized).ok()
}

#[derive(Deserialize)]
struct Program {
    albumid: String,
    name: String,
    artist: String,
    #[serde(rename = "pub")]
    issued: String,
    hts_img: String,
    #[serde(default)]
    info: String,
    songnum: String,
    musiclist: Vec<Song>,
    #[serde(default, rename = "tag")]
    genre_tags: Value,
}

#[derive(Deserialize)]
struct Song {
    #[serde(rename = "albumId")]
    album_id: u64,
    musicrid: String,
    songname: String,
    artist: String,
    duration: String,
    #[serde(default)]
    track: String,
    #[serde(default, rename = "MINFO")]
    format_info: String,
    #[serde(default, rename = "releasedate")]
    release_date: String,
}

pub(super) use distributor_occurrence::bind_remix_program;
pub(super) use distributor_occurrence::gather as gather_occurrence;
pub(super) use distributor_occurrence::gather_album_context;
pub(super) use distributor_occurrence::program_version_title;
pub(super) use distributor_occurrence::local_note_context;
pub(super) use distributor_occurrence::gather_recorded_single;
pub(super) use distributor_occurrence::gather_remix_year;
pub(super) use distributor_occurrence::gather_archived_medium;
pub(super) use distributor_occurrence::gather_single_position;
pub(super) use distributor_occurrence::research_edition_key;
pub(super) use distributor_occurrence::{retail_artwork_matches, trusted_retail_artwork_url};
pub(super) use distributor_credits::gather as gather_credits;

impl Program {
    fn release_year(&self) -> Option<&str> {
        date_year(&self.issued)
    }
}

pub(super) fn date_year(date: &str) -> Option<&str> {
    let date = date.get(..10)?;
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    if !year.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let numeric_year: i32 = year.parse().ok()?;
    let month = time::Month::try_from(month.parse::<u8>().ok()?).ok()?;
    time::Date::from_calendar_date(numeric_year, month, day.parse().ok()?).ok()?;
    (numeric_year > 1900).then_some(year)
}

fn parse_program(value: Value, requested: &str) -> Option<Program> {
    let album: Program = serde_json::from_value(value).ok()?;
    album.release_year()?;
    let id: u64 = requested.parse().ok()?;
    let count = album.musiclist.len();
    let mut tracks = BTreeSet::new();
    (album.albumid == requested
        && album.songnum.parse::<usize>().ok() == Some(count)
        && (1..=MAX_TRACKS).contains(&count)
        && album.musiclist.iter().all(|song| {
            song.album_id == id
                && song.musicrid.parse::<u64>().is_ok_and(|id| id > 0)
                && tracks.insert(&song.musicrid)
        }))
    .then_some(album)
}

#[cfg(test)]
#[test]
fn a_complete_distributor_single_can_supply_one_program_occurrence() {
    let mut source = json!({"albumid":"42","name":"Song (feat. Guest) - Single","artist":"Lead&Guest",
        "pub":"2013-06-05","hts_img":"","songnum":"1","musiclist":[
            {"albumId":42,"musicrid":"10","songname":"Song","artist":"Lead&Guest","duration":"205","track":"1"}
        ]});
    assert_eq!(parse_program(source.clone(), "42").map(|p| p.musiclist.len()), Some(1));
    source["songnum"] = "2".into();
    assert!(parse_program(source, "42").is_none());
}

#[tokio::test]
async fn an_unavailable_distributor_response_can_be_recovered_without_weakening_evidence() {
    use std::sync::atomic::AtomicUsize;

    let attempts = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = attempts.clone();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |_| {
        if observed.fetch_add(1, Ordering::Relaxed) == 0 {
            ("503 Service Unavailable".into(), "temporarily unavailable".into())
        } else {
            ("200 OK".into(), "complete provider evidence".into())
        }
    });
    let url = reqwest::Url::parse(&base).unwrap();
    let result = fetch(&reqwest::Client::new(), url, &[]).await;
    drop(stop);
    server.join().unwrap();

    assert_eq!(result.unwrap(), b"complete provider evidence");
    assert_eq!(attempts.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn a_throttled_catalog_lookup_retries_before_declaring_the_program_unavailable() {
    use std::sync::atomic::AtomicUsize;

    let attempts = std::sync::Arc::new(AtomicUsize::new(0));
    let observed = attempts.clone();
    let (base, stop, server) = super::super::collection_tests::review_fixture_server(move |_| {
        if observed.fetch_add(1, Ordering::Relaxed) == 0 {
            ("429 Too Many Requests".into(), "rate limited".into())
        } else {
            ("200 OK".into(), "complete provider evidence".into())
        }
    });
    let result = fetch(&reqwest::Client::new(), reqwest::Url::parse(&base).unwrap(), &[]).await;
    drop(stop);
    assert_eq!(server.join().unwrap().len(), 2);
    assert_eq!(result.unwrap(), b"complete provider evidence");
}

#[cfg(test)]
#[tokio::test]
async fn quality_four_catalog_receipt_preserves_actual_success_status_and_raw_body() {
    for status in ["200 OK","203 Non-Authoritative Information"] {
        let raw="{ 'pn': '0', 'albumlist': [], 'total': '0' }";
        let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |_|(status.into(),raw.into()));
        let result=catalog_at(&reqwest::Client::new(),&reqwest::Url::parse(&base).unwrap(),&[("pn","0")]).await.unwrap();
        drop(stop);assert_eq!(server.join().unwrap().len(),1);
        assert_eq!(result.status,status[..3].parse::<u16>().unwrap());assert_eq!(result.body,raw);
        assert_eq!(result.response_url,format!("{base}/?pn=0"));
        assert!(result.data.is_ok());
    }
}

pub(super) async fn fetch(
    client: &reqwest::Client,
    url: reqwest::Url,
    query: &[(&str, &str)],
) -> Result<Vec<u8>, String> {
    fetch_receipted(client, url, query).await.map(|receipt| receipt.0)
}

pub(super) async fn fetch_receipted(
    client: &reqwest::Client,
    url: reqwest::Url,
    query: &[(&str, &str)],
) -> Result<(Vec<u8>, u16, String), String> {
    let origin = url.origin();
    let request = || async {
        if url.host_str() == Some("musicbrainz.org") {
            crate::state::providers::wait_for_musicbrainz(url.as_str()).await;
        }
        let request = client.get(url.clone());
        let request = if query.is_empty() { request } else { request.query(query) };
        request.timeout(Duration::from_secs(9)).send().await
    };
    let mut received = request().await;
    let retry_delay = match &received {
        Err(error) if error.is_timeout() || error.is_connect() => Some(Duration::from_secs(1)),
        Ok(response) if response.url().origin() == origin
            && matches!(response.status().as_u16(), 429 | 502 | 503 | 504) =>
        {
            let seconds = crate::infra::http::retry_after_seconds(response).unwrap_or(1);
            (seconds <= 3).then(|| Duration::from_secs(seconds))
        }
        _ => None,
    };
    if let Some(delay) = retry_delay {
        tokio::time::sleep(delay).await;
        received = request().await;
    }
    let mut response = received.map_err(|_| "request_failed")?;
    if response.url().origin() != origin {
        return Err("unexpected_origin".into());
    }
    if !response.status().is_success() {
        return Err(format!("http_{}", response.status().as_u16()));
    }
    let status = response.status().as_u16();
    let response_url = response.url().to_string();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "body_failed")? {
        if bytes.len().saturating_add(chunk.len()) > MAX_BYTES {
            return Err("body_too_large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, status, response_url))
}

struct CatalogResponse<T> {
    data: Result<T, String>,
    body: String,
    status: u16,
    response_url: String,
}

impl<T> CatalogResponse<T> {
    fn parse<U>(self, parse: impl FnOnce(T) -> Result<U, String>) -> CatalogResponse<U> {
        CatalogResponse { data: self.data.and_then(parse), body: self.body,
            status: self.status, response_url: self.response_url }
    }
}

async fn catalog_at(
    client: &reqwest::Client,
    url: &reqwest::Url,
    query: &[(&str, &str)],
) -> Result<CatalogResponse<Value>, String> {
    let (bytes, status, response_url) = fetch_receipted(client, url.clone(), query).await?;
    let body = String::from_utf8(bytes).map_err(|_| "invalid_catalog")?;
    let data = distributor_json(&body).ok_or("invalid_catalog".into());
    Ok(CatalogResponse { data, body, status, response_url })
}


fn cover_url(value: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(value).ok()?;
    let allowed = [
        "img1.kuwo.cn",
        "img2.kuwo.cn",
        "img3.kuwo.cn",
        "img4.kuwo.cn",
    ];
    (url.scheme() == "https"
        && url.host_str().is_some_and(|host| allowed.contains(&host))
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path().starts_with("/star/albumcover/")
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn matches_distributor_song(local: &LocalTrack, song: &Song) -> bool {
    let recording = TrackCandidate {
        title: Some(crate::infra::text::comparison_text(&song.songname)),
        artist: Some(crate::infra::text::comparison_text(&song.artist)),
        length: song.duration.parse::<f64>().ok(),
        ..Default::default()
    };
    // The distributor truncates duration to whole seconds. Older files
    // can also include a small amount of encoder padding.
    matched_recording(local, &recording, false) == RecordingMatch::Exact
}

fn matches_program(album: &Program, tracks: &[LocalTrack]) -> bool {
    if album.musiclist.len() != tracks.len() {
        return false;
    }
    let mut mapped = BTreeSet::new();
    tracks.iter().all(|local| {
        let mut matches = album
            .musiclist
            .iter()
            .filter(|song| matches_distributor_song(local, song));
        matches
            .next()
            .is_some_and(|song| mapped.insert(&song.musicrid))
            && matches.next().is_none()
    })
}

fn catalog_title(name: &str) -> String {
    crate::infra::text::comparison_text(name)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn store_family(name: &str, local_album: &str) -> bool {
    let key = catalog_title(name);
    let base = catalog_title(local_album);
    key == base
        || [
            " - single",
            " (remixes) - ep",
            " (remixes)",
            " (remixes) - single",
        ]
        .iter()
        .any(|suffix| key.strip_suffix(suffix) == Some(base.as_str()))
}

async fn corroboration(
    local: &LocalTrack,
    ids: &BTreeSet<u64>,
    rows: &[AppleTrack],
    year: &str,
    cancelled: &AtomicBool,
) -> Option<String> {
    let mut possible = Vec::new();
    for id in ids {
        let collection = rows
            .iter()
            .find(|row| row.wrapper_type == "collection" && row.collection_id == *id)?;
        let songs: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.wrapper_type == "track" && row.kind == "song" && row.collection_id == *id
            })
            .collect();
        if collection.track_count == 0
            || songs.len() != collection.track_count as usize
            || !store_family(&collection.collection_name, &local.album)
            || !exact_artist_identity(&collection.artist_name, &local.album_artist)
        {
            return None;
        }
        for row in songs {
            let reference = TrackCandidate {
                title: Some(row.track_name.clone()),
                artist: Some(row.artist_name.clone()),
                length: Some(row.track_time_millis),
                ..Default::default()
            };
            match matched_recording(local, &reference, true) {
                RecordingMatch::None => continue,
                RecordingMatch::AlternateSpelling => return None,
                RecordingMatch::Exact => {}
            }
            if date_year(&collection.release_date) != Some(year)
                || date_year(&row.release_date) != Some(year)
                || row.track_id == 0
                || row.collection_name != collection.collection_name
            {
                return None;
            }
            possible.push(row);
        }
    }
    if possible.is_empty() || cancelled.load(Ordering::Acquire) {
        return None;
    }
    let source = local.track.source.as_ref()?;
    let fingerprint = raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled)
        .await
        .ok()?;
    for row in possible.into_iter().take(3) {
        if aligned_preview_match(&row.preview_url, &fingerprint, cancelled).await == Some(true) {
            return Some(format!(
                "https://music.apple.com/nz/album/{}?i={}",
                row.collection_id, row.track_id
            ));
        }
    }
    None
}

pub(super) async fn gather(
    folder: &Path,
    tracks: &[LocalTrack],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut result = ProgramEvidence::default();
    let Some(first) = tracks.first() else {
        return Ok(result);
    };
    // Offline replay supplies a loopback storefront. Keep this public-only
    // adapter dark in those profiles, even if a fixture has source provenance.
    if services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || !(2..=MAX_TRACKS).contains(&tracks.len())
        || !tracks.iter().any(|l| l.fields.contains(&Field::Year))
        || tracks.iter().any(|l| {
            l.musicbrainz_release_id.is_some()
                || l.discogs_release_id.is_some()
                || l.track
                    .source
                    .as_ref()
                    .and_then(|s| read_track_metadata_without_lyrics(&s.path).ok())
                    .and_then(|m| m.comment)
                    .as_deref()
                    != Some("酷我音乐")
        })
        || cancelled.load(Ordering::Acquire)
    {
        return Ok(result);
    }
    let title = catalog_title(&first.album);
    if title.is_empty()
        || tracks
            .iter()
            .any(|track| catalog_title(&track.album) != title)
    {
        return Ok(result);
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let term = format!("{} {}", first.album_artist, first.album);
    let search = distributor_occurrence::search_programs(&client, &term, "100").await?;
    let matches: BTreeSet<_> = search
        .iter()
        .filter(|item| {
            item["name"]
                .as_str()
                .is_some_and(|name| catalog_title(name) == title)
                && item["artist"]
                    .as_str()
                    .is_some_and(|artist| exact_artist_identity(artist, &first.album_artist))
        })
        .filter_map(|item| {
            item["albumid"]
                .as_str()
                .filter(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
        })
        .collect();
    if !(1..=3).contains(&matches.len()) {
        result.diagnostic =
            json!({"status":"distributor_search_inconclusive","candidateCount":matches.len()});
        return Ok(result);
    }
    let mut compatible = Vec::new();
    for id in matches {
        if cancelled.load(Ordering::Acquire) {
            return Ok(result);
        }
        let album = distributor_occurrence::get_program(&client, id).await?;
        if catalog_title(&album.name) != title
            || !exact_artist_identity(&album.artist, &first.album_artist)
            || !matches_program(&album, tracks)
        {
            continue;
        }
        let cover = cover_url(&album.hts_img).ok_or("untrusted_distributor_artwork")?;
        let body = fetch(&client, cover, &[]).await?;
        if linked_single::same_artwork(folder, &body).is_some() {
            compatible.push(album);
        }
    }
    let [album] = compatible.as_slice() else {
        result.diagnostic =
            json!({"status":"distributor_program_unbound","matchingPrograms":compatible.len()});
        return Ok(result);
    };
    if tracks
        .iter()
        .filter_map(|track| track.year.as_deref())
        .any(|year| Some(year) != album.release_year())
    {
        result.diagnostic =
            json!({"status":"distributor_year_conflicts_with_existing","albumId":album.albumid});
        return Ok(result);
    }
    let term = format!("{} {}", first.album_artist, first.album);
    let search = discover(
        services,
        "search",
        &[
            ("term", &term),
            ("entity", "album"),
            ("country", "nz"),
            ("limit", "40"),
        ],
    )
    .await?;
    let ids: BTreeSet<_> = search
        .iter()
        .filter(|row| {
            row.wrapper_type == "collection"
                && row.collection_id != 0
                && store_family(&row.collection_name, &first.album)
                && exact_artist_identity(&row.artist_name, &first.album_artist)
        })
        .map(|row| row.collection_id)
        .collect();
    if !(1..=4).contains(&ids.len()) || cancelled.load(Ordering::Acquire) {
        result.diagnostic =
            json!({"status":"corroborating_programs_inconclusive","albumId":album.albumid});
        return Ok(result);
    }
    let id_parameter = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let rows = discover(
        services,
        "lookup",
        &[
            ("id", &id_parameter),
            ("entity", "song"),
            ("country", "nz"),
            ("limit", "100"),
        ],
    )
    .await?;
    let year = album.release_year().expect("validated distributor year");
    let url = format!("https://www.kuwo.cn/album_detail/{}", album.albumid);
    for local in tracks
        .iter()
        .filter(|track| track.fields.contains(&Field::Year))
    {
        if let Some(retail) = corroboration(local, &ids, &rows, year, cancelled).await {
            observe(
                local,
                &mut result.observations,
                Field::Year,
                json!(year),
                "Kuwo",
                &url,
            );
            observe(
                local,
                &mut result.observations,
                Field::Year,
                json!(year),
                "Apple",
                &retail,
            );
        }
    }
    result.diagnostic = json!({"status":"distributor_program_matched","albumId":album.albumid,
        "year":year,"matchedTracks":tracks.len(),"corroboratedYears":result.observations.len()/2});
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distributor_catalog_requires_a_complete_unambiguous_release() {
        let program = r#"{'albumid':'42','artist':'A &amp; B','name':'Artist&apos;s Song','pub':'2011-09-05','songnum':'2','hts_img':'https://img3.kuwo.cn/star/albumcover/cover.jpg','musiclist':[{'albumId':42,'musicrid':'100','songname':'Artist&apos;s Song','duration':'252','artist':'A &amp; B'},{'albumId':42,'musicrid':'101','songname':'Artist&apos;s Song (Remix)','duration':'377','artist':'A &amp; B'}]}"#;
        let decoded = distributor_json(program).unwrap();
        let catalog = parse_program(decoded.clone(), "42").unwrap();
        assert_eq!(catalog.release_year(), Some("2011"));
        assert_eq!(catalog.musiclist.len(), 2);
        assert!(parse_program(decoded.clone(), "43").is_none());
        let mut wrong_album = decoded.clone();
        wrong_album["musiclist"][1]["albumId"] = json!(43);
        assert!(parse_program(wrong_album, "42").is_none());
        let mut duplicate = decoded.clone();
        duplicate["musiclist"][1]["musicrid"] = json!("100");
        assert!(parse_program(duplicate, "42").is_none());
        let mut incomplete = decoded;
        incomplete["musiclist"].as_array_mut().unwrap().pop();
        assert!(parse_program(incomplete, "42").is_none());
        assert!(distributor_json(r#"{'broken':'quoted'javascript'}"#).is_none());
        assert_eq!(date_year("2000-02-29T12:00:00Z"), Some("2000"));
        assert_eq!(date_year("2011-02-29"), None);
        assert_eq!(date_year("+201-09-05"), None);
        assert!(cover_url("https://127.0.0.1/star/albumcover/not-a-cover.jpg").is_none());
        assert!(store_family(
            "Artist's Song (Remixes) - EP",
            "Artist's Song"
        ));
        assert!(!store_family(
            "Artist's Song (2020 Remaster)",
            "Artist's Song"
        ));
        assert_ne!(
            catalog_title("Artist's&nbsp;Song disc 2"),
            catalog_title("Artist's Song")
        );
        assert_eq!(
            distributor_json(r#"{'quoted':'say "hi"\'s'}"#).unwrap()["quoted"],
            "say \"hi\"'s"
        );
    }
}
