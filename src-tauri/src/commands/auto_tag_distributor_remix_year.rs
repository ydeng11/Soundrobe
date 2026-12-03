use super::*;
use image::Pixel;

// The title still includes the song, remixer and mix name. Allow the catalog
// to spell the terminal "remix" as "mix" and expand a named mix to "extended".
fn named_mix(title: &str) -> Option<(String, Vec<String>)> {
    let (song, variant) = split_ending_qualifier(title)?;
    let song = title_key(song);
    let variant = title_key(variant);
    let (name, suffix) = variant.rsplit_once(' ')?;
    let words: Vec<_> = name.split_whitespace().collect();
    if !matches!(suffix, "mix" | "remix")
        || words
            .iter()
            .any(|word| matches!(*word, "dub" | "edit" | "instrumental" | "radio" | "short"))
    {
        return None;
    }
    let words: Vec<_> = words
        .into_iter()
        .filter(|word| *word != "extended")
        .map(str::to_owned)
        .collect();
    (!song.is_empty() && words.len() >= 3).then_some((song, words))
}

fn official_mix_year<'a>(
    release: &'a Value,
    album: &str,
    artist: &str,
    input: &(String, Vec<String>),
    duration_ms: u64,
) -> Result<Option<(&'a str, &'a str)>, &'static str> {
    if release["status"] != "Official"
        || !exact_credit(release, artist)
        || !release["title"]
            .as_str()
            .is_some_and(|title| title_key(title) == format!("{} remixes", title_key(album)))
        || !digital_media(release)
    {
        return Ok(None);
    }
    let mut matched = None;
    for medium in release["media"].as_array().ok_or("missing_media")? {
        let tracks = medium["tracks"]
            .as_array()
            .ok_or("missing_release_tracklist")?;
        if tracks.is_empty() || medium["track-count"].as_u64() != Some(tracks.len() as u64) {
            return Err("incomplete_release_tracklist");
        }
        for row in tracks {
            if row["title"].as_str().and_then(named_mix).as_ref() != Some(input)
                || !exact_credit(row, artist)
            {
                continue;
            }
            let length = row["length"]
                .as_u64()
                .ok_or("release_track_length_missing")?;
            if length.abs_diff(duration_ms) > 2_000 {
                continue;
            }
            let recording = row["recording"]["id"]
                .as_str()
                .filter(|id| id.parse::<Uuid>().is_ok())
                .ok_or("release_track_recording_missing")?;
            let year = release["date"]
                .as_str()
                .and_then(date_year)
                .ok_or("release_year_missing")?;
            if matched.replace((year, recording)).is_some() {
                return Err("ambiguous_release_track");
            }
        }
    }
    Ok(matched)
}

fn same_cover(local: &[u8], distributor: &[u8]) -> Option<()> {
    let local = linked_single::normalized_art(local, false)?;
    let distributor = linked_single::normalized_art(distributor, false)?;
    // This corroborating comparison allows mild tone changes, with both a
    // bounded RGB error and near-identical spatial luminance.
    let n = local.as_raw().len();
    let error: usize = local
        .as_raw()
        .iter()
        .zip(distributor.as_raw())
        .map(|(&a, &b)| a.abs_diff(b) as usize)
        .sum();
    if error > n * 16 {
        return None;
    }
    let luma = |pixel: &image::Rgb<u8>| f64::from(pixel.to_luma().0[0]);
    let count = (local.width() * local.height()) as f64;
    let mean_a = local.pixels().map(luma).sum::<f64>() / count;
    let mean_b = distributor.pixels().map(luma).sum::<f64>() / count;
    let (var_a, var_b, covariance) = local.pixels().zip(distributor.pixels()).fold(
        (0.0, 0.0, 0.0),
        |(var_a, var_b, covariance), (a, b)| {
            let x = luma(a) - mean_a;
            let y = luma(b) - mean_b;
            (var_a + x * x, var_b + y * y, covariance + x * y)
        },
    );
    (var_a.min(var_b) >= count * 16.0 && covariance >= 0.995 * (var_a * var_b).sqrt()).then_some(())
}

pub(in super::super::super) async fn gather<'a>(
    folder: &Path,
    local: &LocalTrack,
    candidates: impl Iterator<Item = &'a AlbumCandidate>,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut evidence = ProgramEvidence::default();
    if !local.fields.contains(&Field::Year)
        || services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || services.providers.musicbrainz_base() != "https://musicbrainz.org/ws/2"
        || cancelled.load(Ordering::Acquire)
    {
        return Ok(evidence);
    }
    let Some(title) = local.track.title.as_deref() else {
        return Ok(evidence);
    };
    let Some(input) = named_mix(title).filter(|(song, _)| *song == title_key(&local.album)) else {
        return Ok(evidence);
    };
    let credits = split_collaborative_artists(&local.track.artist, &local.track.artists);
    if !matches!(credits.as_slice(), [lead] if exact_artist_identity(lead, &local.album_artist))
        || !distributor_file(local)
    {
        return Ok(evidence);
    }
    let family = format!("{} remixes", title_key(&local.album));
    let artist = &local.album_artist;
    let releases: BTreeSet<_> = candidates
        .filter(|candidate| {
            candidate.source == LookupSource::Musicbrainz
                && candidate
                    .album
                    .as_deref()
                    .is_some_and(|name| title_key(name) == family)
                && candidate
                    .artist
                    .as_deref()
                    .is_some_and(|name| exact_artist_identity(name, artist))
        })
        .map(|candidate| {
            candidate
                .musicbrainz_album_id
                .as_deref()
                .and_then(|id| id.parse::<Uuid>().ok())
                .ok_or("invalid_release_id")
        })
        .collect::<Result<_, _>>()?;
    if !(1..=5).contains(&releases.len()) {
        return Err("official_remix_shortlist_inconclusive".into());
    }
    let (bytes, duration_ms) = local
        .track
        .source
        .as_ref()
        .and_then(|source| album_assets::mp3_asset(&source.path))
        .ok_or("distributor_mp3_unbound")?;
    let artwork = linked_single::folder_artwork(folder).ok_or("local_artwork_unavailable")?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let query = format!("{artist} {}", local.album);
    let rows = search_programs(&http, &query, "100").await?;
    let ids: BTreeSet<_> = rows
        .iter()
        .filter(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| exact_album_identity(name, &local.album))
                && row["artist"]
                    .as_str()
                    .is_some_and(|name| exact_artist_identity(name, artist))
        })
        .map(|row| {
            row["albumid"]
                .as_str()
                .filter(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
                .ok_or("invalid_distributor_program_id")
        })
        .collect::<Result<_, _>>()?;
    if !(1..=3).contains(&ids.len()) {
        return Err("distributor_program_inconclusive".into());
    }
    let mut asset = None;
    for id in ids {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled".into());
        }
        let program = get_program(&http, id).await?;
        if !exact_album_identity(&program.name, &local.album)
            || !exact_artist_identity(&program.artist, artist)
        {
            return Err("inconsistent_distributor_program".into());
        }
        for song in &program.musiclist {
            if catalog_title(&song.songname) != catalog_title(title)
                || !exact_artist_identity(&song.artist, artist)
                || song.duration.parse::<u64>().ok() != Some((duration_ms + 500) / 1000)
                || album_assets::numbered_size(song, bytes) != Some(true)
            {
                continue;
            }
            if asset
                .replace((id, song.musicrid.clone(), program.issued.clone()))
                .is_some()
            {
                return Err("ambiguous_distributor_asset".into());
            }
            same_cover(
                &artwork,
                &album_assets::distributor_artwork(&http, &program).await?,
            )
            .ok_or("distributor_artwork_unbound")?;
        }
    }
    let (id, asset_id, issued) = asset.ok_or("distributor_mp3_unbound")?;
    let year = date_year(&issued).ok_or("distributor_year_missing")?;

    let mut proof = None;
    for release_id in releases {
        let detail = mb_json(
            services,
            Some(release_id),
            &[
                ("inc", "recordings artist-credits".into()),
                ("fmt", "json".into()),
            ],
            cancelled,
        )
        .await?;
        if detail["id"].as_str() != Some(release_id.to_string().as_str()) {
            return Err("inconsistent_official_release".into());
        }
        if let Some((release_year, recording)) =
            official_mix_year(&detail, &local.album, artist, &input, duration_ms)?
        {
            if release_year != year || proof.as_ref().is_some_and(|(_, prior)| prior != recording) {
                return Err("conflicting_official_remix".into());
            }
            proof = Some((release_id, recording.to_owned()));
        }
    }
    let (release_id, recording) = proof.ok_or("official_remix_unconfirmed")?;
    for (authority, reference) in [
        ("Kuwo", format!("https://www.kuwo.cn/album_detail/{id}")),
        (
            "MusicBrainz",
            format!("https://musicbrainz.org/release/{release_id}"),
        ),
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
    evidence.diagnostic = json!({"status":"verified_distributor_remix_year","distributorAlbum":id,
        "distributorAsset":asset_id,"musicbrainzRelease":release_id.to_string(),"recording":recording,
        "durationMs":duration_ms,"assetBytes":bytes,"year":year});
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remix_artwork_requires_shared_detail_and_limits_tone_changes() {
        fn square(pixel: impl Fn(u32, u32) -> u8) -> Vec<u8> {
            let image = image::RgbImage::from_fn(64, 64, |x, y| image::Rgb([pixel(x, y); 3]));
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            bytes.into_inner()
        }
        let original = square(|x, y| (x * 3 + y) as u8);
        let lighter = square(|x, y| (x * 3 + y + 10).min(255) as u8);
        let too_light = square(|x, y| (x * 3 + y + 24).min(255) as u8);
        let different = square(|x, y| (x + y * 3) as u8);
        let flat = square(|_, _| 128);
        assert!(same_cover(&original, &lighter).is_some());
        assert!(same_cover(&original, &too_light).is_none());
        assert!(same_cover(&original, &different).is_none());
        assert!(same_cover(&flat, &flat).is_none());
    }

    #[test]
    fn complete_official_remix_roster_distinguishes_the_named_vocal_mix_from_the_dub() {
        let credit = json!([{"name":"Lead"}]);
        let track = |title: &str, id: &str, duration| {
            json!({
                "title":title,"artist-credit":credit,"length":duration,
                "recording":{"id":id,"title":title}
            })
        };
        let vocal = "10000000-0000-4000-8000-000000000001";
        let dub = "10000000-0000-4000-8000-000000000002";
        let input = named_mix("Song (Alex Taylor Gold Remix)").unwrap();
        let mut issue = json!({
            "title":"Song (Remixes)","status":"Official","artist-credit":credit,"date":"2009-03-02",
            "media":[{"format":"Digital Media","position":1,"track-count":2,"tracks":[
                track("Song (Alex Taylor extended Gold mix)", vocal, 412000),
                track("Song (Alex Taylor Gold dub)", dub, 412000)
            ]}]
        });
        assert_eq!(
            official_mix_year(&issue, "Song", "Lead", &input, 413676),
            Ok(Some(("2009", vocal)))
        );
        assert_eq!(
            official_mix_year(&issue, "Song", "Lead", &input, 414001),
            Ok(None)
        );
        issue["media"][0]["tracks"][0]["title"] = "Song (Alex Taylor Gold Radio Mix)".into();
        assert_eq!(
            official_mix_year(&issue, "Song", "Lead", &input, 413676),
            Ok(None)
        );
        issue["media"][0]["tracks"][0] = issue["media"][0]["tracks"][1].clone();
        assert_eq!(
            official_mix_year(&issue, "Song", "Lead", &input, 413676),
            Ok(None)
        );
        issue["media"][0]["tracks"][0] = track("Song (Alex Taylor Gold mix)", vocal, 412000);
        issue["media"][0]["tracks"][1] = issue["media"][0]["tracks"][0].clone();
        assert!(official_mix_year(&issue, "Song", "Lead", &input, 413676).is_err());
        issue["media"][0]["track-count"] = 3.into();
        assert!(official_mix_year(&issue, "Song", "Lead", &input, 413676).is_err());
        assert!(named_mix("Song (Alex Taylor Gold Dub Mix)").is_none());
    }
}
