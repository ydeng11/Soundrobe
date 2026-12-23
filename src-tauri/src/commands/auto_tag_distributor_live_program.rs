//! Catalog joins for live programme estimates. Asset and position verification use separate evidence.
use super::distributor_occurrence::{get_catalog_program_at, search_programs_at};
use super::*;
use crate::commands::auto_tag::{
    album_first::{distributor_version_base, programme_genre_family, safe_text},
    validated_recording_credit, RecordingSource,
};
use crate::commands::tracks::TrackData;
use reqwest::{Client, Url};
use crate::infra::hash::Sha256;
use tokio::time::{sleep, Instant};

const PROGRAM_LIMIT: usize = 2;
const RESPONSE_CACHE: &str = "kuwo-live-program-http-v1";
const DEADLINE: Duration = Duration::from_secs(16);

pub(in crate::commands::auto_tag) struct Target<'a> {
    track: usize,
    bound: &'a RecordingSource,
    album: &'a str,
    artist: &'a str,
    credit: Vec<String>,
    title: String,
    seconds: f64,
    primary: Vec<Value>,
}

pub(in crate::commands::auto_tag) struct Context {
    pub(crate) track: usize,
    pub(crate) year: String,
    pub(crate) source: Value,
    pub(crate) style: Option<(Vec<String>, Value)>,
}

#[derive(Default)]
pub(in crate::commands::auto_tag) struct Evidence {
    pub(crate) contexts: Vec<Context>,
    attempts: Vec<Value>,
    proofs: Vec<Value>,
}

impl Evidence {
    pub(in crate::commands::auto_tag) fn public_status(&self) -> impl Iterator<Item = Value> + '_ {
        self.attempts
            .iter()
            .map(|row| json!({"provider":"kuwo","status":row["status"]}))
    }

    pub(in crate::commands::auto_tag) fn attach(&self, mut diagnostic: Value) -> Value {
        if !self.attempts.is_empty() {
            diagnostic["distributorLiveProgramEvidence"] = json!({
                "attempts":self.attempts,"proofs":self.proofs,"detailLimit":PROGRAM_LIMIT,
                "scope":"same_named_timed_live_program_estimates_only"
            });
        }
        diagnostic
    }
}

fn key(raw: &str) -> String {
    crate::infra::text::comparison_text(raw)
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn title_role(raw: &str) -> Option<(String, Option<&'static str>)> {
    let prepared = crate::infra::text::comparison_text(safe_text(Some(raw))?);
    let mut text = safe_text(Some(&prepared))?;
    let mut role = None;
    while let Some((next_role, base)) = ["live", "instrumental", "karaoke", "a cappella"]
        .into_iter()
        .find_map(|role| Some((role, distributor_version_base(text, role)?)))
    {
        if role.is_some_and(|known| known != next_role) {
            return None;
        }
        role = Some(next_role);
        text = base;
    }
    let title = key(text);
    (!title.is_empty()).then_some((title, role))
}

fn ordered_credit(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| exact_artist_identity(a, b))
}

fn credit_matches(value: Option<&str>, expected: &[String]) -> bool {
    let value = safe_text(value).map(crate::infra::text::comparison_text);
    validated_recording_credit(value.as_deref(), &[])
        .is_some_and(|names| ordered_credit(&names, expected))
}

pub(in crate::commands::auto_tag) fn target<'a>(
    track: usize,
    bound: &'a RecordingSource,
    data: &'a TrackData,
    requested: &TrackCandidate,
    album_hint: Option<&str>,
    programs: &[Value],
) -> Option<Target<'a>> {
    // A marker is a discovery lead. Embedded identities require their own source binding.
    if requested.source.as_ref() != Some(bound)
        || data.comment.as_deref() != Some("酷我音乐")
        || data
            .description
            .as_deref()
            .is_some_and(|value| !value.is_empty() && value != "酷我音乐")
        || requested.musicbrainz_track_id.is_some()
        || data.musicbrainz_track_id.is_some()
        || data.musicbrainz_album_id.is_some()
        || data.discogs_release_id.is_some()
    {
        return None;
    }
    let album = safe_text(data.album.as_deref())?;
    let programme_key = key(album);
    if programme_key.is_empty() || programme_key != key(safe_text(album_hint)?) {
        return None;
    }
    let album_artist = data
        .album_artist
        .as_deref()
        .filter(|name| !name.trim().is_empty());
    let artist = safe_text(album_artist.or(data.artist.as_deref()))?;
    let credit = validated_recording_credit(data.artist.as_deref(), &data.artists)?;
    if album_artist.is_some() || !data.album_artists.is_empty() {
        let album_credit = validated_recording_credit(album_artist, &data.album_artists)?;
        if !ordered_credit(&credit, &album_credit) {
            return None;
        }
    }
    let requested_credit = super::super::licensed_context::local_credit(requested)?;
    // A missing album credit can use the complete performer credit for discovery.
    // Keep the display sent in the query consistent with that ordered credit.
    if !ordered_credit(&credit, &requested_credit)
        || (album_artist.is_none() && !credit_matches(Some(artist), &credit))
    {
        return None;
    }
    let (title, Some("live")) = title_role(data.title.as_deref()?)? else {
        return None;
    };
    if title_role(requested.title.as_deref()?)? != (title.clone(), Some("live")) {
        return None;
    }
    let seconds = requested.length.filter(|s| s.is_finite() && *s > 0.0)?;
    let mut primary = Vec::new();
    for program in programs {
        if program["scope"] != "live_occurrence_estimate_only"
            || program["provider"] != "musicbrainz"
            || !program["program"]
                .as_str()
                .is_some_and(|name| key(name) == programme_key)
            || !credit_matches(program["performer"].as_str(), &credit)
            || program["year"].as_str().is_none_or(|year| year.len() != 4)
        {
            continue;
        }
        for row in program["cutLeads"].as_array().into_iter().flatten() {
            if row["track"] == track
                && credit_matches(row["performer"].as_str(), &credit)
                && row["title"]
                    .as_str()
                    .and_then(title_role)
                    .is_some_and(|(key, role)| key == title && matches!(role, None | Some("live")))
            {
                let lead = json!({"provider":"musicbrainz","releaseId":program["releaseId"],
                    "date":program["date"],"year":program["year"],"occurrence":row});
                if !primary.contains(&lead) {
                    primary.push(lead);
                }
            }
        }
    }
    (!primary.is_empty()).then_some(Target {
        track,
        bound,
        album,
        artist,
        credit,
        title,
        seconds,
        primary,
    })
}

fn positive_id(id: &str) -> bool {
    id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n > 0)
}

fn program_ids(rows: &[Value], target: &Target<'_>) -> Result<BTreeSet<String>, &'static str> {
    let mut seen = BTreeSet::new();
    let mut matches = BTreeSet::new();
    for row in rows {
        let id = row["albumid"]
            .as_str()
            .filter(|id| positive_id(id))
            .ok_or("incomplete_search_identity")?;
        if !seen.insert(id) {
            return Err("duplicate_distributor_search_identity");
        }
        if row["name"]
            .as_str()
            .is_some_and(|name| key(name) == key(target.album))
            && credit_matches(row["artist"].as_str(), &target.credit)
        {
            matches.insert(id.to_owned());
        }
    }
    if matches.len() > PROGRAM_LIMIT {
        return Err("detail_limit");
    }
    Ok(matches)
}

fn programme_rows(program: &Program, target: &Target<'_>) -> Vec<Value> {
    let mut rows = Vec::new();
    for song in &program.musiclist {
        let Some((title, role)) = title_role(&song.songname) else {
            continue;
        };
        if title != target.title || !credit_matches(Some(&song.artist), &target.credit) {
            continue;
        }
        let catalog_seconds = song
            .duration
            .parse::<u32>()
            .ok()
            .filter(|seconds| *seconds > 0);
        let position = song
            .track
            .parse::<u32>()
            .ok()
            .filter(|position| *position > 0);
        let delta = catalog_seconds.map(|seconds| f64::from(seconds) - target.seconds);
        let date = &program.issued[..10]; // shared complete programme parser validated the date
        let asset_date = if song.release_date.is_empty() {
            None
        } else {
            song.release_date.get(..10)
        };
        let compatible_date = song.release_date.is_empty()
            || asset_date.is_some_and(|value| date_year(value) == date_year(date));
        rows.push(json!({"provider":"kuwo","releaseId":program.albumid,"assetId":song.musicrid,"position":position,
            "date":date,"assetDate":asset_date,"catalogSeconds":catalog_seconds,"deltaSeconds":delta,
            "title":crate::infra::text::comparison_text(&song.songname),"performer":song.artist,"role":role,
            "compatibleDate":compatible_date}));
    }
    rows
}

fn binding<'a>(
    target: &Target<'_>,
    rows: &'a [Value],
    complete: bool,
) -> Result<&'a Value, &'static str> {
    if !complete {
        return Err("incomplete_distributor_inventory");
    }
    let live = rows
        .iter()
        .filter(|row| row["role"] == "live")
        .collect::<Vec<_>>();
    let mut timed = live
        .iter()
        .copied()
        .filter(|row| row["deltaSeconds"].as_f64().is_some_and(|d| d.abs() <= 1.0));
    let row = timed.next().ok_or("no_compatible_timed_live_row")?;
    if timed.next().is_some() {
        return Err("ambiguous_timed_live_rows");
    }
    let year = date_year(row["date"].as_str().ok_or("invalid_live_row_date")?)
        .ok_or("invalid_live_row_date")?;
    if live.iter().any(|row| {
        row["date"].as_str().and_then(date_year) != Some(year) || row["compatibleDate"] != true
    }) || target
        .primary
        .iter()
        .any(|lead| lead["year"].as_str() != Some(year))
    {
        return Err("live_program_date_conflict");
    }
    if !row["assetId"].as_str().is_some_and(positive_id) || row["position"].is_null() {
        return Err("missing_distributor_occurrence_identity");
    }
    Ok(row)
}

fn styles(
    target: &Target<'_>,
    year: &str,
    shortlist: &[Value],
) -> (Option<(Vec<String>, Value)>, Vec<Value>) {
    let mut sources = Vec::new();
    let mut selected = None;
    let mut eligible_sources = 0;
    let mut allowed = BTreeSet::new();
    for candidate in shortlist {
        let catalog = &candidate["catalogRows"];
        if candidate["provider"] != "discogs"
            || !candidate["releaseId"].as_str().is_some_and(positive_id)
            || catalog["complete"] != true
            || !candidate["title"]
                .as_str()
                .is_some_and(|title| key(title) == key(target.album))
            || !credit_matches(candidate["artist"].as_str(), &target.credit)
        {
            continue;
        }
        let rows = catalog["tracklist"].as_array().into_iter().flatten();
        let all = rows
            .clone()
            .chain(rows.flat_map(|row| row["subtracks"].as_array().into_iter().flatten()));
        let named = all
            .filter_map(|row| {
                let (title, role) = title_role(row["title"].as_str()?)?;
                let position = &row["position"];
                let credits = row["credits"]
                    .as_array()?
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()?;
                if row["type"] != "track"
                    || title != target.title
                    || !matches!(role, None | Some("live"))
                    || (safe_text(position.as_str()).is_none()
                        && !position.as_u64().is_some_and(|n| n > 0))
                    || (!credits.is_empty() && !ordered_credit(&credits, &target.credit))
                {
                    return None;
                }
                Some(json!({"title":row["title"],"position":position,"credits":credits}))
            })
            .collect::<Vec<_>>();
        if named.is_empty() {
            continue;
        }
        sources.push(
            json!({"provider":"discogs","releaseId":candidate["releaseId"],"date":candidate["year"],
            "namedRows":named,"styles":catalog["styles"],"genres":catalog["genres"]}),
        );
        if candidate["year"] != year {
            continue;
        }
        let labels = catalog["styles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|label| safe_text(label.as_str()))
            .collect::<Vec<_>>();
        if labels.is_empty() {
            continue;
        }
        let source = json!({"kind":"distributor-live-program-style","provider":"discogs","releaseId":candidate["releaseId"],"date":year});
        eligible_sources += 1;
        for label in labels {
            allowed.insert(label.to_owned());
            allowed.extend(programme_genre_family(label).map(str::to_owned));
        }
        selected = Some(source);
    }
    // Keep all classifications visible when more than one style source qualifies.
    if eligible_sources != 1 {
        return (None, sources);
    }
    (
        selected.map(|source| (allowed.into_iter().collect(), source)),
        sources,
    )
}

fn endpoint(services: AutoTagServices<'_>) -> Option<Url> {
    // Fixtures use a separate route on the MusicBrainz fixture server.
    if cfg!(test) {
        let base = Url::parse(services.providers.musicbrainz_base()).ok()?;
        return (base.host_str() == Some("127.0.0.1")).then(|| base.join("/kuwo/r.s").unwrap());
    }
    (services.providers.apple_catalog_base() == Some("https://itunes.apple.com"))
        .then(|| Url::parse(KUWO).expect("constant catalog URL"))
}

async fn bounded<T>(
    until: Instant,
    cancelled: &AtomicBool,
    request: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let cancellation = async {
        while !cancelled.load(Ordering::Acquire) {
            sleep(Duration::from_millis(50)).await;
        }
        Err("cancelled".into())
    };
    tokio::select! {
        biased;
        result = cancellation => result,
        result = tokio::time::timeout_at(until, request) => result.unwrap_or_else(|_| Err("deadline".into())),
    }
}

fn capture<T>(
    response: CatalogResponse<T>,
    services: AutoTagServices<'_>,
) -> Result<(Result<T, String>, Value), String> {
    let sha256 = format!("{:x}", Sha256::digest(response.body.as_bytes()));
    services
        .cache
        .set_release_detail(
            RESPONSE_CACHE,
            &sha256,
            &json!({"body":response.body,"sha256":sha256}),
        )
        .map_err(|_| "source_receipt_unavailable")?;
    let pointer = json!({"cacheScope":RESPONSE_CACHE,"cacheKey":sha256,"sha256":sha256,
        "encoding":"utf-8","fresh":true});
    Ok((response.data, pointer))
}

pub(in crate::commands::auto_tag) async fn gather(
    targets: &[Target<'_>],
    shortlist: &[Value],
    services: AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Evidence {
    let mut evidence = Evidence::default();
    let Some(first) = targets.first() else {
        return evidence;
    };
    let Some(url) = endpoint(services) else {
        return evidence;
    };
    if targets
        .iter()
        .any(|t| key(t.album) != key(first.album) || !ordered_credit(&t.credit, &first.credit))
    {
        evidence
            .attempts
            .push(json!({"stage":"search","status":"unavailable","reason":"mixed_programmes"}));
        return evidence;
    }
    let Ok(client) = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .build()
    else {
        evidence
            .attempts
            .push(json!({"stage":"search","status":"unavailable","reason":"client_unavailable"}));
        return evidence;
    };
    let until = Instant::now() + DEADLINE;
    let term = format!("{} {}", first.artist, first.album);
    let search = bounded(
        until,
        cancelled,
        search_programs_at(&client, &url, &term, "100"),
    )
    .await;
    let mut search_receipt = Value::Null;
    let ids = match search
        .and_then(|response| capture(response, services))
        .and_then(|(rows, receipt)| {
            search_receipt = receipt;
            program_ids(&rows?, first).map_err(str::to_owned)
        }) {
        Ok(ids) => ids,
        Err(reason) => {
            evidence.attempts.push(json!({"stage":"search","status":"unavailable","reason":reason,"response":search_receipt}));
            return evidence;
        }
    };
    evidence.attempts.push(
        json!({"stage":"search","status":if ids.is_empty(){"no_match"}else{"available"},
        "programmes":ids,"response":search_receipt}),
    );
    let mut complete = true;
    let mut rows = std::collections::BTreeMap::<usize, Vec<Value>>::new();
    for id in ids {
        let acquisition =
            bounded(until, cancelled, get_catalog_program_at(&client, &url, &id)).await;
        let mut detail_receipt = Value::Null;
        let read = acquisition
            .and_then(|response| capture(response, services))
            .and_then(|(parsed, receipt)| {
                detail_receipt = receipt;
                let program = parsed?;
                if key(&program.name) == key(first.album)
                    && credit_matches(Some(&program.artist), &first.credit)
                {
                    Ok(program)
                } else {
                    Err("distributor_header_conflict".into())
                }
            });
        match read {
            Ok(program) => {
                let mut found = false;
                for target in targets {
                    let occurrences = programme_rows(&program, target);
                    found |= occurrences.iter().any(|row| row["role"] == "live");
                    rows.entry(target.track).or_default().extend(occurrences);
                }
                evidence.attempts.push(json!({"stage":"detail","releaseId":id,
                    "status":if found{"available"}else{"no_match"},"trackCount":program.musiclist.len(),
                    "program":program.name,"artist":program.artist,"date":program.issued,"response":detail_receipt}));
            }
            Err(reason) => {
                complete = false;
                evidence.attempts.push(json!({"stage":"detail","releaseId":id,"status":"unavailable","reason":reason,"response":detail_receipt}));
            }
        }
    }
    for target in targets {
        let occurrences = rows.remove(&target.track).unwrap_or_default();
        let eligible = binding(target, &occurrences, complete);
        let mut classifications = Vec::new();
        if let Ok(row) = eligible {
            let date = row["date"].as_str().expect("validated programme date");
            let year = &date[..4];
            let (style, sources) = styles(target, year, shortlist);
            classifications = sources;
            evidence.contexts.push(Context { track:target.track, year:year.to_owned(),
                source:json!({"kind":"distributor-live-program","provider":"kuwo","releaseId":row["releaseId"],
                    "assetId":row["assetId"],"date":date,"position":row["position"]}), style });
        }
        evidence.proofs.push(json!({"track":target.track,"inputSha256":target.bound.content_sha256(),
            "program":target.album,"performer":target.artist,"title":target.title,"role":"live","localSeconds":target.seconds,
            "primaryLeads":target.primary,"occurrences":occurrences,"binding":eligible.ok(),
            "styleSources":classifications,"hold":eligible.err()}));
    }
    evidence
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::commands::auto_tag::{CacheState, ProviderState, WriteQueue};

    const ALBUM: &str = "Hall of Mirrors";
    const ARTIST: &str = "Lantern Quintet";
    const YEAR: &str = "2017";
    const DATE: &str = "2017-07-18";
    const SONG: &str = "Silver Medley";

    fn bound() -> RecordingSource {
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("source.bin");
        std::fs::write(&path, b"local input proof").unwrap();
        RecordingSource::capture(&path).unwrap()
    }

    fn local(bound: &RecordingSource) -> Target<'_> {
        Target {
            track: 4,
            bound,
            album: ALBUM,
            artist: ARTIST,
            credit: vec![ARTIST.to_owned()],
            title: key(SONG),
            seconds: 8.0,
            primary: vec![json!({"year":YEAR})],
        }
    }

    fn song(id: &str, title: &str, artist: &str, seconds: &str) -> Value {
        json!({"albumId":42,"musicrid":id,"songname":title,"artist":artist,"duration":seconds,
            "track":id,"releasedate":DATE})
    }

    fn program(rows: Vec<Value>) -> Value {
        json!({"albumid":"42","name":ALBUM,"artist":ARTIST,"pub":DATE,"hts_img":"",
            "songnum":rows.len().to_string(),"musiclist":rows})
    }

    #[test]
    fn redundant_live_role_is_the_only_live_title_relaxation() {
        assert_eq!(
            title_role("Silver&nbsp;Medley (live) - live (Live)"),
            Some((key(SONG), Some("live")))
        );
        assert_eq!(title_role("Silver Medley (live) (Instrumental)"), None);
        for value in [
            "Silver Medley (Remix) (Live)",
            "Encore: Silver Medley (Live)",
            "Silver Medley (Hall Two) (live)",
        ] {
            assert_ne!(
                title_role(value),
                Some((key(SONG), Some("live"))),
                "{value}"
            );
        }
        assert_eq!(title_role("Silver Medley"), Some((key(SONG), None)));
        assert_eq!(
            title_role("Silver Medley (Instrumental) - instrumental"),
            Some((key(SONG), Some("instrumental")))
        );
    }

    #[test]
    fn row_binding_preserves_alternatives_and_holds_wrong_or_conflicting_sources() {
        let bound = bound();
        let mut target = local(&bound);
        let raw = program(vec![
            song("1", "Silver Medley (live)", ARTIST, "9"),
            song("2", "Silver Medley (Instrumental)", ARTIST, "8"),
            song("3", "Silver Medley (live)", "Unrelated Quintet", "8"),
            song("4", "Different Medley (live)", ARTIST, "8"),
            song("5", "Silver Medley (New Mix) (live)", ARTIST, "8"),
        ]);
        let mut rows = programme_rows(&parse_program(raw.clone(), "42").unwrap(), &target);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["role"], "instrumental");
        let picked = binding(&target, &rows, true).unwrap();
        assert_eq!(picked["assetId"], "1");
        assert_eq!(picked["catalogSeconds"], 9);
        assert_eq!(
            binding(&target, &rows, false).err(),
            Some("incomplete_distributor_inventory")
        );

        let mut competing = rows[0].clone();
        competing["assetId"] = json!("3");
        rows.push(competing.clone());
        assert_eq!(
            binding(&target, &rows, true).err(),
            Some("ambiguous_timed_live_rows")
        );
        rows.pop();
        competing["date"] = json!("2018-05-20");
        competing["deltaSeconds"] = json!(5.0);
        rows.push(competing);
        assert_eq!(
            binding(&target, &rows, true).err(),
            Some("live_program_date_conflict")
        );
        rows.pop();
        target.primary.push(json!({"year":"2018"}));
        assert_eq!(
            binding(&target, &rows, true).err(),
            Some("live_program_date_conflict")
        );
        target.primary.pop();
        rows[0]["compatibleDate"] = json!(false);
        assert_eq!(
            binding(&target, &rows, true).err(),
            Some("live_program_date_conflict")
        );
        rows[0]["compatibleDate"] = json!(true);
        rows[0]["deltaSeconds"] = json!(1.001);
        assert_eq!(
            binding(&target, &rows, true).err(),
            Some("no_compatible_timed_live_row")
        );
        let mut truncated = raw;
        truncated["songnum"] = json!("8");
        assert!(parse_program(truncated, "42").is_none());
    }

    #[test]
    fn complete_search_limit_and_named_release_styles_hold_unsafe_choices() {
        let bound = bound();
        let target = local(&bound);
        let row = |id| json!({"albumid":id,"name":ALBUM,"artist":ARTIST});
        assert_eq!(
            program_ids(&[row("42"), row("43")], &target).unwrap().len(),
            2
        );
        assert_eq!(
            program_ids(&[row("42"), row("42")], &target).err(),
            Some("duplicate_distributor_search_identity")
        );
        assert_eq!(
            program_ids(&[row("42"), row("43"), row("44")], &target).err(),
            Some("detail_limit")
        );

        let release = |id, title, artist, date, row, labels, genres| {
            json!({
                "provider":"discogs","releaseId":id,"title":title,"artist":artist,"year":date,
                "catalogRows":{"complete":true,"tracklist":[{"title":row,"type":"track","position":"2","credits":[]}],
                    "styles":labels,"genres":genres}
            })
        };
        let same = release(
            "50",
            ALBUM,
            ARTIST,
            YEAR,
            SONG,
            json!(["Rhythm & Blues"]),
            json!(["Hip Hop"]),
        );
        let later = release("51", ALBUM, ARTIST, "2018", SONG, json!([]), json!(["Pop"]));
        let wrong_track = release(
            "52",
            ALBUM,
            ARTIST,
            YEAR,
            "Silver Medley (Instrumental)",
            json!(["Jazz"]),
            json!([]),
        );
        let wrong_album = release(
            "53",
            "Other Show",
            ARTIST,
            YEAR,
            SONG,
            json!(["Jazz"]),
            json!([]),
        );
        let wrong_artist = release(
            "54",
            ALBUM,
            "Different Quintet",
            YEAR,
            SONG,
            json!(["Jazz"]),
            json!([]),
        );
        let unsupported = [later, wrong_track, wrong_album, wrong_artist];
        let (missing, alternatives) = styles(&target, YEAR, &unsupported);
        assert!(missing.is_none());
        assert_eq!(
            alternatives.len(),
            1,
            "retain the named later release classification"
        );
        assert_eq!(alternatives[0]["genres"], json!(["Pop"]));
        let (allowed, alternatives) = styles(&target, YEAR, &[same, unsupported[0].clone()]);
        let (allowed, source) = allowed.unwrap();
        assert_eq!(allowed, ["Rhythm & Blues"]);
        assert_eq!(source["releaseId"], "50");
        assert_eq!(alternatives[0]["genres"], json!(["Hip Hop"]));
        assert_eq!(alternatives[1]["genres"], json!(["Pop"]));
        let rhythm_swing = release(
            "55",
            ALBUM,
            ARTIST,
            YEAR,
            SONG,
            json!(["RnB/Swing"]),
            json!([]),
        );
        assert_eq!(
            styles(&target, YEAR, &[rhythm_swing]).0.unwrap().0,
            ["R&B/Soul", "RnB/Swing"]
        );
    }

    #[tokio::test]
    async fn incomplete_or_failed_companion_response_remains_visible_and_blocks_reference() {
        let mut sparse_attempts = 0;
        let (base, stop, server) =
            crate::commands::auto_tag::collection_tests::review_fixture_server(move |request| {
                assert!(request.starts_with("GET /kuwo/r.s?"));
                if request.contains("albumid=42") {
                    return (
                        "200 OK".into(),
                        program(vec![song("1", "Silver Medley (Live)", ARTIST, "8")]).to_string(),
                    );
                }
                if request.contains("albumid=43") {
                    sparse_attempts += 1;
                    if sparse_attempts == 1 {
                        // An available HTTP document can still fail complete-roster validation.
                        return (
                            "200 OK".into(),
                            json!({"albumid":"43","name":ALBUM,"artist":ARTIST,"pub":DATE,
                        "hts_img":"","songnum":"2","musiclist":[]})
                            .to_string(),
                        );
                    }
                    return ("404 Not Found".into(), String::new());
                }
                if request.contains("ft=album") {
                    return ("200 OK".into(),json!({"pn":"0","total":"2","albumlist":[
                    {"albumid":"42","name":ALBUM,"artist":ARTIST},{"albumid":"43","name":ALBUM,"artist":ARTIST}
                ]}).to_string());
                }
                panic!("unexpected request {request}");
            });
        let root = crate::commands::auto_tag::tests::temp_root();
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/dg"),
        );
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let queue = WriteQueue::default();
        let alias = root.join("aliases.json");
        let services = AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &alias,
        };
        let bound = bound();
        let cancelled = AtomicBool::new(false);
        for reason in ["incomplete_distributor_program", "http_404"] {
            let evidence = gather(&[local(&bound)], &[], services, &cancelled).await;
            assert!(evidence.contexts.is_empty());
            assert_eq!(
                evidence.proofs[0]["hold"],
                "incomplete_distributor_inventory"
            );
            assert_eq!(evidence.proofs[0]["occurrences"][0]["assetId"], "1");
            assert_eq!(evidence.attempts[2]["reason"], reason);
            if reason == "incomplete_distributor_program" {
                let receipt = &evidence.attempts[2]["response"];
                let saved = cache
                    .release_detail(RESPONSE_CACHE, receipt["cacheKey"].as_str().unwrap())
                    .unwrap();
                let body = saved["body"].as_str().unwrap();
                assert_eq!(
                    format!("{:x}", Sha256::digest(body.as_bytes())),
                    receipt["sha256"]
                );
            } else {
                assert!(evidence.attempts[2]["response"].is_null());
            }
        }
        cancelled.store(true, Ordering::Release);
        let evidence = gather(&[local(&bound)], &[], services, &cancelled).await;
        assert_eq!(evidence.attempts[0]["reason"], "cancelled");
        drop(stop);
        assert_eq!(server.join().unwrap().len(), 6);
    }

    #[tokio::test]
    async fn source_keeps_existing_body_cap_and_absolute_deadline() {
        let (base, stop, server) =
            crate::commands::auto_tag::collection_tests::review_fixture_server(|request| {
                assert!(request.starts_with("GET /kuwo/r.s?"));
                ("200 OK".into(), "x".repeat(MAX_BYTES + 1))
            });
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let url = Url::parse(&format!("{base}/kuwo/r.s")).unwrap();
        assert_eq!(
            get_catalog_program_at(&http, &url, "42")
                .await
                .err()
                .as_deref(),
            Some("body_too_large")
        );
        drop(stop);
        assert_eq!(server.join().unwrap().len(), 1);
        let cancelled = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_millis(10);
        let result = bounded(deadline, &cancelled, async {
            sleep(Duration::from_millis(100)).await;
            Ok(1)
        })
        .await;
        assert_eq!(result.err().as_deref(), Some("deadline"));
    }
}
