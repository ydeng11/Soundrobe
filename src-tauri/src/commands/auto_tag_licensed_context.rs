//! Preview-bound catalog context for estimates; never a source-edition claim.
use super::*;
use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};

fn key(value: &str) -> String {
    crate::infra::text::comparison_text(value)
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn without_billing(value: &str) -> String {
    Regex::new(r"(?i)\s*[\[(](?:feat\.?|featuring|ft\.?)\s+[^\])]+[\])]")
        .unwrap()
        .replace_all(value, "")
        .into_owned()
}
fn single_version_base(title: &str) -> Option<&str> {
    static LABEL: OnceLock<Regex> = OnceLock::new();
    let label = LABEL.get_or_init(|| Regex::new(r"(?i)\s*(?:\(single version\)|\[single version\])$").unwrap());
    let base = title[..label.find(title)?.start()].trim();
    (!base.is_empty() && qualifiers(base).is_empty()).then_some(base)
}

// A duplicate-number suffix can be ignored for caption comparison only when the
// unsuffixed sibling independently identifies the same title and complete credit.
fn copy_caption<'a>(local: &'a TrackCandidate, siblings: &'a [TrackCandidate]) -> std::borrow::Cow<'a, TrackCandidate> {
    let Some(name) = local.filename.as_deref() else { return std::borrow::Cow::Borrowed(local); };
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if stem == name || name.len() - stem.len() > 2 || local.title.as_deref().is_none_or(|t| t.ends_with(|c: char| c.is_ascii_digit()))
        || !siblings.iter().any(|other| other.filename.as_deref() == Some(stem) && other.title == local.title
            && other.artist == local.artist && other.artists == local.artists && local_credit(other).is_some()) {
        return std::borrow::Cow::Borrowed(local);
    }
    let mut copy = local.clone();
    copy.filename = Some(stem.into());
    std::borrow::Cow::Owned(copy)
}

fn edit_base(value: &str) -> Option<String> {
    let edit = Regex::new(r"(?i)\s*[\[(](?:po clean edit|clean edit|radio edit)[\])]\s*$").unwrap();
    edit.is_match(value)
        .then(|| edit.replace(value, "").trim().to_owned())
}
// This role shares a backing production with a vocal catalog row; it does
// not establish the instrumental issue, date, or release positions.
pub(in super::super) fn backing_style_target(local: &TrackCandidate) -> bool {
    local.title.as_deref().and_then(backing_base).is_some()
}

fn backing_base(value: &str) -> Option<String> {
    static ROLE: OnceLock<Regex> = OnceLock::new();
    let role = ROLE.get_or_init(|| Regex::new(
        r"(?i)\s*[\[(](?:official\s+)?instrumental\s+with\s+(?:background|backing)\s+vocals[\])]\s*$").unwrap());
    let title = without_billing(value);
    role.is_match(&title).then(|| role.replace(&title, "").trim().to_owned()).filter(|base| !base.is_empty())
}

fn qualifiers(value: &str) -> Vec<String> {
    Regex::new(r"[\[(]([^\])]+)[\])]")
        .unwrap()
        .captures_iter(&without_billing(value))
        .map(|c| key(&c[1]))
        .collect()
}
fn metadata_text(value: &str) -> bool {
    super::super::album_first::safe_text(Some(value)).is_some()
}

fn billed_credit(mut names: Vec<String>, title: &str) -> Option<Vec<String>> {
    let billing = Regex::new(r"(?i)[\[(](?:feat\.?|featuring|ft\.?)\s+([^\])]+)[\])]").unwrap();
    let claims = billing.captures_iter(title).collect::<Vec<_>>();
    if claims.len() > 1 {
        return None;
    }
    if Regex::new(r"(?i)\b(?:feat\.?|featuring|ft\.?)\b")
        .unwrap()
        .is_match(&without_billing(title))
    {
        return None;
    }
    if let Some(claim) = claims.first() {
        if !metadata_text(&claim[1]) {
            return None;
        }
        for name in super::super::validated_recording_credit(Some(&claim[1]), &[])? {
            if names
                .first()
                .is_some_and(|primary| exact_artist_identity(primary, &name))
            {
                return None;
            }
            if !names
                .iter()
                .any(|known| exact_artist_identity(known, &name))
            {
                names.push(name);
            }
        }
    }
    Some(names)
}
pub(in super::super) fn local_credit(local: &TrackCandidate) -> Option<Vec<String>> {
    if !metadata_text(local.title.as_deref()?)
        || local.artist.as_deref().is_some_and(|s| !metadata_text(s))
        || local.artists.iter().any(|s| !metadata_text(s))
    {
        return None;
    }
    let names = super::super::validated_recording_credit(local.artist.as_deref(), &local.artists)?;
    let names = billed_credit(names, local.title.as_deref()?)?;
    if let Some(filename) = local.filename.as_deref() {
        if !metadata_text(filename) {
            return None;
        }
        let claimed = billed_credit(names.clone(), filename)?;
        if claimed.len() != names.len() {
            return None;
        }
        let title = key(&without_billing(local.title.as_deref()?));
        if title.is_empty() {
            return None;
        }
        let suffix = format!(" {title}");
        let captions = [key(&names[0]), key(&names.join(" & "))];
        let stem = without_billing(filename);
        let numbered = super::super::filename_track_title(&stem);
        // Only a recognized track-number decoration and captured performers
        // may precede the entire title. A suffix alone cannot identify a song.
        let matches = std::iter::once(stem.as_str())
            .chain(numbered.as_deref())
            .any(|candidate| {
                let normalized = key(candidate);
                normalized == title
                    || normalized
                        .strip_suffix(suffix.as_str())
                        .is_some_and(|prefix| {
                            captions.iter().any(|caption| prefix == caption.as_str())
                        })
            });
        if !matches {
            return None;
        }
    }
    Some(names)
}
fn compatible(local: &TrackCandidate, row: &AppleTrack) -> Option<&'static str> {
    compatible_scope(local, row, false)
}

fn compatible_scope(local: &TrackCandidate, row: &AppleTrack, backing_style: bool) -> Option<&'static str> {
    if ![
        row.track_name.as_str(),
        row.artist_name.as_str(),
        row.collection_name.as_str(),
    ]
    .into_iter()
    .all(metadata_text)
        || (!row.primary_genre_name.is_empty() && !metadata_text(&row.primary_genre_name))
        || year(&row.release_date).is_none()
    {
        return None;
    }
    if row.wrapper_type != "track"
        || row.kind != "song"
        || row.collection_id == 0
        || row.track_id == 0
    {
        return None;
    }
    let credits = local_credit(local)?;
    let remote = billed_credit(
        super::super::validated_recording_credit(Some(&row.artist_name), &[])?,
        &row.track_name,
    )?;
    if credits.len() != remote.len()
        || !credits
            .iter()
            .zip(&remote)
            .all(|(a, b)| exact_artist_identity(a, b))
    {
        return None;
    }
    let title = local.title.as_deref()?;
    let title = without_billing(title);
    if local.filename.as_deref().is_some_and(|name| {
        let labels = qualifiers(name);
        !labels.is_empty() && labels != qualifiers(&title)
    }) {
        return None;
    }
    let remote_title = without_billing(&row.track_name);
    let seconds = local.length?;
    let remote_seconds = row.track_time_millis / 1000.0;
    if !seconds.is_finite()
        || seconds <= 0.0
        || !remote_seconds.is_finite()
        || remote_seconds <= 0.0
        || seconds > 7200.0
        || remote_seconds > 7200.0
    {
        return None;
    }
    if single_version_base(&title).is_some_and(|base| key(base) == key(&remote_title))
        && qualifiers(&remote_title).is_empty() && (seconds - remote_seconds).abs() <= 1.5 {
        return Some("single_version_underlying_preview_match");
    }
    if key(&title) == key(&remote_title) && (seconds - remote_seconds).abs() <= 1.5 {
        if credits.len() > 1 && without_billing(&row.track_name) != row.track_name && qualifiers(&title).is_empty() {
            return Some("featured_recording_occurrence_preview_match");
        }
        return Some("named_version_preview_match");
    }
    // This tier dates a shared underlying recording, not the specific clean/promo cut.
    if edit_base(&title).is_some_and(|base| key(&base) == key(&remote_title))
        && qualifiers(&remote_title).is_empty()
        && (seconds - remote_seconds).abs() <= 2.0
    {
        return Some("underlying_recording_preview_match");
    }
    // An unlabeled shorter cut can share a recording, but cannot identify its
    // own issue date or edition. Only the unchanged strict audio gate can bind it.
    if key(&title) == key(&remote_title)
        && qualifiers(&title).is_empty()
        && qualifiers(&remote_title).is_empty()
        && !Regex::new(r"(?i)\b(?:mix|remix|live|edit|version|dub|instrumental|karaoke|acoustic|demo|remaster(?:ed)?|extended|clean|radio)\b")
            .unwrap().is_match(&title)
        && seconds < remote_seconds
    {
        return Some("underlying_recording_preview_match");
    }
    if backing_style && backing_base(&title).is_some_and(|base| key(&base) == key(&remote_title))
        && qualifiers(&remote_title).is_empty()
        && (seconds - remote_seconds).abs() <= 1.5
        && row.primary_genre_name.chars().any(char::is_alphanumeric)
    {
        return Some("underlying_backing_arrangement_style_preview_match");
    }
    None
}
pub(in super::super) fn validated_backing_style(context: &Value, local: &TrackCandidate, services: &AutoTagServices<'_>) -> bool {
    let preview = &context["previewReceipt"];
    if preview["matched"] != true || !preview["httpStatus"].as_u64().is_some_and(|status|(200..300).contains(&status))
        || !preview["bodyBytes"].as_u64().is_some_and(|bytes| bytes > 0 && bytes <= 3*1024*1024)
        || !preview["bodySha256"].as_str().is_some_and(|sha|sha.len()==64 && sha.bytes().all(|byte|byte.is_ascii_hexdigit())) {
        return false;
    }
    validated_backing_catalog(context, local, services, true)
}

// Metadata-only leads retain the failed/unavailable preview status. They never
// acquire the authority of validated_backing_style or its genre references.
pub(in super::super) fn validated_backing_lead(context: &Value, status: &str, local: &TrackCandidate, services: &AutoTagServices<'_>) -> bool {
    let matched = &context["previewReceipt"]["matched"];
    let consistent = match status {
        "preview_mismatch" => matched == false,
        "preview_unavailable" | "local_fingerprint_unavailable" => matched.is_null(),
        _ => false,
    };
    consistent && validated_backing_catalog(context, local, services, false)
}

fn validated_backing_catalog(context: &Value, local: &TrackCandidate, services: &AutoTagServices<'_>, require_preview: bool) -> bool {
    use crate::infra::hash::Sha256;
    let Some(pointers) = context["catalogReceipts"].as_array().filter(|rows| !rows.is_empty() && rows.len() <= 2) else { return false; };
    let preview = &context["previewReceipt"];
    let mut found = false;
    for pointer in pointers {
        let Some(key) = pointer["cacheKey"].as_str() else { return false; };
        let Some(digest) = pointer["responseSha256"].as_str() else { return false; };
        if pointer["cacheScope"] != "licensed-backing-style-catalog-v1" { return false; }
        let Some(receipt) = services.cache.release_detail("licensed-backing-style-catalog-v1",key) else { return false; };
        let Some(body) = receipt["responseBody"].as_str() else { return false; };
        if body.len() > 2 * 1024 * 1024 { return false; }
        let (Some(request_url),Some(response_url),Some(base)) = (receipt["requestedUrl"].as_str(),receipt["responseUrl"].as_str(),services.providers.apple_catalog_base()) else { return false; };
        let origins = [request_url,response_url,base].map(reqwest::Url::parse);
        if origins.iter().any(Result::is_err) || origins[0].as_ref().unwrap().origin()!=origins[2].as_ref().unwrap().origin()
            || origins[1].as_ref().unwrap().origin()!=origins[2].as_ref().unwrap().origin()
            || super::source_cache_identity(request_url,digest)!=key || receipt["responseSha256"] != digest
            || format!("{:x}",Sha256::digest(body.as_bytes())) != digest
            || !receipt["httpStatus"].as_u64().is_some_and(|status|(200..300).contains(&status)) { return false; }
        let Ok(value) = serde_json::from_str::<Value>(body) else { return false; };
        let Some(rows) = value["results"].as_array() else { return false; };
        for raw in rows.iter().filter(|raw| raw["trackId"].as_u64().map(|id|id.to_string()).as_deref()==context["sourceId"].as_str()) {
            let Ok(row) = serde_json::from_value::<AppleTrack>(raw.clone()) else { return false; };
            if compatible_scope(local,&row,true) != Some("underlying_backing_arrangement_style_preview_match")
                || context["collectionId"].as_str() != Some(row.collection_id.to_string().as_str()) || context["title"] != row.track_name
                || context["performer"] != row.artist_name || context["program"] != row.collection_name
                || context["seconds"] != json!(row.track_time_millis/1000.0) || context["genre"] != row.primary_genre_name
                || (require_preview && (preview["requestedUrl"] != row.preview_url || preview["responseUrl"] != row.preview_url)) { return false; }
            found = true;
        }
    }
    found
}

fn year(date: &str) -> Option<String> {
    let format = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?;
    if date.len() != 10 {
        time::OffsetDateTime::parse(date, &time::format_description::well_known::Rfc3339).ok()?;
    }
    let parsed = time::Date::parse(date.get(..10)?, &format).ok()?;
    (1900..=time::OffsetDateTime::now_utc().year())
        .contains(&parsed.year())
        .then(|| parsed.year().to_string())
}

pub(in super::super) async fn gather(
    request: &LookupRequest,
    order: &[usize],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Value {
    const TRACK_LIMIT: usize = 3;
    const PREVIEW_LIMIT: usize = 2;
    let mut contexts = Vec::new();
    let mut style_contexts = Vec::new();
    let mut attempts = Vec::new();
    let mut admitted = 0;
    for &index in order {
        if admitted == TRACK_LIMIT + 3 || cancelled.load(Ordering::Acquire) {
            break;
        }
        let Some(local) = request.tracks.get(index) else { continue; };
        let caption = copy_caption(local, &request.tracks);
        let local = caption.as_ref();
        let (Some(title), Some(credits)) = (local.title.as_deref(), local_credit(local)) else {
            attempts.push(json!({"track":index,"status":"held","reason":"local_recording_metadata_or_filename_incompatible"}));
            continue;
        };
        if !local.length.is_some_and(|seconds| seconds.is_finite() && seconds > 0.0 && seconds <= 7200.0) {
            attempts.push(json!({"track":index,"status":"held","reason":"invalid_local_duration"}));
            continue;
        }
        let Some(source) = local.source.as_ref() else {
            attempts.push(json!({"track":index,"status":"held","reason":"missing_local_recording_source"}));
            continue;
        };
        let single_base = single_version_base(title);
        let guest = credits.len() == 2 && qualifiers(title).is_empty();
        if admitted >= TRACK_LIMIT && single_base.is_none() && !guest { continue; }
        // The identity recapture is itself bounded even when a source changed.
        admitted += 1;
        if super::super::RecordingSource::capture(&source.path)
            .ok()
            .as_ref()
            != Some(source)
        {
            attempts.push(json!({"track":index,"status":"source_changed"}));
            continue;
        }
        let mut searches = vec![without_billing(single_base.unwrap_or(title))];
        if let Some(base) = edit_base(title).or_else(|| backing_base(title)) {
            if base != searches[0] {
                searches.push(base);
            }
        }
        let mut rows = Vec::new();
        let mut catalog_receipts = Vec::new();
        let mut lookups = Vec::new();
        let mut queries = searches.into_iter().map(|title| (title, "us")).collect::<Vec<_>>();
        if guest { queries.push((without_billing(title), "de")); }
        for (title, country) in queries {
            if country != "us" && (lookups.iter().any(|r: &Value| r["status"] == "unavailable")
                || rows.iter().any(|row| compatible(local,row).is_some())) { continue; }
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            let term = format!("{} {title}", credits[0]);
            let query = [("term",term.as_str()),("entity","song"),("country",country),("limit","100")];
            let found = {
                match interlude_program::discover_receipted(services,"search",&query).await {
                    Ok(response) => {
                        let digest = response.receipt["responseSha256"].as_str().unwrap();
                        let key = super::source_cache_identity(response.receipt["requestedUrl"].as_str().unwrap(),digest);
                        match services.cache.set_release_detail("licensed-backing-style-catalog-v1",&key,&response.receipt) {
                            Ok(()) if services.cache.release_detail("licensed-backing-style-catalog-v1",&key).as_ref() == Some(&response.receipt) => {
                                catalog_receipts.push(json!({"cacheScope":"licensed-backing-style-catalog-v1","cacheKey":key,"responseSha256":digest}));
                                Ok(response.rows)
                            },
                            _ => Err("catalog_receipt_unavailable".into()),
                        }
                    },
                    Err(reason) => Err(reason),
                }
            };
            match found {
                Ok(found) => {
                    lookups.push(json!({"query":term,"status":"available","rows":found.len()}));
                    rows.extend(found);
                }
                Err(reason) => {
                    lookups.push(json!({"query":term,"status":"unavailable","reason":reason}))
                }
            }
        }
        rows.retain(|row| if backing_style_target(local) { compatible_scope(local,row,true).is_some() }
            else { compatible(local,row).is_some() });
        rows.sort_by(|a, b| {
            a.release_date
                .cmp(&b.release_date)
                .then(a.track_id.cmp(&b.track_id))
        });
        let mut seen = BTreeSet::new();
        rows.retain(|row| seen.insert(row.track_id));
        let mut checks = Vec::new();
        let mut full = None;
        for row in rows.iter().take(PREVIEW_LIMIT) {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            let backing = compatible_scope(local,row,true) == Some("underlying_backing_arrangement_style_preview_match");
            let mut context = json!({"track":index,"provider":"apple","sourceId":row.track_id.to_string(),"collectionId":row.collection_id.to_string(),
                "title":row.track_name,"performer":row.artist_name,"seconds":row.track_time_millis/1000.0,"program":row.collection_name,
                "date":&row.release_date[..10],"year":year(&row.release_date),"genre":row.primary_genre_name,"scope":compatible_scope(local,row,true)});
            if backing {
                let object=context.as_object_mut().unwrap();
                object.remove("date");object.remove("year");
                object.insert("inputSha256".into(),json!(source.content_sha256()));
                object.insert("kind".into(),json!("licensed-backing-style"));
                object.insert("catalogReceipts".into(),json!(catalog_receipts));
            }
            if full.is_none() {
                match raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled).await
                {
                    Ok(value) => full = Some(value),
                    Err(_) => {
                        checks.push(if backing {json!({"status":"local_fingerprint_unavailable","metadata":context})}
                            else {json!({"status":"local_fingerprint_unavailable"})});
                        break;
                    }
                }
            }
            let (matched, preview_receipt) = interlude_program::aligned_preview_match_receipted(
                &row.preview_url, full.as_ref().unwrap(), cancelled).await;
            if backing {
                context["previewReceipt"] = json!(preview_receipt.clone());
            }
            checks.push(json!({"status":match matched {Some(true)=>"preview_match",Some(false)=>"preview_mismatch",None=>"preview_unavailable"},
                "metadata":context,"previewUrl":row.preview_url}));
            if matched == Some(true) {
                if backing { style_contexts.push(context); } else {
                    let date = row.release_date.get(..10).unwrap();
                    let allowed_year = year(&row.release_date).unwrap();
                    super::super::album_first::bind_year_context(&mut context, source, &allowed_year,
                        if matches!(compatible(local,row),Some("single_version_underlying_preview_match" | "featured_recording_occurrence_preview_match")) {
                            super::super::album_first::OrdinaryYearKind::LicensedOccurrence
                        } else { super::super::album_first::OrdinaryYearKind::LicensedRecording },
                        json!({"provider":"apple","sourceId":row.track_id.to_string(),
                            "collectionId":row.collection_id.to_string(),"date":date,"proof":compatible(local,row)}),
                        json!({"catalogReceipts":catalog_receipts,"previewReceipt":preview_receipt}), services.cache);
                    contexts.push(context);
                }
            }
        }
        if super::super::RecordingSource::capture(&source.path)
            .ok()
            .as_ref()
            != Some(source)
        {
            contexts.retain(|v| v["track"] != json!(index));
            style_contexts.retain(|v| v["track"] != json!(index));
            attempts.push(
                json!({"track":index,"status":"source_changed","lookups":lookups,"checks":checks}),
            );
            continue;
        }
        attempts.push(json!({"track":index,"status":if checks.iter().any(|v|v["status"]=="preview_match"){"context_found"}else{"held"},
            "compatibleRows":rows.len(),"lookups":lookups,"checks":checks}));
    }
    json!({"contexts":contexts,"styleContexts":style_contexts,"attempts":attempts,"scope":"bounded_not_exhaustive","trackLimit":TRACK_LIMIT,"additionalVersionOrGuestLimit":3,"previewLimit":PREVIEW_LIMIT})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn local(title: &str, artist: &str, seconds: f64) -> TrackCandidate {
        TrackCandidate {
            title: Some(title.into()),
            artist: Some(artist.into()),
            length: Some(seconds),
            ..Default::default()
        }
    }
    fn row(title: &str, artist: &str, seconds: f64) -> AppleTrack {
        serde_json::from_value(json!({"wrapperType":"track","kind":"song","trackId":2,"collectionId":1,
            "trackName":title,"artistName":artist,"collectionName":"Sessions","trackTimeMillis":seconds*1000.0,
            "releaseDate":"2003-10-28T07:00:00Z","previewUrl":"https://audio-ssl.itunes.apple.com/clip.m4a"})).unwrap()
    }
    #[test]
    fn numbered_guest_copy_requires_a_matching_sibling_and_its_own_audio_proof() {
        let mut first = local("Naughty Girl","Beyoncé&Lil' Kim",227.918);
        first.filename = Some("Beyoncé_Lil&#39; Kim-Naughty Girl".into());
        let mut second = first.clone();
        second.filename.as_mut().unwrap().push('1');
        let provider = row("Naughty Girl (feat. Lil' Kim)","Beyoncé",227.847);
        assert!(compatible(&second,&provider).is_none());
        let caption = copy_caption(&second,std::slice::from_ref(&first));
        assert_eq!(compatible(&caption,&provider),Some("featured_recording_occurrence_preview_match"));
        assert!(compatible(&caption,&row("Naughty Girl (feat. Lil' Flip)","Beyoncé",227.847)).is_none());
        first.artist = Some("Different Artist".into());
        assert!(compatible(&copy_caption(&second,&[first]),&provider).is_none());
    }

    #[test]
    fn single_version_year_requires_the_unqualified_recording_and_close_runtime() {
        let file = local("Naughty Girl(Single Version)", "Beyoncé", 208.546);
        let recording = row("Naughty Girl", "Beyoncé", 208.467);
        assert_eq!(compatible(&file, &recording), Some("single_version_underlying_preview_match"));
        assert!(compatible(&file, &row("Naughty Girl (Remix)", "Beyoncé", 208.467)).is_none());
        assert!(compatible(&file, &row("Naughty Girl", "Another Singer", 208.467)).is_none());
        assert!(compatible(&file, &row("Naughty Girl", "Beyoncé", 214.)).is_none());
    }

    #[test]
    fn quality_four_backing_style_never_lends_vocal_dates_or_accepts_other_versions_or_credits() {
        let target=local("Glass Harbour (Official Instrumental with Background Vocals)","Arlen Lake & Mira Moss",200.2);
        let provider=row("Glass Harbour","Arlen Lake & Mira Moss",200.0);
        assert_eq!(compatible(&target,&provider),None,"shared backing style must never become a vocal issue date");
        assert_eq!(compatible_scope(&target,&provider,true),None,"a missing style cannot be manufactured from role");
        let mut provider=provider;provider.primary_genre_name="Pop".into();
        assert_eq!(compatible_scope(&target,&provider,true),Some("underlying_backing_arrangement_style_preview_match"));
        for (title,artist,seconds) in [("Glass Harbour (Remix)","Arlen Lake & Mira Moss",200.0),
            ("Glass Harbour","Mira Moss & Arlen Lake",200.0),("Glass Harbour","Arlen Lake",200.0),
            ("Glass Harbour","Arlen Lake & Mira Moss",202.0),("Other Song","Arlen Lake & Mira Moss",200.0)] {
            let mut bad=row(title,artist,seconds);bad.primary_genre_name="Pop".into();
            assert_eq!(compatible_scope(&target,&bad,true),None,"incompatible recording cannot lend style: {title}/{artist}/{seconds}");
        }
        for title in ["Glass Harbour (Instrumental)","Glass Harbour (Solo Instrumental)","Glass Harbour (Instrumental Remix with Background Vocals)"] {
            assert!(!backing_style_target(&local(title,"Arlen Lake & Mira Moss",200.0)),"keep ordinary role-only and changed productions separate: {title}");
        }
    }

    #[tokio::test]
    async fn quality_four_backing_raw_catalog_receipt_preserves_actual_203_and_fetched_bytes() {
        use crate::commands::auto_tag::{ProviderState,CacheState,WriteQueue};
        use crate::infra::hash::Sha256;
        let raw="{\n  \"results\": []\n}".to_owned();
        let body=raw.clone();let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(move |_|("203 Non-Authoritative Information".into(),body.clone()));
        let root=crate::commands::auto_tag::tests::temp_root();let providers=ProviderState::at(ProviderState::new().http(),&base,&base).with_apple_catalog(&base);
        let cache=CacheState::new_in(root.join("cache"));let queue=WriteQueue::default();
        let found=interlude_program::discover_receipted(&AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},"search",&[("term","Glass Harbour")]).await.unwrap();
        drop(stop);server.join().unwrap();assert!(found.rows.is_empty());
        assert_eq!(found.receipt["httpStatus"],203);assert_eq!(found.receipt["responseBody"],raw);
        assert_eq!(found.receipt["responseSha256"],format!("{:x}",Sha256::digest(raw.as_bytes())));
        assert_eq!(found.receipt["requestedUrl"],found.receipt["responseUrl"]);
    }

    #[tokio::test]
    async fn quality_four_backing_style_acquisition_needs_the_base_query_but_still_requires_audio() {
        use crate::commands::auto_tag::{RecordingSource, ProviderState, CacheState, WriteQueue};
        let (base,stop,server)=crate::commands::auto_tag::collection_tests::review_fixture_server(|_| {
            ("200 OK".into(),json!({"results":[{"wrapperType":"track","kind":"song","trackId":2,"collectionId":1,
                "trackName":"Glass Harbour","artistName":"Arlen Lake & Mira Moss","collectionName":"Sessions","trackTimeMillis":200000,
                "releaseDate":"2003-10-28T07:00:00Z","primaryGenreName":"Pop","previewUrl":"https://audio-ssl.itunes.apple.com/clip.m4a"}]}).to_string())
        });
        let root=crate::commands::auto_tag::tests::temp_root();let path=root.join("source.bin");std::fs::write(&path,b"not decodable audio").unwrap();
        let mut track=local("Glass Harbour (Official Instrumental with Background Vocals)","Arlen Lake & Mira Moss",200.2);
        track.source=Some(RecordingSource::capture(&path).unwrap());
        let request=LookupRequest{tracks:vec![track],..Default::default()};
        let providers=ProviderState::at(ProviderState::new().http(),&base,&base).with_apple_catalog(&base);
        let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));let queue=WriteQueue::default();let aliases=root.join("aliases.json");
        let result=gather(&request,&[0],&AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&aliases},&AtomicBool::new(false)).await;
        drop(stop);server.join().unwrap();
        assert_eq!(result["attempts"][0]["compatibleRows"],1,"compatible underlying-production style must be acquired separately from recording dates: {result}");
        assert!(result["contexts"].as_array().unwrap().is_empty(),"metadata alone never supplies backing style or a vocal issue date");
        assert_eq!(result["attempts"][0]["checks"][0]["status"],"local_fingerprint_unavailable");
    }

    #[test]
    fn a_featured_lead_cannot_disappear_into_a_solo_credit() {
        assert_eq!(
            compatible(
                &local("Song (feat. Lead)", "Lead", 200.0),
                &row("Song", "Lead", 200.0)
            ),
            None
        );
        assert_eq!(
            compatible(
                &local("Song", "Lead", 200.0),
                &row("Song (feat. Lead)", "Lead", 200.0)
            ),
            None
        );
        let mut filename = local("Song", "Lead", 200.0);
        filename.filename = Some("Lead - Song (feat. Lead)".into());
        assert_eq!(compatible(&filename, &row("Song", "Lead", 200.0)), None);
    }
    #[test]
    fn only_known_performers_and_track_numbers_may_precede_the_complete_title() {
        let mut target = local("Love", "Lead", 200.0);
        for filename in [
            "Lead - Crazy in Love",
            "Lead - Instrumental Version of Love",
            "Other Performer - Love",
            "Unknown Lead - Love",
        ] {
            target.filename = Some(filename.into());
            assert_eq!(compatible(&target, &row("Love", "Lead", 200.0)), None);
        }
        for filename in ["Love", "Lead - Love", "01 Lead - Love"] {
            target.filename = Some(filename.into());
            assert_eq!(
                compatible(&target, &row("Love", "Lead", 200.0)),
                Some("named_version_preview_match")
            );
        }
        let mut numeric_artist = local("Love", "50 Cent", 200.0);
        for filename in ["50 Cent - Love", "01 50 Cent - Love"] {
            numeric_artist.filename = Some(filename.into());
            assert_eq!(
                compatible(&numeric_artist, &row("Love", "50 Cent", 200.0)),
                Some("named_version_preview_match")
            );
        }
    }
    #[test]
    fn explicit_home_and_drive_leaf_paths_are_never_public_metadata() {
        for title in [
            "Demo ~/private-take",
            "Demo ~another/private-take",
            "Demo C:/private-take",
        ] {
            assert!(
                !metadata_text(title),
                "unambiguous absolute/home paths need no second directory separator"
            );
        }
    }
    #[test]
    fn any_punctuation_wrapped_path_is_held_before_query() {
        for title in [
            "Demo [/Users/example/private-recording]",
            "Demo {/Users/example/private-recording}",
            "Demo \"/Users/example/private-recording\"",
        ] {
            assert!(!metadata_text(title));
        }
    }
    #[test]
    fn filename_identity_requires_complete_words_not_substrings() {
        let mut target = local("Love", "Lead", 200.0);
        target.filename = Some("Lead - Glove".into());
        assert_eq!(compatible(&target, &row("Love", "Lead", 200.0)), None);
    }
    #[test]
    fn unbracketed_filename_versions_cannot_become_the_original_vocal() {
        let mut target = local("Song", "Lead", 200.0);
        for filename in [
            "Lead - Song Night Remix",
            "Lead - Song Solo Version",
            "Lead - Song Dub",
            "Lead - Song Instrumental",
        ] {
            target.filename = Some(filename.into());
            assert_eq!(compatible(&target,&row("Song","Lead",200.0)),None,
                "a named produced version cannot take the original vocal date from a shared excerpt");
        }
    }
    #[test]
    fn abbreviated_filename_guest_cannot_become_a_solo_recording() {
        let mut target = local("Song", "Lead", 200.0);
        for filename in [
            "Lead - Song ft. Other Guest",
            "Lead - Song (ft. Other Guest)",
        ] {
            target.filename = Some(filename.into());
            assert_eq!(compatible(&target, &row("Song", "Lead", 200.0)), None);
        }
    }
    #[tokio::test]
    async fn private_source_metadata_makes_zero_provider_requests() {
        use crate::commands::auto_tag::{CacheState, RecordingSource, WriteQueue};
        use crate::state::providers::ProviderState;
        use std::sync::{atomic::AtomicUsize, Arc};
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let (base, stop, server) =
            crate::commands::auto_tag::collection_tests::review_fixture_server(move |_| {
                seen.fetch_add(1, Ordering::SeqCst);
                ("200 OK".into(), json!({"results":[]}).to_string())
            });
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("identity-only.bin");
        std::fs::write(
            &path,
            b"inert source identity; decoder must never be reached",
        )
        .unwrap();
        let providers = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/dg"),
        )
        .with_apple_catalog(&format!("{base}/apple"));
        let cache = CacheState::new_in(root.join("cache"));
        let queue = WriteQueue::default();
        let aliases = root.join("aliases.json");
        for (title, artist) in [
            ("Demo (/Users/example/private-recording)", "Lead"),
            ("Demo C:/Users/example/private-recording", "Lead"),
            ("Song", "/Users/example/private-band"),
            ("Song\n", "Lead"),
        ] {
            let mut track = local(title, artist, 200.0);
            track.source = Some(RecordingSource::capture(&path).unwrap());
            let request = LookupRequest {
                tracks: vec![track],
                ..Default::default()
            };
            let result = gather(
                &request,
                &[0],
                &AutoTagServices {
                    providers: &providers,
                    cache: &cache,
                    queue: &queue,
                    alias_file: &aliases,
                },
                &AtomicBool::new(false),
            )
            .await;
            assert!(result["contexts"].as_array().unwrap().is_empty());
            assert_eq!(
                result["attempts"][0]["reason"],
                json!("local_recording_metadata_or_filename_incompatible"),
                "a held metadata acquisition must stay visible in the field ledger"
            );
        }
        drop(stop);
        server.join().unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "private inputs must be held before transport, not redacted after querying"
        );
    }
    #[test]
    fn parenthesized_and_windows_paths_are_rejected_before_search() {
        for title in [
            "Demo (/Users/example/private-recording)",
            "Demo C:/Users/example/private-recording",
            "Demo ~/Downloads/private-recording",
        ] {
            assert!(
                !metadata_text(title),
                "unmodified provider queries cannot contain an identifiable local path: {title}"
            );
        }
        assert!(metadata_text("Song / Mix"));
        assert!(metadata_text("AC/DC"));
    }
    #[test]
    fn catalog_date_suffix_cannot_carry_unchecked_text_into_the_model() {
        let mut provider = row("Song", "Lead", 200.0);
        provider.release_date = "2003-10-28T07:00:00Z /Users/private/source".into();
        assert_eq!(compatible(&local("Song", "Lead", 200.0), &provider), None);
    }
    #[test]
    fn local_title_guest_cannot_disappear_during_preview_research() {
        assert_eq!(
            compatible(
                &local("Song (feat. Guest A)", "Lead", 200.0),
                &row("Song", "Lead", 200.0)
            ),
            None,
            "a shared solo excerpt cannot establish the guest version"
        );
    }
    #[test]
    fn remote_guest_before_version_cannot_disappear() {
        assert_eq!(
            compatible(
                &local("Song (Radio Edit)", "Lead", 200.0),
                &row("Song (feat. Guest B) (Radio Edit)", "Lead", 200.0)
            ),
            None
        );
    }
    #[test]
    fn raw_artist_paths_cannot_become_public_search_aliases() {
        assert_eq!(
            compatible(
                &local("Song", "/Users/private/person", 200.0),
                &row("Song", "Users & private & person", 200.0)
            ),
            None
        );
    }
    #[test]
    fn embedded_paths_cannot_leave_as_recording_titles() {
        let title = "Demo /Users/name/Downloads/source";
        assert_eq!(
            compatible(&local(title, "Lead", 200.0), &row(title, "Lead", 200.0)),
            None
        );
    }
    #[test]
    fn explicit_guests_are_merged_without_duplication_and_filename_conflicts_hold() {
        let target = local("Song (feat. Guest) (Radio Edit)", "Lead & Guest", 200.0);
        assert_eq!(
            compatible(
                &target,
                &row("Song (feat. Guest) (Radio Edit)", "Lead & Guest", 200.0)
            ),
            Some("named_version_preview_match")
        );
        let mut filename = target;
        filename.filename = Some("Song (feat. Other Guest) (Radio Edit)".into());
        assert_eq!(
            compatible(
                &filename,
                &row("Song (feat. Guest) (Radio Edit)", "Lead & Guest", 200.0)
            ),
            None
        );
    }
    #[test]
    fn licensed_context_rejects_private_metadata_and_unusable_sources() {
        let target = local("Song (Radio Edit)", "Independent Artist", 200.0);
        let mut provider = row("Song (Radio Edit)", "Independent Artist", 200.0);
        provider.collection_name = "/Users/private/source".into();
        assert_eq!(
            compatible(&target, &provider),
            None,
            "public metadata projected to the model must satisfy native privacy bounds"
        );
        provider.collection_name = "Sessions".into();
        provider.release_date = "2003-02-31".into();
        assert_eq!(
            compatible(&target, &provider),
            None,
            "an invalid calendar date cannot support a release estimate"
        );
    }
    #[test]
    fn licensed_context_keeps_named_versions_and_complete_credits() {
        let radio = local("Me, Myself and I (Radio Edit)", "Beyoncé", 238.853);
        assert_eq!(compatible(&radio,&row("Me, Myself and I (Radio Edit)","Beyoncé",238.107)),Some("named_version_preview_match"),"a dated same-version occurrence can inform an estimate without proving the local edition");
        assert_eq!(
            compatible(&radio, &row("Me, Myself and I", "Beyoncé", 301.133)),
            None
        );
        let edit = local(
            "Live My Life (PO Clean Edit)",
            "Far East Movement&Justin Bieber",
            239.320,
        );
        assert_eq!(
            compatible(
                &edit,
                &row(
                    "Live My Life (feat. Justin Bieber)",
                    "Far East Movement",
                    237.789
                )
            ),
            Some("underlying_recording_preview_match")
        );
        assert_eq!(
            compatible(&edit, &row("Live My Life", "Far East Movement", 237.789)),
            None,
            "missing guest cannot establish this recording"
        );
        for variant in [
            "Solo Version",
            "Dub",
            "Live",
            "Instrumental",
            "Karaoke",
            "Night Remix",
        ] {
            let special = local(&format!("Song ({variant})"), "Solo", 200.0);
            assert_eq!(
                compatible(&special, &row("Song", "Solo", 200.0)),
                None,
                "produced versions cannot use the original vocal date"
            );
        }
        let mut contradiction = radio.clone();
        contradiction.artists = vec!["Other".into()];
        assert_eq!(
            compatible(
                &contradiction,
                &row("Me, Myself and I (Radio Edit)", "Beyoncé", 238.107)
            ),
            None
        );
        let mut filename = radio.clone();
        filename.filename = Some("Me, Myself and I (Live)".into());
        assert_eq!(
            compatible(
                &filename,
                &row("Me, Myself and I (Radio Edit)", "Beyoncé", 238.107)
            ),
            None
        );
    }

    #[test]
    fn shorter_unqualified_recording_is_context_not_a_named_version_or_edition() {
        let target = local("City Current", "Arlen Lake & Mira Moss", 141.270);
        let provider = row("City Current", "Arlen Lake & Mira Moss", 215.0);
        assert_eq!(compatible(&target, &provider), Some("underlying_recording_preview_match"),
            "an unlabeled trim can reach strict audio validation for recording-era context, never exact-cut or edition facts");
        assert_eq!(compatible(&local("City Current", "Arlen Lake & Mira Moss", 215.0), &provider),
            Some("named_version_preview_match"));
        assert_eq!(compatible(&local("City Current", "Arlen Lake & Mira Moss", 219.0), &provider), None,
            "a longer local performance cannot be explained by a shorter catalog recording");
        for (title, artist) in [("City Current", "Arlen Lake"), ("City Current", "Mira Moss & Arlen Lake"),
            ("City Current (feat. Guest)", "Arlen Lake & Mira Moss"), ("Other Song", "Arlen Lake & Mira Moss")] {
            assert_eq!(compatible(&target, &row(title, artist, 215.0)), None,
                "shared excerpts do not erase title, credit or guest differences");
        }
        for title in ["City Current (Radio Edit)", "City Current (Live)", "City Current - Club Mix",
            "City Current Remix", "City Current Live", "City Current Edit", "City Current Dub",
            "City Current Instrumental", "City Current Acoustic", "City Current (Demo)"] {
            assert_eq!(compatible(&local(title, "Arlen Lake & Mira Moss", 141.270),
                &row(title, "Arlen Lake & Mira Moss", 215.0)), None,
                "a named altered performance cannot use the shorter unqualified-recording tier: {title}");
        }
    }

    #[test]
    fn shorter_recording_actual_shape_acquires_solo_but_never_the_guest_remix() {
        let target = local("Video Phone", "Beyoncé", 141.270);
        for seconds in [215.307, 215.413] {
            assert_eq!(compatible(&target, &row("Video Phone", "Beyoncé", seconds)),
                Some("underlying_recording_preview_match"));
        }
        assert_eq!(compatible(&target, &row("Video Phone (Extended Remix) [feat. Lady Gaga]", "Beyoncé", 304.648)), None);
    }

    #[tokio::test]
    async fn shorter_recording_metadata_reaches_audio_gate_without_supplying_dates_or_positions() {
        use crate::commands::auto_tag::{RecordingSource, ProviderState, CacheState, WriteQueue};
        let (base, stop, server) = crate::commands::auto_tag::collection_tests::review_fixture_server(|_| {
            ("200 OK".into(), json!({"results":[{"wrapperType":"track","kind":"song","trackId":2,"collectionId":1,
                "trackName":"City Current","artistName":"Arlen Lake & Mira Moss","collectionName":"Sessions","trackTimeMillis":215000,
                "releaseDate":"2003-10-28T07:00:00Z","primaryGenreName":"Pop","previewUrl":"https://audio-ssl.itunes.apple.com/clip.m4a"}]}).to_string())
        });
        let root = crate::commands::auto_tag::tests::temp_root();
        let path = root.join("source.bin"); std::fs::write(&path, b"not decodable audio").unwrap();
        let mut track = local("City Current", "Arlen Lake & Mira Moss", 141.270);
        track.source = Some(RecordingSource::capture(&path).unwrap());
        let request = LookupRequest { tracks: vec![track], ..Default::default() };
        let providers = ProviderState::at(ProviderState::new().http(), &base, &base).with_apple_catalog(&base);
        let cache = CacheState::new_in(root.join("cache")); assert!(cache.initialize(None)); let queue = WriteQueue::default(); let aliases = root.join("aliases.json");
        let services = AutoTagServices { providers: &providers, cache: &cache, queue: &queue, alias_file: &aliases };
        let result = gather(&request, &[0], &services, &AtomicBool::new(false)).await;
        assert_eq!(result["attempts"][0]["compatibleRows"], 1,
            "a shortened recording must reach the unchanged fingerprint gate: {result}");
        assert_eq!(result["attempts"][0]["checks"][0]["status"], "local_fingerprint_unavailable");
        assert!(result["contexts"].as_array().unwrap().is_empty(), "metadata cannot supply recording dates or edition positions without audio");
        assert!(result["styleContexts"].as_array().unwrap().is_empty());
        let mut changed = request.clone();
        std::fs::write(&path, b"changed local recording").unwrap();
        let stale = gather(&changed, &[0], &services, &AtomicBool::new(false)).await;
        assert_eq!(stale["attempts"][0]["status"], "source_changed");
        assert!(stale["contexts"].as_array().unwrap().is_empty());
        changed.tracks[0].source = None;
        let absent = gather(&changed, &[0], &services, &AtomicBool::new(false)).await;
        assert_eq!(absent["attempts"][0]["reason"], "missing_local_recording_source");
        drop(stop); server.join().unwrap();
    }
}
