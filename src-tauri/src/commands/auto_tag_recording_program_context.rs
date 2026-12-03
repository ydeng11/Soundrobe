//! Recording-linked release context for estimates, without selecting a source edition.
use super::*;

fn redundant_suffix(value: &str) -> String {
    let lower = value.to_lowercase();
    for role in ["live", "instrumental"] {
        if let Some(base) = lower.strip_suffix(&format!(" - {role}")) {
            if base.ends_with(&format!("({role})")) || base.ends_with(&format!("[{role}]")) {
                return value[..value.len() - format!(" - {role}").len()]
                    .trim_end()
                    .to_owned();
            }
        }
    }
    value.to_owned()
}
pub(super) fn canonical(local: &TrackCandidate) -> TrackCandidate {
    let mut local = local.clone();
    local.title = local.title.as_deref().map(redundant_suffix);
    local.filename = local.filename.as_deref().map(redundant_suffix).map(|name| {
        name.strip_prefix("Unknown Singer-")
            .map(str::trim)
            .unwrap_or(&name)
            .to_owned()
    });
    local
}
fn local_credit(local: &TrackCandidate) -> Option<Vec<String>> {
    if let Some(names) = field_sources::licensed_context::local_credit(local) {
        return Some(names);
    }
    local
        .musicbrainz_track_id
        .as_deref()?
        .parse::<uuid::Uuid>()
        .ok()?;
    let mut folded = local.clone();
    folded.title = Some(field_sources::latin_key(local.title.as_deref()?)?);
    folded.filename = Some(field_sources::latin_key(local.filename.as_deref()?)?);
    folded.artist = Some(field_sources::latin_key(local.artist.as_deref()?)?);
    folded.artists = local
        .artists
        .iter()
        .map(|s| field_sources::latin_key(s))
        .collect::<Option<Vec<_>>>()?;
    field_sources::licensed_context::local_credit(&folded)?;
    // Only the filename spelling is relaxed. Return the original complete
    // credits so provider identity and ordered guest checks stay exact.
    let mut original = local.clone();
    original.filename = None;
    field_sources::licensed_context::local_credit(&original)
}
fn complete_detail(id: &str, body: &Value) -> Option<Value> {
    if id.parse::<uuid::Uuid>().is_err() || body["id"] != id {
        return None;
    }
    program_header(body)?;
    let raw = supplied_rows(body, true)?;
    let mut count = 0;
    for medium in body["media"].as_array()? {
        if medium.get("track-offset").is_some_and(|v| v != 0) {
            return None;
        }
        for row in medium["tracks"].as_array()? {
            safe_text(row["title"].as_str())?;
            safe_text(row["recording"]["title"].as_str())?;
            row["recording"]["id"]
                .as_str()?
                .parse::<uuid::Uuid>()
                .ok()?;
            let mut explicit = false;
            for credit in [&row["artist-credit"], &row["recording"]["artist-credit"]] {
                if credit.is_null() {
                    continue;
                }
                let names = credit.as_array()?;
                if names.len() > 24 {
                    return None;
                }
                for name in names {
                    safe_text(name["name"].as_str())?;
                }
                explicit |= !names.is_empty();
            }
            if !explicit {
                return None;
            }
            count += 1;
        }
    }
    (count > 0).then_some(raw)
}
fn row_credit_matches(row: &Value, local: &[String]) -> bool {
    // Track and recording credits are independent claims. Neither may hide a guest.
    ["credits", "recordingCredits"].into_iter().all(|field| {
        let names: Vec<_> = row[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if names.is_empty() {
            return true;
        }
        ["title", "recordingTitle"].into_iter().all(|title| {
            let remote = TrackCandidate {
                title: row[title].as_str().map(str::to_owned),
                artist: names.first().cloned(),
                artists: names.clone(),
                ..Default::default()
            };
            field_sources::licensed_context::local_credit(&remote).is_some_and(|credits| {
                credits.len() == local.len()
                    && credits
                        .iter()
                        .zip(local)
                        .all(|(a, b)| exact_artist_identity(a, b))
            })
        })
    })
}
fn program_header(body: &Value) -> Option<(&str, &str, Vec<String>)> {
    if body["status"] != "Official" {
        return None;
    }
    let date = safe_text(body["date"].as_str())?;
    let year = date.get(..4)?;
    if !year.bytes().all(|b| b.is_ascii_digit())
        || !(1900..=time::OffsetDateTime::now_utc().year()).contains(&year.parse::<i32>().ok()?)
    {
        return None;
    }
    let full_date = match date.len() {
        4 => None,
        7 => Some(format!("{date}-01")),
        10 => Some(date.to_owned()),
        _ => return None,
    };
    if let Some(date) = full_date {
        time::Date::parse(
            &date,
            &time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?,
        )
        .ok()?;
    }
    let program = safe_text(body["title"].as_str())?;
    let credit = body["artist-credit"]
        .as_array()?
        .iter()
        .map(|r| {
            safe_text(r["name"].as_str().or_else(|| r["artist"]["name"].as_str()))
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()?;
    if credit.is_empty() || credit.len() > 24 {
        return None;
    }
    let performer = credit.join(" & ");
    safe_text(Some(&performer))?;
    Some((date, program, credit))
}
fn audio_rows<'a>(
    raw: &'a Value,
    program: &str,
    credit: &[String],
) -> Option<Vec<(TrackCandidate, &'a Value)>> {
    let album = AlbumCandidate {
        album: Some(program.into()),
        artist: Some(credit.join(" & ")),
        album_artist: Some(credit.join(" & ")),
        source: LookupSource::Musicbrainz,
        ..Default::default()
    };
    let rows = choice::raw_rows(raw, &album)?;
    let claims: Vec<_> = raw["media"]
        .as_array()?
        .iter()
        .filter(|m| !crate::state::providers::is_video_medium(m["format"].as_str()))
        .flat_map(|m| m["tracks"].as_array().into_iter().flatten())
        .filter(|r| r["video"] != true)
        .collect();
    (claims.len() == rows.len()).then(|| rows.into_iter().zip(claims).collect())
}

fn occurrence(index: usize, row: &TrackCandidate, claim: &Value) -> Value {
    json!({"track":index,"title":safe_text(row.title.as_deref()),"performer":safe_text(row.artist.as_deref()),
        "seconds":row.length,"recordingId":row.musicbrainz_track_id.as_deref().filter(|id|id.parse::<uuid::Uuid>().is_ok()),
        "catalogOccurrence":{"medium":row.disc_number,"position":row.track_number,"format":safe_text(row.media_type.as_deref()),
            "disambiguation":claim["disambiguation"]},"scope":"compatible_recording_metadata_not_audio_or_original_pressing"})
}

fn project(id: &str, body: &Value, request: &LookupRequest) -> Option<Value> {
    let raw = complete_detail(id, body)?;
    let (date, program, credit) = program_header(body)?;
    let rows = audio_rows(&raw, program, &credit)?;
    let mut tracks = Vec::new();
    for (index, track) in request.tracks.iter().enumerate() {
        let local = canonical(track);
        let Some(local_names) = local_credit(&local) else {
            continue;
        };
        let matches = rows
            .iter()
            .filter(|(r, claim)| {
                let remote_names = if r.provider_performer_entities.is_empty() {
                    split_collaborative_artists(&r.artist, &r.artists)
                } else {
                    r.provider_performer_entities.clone()
                };
                local
                    .musicbrainz_track_id
                    .as_deref()
                    .is_none_or(|id| r.musicbrainz_track_id.as_deref() == Some(id))
                    && local_names.len() == remote_names.len()
                    && local_names
                        .iter()
                        .zip(&remote_names)
                        .all(|(a, b)| exact_artist_identity(a, b))
                    && choice::pair(&local, r)
                    && row_credit_matches(claim, &local_names)
            })
            .collect::<Vec<_>>();
        let [(row, claim)] = matches.as_slice() else {
            continue;
        };
        tracks.push(occurrence(index, row, claim));
    }
    if tracks.is_empty() {
        return None;
    }
    Some(
        json!({"provider":"musicbrainz","releaseId":id,"program":program,"performer":credit.join(" & "),"date":date,"year":&date[..4],
        "trackCount":rows.len(),"tracks":tracks,"scope":"dated_recording_program_context_only_not_source_edition"}),
    )
}

// Only explicit version captions count as a local arrangement. A song may
// contain the word "live" without labelling itself as a live performance.
pub(super) fn version_base<'a>(title: &'a str, role: &str) -> Option<&'a str> {
    let lower = title.to_ascii_lowercase();
    let document = lower.strip_suffix(&format!(" - {role}")).unwrap_or(&lower);
    let mut base = document;
    for suffix in [format!(" ({role})"), format!(" [{role}]")] {
        if let Some(trimmed) = document.strip_suffix(&suffix) {
            base = trimmed;
            break;
        }
    }
    (base.len() != lower.len()).then(|| title[..base.len()].trim_end())
}

fn live_disambiguation(value: &str) -> bool {
    static LIVE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static OTHER_VERSION: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    LIVE.get_or_init(|| Regex::new(r"(?i)^live(?:$|,\s*[0-9]{4}\b)").unwrap()).is_match(value)
        && !OTHER_VERSION.get_or_init(|| Regex::new(
            r"(?i)\b(?:remix|mix|edit|version|extended|dub|demo|acoustic|instrumental|karaoke|a[\s-]*cap{1,2}ella|clean|explicit|mono|stereo|remaster(?:ed)?|solo|duet|featuring|feat|ft|with)\b"
        ).unwrap()).is_match(value)
}

// The track occurrence and the recording can display the same bare title even
// when the recording identifies a dated live performance. Normalize that
// redundant caption only for estimates, retaining all other version text.
pub(super) fn project_live(
    id: &str,
    body: &Value,
    request: &LookupRequest,
    groups: &[Group],
) -> Option<Value> {
    use super::choice::song_key;
    let raw = complete_detail(id, body)?;
    let (date, program, credit) = program_header(body)?;
    let program_key = normalized_release_identity(program);
    if program_key.is_empty()
        || request
            .album_hint
            .as_deref()
            .map(normalized_release_identity)
            .as_ref()
            != Some(&program_key)
    {
        return None;
    }
    let rows = audio_rows(&raw, program, &credit)?;
    let mut tracks = Vec::new();
    let mut cut_leads = Vec::new();
    for (index, (candidate, actual)) in request
        .tracks
        .iter()
        .zip(groups.iter().flat_map(|group| &group.tracks))
        .enumerate()
    {
        let mut local = canonical(candidate);
        let Some(title) = local
            .title
            .as_deref()
            .and_then(|title| version_base(title, "live"))
            .map(str::to_owned)
        else {
            continue;
        };
        let Some(names) = local_credit(&local) else {
            continue;
        };
        let raw_program_credit = actual.data.album_artist.as_deref().unwrap_or(&names[0]);
        let program_credit = split_collaborative_artists(
            &Some(raw_program_credit.to_owned()),
            &actual.data.album_artists,
        );
        if actual
            .data
            .album
            .as_deref()
            .map(normalized_release_identity)
            .as_ref()
            != Some(&program_key)
            || !same_credit_names(&program_credit, &credit)
        {
            continue;
        }
        local.title = Some(title.clone());
        local.filename = local
            .filename
            .as_deref()
            .and_then(|stem| version_base(stem, "live"))
            .map(str::to_owned)
            .or(local.filename);
        let title_key = song_key(&title);
        let mut exact = Vec::new();
        for (row, claim) in &rows {
            if !claim["disambiguation"]
                .as_str()
                .is_some_and(live_disambiguation)
                || row.media_type.is_none()
                || row.disc_number.is_none()
                || row.track_number.is_none()
                || row.musicbrainz_track_id.as_ref().is_none()
                || local
                    .musicbrainz_track_id
                    .as_ref()
                    .is_some_and(|id| row.musicbrainz_track_id.as_ref() != Some(id))
                || !row_credit_matches(claim, &names)
            {
                continue;
            }
            let uncaption = |field: &str| {
                let text = claim[field].as_str()?;
                Some(version_base(text, "live").unwrap_or(text).to_owned())
            };
            let Some((title, recording_title)) =
                uncaption("title").zip(uncaption("recordingTitle"))
            else {
                continue;
            };
            if title_key != song_key(&title) || title_key != song_key(&recording_title) {
                continue;
            }
            let mut comparable = row.clone();
            comparable.title = Some(title);
            comparable.match_titles = vec![recording_title];
            if choice::pair(&local, &comparable) {
                exact.push((row, claim));
            } else {
                cut_leads.push(occurrence(index, row, claim));
            }
        }
        if let [(row, claim)] = exact.as_slice() {
            tracks.push(occurrence(index, row, claim));
        }
    }
    (!tracks.is_empty() || !cut_leads.is_empty()).then(|| {
        json!({"provider":"musicbrainz","releaseId":id,"program":program,"performer":credit.join(" & "),
            "date":date,"year":&date[..4],"tracks":tracks,"cutLeads":cut_leads,
            "scope":"live_occurrence_estimate_only"})
    })
}

fn valid_browse(body: &Value) -> bool {
    body["releases"].as_array().is_some_and(|rows| {
        rows.len() <= 40
            && body["release-offset"] == 0
            && body["release-count"]
                .as_u64()
                .is_some_and(|n| n >= rows.len() as u64)
            && rows.iter().all(|r| {
                r["id"]
                    .as_str()
                    .is_some_and(|id| id.parse::<uuid::Uuid>().is_ok())
            })
    })
}

pub(super) async fn gather(
    request: &LookupRequest,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
    retry: Option<crate::state::providers::ProviderRetryContext>,
) -> Value {
    let mut client = MusicBrainzClient::at(
        services.providers.http(),
        services.providers.musicbrainz_base(),
    );
    if let Some(retry) = retry {
        client = client.with_retry_context(retry);
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(35);
    let mut attempts = Vec::new();
    let mut contexts = Vec::new();
    let mut releases = BTreeSet::new();
    let mut seeds = BTreeSet::new();
    // Completed tracks can identify a program for other missing recordings.
    for (seed_index, track) in request.tracks.iter().enumerate() {
        if cancelled.load(Ordering::Acquire) || seeds.len() >= 2 {
            break;
        }
        let Some(id) = track
            .musicbrainz_track_id
            .as_deref()
            .filter(|id| id.parse::<uuid::Uuid>().is_ok())
        else {
            continue;
        };
        if local_credit(&canonical(track)).is_none() || !seeds.insert(id.to_owned()) {
            continue;
        }
        let Some(source) = track.source.as_ref() else {
            continue;
        };
        if RecordingSource::capture(&source.path).ok().as_ref() != Some(source) {
            continue;
        }
        let browse = if let Some(value) = services
            .cache
            .release_detail("recording-program-browse-v1", id)
        {
            Ok(value)
        } else {
            match tokio::time::timeout_at(
                deadline,
                client.release_evidence_json(
                    None,
                    &[
                        ("recording", id.into()),
                        ("fmt", "json".into()),
                        ("limit", "40".into()),
                        ("inc", "media".into()),
                    ],
                ),
            )
            .await
            {
                Ok(Ok(value)) => {
                    if valid_browse(&value) {
                        let _ = services.cache.set_release_detail(
                            "recording-program-browse-v1",
                            id,
                            &value,
                        );
                    }
                    Ok(value)
                }
                Ok(Err(reason)) => Err(reason),
                Err(_) => Err("deadline".into()),
            }
        };
        let body = match browse {
            Ok(body) if valid_browse(&body) => body,
            Ok(_) => {
                attempts.push(
                    json!({"recordingId":id,"status":"unavailable","reason":"invalid_browse_data"}),
                );
                continue;
            }
            Err(reason) => {
                attempts.push(json!({"recordingId":id,"status":"unavailable","reason":reason}));
                continue;
            }
        };
        let mut hits = body["releases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["status"] == "Official")
            .filter_map(|r| {
                Some((
                    safe_text(r["date"].as_str())?.to_owned(),
                    r["id"].as_str()?.parse::<uuid::Uuid>().ok()?,
                ))
            })
            .collect::<Vec<_>>();
        hits.sort();
        hits.dedup();
        attempts.push(json!({"recordingId":id,"status":"available","complete":body["release-offset"]==0&&body["release-count"].as_u64()==Some(body["releases"].as_array().map_or(0,Vec::len)as u64),"releases":hits.len()}));
        for (_, release) in hits {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            let release = release.to_string();
            let cached = services
                .cache
                .release_detail("recording-program-release-v1", &release)
                .filter(|value| complete_detail(&release, value).is_some());
            if releases.contains(&release) && cached.is_none() {
                continue;
            }
            if !releases.contains(&release) && releases.len() >= 3 {
                continue;
            }
            releases.insert(release.clone());
            let body = if let Some(value) = cached {
                Ok(value)
            } else {
                match tokio::time::timeout_at(
                    deadline,
                    client.release_evidence_json(
                        release.parse().ok(),
                        &[
                            ("fmt", "json".into()),
                            ("inc", "recordings+artist-credits+release-groups".into()),
                        ],
                    ),
                )
                .await
                {
                    Ok(Ok(value)) if complete_detail(&release, &value).is_some() => {
                        let _ = services.cache.set_release_detail(
                            "recording-program-release-v1",
                            &release,
                            &value,
                        );
                        Ok(value)
                    }
                    Ok(Ok(_)) => Err("invalid_or_incomplete_release_detail".into()),
                    Ok(Err(reason)) => Err(reason),
                    Err(_) => Err("deadline".into()),
                }
            };
            match body {
                Ok(body) => {
                    if RecordingSource::capture(&source.path).ok().as_ref() != Some(source) {
                        attempts.push(json!({"releaseId":release,"status":"source_changed"}));
                        continue;
                    }
                    let mut context = project(&release, &body, request).filter(|c| {
                        c["tracks"].as_array().is_some_and(|rows| {
                            rows.iter()
                                .any(|r| r["recordingId"] == id && r["track"] == seed_index)
                        })
                    });
                    if let Some(c) = context.as_mut() {
                        c["tracks"].as_array_mut().unwrap().retain(|row| {
                            row["track"]
                                .as_u64()
                                .and_then(|i| request.tracks.get(i as usize))
                                .and_then(|t| t.source.as_ref())
                                .is_some_and(|source| {
                                    RecordingSource::capture(&source.path).ok().as_ref()
                                        == Some(source)
                                })
                        });
                        let allowed_year = c["year"].as_str().unwrap().to_owned();
                        let date = c["date"].clone();
                        for row in c["tracks"].as_array_mut().unwrap() {
                            let index = row["track"].as_u64().unwrap() as usize;
                            let source = request.tracks[index].source.as_ref().unwrap();
                            let evidence = json!({"provider":"musicbrainz","releaseId":release,
                                "medium":row["catalogOccurrence"]["medium"],
                                "position":row["catalogOccurrence"]["position"],"date":date});
                            bind_year_context(row, source, &allowed_year, OrdinaryYearKind::RecordingProgram,
                                evidence, json!({"releaseDetail":body,"recordingId":row["recordingId"]}), services.cache);
                        }
                        if c["tracks"].as_array().is_some_and(|v| !v.is_empty()) {
                            if !contexts
                                .iter()
                                .any(|old: &Value| old["releaseId"] == c["releaseId"])
                            {
                                contexts.push(c.clone());
                            }
                        } else {
                            context = None;
                        }
                    }
                    attempts.push(json!({"releaseId":release,"status":if context.is_some(){"context_found"}else{"no_compatible_dated_context"}}));
                }
                Err(reason) => attempts
                    .push(json!({"releaseId":release,"status":"unavailable","reason":reason})),
            }
        }
    }
    json!({"contexts":contexts,"attempts":attempts,"scope":"bounded_not_exhaustive","recordingLimit":2,"releaseLimit":3})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_event_caption_must_not_erase_an_arrangement_or_guest() {
        assert!(live_disambiguation("live, 2009-08-02: Encore Theatre"));
        assert!(live_disambiguation("live"));
        for detail in [
            "live, 2009-08-02: solo",
            "live, 2009-08-02: duet",
            "live, 2009-08-02: featuring Guest",
            "live, 2009-08-02: a cappella",
        ] {
            assert!(
                !live_disambiguation(detail),
                "a live metadata caption must preserve the version or billed credit: {detail}"
            );
        }
    }
    fn release() -> Value {
        serde_json::from_str(include_str!(
            "../../../test/fixtures/tauri/album-context/recording-program.json"
        ))
        .unwrap()
    }
    fn track(title: &str, length: f64, id: Option<&str>) -> TrackCandidate {
        TrackCandidate {
            title: Some(title.into()),
            artist: Some("Beyoncé".into()),
            filename: Some(format!("Beyoncé-{title}")),
            length: Some(length),
            musicbrainz_track_id: id.map(str::to_owned),
            ..Default::default()
        }
    }
    #[test]
    fn a_recording_program_dates_other_compatible_files_without_borrowing_group_date() {
        let body = release();
        let id = body["id"].as_str().unwrap();
        let request = LookupRequest {
            tracks: vec![
                track(
                    "Crazy in Love (instrumental)",
                    412.343,
                    Some("0895e4e6-382b-40f4-a0b6-eec9e85aea91"),
                ),
                track("Scared Of Lonely (Instrumental)", 246.727, None),
                track("Crazy in Love (live)", 412.343, None),
            ],
            ..Default::default()
        };
        let context=project(id,&body,&request).expect("a complete official release can provide context for compatible recordings across local album labels");
        assert_eq!(context["year"],"2010","use the individual instrumental issue, not the inherited 2009 vocal release-group date");
        assert_eq!(
            context["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["track"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert!(
            context["tracks"][0].get("position").is_none(),
            "program context never invents source-medium or position evidence"
        );
    }
    #[test]
    fn recording_context_keeps_versions_credits_ids_completeness_and_duration() {
        let body = release();
        let id = body["id"].as_str().unwrap();
        for mut local in [
            track(
                "Hello (instrumental)",
                226.56,
                Some("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"),
            ),
            track("Hello (live)", 226.56, None),
            track("Hello (instrumental)", 240.0, None),
        ] {
            let request = LookupRequest {
                tracks: vec![local.clone()],
                ..Default::default()
            };
            assert!(project(id, &body, &request).is_none());
            local.artist = Some("Unrelated Artist".into());
            assert!(project(
                id,
                &body,
                &LookupRequest {
                    tracks: vec![local],
                    ..Default::default()
                }
            )
            .is_none());
        }
        let request = LookupRequest {
            tracks: vec![track("Hello (instrumental)", 226.56, None)],
            ..Default::default()
        };
        let mut partial = body.clone();
        partial["media"][0]["track-count"] = json!(20);
        assert!(project(id, &partial, &request).is_none());
        assert!(project("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", &body, &request).is_none());
        let mut invalid_date = body.clone();
        invalid_date["date"] = json!("2010-02-31");
        assert!(project(id, &invalid_date, &request).is_none());
        assert!(!valid_browse(
            &json!({"error":"not an absence of releases"})
        ));
    }
    #[test]
    fn program_context_cannot_drop_a_guest_or_a_captured_recording_identity() {
        let body = release();
        let id = body["id"].as_str().unwrap();
        let request = LookupRequest {
            tracks: vec![track("Hello (instrumental)", 226.56, None)],
            ..Default::default()
        };
        for alteration in [
            "absent_credits",
            "track_guest",
            "title_guest",
            "recording_guest",
            "absent_id",
        ] {
            let mut changed = body.clone();
            let row = changed["media"][0]["tracks"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|r| {
                    r["title"]
                        .as_str()
                        .unwrap()
                        .to_lowercase()
                        .starts_with("hello")
                })
                .unwrap();
            match alteration {
                "absent_credits" => {
                    row["artist-credit"] = json!([]);
                    row["recording"]["artist-credit"] = json!([]);
                }
                "track_guest" => {
                    row["artist-credit"] = json!([{"name":"Beyoncé"},{"name":"Guest"}])
                }
                "title_guest" => row["title"] = json!("Hello (instrumental) (feat. Guest)"),
                "recording_guest" => {
                    row["recording"]["title"] = json!("Hello (instrumental) (feat. Guest)")
                }
                _ => row["recording"]["id"] = Value::Null,
            }
            let mut local = request.clone();
            if alteration == "absent_id" {
                local.tracks[0].musicbrainz_track_id =
                    Some("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into());
            }
            assert!(
                project(id, &changed, &local).is_none(),
                "{alteration} must not become a compatible solo programme"
            );
        }
    }
    #[test]
    fn an_unattributed_filename_is_not_a_conflicting_named_performer() {
        let mut local = track(
            "Irreplaceable (instrumental)",
            311.876,
            Some("942ada03-d796-4691-868e-9a2b55a6e149"),
        );
        local.filename = Some("Unknown Singer-Irreplaceable (instrumental)".into());
        assert_eq!(
            canonical(&local).filename.as_deref(),
            Some("Irreplaceable (instrumental)")
        );
        local.filename = Some("Other Performer-Irreplaceable (instrumental)".into());
        assert!(field_sources::licensed_context::local_credit(&canonical(&local)).is_none());
        let mut duplicate = track(
            "That's Why You Are Beautiful (Instrumental) - instrumental",
            190.798,
            None,
        );
        assert_eq!(
            canonical(&duplicate).title.as_deref(),
            Some("That's Why You Are Beautiful (Instrumental)")
        );
        assert_eq!(
            redundant_suffix("İstanbul (Live) - live"),
            "İstanbul (Live)"
        );
        duplicate.filename =
            Some("Beyoncé-That's Why You're Beautiful (Instrumental) - instrumental".into());
        assert!(
            field_sources::licensed_context::local_credit(&canonical(&duplicate)).is_none(),
            "unrelated title words cannot be normalized into the claimed recording"
        );
    }
    #[test]
    fn captured_recording_id_can_resolve_latin_accent_spelling_in_a_filename() {
        let body = release();
        let id = body["id"].as_str().unwrap();
        let mut local = track(
            "Deja Vu (instrumental)",
            210.651,
            Some("14fcdfb5-e640-49c1-9699-8c539b3f6e72"),
        );
        local.filename = Some("Beyoncé-Déjà Vu (Instrumental)".into());
        let req = |t| LookupRequest {
            tracks: vec![t],
            ..Default::default()
        };
        assert!(project(id,&body,&req(local.clone())).is_some(),"the exact captured recording and complete matching credits corroborate the Latin spelling variant");
        local.musicbrainz_track_id = None;
        assert!(
            project(id, &body, &req(local.clone())).is_none(),
            "without the independent recording identity retain the stricter filename guard"
        );
        local.musicbrainz_track_id = Some("14fcdfb5-e640-49c1-9699-8c539b3f6e72".into());
        local.filename = Some("Other Performer-Déjà Vu (Instrumental)".into());
        assert!(
            project(id, &body, &req(local.clone())).is_none(),
            "accents cannot erase a named performer conflict"
        );
        local.filename = Some("Beyoncé-Déjà Vu (live)".into());
        assert!(
            project(id, &body, &req(local)).is_none(),
            "recording IDs never erase a version conflict"
        );
    }
}

#[cfg(test)]
mod acquisition_tests {
    use super::*;
    #[tokio::test]
    async fn invalid_detail_is_unavailable_and_does_not_poison_recovery() {
        use std::sync::{atomic::AtomicUsize, Arc};
        for malformed in ["incomplete", "invalid_date", "missing_credit", "transient"] {
            let body: Value = serde_json::from_str(include_str!(
                "../../../test/fixtures/tauri/album-context/recording-program.json"
            ))
            .unwrap();
            let release_id = body["id"].as_str().unwrap().to_owned();
            let recording_id = "0895e4e6-382b-40f4-a0b6-eec9e85aea91";
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            let mut invalid = body.clone();
            match malformed {
                "invalid_date" => invalid["date"] = json!("2010-02-31"),
                "missing_credit" => invalid["artist-credit"] = Value::Null,
                _ => invalid = json!({"error":"incomplete detail response"}),
            }
            let (base, stop, server) =
                crate::commands::auto_tag::collection_tests::review_fixture_server(move |_| {
                    let first = seen.fetch_add(1, Ordering::SeqCst) == 0;
                    if first && malformed == "transient" {
                        return ("503 Service Unavailable".into(), "busy".into());
                    }
                    let value = if first { invalid.clone() } else { body.clone() };
                    ("200 OK".into(), value.to_string())
                });
            let root = crate::commands::auto_tag::tests::temp_root();
            let providers = ProviderState::at(
                ProviderState::new().http(),
                &format!("{base}/mb"),
                &format!("{base}/dg"),
            );
            let cache = CacheState::new_in(root.join("cache"));
            assert!(cache.initialize(None));
            cache.set_release_detail("recording-program-browse-v1", recording_id,
            &json!({"release-count":1,"release-offset":0,"releases":[{"id":release_id,"date":"2010-09-28","status":"Official"}]})).unwrap();
            let queue = WriteQueue::default();
            let path = root.join("source.bin");
            std::fs::write(&path, b"unchanged").unwrap();
            let mut request = LookupRequest {
                tracks: vec![TrackCandidate {
                    title: Some("Crazy in Love (instrumental)".into()),
                    artist: Some("Beyoncé".into()),
                    filename: Some("Beyoncé-Crazy in Love (instrumental)".into()),
                    length: Some(412.343),
                    musicbrainz_track_id: Some(recording_id.into()),
                    source: Some(RecordingSource::capture(&path).unwrap()),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let other_id = "ffffffff-ffff-4fff-8fff-ffffffffffff";
            cache.set_release_detail("recording-program-browse-v1",other_id,
                &json!({"release-count":1,"release-offset":0,"releases":[{"id":release_id,"date":"2010-09-28","status":"Official"}]})).unwrap();
            let mut sibling = request.tracks[0].clone();
            sibling.musicbrainz_track_id = Some(other_id.into());
            request.tracks.push(sibling);
            let aliases = root.join("aliases.json");
            let services = AutoTagServices {
                providers: &providers,
                cache: &cache,
                queue: &queue,
                alias_file: &aliases,
            };
            let cancellation = std::sync::Arc::new(AtomicBool::new(false));
            let retry = (malformed == "transient")
                .then(|| AutoTagRetryContexts::new(cancellation.clone()).musicbrainz);
            let failed = gather(&request, &services, &cancellation, retry).await;
            if malformed == "transient" {
                assert_eq!(failed["contexts"][0]["year"],"2010","reuse the ordinary provider retry policy instead of passing a transient absence to the model");
                drop(stop);
                server.join().unwrap();
                assert_eq!(calls.load(Ordering::SeqCst),2,"one bounded native retry should recover the release, independent of model work");
                continue;
            }
            assert_eq!(
                failed["attempts"][1]["status"], "unavailable",
                "invalid provider data is not evidence of an absent recording"
            );
            assert!(
                cache
                    .release_detail("recording-program-release-v1", &release_id)
                    .is_none(),
                "only validated complete details may be reused"
            );
            let recovered = gather(&request, &services, &AtomicBool::new(false), None).await;
            assert_eq!(recovered["contexts"][0]["year"], "2010");
            drop(stop);
            server.join().unwrap();
            assert_eq!(
                calls.load(Ordering::SeqCst),
                2,
                "the malformed success response must not suppress a later valid lookup"
            );
        }
    }
    #[tokio::test]
    async fn one_recording_browse_fetches_and_reuses_one_complete_program() {
        use std::sync::{atomic::AtomicUsize, Arc};
        let body: Value = serde_json::from_str(include_str!(
            "../../../test/fixtures/tauri/album-context/recording-program.json"
        ))
        .unwrap();
        let other_id = body["media"][0]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["title"].as_str().unwrap().starts_with("Scared"))
            .unwrap()["recording"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let (base, stop, server) =
            crate::commands::auto_tag::collection_tests::review_fixture_server(move |path| {
                seen.fetch_add(1, Ordering::SeqCst);
                let response = if path.contains("recording=") {
                    json!({"release-count":1,"release-offset":0,"releases":[{"id":body["id"],"date":body["date"],"status":"Official"}]})
                } else {
                    body.clone()
                };
                ("200 OK".into(), response.to_string())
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
        let mut tracks = Vec::new();
        for (title, seconds, id) in [
            (
                "Crazy in Love (instrumental)",
                412.343,
                Some("0895e4e6-382b-40f4-a0b6-eec9e85aea91"),
            ),
            ("Scared Of Lonely (Instrumental)", 246.727, None),
        ] {
            let path = root.join(format!("{}.bin", tracks.len()));
            std::fs::write(&path, b"unchanged source binding").unwrap();
            tracks.push(TrackCandidate {
                title: Some(title.into()),
                artist: Some("Beyoncé".into()),
                filename: Some(format!("Beyoncé-{title}")),
                length: Some(seconds),
                musicbrainz_track_id: id.map(str::to_owned),
                source: Some(RecordingSource::capture(&path).unwrap()),
                ..Default::default()
            });
        }
        let request = LookupRequest {
            tracks,
            ..Default::default()
        };
        let aliases = root.join("aliases.json");
        let services = AutoTagServices {
            providers: &providers,
            cache: &cache,
            queue: &queue,
            alias_file: &aliases,
        };
        for _ in 0..2 {
            let response = gather(&request, &services, &AtomicBool::new(false), None).await;
            assert_eq!(response["contexts"][0]["year"], "2010");
            assert_eq!(
                response["contexts"][0]["tracks"].as_array().unwrap().len(),
                2
            );
        }
        let mut mismatched_seed = request.clone();
        mismatched_seed.tracks[1] = mismatched_seed.tracks[0].clone();
        mismatched_seed.tracks[1].musicbrainz_track_id = None;
        mismatched_seed.tracks[0].title = Some("Different song (instrumental)".into());
        mismatched_seed.tracks[0].filename = Some("Beyoncé-Different song (instrumental)".into());
        let rejected = gather(&mismatched_seed, &services, &AtomicBool::new(false), None).await;
        assert!(
            rejected["contexts"].as_array().unwrap().is_empty(),
            "a sibling without the captured ID cannot stand in for the mismatched seed file"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "bound programs are deduplicated and reused; do not search every local file again"
        );
        let mut recovered = request.clone();
        recovered.tracks[0].title = mismatched_seed.tracks[0].title.clone();
        recovered.tracks[0].filename = mismatched_seed.tracks[0].filename.clone();
        recovered.tracks[1].musicbrainz_track_id = Some(other_id);
        let response = gather(&recovered, &services, &AtomicBool::new(false), None).await;
        assert_eq!(
            response["contexts"][0]["year"], "2010",
            "a failed first seed must not suppress the same programme when a second seed binds it"
        );
        drop(stop);
        server.join().unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "the second seed browses once and reuses the validated release detail"
        );
    }
}
