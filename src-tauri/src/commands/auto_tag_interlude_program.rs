//! Verify a spoken interlude against complete, competing digital album programs.
use super::*;
use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};
use std::{collections::BTreeMap, path::PathBuf};
use tokio::io::AsyncWriteExt;

type Anchor = (String, String, TrackCandidate);
const MAX_COLLECTIONS: usize = 6;

#[derive(Default)]
pub(super) struct ProgramEvidence {
    pub(super) observations: Vec<Observation>,
    pub(super) diagnostic: Value,
    pub(super) withheld_positions: BTreeSet<(String, Field)>,
    pub(super) year_anchors: Vec<research::YearAnchor>,
}

pub(super) struct Program<'a> {
    pub(super) id: u64,
    pub(super) album: &'a str,
    pub(super) year: &'a str,
    pub(super) tracks: Vec<&'a AppleTrack>,
}

fn family(name: &str) -> String {
    let mut key = normalized_release_identity(name);
    while let Some(base) = [
        " explicit",
        " clean",
        " deluxe edition",
        " deluxe version",
        " deluxe",
    ]
    .iter()
    .find_map(|suffix| key.strip_suffix(suffix))
    {
        key = base.to_owned();
    }
    key
}

fn interlude_key(title: &str) -> Option<String> {
    let (name, detail) = title
        .trim()
        .strip_suffix([')', ']'])?
        .rsplit_once(['(', '['])?;
    if !detail.trim().to_ascii_lowercase().ends_with(" interlude") {
        return None;
    }
    let key = title_key(name);
    (!key.is_empty()).then_some(key)
}

fn same_program_title(a: &str, b: &str) -> bool {
    title_key(a) == title_key(b)
        || interlude_key(a)
            .zip(interlude_key(b))
            .is_some_and(|(a, b)| a == b)
}

fn tracks_credit(local: &TrackCandidate, remote: &str) -> bool {
    let local = split_collaborative_artists(&local.artist, &local.artists);
    let remote = split_collaborative_artists(&Some(remote.to_owned()), &[]);
    !local.is_empty()
        && local
            .iter()
            .all(|name| remote.iter().any(|r| exact_artist_identity(name, r)))
}

pub(super) fn eligible_clip(local: &LocalTrack, track: &AppleTrack) -> bool {
    local
        .track
        .title
        .as_deref()
        .and_then(interlude_key)
        .is_some_and(|key| interlude_key(&track.track_name).as_ref() == Some(&key))
        && local.track.length.is_some_and(|s| {
            (0.0..=120.0).contains(&s) && (s - track.track_time_millis / 1000.0).abs() < 1.5
        })
        && tracks_credit(&local.track, &track.artist_name)
        && crate::commands::auto_tag_acoustid::recording_versions_compatible(
            &local.track,
            &track.track_name,
            None,
        )
}

fn year(date: &str) -> Option<&str> {
    date.get(..4)
        .filter(|y| y.bytes().all(|b| b.is_ascii_digit()) && *y != "0000")
}

fn is_song(row: &AppleTrack) -> bool {
    row.wrapper_type == "track" && row.kind == "song" && row.track_id != 0
}

pub(super) fn programs<'a>(ids: &BTreeSet<u64>, rows: &'a [AppleTrack]) -> Option<Vec<Program<'a>>> {
    ids.iter()
        .map(|&id| {
            let collection = rows
                .iter()
                .find(|r| r.collection_id == id && r.wrapper_type == "collection")?;
            let mut tracks: Vec<_> = rows
                .iter()
                .filter(|r| r.collection_id == id && is_song(r))
                .collect();
            tracks.sort_by_key(|r| r.track_number);
            (tracks.len() == collection.track_count as usize
                && tracks.len() >= 2
                && tracks.iter().enumerate().all(|(i, r)| {
                    r.disc_number == Some(1)
                        && r.track_number == Some(i as u32 + 1)
                        && r.track_time_millis.is_finite()
                        && r.track_time_millis > 0.0
                }))
            .then_some(Program {
                id,
                album: &collection.collection_name,
                year: year(&collection.release_date)?,
                tracks,
            })
        })
        .collect()
}

fn duration_agrees(apple: &AppleTrack, remote: &TrackCandidate, source: LookupSource) -> bool {
    remote.length.is_some_and(|length| {
        let seconds = if source == LookupSource::Musicbrainz {
            length / 1000.0
        } else {
            length
        };
        seconds > 0.0 && (seconds - apple.track_time_millis / 1000.0).abs() < 2.0
    })
}

fn digital(candidate: &AlbumCandidate) -> bool {
    matches!(
        candidate.source,
        LookupSource::Musicbrainz | LookupSource::Discogs
    ) && candidate.formats.len() == 1
        && matches!(candidate.formats[0].as_str(), "Digital Media" | "File")
}

fn has_flat_discogs_positions(release: &AlbumCandidate) -> bool {
    let Some(receipt) = release.discogs_release_receipt.as_ref() else {
        return false;
    };
    serde_json::from_str::<Value>(&receipt.response_body)
        .ok()
        .is_some_and(|raw| {
            release.discogs_release_id.as_deref() == Some(receipt.resource_id.as_str())
                && raw["id"].as_u64().map(|id| id.to_string()).as_deref()
                    == Some(receipt.resource_id.as_str())
                && raw["tracklist"].as_array().is_some_and(|rows| {
                    rows.len() == release.tracks.len()
                        && rows.iter().enumerate().all(|(index, row)| {
                            row["type_"].as_str() == Some("track")
                                && row.get("sub_tracks").is_none()
                                && row["position"]
                                    .as_str()
                                    .and_then(|position| position.parse::<usize>().ok())
                                    == Some(index + 1)
                        })
                })
        })
}

pub(super) fn same_layout(program: &Program<'_>, native: &AlbumCandidate) -> bool {
    if !digital(native)
        || native.year.as_deref() != Some(program.year)
        || native.tracks.len() != program.tracks.len()
        || (native.source == LookupSource::Discogs && !has_flat_discogs_positions(native))
    {
        return false;
    }
    let mut matching = 0;
    for (a, t) in program.tracks.iter().zip(&native.tracks) {
        if t.track_number != a.track_number
            || t.disc_number.is_some_and(|disc| disc != 1)
            || (native.source == LookupSource::Musicbrainz && t.disc_number != Some(1))
        {
            return false;
        }
        if duration_agrees(a, t, native.source)
            && (t
                .title
                .as_deref()
                .is_some_and(|title| same_program_title(&a.track_name, title))
                || t.match_titles
                    .iter()
                    .any(|title| same_program_title(&a.track_name, title)))
        {
            matching += 1;
        }
    }
    // Catalogs can use recording duration and shorthand instead of the issue's
    // exact track label. The interlude receiving tags is checked separately.
    matching * 100 >= program.tracks.len() * 90
}

fn source(release: &AlbumCandidate) -> Option<(&'static str, String)> {
    match release.source {
        LookupSource::Musicbrainz => Some((
            "MusicBrainz",
            format!(
                "https://musicbrainz.org/release/{}",
                release.musicbrainz_album_id.as_deref()?
            ),
        )),
        LookupSource::Discogs => Some((
            "Discogs",
            format!(
                "https://www.discogs.com/release/{}",
                release.discogs_release_id.as_deref()?
            ),
        )),
        _ => None,
    }
}

fn anchored(program: &Program<'_>, local: &LocalTrack, anchors: &[Anchor]) -> bool {
    anchors
        .iter()
        .filter_map(|(name, year, tag)| {
            let number = tag.tagged_track_number?;
            let row = program.tracks.get(number.checked_sub(1)? as usize)?;
            (name == &local.album
                && year == program.year
                && tag.disc_number == Some(1)
                && tag
                    .title
                    .as_deref()
                    .is_some_and(|title| same_program_title(title, &row.track_name))
                && interlude_key(&row.track_name).is_some()
                && tag
                    .length
                    .is_some_and(|s| (s - row.track_time_millis / 1000.0).abs() < 1.5))
            .then_some(number)
        })
        .collect::<BTreeSet<_>>()
        .len()
        >= 2
}

fn candidate<'p>(
    local: &LocalTrack,
    programs: &'p [Program<'p>],
    native: &[&AlbumCandidate],
    anchors: &[Anchor],
) -> Option<(&'p Program<'p>, &'p AppleTrack)> {
    // A local release identifier needs direct verification. A preview plus
    // album context cannot override an explicit ID for another issue.
    if local.musicbrainz_release_id.is_some() || local.discogs_release_id.is_some() {
        return None;
    }
    static DISC_HINT: OnceLock<Regex> = OnceLock::new();
    if DISC_HINT
        .get_or_init(|| Regex::new(r"(?i)\b(?:cd|disc|disk)\s*(\d+)\b").unwrap())
        .captures_iter(&local.album)
        .any(|capture| capture[1].parse::<u32>() != Ok(1))
    {
        return None;
    }
    let key = local.track.title.as_deref().and_then(interlude_key)?;
    let key = &key;
    let competing_title =
        |title: &str| interlude_key(title).as_ref() == Some(key) || title_key(title) == *key;
    let mut found = programs.iter().flat_map(|p| {
        p.tracks
            .iter()
            .filter_map(move |track| competing_title(&track.track_name).then_some((p, *track)))
    });
    let (program, track) = found.next()?;
    if found.next().is_some()
        || !eligible_clip(local, track)
        || !anchored(program, local, anchors)
        || !crate::infra::text::comparison_text(&local.album)
            .trim()
            .eq_ignore_ascii_case(crate::infra::text::comparison_text(program.album).trim())
        || local
            .year
            .as_deref()
            .is_some_and(|value| year(value) != Some(program.year))
        || local
            .track
            .tagged_track_number
            .is_some_and(|n| Some(n) != track.track_number)
        || local
            .track
            .disc_number
            .is_some_and(|d| Some(d) != track.disc_number)
    {
        return None;
    }
    // An independently documented alternate program must explain the same album
    // family, including shared tracks. An incomplete lookup is not exclusion.
    let alternate = programs.iter().any(|p| {
        p.id != program.id
            && p.year != program.year
            && native.iter().any(|n| same_layout(p, n))
            && p.tracks
                .iter()
                .filter(|t| {
                    program
                        .tracks
                        .iter()
                        .any(|o| same_program_title(&t.track_name, &o.track_name))
                })
                .take(2)
                .count()
                == 2
    });
    if !alternate {
        return None;
    }
    // Every captured compatible digital occurrence must agree. A different
    // physical grouping does not establish a digital position.
    for release in native.iter().filter(|n| digital(n)) {
        let unbound_discogs_medium =
            release.source == LookupSource::Discogs && !has_flat_discogs_positions(release);
        for occurrence in &release.tracks {
            if occurrence
                .title
                .iter()
                .chain(&occurrence.match_titles)
                .any(|title| competing_title(title))
                && (unbound_discogs_medium
                    || release.year.as_deref() != Some(program.year)
                    || occurrence.track_number != track.track_number
                    || occurrence.disc_number.is_some_and(|disc| disc != 1))
            {
                return None;
            }
        }
    }
    Some((program, track))
}

fn shared_program_conflicts(
    local: &LocalTrack,
    programs: &[Program<'_>],
    native: &[&AlbumCandidate],
    out: &mut Vec<Observation>,
) {
    if local.musicbrainz_release_id.is_some() || local.discogs_release_id.is_some() {
        return;
    }
    let mut occurrences = Vec::new();
    for p in programs
        .iter()
        .filter(|p| native.iter().any(|n| same_layout(p, n)))
    {
        for t in &p.tracks {
            let remote = TrackCandidate {
                title: Some(t.track_name.clone()),
                artist: Some(t.artist_name.clone()),
                length: Some(t.track_time_millis),
                ..Default::default()
            };
            if matched_recording(local, &remote, true) == RecordingMatch::Exact {
                occurrences.push((p, *t));
            }
        }
    }
    for field in [Field::TrackNumber, Field::Year] {
        let value = |p: &Program<'_>, t: &AppleTrack| match field {
            Field::TrackNumber => json!(t.track_number),
            _ => json!(p.year),
        };
        if let Some((first, record)) = occurrences.first() {
            let first = value(first, record);
            if occurrences.iter().any(|(p, t)| value(p, t) != first) {
                for (p, t) in &occurrences {
                    let url = format!("https://music.apple.com/us/album/{}?i={}", p.id, t.track_id);
                    observe(local, out, field, value(p, t), "Apple", &url);
                }
            }
        }
    }
}

pub(super) fn excerpt_matches(full: &[u32], clip: &[u32]) -> bool {
    let Some(clip) = clip.get(8..clip.len().saturating_sub(8)) else {
        return false;
    };
    if clip.len() < 125 || clip.iter().copied().collect::<BTreeSet<_>>().len() < 45 {
        return false;
    }
    full.windows(clip.len()).any(|window| {
        let mut errors = [0usize; 3];
        let mut sizes = [0usize; 3];
        for (i, (&a, &b)) in window.iter().zip(clip).enumerate() {
            let bin = i * 3 / clip.len();
            errors[bin] += (a ^ b).count_ones() as usize;
            sizes[bin] += 1;
        }
        errors.iter().sum::<usize>() * 400 < clip.len() * 32 * 30
            && errors.iter().zip(sizes).all(|(e, n)| e * 100 < n * 32 * 15)
    })
}

struct ClipDir(PathBuf);
impl Drop for ClipDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn download_preview(url: &str, cancelled: &AtomicBool) -> Option<ClipDir> {
    download_preview_receipted(url, cancelled).await.map(|(dir, _)| dir)
}

async fn download_preview_receipted(url: &str, cancelled: &AtomicBool) -> Option<(ClipDir, Value)> {
    let url = reqwest::Url::parse(url).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(
            url.host_str(),
            Some("audio-ssl.itunes.apple.com" | "aod-ssl.itunes.apple.com")
        )
    {
        return None;
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(9))
        .build()
        .ok()?;
    let response = client.get(url.clone()).send().await.ok()?;
    save_preview(response, &url, cancelled).await
}

async fn save_preview(mut response: reqwest::Response, url: &reqwest::Url, cancelled: &AtomicBool) -> Option<(ClipDir, Value)> {
    use crate::infra::hash::Sha256;
    if !response.status().is_success() {
        return None;
    }
    let status=response.status().as_u16();
    let response_url=response.url().to_string();
    let mut digest=Sha256::new();
    let path = std::env::temp_dir().join(format!("soundrobe-preview-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).ok()?;
    let dir = ClipDir(path);
    let path = dir.0.join("preview.m4a");
    let mut file = tokio::fs::File::create(&path).await.ok()?;
    let mut written = 0;
    while let Some(chunk) = response.chunk().await.ok()? {
        written += chunk.len();
        if cancelled.load(Ordering::Acquire) || written > 3 * 1024 * 1024 {
            return None;
        }
        file.write_all(&chunk).await.ok()?;
        digest.update(&chunk);
    }
    drop(file);
    Some((dir,json!({"requestedUrl":url.as_str(),"responseUrl":response_url,"httpStatus":status,
        "bodySha256":format!("{:x}",digest.finalize()),"bodyBytes":written})))
}

async fn preview(url: &str, cancelled: &AtomicBool) -> Option<Vec<u32>> {
    let dir = download_preview(url, cancelled).await?;
    raw_fingerprint_file_with(&fpcalc_executable(), &dir.0.join("preview.m4a"), cancelled)
        .await
        .ok()
}

pub(super) async fn aligned_preview_match(
    url: &str,
    full: &[u32],
    cancelled: &AtomicBool,
) -> Option<bool> {
    aligned_preview_match_receipted(url, full, cancelled).await.0
}

pub(super) async fn aligned_preview_match_receipted(
    url: &str,
    full: &[u32],
    cancelled: &AtomicBool,
) -> (Option<bool>, Option<Value>) {
    let Some((dir, mut receipt)) = download_preview_receipted(url, cancelled).await else { return (None,None); };
    let result = preview_alignment(&dir, full, cancelled).await;
    receipt["matched"]=json!(result.map(|(matched,_)|matched));
    receipt["alignmentOffsetSeconds"]=json!(result.and_then(|(matched,offset)|matched.then_some(offset)));
    (result.map(|(matched,_)|matched),Some(receipt))
}

async fn preview_alignment(dir: &ClipDir, full: &[u32], cancelled: &AtomicBool) -> Option<(bool,f64)> {
    let input = dir.0.join("preview.m4a");
    let fpcalc = fpcalc_executable();
    let clip = raw_fingerprint_file_with(&fpcalc, &input, cancelled).await.ok()?;
    if excerpt_matches(full, &clip) {
        return Some((true,0.0));
    }
    let output = dir.0.join("shifted.wav");
    for offset in ["0.025", "0.05", "0.075", "0.1"] {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let mut ffmpeg = tokio::process::Command::new(crate::infra::acoustid::ffmpeg_executable());
        ffmpeg.kill_on_drop(true).args(["-nostdin", "-loglevel", "error", "-y", "-ss", offset, "-i"])
            .arg(&input).args(["-t", "90"]).arg(&output)
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let status = tokio::time::timeout(Duration::from_secs(6), ffmpeg.status()).await.ok()?.ok()?;
        if !status.success() {
            return None;
        }
        let shifted = raw_fingerprint_file_with(&fpcalc, &output, cancelled).await.ok()?;
        if excerpt_matches(full, &shifted) {
            return Some((true,offset.parse().ok()?));
        }
    }
    Some((false,0.0))
}

pub(super) async fn discover(
    services: &AutoTagServices<'_>,
    endpoint: &str,
    query: &[(&str, &str)],
) -> Result<Vec<AppleTrack>, String> {
    discover_receipted(services, endpoint, query).await.map(|response|response.rows)
}

pub(super) async fn discover_receipted(
    services: &AutoTagServices<'_>, endpoint: &str, query: &[(&str, &str)],
) -> Result<AppleCatalogResponse, String> {
    let initial = apple_rows_receipted(services, endpoint, query).await;
    if initial.as_ref().err().is_some_and(|err| matches!(err.as_str(),"http_429"|"http_502"|"http_503"|"http_504")) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        return apple_rows_receipted(services, endpoint, query).await;
    }
    initial
}

pub(super) async fn gather(
    tracks: &[LocalTrack],
    anchors: &[Anchor],
    initial: &[AlbumCandidate],
    supplemental: &[AlbumCandidate],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> ProgramEvidence {
    let mut evidence = ProgramEvidence::default();
    let Some(first) = tracks
        .iter()
        .find(|row| row.track.title.as_deref().and_then(interlude_key).is_some())
    else {
        return evidence;
    };
    let family_key = family(&first.album);
    let native: Vec<_> = initial
        .iter()
        .chain(supplemental)
        .filter(|r| {
            r.album
                .as_deref()
                .is_some_and(|name| family(name) == family_key)
                && r.album_artist
                    .as_ref()
                    .or(r.artist.as_ref())
                    .is_some_and(|artist| exact_artist_identity(artist, &first.album_artist))
        })
        .collect();
    if native.iter().filter(|r| digital(r)).count() < 2 {
        evidence.diagnostic = json!({"status":"independent_programs_unavailable_or_incomplete"});
        return evidence;
    }
    let term = format!("{} {}", first.album_artist, family_key);
    let search = discover(
        services,
        "search",
        &[
            ("term", &term),
            ("entity", "album"),
            ("country", "us"),
            ("limit", "40"),
        ],
    )
    .await;
    let queried = match search {
        Ok(rows) => rows,
        Err(reason) => {
            evidence.diagnostic = json!({"status":"album_search_unavailable","reason":reason});
            return evidence;
        }
    };
    let ids: BTreeSet<_> = queried
        .iter()
        .filter(|row| {
            row.wrapper_type == "collection"
                && exact_artist_identity(&first.album_artist, &row.artist_name)
                && family(&row.collection_name) == family_key
                && row.collection_id != 0
        })
        .map(|row| row.collection_id)
        .collect();
    if !(2..=MAX_COLLECTIONS).contains(&ids.len()) {
        evidence.diagnostic =
            json!({"status":"competing_programs_unavailable_or_unbounded","collections":ids});
        return evidence;
    }
    let id_param = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let lookup = discover(
        services,
        "lookup",
        &[
            ("id", &id_param),
            ("entity", "song"),
            ("country", "us"),
            ("limit", "200"),
        ],
    )
    .await;
    let rows = match lookup {
        Ok(rows) => rows,
        Err(reason) => {
            evidence.diagnostic = json!({"status":"tracklist_unavailable","reason":reason});
            return evidence;
        }
    };
    let Some(programs) = programs(&ids, &rows) else {
        evidence.diagnostic = json!({"status":"incomplete_tracklists","collections":ids});
        return evidence;
    };
    for local in tracks {
        shared_program_conflicts(local, &programs, &native, &mut evidence.observations);
    }
    let mut clips = BTreeMap::new();
    let mut checked = Vec::new();
    for local in tracks {
        if cancelled.load(Ordering::Acquire) || checked.len() >= 8 {
            break;
        }
        let Some((p, track)) = candidate(local, &programs, &native, anchors) else {
            continue;
        };
        let corroborating: Vec<_> = native
            .iter()
            .filter_map(|n| {
                let position = track.track_number?.checked_sub(1)? as usize;
                let remote = n.tracks.get(position)?;
                (same_layout(p, n)
                    && duration_agrees(track, remote, n.source)
                    && remote
                        .title
                        .as_deref()
                        .is_some_and(|title| same_program_title(&track.track_name, title))
                    && remote
                        .artist
                        .as_deref()
                        .is_some_and(|a| tracks_credit(&local.track, a)))
                .then(|| source(n))
                .flatten()
            })
            .collect();
        if corroborating.is_empty() || track.preview_url.is_empty() {
            continue;
        }
        if !clips.contains_key(&track.track_id) {
            if clips.len() >= 3 {
                continue;
            }
            clips.insert(track.track_id, preview(&track.preview_url, cancelled).await);
        }
        let Some(clip) = clips[&track.track_id].as_ref() else {
            checked.push(json!({"fileName":local.file_name,"status":"preview_unavailable"}));
            continue;
        };
        let Some(path) = local.track.source.as_ref().map(|s| &s.path) else {
            continue;
        };
        let Ok(full) = raw_fingerprint_file_with(&fpcalc_executable(), path, cancelled).await
        else {
            checked
                .push(json!({"fileName":local.file_name,"status":"local_fingerprint_unavailable"}));
            continue;
        };
        if !excerpt_matches(&full, clip) {
            checked.push(json!({"fileName":local.file_name,"status":"preview_did_not_match"}));
            continue;
        }
        let apple_url = format!(
            "https://music.apple.com/us/album/{}?i={}",
            p.id, track.track_id
        );
        for (field, value) in [
            (Field::DiscNumber, json!(track.disc_number)),
            (Field::TrackNumber, json!(track.track_number)),
            (Field::Year, json!(p.year)),
        ] {
            observe(
                local,
                &mut evidence.observations,
                field,
                value.clone(),
                "Apple",
                &apple_url,
            );
            for (authority, source_url) in &corroborating {
                observe(
                    local,
                    &mut evidence.observations,
                    field,
                    value.clone(),
                    authority,
                    source_url,
                );
            }
        }
        checked.push(json!({"fileName":local.file_name,"status":"verified_preview_and_program","collection":p.id,"sources":corroborating}));
    }
    evidence.diagnostic = json!({"status":"available","collections":ids,"checks":checked});
    evidence
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn quality_four_preview_receipt_hashes_exact_fetched_bytes_without_reclassifying_a_failure() {
        use crate::infra::hash::Sha256;
        let bytes=b"public synthetic preview container";
        for status in ["200 OK","203 Non-Authoritative Information","404 Not Found"] {
            let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |_|(status.into(),String::from_utf8(bytes.to_vec()).unwrap()));
            let response=reqwest::Client::new().get(&base).send().await.unwrap();
            let original=reqwest::Url::parse("https://audio-ssl.itunes.apple.com/clip.m4a").unwrap();
            let result=save_preview(response,&original,&AtomicBool::new(false)).await;
            drop(stop);server.join().unwrap();
            if status.starts_with("404") {assert!(result.is_none());continue;}
            let (dir,receipt)=result.unwrap();assert_eq!(std::fs::read(dir.0.join("preview.m4a")).unwrap(),bytes);
            assert_eq!(receipt["httpStatus"],status[..3].parse::<u16>().unwrap());
            assert_eq!(receipt["bodySha256"],format!("{:x}",Sha256::digest(bytes)));
            assert_eq!(receipt["bodyBytes"],bytes.len());assert_eq!(receipt["requestedUrl"],original.as_str());
            assert!(receipt.get("matched").is_none(),"a fetched hash alone is not an alignment result");
        }
    }

    fn apple(n: u32, title: &str) -> AppleTrack {
        AppleTrack {
            track_number: Some(n),
            disc_number: Some(1),
            track_name: title.into(),
            artist_name: "Narrator A & Narrator B".into(),
            track_time_millis: 31_400.0,
            ..Default::default()
        }
    }

    fn cd(rows: &[&AppleTrack], y: &str) -> AlbumCandidate {
        AlbumCandidate {
            year: Some(y.into()),
            formats: vec!["Digital Media".into()],
            source: LookupSource::Musicbrainz,
            tracks: rows
                .iter()
                .map(|r| TrackCandidate {
                    title: Some(r.track_name.clone()),
                    track_number: r.track_number,
                    disc_number: r.disc_number,
                    length: Some(r.track_time_millis),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn edition_exclusive_interlude_needs_full_alternatives_and_local_program_anchors() {
        let shared1 = apple(1, "One (Character interlude)");
        let shared2 = apple(2, "Two (Character interlude)");
        let original = apple(3, "Follow me (Hero & Friend interlude)");
        let remaster_bonus = apple(3, "New ending");
        let original_album = Program {
            id: 1,
            album: "Example",
            year: "2019",
            tracks: vec![&shared1, &shared2, &original],
        };
        let later_album = Program {
            id: 2,
            album: "Example (Deluxe Edition)",
            year: "2020",
            tracks: vec![&shared1, &shared2, &remaster_bonus],
        };
        let original_native = cd(&original_album.tracks, original_album.year);
        let later_native = cd(&later_album.tracks, later_album.year);
        let programs = [original_album, later_album];
        let native = [&original_native, &later_native];
        let anchored_tags = |r: &AppleTrack| {
            (
                "Example".into(),
                "2019".into(),
                TrackCandidate {
                    title: Some(r.track_name.clone()),
                    disc_number: Some(1),
                    tagged_track_number: r.track_number,
                    length: Some(31.4),
                    ..Default::default()
                },
            )
        };
        let anchors = [anchored_tags(&shared1), anchored_tags(&shared2)];
        let mut local = LocalTrack {
            file_name: "example.flac".into(),
            binding: "hash".into(),
            fields: vec![Field::Year],
            album: "Example".into(),
            album_artist: "Credit".into(),
            year: None,
            musicbrainz_release_id: None,
            discogs_release_id: None,
            track: TrackCandidate {
                title: Some("Follow me (Friend interlude)".into()),
                artist: Some("Narrator B".into()),
                length: Some(31.4),
                ..Default::default()
            },
        };
        assert_eq!(
            candidate(&local, &programs, &native, &anchors).map(|(p, _)| p.year),
            Some("2019")
        );
        assert!(candidate(&local, &programs, &native, &[]).is_none());
        assert!(candidate(&local, &programs, &native[..1], &anchors).is_none());
        local.discogs_release_id = Some("different-issue".into());
        assert!(candidate(&local, &programs, &native, &anchors).is_none());
        local.discogs_release_id = None;
        local.year = Some("2020".into());
        let contradictory_year = candidate(&local, &programs, &native, &anchors).is_some();
        local.year = None;
        local.album = "Example (Disc 2)".into();
        let mut disc_2_anchors = anchors.clone();
        for (title, _, _) in &mut disc_2_anchors {
            *title = local.album.clone();
        }
        let contradictory_disc = candidate(&local, &programs, &native, &disc_2_anchors).is_some();
        local.album = "Example (Deluxe Edition)".into();
        for (title, _, _) in &mut disc_2_anchors {
            *title = local.album.clone();
        }
        assert!(candidate(&local, &programs, &native, &disc_2_anchors).is_none());
        local.album = "Example".into();
        let mut alternate_alias = later_native.clone();
        alternate_alias.tracks[2].match_titles.push("Follow me".into());
        let has_alias = candidate(
            &local,
            &programs,
            &[&original_native, &later_native, &alternate_alias],
            &anchors,
        )
        .is_some();
        let mut grouped = original_native.clone();
        grouped.formats = vec!["File".into()];
        grouped.source = LookupSource::Discogs;
        grouped.discogs_release_id = Some("42".into());
        for t in &mut grouped.tracks {
            t.disc_number = None;
            t.length = Some(31.4);
        }
        grouped.discogs_release_receipt = Some(serde_json::from_value(json!({
            "requestMethod":"GET", "requestPath":"/releases/42",
            "requestUrl":"https://api.discogs.com/releases/42",
            "responseUrl":"https://api.discogs.com/releases/42", "resourceKind":"release",
            "responseStatus":200, "resourceId":"42", "responseSha256":"fixture",
            "responseBody":json!({"id":42,"tracklist":[
                {"position":"2-1","type_":"track"}, {"position":"2-2","type_":"track"},
                {"position":"2-3","type_":"track"}
            ]}).to_string()
        })).unwrap());
        assert_eq!(
            (
                contradictory_year,
                contradictory_disc,
                has_alias,
                same_layout(&programs[0], &grouped),
            ),
            (false, false, false, false),
            "captured year, disc hint, alternate title and compound position each veto the inference"
        );
        assert!(
            candidate(
                &local,
                &programs,
                &[&original_native, &later_native, &grouped],
                &anchors,
            )
            .is_none(),
            "a conflicting raw medium must veto even when two other programs agree"
        );
        let receipt = grouped.discogs_release_receipt.as_mut().unwrap();
        receipt.response_body = receipt.response_body.replace("2-", "");
        assert!(same_layout(&programs[0], &grouped));
        local.track.title = Some(shared1.track_name.clone());
        assert!(candidate(&local, &programs, &native, &anchors).is_none());
    }

    #[test]
    fn excerpt_match_rejects_repetition_and_unrelated_audio() {
        let frames: Vec<_> = (0..180_u32)
            .map(|i| i.wrapping_mul(2_654_435_761))
            .collect();
        let unrelated: Vec<_> = frames.iter().map(|n| !n).collect();
        let mut placed = vec![0; 30];
        placed.extend(&frames);
        assert!(excerpt_matches(&placed, &frames));
        assert!(!excerpt_matches(&placed, &unrelated));
        assert!(!excerpt_matches(&placed, &[7; 180]));
    }
}
