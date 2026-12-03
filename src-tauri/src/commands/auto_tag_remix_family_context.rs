//! Dated generic-remix collaboration families, never audio identity or edition facts.
use super::*;

#[cfg(test)]
tokio::task_local! { pub(super) static DISABLED: bool; }

fn base(title: &str) -> Option<&str> {
    recording_program::version_base(title, "remix")
}
fn remote_base(title: &str) -> Option<&str> {
    let lower = title.to_ascii_lowercase();
    let title = [" (main)", " (clean)", " (explicit)"]
        .into_iter()
        .find_map(|suffix| {
            lower
                .strip_suffix(suffix)
                .map(|prefix| title[..prefix.len()].trim_end())
        })
        .unwrap_or(title);
    base(title)
}
fn credits(row: &Value) -> Option<Vec<String>> {
    let names = row["artist-credit"]
        .as_array()?
        .iter()
        .map(|credit| {
            safe_text(
                credit["name"]
                    .as_str()
                    .or_else(|| credit["artist"]["name"].as_str()),
            )
            .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()?;
    (1..=8).contains(&names.len()).then_some(names)
}
fn compatible(local: &TrackCandidate, row: &Value, names: &[String]) -> bool {
    let Some((left, right)) = local
        .title
        .as_deref()
        .and_then(base)
        .zip(safe_text(row["title"].as_str()).and_then(remote_base))
    else {
        return false;
    };
    let Some((a, b)) = local
        .length
        .zip(row["length"].as_f64().map(|ms| ms / 1000.0))
    else {
        return false;
    };
    row["video"] != true
        && a.is_finite()
        && b.is_finite()
        && a > 0.0
        && b > 0.0
        && (a - b).abs() <= 1.0
        && choice::song_key(left) == choice::song_key(right)
        && row["disambiguation"].as_str().is_none_or(|s| {
            s.trim().is_empty()
                || ["main", "clean", "explicit"].contains(&s.to_ascii_lowercase().as_str())
        })
        && credits(row).is_some_and(|remote| {
            remote.len() == names.len()
                && remote
                    .iter()
                    .zip(names)
                    .all(|(a, b)| exact_artist_identity(a, b))
        })
}
fn dated_year(date: &str) -> Option<&str> {
    let year = date.get(..4)?;
    if !year.bytes().all(|b| b.is_ascii_digit())
        || !(1900..=time::OffsetDateTime::now_utc().year()).contains(&year.parse::<i32>().ok()?)
    {
        return None;
    }
    let full = match date.len() {
        4 => return Some(year),
        7 => format!("{date}-01"),
        10 => date.into(),
        _ => return None,
    };
    time::Date::parse(
        &full,
        &time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?,
    )
    .ok()?;
    Some(year)
}
fn summary(row: &Value) -> Value {
    json!({"recordingId":row["id"].as_str().filter(|id|id.parse::<uuid::Uuid>().is_ok()),"title":safe_text(row["title"].as_str()),"seconds":row["length"].as_f64().map(|ms|ms/1000.0),
        "firstReleaseDate":safe_text(row["first-release-date"].as_str()),"credits":credits(row),
        "releaseIds":row["releases"].as_array().into_iter().flatten().filter_map(|r|r["id"].as_str().filter(|id|id.parse::<uuid::Uuid>().is_ok())).take(10).collect::<Vec<_>>(),
        "scope":"catalogue_family_hypothesis_not_local_audio_identity"})
}
fn occurrences(
    local: &TrackCandidate,
    names: &[String],
    id: &str,
    body: &Value,
    hypotheses: &[Value],
) -> Option<Vec<Value>> {
    if body["id"] != id || !matches!(body["status"].as_str(), Some("Official" | "Promotion")) {
        return None;
    }
    dated_year(body["date"].as_str()?)?;
    safe_text(body["title"].as_str())?;
    supplied_rows(body, true)?;
    let mut matches = Vec::new();
    for medium in body["media"].as_array()? {
        if medium.get("track-offset").is_some_and(|offset| offset != 0) {
            return None;
        }
        if crate::state::providers::is_video_medium(medium["format"].as_str()) {
            continue;
        }
        for row in medium["tracks"].as_array()? {
            let recording = &row["recording"];
            let Some(hypothesis) = hypotheses.iter().find(|h| h["id"] == recording["id"]) else {
                continue;
            };
            if !compatible(local, recording, names) {
                continue;
            }
            // Both track and recording claims must retain the complete credits and remix role.
            let mut track = row.clone();
            if track["artist-credit"].is_null() {
                track["artist-credit"] = recording["artist-credit"].clone();
            }
            if !compatible(local, &track, names) {
                continue;
            }
            matches.push(json!({"recordingId":recording["id"],"title":row["title"],"seconds":row["length"].as_f64().map(|ms|ms/1000.0),
                "medium":medium["position"],"position":row["position"],"format":medium["format"],
                "hypothesis":summary(hypothesis)}));
        }
    }
    (!matches.is_empty()).then_some(matches)
}
fn has_context(value: &Value, source: &RecordingSource) -> bool {
    match value {
        Value::Array(rows) => rows.iter().any(|row| has_context(row, source)),
        Value::Object(fields) => {
            (fields.get("nativeYearReceipt").is_some()
                && fields.get("inputSource") == Some(&json!(source)))
                || fields.values().any(|child| has_context(child, source))
        }
        _ => false,
    }
}

pub(super) async fn gather(
    groups: &[Group],
    request: &LookupRequest,
    diagnostics: &[Value],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
    retry: Option<ProviderRetryContext>,
) -> Value {
    #[cfg(test)]
    if DISABLED.try_with(|disabled| *disabled).unwrap_or(false) {
        return json!({"contexts":[],"attempts":[]});
    }
    let mut attempts = Vec::new();
    let mut contexts = Vec::new();
    let target = groups
        .iter()
        .flat_map(|g| &g.tracks)
        .zip(&request.tracks)
        .enumerate()
        .find_map(|(index, (track, local))| {
            let source = local.source.as_ref()?;
            let names = field_sources::licensed_context::local_credit(local)?;
            (!Field::Year.present(&track.data)
                && local.musicbrainz_track_id.is_none()
                && base(local.title.as_deref()?).is_some()
                && (2..=8).contains(&names.len())
                && local.length.is_some_and(|s| s.is_finite() && s > 0.0)
                && source == &track.bound
                && !diagnostics.iter().any(|d| has_context(d, source)))
            .then_some((index, local, names, source))
        });
    let Some((index, local, names, source)) = target else {
        return json!({"contexts":[],"attempts":[]});
    };
    if cancelled.load(Ordering::Acquire)
        || RecordingSource::capture(&source.path).ok().as_ref() != Some(source)
    {
        return json!({"contexts":[],"attempts":[{"provider":"musicbrainz","track":index,"status":"skipped","reason":"cancelled_or_source_changed"}]});
    }
    let mut client = MusicBrainzClient::at(
        services.providers.http(),
        services.providers.musicbrainz_base(),
    );
    if let Some(retry) = retry {
        client = client.with_retry_context(retry);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(35);
    let search = match tokio::time::timeout_at(
        deadline,
        client.discover_recordings_for_credits(
            &names,
            base(local.title.as_deref().unwrap()).unwrap(),
        ),
    )
    .await
    {
        Ok(Ok(search)) => search,
        result => {
            return json!({"contexts":[],"attempts":[{"provider":"musicbrainz","track":index,"status":"unavailable",
            "reason":match result {Ok(Err(reason))=>reason,_=>"deadline".into()}}]})
        }
    };
    let hypotheses = search["recordings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            row["id"]
                .as_str()
                .is_some_and(|id| id.parse::<uuid::Uuid>().is_ok())
                && compatible(local, row, &names)
        })
        .cloned()
        .collect::<Vec<_>>();
    let alternatives = hypotheses.iter().map(summary).collect::<Vec<_>>();
    let other_recordings=search["recordings"].as_array().unwrap().iter().filter(|row|!compatible(local,row,&names))
        .map(|row|json!({"recording":summary(row),"disposition":"incompatible_or_insufficient_credit_title_version_duration_metadata"})).collect::<Vec<_>>();
    attempts.push(json!({"provider":"musicbrainz","track":index,"status":if search["retainedSetComplete"]==true{"available"}else{"partial"},
        "compatibleFamilies":hypotheses.len(),"omittedResults":search["omittedResults"],"alternatives":alternatives,"otherRecordings":other_recordings}));
    let mut releases = hypotheses
        .iter()
        .flat_map(|row| row["releases"].as_array().into_iter().flatten())
        .filter_map(|r| {
            if !matches!(r["status"].as_str(), Some("Official" | "Promotion")) {
                return None;
            }
            Some((
                dated_year(r["date"].as_str()?)?.to_owned(),
                r["id"].as_str()?.parse::<uuid::Uuid>().ok()?,
            ))
        })
        .collect::<Vec<_>>();
    releases.sort();
    let mut seen_releases = BTreeSet::new();
    releases.retain(|(_, id)| seen_releases.insert(*id));
    let omitted = releases.len().saturating_sub(2);
    for (_, release) in releases.into_iter().take(2) {
        if cancelled.load(Ordering::Acquire) {
            attempts.push(json!({"provider":"musicbrainz","track":index,"status":"cancelled"}));
            break;
        }
        let detail = match tokio::time::timeout_at(
            deadline,
            client.release_evidence_document(release),
        )
        .await
        {
            Ok(Ok(body)) => body,
            result => {
                attempts.push(json!({"provider":"musicbrainz","track":index,"releaseId":release.to_string(),"status":"unavailable",
                "reason":match result {Ok(Err(reason))=>reason,_=>"deadline".into()}}));
                continue;
            }
        };
        let body = &detail["document"];
        let id = release.to_string();
        let Some(rows) = occurrences(local, &names, &id, body, &hypotheses) else {
            attempts.push(json!({"provider":"musicbrainz","track":index,"releaseId":release.to_string(),"status":"no_compatible_dated_context"}));
            continue;
        };
        let year = dated_year(body["date"].as_str().unwrap()).unwrap();
        let public_source = json!({"provider":"musicbrainz","releaseId":release.to_string(),"program":body["title"],"date":body["date"],"releaseStatus":body["status"],
            "familyScope":"documented_remix_family_circulation_not_exact_cut_audio_identity_or_original_pressing",
            "occurrences":rows,"alternatives":alternatives,"otherRecordings":other_recordings,"authorityCount":1,"searchComplete":search["retainedSetComplete"]});
        let mut context = public_source.clone();
        context["track"] = json!(index);
        context["year"] = json!(year);
        let bound = bind_year_context(
            &mut context,
            source,
            year,
            OrdinaryYearKind::CirculationRecording,
            public_source,
            json!({"recordingSearch":search,"releaseDocument":detail}),
            services.cache,
        );
        attempts.push(json!({"provider":"musicbrainz","track":index,"releaseId":release.to_string(),"status":if bound{"context_found"}else{"source_changed_or_receipt_failed"}}));
        if bound {
            contexts.push(context);
        }
    }
    json!({"contexts":contexts,"attempts":attempts,"recordingSearchLimit":1,"releaseLimit":2,"omittedReleases":omitted,"scope":"bounded_not_exhaustive"})
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::remix_family_tests::{detail, search};
    use super::*;
    const RELEASE: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    fn local() -> TrackCandidate {
        TrackCandidate {
            title: Some("Glass Harbour (Remix)".into()),
            artist: Some("Arlen Lake & Mira Vale".into()),
            artists: vec!["Arlen Lake".into(), "Mira Vale".into()],
            filename: Some("Arlen Lake & Mira Vale-Glass Harbour (Remix)".into()),
            length: Some(4.167),
            ..Default::default()
        }
    }
    #[test]
    fn remix_family_metadata_keeps_main_clean_and_later_hypotheses_without_binding_a_cut() {
        let local = local();
        let names = field_sources::licensed_context::local_credit(&local).unwrap();
        let rows = search()["recordings"].as_array().unwrap().clone();
        assert_eq!(
            rows.iter()
                .filter(|r| compatible(&local, r, &names))
                .count(),
            3
        );
        let matched = occurrences(&local, &names, RELEASE, &detail(), &rows).unwrap();
        assert_eq!(
            matched.len(),
            2,
            "multiple main/clean occurrences support only their shared family circulation"
        );
        assert!(summary(&rows[2]).to_string().contains("2019"));
        for caption in [
            "Glass Harbour",
            "Glass Harbour (Club Remix)",
            "Glass Harbour (Remix) (radio edit)",
        ] {
            let mut changed = rows[0].clone();
            changed["title"] = json!(caption);
            assert!(!compatible(&local, &changed, &names), "{caption}");
        }
    }
    #[test]
    fn remix_family_metadata_cannot_hide_credit_version_duration_or_detail_failures() {
        let local = local();
        let names = field_sources::licensed_context::local_credit(&local).unwrap();
        let rows = search()["recordings"].as_array().unwrap().clone();
        for change in [
            "solo",
            "guest",
            "order",
            "duration",
            "missing-duration",
            "named-edit",
            "disambiguation",
            "video",
        ] {
            let mut row = rows[0].clone();
            match change {
                "solo" => row["artist-credit"] = json!([{"name":"Arlen Lake"}]),
                "guest" => row["artist-credit"][1]["name"] = json!("Someone Else"),
                "order" => row["artist-credit"].as_array_mut().unwrap().reverse(),
                "duration" => row["length"] = json!(6500),
                "missing-duration" => row["length"] = Value::Null,
                "named-edit" => row["title"] = json!("Glass Harbour (Night Pool remix)"),
                "video" => row["video"] = json!(true),
                _ => row["disambiguation"] = json!("part of a DJ mix"),
            }
            assert!(!compatible(&local, &row, &names), "{change}");
        }
        for change in [
            "foreign-id",
            "undated",
            "partial",
            "offset",
            "bootleg",
            "solo-track-credit",
        ] {
            let mut body = detail();
            match change {
                "foreign-id" => body["id"] = json!("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"),
                "undated" => body["date"] = Value::Null,
                "partial" => body["media"][0]["track-count"] = json!(3),
                "offset" => body["media"][0]["track-offset"] = json!(1),
                "bootleg" => body["status"] = json!("Bootleg"),
                _ => {
                    for row in body["media"][0]["tracks"].as_array_mut().unwrap() {
                        row["artist-credit"] = json!([{"name":"Arlen Lake"}]);
                    }
                }
            }
            assert!(
                occurrences(&local, &names, RELEASE, &body, &rows).is_none(),
                "{change}"
            );
        }
        let mut later = detail();
        later["date"] = json!("2019-03");
        assert!(occurrences(&local, &names, RELEASE, &later, &rows).is_some());
        assert_eq!(
            dated_year(later["date"].as_str().unwrap()),
            Some("2019"),
            "the detail supplies its actual year, never an expected development year"
        );
    }
    #[test]
    fn remix_family_existing_context_requires_the_exact_input_and_local_credits() {
        let root = super::super::super::tests::temp_root();
        let path = root.join("source.bin");
        std::fs::write(&path, b"source").unwrap();
        let bound = RecordingSource::capture(&path).unwrap();
        let own = json!({"program":{"localBindings":[{"inputSource":bound,"nativeYearReceipt":{"cacheKey":"native"}}]}});
        assert!(has_context(&own, &bound));
        let other = root.join("foreign.bin");
        std::fs::write(&other, b"foreign").unwrap();
        assert!(!has_context(
            &own,
            &RecordingSource::capture(&other).unwrap()
        ));
        let mut local = local();
        local.filename = Some("Arlen Lake & Another Guest-Glass Harbour (Remix)".into());
        assert!(field_sources::licensed_context::local_credit(&local).is_none());
        for date in ["2014-13", "2014-02-30", "1800", "2014stuff", ""] {
            assert!(dated_year(date).is_none());
        }
    }
}

#[cfg(all(test, unix))]
mod acquisition_tests {
    use super::super::remix_family_tests::{detail, search};
    use super::*;
    use crate::state::{providers::ProviderState, sqlite::CacheState};
    async fn fixture(mode: &str) -> Value {
        let root = super::super::super::tests::temp_root();
        let path = root.join("source.bin");
        std::fs::write(&path, b"unchanged audio fixture").unwrap();
        let bound = RecordingSource::capture(&path).unwrap();
        let mut data = crate::commands::tracks::unreadable_track_data(
            &path,
            0,
            "Glass Harbour (Remix)".into(),
        );
        data.year = None;
        let mut groups = vec![Group {
            path: root.clone(),
            tracks: vec![Track {
                bound: bound.clone(),
                data,
            }],
        }];
        let mut local = TrackCandidate {
            source: Some(bound),
            title: Some("Glass Harbour (Remix)".into()),
            artist: Some("Arlen Lake & Mira Vale".into()),
            artists: vec!["Arlen Lake".into(), "Mira Vale".into()],
            filename: Some("Arlen Lake & Mira Vale-Glass Harbour (Remix)".into()),
            length: Some(4.167),
            ..Default::default()
        };
        if mode == "no-target" {
            local.title = Some("Glass Harbour (Night Pool Remix)".into());
            local.filename = Some("Glass Harbour (Night Pool Remix)".into());
        }
        let mut request = LookupRequest {
            tracks: vec![local],
            ..Default::default()
        };
        let mode = mode.to_owned();
        let response_mode = mode.clone();
        let changed = path.clone();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = calls.clone();
        let (base, stop, server) =
            super::super::super::collection_tests::review_fixture_server(move |request| {
                observed.fetch_add(1, Ordering::SeqCst);
                if request.starts_with("GET /mb/recording?") {
                    if response_mode == "search-503" {
                        return ("503 Service Unavailable".into(), "busy".into());
                    }
                    let mut rows = search();
                    if response_mode == "partial" {
                        rows["count"] = json!(8);
                    }
                    if response_mode == "malformed" {
                        rows.as_object_mut().unwrap().remove("offset");
                    }
                    if response_mode == "changed" {
                        std::fs::write(&changed, b"changed source after acquisition").unwrap();
                    }
                    if response_mode == "earlier-unavailable" {
                        rows["recordings"][2]["releases"][0]["id"] =
                            json!("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee");
                        rows["recordings"][2]["releases"][0]["date"] = json!("2019");
                    }
                    if response_mode == "later-only" {
                        let mut row = rows["recordings"][2].clone();
                        row["releases"][0]["date"] = json!("2019");
                        rows["recordings"] = json!([row]);
                        rows["count"] = json!(1);
                    }
                    if response_mode == "undated-search" {
                        for row in rows["recordings"].as_array_mut().unwrap() {
                            row["releases"][0]["date"] = Value::Null;
                        }
                    }
                    return ("200 OK".into(), rows.to_string());
                }
                if response_mode == "earlier-unavailable"
                    && request.contains("/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa?")
                {
                    return (
                        "503 Service Unavailable".into(),
                        "busy earlier detail".into(),
                    );
                }
                if response_mode == "detail-503" {
                    return ("503 Service Unavailable".into(), "busy".into());
                }
                let mut body = detail();
                if response_mode == "undated-detail" {
                    body["date"] = Value::Null;
                }
                if response_mode == "later-only" || response_mode == "earlier-unavailable" {
                    if response_mode == "earlier-unavailable" {
                        body["id"] = json!("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee");
                    }
                    body["date"] = json!("2019");
                    body["media"][0]["track-count"] = json!(1);
                    let mut row = body["media"][0]["tracks"][0].clone();
                    row["recording"]["id"] = json!("dddddddd-dddd-4ddd-8ddd-dddddddddddd");
                    body["media"][0]["tracks"] = json!([row]);
                }
                ("200 OK".into(), body.to_string())
            });
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/dg"),
        );
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let queue = WriteQueue::default();
        let mut diagnostics = Vec::new();
        if mode == "covered-four" {
            for index in 0..4 {
                let path = root.join(format!("earlier-{index}.bin"));
                std::fs::write(&path, format!("earlier {index}")).unwrap();
                let source = RecordingSource::capture(&path).unwrap();
                let data = crate::commands::tracks::unreadable_track_data(
                    &path,
                    0,
                    "Glass Harbour (Remix)".into(),
                );
                let mut local = request.tracks[0].clone();
                local.source = Some(source.clone());
                groups[0].tracks.insert(
                    index,
                    Track {
                        bound: source.clone(),
                        data,
                    },
                );
                request.tracks.insert(index, local);
                let mut row = json!({"track":index,"year":"2001"});
                assert!(bind_year_context(
                    &mut row,
                    &source,
                    "2001",
                    OrdinaryYearKind::CirculationRecording,
                    json!({"provider":"independent earlier fixture"}),
                    json!({"existing":"native source-bound context"}),
                    &cache
                ));
                diagnostics.push(json!({"stage":"album_first_circulation_context","evidence":{"contexts":[row]}}));
            }
        }
        let result = gather(
            &groups,
            &request,
            &diagnostics,
            &AutoTagServices {
                providers: &providers,
                cache: &cache,
                queue: &queue,
                alias_file: &root.join("aliases"),
            },
            &AtomicBool::new(mode == "cancelled"),
            None,
        )
        .await;
        drop(stop);
        server.join().unwrap();
        if mode == "no-target" {
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert_eq!(result, json!({"contexts":[],"attempts":[]}));
        }
        result
    }
    #[tokio::test]
    async fn remix_family_acquisition_keeps_failures_partial_coverage_stale_inputs_and_later_dates_explicit(
    ) {
        for mode in [
            "search-503",
            "detail-503",
            "malformed",
            "undated-detail",
            "undated-search",
            "changed",
            "cancelled",
        ] {
            let evidence = fixture(mode).await;
            assert!(
                evidence["contexts"].as_array().unwrap().is_empty(),
                "{mode}: {evidence}"
            );
            assert!(
                !evidence["attempts"].as_array().unwrap().is_empty(),
                "{mode}: unavailable is not an absence of matches"
            );
            if mode.ends_with("503") {
                assert!(evidence.to_string().contains("http_503"));
            }
            if mode == "changed" {
                assert!(evidence.to_string().contains("source_changed"));
            }
        }
        let absent = fixture("no-target").await;
        assert_eq!(absent, json!({"contexts":[],"attempts":[]}));
        let covered = fixture("covered-four").await;
        assert_eq!(covered["contexts"][0]["track"],4,"already-contextualized earlier generic remixes must not starve the final uncovered track");
        let partial = fixture("partial").await;
        assert_eq!(partial["contexts"][0]["year"], "2014");
        assert_eq!(partial["contexts"][0]["searchComplete"], false);
        assert_eq!(partial["attempts"][0]["status"], "partial");
        let later = fixture("later-only").await;
        assert_eq!(later["contexts"][0]["year"], "2019");
        assert!(!later.to_string().contains("2014"));
        let incomplete = fixture("earlier-unavailable").await;
        assert_eq!(incomplete["contexts"].as_array().unwrap().len(), 1);
        assert_eq!(
            incomplete["contexts"][0]["year"], "2019",
            "only the actual dated detail may supply a reference year"
        );
        assert!(incomplete["contexts"][0]["alternatives"]
            .to_string()
            .contains("2014"));
        assert!(incomplete["attempts"].to_string().contains("http_503"));
        assert!(!incomplete["contexts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|context| context["year"] == "2014"));
    }
}
