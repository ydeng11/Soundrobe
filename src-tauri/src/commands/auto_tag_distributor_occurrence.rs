//! Bind an individual asset when the local folder mixes distributor programs.
use super::*;
use std::collections::BTreeMap;
use std::io::Read;
use uuid::Uuid;

#[path = "auto_tag_distributor_album_context.rs"]
mod album_context;
pub(in super::super) use album_context::gather as gather_album_context;
pub(in super::super) use album_context::program_version_title;

#[path = "auto_tag_distributor_album_assets.rs"]
mod album_assets;

#[path = "auto_tag_distributor_remix_year.rs"]
mod remix_year;
#[path = "auto_tag_distributor_archived_program.rs"]
mod archived_program;
#[path = "auto_tag_archived_medium.rs"]
mod archived_medium;
pub(in super::super) use archived_medium::gather as gather_archived_medium;
pub(in super::super) use remix_year::gather as gather_remix_year;

fn edition_key(name: &str) -> String {
    catalog_title(name)
        .chars()
        .filter(|c| !matches!(c, '\'' | '’'))
        .map(|c| {
            if matches!(c, '(' | ')' | '[' | ']') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn unqualified(title: &str) -> bool {
    !title.trim().is_empty() && !title.contains(['(', ')', '[', ']']) && !title.contains(" - ")
}

pub(super) fn format_size_matches(formats: &str, extension: &str, bytes: u64) -> bool {
    let size_mib = bytes as f64 / 1_048_576.0;
    formats.split(';').any(|format| {
        let mut extension_matches = false;
        let mut size = None;
        for (key, value) in format.split(',').filter_map(|entry| entry.split_once(':')) {
            match key {
                "format" => extension_matches = value.eq_ignore_ascii_case(extension),
                "size" => size = value.strip_suffix("Mb").and_then(|s| s.parse::<f64>().ok()),
                _ => {}
            }
        }
        extension_matches && size.is_some_and(|size| size > 0.0 && (size - size_mib).abs() < 0.005)
    })
}

fn description(text: &str) -> String {
    static MARKUP: OnceLock<Regex> = OnceLock::new();
    // Kuwo search may leave an additional escaped ampersand in an otherwise
    // identical detail description.
    let ampersands = text.replace(r"\\u0026", "&").replace(r"\u0026", "&");
    let prepared = crate::infra::text::comparison_text(&ampersands);
    MARKUP
        .get_or_init(|| Regex::new(r"<[^>]+>|\\+\n;").unwrap())
        .replace_all(&prepared, "")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn read_local_description(folder: &Path) -> Option<String> {
    let path = folder.join(format!("{}简介.txt", folder.file_name()?.to_str()?));
    read_description_file(&path)
}

pub(in super::super) fn local_note_context(folder: &Path, album: &str, artist: &str) -> Option<Value> {
    static DATED_ALBUM: OnceLock<Regex> = OnceLock::new();
    let note = crate::infra::text::comparison_text(&distributor_single_text(&read_local_description(folder)?));
    let pattern = DATED_ALBUM.get_or_init(|| Regex::new(
        r"(?m)^[\t ]*([0-9]{4})年([0-9]{2})月([0-9]{2})日([^《\r\n]+)发行专辑《([^》\r\n]+)》").unwrap());
    let caption = |value: &str| crate::infra::text::comparison_text(value)
        .split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let mut claims = pattern.captures_iter(&note).filter_map(|row| {
        if caption(&row[5]) != caption(album) || caption(&row[4]) != caption(artist) {
            return None;
        }
        let date = format!("{}-{}-{}", &row[1], &row[2], &row[3]);
        date_year(&date)?;
        if date.as_str() > time::OffsetDateTime::now_utc().date().to_string().as_str() { return None; }
        Some(date)
    });
    let date = claims.next()?;
    if claims.next().is_some() { return None; }
    // A local caption is a claim for model judgment, never a catalog receipt
    // or proof that this file came from the caption's release.
    Some(json!({"album":album,"artist":artist,"date":date,"scope":"unverified_local_note_date_claim"}))
}

fn read_description_file(path: &Path) -> Option<String> {
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(64 * 1024 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 64 * 1024 {
        return None;
    }
    let decode = || {
        // This downloader format wraps a GB18030 body in fixed UTF-16LE branding.
        // A partial wrapper is invalid, not a reason to accept replacement text.
        let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        let prefix = utf16("好音质，用酷我！");
        let suffix = utf16("专业打包下载，就在酷我音乐！");
        if bytes.starts_with(&prefix) || bytes.ends_with(&suffix) {
            let body = bytes.strip_prefix(prefix.as_slice())?
                .strip_prefix(b"\r\n\r\n")?
                .strip_suffix(suffix.as_slice())?
                .strip_suffix(b"\r\n\r\n")?;
            if body.is_empty() { return None; }
            return encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(body)
                .map(|text| text.into_owned());
        }
        if let Some((encoding, bom)) = encoding_rs::Encoding::for_bom(&bytes) {
            return encoding.decode_without_bom_handling_and_without_replacement(&bytes[bom..])
                .map(|text| text.into_owned());
        }
        std::str::from_utf8(&bytes).ok().map(str::to_owned).or_else(||
            encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(&bytes)
                .map(|text| text.into_owned()))
    };
    let text = decode();
    if text.is_none() {
        tracing::warn!(path=%path.display(), "Ignoring source note with invalid encoding or an incomplete downloader wrapper");
    }
    text
}

fn local_description(folder: &Path) -> Option<String> {
    read_local_description(folder).map(|text| description(&text))
}

fn has_description(local: &str, raw: &str) -> bool {
    let expected = description(raw);
    expected.chars().count() >= 384 && local.contains(&expected)
}

fn exact_credit(value: &Value, artist: &str) -> bool {
    value["artist-credit"].as_array().is_some_and(|credit| {
        credit.len() == 1
            && credit[0]["name"]
                .as_str()
                .is_some_and(|name| exact_artist_identity(name, artist))
    })
}

fn digital_media(value: &Value) -> bool {
    value["media"].as_array().is_some_and(|media| {
        !media.is_empty() && media.iter().all(|m| m["format"] == "Digital Media")
    })
}

struct IssueQuery<'a> {
    edition: &'a str,
    artist: &'a str,
    date: &'a str,
}

impl IssueQuery<'_> {
    fn identity(&self, value: &Value) -> bool {
        value["title"]
            .as_str()
            .is_some_and(|title| edition_key(title) == self.edition)
            && exact_credit(value, self.artist)
    }

    fn digital(&self, value: &Value) -> bool {
        self.official_digital(value) && value["date"] == self.date
    }

    fn official_digital(&self, value: &Value) -> bool {
        self.identity(value)
            && value["status"] == "Official"
            && digital_media(value)
    }

    fn same_year_digital(&self, value: &Value) -> bool {
        self.official_digital(value)
            && date_year(self.date).is_some_and(|year| {
                value["date"].as_str().and_then(companion_year) == Some(year)
            })
    }
}

fn companion_year(date: &str) -> Option<&str> {
    match date.len() {
        4 | 7 => {
            let year = date.get(..4)?;
            if !year.bytes().all(|digit| digit.is_ascii_digit()) || year.parse::<u16>().ok()? <= 1900 {
                return None;
            }
            if let Some(month) = date.get(4..).filter(|s| !s.is_empty()) {
                let month = month.strip_prefix('-')?.parse::<u8>().ok()?;
                time::Month::try_from(month).ok()?;
            }
            Some(year)
        }
        _ => date_year(date),
    }
}

#[derive(Debug, PartialEq)]
struct Occurrence {
    disc: u32,
    recording: String,
}

fn digital_occurrence(
    value: &Value,
    id: &str,
    group: &str,
    issue: &IssueQuery<'_>,
    asset: &OccurrenceQuery<'_>,
) -> Result<Option<Occurrence>, &'static str> {
    if value["id"] != id || !group_compatible(value, group) || !issue.digital(value) {
        return Err("unverified_digital_issue");
    }
    let mut occurrence = None;
    let folded = latin_key(asset.title);
    for medium in value["media"].as_array().ok_or("missing_media")? {
        let disc =
            positive_position(&medium["position"]).ok_or("invalid_release_medium_position")?;
        let tracks = medium["tracks"]
            .as_array()
            .ok_or("missing_release_tracklist")?;
        if tracks.is_empty() || medium["track-count"].as_u64() != Some(tracks.len() as u64) {
            return Err("incomplete_release_tracklist");
        }
        for track in tracks {
            let recording_id = track["recording"]["id"].as_str().filter(|id| !id.is_empty());
            let captured = asset.guest.is_some_and(|(id, _)| recording_id == Some(id));
            let Some(title) = track["title"].as_str().map(catalog_title) else {
                if captured {
                    return Err("release_track_title_missing");
                }
                continue;
            };
            let exact = title == asset.title;
            let alternate = folded
                .as_ref()
                .is_some_and(|key| latin_key(&title).as_ref() == Some(key));
            let credit_matches = asset.guest.map_or_else(
                || exact_credit(track, issue.artist),
                |(_, credits)| {
                    track["artist-credit"].as_array().is_some_and(|names| {
                        names.len() == credits.len()
                            && names.iter().zip(credits).all(|(actual, expected)| {
                                actual["name"].as_str()
                                    .is_some_and(|name| exact_artist_identity(name, expected)
                                        || latin_key(&normalized_release_identity(name)).is_some_and(|key|
                                            latin_key(&normalized_release_identity(expected)) == Some(key)))
                            })
                    })
                },
            );
            if !captured && ((!exact && !alternate) || !credit_matches) {
                continue;
            }
            let length = track["length"]
                .as_u64()
                .ok_or("release_track_length_missing")?;
            let difference = length.abs_diff(asset.duration_ms);
            if difference > 1500 && !captured {
                continue;
            }
            let track_number =
                positive_position(&track["position"]).ok_or("invalid_release_track_position")?;
            if track_number != asset.number
                || asset.captured_disc.is_some_and(|known| known != disc)
            {
                return Err("conflicting_release_position");
            }
            // Approximate lengths and spelling variants only veto positions;
            // they cannot corroborate the distributor asset.
            if !exact || difference > 120 || !credit_matches || (asset.guest.is_some_and(|(id, _)| !id.is_empty()) && !captured) {
                continue;
            }
            let recording = recording_id.ok_or("release_track_recording_missing")?;
            if occurrence
                .replace(Occurrence {
                    disc,
                    recording: recording.to_string(),
                })
                .is_some()
            {
                return Err("ambiguous_release_track");
            }
        }
    }
    Ok(occurrence)
}

fn companion_occurrence(
    issue: &IssueQuery<'_>,
    asset: &OccurrenceQuery<'_>,
    program: &Program,
    id: &str,
    group: &str,
    release: &Value,
) -> Result<Option<Occurrence>, &'static str> {
    if asset.guest.is_some()
        || !(10..=40).contains(&asset.number)
        || asset.captured_disc.is_some_and(|disc| disc != 1)
        || release["id"] != id
        || !group_compatible(release, group)
        || !issue.same_year_digital(release)
    {
        return Err("unverified_companion_issue");
    }
    let media = release["media"].as_array().ok_or("missing_companion_media")?;
    let same_title = |left: &str, right: &str| {
        let left = title_key(left);
        let right = title_key(right);
        left == right || latin_key(&left).is_some_and(|key| latin_key(&right) == Some(key))
    };
    let mut occurrences = 0;
    for (index, medium) in media.iter().enumerate() {
        let tracks = medium["tracks"].as_array().ok_or("missing_companion_tracks")?;
        if positive_position(&medium["position"]) != Some(index as u32 + 1)
            || tracks.is_empty()
            || medium["track-count"].as_u64() != Some(tracks.len() as u64)
        {
            return Err("incomplete_companion_roster");
        }
        for (slot, track) in tracks.iter().enumerate() {
            if positive_position(&track["position"]) != Some(slot as u32 + 1) {
                return Err("invalid_companion_position");
            }
            let title = track["title"].as_str().filter(|title| !title.trim().is_empty())
                .ok_or("missing_companion_title")?;
            occurrences += usize::from(same_title(title, asset.title));
        }
    }
    let first = media[0]["tracks"].as_array().expect("validated companion tracks");
    let mut positions = BTreeMap::new();
    for song in &program.musiclist {
        let position: usize = song.track.parse().map_err(|_| "invalid_distributor_position")?;
        if position > first.len().min(asset.number as usize) {
            continue;
        }
        let track = position.checked_sub(1).and_then(|i| first.get(i)).ok_or("invalid_distributor_position")?;
        if positions.insert(position, (song, track)).is_some() {
            return Err("ambiguous_distributor_position");
        }
        if !same_title(&song.songname, track["title"].as_str().expect("validated companion title")) {
            // A known overlapping position can identify a different program.
            // A mere difference in the length of the first medium cannot.
            return Ok(None);
        }
    }
    if first.len() != asset.number as usize {
        return Err("ambiguous_companion_boundary");
    }
    for (song, track) in positions.values() {
        let seconds: u64 = song.duration.parse().map_err(|_| "missing_distributor_duration")?;
        let length = track["length"].as_u64().filter(|n| *n > 0 && n % 1000 == 0)
            .ok_or("companion_duration_is_not_whole_seconds")?;
        if length.div_euclid(1000).abs_diff(seconds) > 2 {
            return Err("companion_duration_conflict");
        }
    }
    let target = first.last().expect("nonempty companion medium");
    if media.len() < 2
        || occurrences != 1
        || positions.len() + 1 < first.len()
        || !positions.contains_key(&first.len())
        || first.iter().any(|track| track["recording"]["video"] == true
            || !track["length"].as_u64().is_some_and(|n| n > 0 && n % 1000 == 0))
        || catalog_title(target["title"].as_str().expect("validated companion title")) != asset.title
        || !exact_credit(target, issue.artist)
        || target["length"].as_u64().expect("validated companion length") / 1000 != asset.duration_ms / 1000
    {
        return Err("ambiguous_companion_occurrence");
    }
    let recording = target["recording"]["id"].as_str().filter(|id| !id.is_empty())
        .ok_or("missing_companion_recording")?;
    Ok(Some(Occurrence { disc: 1, recording: recording.to_owned() }))
}

fn group_compatible(detail: &Value, group: &str) -> bool {
    // The complete group browse already established membership by exact
    // release ID. The detail projection may omit the redundant group.
    detail
        .get("release-group")
        .is_none_or(|value| value["id"] == group)
}

struct OccurrenceQuery<'a> {
    title: &'a str,
    duration_ms: u64,
    number: u32,
    captured_disc: Option<u32>,
    guest: Option<(&'a str, &'a [String])>,
}

fn positive_position(value: &Value) -> Option<u32> {
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
}

async fn mb_json(
    services: &AutoTagServices<'_>,
    id: Option<Uuid>,
    query: &[(&str, String)],
    cancelled: &AtomicBool,
) -> Result<Value, String> {
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    let primary = MusicBrainzClient::at(
        services.providers.http(),
        services.providers.musicbrainz_base(),
    );
    let response = primary.release_evidence_json(id, query).await;
    if response
        .as_ref()
        .is_err_and(|e| matches!(e.as_str(), "http_502" | "http_503" | "http_504"))
        && !cancelled.load(Ordering::Acquire)
    {
        let beta = MusicBrainzClient::at(
            services.providers.http(),
            "https://beta.musicbrainz.org/ws/2",
        );
        return beta.release_evidence_json(id, query).await;
    }
    response
}

async fn digital_issue_detail(
    services: &AutoTagServices<'_>,
    id: Uuid,
    cancelled: &AtomicBool,
) -> Result<Value, String> {
    match mb_json(
        services,
        Some(id),
        &[
            ("inc", "recordings+artist-credits+labels".into()),
            ("fmt", "json".into()),
        ],
        cancelled,
    )
    .await
    {
        Err(error) if matches!(error.as_str(), "http_502" | "http_503" | "http_504") => {
            mb_json(
                services,
                Some(id),
                &[
                    ("inc", "recordings+artist-credits+labels+url-rels".into()),
                    ("fmt", "json".into()),
                ],
                cancelled,
            )
            .await
        }
        result => result,
    }
}

async fn digital_issues(
    album: &str,
    issue: &IssueQuery<'_>,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<(String, Vec<(Uuid, Value)>, Vec<Uuid>), String> {
    let quoted = |value: &str| value.replace('\\', "\\\\").replace('"', "\\\"");
    let query = format!(
        "artist:\"{}\" AND release:\"{}\"",
        quoted(issue.artist),
        quoted(album)
    );
    let search = mb_json(
        services,
        None,
        &[
            ("query", query),
            ("fmt", "json".into()),
            ("limit", "50".into()),
        ],
        cancelled,
    )
    .await?;
    let rows = search["releases"]
        .as_array()
        .ok_or("missing_release_search")?;
    if search["count"].as_u64() != Some(rows.len() as u64) {
        return Err("truncated_release_search".into());
    }
    let groups: BTreeSet<_> = rows
        .iter()
        .filter(|row| issue.identity(row))
        .filter_map(|row| row["release-group"]["id"].as_str()?.parse::<Uuid>().ok())
        .collect();
    let groups: Vec<_> = groups.into_iter().collect();
    let [group] = groups.as_slice() else {
        return Err("edition_group_not_unique".into());
    };
    let group = group.to_string();
    let releases = mb_json(
        services,
        None,
        &[
            ("release-group", group.clone()),
            ("fmt", "json".into()),
            ("limit", "100".into()),
            ("inc", "media+artist-credits+labels".into()),
        ],
        cancelled,
    )
    .await?;
    let rows = releases["releases"]
        .as_array()
        .ok_or("missing_group_releases")?;
    if releases["release-count"].as_u64() != Some(rows.len() as u64)
        || releases["release-offset"].as_u64() != Some(0)
    {
        return Err("incomplete_release_group".into());
    }
    let ids: BTreeSet<_> = rows
        .iter()
        .filter(|row| issue.digital(row))
        .map(|row| {
            row["id"]
                .as_str()
                .ok_or("missing_release_id")?
                .parse::<Uuid>()
                .map_err(|_| "invalid_release_id")
        })
        .collect::<Result<_, _>>()?;
    if !(1..=5).contains(&ids.len()) {
        return Err("inconclusive_digital_issues".into());
    }
    let mut details = Vec::new();
    for id in ids {
        let value = digital_issue_detail(services, id, cancelled).await?;
        if !group_compatible(&value, &group)
            || value["id"] != id.to_string()
            || !issue.digital(&value)
        {
            return Err("unverified_digital_issue".into());
        }
        details.push((id, value));
    }
    let companion_ids: BTreeSet<_> = rows
        .iter()
        .filter(|row| issue.same_year_digital(row) && !issue.digital(row))
        .map(|row| row["id"].as_str()?.parse::<Uuid>().ok())
        .collect::<Option<_>>()
        .unwrap_or_default();
    let companion_ids = if companion_ids.len() <= 4 {
        companion_ids.into_iter().collect()
    } else {
        Vec::new()
    };
    Ok((group, details, companion_ids))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleScope {
    Exact,
    Related,
    DeluxeIssues,
}

fn same_deluxe_family(name: &str, edition: &str) -> bool {
    name == edition
        || edition.strip_suffix(" deluxe edition")
            .and_then(|base| name.strip_prefix(base))
            .is_some_and(|suffix| {
                suffix.starts_with(' ') && suffix.split_whitespace().any(|word| word == "deluxe")
            })
}

async fn sound_samples(
    local: &LocalTrack,
    edition: &str,
    scope: SampleScope,
    services: &AutoTagServices<'_>,
) -> Result<(BTreeSet<u64>, Vec<AppleTrack>), String> {
    let term = format!("{} {}", local.album_artist, local.album);
    let rows = discover(
        services,
        "search",
        &[
            ("term", &term),
            ("entity", "album"),
            ("country", "us"),
            ("limit", "40"),
        ],
    )
    .await?;
    let ids: BTreeSet<_> = rows
        .iter()
        .filter(|row| {
            let name = edition_key(&row.collection_name);
            row.wrapper_type == "collection"
                && row.collection_id != 0
                && (name == edition
                    || (scope == SampleScope::DeluxeIssues && same_deluxe_family(&name, edition))
                    || (scope == SampleScope::Related
                        && name.strip_prefix(edition).is_some_and(|suffix| {
                            matches!(
                                suffix,
                                " deluxe"
                                    | " deluxe version"
                                    | " deluxe edition"
                                    | " platinum edition"
                            )
                        })))
                && exact_artist_identity(&row.artist_name, &local.album_artist)
        })
        .map(|row| row.collection_id)
        .collect();
    if !(1..=3).contains(&ids.len()) {
        return Err("acoustic_reference_unavailable".into());
    }
    let lookup_ids = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let rows = discover(
        services,
        "lookup",
        &[
            ("id", &lookup_ids),
            ("entity", "song"),
            ("country", "us"),
            ("limit", "100"),
        ],
    )
    .await?;
    if scope == SampleScope::Related && !complete_sample_ids(&rows, &ids) {
        return Err("incomplete_retail_collection".into());
    }
    Ok((ids, rows))
}

fn complete_sample_ids(rows: &[AppleTrack], ids: &BTreeSet<u64>) -> bool {
    ids.iter().all(|id| complete_retail_collection(rows, *id).is_some())
}

fn complete_retail_collection(rows: &[AppleTrack], id: u64) -> Option<&AppleTrack> {
    let mut collections = rows.iter()
        .filter(|row| row.collection_id == id && row.wrapper_type == "collection");
    let collection = collections.next()?;
    if collections.next().is_some() {
        return None;
    }
    // The published total may include video. Check the whole program before
    // considering a song row within it.
    let mut track_ids = BTreeSet::new();
    for row in rows.iter().filter(|row| row.collection_id == id && row.wrapper_type == "track") {
        if !matches!(row.kind.as_str(), "song" | "music-video")
            || row.track_id == 0 || !track_ids.insert(row.track_id)
        {
            return None;
        }
    }
    (!track_ids.is_empty() && collection.track_count as usize == track_ids.len()).then_some(collection)
}

fn positioned_guest_sample<'a>(
    local: &LocalTrack,
    rows: &'a [AppleTrack],
    issue: &IssueQuery<'_>,
    asset: &OccurrenceQuery<'_>,
    disc: u32,
) -> Option<&'a AppleTrack> {
    let (_, [lead, guest]) = asset.guest? else {
        return None;
    };
    let title = title_key(asset.title);
    let title_latin = latin_key(&title);
    let guest_key = latin_key(&normalized_release_identity(guest));
    let mut found = None;
    for row in rows.iter().filter(|row| {
        row.wrapper_type == "track" && row.kind == "song" && row.track_id != 0
            && if asset.guest.is_some_and(|(id, _)| id.is_empty()) {
                // The sized distributor asset binds this edition. A separately
                // qualified anniversary sequence does not describe its order.
                edition_key(&row.collection_name) == issue.edition
            } else {
                same_deluxe_family(&edition_key(&row.collection_name), issue.edition)
            }
            && exact_artist_identity(lead, &row.artist_name)
            && {
                let candidate = title_key(&row.track_name);
                candidate == title || title_latin.as_ref()
                    .is_some_and(|key| latin_key(&candidate).as_ref() == Some(key))
            }
            && super::distributor_credits::featured_credit(&row.track_name).is_some_and(|name| {
                exact_artist_identity(guest, name)
                    || guest_key.as_ref().is_some_and(|key|
                        latin_key(&normalized_release_identity(name)).as_ref() == Some(key))
            })
            && (row.track_time_millis - asset.duration_ms as f64).abs() <= 1500.0
    }) {
        if row.track_number != Some(asset.number) || row.disc_number != Some(disc) {
            return None;
        }
        if (row.track_time_millis - asset.duration_ms as f64).abs() <= 120.0
            && matched_recording(local, &TrackCandidate {
                title: Some(row.track_name.clone()),
                artist: Some(row.artist_name.clone()),
                length: Some(row.track_time_millis),
                ..Default::default()
            }, true) == RecordingMatch::Exact
            && (asset.guest.is_some_and(|(id, _)| id.is_empty())
                || row.release_date.get(..10) == Some(issue.date))
            && complete_retail_collection(rows, row.collection_id).is_some_and(|collection| {
                // The collection can advertise the original album date, while
                // the positioned bonus track dates to this deluxe issue.
                edition_key(&collection.collection_name) == issue.edition
                    && exact_artist_identity(&collection.artist_name, issue.artist)
            })
            && found.replace(row).is_some()
        {
            return None;
        }
    }
    found
}

fn soundtrack_base(name: &str) -> Option<&str> {
    static ATTRIBUTION: OnceLock<Regex> = OnceLock::new();
    let (title, qualifier) = name.strip_suffix(')')?.rsplit_once('(')?;
    ATTRIBUTION.get_or_init(|| Regex::new(
        r#"(?i)^from the motion picture ("[^"\r\n]+"|“[^”\r\n]+”)$"#,
    ).unwrap()).is_match(qualifier).then(|| title.trim_end())
}

async fn matching_preview(
    local: &LocalTrack,
    rows: &[AppleTrack],
    edition: &str,
    allow_soundtrack_attribution: bool,
    cancelled: &AtomicBool,
) -> Option<u64> {
    let source = local.track.source.as_ref()?;
    let possible = rows
        .iter()
        .filter(|row| {
            let name = &row.track_name;
            let attribution = allow_soundtrack_attribution.then(|| soundtrack_base(name)).flatten();
            row.wrapper_type == "track"
                && row.kind == "song"
                && row.track_id != 0
                && edition_key(&row.collection_name) == edition
                && matched_recording(
                    local,
                    &TrackCandidate {
                        title: Some(attribution.unwrap_or(name).to_owned()),
                        artist: Some(row.artist_name.clone()),
                        length: Some(row.track_time_millis),
                        ..Default::default()
                    },
                    true,
                ) == RecordingMatch::Exact
        })
        .take(3);
    let raw = raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled)
        .await
        .ok()?;
    for row in possible {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        if aligned_preview_match(&row.preview_url, &raw, cancelled).await == Some(true) {
            return Some(row.track_id);
        }
    }
    None
}

fn same_dated_retail_program<'a>(
    program: &Program,
    rows: &'a [AppleTrack],
) -> Option<Vec<&'a AppleTrack>> {
    let title = edition_key(&program.name);
    let mut collections = rows.iter().filter(|row| {
        row.wrapper_type == "collection"
            && row.collection_id != 0
            && edition_key(&row.collection_name) == title
            && exact_artist_identity(&row.artist_name, &program.artist)
            && row.release_date.get(..10) == Some(program.issued.as_str())
            && row.track_count as usize == program.musiclist.len()
    });
    let collection = collections.next()?;
    if collections.next().is_some() {
        return None;
    }
    let mut retail: Vec<_> = rows
        .iter()
        .filter(|row| {
            row.collection_id == collection.collection_id
                && row.wrapper_type == "track"
                && row.kind == "song"
                && row.track_id != 0
        })
        .collect();
    retail.sort_by_key(|row| (row.disc_number, row.track_number));
    if retail.len() != program.musiclist.len() {
        return None;
    }
    let mut disc = 1;
    let mut number = 1;
    let mut disc_total = 0;
    let mut ids = BTreeSet::new();
    for (index, (song, row)) in program.musiclist.iter().zip(&retail).enumerate() {
        if number == 1 {
            disc_total = row.track_count;
        }
        if row.disc_number != Some(disc)
            || row.track_number != Some(number)
            || row.track_count != disc_total
            || number > disc_total
            || !ids.insert(row.track_id)
            || song.track.parse::<usize>().ok() != Some(index + 1)
            || edition_key(&row.collection_name) != title
            || catalog_title(&song.songname) != catalog_title(&row.track_name)
            || !exact_artist_identity(&song.artist, &row.artist_name)
        {
            return None;
        }
        if number == row.track_count {
            disc += 1;
            number = 1;
        } else {
            number += 1;
        }
    }
    (number == 1
        && retail
            .iter()
            .all(|row| row.disc_count.is_none_or(|count| count == disc - 1)))
    .then_some(retail)
}

fn printed_title(title: &str) -> String {
    crate::infra::text::comparison_text(title)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn alternate_catalog_cover(search: &reqwest::Url, detail: &str) -> Option<reqwest::Url> {
    cover_url(detail).filter(|url| url.path() == search.path() && url.origin() != search.origin())
}

async fn same_cover_programs(folder: &Path, first: &LocalTrack, limit: &str, prefer_detail_cover: bool) -> Result<Vec<Program>, String> {
    same_cover_programs_receipted(folder, first, limit, prefer_detail_cover, None).await.map(|(programs, _)| programs)
}

async fn context_program(http: &reqwest::Client, id: &str, cache: Option<&crate::state::sqlite::CacheState>) -> Result<(Program, Value), String> {
    let Some(cache) = cache else { return get_program(http, id).await.map(|program| (program, Value::Null)); };
    let endpoint = reqwest::Url::parse(KUWO).expect("constant catalog URL");
    let mut url = endpoint.clone(); url.query_pairs_mut().extend_pairs(program_detail_query(id));
    let response = get_catalog_program_at(http, &endpoint, id).await?;
    let (program, receipt) = album_context::retain_catalog(response, cache, url.as_str())?;
    if program.musiclist.len() < 2 { return Err("incomplete_distributor_program".into()); }
    Ok((program, receipt))
}

async fn same_cover_programs_receipted(
    folder: &Path,
    first: &LocalTrack,
    limit: &str,
    prefer_detail_cover: bool,
    cache: Option<&crate::state::sqlite::CacheState>,
) -> Result<(Vec<Program>, BTreeMap<String, Value>), String> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let endpoint = reqwest::Url::parse(KUWO).expect("constant catalog URL");
    let (search, search_receipt) = if let Some(cache) = cache {
        let mut url = endpoint.clone(); url.query_pairs_mut().extend_pairs(search_program_query(&first.album, limit));
        let response = search_programs_at(&http, &endpoint, &first.album, limit).await
            .map_err(|reason| format!("distributor_search:{reason}"))?;
        album_context::retain_catalog(response, cache, url.as_str())?
    } else { (search_programs(&http, &first.album, limit).await
        .map_err(|reason| format!("distributor_search:{reason}"))?, Value::Null) };
    let mut receipts = BTreeMap::new();
    let title = edition_key(&first.album);
    let mut programs = Vec::new();
    for row in search {
        if !row["name"]
            .as_str()
            .is_some_and(|name| edition_key(name) == title)
            || !row["artist"]
                .as_str()
                .is_some_and(|a| exact_artist_identity(a, &first.album_artist))
        {
            continue;
        }
        let id = row["albumid"]
            .as_str()
            .filter(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
            .ok_or("invalid_distributor_program_id")?;
        let Some(cover) = row["hts_img"].as_str().and_then(cover_url) else {
            return Err("untrusted_distributor_artwork".into());
        };
        let mut detail = if prefer_detail_cover {
            Some(context_program(&http, id, cache).await.map_err(|reason| format!("distributor_detail:{reason}"))?)
        } else {
            None
        };
        // The listing can carry an older CDN host for the same trusted
        // artwork path. Prefer the current detail link for the bound remix.
        let primary = detail.as_ref().and_then(|(program, _)| alternate_catalog_cover(&cover, &program.hts_img))
            .unwrap_or_else(|| cover.clone());
        let (artwork, artwork_status, artwork_url) = match fetch_receipted(&http, primary.clone(), &[]).await {
            Ok(bytes) => bytes,
            Err(reason) if reason == "request_failed" => {
                let (program, program_receipt) = match detail.take() {
                    Some(program) => program,
                    None => context_program(&http, id, cache).await.map_err(|reason| format!("distributor_detail:{reason}"))?,
                };
                let alternate = if primary != cover {
                    cover.clone()
                } else {
                    alternate_catalog_cover(&cover, &program.hts_img)
                        .ok_or_else(|| format!("distributor_artwork:{reason}"))?
                };
                detail = Some((program, program_receipt));
                fetch_receipted(&http, alternate, &[]).await.map_err(|reason| format!("distributor_artwork:{reason}"))?
            }
            Err(reason) => return Err(format!("distributor_artwork:{reason}")),
        };
        if linked_single::same_artwork(folder, &artwork).is_none() {
            continue;
        }
        let (program, program_receipt) = match detail {
            Some(program) => program,
            None => context_program(&http, id, cache).await?,
        };
        if edition_key(&program.name) != title
            || !exact_artist_identity(&program.artist, &first.album_artist)
            || !cover_url(&program.hts_img).is_some_and(|art| art.path() == cover.path())
            || programs
                .iter()
                .any(|p: &Program| p.albumid == program.albumid)
        {
            return Err("inconsistent_distributor_program".into());
        }
        if let Some(cache) = cache {
            let local = linked_single::folder_artwork(folder).ok_or("local_artwork_receipt_unavailable")?;
            linked_single::artwork_matches(&local, &artwork, false).ok_or("local_artwork_receipt_unavailable")?;
            let artwork_receipts = retain_program_artwork(&artwork, artwork_status, &artwork_url, &local, cache)?;
            receipts.insert(program.albumid.clone(), json!({"search":search_receipt,"program":program_receipt,
                "artwork":artwork_receipts["artwork"],"localArtwork":artwork_receipts["localArtwork"]}));
        }
        programs.push(program);
    }
    Ok((programs, receipts))
}

    use crate::infra::hash::Sha256;
fn retain_program_artwork(remote: &[u8], status: u16, url: &str, local: &[u8], cache: &crate::state::sqlite::CacheState) -> Result<Value, String> {
    use base64::Engine;
    let digest = format!("{:x}", Sha256::digest(remote));
    let key=super::super::source_cache_identity(url,&digest);
    cache.set_release_detail("album-program-context-v1", &key, &json!({"url":url,"httpStatus":status,"sha256":digest,
        "bytesBase64":base64::engine::general_purpose::STANDARD.encode(remote)})).map_err(|_| "artwork_receipt_unavailable")?;
    let local_digest = format!("{:x}", Sha256::digest(local));
    cache.set_release_detail("album-program-local-artwork-v1", &local_digest, &json!({"sha256":local_digest,
        "bytesBase64":base64::engine::general_purpose::STANDARD.encode(local)})).map_err(|_| "local_artwork_receipt_unavailable")?;
    Ok(json!({"artwork":{"cacheScope":"album-program-context-v1","cacheKey":key,"sha256":digest,"url":url},
        "localArtwork":{"cacheScope":"album-program-local-artwork-v1","cacheKey":local_digest,"sha256":local_digest}}))
}

fn complete_remix_asset_layout(
    program: &Program,
    tracks: &[LocalTrack],
    retail: &[&AppleTrack],
) -> bool {
    if program.musiclist.len() != tracks.len() || retail.len() != tracks.len() {
        return false;
    }
    let mut matched = BTreeSet::new();
    tracks.iter().zip(retail).all(|(local, row)| {
        let (Some(number), Some(title), Some(seconds), Some(source)) = (
            row.track_number,
            local.track.title.as_deref(),
            local.track.length,
            local.track.source.as_ref(),
        ) else {
            return false;
        };
        let mut songs = program
            .musiclist
            .iter()
            .filter(|song| song.track.parse::<u32>().ok() == Some(number));
        let Some(song) = songs.next() else {
            return false;
        };
        matched.insert(number)
            && songs.next().is_none()
            && title_key(&song.songname) == title_key(title)
            && exact_artist_identity(&song.artist, &local.album_artist)
            && seconds.is_finite()
            && seconds > 0.0
            && song.duration.parse::<u32>().ok() == Some(seconds.floor() as u32)
            // The metadata reader can count two additional MPEG frames.
            && (row.track_time_millis - (seconds * 1_000.0).round()).abs() <= 55.0
            && source
                .path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
            && source
                .path
                .metadata()
                .is_ok_and(|meta| format_size_matches(&song.format_info, "mp3", meta.len()))
    })
}

fn matches_remix_release_note(local: &str, program: &Program) -> bool {
    let Some(date) = program.issued.get(..10) else {
        return false;
    };
    let parts: Vec<_> = date.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    let catalog_date = format!(
        "{year}年{}月{}日",
        month.trim_start_matches('0'),
        day.trim_start_matches('0')
    );
    let note = printed_title(&program.info);
    note.contains(&printed_title(&program.name))
        && note.contains(&printed_title(&program.artist))
        && (note.contains(&catalog_date) || note.contains(date))
        && printed_title(local).contains(&note)
}

pub(in super::super) async fn bind_remix_program(
    folder: &Path,
    tracks: &[LocalTrack],
    retail: &[&AppleTrack],
    year: &str,
) -> Result<Option<String>, String> {
    let Some(first) = tracks.first() else {
        return Ok(None);
    };
    let Some(note) = read_local_description(folder) else {
        return Ok(None);
    };
    // A cover and a shared recording can occur on both issues. Require
    // provenance and exact distributor assets for the entire digital lineup.
    if !tracks.iter().all(distributor_file) {
        return Ok(None);
    }
    let programs = same_cover_programs(folder, first, "100", true).await?;
    let [program] = programs.as_slice() else {
        return Ok(None);
    };
    Ok((program.release_year() == Some(year)
        && matches_remix_release_note(&note, program)
        && complete_remix_asset_layout(program, tracks, retail))
    .then(|| program.albumid.clone()))
}

pub(in super::super) async fn retail_artwork_matches(
    folder: &Path,
    rows: &[AppleTrack],
    id: u64,
) -> Result<bool, String> {
    retail_artwork_result(folder,rows,id,None).await.map(|(matched,_)|matched)
}

async fn retail_artwork_result(folder: &Path, rows: &[AppleTrack], id: u64, cache: Option<&crate::state::sqlite::CacheState>) -> Result<(bool,Option<Value>),String> {
    let url = rows
        .iter()
        .find(|row| row.wrapper_type == "collection" && row.collection_id == id)
        .and_then(retail_artwork_url)
        .ok_or("untrusted_retail_artwork")?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "retail_artwork_client_unavailable")?;
    match cache {
        Some(cache)=>retained_artwork(folder,&http,url,cache).await.map(|(matched,pointer)|(matched,Some(pointer))),
        None=>Ok((linked_single::same_artwork(folder,&fetch(&http,url,&[]).await?).is_some(),None)),
    }
}

fn retail_artwork_url(row: &AppleTrack) -> Option<reqwest::Url> {
    trusted_retail_artwork_url(&row.artwork_url100)
}

pub(in super::super) fn trusted_retail_artwork_url(address: &str) -> Option<reqwest::Url> {
    reqwest::Url::parse(address).ok().filter(|url| {
            url.scheme() == "https"
                && url.port().is_none()
                && matches!(
                    url.host_str(),
                    Some(
                        "is1-ssl.mzstatic.com"
                            | "is2-ssl.mzstatic.com"
                            | "is3-ssl.mzstatic.com"
                            | "is4-ssl.mzstatic.com"
                            | "is5-ssl.mzstatic.com"
                    )
                )
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.path().starts_with("/image/thumb/")
                && url.fragment().is_none()
    })
}

fn conflicting_retail_occurrence(expected: &AppleTrack, rows: &[AppleTrack], year: &str) -> bool {
    let title = catalog_title(&expected.track_name);
    rows.iter().any(|row| {
        row.wrapper_type == "track"
            && row.kind == "song"
            && row.track_id != expected.track_id
            && catalog_title(&row.track_name) == title
            && exact_artist_identity(&row.artist_name, &expected.artist_name)
            && (row.track_time_millis - expected.track_time_millis).abs() <= 1_500.0
            && (row.track_number != expected.track_number
                || rows
                    .iter()
                    .find(|collection| {
                        collection.wrapper_type == "collection"
                            && collection.collection_id == row.collection_id
                    })
                    .and_then(|collection| date_year(&collection.release_date))
                    != Some(year))
    })
}

fn conflicting_distributor_occurrence(
    program: &Program,
    expected: &Song,
    duration: u64,
    number: u32,
    year: &str,
) -> bool {
    let title = catalog_title(&expected.songname);
    let folded = latin_key(&title);
    let mut plausible = program.musiclist.iter().filter(|song| {
        let found = catalog_title(&song.songname);
        (found == title
            || folded
                .as_ref()
                .is_some_and(|key| latin_key(&found).as_ref() == Some(key)))
            && exact_artist_identity(&song.artist, &expected.artist)
            && song
                .duration
                .parse::<u64>()
                .ok()
                .is_none_or(|seconds| seconds.abs_diff(duration / 1_000) <= 1)
    });
    plausible.next().is_some_and(|song| {
        plausible.next().is_some()
            || song.track.parse::<u32>().ok() != Some(number)
            || program.release_year() != Some(year)
    })
}

async fn gather_retail_layout(
    folder: &Path,
    tracks: &[LocalTrack],
    first: &LocalTrack,
    edition: &str,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut result = ProgramEvidence::default();
    if !(4..=MAX_TRACKS).contains(&tracks.len()) || local_description(folder).is_none() {
        return Ok(result);
    }
    let title = printed_title(&first.album);
    if folder.file_name().and_then(|name| name.to_str()) != Some(title.as_str()) {
        return Ok(result);
    }
    let scoped: Vec<_> = tracks
        .iter()
        .filter(|local| {
            printed_title(&local.album) == title
                && exact_artist_identity(&local.album_artist, &first.album_artist)
                && distributor_file(local)
        })
        .collect();
    if scoped.len() < 4 {
        return Ok(result);
    }
    let programs = same_cover_programs(folder, first, "20", false).await?;
    result.diagnostic =
        json!({"status":"distributor_retail_layout_unbound","matchingCovers":programs.len()});
    if !(2..=4).contains(&programs.len()) || cancelled.load(Ordering::Acquire) {
        return Ok(result);
    }
    let (_, rows) = sound_samples(first, edition, SampleScope::Related, services).await?;
    let mut layouts = programs.iter().filter_map(|program| {
        same_dated_retail_program(program, &rows).map(|retail| (program, retail))
    });
    let Some((program, retail)) = layouts.next() else {
        result.diagnostic["reason"] = json!("no_complete_dated_retail_roster");
        return Ok(result);
    };
    if layouts.next().is_some() || printed_title(&program.name) != title {
        result.diagnostic["reason"] = json!("distributor_retail_roster_ambiguous");
        return Ok(result);
    }
    if !retail_artwork_matches(folder, &rows, retail[0].collection_id).await? {
        result.diagnostic["reason"] = json!("retail_artwork_does_not_match");
        return Ok(result);
    }
    let year = program
        .release_year()
        .expect("validated distributor program");
    let mut verified = Vec::new();
    let mut conflicts = Vec::new();
    for local in scoped {
        let Some((song, number, duration)) = distributor_asset(program, local, false) else {
            continue;
        };
        let Some(row) = retail.get(number as usize - 1) else {
            continue;
        };
        if !row.track_time_millis.is_finite()
            || (row.track_time_millis - duration as f64).abs() > 1.0
            || local
                .track
                .disc_number
                .is_some_and(|disc| row.disc_number != Some(disc))
        {
            continue;
        }
        if row.track_number != Some(number)
            || programs
                .iter()
                .any(|p| conflicting_distributor_occurrence(p, song, duration, number, year))
            || conflicting_retail_occurrence(row, &rows, year)
        {
            conflicts.push(local.file_name.clone());
            continue;
        }
        if matching_preview(local, std::slice::from_ref(*row), edition, false, cancelled)
            .await
            .is_none()
        {
            continue;
        }
        let anchor = candidate_asset(program, local).is_some();
        verified.push((local, song, number, *row, anchor));
    }
    for name in &conflicts {
        for field in [Field::TrackNumber, Field::Year] {
            result.withheld_positions.insert((name.clone(), field));
        }
    }
    // An exact format/size asset binds this local set to the dual-artwork
    // lineup. Other files still need their own exact duration and preview.
    if !verified.iter().any(|slot| slot.4) {
        result.diagnostic = json!({"status":"distributor_retail_layout_without_exact_asset","albumId":program.albumid,
            "retailCollectionId":retail[0].collection_id,"previewMatches":verified.len()});
        return Ok(result);
    }
    let mut witnesses = Vec::new();
    for (local, song, number, row, anchor) in verified {
        for (field, value) in [
            (Field::TrackNumber, json!(number)),
            (Field::Year, json!(year)),
        ] {
            result
                .withheld_positions
                .insert((local.file_name.clone(), field));
            observe(
                local,
                &mut result.observations,
                field,
                value.clone(),
                "Kuwo",
                &format!("https://www.kuwo.cn/album_detail/{}", program.albumid),
            );
            observe(
                local,
                &mut result.observations,
                field,
                value,
                "Apple Music",
                &format!(
                    "https://music.apple.com/us/album/{}?i={}",
                    row.collection_id, row.track_id
                ),
            );
        }
        witnesses.push(json!({"fileName":local.file_name,"distributorAsset":song.musicrid,"previewTrackId":row.track_id,"exactAssetSize":anchor}));
    }
    result.diagnostic = json!({"status":"distributor_retail_layout_reviewed","albumId":program.albumid,
        "witnesses":witnesses,"conflictingOccurrences":conflicts});
    Ok(result)
}

fn distributor_marker(comment: Option<&str>, description: Option<&str>, allow_english: bool) -> bool {
    let mut markers = [comment, description]
        .into_iter()
        .flatten()
        .filter(|value| !value.is_empty())
        .peekable();
    markers.peek().is_some() && markers.all(|value| value == "酷我音乐" || allow_english && value.eq_ignore_ascii_case("kuwo"))
}

pub(super) fn distributor_file(local: &LocalTrack) -> bool {
    distributor_program_file(local, false)
}

pub(super) fn distributor_program_file(local: &LocalTrack, allow_english_marker: bool) -> bool {
    local.musicbrainz_release_id.is_none()
        && local.discogs_release_id.is_none()
        && local
            .track
            .source
            .as_ref()
            .and_then(|source| read_track_metadata_without_lyrics(&source.path).ok())
            .is_some_and(|track| {
                distributor_marker(track.comment.as_deref(), track.description.as_deref(), allow_english_marker)
            })
}

fn asset_title(value: &str) -> String {
    let key = catalog_title(value);
    key.strip_suffix(" (album version)").unwrap_or(&key).to_owned()
}

fn asset_credit(value: &str, local: &LocalTrack) -> bool {
    let actual = crate::state::providers::split_artist_names(&[value.to_owned()]);
    let expected = split_collaborative_artists(&local.track.artist, &local.track.artists);
    actual.len() == expected.len() && actual.iter().zip(&expected).all(|(a,b)| {
        exact_artist_identity(a,b)
            || latin_key(&normalized_release_identity(a)).is_some_and(|key| {
                latin_key(&normalized_release_identity(b)) == Some(key)
            })
    })
}

fn candidate_asset<'a>(program: &'a Program, local: &LocalTrack) -> Option<(&'a Song, u32, u64)> {
    distributor_asset(program, local, true)
}

fn distributor_asset<'a>(
    program: &'a Program,
    local: &LocalTrack,
    require_size: bool,
) -> Option<(&'a Song, u32, u64)> {
    let title = catalog_title(local.track.title.as_deref()?);
    let seconds = local.track.length?;
    let source = local.track.source.as_ref()?;
    // Exact-size FLACs disclose the distributor asset. Do not treat other
    // formats, remixes, or shorter excerpts as the same occurrence.
    if seconds < 90.0
        || !seconds.is_finite()
        || !unqualified(&title)
        || !source.path.extension()?.eq_ignore_ascii_case("flac")
    {
        return None;
    }
    let bytes = source.path.metadata().ok()?.len();
    let mut matches = program.musiclist.iter().filter(|song| {
        asset_title(&song.songname) == title
            && (exact_artist_identity(&song.artist, &local.album_artist) || asset_credit(&song.artist, local))
            && song.duration.parse::<u32>().ok() == Some(seconds.floor() as u32)
            && if require_size {
                format_size_matches(&song.format_info, "flac", bytes)
            } else {
                song.format_info
                    .split([',', ';'])
                    .any(|part| part == "format:flac")
            }
    });
    let song = matches.next()?;
    let number = song.track.parse::<u32>().ok().filter(|n| *n > 0)?;
    if matches.next().is_some()
        || local
            .track
            .tagged_track_number
            .is_some_and(|captured| captured != number)
        || local
            .year
            .as_deref()
            .is_some_and(|year| Some(year) != program.release_year())
    {
        return None;
    }
    Some((song, number, (seconds * 1000.0).round() as u64))
}

fn described_program_id<'a>(rows: &'a [Value], edition: &str, artist: &str, description: &str) -> Result<&'a str,String> {
    let matching: BTreeSet<_> = rows
        .iter()
        .filter(|item| {
            item["name"]
                .as_str()
                .is_some_and(|name| edition_key(name) == edition)
                && item["artist"]
                    .as_str()
                    .is_some_and(|a| exact_artist_identity(a, artist))
                && item["info"]
                    .as_str()
                    .is_some_and(|info| has_description(description, info))
        })
        .filter_map(|item| {
            item["albumid"]
                .as_str()
                .filter(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
        })
        .collect();
    let matching: Vec<_> = matching.into_iter().collect();
    let [id] = matching.as_slice() else { return Err("distributor_description_unbound".into()); };
    Ok(*id)
}

#[allow(clippy::too_many_arguments)]
async fn sourced_program(
    folder: &Path,
    album: &str,
    artist: &str,
    edition: &str,
    description: &str,
    narrow_search: bool,
    cancelled: &AtomicBool,
    cache: Option<&crate::state::sqlite::CacheState>,
) -> Result<(Program, Option<Value>), String> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let term = if narrow_search {
        format!("{artist} {album}")
    } else {
        album.to_owned()
    };
    let endpoint = reqwest::Url::parse(KUWO).expect("constant catalog URL");
    let limit=if narrow_search { "100" } else { "20" };
    let response = search_programs_cancellable_at(&http, &endpoint, &term,limit,Some(cancelled)).await?;
    let mut search_url=endpoint.clone();search_url.query_pairs_mut().extend_pairs(search_program_query(&term,limit));
    let (rows, search_receipt) = match cache {
        Some(cache) => { let (rows,receipt)=retain_described_catalog(response,cache,search_url.as_str())?;(rows,Some(receipt)) },
        None => (response.data?,None),
    };
    let id = described_program_id(&rows, edition, artist, description)?;
    let (program, program_receipt) = match cache {
        Some(cache) => {
            let mut url=endpoint.clone();url.query_pairs_mut().extend_pairs(program_detail_query(id));
            let (program,receipt)=retain_described_catalog(get_catalog_program_at(&http,&endpoint,id).await?,cache,url.as_str())?;
            if program.musiclist.len()<2 {return Err("incomplete_distributor_program".into());}
            (program,Some(receipt))
        },
        None => (get_program(&http,id).await?,None),
    };
    if edition_key(&program.name) != edition
        || !exact_artist_identity(&program.artist, artist)
        || !has_description(description, &program.info)
    {
        return Err("distributor_description_unbound".into());
    }
    let cover = cover_url(&program.hts_img).ok_or("untrusted_distributor_artwork")?;
    let (matched, artwork) = match cache {
        Some(cache) => {let (matched,pointer)=retained_artwork(folder,&http,cover,cache).await?;(matched,Some(pointer))},
        None => (linked_single::same_artwork(folder,&fetch(&http,cover,&[]).await?).is_some(),None),
    };
    if !matched { return Err("distributor_artwork_unbound".into()); }
    Ok((program,search_receipt.map(|search|json!({"search":search,"program":program_receipt,"apple":[],"artwork":{"kuwo":artwork}}))))
}

async fn retained_artwork(folder: &Path, http: &reqwest::Client, url: reqwest::Url, cache: &crate::state::sqlite::CacheState) -> Result<(bool,Value),String> {
    let (bytes,status,response_url)=fetch_receipted(http,url.clone(),&[]).await?;
    retain_artwork_bytes(folder,&bytes,status,url.as_str(),&response_url,cache)
}

fn retain_artwork_bytes(folder: &Path, bytes: &[u8], status: u16, url: &str, response_url: &str, cache: &crate::state::sqlite::CacheState) -> Result<(bool,Value),String> {
    use base64::Engine;
    use crate::infra::hash::Sha256;
    let digest=format!("{:x}",Sha256::digest(bytes));
    let key=super::super::source_cache_identity(url,&digest);
    let matched=linked_single::same_artwork(folder,bytes).is_some();
    let receipt=json!({"url":url,"responseUrl":response_url,"httpStatus":status,"sha256":digest,
        "bodyBytes":bytes.len(),"bodyBase64":base64::engine::general_purpose::STANDARD.encode(bytes),"matched":matched});
    cache.set_release_detail("described-edit-artwork-v1",&key,&receipt).map_err(|_|"described_edit_artwork_receipt_unavailable")?;
    if cache.release_detail("described-edit-artwork-v1",&key).as_ref()!=Some(&receipt) {return Err("described_edit_artwork_receipt_unavailable".into());}
    Ok((matched,json!({"cacheScope":"described-edit-artwork-v1","cacheKey":key,"sha256":digest,
        "url":url,"responseUrl":response_url,"httpStatus":status,"bodyBytes":bytes.len(),"matched":matched})))
}

fn retain_described_catalog<T>(response: CatalogResponse<T>, cache: &crate::state::sqlite::CacheState, url: &str) -> Result<(T,Value),String> {
    use crate::infra::hash::Sha256;
    let digest=format!("{:x}",Sha256::digest(response.body.as_bytes()));
    let key=super::super::source_cache_identity(url,&digest);
    let receipt=json!({"url":url,"responseUrl":response.response_url,"httpStatus":response.status,
        "body":response.body,"sha256":digest,"encoding":"utf-8"});
    cache.set_release_detail("described-edit-program-v1",&key,&receipt).map_err(|_|"described_edit_receipt_unavailable")?;
    if cache.release_detail("described-edit-program-v1",&key).as_ref()!=Some(&receipt) { return Err("described_edit_receipt_unavailable".into()); }
    Ok((response.data?,json!({"cacheScope":"described-edit-program-v1","cacheKey":key,"sha256":digest,"url":url,
        "httpStatus":response.status,"responseUrl":response.response_url})))
}

async fn described_apple_rows(services: &AutoTagServices<'_>, endpoint: &str, query: &[(&str,&str)], receipts: &mut Value) -> Result<Vec<AppleTrack>,String> {
    let response=interlude_program::discover_receipted(services,endpoint,query).await?;
    let receipt=response.receipt;
    let url=receipt["requestedUrl"].as_str().ok_or("described_edit_receipt_unavailable")?;
    let raw=CatalogResponse {data:Ok(response.rows),body:receipt["responseBody"].as_str().ok_or("described_edit_receipt_unavailable")?.to_owned(),
        status:receipt["httpStatus"].as_u64().ok_or("described_edit_receipt_unavailable")? as u16,
        response_url:receipt["responseUrl"].as_str().ok_or("described_edit_receipt_unavailable")?.to_owned()};
    let (rows,pointer)=retain_described_catalog(raw,services.cache,url)?;
    receipts["apple"].as_array_mut().expect("described edit source receipt list").push(pointer);
    Ok(rows)
}

pub(super) async fn search_programs(
    http: &reqwest::Client,
    term: &str,
    limit: &str,
) -> Result<Vec<Value>, String> {
    search_programs_at(http, &reqwest::Url::parse(KUWO).expect("constant catalog URL"), term, limit).await?.data
}

fn search_program_query<'a>(term: &'a str, limit: &'a str) -> [(&'static str, &'a str); 8] {
    [("all",term),("ft","album"),("itemset","web_2013"),("client","kt"),
        ("pn","0"),("rn",limit),("rformat","json"),("encoding","utf8")]
}

fn program_detail_query(id: &str) -> [(&str, &str); 6] {
    [("stype","albuminfo"),("albumid",id),("pn","0"),("rn","50"),("rformat","json"),("encoding","utf8")]
}

pub(super) async fn search_programs_at(
    http: &reqwest::Client,
    url: &reqwest::Url,
    term: &str,
    limit: &str,
) -> Result<CatalogResponse<Vec<Value>>, String> {
    search_programs_cancellable_at(http, url, term, limit, None).await
}

fn search_receipt(data: Result<Vec<Value>, String>, pages: Vec<Value>) -> CatalogResponse<Vec<Value>> {
    let last = pages.last().expect("a search receipt requires a received page");
    let status = last["httpStatus"].as_u64().unwrap() as u16;
    let response_url = last["responseUrl"].as_str().unwrap().to_owned();
    let body = if pages.len() == 1 { pages[0]["responseBody"].as_str().unwrap().to_owned() }
        else { json!({"kind":"paginated_distributor_search","complete":data.is_ok(),
            "pageLimit":5,"rowLimit":500,"failure":data.as_ref().err(),"pages":pages}).to_string() };
    CatalogResponse { data, body, status, response_url }
}

async fn search_programs_cancellable_at(
    http: &reqwest::Client,
    url: &reqwest::Url,
    term: &str,
    limit: &str,
    cancelled: Option<&AtomicBool>,
) -> Result<CatalogResponse<Vec<Value>>, String> {
    use crate::infra::hash::Sha256;
    const MAX_PAGES: usize = 5;
    const MAX_ROWS: usize = 500;
    let size = limit.parse::<usize>().ok().filter(|n| (1..=100).contains(n))
        .ok_or("invalid_distributor_search_limit")?;
    let mut total = None;
    let mut rows = Vec::new();
    let mut ids = BTreeSet::new();
    let mut pages = Vec::new();
    for page in 0..MAX_PAGES {
        let acquired = async {
            if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) { return Err("cancelled".into()); }
            let number = page.to_string();
            let mut query = search_program_query(term, limit);
            query[4].1 = &number;
            let response = catalog_at(http, url, &query).await?;
            let mut request_url = url.clone();request_url.query_pairs_mut().extend_pairs(query);
            pages.push(json!({"requestedUrl":request_url.as_str(),"responseUrl":response.response_url,
                "httpStatus":response.status,"responseSha256":format!("{:x}",Sha256::digest(response.body.as_bytes())),
                "responseBody":response.body}));
            let data = response.data?;
            let count = data["total"].as_str().and_then(|n| n.parse::<usize>().ok())
                .ok_or("invalid_distributor_search_total")?;
            if count > MAX_ROWS || count.div_ceil(size) > MAX_PAGES { return Err("distributor_search_cap_exceeded".into()); }
            if total.is_some_and(|total| total != count) { return Err("changed_distributor_search_total".into()); }
            total = Some(count);
            if data["pn"].as_str() != Some(number.as_str())
                || data.get("rn").is_some_and(|rn| rn.as_str() != Some(limit)) {
                return Err("unexpected_distributor_search_page".into());
            }
            let batch = data["albumlist"].as_array().ok_or("missing_albums")?;
            if batch.len() != size.min(count.saturating_sub(rows.len())) { return Err("truncated_distributor_search".into()); }
            for row in batch {
                let id = row["albumid"].as_str().filter(|id| id.parse::<u64>().is_ok_and(|n| n > 0))
                    .ok_or("invalid_distributor_search_id")?;
                if !ids.insert(id.to_owned()) { return Err("repeated_distributor_search_id".into()); }
            }
            rows.extend(batch.iter().cloned());
            Ok(rows.len() == count)
        }.await;
        match acquired {
            Ok(true) => return Ok(search_receipt(Ok(rows),pages)),
            Ok(false) => {},
            Err(reason) if pages.is_empty() => return Err(reason),
            Err(reason) => return Ok(search_receipt(Err(reason),pages)),
        }
    }
    Ok(search_receipt(Err("distributor_search_cap_exceeded".into()),pages))
}

fn named_mix_edit(title: &str, album: &str) -> bool {
    title
        .trim()
        .strip_suffix(')')
        .and_then(|title| title.rsplit_once('('))
        .is_some_and(|(base, mix)| {
            let name = title_key(mix);
            edition_key(base) == edition_key(album)
                && name.ends_with(" mix edit")
                && name.split_whitespace().count() >= 4
        })
}

fn retail_edit_match(
    row: &AppleTrack,
    title: &str,
    album: &str,
    artist: &str,
    number: u32,
    duration: u64,
    year: &str,
) -> bool {
    let collection = title_key(&row.collection_name);
    let base = collection
        .strip_suffix(" single")
        .or_else(|| collection.strip_suffix(" ep"))
        .unwrap_or(&collection);
    row.wrapper_type == "track"
        && row.kind == "song"
        && row.collection_id > 0
        && row.track_id > 0
        && base == title_key(album)
        && row.track_number == Some(number)
        && title_key(&row.track_name) == title_key(title)
        && exact_artist_identity(&row.artist_name, artist)
        // MP3 tag-reader duration includes frame and container rounding.
        && (row.track_time_millis - duration as f64).abs() <= 80.0
        && date_year(&row.release_date) == Some(year)
}

fn finish_described_edit_diagnostic(mut diagnostic: Value, terminal: Value) -> Value {
    if diagnostic.is_null() || diagnostic["status"] == "described_edit_validation_pending" {
        return terminal;
    }
    // Keep a specific acquisition failure, with the completed checks and receipts.
    for field in ["retailChecks", "sourceReceipts", "cancelled"] {
        if let Some(value) = terminal.get(field) { diagnostic[field] = value.clone(); }
    }
    diagnostic
}

async fn gather_described_edit(
    folder: &Path,
    local: &LocalTrack,
    description: &str,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut evidence = ProgramEvidence::default();
    let (Some(title), Some(source), Some(seconds)) = (
        local.track.title.as_deref(),
        local.track.source.as_ref(),
        local.track.length,
    ) else {
        return Ok(evidence);
    };
    if !seconds.is_finite()
        || seconds < 90.0
        || !source
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
        || !local
            .track
            .artist
            .as_deref()
            .is_some_and(|artist| exact_artist_identity(artist, &local.album_artist))
    {
        return Ok(evidence);
    }
    let edition = edition_key(&local.album);
    let (program, receipts) = sourced_program(
        folder,
        &local.album,
        &local.album_artist,
        &edition,
        description,
        true,
        cancelled,
        Some(services.cache),
    )
    .await?;
    let mut source_receipts=receipts.expect("described edit requested source retention");
    evidence.diagnostic=json!({"status":"described_edit_validation_pending","sourceReceipts":source_receipts});
    let duration = (seconds * 1_000.0).round() as u64;
    let bytes = source
        .path
        .metadata()
        .map_err(|_| "distributor_asset_unreadable")?
        .len();
    let mut matches = program.musiclist.iter().filter(|song| {
        title_key(&song.songname) == title_key(title)
            && exact_artist_identity(&song.artist, &local.album_artist)
            && song.duration.parse::<u64>().ok() == Some(seconds.floor() as u64)
            && format_size_matches(&song.format_info, "mp3", bytes)
    });
    let Some(song) = matches.next() else {
        evidence.diagnostic =
            json!({"status":"described_edit_asset_unbound","albumId":program.albumid,"sourceReceipts":source_receipts});
        return Ok(evidence);
    };
    let Some(number) = song.track.parse::<u32>().ok().filter(|n| *n > 0) else {
        return Err("described_edit_position_missing".into());
    };
    let year = program
        .release_year()
        .expect("validated distributor program");
    if matches.next().is_some()
        || local
            .track
            .tagged_track_number
            .is_some_and(|known| known != number)
        || local.year.as_deref().is_some_and(|known| known != year)
    {
        return Err("described_edit_not_unique".into());
    }
    let term = format!("{} {title}", local.album_artist);
    let mut retail_checks = Vec::new();
    // A local issue can be absent in the default catalog. Use a bounded
    // secondary storefront and validate the full returned single.
    for country in ["us", "jp"] {
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        let search = match described_apple_rows(
            services,
            "search",
            &[
                ("term", &term),
                ("entity", "song"),
                ("media", "music"),
                ("country", country),
                ("limit", "40"),
            ],
            &mut source_receipts,
        )
        .await
        {
            Ok(rows) => rows,
            Err(reason) => {
                evidence.diagnostic = json!({"status":"described_edit_retail_unavailable","country":country,"reason":reason,"sourceReceipts":source_receipts});
                continue;
            }
        };
        let mut candidates = search.iter().filter(|row| {
            retail_edit_match(
                row,
                title,
                &local.album,
                &local.album_artist,
                number,
                duration,
                year,
            )
        });
        let Some(hit) = candidates.next() else {
            retail_checks.push(json!({"country":country,"status":"no_matching_occurrence"}));
            continue;
        };
        if candidates.next().is_some() {
            return Err("described_edit_retail_not_unique".into());
        }
        let identity = hit.collection_id.to_string();
        let rows = described_apple_rows(
            services,
            "lookup",
            &[
                ("id", &identity),
                ("entity", "song"),
                ("country", country),
                ("limit", "30"),
            ],
            &mut source_receipts,
        )
        .await?;
        let Some(collection) = rows
            .iter()
            .find(|row| row.wrapper_type == "collection" && row.collection_id == hit.collection_id)
        else {
            continue;
        };
        if !exact_artist_identity(&collection.artist_name, &local.album_artist)
            || date_year(&collection.release_date) != Some(year)
        {
            continue;
        }
        let Some(programs) =
            interlude_program::programs(&BTreeSet::from([hit.collection_id]), &rows)
        else {
            retail_checks.push(json!({"country":country,"status":"incomplete_single_program"}));
            continue;
        };
        let mut matching = programs[0].tracks.iter().copied().filter(|row| {
            retail_edit_match(
                row,
                title,
                &local.album,
                &local.album_artist,
                number,
                duration,
                year,
            )
        });
        let Some(retail) = matching.next() else {
            continue;
        };
        if matching.next().is_some()
            || retail.track_id != hit.track_id
            || local
                .track
                .disc_number
                .is_some_and(|disc| retail.disc_number != Some(disc))
            || local.track.disc_total.is_some_and(|total| total != 1)
        {
            retail_checks.push(
                json!({"country":country,"status":"single_conflicts_with_captured_position"}),
            );
            continue;
        }
        let (artwork_match,artwork)=retail_artwork_result(folder,&rows,collection.collection_id,Some(services.cache)).await?;
        source_receipts["artwork"]["apple"]=json!(artwork);
        if !artwork_match {
            retail_checks.push(json!({"country":country,"status":"artwork_unbound"}));
            continue;
        }
        let Ok(full) =
            raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled).await
        else {
            return Err("described_edit_local_audio_unavailable".into());
        };
        let (preview_match,preview_receipt)=interlude_program::aligned_preview_match_receipted(&retail.preview_url,&full,cancelled).await;
        if preview_match != Some(true) {
            retail_checks.push(json!({"country":country,"status":"preview_unverified"}));
            continue;
        }
        let distributor = format!("https://www.kuwo.cn/album_detail/{}", program.albumid);
        let storefront = format!(
            "https://music.apple.com/{country}/album/{}?i={}",
            retail.collection_id, retail.track_id
        );
        for (field, value) in [
            (Field::TrackNumber, json!(number)),
            (Field::Year, json!(year)),
            (Field::AlbumArtist, json!(collection.artist_name)),
        ] {
            evidence
                .withheld_positions
                .insert((local.file_name.clone(), field));
            observe(
                local,
                &mut evidence.observations,
                field,
                value.clone(),
                "Kuwo",
                &distributor,
            );
            observe(
                local,
                &mut evidence.observations,
                field,
                value,
                "Apple Music",
                &storefront,
            );
        }
        evidence.diagnostic = json!({"status":"described_edit_verified","albumId":program.albumid,
            "fileName":local.file_name,"distributorAsset":song.musicrid,"previewTrackId":retail.track_id,
            "localDurationMs":duration,"retailDurationMs":retail.track_time_millis,"sourceReceipts":source_receipts,
            "inputSha256":source.content_sha256(),"previewReceipt":preview_receipt});
        return Ok(evidence);
    }
    let mut terminal=json!({"status":"described_edit_retail_unconfirmed","albumId":program.albumid,
        "localDurationMs":duration,"retailChecks":retail_checks,"sourceReceipts":source_receipts});
    if cancelled.load(Ordering::Acquire) {
        terminal["status"]=json!("described_edit_cancelled");terminal["cancelled"]=json!(true);
    }
    evidence.diagnostic=finish_described_edit_diagnostic(evidence.diagnostic,terminal);
    Ok(evidence)
}

pub(super) async fn get_program(http: &reqwest::Client, id: &str) -> Result<Program, String> {
    let program = get_catalog_program(http, id).await?;
    if program.musiclist.len() < 2 {
        return Err("incomplete_distributor_program".into());
    }
    Ok(program)
}

async fn get_catalog_program(http: &reqwest::Client, id: &str) -> Result<Program, String> {
    get_catalog_program_at(http, &reqwest::Url::parse(KUWO).expect("constant catalog URL"), id).await?.data
}

pub(super) async fn get_catalog_program_at(
    http: &reqwest::Client,
    url: &reqwest::Url,
    id: &str,
) -> Result<CatalogResponse<Program>, String> {
    let raw = catalog_at(http, url, &program_detail_query(id)).await?;
    Ok(raw.parse(|value| parse_program(value, id).ok_or_else(|| "incomplete_distributor_program".into())))
}

fn distributor_single_text(raw: &str) -> String {
    raw.replace(r"\\u0026", "&")
        .replace(r"\u0026", "&")
        .replace(r"\\u003c", "<")
        .replace(r"\u003c", "<")
        .replace(r"\\u003e", ">")
        .replace(r"\u003e", ">")
}

fn single_credits(value: &str, expected: &[String]) -> bool {
    let credit = crate::infra::text::comparison_text(&distributor_single_text(value));
    let names = crate::state::providers::split_artist_name_occurrences(&[credit]);
    names.len() == expected.len()
        && names
            .iter()
            .zip(expected)
            .all(|(actual, expected)| exact_artist_identity(actual, expected))
}

fn single_description(local: &str, raw: &str) -> bool {
    let expected = description(&distributor_single_text(raw));
    expected.chars().count() >= 48 && local.contains(&expected)
}

fn split_ending_qualifier(title: &str) -> Option<(&str, &str)> {
    title.trim().strip_suffix(')')?.rsplit_once('(')
}

fn same_single_version(left: &str, right: &str) -> bool {
    split_ending_qualifier(left)
        .zip(split_ending_qualifier(right))
        .is_some_and(|((left_base, left_version), (right_base, right_version))| {
            !left_version.trim().is_empty()
                && catalog_title(left_base) == catalog_title(right_base)
                && catalog_title(left_version) == catalog_title(right_version)
        })
}

fn linked_apple_album(value: &str) -> Option<u64> {
    let url = reqwest::Url::parse(value).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("music.apple.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path: Vec<_> = url.path_segments()?.collect();
    match path.as_slice() {
        [region, "album", id] | [region, "album", _, id]
            if region.len() == 2 && region.bytes().all(|byte| byte.is_ascii_lowercase()) =>
        {
            id.parse::<u64>().ok().filter(|id| *id > 0)
        }
        _ => None,
    }
}

async fn recorded_single_release(
    recording: Uuid,
    title: &str,
    artist: &str,
    duration_ms: f64,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<(Uuid, String, u64), String> {
    let membership = mb_json(
        services,
        None,
        &[
            ("recording", recording.to_string()),
            ("fmt", "json".into()),
            ("limit", "25".into()),
        ],
        cancelled,
    )
    .await?;
    let Some([release]) = membership["releases"].as_array().map(Vec::as_slice) else {
        return Err("ambiguous_single_recording_membership".into());
    };
    if membership["release-count"] != 1 || membership["release-offset"] != 0 {
        return Err("incomplete_single_recording_membership".into());
    }
    let id = release["id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("invalid_release_id")?;
    let detail = mb_json(
        services,
        Some(id),
        &[
            ("inc", "recordings+artist-credits+url-rels".into()),
            ("fmt", "json".into()),
        ],
        cancelled,
    )
    .await?;
    let Some([medium]) = detail["media"].as_array().map(Vec::as_slice) else {
        return Err("recorded_release_is_not_a_single_medium".into());
    };
    let Some([track]) = medium["tracks"].as_array().map(Vec::as_slice) else {
        return Err("recorded_release_is_not_a_single_track".into());
    };
    let date = detail["date"]
        .as_str()
        .filter(|date| date.len() == 10 && date_year(date).is_some())
        .ok_or("recorded_release_has_no_exact_date")?;
    if detail["id"] != id.to_string()
        || detail["status"] != "Official"
        || !exact_credit(&detail, artist)
        || medium["format"] != "Digital Media"
        || medium["position"] != 1
        || medium["track-count"] != 1
        || track["position"] != 1
        || !exact_credit(track, artist)
        || track["recording"]["id"] != recording.to_string()
        || track["recording"]["video"] != false
        || !track["title"]
            .as_str()
            .is_some_and(|name| same_single_version(title, name))
        || !track["length"]
            .as_f64()
            .is_some_and(|length| (length - duration_ms).abs() < 1_000.0)
    {
        return Err("recorded_single_conflicts_with_file".into());
    }
    let links: BTreeSet<_> = detail["relations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| matches!(row["type"].as_str(), Some("streaming" | "free streaming")))
        .filter_map(|row| linked_apple_album(row["url"]["resource"].as_str()?))
        .collect();
    let (Some(apple), None) = (links.first(), links.iter().nth(1)) else {
        return Err("no_unique_linked_storefront_single".into());
    };
    Ok((id, date.into(), *apple))
}

pub(in super::super) async fn gather_recorded_single(
    folder: &Path,
    local: &LocalTrack,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut evidence = ProgramEvidence::default();
    let track = &local.track;
    let (Some(title), Some(recording), Some(seconds), Some(source)) = (
        track.title.as_deref(),
        track
            .musicbrainz_track_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
        track.length,
        track.source.as_ref(),
    ) else {
        return Ok(evidence);
    };
    let credits = split_collaborative_artists(&track.artist, &track.artists);
    let [artist] = credits.as_slice() else {
        return Ok(evidence);
    };
    let album = catalog_title(&local.album);
    if services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || services.providers.musicbrainz_base() != "https://musicbrainz.org/ws/2"
        || !exact_artist_identity(artist, &local.album_artist)
        || split_ending_qualifier(title)
            .is_none_or(|(base, _)| catalog_title(base) != album)
        || folder
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| catalog_title(name) != album)
        || [
            track.tagged_track_number,
            track.tagged_track_total,
            track.disc_number,
            track.disc_total,
        ]
        .into_iter()
        .flatten()
        .any(|value| value != 1)
        || !local.fields.iter().any(|field| {
            matches!(
                field,
                Field::AlbumArtist | Field::TrackNumber | Field::DiscNumber | Field::Year
            )
        })
        || !seconds.is_finite()
        || seconds < 30.0
        || !source
            .path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("mp3"))
        || !distributor_file(local)
        || cancelled.load(Ordering::Acquire)
    {
        return Ok(evidence);
    }
    let note = local_description(folder).ok_or("missing_recorded_single_note")?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let term = format!("{artist} {}", local.album);
    let rows = search_programs(&http, &term, "100").await?;
    let mut listed = rows.iter().filter(|row| {
        row["name"]
            .as_str()
            .is_some_and(|name| catalog_title(name) == album)
            && row["artist"]
                .as_str()
                .is_some_and(|name| exact_artist_identity(name, artist))
    });
    let Some(listing) = listed.next() else {
        return Err("no_recorded_distributor_single".into());
    };
    if listed.next().is_some() {
        return Err("ambiguous_recorded_distributor_single".into());
    }
    let album_id = listing["albumid"]
        .as_str()
        .ok_or("missing_distributor_single_id")?;
    let program = get_catalog_program(&http, album_id).await?;
    let [song] = program.musiclist.as_slice() else {
        return Err("not_a_distributor_single".into());
    };
    let year = program
        .release_year()
        .ok_or("recorded_single_missing_year")?;
    let bytes = source
        .path
        .metadata()
        .map_err(|_| "distributor_asset_unreadable")?
        .len();
    if catalog_title(&program.name) != album
        || !exact_artist_identity(&program.artist, artist)
        || !single_description(&note, &program.info)
        || song.track != "1"
        || song.release_date.get(..10) != Some(program.issued.as_str())
        || !same_single_version(title, &crate::infra::text::comparison_text(&song.songname))
        || !exact_artist_identity(&song.artist, artist)
        || song.duration.parse::<u64>().ok() != Some(seconds.floor() as u64)
        || !format_size_matches(&song.format_info, "mp3", bytes)
        || local
            .year
            .as_deref()
            .is_some_and(|captured| captured != year)
    {
        return Err("recorded_distributor_single_asset_unbound".into());
    }
    let ms = seconds * 1_000.0;
    let (release, date, apple) =
        recorded_single_release(recording, title, artist, ms, services, cancelled).await?;
    if date != program.issued {
        return Err("recorded_single_issue_dates_conflict".into());
    }
    let rows = discover(
        services,
        "lookup",
        &[
            ("id", &apple.to_string()),
            ("entity", "song"),
            ("country", "us"),
            ("limit", "5"),
        ],
    )
    .await?;
    let collection =
        complete_retail_collection(&rows, apple).ok_or("incomplete_linked_storefront_single")?;
    let Some(row) = rows
        .iter()
        .find(|row| row.collection_id == apple && row.wrapper_type == "track" && row.kind == "song")
    else {
        return Err("missing_linked_storefront_song".into());
    };
    if collection.track_count != 1
        || row.track_count != 1
        || row.track_number != Some(1)
        || row.disc_number != Some(1)
        || row.disc_count != Some(1)
        || !exact_artist_identity(&collection.artist_name, artist)
        || !exact_artist_identity(&row.artist_name, artist)
        || collection.release_date.get(..10) != Some(date.as_str())
        || row.release_date.get(..10) != Some(date.as_str())
        || !same_single_version(title, &row.track_name)
        // Incomparable (NaN) durations count as a conflict.
        || !matches!((row.track_time_millis - ms).abs().partial_cmp(&55.0), Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal))
    {
        return Err("linked_storefront_single_conflicts_with_asset".into());
    }
    let mut artwork = retail_artwork_url(collection).ok_or("untrusted_retail_artwork")?;
    let full = artwork
        .path()
        .strip_suffix("/100x100bb.jpg")
        .map(|stem| format!("{stem}/600x600bb.jpg"))
        .ok_or("unknown_retail_artwork_size")?;
    artwork.set_path(&full);
    if linked_single::same_artwork(folder, &fetch(&http, artwork, &[]).await?).is_none() {
        return Err("recorded_single_artwork_unconfirmed".into());
    }
    let raw = raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled)
        .await
        .map_err(|_| "local_fingerprint_unavailable")?;
    if aligned_preview_match(&row.preview_url, &raw, cancelled).await != Some(true) {
        return Err("recorded_single_preview_unconfirmed".into());
    }
    let native = format!("https://musicbrainz.org/release/{release}");
    let retail = format!(
        "https://music.apple.com/us/album/{apple}?i={}",
        row.track_id
    );
    for (field, value) in [
        (Field::AlbumArtist, json!(collection.artist_name)),
        (Field::TrackNumber, json!(1)),
        (Field::DiscNumber, json!(1)),
        (Field::Year, json!(year)),
    ] {
        observe(
            local,
            &mut evidence.observations,
            field,
            value.clone(),
            "MusicBrainz",
            &native,
        );
        observe(
            local,
            &mut evidence.observations,
            field,
            value,
            "Apple Music",
            &retail,
        );
    }
    evidence.diagnostic = json!({"status":"verified_recorded_digital_single","distributorAlbum":album_id,
        "distributorAsset":song.musicrid,"recording":recording.to_string(),"release":release.to_string(),
        "previewTrack":row.track_id,"issueDate":date});
    Ok(evidence)
}

fn promo_matches(detail: &Value, id: Uuid, lead: &str, title: &str, year: &str, ms: f64) -> bool {
    let [medium] = detail["media"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return false;
    };
    let [track] = medium["tracks"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return false;
    };
    detail["id"] == id.to_string()
        && detail["title"]
            .as_str()
            .is_some_and(|name| catalog_title(name) == catalog_title(title))
        && exact_credit(detail, lead)
        && detail["status"] == "Promotion"
        && detail["date"]
            .as_str()
            .is_some_and(|date| date == year || date_year(date) == Some(year))
        && medium["position"] == 1
        && medium["format"]
            .as_str()
            .is_some_and(|format| !format.is_empty() && !is_video_medium(Some(format)))
        && medium["track-count"] == 1
        && track["position"] == 1
        && exact_credit(track, lead)
        && track["recording"]["video"].as_bool() == Some(false)
        && track["title"]
            .as_str()
            .is_some_and(|name| catalog_title(name) == catalog_title(title))
        && track["recording"]["id"]
            .as_str()
            .is_some_and(|id| id.parse::<Uuid>().is_ok())
        && track["length"]
            .as_f64()
            .is_some_and(|length| (length - ms).abs() < 1000.0)
}

async fn verify_distributor_single(
    folder: &Path,
    local: &LocalTrack,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let track = &local.track;
    let credits = split_collaborative_artists(&track.artist, &track.artists);
    let ([lead, guests @ ..], Some(title), Some(year), Some(seconds), Some(source)) = (
        credits.as_slice(),
        track.title.as_deref(),
        local.year.as_deref(),
        track.length,
        track.source.as_ref(),
    ) else {
        return Ok(ProgramEvidence::default());
    };
    let qualified_title = local.album.strip_suffix(" - Single").unwrap_or_default();
    if guests.is_empty()
        || !local.fields.contains(&Field::TrackNumber)
        || track.disc_number.is_some_and(|disc| disc != 1)
        || track.disc_total.is_some_and(|total| total != 1)
        || track.tagged_track_total.is_some_and(|total| total != 1)
        || !unqualified(title)
        || title_key(qualified_title) != title_key(title)
        || !super::distributor_credits::featured_credit(qualified_title)
            .is_some_and(|featured| single_credits(featured, guests))
        || !source
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
        || !seconds.is_finite()
        || seconds < 30.0
        || !distributor_file(local)
        || services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || services.providers.musicbrainz_base() != "https://musicbrainz.org/ws/2"
        || cancelled.load(Ordering::Acquire)
    {
        return Ok(ProgramEvidence::default());
    }
    let note = local_description(folder).ok_or("missing_distributor_note")?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let search = search_programs(&http, &local.album, "50").await?;
    let release_matches = |name: &str, artist: &str| {
        catalog_title(&distributor_single_text(name)) == catalog_title(&local.album)
            && single_credits(artist, &credits)
    };
    let mut selected = search.iter().filter(|row| {
        row["name"]
            .as_str()
            .zip(row["artist"].as_str())
            .is_some_and(|(name, artist)| release_matches(name, artist))
    });
    let listed = selected.next().ok_or("no_matching_distributor_single")?;
    if selected.next().is_some()
        || !listed["info"]
            .as_str()
            .is_some_and(|info| single_description(&note, info))
    {
        return Err("unbound_distributor_single".into());
    }
    let album_id = listed["albumid"]
        .as_str()
        .ok_or("missing_distributor_single_id")?;
    let program = get_catalog_program(&http, album_id).await?;
    let [song] = program.musiclist.as_slice() else {
        return Err("not_a_distributor_single".into());
    };
    let bytes = source
        .path
        .metadata()
        .map_err(|_| "distributor_asset_unreadable")?
        .len();
    if !release_matches(&program.name, &program.artist)
        || !single_description(&note, &program.info)
        || program.release_year() != Some(year)
        || song.track != "1"
        || song.release_date != program.issued
        || catalog_title(&song.songname) != catalog_title(title)
        || !single_credits(&song.artist, &credits)
        || song.duration.parse::<u64>().ok() != Some(seconds.floor() as u64)
        || !format_size_matches(&song.format_info, "mp3", bytes)
    {
        return Err("unbound_distributor_single_asset".into());
    }
    let cover = cover_url(&program.hts_img).ok_or("untrusted_distributor_artwork")?;
    if listed["hts_img"]
        .as_str()
        .and_then(cover_url)
        .is_none_or(|sample| sample.path() != cover.path())
        || linked_single::same_artwork(folder, &fetch(&http, cover, &[]).await?).is_none()
    {
        return Err("distributor_artwork_unbound".into());
    }
    let quoted = |value: &str| value.replace('\\', "\\\\").replace('"', "\\\"");
    let search = mb_json(
        services,
        None,
        &[
            (
                "query",
                format!(
                    "release:\"{}\" AND artist:\"{}\"",
                    quoted(title),
                    quoted(lead)
                ),
            ),
            ("fmt", "json".into()),
            ("limit", "25".into()),
        ],
        cancelled,
    )
    .await?;
    let rows = search["releases"]
        .as_array()
        .ok_or("missing_promo_search_results")?;
    if search["offset"].as_u64() != Some(0) || search["count"].as_u64() != Some(rows.len() as u64) {
        return Err("incomplete_promo_search".into());
    }
    let mut promos = rows.iter().filter(|row| {
        row["status"] == "Promotion"
            && exact_credit(row, lead)
            && row["title"]
                .as_str()
                .is_some_and(|name| catalog_title(name) == catalog_title(title))
    });
    let id = promos
        .next()
        .and_then(|row| row["id"].as_str())
        .and_then(|id| id.parse::<Uuid>().ok())
        .ok_or("no_matching_promo_release")?;
    if promos.next().is_some() {
        return Err("ambiguous_promo_release".into());
    }
    let promo = mb_json(
        services,
        Some(id),
        &[
            ("fmt", "json".into()),
            ("inc", "recordings+artist-credits+labels".into()),
        ],
        cancelled,
    )
    .await?;
    let ms = seconds * 1000.0;
    if !promo_matches(&promo, id, lead, title, year, ms)
        || track.musicbrainz_track_id.as_ref().is_some_and(|id|
            promo["media"][0]["tracks"][0]["recording"]["id"] != *id)
    {
        return Err("unbound_promo_position".into());
    }
    let term = format!("{lead} {title}");
    let apple = discover(
        services,
        "search",
        &[
            ("term", &term),
            ("media", "music"),
            ("entity", "song"),
            ("country", "US"),
            ("limit", "40"),
        ],
    )
    .await?;
    let mut samples = apple.iter().filter(|row| {
        row.wrapper_type == "track"
            && row.kind == "song"
            && row.track_id != 0
            && exact_artist_identity(&row.artist_name, lead)
            && catalog_title(&row.track_name) == catalog_title(title)
            && row.release_date.get(..10) == Some(program.issued.as_str())
            && (row.track_time_millis - ms).abs() < 120.0
    });
    let preview = samples.next().ok_or("missing_licensed_preview")?;
    if samples.next().is_some() {
        return Err("ambiguous_licensed_preview".into());
    }
    let raw = raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled)
        .await
        .map_err(|_| "local_fingerprint_unavailable")?;
    if aligned_preview_match(&preview.preview_url, &raw, cancelled).await != Some(true) {
        return Err("licensed_preview_unconfirmed".into());
    }
    let mut evidence = ProgramEvidence::default();
    observe(
        local,
        &mut evidence.observations,
        Field::TrackNumber,
        json!(1),
        "Kuwo",
        &format!("https://www.kuwo.cn/album_detail/{album_id}"),
    );
    observe(
        local,
        &mut evidence.observations,
        Field::TrackNumber,
        json!(1),
        "MusicBrainz",
        &format!("https://musicbrainz.org/release/{id}"),
    );
    evidence.diagnostic = json!({"status":"verified_single_position","distributorAlbum":album_id,
        "distributorAsset":song.musicrid,"promoRelease":id.to_string(),"previewTrack":preview.track_id});
    Ok(evidence)
}

pub(in super::super) async fn gather_single_position(
    folder: &Path,
    local: &LocalTrack,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    tokio::time::timeout(
        Duration::from_secs(60),
        verify_distributor_single(folder, local, services, cancelled),
    )
    .await
    .map_err(|_| "distributor_single_deadline".to_string())?
}

fn instrumental_promo_position(
    release: &Value,
    program: &Program,
    asset: &Song,
    credits: &[String],
    recording: &str,
    ms: f64,
) -> Option<u32> {
    let [medium] = release["media"].as_array()?.as_slice() else {
        return None;
    };
    let tracks = medium["tracks"].as_array()?;
    let release_credits = release["artist-credit"].as_array()?;
    if release["status"] != "Promotion"
        || release["title"].as_str().map(catalog_title) != Some(catalog_title(&program.name))
        || release["date"].as_str().and_then(|date| date.get(..4)) != program.release_year()
        || release_credits.len() != credits.len()
        || !release_credits.iter().zip(credits).all(|(row, name)| {
            row["name"]
                .as_str()
                .is_some_and(|credit| exact_artist_identity(credit, name))
        })
        || medium["format"] != "CD"
        || medium["position"] != 1
        || medium["track-count"].as_u64() != Some(tracks.len() as u64)
        || tracks.len() != program.musiclist.len()
    {
        return None;
    }
    let normalized = normalized_release_identity;
    let base = normalized(&program.name);
    let mut anchored_companion = false;
    let mut position = None;
    for (index, (track, song)) in tracks.iter().zip(&program.musiclist).enumerate() {
        let number = u32::try_from(index + 1).ok()?;
        if positive_position(&track["position"]) != Some(number)
            || song.track.parse::<u32>().ok() != Some(number)
        {
            return None;
        }
        let raw_title = track["title"].as_str()?;
        let source_title = normalized(&song.songname);
        let promo_title = normalized(raw_title);
        let variant = source_title == promo_title && source_title != base
            || promo_title != base
                && source_title.split_whitespace().count() > promo_title.split_whitespace().count()
                && format!(" {source_title} ").contains(&format!(" {promo_title} "));
        if song.musicrid == asset.musicrid {
            if catalog_title(raw_title) != catalog_title(&asset.songname)
                || !exact_credit(track, credits.first()?)
                || !track["length"]
                    .as_f64()
                    .is_some_and(|duration| (duration - ms).abs() <= 120.0)
                || track["recording"]["id"].as_str() != Some(recording)
                || track["recording"]["video"].as_bool() != Some(false)
            {
                return None;
            }
            position = Some(number);
        } else if variant {
            anchored_companion = true;
        } else if source_title != promo_title
            && !(source_title == base && promo_title.starts_with(&format!("{base} ")))
            && !(promo_title == base && source_title.starts_with(&format!("{base} ")))
        {
            return None;
        }
    }
    anchored_companion.then_some(position).flatten()
}

async fn verify_distributor_instrumental(
    folder: &Path,
    local: &LocalTrack,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let Some((title, (seconds, source))) = local
        .track
        .title
        .as_deref()
        .zip(local.track.length.zip(local.track.source.as_ref()))
    else {
        return Ok(ProgramEvidence::default());
    };
    let credits = split_collaborative_artists(&Some(local.album_artist.clone()), &[]);
    let [lead, guest] = credits.as_slice() else {
        return Ok(ProgramEvidence::default());
    };
    let Some(recording) = local.track.musicbrainz_track_id.as_deref()
        .filter(|id| id.parse::<Uuid>().is_ok())
    else {
        return Ok(ProgramEvidence::default());
    };
    if local.track.disc_number != Some(1)
        || local.track.disc_total.is_some_and(|total| total != 1)
        || local.year.is_none()
        || !seconds.is_finite()
        || seconds <= 0.0
        || !source
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp3"))
        || !local
            .track
            .artist
            .as_deref()
            .is_some_and(|artist| exact_artist_identity(artist, lead))
        || cancelled.load(Ordering::Acquire)
        || !distributor_file(local)
    {
        return Ok(ProgramEvidence::default());
    }
    let note = local_description(folder).ok_or("missing_distributor_note")?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let term = format!("{lead} {guest} {}", local.album);
    let search = search_programs(&http, &term, "100").await?;
    let same_release = |name: &str, artist: &str| {
        catalog_title(&distributor_single_text(name)) == catalog_title(&local.album)
            && exact_artist_identity(&distributor_single_text(artist), lead)
    };
    let mut releases = search.iter().filter(|row| {
        row["name"]
            .as_str()
            .zip(row["artist"].as_str())
            .is_some_and(|(name, artist)| same_release(name, artist))
    });
    let selected = releases.next().ok_or("no_matching_distributor_program")?;
    let id = selected["albumid"]
        .as_str()
        .ok_or("missing_distributor_program_id")?;
    if releases.next().is_some() {
        return Err("ambiguous_distributor_program".into());
    }
    // The abbreviated search synopsis can end with escaped formatting.
    // Compare the original note with the complete program detail instead.
    let program = get_program(&http, id).await?;
    if !same_release(&program.name, &program.artist)
        || !has_description(&note, &program.info)
        || program.release_year() != local.year.as_deref()
        || local.track.tagged_track_total.is_some_and(|total| total as usize != program.musiclist.len())
    {
        return Err("unbound_distributor_program".into());
    }
    let bytes = source
        .path
        .metadata()
        .map_err(|_| "distributor_asset_unreadable")?
        .len();
    let mut assets = program.musiclist.iter().filter(|song| {
        catalog_title(&song.songname) == catalog_title(title)
            && exact_artist_identity(&song.artist, lead)
            && song.duration.parse::<u64>().ok() == Some(seconds.floor() as u64)
            && song.release_date == program.issued
            && format_size_matches(&song.format_info, "mp3", bytes)
    });
    let asset = assets
        .next()
        .ok_or("unbound_distributor_instrumental_asset")?;
    if assets.next().is_some() {
        return Err("ambiguous_distributor_asset".into());
    }
    let cover = cover_url(&program.hts_img).ok_or("untrusted_distributor_artwork")?;
    if selected["hts_img"]
        .as_str()
        .and_then(cover_url)
        .is_none_or(|sample| sample.path() != cover.path())
        || linked_single::same_artwork(folder, &fetch(&http, cover, &[]).await?).is_none()
    {
        return Err("distributor_artwork_unbound".into());
    }
    let quoted = |value: &str| value.replace('\\', "\\\\").replace('"', "\\\"");
    let query = format!(
        "release:\"{}\" AND artist:\"{}\" AND status:promotion",
        quoted(&local.album),
        quoted(lead)
    );
    let search = mb_json(
        services,
        None,
        &[
            ("fmt", "json".into()),
            ("limit", "25".into()),
            ("query", query),
        ],
        cancelled,
    )
    .await?;
    let rows = search["releases"]
        .as_array()
        .ok_or("missing_promo_search_results")?;
    if search["offset"].as_u64() != Some(0) || search["count"].as_u64() != Some(rows.len() as u64) {
        return Err("incomplete_promo_search".into());
    }
    let mut ids = BTreeSet::new();
    for row in rows.iter().filter(|row| {
        row["title"]
            .as_str()
            .is_some_and(|title| catalog_title(title) == catalog_title(&local.album))
            && row["status"] == "Promotion"
    }) {
        let id = row["id"]
            .as_str()
            .and_then(|id| id.parse::<Uuid>().ok())
            .ok_or("invalid_promo_id")?;
        if !ids.insert(id) || ids.len() > 3 {
            return Err("ambiguous_promo_search".into());
        }
    }
    let ms = seconds * 1000.0;
    let mut witness = None;
    for id in ids {
        let promo = mb_json(
            services,
            Some(id),
            &[
                ("fmt", "json".into()),
                ("inc", "recordings+artist-credits+labels".into()),
            ],
            cancelled,
        )
        .await?;
        if promo["id"] != id.to_string() {
            return Err("mismatched_promo_release".into());
        }
        if let Some(number) = instrumental_promo_position(&promo, &program, asset, &credits, recording, ms) {
            if witness.replace((id, number)).is_some() {
                return Err("ambiguous_matching_promos".into());
            }
        }
    }
    let (promo, number) = witness.ok_or("no_matching_promo_roster")?;
    let term = format!("{lead} {}", local.album);
    let rows = discover(
        services,
        "search",
        &[
            ("term", &term),
            ("media", "music"),
            ("entity", "song"),
            ("country", "US"),
            ("limit", "40"),
        ],
    )
    .await?;
    let mut samples = rows.iter().filter(|row| {
        row.wrapper_type == "track"
            && row.kind == "song"
            && row.track_id != 0
            && exact_artist_identity(&row.artist_name, lead)
            && catalog_title(&row.track_name) == catalog_title(title)
            && date_year(&row.release_date) == local.year.as_deref()
            && (row.track_time_millis - ms).abs() <= 120.0
    });
    let preview = samples.next().ok_or("missing_licensed_preview")?;
    if samples.next().is_some() {
        return Err("ambiguous_licensed_preview".into());
    }
    let raw = raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled)
        .await
        .map_err(|_| "local_fingerprint_unavailable")?;
    if aligned_preview_match(&preview.preview_url, &raw, cancelled).await != Some(true) {
        return Err("licensed_preview_unconfirmed".into());
    }
    let mut evidence = ProgramEvidence::default();
    for (authority, reference) in [
        ("Kuwo", format!("https://www.kuwo.cn/album_detail/{id}")),
        (
            "MusicBrainz",
            format!("https://musicbrainz.org/release/{promo}"),
        ),
    ] {
        observe(
            local,
            &mut evidence.observations,
            Field::TrackNumber,
            json!(number),
            authority,
            &reference,
        );
    }
    evidence
        .withheld_positions
        .insert((local.file_name.clone(), Field::TrackNumber));
    evidence.diagnostic = json!({"status":"verified_instrumental_position","distributorAlbum":id,
        "distributorAsset":asset.musicrid,"promoRelease":promo.to_string(),"previewTrack":preview.track_id});
    Ok(evidence)
}

fn merge_mixed_occurrences(mut legacy: ProgramEvidence, mixed: ProgramEvidence) -> ProgramEvidence {
    let mut holds = BTreeSet::new();
    for proof in [&legacy, &mixed] {
        let voted: BTreeSet<_> = proof.observations.iter()
            .map(|row| (row.file_name.clone(), row.field)).collect();
        holds.extend(proof.withheld_positions.difference(&voted).cloned());
    }
    legacy.observations.extend(mixed.observations);
    legacy.observations.retain(|row| !holds.contains(&(row.file_name.clone(), row.field)));
    legacy.withheld_positions.extend(mixed.withheld_positions);
    if !mixed.diagnostic.is_null() {
        let original = std::mem::replace(&mut legacy.diagnostic, mixed.diagnostic);
        if !original.is_null() {
            legacy.diagnostic["otherDistributorEvidence"] = original;
        }
    }
    legacy
}

pub(in super::super) async fn gather(
    folder: &Path,
    tracks: &[LocalTrack],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let prior = gather_legacy(folder, tracks, services, cancelled).await;
    let Some(first) = tracks.first() else {
        return prior;
    };
    let edition = edition_key(&first.album);
    if edition.ends_with(" deluxe edition")
        || services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || services.providers.musicbrainz_base() != "https://musicbrainz.org/ws/2"
        || cancelled.load(Ordering::Acquire)
        || !tracks.iter().any(|track| track.fields.iter().any(|field|
            matches!(field, Field::TrackNumber | Field::DiscNumber | Field::Year)))
    {
        return prior;
    }
    let mut prior = prior.unwrap_or_else(|reason| ProgramEvidence {
        diagnostic: json!({"status":"unavailable","reason":reason}),
        ..Default::default()
    });
    let archival = tokio::time::timeout(
        Duration::from_secs(60),
        archived_program::gather(folder, tracks, first, cancelled),
    ).await;
    match archival {
        Ok(Ok(evidence)) if !evidence.diagnostic.is_null() => {
            prior = merge_mixed_occurrences(prior, evidence);
        }
        Ok(Err(reason)) => prior.diagnostic["archivedProgram"] = json!({"status":"held","reason":reason}),
        Err(_) => prior.diagnostic["archivedProgram"] = json!({"status":"held","reason":"deadline"}),
        _ => {}
    }
    let mixed = match tokio::time::timeout(
        Duration::from_secs(100),
        album_assets::gather(folder, tracks, first, &edition, services, cancelled),
    ).await {
        Ok(Ok(bound)) if bound.diagnostic.is_null() => return Ok(prior),
        Ok(Ok(bound)) => bound,
        Ok(Err(reason)) => ProgramEvidence {
            diagnostic: json!({"status":"numbered_digital_assets_held","reason":reason}),
            ..Default::default()
        },
        Err(_) => ProgramEvidence {
            diagnostic: json!({"status":"numbered_digital_assets_held","reason":"deadline"}),
            ..Default::default()
        },
    };
    Ok(merge_mixed_occurrences(prior, mixed))
}

fn occurrence_diagnostic(mut diagnostic: Value, acquisition_failure: Option<&str>) -> Value {
    if let Some(reason) = acquisition_failure {
        diagnostic["sizedGuestAcquisition"] = json!(reason);
    }
    diagnostic
}

async fn gather_legacy(
    folder: &Path,
    tracks: &[LocalTrack],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut evidence = ProgramEvidence::default();
    let Some(first) = tracks.first() else {
        return Ok(evidence);
    };
    let edition = edition_key(&first.album);
    if services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || services.providers.musicbrainz_base() != "https://musicbrainz.org/ws/2"
        || cancelled.load(Ordering::Acquire)
    {
        return Ok(evidence);
    }
    if !edition.ends_with(" deluxe edition") {
        let mut edits = tracks.iter().filter(|local| {
            local
                .fields
                .iter()
                .any(|f| matches!(f, Field::AlbumArtist | Field::TrackNumber | Field::Year))
                && local
                    .track
                    .title
                    .as_deref()
                    .is_some_and(|name| named_mix_edit(name, &local.album))
                && distributor_file(local)
        });
        if let (Some(local), None) = (edits.next(), edits.next()) {
            if let Some(note) = local_description(folder).filter(|note| note.chars().count() >= 384)
            {
                let mut edit = gather_described_edit(folder, local, &note, services, cancelled)
                    .await
                    .unwrap_or_else(|reason| ProgramEvidence {
                        diagnostic: json!({"status":"described_edit_unavailable","reason":reason}),
                        ..Default::default()
                    });
                match gather_retail_layout(folder, tracks, first, &edition, services, cancelled)
                    .await
                {
                    Ok(layout) => {
                        edit.observations
                            .extend(layout.observations.into_iter().filter(|row| {
                                !edit
                                    .withheld_positions
                                    .contains(&(row.file_name.clone(), row.field))
                            }));
                        edit.withheld_positions.extend(layout.withheld_positions);
                        if !layout.diagnostic.is_null() {
                            edit.diagnostic["retailLayout"] = layout.diagnostic;
                        }
                    }
                    Err(reason) => {
                        edit.diagnostic["retailLayout"] =
                            json!({"status":"unavailable","reason":reason})
                    }
                }
                return Ok(edit);
            }
        }
        let mut instrumentals = tracks.iter().filter(|local| {
            local.fields.contains(&Field::TrackNumber)
                && exact_album_identity(&local.album, &first.album)
                && local.track.title.as_deref().is_some_and(|title| {
                    catalog_title(title.strip_suffix(')').and_then(|name| name.rsplit_once('('))
                        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case("instrumental"))
                        .map(|(base, _)| base).unwrap_or_default()) == catalog_title(&local.album)
                })
        });
        let mut proof = ProgramEvidence::default();
        if let (Some(local), None) = (instrumentals.next(), instrumentals.next()) {
            match tokio::time::timeout(Duration::from_secs(60),
                verify_distributor_instrumental(folder, local, services, cancelled)).await {
                Ok(Ok(verified)) => proof = verified,
                Ok(Err(reason)) => proof.diagnostic = json!({"status":"instrumental_position_held","reason":reason}),
                Err(_) => proof.diagnostic = json!({"status":"instrumental_position_held","reason":"deadline"}),
            }
        }
        if proof.diagnostic.is_null() {
            return gather_retail_layout(folder, tracks, first, &edition, services, cancelled).await;
        }
        match gather_retail_layout(folder, tracks, first, &edition, services, cancelled).await {
            Ok(layout) => {
                proof.observations.extend(layout.observations.into_iter().filter(|row|
                    !proof.withheld_positions.contains(&(row.file_name.clone(), row.field))));
                proof.withheld_positions.extend(layout.withheld_positions);
                if !layout.diagnostic.is_null() {
                    proof.diagnostic["retailLayout"] = layout.diagnostic;
                }
            }
            Err(reason) => proof.diagnostic["retailLayout"] = json!({"status":"unavailable","reason":reason}),
        }
        return Ok(proof);
    }
    let Some(local_description) = local_description(folder) else {
        return Ok(evidence);
    };
    let scoped: Vec<_> = tracks
        .iter()
        .filter(|local| {
            edition_key(&local.album) == edition
                && exact_artist_identity(&local.album_artist, &first.album_artist)
                && (local.fields.contains(&Field::Year)
                    || local.fields.contains(&Field::TrackNumber))
                && distributor_file(local)
        })
        .collect();
    // Album-title matches from other issues cannot set positions or years for
    // these tagged distributor files until their program can be scoped.
    for local in &scoped {
        for field in [Field::TrackNumber, Field::Year] {
            evidence
                .withheld_positions
                .insert((local.file_name.clone(), field));
        }
    }
    if scoped.is_empty() || local_description.chars().count() < 384 {
        return Ok(ProgramEvidence::default());
    }
    let program = match sourced_program(
        folder,
        &first.album,
        &first.album_artist,
        &edition,
        &local_description,
        false,
        cancelled,
        None,
    )
    .await
    {
        Ok((program,_)) => program,
        Err(reason) => {
            evidence.diagnostic =
                json!({"status":"distributor_program_unavailable","reason":reason});
            return Ok(evidence);
        }
    };
    // A complete local roster isn't required to identify a conflict. A
    // partially tagged subset of a valid program is not a mixed program.
    if scoped.iter().all(|local| {
        program
            .musiclist
            .iter()
            .any(|song| matches_distributor_song(local, song))
    }) {
        return Ok(ProgramEvidence::default());
    }
    let ordered_credits: BTreeMap<_, _> = scoped.iter().map(|local| {
        (local.file_name.as_str(), split_collaborative_artists(&local.track.artist, &local.track.artists))
    }).collect();
    let needs_sized_guest = scoped.iter().any(|local| {
        ordered_credits[local.file_name.as_str()].len() == 2 && local.track.musicbrainz_track_id.is_none()
            && local.fields.contains(&Field::TrackNumber)
    });
    let mut sibling_failure = None;
    let siblings = if needs_sized_guest {
        match same_cover_programs(folder, first, "100", true).await {
            Ok(programs) => programs,
            Err(reason) => {
                sibling_failure = Some(reason);
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    let mut sized_witnesses = Vec::new();
    let assets: Vec<_> = scoped.into_iter().filter_map(|local| {
        if let Some(asset) = candidate_asset(&program, local) {
            return Some((local, asset, None));
        }
        let credits = ordered_credits[local.file_name.as_str()].as_slice();
        let [lead, guest] = credits else { return None; };
        let recording = local.track.musicbrainz_track_id.as_deref().unwrap_or("");
        if !local.fields.iter().any(|field| matches!(field, Field::TrackNumber | Field::Year))
            || !exact_artist_identity(lead, &local.album_artist)
            || guest.trim().is_empty() || exact_artist_identity(lead, guest)
            || (!recording.is_empty() && Uuid::parse_str(recording).is_err())
        {
            return None;
        }
        let asset = distributor_asset(&program, local, false)?;
        if recording.is_empty() {
            let source = local.track.source.as_ref()?;
            let bytes = source.path.metadata().ok()?.len();
            let mut sized = false;
            for sibling in &siblings {
                for song in &sibling.musiclist {
                    if asset_title(&song.songname) != asset_title(&asset.0.songname)
                        || !asset_credit(&song.artist, local)
                        || song.duration != asset.0.duration
                    {
                        continue;
                    }
                    if song.track != asset.0.track {
                        return None;
                    }
                    if format_size_matches(&song.format_info, "flac", bytes) {
                        sized = true;
                        sized_witnesses.push(json!({"fileName":local.file_name,
                            "albumId":sibling.albumid,"assetId":song.musicrid,
                            "advertisedFormats":song.format_info,"localBytes":bytes}));
                    }
                }
            }
            if !sized {
                return None;
            }
        }
        Some((local, asset, Some((recording, credits))))
    }).collect();
    if assets.is_empty() {
        evidence.diagnostic = occurrence_diagnostic(
            json!({"status":"no_bound_distributor_asset","albumId":program.albumid}), sibling_failure.as_deref());
        return Ok(evidence);
    }
    let issue = IssueQuery {
        edition: &edition,
        artist: &first.album_artist,
        date: &program.issued,
    };
    let (group, releases, companion_ids) = match digital_issues(&first.album, &issue, services, cancelled).await {
        Ok(releases) => releases,
        Err(reason) => {
            evidence.diagnostic = occurrence_diagnostic(json!({"status":"digital_issues_unavailable","reason":reason,"albumId":program.albumid}), sibling_failure.as_deref());
            return Ok(evidence);
        }
    };
    let mut scope = if assets.iter().any(|(_, _, guest)| guest.is_some()) {
        SampleScope::DeluxeIssues
    } else {
        SampleScope::Exact
    };
    let mut samples = sound_samples(first, &edition, scope, services).await;
    if scope == SampleScope::DeluxeIssues && samples.is_err() {
        scope = SampleScope::Exact;
        samples = sound_samples(first, &edition, scope, services).await;
    }
    let (sample_ids, samples) = match samples {
        Ok(samples) => samples,
        Err(reason) => {
            evidence.diagnostic = occurrence_diagnostic(json!({"status":"recording_preview_unavailable","reason":reason,"albumId":program.albumid}), sibling_failure.as_deref());
            return Ok(evidence);
        }
    };
    let year = program
        .release_year()
        .expect("validated distributor program");
    let distributor_url = format!("https://www.kuwo.cn/album_detail/{}", program.albumid);
    let complete_samples = scope == SampleScope::DeluxeIssues && complete_sample_ids(&samples, &sample_ids);
    let mut witnesses = Vec::new();
    let mut companion_issues = None;
    for (local, (song, number, duration), guest) in assets {
        let title = catalog_title(local.track.title.as_deref().expect("validated asset title"));
        let asset = OccurrenceQuery {
            title: &title,
            duration_ms: duration,
            number,
            captured_disc: local.track.disc_number,
            guest,
        };
        let mut matches = Vec::new();
        let mut different_position = false;
        let mut invalid = false;
        for (id, value) in &releases {
            match digital_occurrence(value, &id.to_string(), &group, &issue, &asset) {
                Ok(Some(recording)) => matches.push((*id, recording)),
                Ok(None) => {}
                Err("conflicting_release_position") => different_position = true,
                Err(_) => {
                    invalid = true;
                    break;
                }
            }
        }
        if invalid || matches.iter().any(|(_, occurrence)| occurrence != &matches[0].1) {
            continue;
        }
        let direct = !different_position && !matches.is_empty();
        if !direct {
            if guest.is_some() || !(10..=40).contains(&number) || companion_ids.is_empty() {
                continue;
            }
            if companion_issues.is_none() {
                let mut rows = Vec::new();
                for id in &companion_ids {
                    match digital_issue_detail(services, *id, cancelled).await {
                        Ok(value) if value["id"] == id.to_string()
                            && group_compatible(&value, &group)
                            && issue.same_year_digital(&value) =>
                        {
                            rows.push((*id, value));
                        }
                        _ => break,
                    }
                }
                companion_issues = Some(rows);
            }
            let rows = companion_issues.as_ref().expect("loaded companion releases");
            if rows.len() != companion_ids.len() {
                continue;
            }
            matches.clear();
            for (id, release) in releases.iter().chain(rows) {
                match companion_occurrence(&issue, &asset, &program, &id.to_string(), &group, release) {
                    Ok(Some(occurrence)) => matches.push((*id, occurrence)),
                    Ok(None) => {}
                    Err(_) => {
                        invalid = true;
                        break;
                    }
                }
            }
            if invalid || matches.is_empty() || matches.iter().any(|(_, occurrence)| occurrence != &matches[0].1) {
                continue;
            }
        }
        let mut retail = None;
        let mut values = vec![(Field::TrackNumber, json!(number))];
        let eligible_samples = if guest.is_some() {
            if !complete_samples {
                continue;
            }
            let Some(sample) = positioned_guest_sample(local, &samples, &issue, &asset, matches[0].1.disc) else {
                continue;
            };
            retail = Some(sample);
            std::slice::from_ref(sample)
        } else {
            values.push((Field::Year, json!(year)));
            samples.as_slice()
        };
        let Some(preview) = matching_preview(local, eligible_samples, &edition, !direct, cancelled).await else {
            continue;
        };
        if let (Some(sample), Some((recording, credits))) = (retail, guest) {
            if !recording.is_empty() && local.fields.contains(&Field::Year) {
                evidence.year_anchors.push(research::YearAnchor {
                    file_name: local.file_name.clone(),
                    binding: local.binding.clone(),
                    artist: first.album_artist.clone(),
                    edition: edition.clone(),
                    title: title.clone(),
                    credits: credits.to_vec(),
                    group: group.clone(),
                    recording: recording.to_owned(),
                    year: year.to_string(),
                    track: number,
                    disc: matches[0].1.disc,
                    duration_ms: duration,
                    retail_source: format!("https://music.apple.com/us/album/{}?i={}",
                        sample.collection_id, sample.track_id),
                });
            }
        }
        for (field, value) in values {
            let (authority, source) = if let Some(sample) = retail {
                ("Apple Music", format!("https://music.apple.com/us/album/{}?i={}",
                    sample.collection_id, sample.track_id))
            } else {
                ("Kuwo", distributor_url.clone())
            };
            observe(
                local,
                &mut evidence.observations,
                field,
                value.clone(),
                authority,
                &source,
            );
            for (id, _) in &matches {
                observe(
                    local,
                    &mut evidence.observations,
                    field,
                    value.clone(),
                    "MusicBrainz",
                    &format!("https://musicbrainz.org/release/{id}"),
                );
            }
        }
        witnesses.push(
            json!({"fileName":local.file_name,"distributorAsset":song.musicrid,
            "previewTrackId":preview,"recording":matches[0].1.recording,"matchedIssues":matches.len(),
            "exactAssetSize":guest.is_none(),"companionMedium":!direct}),
        );
    }
    evidence.diagnostic = occurrence_diagnostic(json!({"status":"distributor_occurrences_reviewed","albumId":program.albumid,
            "witnesses":witnesses,"roundedSizeWitnesses":sized_witnesses}), sibling_failure.as_deref());
    Ok(evidence)
}

pub(in super::super) fn research_edition_key(value: &str) -> String {
    edition_key(value)
}

#[cfg(test)]
mod tests {
    #[test]
    fn mixed_download_note_recovers_strict_body_without_branding_or_replacement() {
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("description.txt");
        let text = "Another Artist — Collection简介\r\n\r\n完整的曲目和来源说明。";
        let (body, _, errors) = encoding_rs::GB18030.encode(text);
        assert!(!errors);
        let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        let mut bytes = utf16("好音质，用酷我！");
        bytes.extend_from_slice(b"\r\n\r\n");
        bytes.extend_from_slice(&body);
        bytes.extend_from_slice(b"\r\n\r\n");
        bytes.extend_from_slice(&utf16("专业打包下载，就在酷我音乐！"));
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(super::read_description_file(&path).as_deref(), Some(text),
            "a recognized mixed-encoding wrapper is file format, not part of a source synopsis");
        for malformed in [bytes[..bytes.len()-1].to_vec(), bytes[1..].to_vec()] {
            std::fs::write(&path, malformed).unwrap();
            assert!(super::read_description_file(&path).is_none(),
                "a partial wrapper must not fall back to replacement-decoded evidence");
        }
    }

    #[test]
    fn note_reader_preserves_valid_text_and_rejects_undecodable_bytes() {
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("description.txt");
        let text = "別の演奏者 — Café 简介";
        for bytes in [text.as_bytes().to_vec(), encoding_rs::GB18030.encode(text).0.into_owned()] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(super::read_description_file(&path).as_deref(), Some(text));
        }
        std::fs::write(&path, [0x81]).unwrap();
        assert!(super::read_description_file(&path).is_none(),
            "invalid source text cannot become evidence through replacement decoding");
    }

    #[test]
    fn note_reader_keeps_explicit_unicode_encodings_and_rejects_invalid_wrapped_body() {
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("description.txt");
        let text = "Café — 別の演奏者";
        let mut utf8 = vec![0xef,0xbb,0xbf]; utf8.extend_from_slice(text.as_bytes());
        let mut le = vec![0xff,0xfe]; le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let mut be = vec![0xfe,0xff]; be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        for bytes in [utf8,le,be] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(super::read_description_file(&path).as_deref(),Some(text));
        }
        let mut invalid = "好音质，用酷我！".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        invalid.extend_from_slice(b"\r\n\r\n\x81\r\n\r\n");
        invalid.extend("专业打包下载，就在酷我音乐！".encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&path, invalid).unwrap();
        assert!(super::read_description_file(&path).is_none(),
            "valid branding cannot make an invalid body usable as source evidence");
    }
    use super::*;

    #[test]
    fn quality_four_exhausted_retail_checks_leave_a_terminal_hold_with_current_source_receipts() {
        for checks in [json!([{"country":"us","status":"no_matching_occurrence"},{"country":"jp","status":"no_matching_occurrence"}]),
            json!([{"country":"us","status":"no_matching_occurrence"},{"country":"jp","status":"preview_unverified"}])] {
            let receipts=json!({"search":{"cacheKey":"search"},"program":{"cacheKey":"program"},"apple":[{"cacheKey":"us"},{"cacheKey":"jp"}]});
            let pending=json!({"status":"described_edit_validation_pending","sourceReceipts":{"apple":[]}});
            let terminal=json!({"status":"described_edit_retail_unconfirmed","albumId":"42","localDurationMs":236957,
                "retailChecks":checks,"sourceReceipts":receipts});
            assert_eq!(finish_described_edit_diagnostic(pending,terminal.clone()),terminal,
                "completed no-match/preview checks must not look like running work or lose their evidence");
            assert_eq!(finish_described_edit_diagnostic(Value::Null,terminal.clone()),terminal,"legacy null diagnostics retain terminal behavior");
        }
    }

    #[test]
    fn quality_four_terminal_finalization_preserves_specific_errors_and_records_cancellation() {
        let terminal=json!({"status":"described_edit_retail_unconfirmed","albumId":"42","localDurationMs":236957,
            "retailChecks":[{"country":"jp","status":"no_matching_occurrence"}],"sourceReceipts":{"apple":[{"cacheKey":"jp"}]}});
        let specific=json!({"status":"described_edit_retail_unavailable","country":"us","reason":"http_503","sourceReceipts":{"apple":[]}});
        let finalized=finish_described_edit_diagnostic(specific.clone(),terminal.clone());
        for field in ["status","country","reason"] {assert_eq!(finalized[field],specific[field],"specific lookup failure must survive: {field}");}
        assert_eq!(finalized["retailChecks"],terminal["retailChecks"]);assert_eq!(finalized["sourceReceipts"],terminal["sourceReceipts"]);
        let mut cancelled=terminal;cancelled["status"]=json!("described_edit_cancelled");cancelled["cancelled"]=json!(true);
        assert_eq!(finish_described_edit_diagnostic(json!({"status":"described_edit_validation_pending"}),cancelled.clone()),cancelled);
        let prior_error=finish_described_edit_diagnostic(specific.clone(),cancelled);
        assert_eq!(prior_error["status"],specific["status"]);assert_eq!(prior_error["reason"],specific["reason"]);assert_eq!(prior_error["cancelled"],true);
    }

    #[test]
    fn quality_four_artwork_receipt_preserves_exact_public_bytes_and_the_existing_comparison() {
        use base64::Engine;use crate::infra::hash::Sha256;
        let root=crate::commands::auto_tag::tests::temp_root();let folder=root.join("Album");std::fs::create_dir_all(&folder).unwrap();
        let cache=crate::state::sqlite::CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let image=image::RgbImage::from_pixel(64,64,image::Rgb([30,50,90]));image.save(folder.join("Album.jpg")).unwrap();
        for (color,expected) in [(image::Rgb([30,50,90]),true),(image::Rgb([200,0,0]),false)] {
            let mut bytes=std::io::Cursor::new(Vec::new());image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(64,64,color))
                .write_to(&mut bytes,image::ImageFormat::Png).unwrap();let bytes=bytes.into_inner();
            let (matched,pointer)=retain_artwork_bytes(&folder,&bytes,203,"https://img1.kuwo.cn/star/albumcover/test.jpg","https://img1.kuwo.cn/star/albumcover/test.jpg",&cache).unwrap();
            assert_eq!(matched,expected,"receipt cannot relax the existing image comparison");assert_eq!(pointer["matched"],expected);
            let key=format!("{:x}",Sha256::digest(&bytes));assert_eq!(pointer["sha256"],key);
            let retained=cache.release_detail("described-edit-artwork-v1",pointer["cacheKey"].as_str().unwrap()).unwrap();
            assert_eq!(retained["httpStatus"],203);assert_eq!(retained["bodyBytes"],bytes.len());
            assert_eq!(base64::engine::general_purpose::STANDARD.decode(retained["bodyBase64"].as_str().unwrap()).unwrap(),bytes);
            let (_,second)=retain_artwork_bytes(&folder,&bytes,200,"https://img2.kuwo.cn/star/albumcover/test.jpg","https://img2.kuwo.cn/star/albumcover/test.jpg",&cache).unwrap();
            assert_ne!(pointer["cacheKey"],second["cacheKey"]);assert_eq!(pointer["sha256"],second["sha256"]);
            assert_eq!(cache.release_detail("described-edit-artwork-v1",pointer["cacheKey"].as_str().unwrap()).unwrap(),retained);
        }
    }

    #[tokio::test]
    async fn quality_four_described_source_retains_actual_query_and_detail_bytes_or_holds_when_cache_is_unavailable() {
        use crate::infra::hash::Sha256;
        let root=crate::commands::auto_tag::tests::temp_root();let cache=crate::state::sqlite::CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(|_|("203 Non-Authoritative Information".into(),"{'pn':'0','total':'0','albumlist':[]}".into()));
        let url=reqwest::Url::parse(&base).unwrap();let response=search_programs_at(&reqwest::Client::new(),&url,"Glass Harbour","100").await.unwrap();
        let body=response.body.clone();let (rows,pointer)=retain_described_catalog(response,&cache,&base).unwrap();assert!(rows.is_empty());
        drop(stop);server.join().unwrap();assert_eq!(pointer["httpStatus"],203);
        let key=format!("{:x}",Sha256::digest(body.as_bytes()));assert_eq!(pointer["sha256"],key);
        let retained=cache.release_detail("described-edit-program-v1",pointer["cacheKey"].as_str().unwrap()).unwrap();assert_eq!(retained["body"],body);assert_eq!(retained["httpStatus"],203);
        let second_url=format!("{base}/another-query");
        let (_,second)=retain_described_catalog(CatalogResponse{data:Ok(Vec::<Value>::new()),body:body.clone(),status:200,response_url:second_url.clone()},&cache,&second_url).unwrap();
        assert_ne!(pointer["cacheKey"],second["cacheKey"]);assert_eq!(pointer["sha256"],second["sha256"]);
        assert_eq!(cache.release_detail("described-edit-program-v1",pointer["cacheKey"].as_str().unwrap()).unwrap(),retained);
        let unavailable=crate::state::sqlite::CacheState::new_in(root.join("uninitialized"));
        let response=CatalogResponse{data:Ok(Vec::<Value>::new()),body:body.clone(),status:200,response_url:base.clone()};
        assert!(retain_described_catalog(response,&unavailable,&base).is_err(),"uncached evidence cannot pretend to have a retained receipt");
    }

    #[tokio::test]
    async fn quality_four_actual_100_of_101_search_recovers_complete_frozen_public_inventory() {
        let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(|request| {
            ("200 OK".into(),if request.contains("pn=1") {
                include_str!("../../../test/fixtures/tauri/quality-four/kuwo-naughty-pn1.raw")
            }else{include_str!("../../../test/fixtures/tauri/quality-four/kuwo-naughty-pn0.raw")}.to_owned())
        });
        let response=search_programs_at(&reqwest::Client::new(),&reqwest::Url::parse(&base).unwrap(),"Beyoncé Naughty Girl","100").await.unwrap();
        drop(stop);assert_eq!(server.join().unwrap().len(),2);
        assert_eq!(response.data.as_ref().unwrap().len(),101);
        let receipt:Value=serde_json::from_str(&response.body).unwrap();
        assert_eq!(receipt["kind"],"paginated_distributor_search");assert_eq!(receipt["complete"],true);
        for (page,row) in receipt["pages"].as_array().unwrap().iter().enumerate() {
            use crate::infra::hash::Sha256;
            assert_eq!(row["httpStatus"],200);assert_eq!(row["requestedUrl"],row["responseUrl"]);
            assert!(row["requestedUrl"].as_str().unwrap().contains(&format!("pn={page}")));
            assert_eq!(row["responseSha256"],format!("{:x}",Sha256::digest(row["responseBody"].as_str().unwrap().as_bytes())));
        }
    }

    #[tokio::test]
    async fn quality_four_search_never_promotes_incomplete_or_repeated_pages_to_complete_evidence() {
        for case in ["total_changed","wrong_page","repeated","short_page","empty_page","cap","bad_total","failed"] {
            let name=case.to_owned();
            let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |request| {
                let later=request.contains("pn=1");
                if later && name=="failed" { return ("404 Not Found".into(),"unavailable".into()); }
                let mut body=json!({"pn":if later{"1"}else{"0"},"rn":"2","total":"3",
                    "albumlist":if later{json!([{"albumid":"43"}])}else{json!([{"albumid":"41"},{"albumid":"42"}])}});
                match name.as_str() {
                    "total_changed" if later=>body["total"]=json!("4"),
                    "wrong_page" if later=>body["pn"]=json!("0"),
                    "repeated" if later=>body["albumlist"][0]["albumid"]=json!("41"),
                    "short_page" if !later=>{body["albumlist"].as_array_mut().unwrap().pop();},
                    "empty_page" if later=>body["albumlist"]=json!([]),
                    "cap"=>body["total"]=json!("501"),
                    "bad_total"=>body["total"]=json!("many"),_=>{}
                }
                ("200 OK".into(),body.to_string())
            });
            let result=search_programs_at(&reqwest::Client::new(),&reqwest::Url::parse(&base).unwrap(),"Glass Harbour","2").await.unwrap();
            drop(stop);assert!(server.join().unwrap().len()<=2);
            assert!(result.data.is_err(),"incomplete acquisition must remain held: {case}");
        }
    }

    #[tokio::test]
    async fn quality_four_cancelled_search_makes_no_catalog_request() {
        let url=reqwest::Url::parse("http://127.0.0.1:1").unwrap();
        let response=search_programs_cancellable_at(&reqwest::Client::new(),&url,"Song","100",Some(&AtomicBool::new(true))).await;
        assert!(matches!(response,Err(reason) if reason=="cancelled"));
    }

    #[tokio::test]
    async fn quality_four_paginated_distributor_search_retains_later_competitors() {
        let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(|request| {
            let page=if request.contains("pn=1") {1}else{0};
            let competitor=json!({"name":"Glass Harbour","artist":"Arlen Lake","info":"unique retained programme description ".repeat(20)});
            let mut first=competitor.clone();first["albumid"]=json!("41");let mut last=competitor;last["albumid"]=json!("43");
            let rows=if page==0 {json!([first,{"albumid":"42"}])}else{json!([last])};
            ("200 OK".into(),json!({"pn":page.to_string(),"total":"3","albumlist":rows}).to_string())
        });
        let result=search_programs_at(&reqwest::Client::new(),&reqwest::Url::parse(&base).unwrap(),"Arlen Lake Glass Harbour","2").await.unwrap();
        drop(stop);server.join().unwrap();
        let rows=result.data.expect("all bounded pages must be acquired rather than silently dropping a later plausible program");
        assert_eq!(rows.iter().map(|r|r["albumid"].as_str().unwrap()).collect::<Vec<_>>(),vec!["41","42","43"]);
        assert!(described_program_id(&rows,"glass harbour","Arlen Lake",&description(&"unique retained programme description ".repeat(20))).is_err(),
            "a matching program on a later page must keep source edition ambiguous");
        assert_eq!(described_program_id(&rows[..2],"glass harbour","Arlen Lake",&description(&"unique retained programme description ".repeat(20))).unwrap(),"41");
    }

    #[test]
    fn date_claims_do_not_collapse_cjk_versions_or_disc_and_edition_suffixes() {
        let root=crate::commands::auto_tag::tests::temp_root();
        let folder=root.join("Collection");std::fs::create_dir_all(&folder).unwrap();
        let path=folder.join("Collection简介.txt");
        for (note, album, artist) in [
            ("2021年04月07日歌手发行专辑《夜曲》。", "夜曲 (Live Remix)", "歌手"),
            ("2021年04月07日Solo发行专辑《Sessions》。", "Sessions CD 2", "Solo"),
            ("2021年04月07日Solo发行专辑《Sessions (Deluxe Edition)》。", "Sessions", "Solo"),
            ("2021年04月07日歌手发行专辑《夜曲》。", "夜曲", "歌手现场"),
        ] {
            let (bytes,_,_)=encoding_rs::GB18030.encode(note);std::fs::write(&path,bytes).unwrap();
            assert!(local_note_context(&folder,album,artist).is_none(),
                "a full caption cannot borrow a date across versions, discs, editions or performer names: {album}/{artist}");
        }
    }

    #[test]
    fn local_note_dates_require_one_valid_exact_artist_and_version_claim() {
        let root = crate::commands::auto_tag::tests::temp_root();
        let folder = root.join("Sessions (Night Remix)");std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("Sessions (Night Remix)简介.txt");
        let note = "2021年04月07日Solo发行专辑《Sessions&nbsp;(Night&nbsp;Remix)》。 private operator note";
        let (bytes, _, _) = encoding_rs::GB18030.encode(note);std::fs::write(&path, bytes).unwrap();
        let result = local_note_context(&folder,"Sessions (Night Remix)","Solo").unwrap();
        assert_eq!(result["date"],json!("2021-04-07"));
        assert_eq!(result["scope"],json!("unverified_local_note_date_claim"));
        assert!(!result.to_string().contains("private operator"));
        assert!(local_note_context(&folder,"Sessions (Day Remix)","Solo").is_none());
        assert!(local_note_context(&folder,"Sessions (Night Remix)","Other").is_none());
        for invalid in [note.replace("04月07", "02月30"), note.replace("2021", "2999"),format!("{note}\n{note}")] {
            let (bytes, _, _) = encoding_rs::GB18030.encode(&invalid);std::fs::write(&path, bytes).unwrap();
            assert!(local_note_context(&folder,"Sessions (Night Remix)","Solo").is_none());
        }
        for prefix in ["1", "并非"] {
            let prefixed=format!("{prefix}{note}");
            let (bytes,_,_)=encoding_rs::GB18030.encode(&prefixed);std::fs::write(&path,bytes).unwrap();
            assert!(local_note_context(&folder,"Sessions (Night Remix)","Solo").is_none());
        }
        std::fs::write(&path,vec![b'x';65*1024]).unwrap();
        assert!(local_note_context(&folder,"Sessions (Night Remix)","Solo").is_none());
        #[cfg(unix)] {
            std::fs::remove_file(&path).unwrap();
            let target=root.join("private-note.txt");std::fs::write(&target,note).unwrap();
            std::os::unix::fs::symlink(&target,&path).unwrap();
            assert!(local_note_context(&folder,"Sessions (Night Remix)","Solo").is_none());
        }
    }
    use crate::commands::auto_tag::RecordingSource;

    #[test]
    fn sibling_lookup_failure_remains_visible_after_other_acquisition_completes() {
        for status in ["no_bound_distributor_asset", "digital_issues_unavailable",
            "recording_preview_unavailable", "distributor_occurrences_reviewed"] {
            let result = occurrence_diagnostic(json!({"status":status,"witnesses":["existing"]}),
                Some("provider unavailable"));
            assert_eq!(result["status"], status);
            assert_eq!(result["witnesses"], json!(["existing"]));
            assert_eq!(result["sizedGuestAcquisition"], "provider unavailable");
        }
        let ordinary = json!({"status":"distributor_occurrences_reviewed"});
        assert_eq!(occurrence_diagnostic(ordinary.clone(), None), ordinary);
    }

    #[test]
    fn edition_context_cannot_erase_a_recording_version_or_qualify_an_album() {
        let local = "Song(A Cappella)";
        assert!(same_single_version(local, "Song (a cappella)"));
        assert!(!same_single_version(local, "Song (Clean A Cappella)"));
        assert!(!same_single_version(local, "Song (Festival Performance A Cappella)"));
        assert!(!same_single_version(local, "Song (Instrumental)"));
        assert_ne!(catalog_title("Song (Remastered)"), catalog_title("Song"));
    }

    #[test]
    fn an_album_relationship_requires_an_approved_apple_album_url() {
        assert_eq!(linked_apple_album("https://music.apple.com/us/album/1234"), Some(1234));
        assert_eq!(linked_apple_album("https://music.apple.com/au/album/a-single/1234"), Some(1234));
        for invalid in [
            "https://music.apple.com/us/song/1234",
            "https://music.apple.com/us/album/1234?i=456",
            "https://music.apple.com.example.org/us/album/1234",
        ] {
            assert_eq!(linked_apple_album(invalid), None);
        }
    }

    #[test]
    fn a_scoped_asset_conflict_vetoes_only_its_fields_and_keeps_legacy_votes() {
        let vote = |file: &str, field: Field, value| Observation {
            file_name: file.into(),
            input_sha256: String::new(),
            field,
            value: json!(value),
            authority: "Apple".into(),
            source: "https://example.com/album".into(),
            scope: field.scope(),
        };
        let mut legacy = ProgramEvidence::default();
        legacy.observations.push(vote("hold.mp3", Field::TrackNumber, 1));
        legacy.observations.push(vote("hold.mp3", Field::Genre, 2));
        legacy.observations.push(vote("other.mp3", Field::TrackNumber, 3));
        legacy.withheld_positions.insert(("old-hold.mp3".into(), Field::TrackNumber));
        let mut mixed = ProgramEvidence::default();
        mixed.withheld_positions.insert(("hold.mp3".into(), Field::TrackNumber));
        mixed.observations.push(vote("old-hold.mp3", Field::TrackNumber, 4));
        mixed.observations.push(vote("bound.mp3", Field::TrackNumber, 5));
        let result = merge_mixed_occurrences(legacy, mixed);
        assert_eq!(result.observations.iter().map(|observation| observation.value.as_i64()).collect::<Vec<_>>(),
            [Some(2), Some(3), Some(5)]);
        assert!(result.withheld_positions.contains(&("hold.mp3".into(), Field::TrackNumber)));
    }

    #[test]
    fn unavailable_search_art_can_use_only_the_same_catalog_cover_on_another_approved_host() {
        let search = cover_url("https://img1.kuwo.cn/star/albumcover/art.jpg").unwrap();
        let same_asset = "https://img2.kuwo.cn/star/albumcover/art.jpg";
        assert_eq!(
            alternate_catalog_cover(&search, same_asset).unwrap().as_str(),
            same_asset
        );
        for unrelated in [
            search.as_str(),
            "https://img2.kuwo.cn/star/albumcover/other.jpg",
            "https://img2.kuwo.cn/star/albumcover/art.jpg?other=1",
            "https://images.example.org/star/albumcover/art.jpg",
        ] {
            assert!(alternate_catalog_cover(&search, unrelated).is_none());
        }
    }

    #[test]
    fn conflicting_remix_order_needs_a_local_note_for_the_dated_issue() {
        let program = parse_program(json!({
            "albumid":"42","name":"Song (Remixes)","artist":"Lead","pub":"2011-09-05",
            "hts_img":"","info":"&lt;Song&nbsp;(Remixes)&gt;是Lead于2011年9月5日发行的专辑。",
            "songnum":"1","musiclist":[
                {"albumId":42,"musicrid":"7","songname":"Song (First Remix)","artist":"Lead","duration":"200","track":"1"}
            ]
        }), "42").unwrap();
        assert!(matches_remix_release_note(
            "header\n&lt;Song&nbsp;(Remixes)&gt;是Lead于2011年9月5日发行的专辑。",
            &program,
        ));
        assert!(!matches_remix_release_note("", &program));
        assert!(!matches_remix_release_note(
            "&lt;Song&nbsp;(Remixes)&gt;是Lead于2011年9月2日发行的专辑。",
            &program,
        ));
    }

    #[test]
    fn a_digital_remix_position_requires_every_asset_and_the_same_retail_order() {
        let root = crate::commands::auto_tag::tests::temp_root();
        let make_track = |name: &str| {
            let path = root.join(format!("{name}.mp3"));
            std::fs::File::create(&path)
                .unwrap()
                .set_len(524_288)
                .unwrap();
            LocalTrack {
                file_name: format!("{name}.mp3"),
                fields: vec![Field::TrackNumber],
                binding: String::new(),
                album: "Song".into(),
                album_artist: "Lead".into(),
                year: Some("2011".into()),
                track: TrackCandidate {
                    title: Some(format!("Song ({name} Remix)")),
                    length: Some(200.074),
                    source: Some(RecordingSource {
                        path,
                        fingerprint: String::new(),
                        physical_identity: None,
                    }),
                    ..Default::default()
                },
                musicbrainz_release_id: None,
                discogs_release_id: None,
            }
        };
        let tracks = [make_track("Second"), make_track("First")];
        let apple = |number| AppleTrack {
            track_number: Some(number),
            track_time_millis: 200_025.0,
            ..Default::default()
        };
        let [first, second] = [apple(1), apple(2)];
        let mut raw = json!({
            "albumid":"42","name":"Song","artist":"Lead","pub":"2011-09-05",
            "hts_img":"","songnum":"2","musiclist":[
                {"albumId":42,"musicrid":"7","songname":"Song (First Remix)","artist":"Lead",
                 "duration":"200","track":"1","MINFO":"format:mp3,size:0.50Mb"},
                {"albumId":42,"musicrid":"8","songname":"Song (Second Remix)","artist":"Lead",
                 "duration":"200","track":"2","MINFO":"format:mp3,size:0.50Mb"}
            ]
        });
        let matches = |raw: &Value, retail: &[&AppleTrack]| {
            complete_remix_asset_layout(&parse_program(raw.clone(), "42").unwrap(), &tracks, retail)
        };
        assert!(matches(&raw, &[&second, &first]));
        assert!(!matches(&raw, &[&first, &second]));
        assert!(!matches(&raw, &[&second, &second]));
        let different_master = AppleTrack {
            track_time_millis: 200_018.0,
            ..apple(1)
        };
        assert!(!matches(&raw, &[&second, &different_master]));
        assert!(!matches(&raw, &[&first]));
        raw["musiclist"][1]["MINFO"] = "format:mp3,size:0.60Mb".into();
        assert!(!matches(&raw, &[&second, &first]));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_instrumental_position_requires_its_edition_and_a_companion_variant() {
        let program = parse_program(json!({
            "albumid":"42","name":"Song","artist":"Lead","pub":"2007-05-15",
            "hts_img":"","songnum":"3","musiclist":[
                {"albumId":42,"musicrid":"7","songname":"Song","artist":"Lead","duration":"201","track":"1"},
                {"albumId":42,"musicrid":"8","songname":"Song (Other Name) (Spanish Version)","artist":"Lead","duration":"199","track":"2"},
                {"albumId":42,"musicrid":"9","songname":"Song (Instrumental)","artist":"Lead","duration":"199","track":"3"}
            ]
        }), "42").unwrap();
        let recording = "22222222-2222-4222-8222-222222222222";
        let mut release = json!({
            "title":"Song","status":"Promotion","date":"2007",
            "artist-credit":[{"name":"Lead"},{"name":"Guest"}],
            "media":[{"position":1,"format":"CD","track-count":3,"tracks":[
                {"position":1,"title":"Song (Radio Mix)"},
                {"position":2,"title":"Other Name (Spanish)"},
                {"position":3,"title":"Song (instrumental)","length":199186,
                    "artist-credit":[{"name":"Lead"}],"recording":{"id":recording,"video":false}}
            ]}]
        });
        let credits = ["Lead".into(), "Guest".into()];
        let position = |release: &Value| instrumental_promo_position(
            release, &program, &program.musiclist[2], &credits, recording, 199_187.0,
        );
        assert_eq!(position(&release), Some(3));
        release["media"][0]["tracks"][2]["recording"]["id"] = "33333333-3333-4333-8333-333333333333".into();
        assert_eq!(position(&release), None);
        release["media"][0]["tracks"][2]["recording"]["id"] = recording.into();
        release["media"][0]["tracks"][2]["recording"]["video"] = true.into();
        assert_eq!(position(&release), None);
        release["media"][0]["tracks"][2]["recording"]["video"] = false.into();
        release["media"][0]["tracks"][1]["title"] = "Song (Remix)".into();
        assert_eq!(position(&release), None);
        release["media"][0]["tracks"].as_array_mut().unwrap().swap(1,2);
        release["media"][0]["tracks"][1]["position"] = 2.into();
        release["media"][0]["tracks"][2]["position"] = 3.into();
        assert_eq!(position(&release), None);
    }

    #[test]
    fn collaborative_single_requires_ordered_credits_and_a_complete_positioned_promo() {
        let credits = ["Lead".into(), "Guest A".into(), "Guest B".into()];
        assert!(single_credits("Lead&Guest&nbsp;A&Guest B", &credits));
        assert!(!single_credits("Lead&Guest B&Guest A", &credits));
        assert!(!single_credits("Lead&Guest B", &credits));
        let id = Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap();
        let mut promo = json!({
            "id":id.to_string(),"title":"Song","status":"Promotion","date":"2013",
            "artist-credit":[{"name":"Lead"}],"media":[{"position":1,"format":"CD","track-count":1,
                "tracks":[{"position":1,"title":"Song","length":205000,
                    "artist-credit":[{"name":"Lead"}],
                    "recording":{"id":"22222222-2222-4222-8222-222222222222","video":false}}]}]
        });
        assert!(promo_matches(&promo,id,"Lead","Song","2013",205360.0));
        promo["media"][0]["tracks"][0]["artist-credit"][0]["name"] = "Guest A".into();
        assert!(!promo_matches(&promo,id,"Lead","Song","2013",205360.0));
        promo["media"][0]["tracks"][0]["artist-credit"][0]["name"] = "Lead".into();
        promo["media"][0]["tracks"][0]["recording"]["video"] = true.into();
        assert!(!promo_matches(&promo,id,"Lead","Song","2013",205360.0));
        promo["media"][0]["tracks"][0]["recording"]["video"] = false.into();
        promo["media"][0]["tracks"][0]["position"] = 2.into();
        assert!(!promo_matches(&promo,id,"Lead","Song","2013",205360.0));
        promo["media"][0]["tracks"][0]["position"] = 1.into();
        promo["media"][0]["track-count"] = 2.into();
        assert!(!promo_matches(&promo,id,"Lead","Song","2013",205360.0));
    }

    #[test]
    fn a_captured_duet_can_bind_its_digital_position() {
        let issue = IssueQuery {
            edition: "bday deluxe edition",
            artist: "Lead",
            date: "2007-04-03",
        };
        let mut release = json!({
            "id":"edition","title":"BDay Deluxe Edition","date":"2007-04-03","status":"Official",
            "artist-credit":[{"name":"Lead"}],"media":[{"format":"Digital Media","position":1,
                "track-count":1,"tracks":[{"position":5,"title":"Welcome to Hollywood","length":198240,
                    "artist-credit":[{"name":"Lead"},{"name":"Jay‐Z"}],
                    "recording":{"id":"88eddd95-ce70-4f2a-bcb6-016c145e0ce9"}}]}]
        });
        let credits = ["Lead".into(), "Jay‐Z".into()];
        let mut asset = OccurrenceQuery {
            title:"welcome to hollywood", duration_ms:198240, number:5, captured_disc:None,
            guest: Some(("88eddd95-ce70-4f2a-bcb6-016c145e0ce9", &credits)),
        };
        let found = digital_occurrence(&release, "edition", "group", &issue, &asset).unwrap();
        assert!(found.is_some(), "the exact collaborative recording and release occurrence should be available");
        asset.guest = None;
        assert!(digital_occurrence(&release, "edition", "group", &issue, &asset).unwrap().is_none());
        asset.guest = Some(("00000000-ce70-4f2a-bcb6-016c145e0ce9", &credits));
        assert!(digital_occurrence(&release, "edition", "group", &issue, &asset).unwrap().is_none());
        asset.guest = Some(("88eddd95-ce70-4f2a-bcb6-016c145e0ce9", &credits));
        release["media"][0]["tracks"][0]["position"] = 18.into();
        release["media"][0]["tracks"][0]["length"] = 201_276.into();
        assert_eq!(digital_occurrence(&release, "edition", "group", &issue, &asset),
            Err("conflicting_release_position"));
        release["media"][0]["tracks"][0].as_object_mut().unwrap().remove("title");
        assert_eq!(digital_occurrence(&release, "edition", "group", &issue, &asset),
            Err("release_track_title_missing"));
        release["media"][0]["track-count"] = 2.into();
        assert_eq!(digital_occurrence(&release, "edition", "group", &issue, &asset),
            Err("incomplete_release_tracklist"));
    }

    #[test]
    fn positioned_sample_requires_the_guests_complete_dated_program_and_keeps_conflicts() {
        let credits = ["Lead".into(), "Jay‐Z".into()];
        let issue = IssueQuery {edition:"deluxe",artist:"Lead",date:"2007-04-03"};
        let asset = OccurrenceQuery {
            title:"song", duration_ms:198240, number:5, captured_disc:None,
            guest: Some(("88eddd95-ce70-4f2a-bcb6-016c145e0ce9", &credits)),
        };
        let local = LocalTrack {
            file_name:"sample.flac".into(), fields:vec![Field::TrackNumber], binding:"fixture".into(),
            album:"Deluxe".into(), album_artist:"Lead".into(), year:None,
            track:TrackCandidate {title:Some("Song".into()), artist:Some("Lead".into()),
                artists:credits.to_vec(), length:Some(198.24), ..Default::default()},
            musicbrainz_release_id:None, discogs_release_id:None,
        };
        let mut rows = vec![
            AppleTrack {wrapper_type:"collection".into(), collection_id:5, collection_name:"Deluxe".into(),
                artist_name:"Lead".into(), release_date:"2006-09-04".into(), track_count:1, ..Default::default()},
            AppleTrack {wrapper_type:"track".into(), kind:"song".into(), collection_id:5, collection_name:"Deluxe".into(),
                artist_name:"Lead".into(), track_id:7, track_name:"Song (feat. JAŸ-Z)".into(),
                track_time_millis:198280.0, track_number:Some(5), disc_number:Some(1),
                release_date:"2007-04-03".into(), ..Default::default()},
        ];
        let sample = |rows:&[AppleTrack]| positioned_guest_sample(&local, rows, &issue, &asset, 1).is_some();
        assert!(sample(&rows));
        assert!(complete_sample_ids(&rows, &BTreeSet::from([5])));
        assert!(!complete_sample_ids(&rows, &BTreeSet::from([5, 8])));
        rows[0].track_count = 2;
        assert!(!sample(&rows));
        rows[0].track_count = 1;
        rows[1].release_date = "2006-09-04".into();
        assert!(!sample(&rows));
        rows[1].release_date = "2007-04-03".into();
        rows[1].track_name = "Song (feat. Other)".into();
        assert!(!sample(&rows));
        rows[1].track_name = "Song (feat. JAŸ-Z)".into();
        rows.push(AppleTrack {wrapper_type:"track".into(), kind:"song".into(), collection_id:8,
            collection_name:"Deluxe".into(), artist_name:"Lead".into(), track_id:18,
            track_name:"Song (feat. JAŸ-Z)".into(),track_number:Some(18), disc_number:Some(1),
            track_time_millis:198310.0,..Default::default()});
        assert!(!sample(&rows));
        rows[2].track_time_millis = 201276.0;
        assert!(sample(&rows));
        assert!(same_deluxe_family("bday 20th anniversary deluxe edition", "bday deluxe edition"));
        assert!(!same_deluxe_family("bday live performance", "bday deluxe edition"));
    }

    #[test]
    fn described_remix_requires_the_named_edit_and_matching_issue_position() {
        let mut track = AppleTrack {
            wrapper_type: "track".into(),
            kind: "song".into(),
            collection_name: "Song - Single".into(),
            collection_id: 11,
            track_id: 22,
            track_number: Some(2),
            track_time_millis: 236_904.0,
            track_name: "Song (Named Person Club Mix Edit)".into(),
            artist_name: "Artist".into(),
            release_date: "2004-04-26".into(),
            ..Default::default()
        };
        let name = "Song(Named Person Club Mix Edit)";
        assert!(named_mix_edit(name, "Song"));
        assert!(!named_mix_edit("Song (Club Mix Edit)", "Song"));
        assert!(retail_edit_match(
            &track, name, "Song", "Artist", 2, 236_957, "2004"
        ));
        assert!(!retail_edit_match(
            &track, name, "Song", "Artist", 2, 236_985, "2004"
        ));
        track.track_number = Some(3);
        assert!(!retail_edit_match(
            &track, name, "Song", "Artist", 2, 236_920, "2004"
        ));
        track.track_number = Some(2);
        track.track_name = "Song (Named Person Club Mix)".into();
        assert!(!retail_edit_match(
            &track, name, "Song", "Artist", 2, 236_920, "2004"
        ));
        track.track_name = "Song (Named Person Club Mix Edit)".into();
        track.release_date = "2005-04-26".into();
        assert!(!retail_edit_match(
            &track, name, "Song", "Artist", 2, 236_920, "2004"
        ));
    }

    #[test]
    fn retail_program_requires_the_exact_dated_roster_and_keeps_medium_positions() {
        let songs = [("Plain", "1"), ("Another", "2")];
        let mut program = Program {
            albumid: "1".into(),
            name: "Record".into(),
            artist: "Artist".into(),
            issued: "2008-11-12".into(),
            hts_img: String::new(),
            info: String::new(),
            genre_tags: Value::Null,
            songnum: "2".into(),
            musiclist: songs
                .iter()
                .map(|(name, position)| Song {
                    album_id: 1,
                    musicrid: position.to_string(),
                    songname: name.to_string(),
                    artist: "Artist".into(),
                    duration: "249".into(),
                    track: position.to_string(),
                    format_info: String::new(),
                    release_date: String::new(),
                })
                .collect(),
        };
        let mut rows = vec![
            AppleTrack {
                wrapper_type: "collection".into(),
                collection_id: 8,
                collection_name: "Record".into(),
                artist_name: "Artist".into(),
                release_date: "2008-11-12T08:00:00Z".into(),
                track_count: 2,
                ..Default::default()
            },
            AppleTrack {
                wrapper_type: "track".into(),
                kind: "song".into(),
                collection_id: 8,
                collection_name: "Record".into(),
                track_id: 11,
                track_name: "Another".into(),
                artist_name: "Artist".into(),
                disc_number: Some(2),
                track_number: Some(1),
                track_count: 1,
                ..Default::default()
            },
            AppleTrack {
                wrapper_type: "track".into(),
                kind: "song".into(),
                collection_id: 8,
                collection_name: "Record".into(),
                track_id: 12,
                track_name: "Plain".into(),
                artist_name: "Artist".into(),
                disc_number: Some(1),
                track_number: Some(1),
                track_count: 1,
                ..Default::default()
            },
        ];
        let matches = same_dated_retail_program(&program, &rows).expect("complete retail roster");
        assert_eq!(matches[0].disc_number, Some(1));
        assert_eq!(matches[1].disc_number, Some(2));
        assert_eq!(matches[1].track_number, Some(1));
        rows[0].release_date = "2008-11-13T08:00:00Z".into();
        assert!(same_dated_retail_program(&program, &rows).is_none());
        rows[0].release_date = "2008-11-12T08:00:00Z".into();
        rows[1].track_name = "Another (Edit)".into();
        assert!(same_dated_retail_program(&program, &rows).is_none());
        rows[1].track_name = "Another".into();
        rows[1].disc_number = Some(1);
        assert!(same_dated_retail_program(&program, &rows).is_none());
        rows[1].disc_number = Some(2);
        rows[1].disc_count = Some(3);
        assert!(same_dated_retail_program(&program, &rows).is_none());
        rows[1].disc_count = Some(2);
        rows[1].track_id = rows[2].track_id;
        assert!(same_dated_retail_program(&program, &rows).is_none());

        // Competing positions remain visible even without advertised FLAC.
        let expected = Song {
            album_id: 1,
            musicrid: "3".into(),
            songname: "Plain".into(),
            artist: "Artist".into(),
            duration: "249".into(),
            track: "1".into(),
            format_info: String::new(),
            release_date: String::new(),
        };
        assert!(!conflicting_distributor_occurrence(
            &program, &expected, 249_147, 1, "2008"
        ));
        program.musiclist[0].track = "3".into();
        assert!(conflicting_distributor_occurrence(
            &program, &expected, 249_147, 1, "2008"
        ));
        program.musiclist[0].track = "1".into();
        program.musiclist[1].songname = "Plain".into();
        assert!(conflicting_distributor_occurrence(
            &program, &expected, 249_147, 1, "2008"
        ));
    }

    #[test]
    fn distributor_provenance_handles_the_flac_description_and_escaped_search_snippet() {
        assert!(distributor_marker(None, Some("酷我音乐"), false));
        assert!(distributor_marker(Some("酷我音乐"), None, false));
        assert!(distributor_marker(Some("酷我音乐"), Some("酷我音乐"), false));
        assert!(!distributor_marker(None, None, false));
        assert!(!distributor_marker(
            Some("Another distributor"),
            Some("酷我音乐"), false
        ));
        assert!(!distributor_marker(None, Some("酷我音乐 (edited)"), false));
        assert!(distributor_marker(Some("kuwo"), None, true));
        assert!(!distributor_marker(Some("kuwo"), None, false));
        assert!(!distributor_marker(Some("kuwo"), Some("other"), true));
        assert_eq!(description(r"A\u0026B"), description("A&amp;B"));
        assert_eq!(description(r"A\\u0026B"), description("A&amp;B"));
        assert_ne!(description(r"A\u0027B"), description("A'B"));
    }

    #[test]
    fn partial_program_uses_explicit_format_size_and_preserves_version_and_edition() {
        let formats = "level:ff,format:flac,size:28.54Mb;level:p,format:mp3,size:8.71Mb";
        assert!(format_size_matches(formats, "flac", 29_929_424));
        assert!(!format_size_matches(formats, "mp3", 29_929_424));
        assert!(!format_size_matches(formats, "flac", 29_939_424));
        assert_eq!(
            edition_key("Artist&rsquo;s Record (Deluxe Edition)"),
            edition_key("Artist's Record Deluxe Edition")
        );
        assert_ne!(
            edition_key("Artist's Record (Deluxe Edition)"),
            edition_key("Artist's Record (20th Anniversary Deluxe Edition)")
        );
        assert_ne!(
            edition_key("Artist's Record Deluxe Edition"),
            edition_key("Artist's Record")
        );
        assert!(!unqualified("Song (Norteña Remix)"));
        assert!(!unqualified("Song [Spanish Version]"));
        assert!(unqualified("Song"));
    }

    #[test]
    fn digital_issue_uses_the_release_occurrence_and_holds_duplicate_positions() {
        let mut release = json!({"id":"release","release-group":{"id":"group"},"title":"Artist's Record Deluxe Edition",
        "date":"2007-04-03","status":"Official","artist-credit":[{"name":"Artist"}],
        "media":[{"format":"Digital Media","position":1,"track-count":2,"tracks":[
            {"position":1,"title":"Other","length":228440,
             "artist-credit":[{"name":"Artist"}],"recording":{"id":"other","title":"Other","length":228440}},
            {"position":2,"title":"Song","length":228440,
             "artist-credit":[{"name":"Artist"}],"recording":{"id":"english","title":"Song","length":227666}}
        ]}]});
        let get = |body: &Value| {
            digital_occurrence(
                body,
                "release",
                "group",
                &IssueQuery {
                    edition: &edition_key("Artist's Record (Deluxe Edition)"),
                    artist: "Artist",
                    date: "2007-04-03",
                },
                &OccurrenceQuery {
                    title: "song",
                    duration_ms: 228440,
                    number: 2,
                    captured_disc: Some(1),
                    guest: None,
                },
            )
        };
        assert_eq!(
            get(&release),
            Ok(Some(Occurrence {
                disc: 1,
                recording: "english".to_string()
            }))
        );
        let mut without_group = release.clone();
        without_group
            .as_object_mut()
            .unwrap()
            .remove("release-group");
        assert_eq!(get(&without_group), get(&release));
        without_group["release-group"] = json!({"id":"another"});
        assert!(get(&without_group).is_err());
        release["media"][0]["tracks"][1]["length"] = json!(227666);
        assert_eq!(get(&release), Ok(None));
        release["media"][0]["tracks"][1]["length"] = json!(228440);
        release["media"][0]["tracks"][0]["title"] = json!("Sóng");
        release["media"][0]["tracks"][0]["length"] = json!(228700);
        release["media"][0]["tracks"][0]["recording"]["title"] = json!("Song");
        assert!(get(&release).is_err());
        release["date"] = json!("2006-09-04");
        assert!(get(&release).is_err());
    }

    #[test]
    fn dated_companion_medium_corroborates_rounded_occurrence() {
        let positions = (1..=12).filter(|n| *n != 3).collect::<Vec<_>>();
        let songs = positions.iter().map(|position| json!({
            "albumId": 42, "musicrid": position.to_string(), "songname": format!("Song {position}"),
            "artist": "Artist", "duration": "219", "track": position.to_string()
        })).collect::<Vec<_>>();
        let program = parse_program(json!({
            "albumid":"42","name":"Record (Deluxe Edition)","artist":"Artist",
            "pub":"2007-04-03","hts_img":"","songnum":songs.len().to_string(),"musiclist":songs
        }), "42").unwrap();
        let tracks = (1..=12).map(|position| json!({
            "position":position,"title":format!("Song {position}"),"length":219000,
            "artist-credit":[{"name":"Artist"}],"recording":{"id":format!("recording-{position}"),"video":false}
        })).collect::<Vec<_>>();
        let mut release = json!({
            "id":"release","release-group":{"id":"group"},"title":"Record Deluxe Edition",
            "status":"Official","date":"2007-05-29","artist-credit":[{"name":"Artist"}],
            "media":[{"format":"Digital Media","position":1,"track-count":12,"tracks":tracks},
                     {"format":"Digital Media","position":2,"track-count":1,"tracks":[
                         {"position":1,"title":"Bonus","length":100000,"recording":{"id":"bonus","video":false}}
                     ]}]
        });
        let issue = IssueQuery {edition:"record deluxe edition",artist:"Artist",date:"2007-04-03"};
        let asset = OccurrenceQuery {title:"song 12",duration_ms:219547,number:12,captured_disc:None,guest:None};
        let query = |value: &Value| companion_occurrence(&issue, &asset, &program, "release", "group", value);
        assert_eq!(query(&release), Ok(Some(Occurrence {disc:1,recording:"recording-12".into()})));
        release["date"] = json!("2007-05");
        assert!(query(&release).unwrap().is_some(), "the known year is sufficient for a year comparison");
        release["date"] = json!("2007");
        assert!(query(&release).unwrap().is_some());
        let mut longer = release.clone();
        longer["media"][0]["track-count"] = 13.into();
        longer["media"][0]["tracks"].as_array_mut().unwrap().push(json!({
            "position":13,"title":"Song 12","length":219000,"recording":{"id":"another"}
        }));
        assert_eq!(query(&longer), Err("ambiguous_companion_boundary"));
        longer["media"][0]["tracks"][10]["title"] = json!("Different Program");
        assert_eq!(query(&longer), Ok(None), "the changed companion position distinguishes the program");
        release["date"] = json!("2007-05-29");
        release["media"][0]["tracks"][0]["title"] = json!("Other Program");
        assert_eq!(query(&release), Ok(None), "an explicitly different complete program is separate");
        release["media"][0]["tracks"][0]["title"] = json!("Song 1");
        release["media"][0]["tracks"][11]["length"] = json!(219001);
        assert!(query(&release).is_err(), "mixed precision cannot justify whole-second matching");
        release["media"][0]["tracks"][11]["length"] = json!(219000);
        release["media"][1]["tracks"][0]["title"] = json!("Song 12");
        assert!(query(&release).is_err(), "a duplicate target title leaves its occurrence ambiguous");
        release["media"][1]["tracks"][0]["title"] = json!("Bonus");
        release["date"] = json!("2008-05-29");
        assert!(query(&release).is_err(), "a different edition year cannot corroborate the source");
    }

    #[test]
    fn a_neutral_film_attribution_preserves_other_version_qualifiers() {
        assert_eq!(soundtrack_base(r#"Song (From the Motion Picture "Film")"#), Some("Song"));
        assert_eq!(soundtrack_base("Song (From the Motion Picture “Film”)"), Some("Song"));
        assert_eq!(soundtrack_base(r#"Song (From the Motion Picture "Film" – Radio Edit)"#), None);
        assert_eq!(soundtrack_base("Song (From the Motion Picture Film, Instrumental)"), None);
    }

    #[test]
    fn sized_collaborative_asset_can_corroborate_position_without_captured_recording_id() {
        let credits = vec!["Lead".to_string(), "Guest".to_string()];
        let issue = IssueQuery {edition:"record deluxe edition",artist:"Lead",date:"2007-04-03"};
        let asset = OccurrenceQuery {title:"song",duration_ms:273134,number:6,captured_disc:None,guest:Some(("", &credits))};
        let mut value = json!({"id":"release","title":"Record Deluxe Edition","date":"2007-04-03",
            "status":"Official","artist-credit":[{"name":"Lead"}],
            "media":[{"position":1,"format":"Digital Media","track-count":1,"tracks":[
                {"position":6,"title":"Song","length":273133,"artist-credit":[{"name":"Lead"},{"name":"Guest"}],
                 "recording":{"id":"recording"}}
            ]}]});
        assert!(digital_occurrence(&value,"release","group",&issue,&asset).unwrap().is_some());
        value["media"][0]["tracks"][0]["position"] = 4.into();
        assert!(digital_occurrence(&value,"release","group",&issue,&asset).is_err());
        value["media"][0]["tracks"][0]["position"] = 6.into();
        value["media"][0]["tracks"][0]["artist-credit"][1]["name"] = "Other Guest".into();
        assert_eq!(digital_occurrence(&value,"release","group",&issue,&asset),Ok(None));
    }

    #[test]
    fn sized_source_edition_does_not_inherit_a_distinct_anniversary_position() {
        let credits = ["Lead".into(), "Jay-Z".into()];
        let issue = IssueQuery {edition:"record deluxe edition",artist:"Lead",date:"2007-04-03"};
        let asset = OccurrenceQuery {title:"song",duration_ms:273134,number:6,captured_disc:None,guest:Some(("", &credits))};
        let local = LocalTrack {
            file_name:"sample.flac".into(), fields:vec![Field::TrackNumber], binding:"fixture".into(),
            album:"Record (Deluxe Edition)".into(), album_artist:"Lead".into(), year:None,
            track:TrackCandidate {title:Some("Song".into()), artist:Some("Lead&Jay-Z".into()),
                artists:vec!["Lead&Jay-Z".into()], length:Some(273.134), ..Default::default()},
            musicbrainz_release_id:None, discogs_release_id:None,
        };
        let mut rows = vec![AppleTrack {wrapper_type:"collection".into(), collection_id:5,
            collection_name:"Record Deluxe Edition".into(), artist_name:"Lead".into(), track_count:6,
            release_date:"2006-09-04".into(), ..Default::default()}];
        rows.extend((1..=6).map(|n| AppleTrack {wrapper_type:"track".into(), kind:"song".into(),
            collection_id:5, collection_name:"Record Deluxe Edition".into(), artist_name:"Lead".into(),
            track_id:n as u64, track_name:if n==6 {"Song (feat. JAŸ-Z)".into()} else {format!("Other {n}")},
            track_time_millis:273053.0, track_number:Some(n), disc_number:Some(1), ..Default::default()}));
        let sample = |rows:&[AppleTrack]| positioned_guest_sample(&local,rows,&issue,&asset,1).is_some();
        assert!(sample(&rows));
        rows.push(AppleTrack {wrapper_type:"track".into(),kind:"song".into(),collection_id:8,
            collection_name:"Record (20th Anniversary Deluxe Edition)".into(), artist_name:"Lead".into(),
            track_id:8,track_name:"Song (feat. JAŸ-Z)".into(),track_time_millis:272255.0,
            track_number:Some(4),disc_number:Some(1),..Default::default()});
        assert!(sample(&rows), "the bound source is the original deluxe program, not the anniversary sequence");
        rows.last_mut().unwrap().collection_name = "Record Deluxe Edition".into();
        assert!(!sample(&rows), "a competing occurrence within the bound edition still blocks the field");
    }

}
