//! Verify a named digital single with ordered credits, a licensed excerpt, and
//! a second catalog that carries the same retail product code.
use super::distributor_year::{
    date_year, fetch, retail_artwork_matches, trusted_retail_artwork_url,
};
use super::interlude_program::{aligned_preview_match, discover, ProgramEvidence};
use super::*;
use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};

fn split_qualifier(title: &str) -> Option<(&str, &str)> {
    let title = title.trim();
    let (end, start) = match title.chars().last()? {
        ')' => (')', '('),
        ']' => (']', '['),
        _ => return None,
    };
    title.strip_suffix(end)?.rsplit_once(start)
}

fn retail_mix(retail: &str, local: &str, guest: &str) -> bool {
    let Some(((base, mix), (local_base, local_mix))) =
        split_qualifier(retail).zip(split_qualifier(local))
    else {
        return false;
    };
    let Some((base, billing)) = split_qualifier(base) else {
        return false;
    };
    billing.trim().split_once(' ').is_some_and(|(role, name)| {
        matches!(
            role.to_ascii_lowercase().as_str(),
            "feat." | "feat" | "featuring"
        ) && exact_artist_identity(name, guest)
            && title_key(base) == title_key(local_base)
            && title_key(mix) == title_key(local_mix)
    })
}

fn artwork_product_code(address: &str) -> Option<String> {
    let url = trusted_retail_artwork_url(address)?;
    // The numeric artwork filename is a locator. The second catalog must
    // independently echo this product code and supply the matching one-song issue.
    let file_name = url.path_segments()?.rev().nth(1)?;
    let code = file_name.strip_suffix(".jpg")?;
    if code.len() != 13 || !code.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let checksum: u32 = code
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, digit)| u32::from(digit - b'0') * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    checksum.is_multiple_of(10).then(|| code.to_owned())
}

fn deezer_single(
    issue: &Value,
    code: &str,
    title: &str,
    lead: &str,
    guest: &str,
    year: &str,
    millis: f64,
) -> Option<u64> {
    let id = issue["id"].as_u64().filter(|id| *id != 0)?;
    let [track] = issue["tracks"]["data"].as_array()?.as_slice() else {
        return None;
    };
    let [primary, featured] = issue["contributors"].as_array()?.as_slice() else {
        return None;
    };
    let exact_title = |name: &Value| {
        name.as_str()
            .is_some_and(|name| title_key(name) == title_key(title))
    };
    let exact_artist = |name: &Value, expected| {
        name.as_str()
            .is_some_and(|name| exact_artist_identity(name, expected))
    };
    (issue["upc"] == code
        && issue["record_type"] == "single"
        && issue["nb_tracks"] == 1
        && exact_title(&issue["title"])
        && date_year(issue["release_date"].as_str()?) == Some(year)
        && exact_artist(&issue["artist"]["name"], lead)
        && primary["role"] == "Main"
        && exact_artist(&primary["name"], lead)
        && featured["role"] == "Featured"
        && exact_artist(&featured["name"], guest)
        && track["id"].as_u64().is_some_and(|id| id != 0)
        && track["album"]["id"].as_u64() == Some(id)
        && exact_title(&track["title"])
        && exact_artist(&track["artist"]["name"], lead)
        && (track["duration"].as_u64()? as f64 * 1_000.0 - millis).abs() <= 1_000.0)
        .then_some(id)
}

pub(super) async fn gather(
    folder: &Path,
    local: &LocalTrack,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut evidence = ProgramEvidence::default();
    if !local.fields.contains(&Field::Year)
        || local.musicbrainz_release_id.is_some()
        || local.discogs_release_id.is_some()
        || services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || local.track.tagged_track_number != Some(1)
        || local.track.tagged_track_total != Some(1)
        || local.track.disc_number != Some(1)
        || local.track.disc_total != Some(1)
        || cancelled.load(Ordering::Acquire)
    {
        return Ok(evidence);
    }
    let (Some(title), Some(duration), Some(source)) = (
        local.track.title.as_deref(),
        local.track.length,
        local.track.source.as_ref(),
    ) else {
        return Ok(evidence);
    };
    let credits = split_collaborative_artists(&local.track.artist, &local.track.artists);
    let [lead, guest] = credits.as_slice() else {
        return Ok(evidence);
    };
    if !split_qualifier(title).is_some_and(|(base, qualifier)| {
        title_key(base) == title_key(&local.album) && title_key(qualifier).ends_with(" remix")
    }) || folder
        .file_name()
        .and_then(|name| name.to_str())
        .is_none_or(|name| title_key(name) != title_key(title))
        || !duration.is_finite()
        || duration <= 0.0
    {
        return Ok(evidence);
    }
    let term = format!("{lead} {guest} {}", local.album);
    let hits = discover(
        services,
        "search",
        &[
            ("term", &term),
            ("entity", "song"),
            ("country", "us"),
            ("limit", "25"),
        ],
    )
    .await?;
    let valid_track = |row: &AppleTrack| {
        row.wrapper_type == "track"
            && row.kind == "song"
            && row.collection_id != 0
            && row.track_id != 0
            && row.track_count == 1
            && row.track_number == Some(1)
            && row.disc_number == Some(1)
            && row.disc_count == Some(1)
            && exact_artist_identity(&row.artist_name, lead)
            && row
                .collection_name
                .strip_suffix(" - Single")
                .is_some_and(|collection| title_key(collection) == title_key(title))
            && retail_mix(&row.track_name, title, guest)
            && (row.track_time_millis - duration * 1_000.0).abs() <= 120.0
    };
    let mut matches = hits.iter().filter(|row| valid_track(row));
    let hit = matches.next().ok_or("missing_exact_apple_single")?;
    if matches.next().is_some() || cancelled.load(Ordering::Acquire) {
        return Err("apple_single_search_inconclusive".into());
    }
    let id = hit.collection_id;
    let rows = discover(
        services,
        "lookup",
        &[
            ("id", &id.to_string()),
            ("entity", "song"),
            ("country", "us"),
            ("limit", "20"),
        ],
    )
    .await?;
    let [collection, track] = rows.as_slice() else {
        return Err("apple_single_roster_incomplete".into());
    };
    let year = date_year(&track.release_date).ok_or("missing_apple_single_year")?;
    let product_code =
        artwork_product_code(&collection.artwork_url100).ok_or("missing_catalog_product_code")?;
    if collection.wrapper_type != "collection"
        || collection.collection_id != id
        || collection.track_count != 1
        || collection.collection_name != track.collection_name
        || !exact_artist_identity(&collection.artist_name, lead)
        || date_year(&collection.release_date) != Some(year)
        || date_year(&hit.release_date) != Some(year)
        || track.collection_id != id
        || track.track_id != hit.track_id
        || !valid_track(track)
        || artwork_product_code(&track.artwork_url100).as_ref() != Some(&product_code)
    {
        return Err("apple_single_roster_conflicts".into());
    }
    if !retail_artwork_matches(folder, &rows, id).await? {
        return Err("catalog_single_artwork_unverified".into());
    }
    let full = raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled)
        .await
        .map_err(|_| "local_audio_unavailable")?;
    if aligned_preview_match(&track.preview_url, &full, cancelled).await != Some(true) {
        return Err("catalog_single_preview_unverified".into());
    }
    if cancelled.load(Ordering::Acquire) {
        return Ok(evidence);
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "catalog_client_unavailable")?;
    let endpoint = format!("https://api.deezer.com/album/upc:{product_code}");
    let url = reqwest::Url::parse(&endpoint).expect("validated numeric product code");
    let detail: Value = serde_json::from_slice(&fetch(&client, url, &[]).await?)
        .map_err(|_| "invalid_corroborating_catalog")?;
    let partner = deezer_single(
        &detail,
        &product_code,
        title,
        lead,
        guest,
        year,
        track.track_time_millis,
    )
    .ok_or("deezer_single_unconfirmed")?;
    for (authority, reference) in [
        (
            "Apple Music",
            format!("https://music.apple.com/us/album/{id}?i={}", track.track_id),
        ),
        ("Deezer", format!("https://www.deezer.com/album/{partner}")),
    ] {
        observe(
            local,
            &mut evidence.observations,
            Field::Year,
            json!(year),
            authority,
            &reference,
        );
    }
    evidence.diagnostic = json!({"status":"verified_catalog_single_year","appleAlbum":id,
        "appleTrack":track.track_id,"deezerAlbum":partner,"productCode":product_code,"year":year,
        "appleGenre":track.primary_genre_name,"deezerGenres":detail["genres"]["data"]
            .as_array().into_iter().flatten().filter_map(|genre| genre["name"].as_str()).collect::<Vec<_>>()});
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_product_code_is_only_a_locator_from_a_checked_storefront_artwork_url() {
        let path = "/image/thumb/Music/v4/abc/8433391017951.jpg/100x100bb.jpg";
        let address = |host: &str| format!("https://{host}{path}");
        assert_eq!(
            artwork_product_code(&address("is1-ssl.mzstatic.com")).as_deref(),
            Some("8433391017951")
        );
        assert!(artwork_product_code(&address("example.com")).is_none());
        assert!(
            artwork_product_code(&address("is1-ssl.mzstatic.com").replace("7951", "7952"))
                .is_none()
        );
    }

    #[test]
    fn corroboration_checks_the_product_recording_credits_roster_and_year() {
        let title = "Song (Nightclub Extended Mix)";
        let product = "8433391017951";
        let mut single = json!({
            "id":22,"upc":product,"record_type":"single","nb_tracks":1,"title":title,
            "release_date":"2012-03-06","artist":{"name":"Lead"},
            "contributors":[{"name":"Lead","role":"Main"},{"name":"Guest","role":"Featured"}],
            "tracks":{"data":[{"id":42,"title":title,"duration":585,
                              "artist":{"name":"Lead"},"album":{"id":22}}]}
        });
        let bind =
            |row: &Value| deezer_single(row, product, title, "Lead", "Guest", "2012", 585091.0);
        assert_eq!(bind(&single), Some(22));
        single["release_date"] = "2013-03-06".into();
        assert_eq!(bind(&single), None);
        single["release_date"] = "2012-03-07".into();
        single["tracks"]["data"][0]["title"] = "Song (Nightclub Radio Edit)".into();
        assert_eq!(bind(&single), None);
        single["tracks"]["data"][0]["title"] = title.into();
        single["tracks"]["data"][0]["duration"] = 580.into();
        assert_eq!(bind(&single), None);
        single["tracks"]["data"][0]["duration"] = 585.into();
        single["contributors"][1]["name"] = "Other".into();
        assert_eq!(bind(&single), None);
        single["contributors"][1]["name"] = "Guest".into();
        single["nb_tracks"] = 2.into();
        assert_eq!(bind(&single), None);
    }

    #[test]
    fn apple_guest_is_distinct_from_the_exact_mix_qualifier() {
        let title = "Song (Nightclub Extended Mix)";
        assert!(retail_mix(
            "Song (feat. Guest) [Nightclub Extended Mix]",
            title,
            "Guest"
        ));
        assert!(!retail_mix(
            "Song (feat. Guest) [Nightclub Radio Edit]",
            title,
            "Guest"
        ));
        assert!(!retail_mix(
            "Song (feat. Other) [Nightclub Extended Mix]",
            title,
            "Guest"
        ));
    }
}
