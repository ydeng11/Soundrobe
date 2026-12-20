//! A timed live video chapter can corroborate a scoped programme year estimate.
use super::*;
use reqwest::{Client, StatusCode, Url};
use std::sync::OnceLock;
use tokio::time::{sleep, timeout_at, Instant};

const PROVIDER: &str = "musik-sammler";
const SITE: &str = "https://www.musik-sammler.de/";
const CACHE_SCOPE: &str = "musik-sammler-video-program-v1";
const MAX_QUERIES: usize = 2;
const MAX_BODY_BYTES: usize = 512 * 1024;
const DEADLINE: Duration = Duration::from_secs(12);

#[derive(Default)]
pub(super) struct Evidence {
    pub(super) years: Vec<YearContext>,
    attempts: Vec<Value>,
    proofs: Vec<Value>,
}

pub(super) struct YearContext {
    pub(super) track: usize,
    pub(super) year: String,
    pub(super) source: Value,
}

impl Evidence {
    pub(super) fn public_status(&self) -> impl Iterator<Item = Value> + '_ {
        self.attempts
            .iter()
            .map(|row| json!({"provider":PROVIDER,"status":row["status"]}))
    }

    pub(super) fn attach(&self, mut diagnostic: Value) -> Value {
        if !self.attempts.is_empty() {
            diagnostic["videoProgramEvidence"] = json!({"attempts":self.attempts,
                "proofs":self.proofs,"queryLimit":MAX_QUERIES,"detailLimit":MAX_QUERIES,
                "scope":"timed_video_program_year_estimate_only"});
        }
        diagnostic
    }
}

struct Target<'a> {
    index: usize,
    title: &'a str,
    name: &'a str,
    program: &'a str,
    seconds: f64,
    bound: &'a RecordingSource,
    recording_id: Option<&'a str>,
}

fn target<'a>(index: usize, track: &'a Track, requested: &'a TrackCandidate) -> Option<Target<'a>> {
    if requested.source.as_ref() != Some(&track.bound) || Field::Year.present(&track.data) {
        return None;
    }
    let title = safe_text(track.data.title.as_deref())?;
    let title = recording_program::version_base(title, "live")?;
    let requested_title =
        recording_program::version_base(safe_text(requested.title.as_deref())?, "live")?;
    if !same_title(title, requested_title) {
        return None;
    }
    let name = safe_text(track.data.artist.as_deref())?;
    let actual = validated_recording_credit(Some(name), &track.data.artists)?;
    let requested_credit = field_sources::licensed_context::local_credit(requested)?;
    let program_credit = validated_recording_credit(
        track.data.album_artist.as_deref().or(Some(name)),
        &track.data.album_artists,
    )?;
    if ![&actual, &requested_credit, &program_credit]
        .into_iter()
        .all(|credit| matches!(credit.as_slice(), [artist] if exact_artist_identity(name, artist)))
    {
        return None;
    }
    Some(Target {
        index,
        title,
        name,
        program: safe_text(track.data.album.as_deref())?,
        seconds: requested.length.filter(|s| s.is_finite() && *s > 0.0)?,
        bound: &track.bound,
        recording_id: track.data.musicbrainz_track_id.as_deref(),
    })
}

fn barcode(input: &str) -> Option<&str> {
    if !matches!(input.len(), 8 | 12 | 13 | 14) || !input.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let total: u32 = input
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, c)| u32::from(c - b'0') * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    (total.is_multiple_of(10) && input.bytes().any(|b| b != b'0')).then_some(input)
}

fn same_title(left: &str, right: &str) -> bool {
    // Fold spelling and punctuation while keeping explicit version words.
    use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
    let key = |s: &str| {
        crate::infra::text::comparison_text(s)
            .nfd()
            .filter(|c| !is_combining_mark(*c))
            .flat_map(char::to_lowercase)
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let left = key(left);
    !left.is_empty() && left == key(right)
}

fn year(value: &str) -> Option<&str> {
    (value.len() == 4
        && value.bytes().all(|b| b.is_ascii_digit())
        && (1900..=time::OffsetDateTime::now_utc().year()).contains(&value.parse::<i32>().ok()?))
    .then_some(value)
}

fn solo_credit(credit: &Value, artist: &str) -> bool {
    matches!(credit.as_array().map(Vec::as_slice), Some([row])
        if safe_text(row["name"].as_str()).is_some_and(|name| exact_artist_identity(name, artist)))
}

struct Chapter<'a> {
    medium: u64,
    format: &'a str,
    position: u64,
    recording: &'a str,
}

struct Witness<'a> {
    release: &'a str,
    barcode: &'a str,
    year: &'a str,
    target: &'a Target<'a>,
    chapter: Chapter<'a>,
}

fn video_format(format: &str) -> Option<&'static str> {
    static FORMAT: OnceLock<Regex> = OnceLock::new();
    let matched = FORMAT
        .get_or_init(|| {
            Regex::new(r"(?i)^(DVD(?:[ -]Video)?|Blu-ray(?:[ -](?:Video|Disc))?)(?: [1-9][0-9]*)?$")
                .unwrap()
        })
        .captures(format)?;
    let label = matched.get(1)?.as_str();
    Some(if label.to_ascii_lowercase().starts_with("dvd") {
        "DVD"
    } else {
        "Blu-ray"
    })
}

fn chapter<'a>(body: &'a Value, target: &Target<'_>) -> Option<Chapter<'a>> {
    let mut occurrences = Vec::new();
    for medium in body["media"].as_array()? {
        let raw_format = medium["format"].as_str().unwrap_or_default();
        let Some(format) = video_format(raw_format) else {
            continue;
        };
        let number = medium["position"].as_u64().filter(|n| *n > 0)?;
        let rows = medium["tracks"].as_array()?;
        if medium["track-count"].as_u64() != Some(rows.len() as u64) {
            return None;
        }
        for row in rows {
            let recording = &row["recording"];
            let same = |title: &Value| {
                safe_text(title.as_str()).is_some_and(|title| {
                    same_title(
                        target.title,
                        recording_program::version_base(title, "live").unwrap_or(title),
                    )
                })
            };
            if !same(&row["title"]) || !same(&recording["title"]) {
                continue;
            }
            let known_credits = [&row["artist-credit"], &recording["artist-credit"]];
            let known_credits = known_credits
                .into_iter()
                .filter(|c| !c.is_null())
                .collect::<Vec<_>>();
            let id = recording["id"].as_str()?;
            id.parse::<uuid::Uuid>().ok()?;
            if recording["video"] != true
                || known_credits.is_empty()
                || !known_credits
                    .into_iter()
                    .all(|credit| solo_credit(credit, target.name))
                || target.recording_id.is_some_and(|stored| stored != id)
            {
                return None;
            }
            occurrences.push(Chapter {
                medium: number,
                format,
                position: row["position"].as_u64().filter(|p| *p > 0)?,
                recording: id,
            });
        }
    }
    let [occurrence] = occurrences.try_into().ok()?;
    Some(occurrence)
}

fn witnesses<'a>(body: &'a Value, target: &'a Target<'a>, album: &str) -> Option<Witness<'a>> {
    let program = safe_text(body["title"].as_str())?;
    let release = body["id"].as_str()?;
    release.parse::<uuid::Uuid>().ok()?;
    if body["status"] != "Official"
        || !solo_credit(&body["artist-credit"], target.name)
        || !same_title(program, target.program)
        || !same_title(program, album)
    {
        return None;
    }
    let date = safe_text(body["date"].as_str())?;
    let full_year = date.get(..4)?;
    if !matches!(date.len(), 4 | 7 | 10) || (date.len() > 4 && date.as_bytes()[4] != b'-') {
        return None;
    }
    Some(Witness {
        release,
        barcode: barcode(body["barcode"].as_str()?)?,
        year: year(full_year)?,
        target,
        chapter: chapter(body, target)?,
    })
}

// The catalog exposes semantic itemprop names and classes on its server-rendered
// rows. Read only those bounded fragments and decode their visible text.
struct Markup {
    canonical: Regex,
    caption: Regex,
    details: Regex,
    table: Regex,
    medium: Regex,
    row: Regex,
    cells: Regex,
    tags: Regex,
    search_row: Regex,
    search_ean: Regex,
    href: Regex,
    live: Regex,
}

fn markup() -> &'static Markup {
    static RULES: OnceLock<Markup> = OnceLock::new();
    RULES.get_or_init(|| {
        let re = |source| Regex::new(source).unwrap();
        Markup {
            canonical: re(r#"(?is)<link\s+rel="canonical"\s+href="([^"]+)"[^>]*>"#),
            caption: re(r#"(?is)<h1\b[^>]*>\s*<span\b[^>]*\bitemprop="byArtist"[^>]*>(.*?)</span>\s*<span\b[^>]*\bitemprop="name"[^>]*>(.*?)</span>"#),
            details: re(r#"(?is)<th\b[^>]*>\s*(Veröffentlichungs-Jahr|EAN-Nr\.)\s*</th>\s*<td\b[^>]*>(.*?)</td>"#),
            table: re(r"(?is)<table\b[^>]*>(.*?)</table>"),
            medium: re(r#"(?is)^\s*<thead>\s*<tr>\s*<th\s+colspan="[1-9][0-9]*"\s*>(.*?)</th>.*?<tbody>(.*?)</tbody>\s*$"#),
            row: re(r#"(?is)<tr\b[^>]*\bitemprop="itemListElement"[^>]*>(.*?)</tr>"#),
            cells: re(r#"(?is)<td\b[^>]*\bclass="[^">]*\btrack-(position|title|time|attributes|artist)\b[^">]*"[^>]*>(.*?)</td>"#),
            tags: re(r"(?s)<[^>]+>"),
            search_row: re(r#"(?is)<li\b[^>]*\bclass="[^">]*\bcoll-row\b[^">]*"[^>]*>(.*?)</li>"#),
            search_ean: re(r"(?is)<strong>\s*EAN\s*</strong>\s*:\s*([0-9]{8,14})\b"),
            href: re(r#"(?is)<a\b[^>]*\bhref="([^"]+)"[^>]*>"#),
            live: re(r#"(?is)<span\b[^>]*\btitle="Live"[^>]*>\s*L\s*</span>"#),
        }
    })
}

fn visible(fragment: &str) -> String {
    html_escape::decode_html_entities(&markup().tags.replace_all(fragment, ""))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn release_id(path: &str) -> Option<&str> {
    let name = path.strip_prefix("/release/")?.strip_suffix('/')?;
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    let id = name.rsplit('-').next()?;
    id.parse::<u32>().ok().filter(|n| *n > 0)?;
    Some(id)
}

fn trusted_detail<'a>(url: &'a Url, base: &Url) -> Option<&'a str> {
    if url.origin() != base.origin()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    release_id(url.path())
}

fn discovered(body: &str, expected: &str, base: &Url) -> Option<BTreeMap<String, Url>> {
    let mut paths = BTreeMap::new();
    for row in markup().search_row.captures_iter(body) {
        let row = row.get(1)?.as_str();
        if markup()
            .search_ean
            .captures(row)
            .and_then(|r| r.get(1))
            .map(|ean| ean.as_str())
            != Some(expected)
        {
            continue;
        }
        for link in markup().href.captures_iter(row) {
            let path = link.get(1)?.as_str();
            if let Some(id) = release_id(path) {
                paths.entry(id.to_owned()).or_insert(base.join(path).ok()?);
            }
        }
    }
    (!paths.is_empty() || body.contains("Ergebnisse:</h2>")).then_some(paths)
}

struct Row {
    medium: u64,
    format: String,
    position: u64,
    title: String,
    artist: Option<String>,
    seconds: Option<u32>,
    live: bool,
}

struct Page {
    id: String,
    title: String,
    artist: String,
    barcode: String,
    year: String,
    rows: Vec<Row>,
}

fn duration(cell: &str) -> Option<u32> {
    let (minutes, seconds) = cell.split_once(':')?;
    let (minutes, seconds): (u32, u32) = (minutes.parse().ok()?, seconds.parse().ok()?);
    (seconds < 60 && minutes < 600 && minutes + seconds > 0).then_some(minutes * 60 + seconds)
}

fn page(body: &str, url: &Url, expected_id: &str) -> Option<Page> {
    let rules = markup();
    let canonical = Url::parse(rules.canonical.captures(body)?.get(1)?.as_str()).ok()?;
    // The localhost fixture serves the public markup byte-for-byte.
    if canonical.origin() != Url::parse(SITE).ok()?.origin()
        || canonical.path() != url.path()
        || canonical.query().is_some()
        || canonical.fragment().is_some()
        || !canonical.username().is_empty()
        || canonical.password().is_some()
        || release_id(canonical.path())? != expected_id
    {
        return None;
    }
    let caption = rules.caption.captures(body)?;
    let artist = visible(caption.get(1)?.as_str());
    let title = visible(caption.get(2)?.as_str());
    safe_text(Some(&title))?;
    safe_text(Some(&artist))?;
    let mut details = BTreeMap::new();
    for field in rules.details.captures_iter(body) {
        if details
            .insert(field.get(1)?.as_str(), visible(field.get(2)?.as_str()))
            .is_some()
        {
            return None;
        }
    }
    let barcode = barcode(details.get("EAN-Nr.")?)?.to_owned();
    let year = year(details.get("Veröffentlichungs-Jahr")?)?.to_owned();
    let (_, tracklist) = body.split_once(r#"itemprop="track""#)?;
    let mut rows = Vec::new();
    let track_tables = rules
        .table
        .captures_iter(tracklist)
        .filter_map(|table| rules.medium.captures(table.get(1)?.as_str()));
    for (index, table) in track_tables.enumerate() {
        let format = visible(table.get(1)?.as_str());
        let mut positions = BTreeSet::new();
        for row in rules.row.captures_iter(table.get(2)?.as_str()) {
            let mut cells = BTreeMap::new();
            for cell in rules.cells.captures_iter(row.get(1)?.as_str()) {
                if cells
                    .insert(cell.get(1)?.as_str(), cell.get(2)?.as_str())
                    .is_some()
                {
                    return None;
                }
            }
            let position = visible(cells.get("position")?)
                .trim_end_matches('.')
                .parse::<u64>()
                .ok()?;
            if position == 0 || !positions.insert(position) || rows.len() == 160 {
                return None;
            }
            let title = visible(cells.get("title")?);
            safe_text(Some(&title))?;
            let artist = cells.get("artist").map(|fragment| visible(fragment));
            let flags = cells.get("attributes").copied().unwrap_or_default();
            rows.push(Row {
                medium: index as u64 + 1,
                format: format.clone(),
                position,
                title,
                artist,
                seconds: cells.get("time").and_then(|raw| duration(&visible(raw))),
                live: rules.live.is_match(flags) && !flags.contains("Instrumental"),
            });
        }
        if positions.is_empty() {
            return None;
        }
    }
    (!rows.is_empty()).then(|| Page {
        id: expected_id.to_owned(),
        title,
        artist,
        barcode,
        year,
        rows,
    })
}

fn projection(page: &Page, witness: &Witness<'_>) -> Result<YearContext, &'static str> {
    let local = witness.target;
    if page.barcode != witness.barcode
        || page.year != witness.year
        || !same_title(&page.title, local.program)
        || !exact_artist_identity(&page.artist, local.name)
    {
        return Err("header_conflict");
    }
    let matches = page
        .rows
        .iter()
        .filter(|row| {
            video_format(&row.format).is_some()
                && same_title(
                    local.title,
                    recording_program::version_base(&row.title, "live").unwrap_or(&row.title),
                )
        })
        .collect::<Vec<_>>();
    let [row] = matches.as_slice() else {
        return Err("video_occurrence_not_unique");
    };
    if row.medium != witness.chapter.medium
        || row.position != witness.chapter.position
        || video_format(&row.format) != Some(witness.chapter.format)
        || !row.live
        || row
            .artist
            .as_deref()
            .is_some_and(|artist| !exact_artist_identity(artist, local.name))
    {
        return Err("video_occurrence_conflict");
    }
    let seconds = row
        .seconds
        .filter(|n| (f64::from(*n) - local.seconds).abs() <= 1.5)
        .ok_or("no_compatible_timed_video_cut")?;
    Ok(YearContext {
        track: local.index,
        year: page.year.clone(),
        source: json!({
        "kind":"video-program","provider":PROVIDER,"releaseId":page.id,"date":page.year,
        "format":row.format,"medium":row.medium,"position":row.position,"title":row.title,"seconds":seconds}),
    })
}

fn accepted_test_origin(base: &str) -> Option<Url> {
    if cfg!(test) {
        let mut base = Url::parse(base).ok()?;
        if base.host_str() == Some("127.0.0.1") {
            base.set_path("/");
            return Some(base);
        }
    }
    None
}

async fn fetch(
    client: &Client,
    url: Url,
    detail: Option<&str>,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(Url, String), String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    let work = async {
        let mut url = url;
        let mut response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|_| "request_failed")?;
        let search_redirect =
            response.status() == StatusCode::FOUND && detail.is_none() && url.path() == "/search/";
        if search_redirect
            || matches!(
                response.status(),
                StatusCode::MOVED_PERMANENTLY | StatusCode::PERMANENT_REDIRECT
            )
        {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("redirect_without_location")?;
            let canonical = url.join(location).map_err(|_| "invalid_redirect")?;
            let trusted = if search_redirect {
                // The query form redirects to the exact barcode's relative search path.
                url.query()
                    .and_then(|query| query.strip_prefix("query="))
                    .and_then(barcode)
                    .is_some_and(|code| location == format!("/search/{code}/"))
            } else {
                detail.is_some()
                    && trusted_detail(&canonical, &url) == detail
                    && canonical.path() != url.path()
            };
            if !trusted {
                return Err("untrusted_redirect".into());
            }
            url = canonical;
            response = client
                .get(url.clone())
                .send()
                .await
                .map_err(|_| "request_failed")?;
        }
        if response.status() != StatusCode::OK {
            return Err(format!("http_{}", response.status().as_u16()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "body_failed")? {
            if body.len() + chunk.len() > MAX_BODY_BYTES {
                return Err("body_too_large".into());
            }
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body)
            .map(|body| (url, body))
            .map_err(|_| "non_utf8_body".into())
    };
    let cancellation = async {
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err("cancelled".into());
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        result = timeout_at(deadline, work) => result.unwrap_or_else(|_| Err("deadline".into())),
        result = cancellation => result,
    }
}

pub(super) async fn gather(
    groups: &[Group],
    request: &LookupRequest,
    bodies: &BTreeMap<usize, Value>,
    missing: &BTreeSet<usize>,
    services: AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Evidence {
    let mut evidence = Evidence::default();
    let Some(album) = safe_text(request.album_hint.as_deref()) else {
        return evidence;
    };
    if missing.is_empty() || cancelled.load(Ordering::Acquire) {
        return evidence;
    }
    let targets = groups
        .iter()
        .flat_map(|g| &g.tracks)
        .zip(&request.tracks)
        .enumerate()
        .filter_map(|(i, (track, row))| {
            missing
                .contains(&i)
                .then(|| target(i, track, row))
                .flatten()
        })
        .collect::<Vec<_>>();
    let mut queries = BTreeMap::<&str, Vec<Witness<'_>>>::new();
    for body in bodies.values() {
        for witness in targets
            .iter()
            .filter_map(|target| witnesses(body, target, album))
        {
            queries.entry(witness.barcode).or_default().push(witness);
        }
    }
    if queries.is_empty() {
        return evidence;
    }
    let base = accepted_test_origin(services.providers.musicbrainz_base())
        .unwrap_or_else(|| Url::parse(SITE).unwrap());
    let Ok(client) = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!(
            "Soundrobe/",
            env!("CARGO_PKG_VERSION"),
            " public metadata research"
        ))
        .connect_timeout(Duration::from_secs(4))
        .build()
    else {
        evidence
            .attempts
            .push(json!({"status":"unavailable","reason":"client_unavailable"}));
        return evidence;
    };
    let deadline = Instant::now() + DEADLINE;
    let mut supported = BTreeMap::<usize, Vec<YearContext>>::new();
    let mut ambiguous = BTreeSet::new();
    for (code, witnesses) in queries.into_iter().take(MAX_QUERIES) {
        let cache_key = format!("{}:{code}", base.origin().ascii_serialization());
        let cached = services
            .cache
            .release_detail(CACHE_SCOPE, &cache_key)
            .and_then(|stored| {
                let url = base.join(stored["path"].as_str()?).ok()?;
                let id = trusted_detail(&url, &base)?;
                let body = stored["html"]
                    .as_str()
                    .filter(|s| s.len() <= MAX_BODY_BYTES)?;
                let page = page(body, &url, id)?;
                witnesses
                    .iter()
                    .any(|w| projection(&page, w).is_ok())
                    .then(|| (url, body.to_owned(), page))
            });
        let from_cache = cached.is_some();
        let loaded = async {
            if let Some(cached) = cached {
                return Ok(Some(cached));
            }
            let mut search = base.join("/search/").unwrap();
            search.query_pairs_mut().append_pair("query", code);
            let (_, body) = fetch(&client, search, None, deadline, cancelled).await?;
            let results = discovered(&body, code, &base).ok_or("invalid_search_page")?;
            if results.len() > 1 {
                return Err("ambiguous_barcode_results".into());
            }
            let Some((id, url)) = results.into_iter().next() else {
                return Ok(None);
            };
            let (url, body) = fetch(&client, url, Some(&id), deadline, cancelled).await?;
            let page = page(&body, &url, &id).ok_or("invalid_release_page")?;
            Ok::<_, String>(Some((url, body, page)))
        }
        .await;
        let (url, body, page) = match loaded {
            Ok(Some(page)) => page,
            Ok(None) => {
                evidence
                    .attempts
                    .push(json!({"barcode":code,"status":"no_match","reason":"no_barcode_result"}));
                continue;
            }
            Err(reason) => {
                evidence
                    .attempts
                    .push(json!({"barcode":code,"status":"unavailable","reason":reason}));
                ambiguous.extend(witnesses.iter().map(|w| w.target.index));
                continue;
            }
        };
        let sha256 = format!("{:x}", Sha256::digest(body.as_bytes()));
        let mut accepted = false;
        for witness in &witnesses {
            let result = projection(&page, witness);
            evidence.proofs.push(json!({"track":witness.target.index,"inputSha256":witness.target.bound.content_sha256(),
                "barcode":code,"url":url.as_str(),"bodySha256":sha256,"musicbrainzReleaseId":witness.release,
                "musicbrainzChapter":{"recordingId":witness.chapter.recording,"medium":witness.chapter.medium,
                    "format":witness.chapter.format,"position":witness.chapter.position,"title":witness.target.title},
                "localSeconds":witness.target.seconds,"performer":witness.target.name,"program":witness.target.program,
                "source":result.as_ref().ok().map(|r| &r.source),"hold":result.as_ref().err()}));
            if let Ok(context) = result {
                accepted = true;
                let contexts = supported.entry(context.track).or_default();
                if !contexts.iter().any(|other| other.source == context.source) {
                    contexts.push(context);
                }
            }
        }
        evidence.attempts.push(
            json!({"barcode":code,"url":url.as_str(),"releaseId":page.id,
            "status":if accepted {"available"} else {"no_match"},"cached":from_cache}),
        );
        if accepted && !from_cache {
            let _ = services.cache.set_release_detail(
                CACHE_SCOPE,
                &cache_key,
                &json!({"path":url.path(),"html":body}),
            );
        }
    }
    for (track, contexts) in supported {
        if !ambiguous.contains(&track) {
            if let Ok([context]) = <[_; 1]>::try_from(contexts) {
                evidence.years.push(context);
            }
        }
    }
    evidence
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::paired_tests::VIDEO_PROGRAM_HTML;
    use super::*;

    pub(super) const PATH: &str = "/release/north-quartet-harbour-theatre-2-cd-dvd-71023/";
    pub(super) const BARCODE: &str = "4006381333931";
    const YEAR: &str = "2014";
    const ID: &str = "71023";
    const RECORDING_ID: &str = "24000000-0000-4000-8000-000000000004";
    const RELEASE_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    pub(super) const TITLE: &str = "B Harbour Breakdown Medley";
    pub(super) const ARTIST: &str = "North Quartet";
    pub(super) const ALBUM: &str = "Harbour Theatre";

    pub(super) fn detail() -> Value {
        let row = json!({"title":TITLE,"position":1,"artist-credit":[{"name":ARTIST}],
            "recording":{"id":RECORDING_ID,"title":TITLE,"video":true,"artist-credit":[{"name":ARTIST}]}});
        json!({"id":RELEASE_ID,"title":ALBUM,"date":"2014-12-20","status":"Official","barcode":BARCODE,
            "artist-credit":[{"name":ARTIST}],"media":[{"position":2,"format":"DVD-Video","track-count":1,"tracks":[row]}]})
    }

    pub(super) fn binding() -> RecordingSource {
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("bound.bin");
        std::fs::write(&path, b"captured version stays native").unwrap();
        RecordingSource::capture(&path).unwrap()
    }

    fn local(bound: &RecordingSource) -> Target<'_> {
        Target {
            index: 7,
            title: TITLE,
            name: ARTIST,
            program: ALBUM,
            seconds: 8.0,
            bound,
            recording_id: None,
        }
    }

    #[test]
    fn precise_video_identity_rejects_wrong_header_credits_cut_and_source_role() {
        let bound = binding();
        let target = local(&bound);
        let detail = detail();
        let witness = witnesses(&detail, &target, ALBUM).unwrap();
        let url = Url::parse(SITE).unwrap().join(PATH).unwrap();
        let original = page(VIDEO_PROGRAM_HTML, &url, ID).unwrap();
        let positive = projection(&original, &witness).ok().unwrap();
        assert_eq!(positive.year, YEAR);
        assert_eq!(positive.source["seconds"], 9);
        assert_eq!(positive.source["format"], "DVD");
        for (start, replacement, expected) in [
            ("North Quartet", "Wrong Quartet", "header_conflict"),
            (
                ">Harbour Theatre<",
                ">Harbour Theatre Rehearsal<",
                "header_conflict",
            ),
            (BARCODE, "5901234123457", "header_conflict"),
            (">2014<", ">2015<", "header_conflict"),
            (">DVD<", ">Blu-ray Audio<", "video_occurrence_not_unique"),
            (">DVD<", ">CD 2<", "video_occurrence_not_unique"),
            ("0:09", "0:10", "no_compatible_timed_video_cut"),
            ("0:09", "0:90", "no_compatible_timed_video_cut"),
            (
                r#"title="Live""#,
                r#"title="Studio""#,
                "video_occurrence_conflict",
            ),
            ("C Eclipse Medley", TITLE, "video_occurrence_not_unique"),
            (
                TITLE,
                "B Harbour Breakdown Medley (Remix)",
                "video_occurrence_not_unique",
            ),
        ] {
            let fixture = VIDEO_PROGRAM_HTML.replace(start, replacement);
            let bad = page(&fixture, &url, ID).unwrap();
            assert_eq!(
                projection(&bad, &witness).err(),
                Some(expected),
                "{start} -> {replacement}"
            );
        }
        let second_canonical_id = VIDEO_PROGRAM_HTML.replace("-71023/", "-71024/");
        assert!(page(&second_canonical_id, &url, ID).is_none());
        assert!(page(VIDEO_PROGRAM_HTML, &url, "71024").is_none());
        assert!(
            page(
                &VIDEO_PROGRAM_HTML.replace(BARCODE, "4006381333932"),
                &url,
                ID
            )
            .is_none(),
            "truncated, mistyped and unverified barcodes must never become source keys"
        );
    }

    #[test]
    fn video_witness_cannot_ignore_an_ambiguous_recording_or_locally_declared_identity() {
        let bound = binding();
        let target = local(&bound);
        let detail = detail();
        let path = "/media/0/tracks/0/recording/";
        assert!(witnesses(&detail, &target, "Different album").is_none());
        for (key, value) in [
            ("video", json!(false)),
            ("title", json!("Different arrangement")),
            ("artist-credit", json!([{"name":"Different artist"}])),
            ("id", json!("invalid UUID")),
        ] {
            let mut changed = detail.clone();
            *changed.pointer_mut(&format!("{path}{key}")).unwrap() = value;
            assert!(
                witnesses(&changed, &target, ALBUM).is_none(),
                "invalid {key} cannot corroborate a video chapter"
            );
        }
        let mut duplicate = detail.clone();
        let mut copy = duplicate["media"][0]["tracks"][0].clone();
        copy["position"] = json!(2);
        duplicate["media"][0]["track-count"] = json!(2);
        duplicate["media"][0]["tracks"]
            .as_array_mut()
            .unwrap()
            .push(copy);
        assert!(witnesses(&duplicate, &target, ALBUM).is_none());
        let mut target = target;
        target.recording_id = Some("24000000-0000-4000-8000-000000000099");
        assert!(witnesses(&detail, &target, ALBUM).is_none());
    }

    #[tokio::test]
    async fn source_http_distinguishes_lookups_cancel_failure_and_body_limits() {
        let (base, stop, server) =
            super::super::super::collection_tests::review_fixture_server(move |request| {
                if request.starts_with("GET /large ") {
                    return ("200 OK".into(), "x".repeat(MAX_BODY_BYTES + 1));
                }
                if request.starts_with("GET /wait ") {
                    std::thread::sleep(Duration::from_millis(100));
                    return ("200 OK".into(), String::new());
                }
                if request.starts_with("GET /search/") {
                    return ("200 OK".into(), "<h2>0 Ergebnisse:</h2>".into());
                }
                ("503 Service Unavailable".into(), String::new())
            });
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let base = Url::parse(&base).unwrap();
        let cancelled = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        let (url, empty) = fetch(
            &client,
            base.join("/search/?query=4006381333931").unwrap(),
            None,
            deadline,
            &cancelled,
        )
        .await
        .unwrap();
        assert!(discovered(&empty, BARCODE, &base).unwrap().is_empty());
        assert_eq!(url.query(), Some("query=4006381333931"));
        assert!(discovered("<h1>Error</h1>", BARCODE, &base).is_none());
        for (path, error) in [("/busy", "http_503"), ("/large", "body_too_large")] {
            assert_eq!(
                fetch(
                    &client,
                    base.join(path).unwrap(),
                    None,
                    deadline,
                    &cancelled
                )
                .await
                .err()
                .as_deref(),
                Some(error)
            );
        }
        let aborted = fetch(
            &client,
            base.join("/wait").unwrap(),
            None,
            deadline,
            &cancelled,
        );
        let cancel = async {
            sleep(Duration::from_millis(20)).await;
            cancelled.store(true, Ordering::Release);
        };
        let (aborted, _) = tokio::join!(aborted, cancel);
        assert_eq!(aborted.err().as_deref(), Some("cancelled"));
        assert_eq!(
            fetch(
                &client,
                base.join("/never").unwrap(),
                None,
                deadline,
                &cancelled
            )
            .await
            .err()
            .as_deref(),
            Some("cancelled")
        );
        drop(stop);
        assert!(server
            .join()
            .unwrap()
            .iter()
            .all(|req| !req.starts_with("GET /never ")));
    }

    #[tokio::test]
    async fn source_http_rejects_noncanonical_search_redirects_before_sending_another_get() {
        const QUERY: &str = "query=4006381333931";
        let cases = [
            (QUERY, "http://127.0.0.1:1/search/4006381333931/"),
            (QUERY, "/search/5901234123457/"),
            (QUERY, "http://test:local@{host}/search/4006381333931/"),
            (QUERY, "/search/4006381333931/?mode=other"),
            (QUERY, "/search/4006381333931/#other"),
            (QUERY, "/release/71023/"),
            ("query=4006381333932", "/search/4006381333932/"),
            ("query=4006381333931&mode=other", "/search/4006381333931/"),
        ];
        let mut replies = cases.into_iter();
        let (base, stop, server) =
            super::super::super::collection_tests::review_fixture_server(move |request| {
                let (query, location) = replies.next().expect("unexpected second request");
                assert!(request.starts_with(&format!("GET /search/?{query} ")));
                let host = request
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("host"))
                    .unwrap()
                    .1
                    .trim();
                (
                    format!(
                        "302 Found\r\nLocation: {}",
                        location.replace("{host}", host)
                    ),
                    String::new(),
                )
            });
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let base = Url::parse(&base).unwrap();
        let cancelled = AtomicBool::new(false);
        for (query, location) in cases {
            let url = base.join(&format!("/search/?{query}")).unwrap();
            assert_eq!(
                fetch(
                    &client,
                    url,
                    None,
                    Instant::now() + Duration::from_secs(2),
                    &cancelled
                )
                .await
                .err()
                .as_deref(),
                Some("untrusted_redirect"),
                "{query} -> {location}"
            );
        }
        drop(stop);
        assert_eq!(server.join().unwrap().len(), cases.len());
    }

    #[tokio::test]
    async fn source_http_keeps_the_one_hop_deadline_cancellation_and_body_limit() {
        let timing_witness = Arc::new(tokio::sync::Notify::new());
        let entered = timing_witness.clone();
        let mut hits = 0;
        let (base, stop, server) =
            super::super::super::collection_tests::review_fixture_server(move |request| {
                if request.starts_with(&format!("GET /search/?query={BARCODE} ")) {
                    return (
                        format!("302 Found\r\nLocation: /search/{BARCODE}/"),
                        String::new(),
                    );
                }
                assert!(request.starts_with(&format!("GET /search/{BARCODE}/ ")));
                hits += 1;
                match hits {
                    1 => ("302 Found\r\nLocation: /unused/".into(), String::new()),
                    2 => ("200 OK".into(), "x".repeat(MAX_BODY_BYTES + 1)),
                    3 => {
                        std::thread::sleep(Duration::from_millis(240));
                        ("200 OK".into(), String::new())
                    }
                    4 => {
                        entered.notify_one();
                        std::thread::sleep(Duration::from_millis(120));
                        ("200 OK".into(), String::new())
                    }
                    _ => panic!("unexpected follow-up"),
                }
            });
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let base = Url::parse(&base).unwrap();
        let url = base.join(&format!("/search/?query={BARCODE}")).unwrap();
        let cancelled = AtomicBool::new(false);
        for (limit, expected) in [
            (Duration::from_secs(2), "http_302"),
            (Duration::from_secs(2), "body_too_large"),
            (Duration::from_millis(120), "deadline"),
        ] {
            assert_eq!(
                fetch(
                    &client,
                    url.clone(),
                    None,
                    Instant::now() + limit,
                    &cancelled
                )
                .await
                .err()
                .as_deref(),
                Some(expected)
            );
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        let fetching = fetch(&client, url, None, deadline, &cancelled);
        let cancel = async {
            timeout_at(deadline, timing_witness.notified())
                .await
                .unwrap();
            cancelled.store(true, Ordering::Release);
        };
        let (aborted, _) = tokio::join!(fetching, cancel);
        assert_eq!(aborted.err().as_deref(), Some("cancelled"));
        drop(stop);
        assert_eq!(
            server.join().unwrap().len(),
            8,
            "one Get to each URL per attempt"
        );
    }
}

#[cfg(all(test, unix))]
mod cache_tests {
    use super::super::paired_tests::{make_track, VIDEO_PROGRAM_HTML};
    use super::tests::{ALBUM, ARTIST, BARCODE, PATH, TITLE};
    use super::*;

    #[tokio::test]
    async fn eligible_file_uses_discovery_and_revalidates_positive_cache_before_each_use() {
        let root = crate::commands::auto_tag::tests::temp_root();
        let album = root.join(ARTIST).join(ALBUM);
        let queue = WriteQueue::default();
        let path = make_track(
            &queue,
            &album,
            &format!("{TITLE} (live)"),
            ALBUM,
            ARTIST,
            8,
            false,
        )
        .await;
        let (groups, _) = inventory(&album, &queue).unwrap();
        let mut request = build_lookup_request(&album).unwrap();
        request.tracks[0].source = Some(RecordingSource::capture(&path).unwrap());
        let (base, stop, server) = super::super::super::collection_tests::review_fixture_server(
            move |request| {
                let body = if request.starts_with(&format!("GET /search/?query={BARCODE} ")) {
                    format!("<li class=\"coll-row\"><a href=\"{PATH}\">Harbour Theatre</a><strong>EAN</strong>: {BARCODE},<br></li>")
                } else if request.starts_with(&format!("GET {PATH} ")) {
                    VIDEO_PROGRAM_HTML.to_owned()
                } else {
                    panic!("unexpected URL {request:?}");
                };
                ("200 OK".into(), body)
            },
        );
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/dg"),
        );
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let services = AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &root.join("aliases.json"),
        };
        let bodies = BTreeMap::from([(0, super::tests::detail())]);
        let missing = BTreeSet::from([0]);
        let cancelled = AtomicBool::new(false);
        let run = |request| gather(&groups, request, &bodies, &missing, services, &cancelled);
        let first = run(&request).await;
        assert_eq!(first.attempts[0]["cached"], false);
        assert_eq!(first.years.len(), 1);
        let cached = run(&request).await;
        assert_eq!(cached.attempts[0]["cached"], true);
        assert_eq!(first.years[0].source, cached.years[0].source);
        let key = format!(
            "{}:{BARCODE}",
            Url::parse(&base).unwrap().origin().ascii_serialization()
        );
        cache
            .set_release_detail(
                CACHE_SCOPE,
                &key,
                &json!({"path":PATH,"html":VIDEO_PROGRAM_HTML.replace("0:09", "0:12")}),
            )
            .unwrap();
        let corrected = run(&request).await;
        assert_eq!(
            corrected.attempts[0]["cached"], false,
            "changed HTML must pass the native source binding again"
        );
        assert_eq!(first.years[0].source, corrected.years[0].source);
        let mut stale = request.clone();
        stale.tracks[0].source = Some(super::tests::binding());
        let discarded = run(&stale).await;
        assert!(discarded.years.is_empty() && discarded.attempts.is_empty());
        let disabled = gather(
            &groups,
            &request,
            &bodies,
            &BTreeSet::new(),
            services,
            &cancelled,
        )
        .await;
        assert!(disabled.years.is_empty() && disabled.attempts.is_empty());
        drop(stop);
        let requests = server.join().unwrap();
        assert_eq!(
            requests.len(),
            4,
            "a validated cache hit makes no public HTTP calls"
        );
    }
}
