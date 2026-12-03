//! Verify a locally identified one-track release against its linked digital edition.
use super::interlude_program::{aligned_preview_match, ProgramEvidence};
use super::*;
use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};
use base64::Engine as _;
use std::io::{BufReader, Cursor, Read};

const MAX_RESPONSE: usize = 1024 * 1024;

struct DigitalSingle {
    title: String,
    primary: String,
    year: String,
    track: TrackCandidate,
    cover: reqwest::Url,
}

fn spotify_album_id(link: &str) -> Option<String> {
    let link = reqwest::Url::parse(link).ok()?;
    let id = link.path().strip_prefix("/album/")?;
    (link.scheme() == "https"
        && link.host_str() == Some("open.spotify.com")
        && link.port().is_none()
        && link.username().is_empty()
        && link.password().is_none()
        && link.query().is_none()
        && link.fragment().is_none()
        && id.len() == 22
        && id.bytes().all(|b| b.is_ascii_alphanumeric()))
    .then(|| id.to_owned())
}

fn credit_names(value: &Value) -> Option<Vec<String>> {
    value["artists"]["items"]
        .as_array()?
        .iter()
        .map(|row| row["profile"]["name"].as_str().map(str::to_owned))
        .collect()
}

fn without_guest_suffix(title: &str) -> &str {
    title
        .trim()
        .strip_suffix([')', ']'])
        .and_then(|title| title.rsplit_once(['(', '[']))
        .filter(|(_, suffix)| {
            let suffix = suffix.trim().to_ascii_lowercase();
            ["feat. ", "feat ", "featuring "]
                .iter()
                .any(|prefix| suffix.starts_with(prefix))
        })
        .map_or(title, |(name, _)| name.trim_end())
}

fn digital_single(html: &str, album_id: &str) -> Option<DigitalSingle> {
    static STATE: OnceLock<Regex> = OnceLock::new();
    let state = STATE.get_or_init(|| {
        Regex::new(r#"<script\b[^>]*\bid="initialState"[^>]*>([A-Za-z0-9+/=]+)</script>"#).unwrap()
    });
    let mut matches = state.captures_iter(html);
    let encoded = matches.next()?.get(1)?.as_str();
    if matches.next().is_some() {
        return None;
    }
    let data: Value = serde_json::from_slice(
        &base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?,
    )
    .ok()?;
    let uri = format!("spotify:album:{album_id}");
    let album = &data["entities"]["items"][&uri];
    let [entry] = album["tracksV2"]["items"].as_array()?.as_slice() else {
        return None;
    };
    let track = &entry["track"];
    if album["id"].as_str() != Some(album_id)
        || album["uri"].as_str() != Some(uri.as_str())
        || album["type"].as_str() != Some("SINGLE")
        || album["tracksV2"]["totalCount"].as_u64() != Some(1)
        || track["trackNumber"].as_u64() != Some(1)
        || track["discNumber"].as_u64() != Some(1)
    {
        return None;
    }
    let cover = album["coverArt"]["sources"]
        .as_array()?
        .iter()
        .find(|image| {
            image["width"].as_u64() == Some(64) && image["height"].as_u64() == Some(64)
        })?;
    let cover = reqwest::Url::parse(cover["url"].as_str()?).ok()?;
    let key = cover.path().strip_prefix("/image/")?;
    if cover.scheme() != "https"
        || cover.host_str() != Some("i.scdn.co")
        || cover.port().is_some()
        || !cover.username().is_empty()
        || cover.password().is_some()
        || cover.query().is_some()
        || cover.fragment().is_some()
        || key.len() != 40
        || !key.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let artists = credit_names(track)?;
    Some(DigitalSingle {
        title: album["name"].as_str()?.into(),
        primary: credit_names(album)?.into_iter().next()?,
        year: album["date"]["year"].as_u64()?.to_string(),
        track: TrackCandidate {
            title: Some(without_guest_suffix(track["name"].as_str()?).into()),
            artist: artists.first().cloned(),
            artists,
            length: Some(track["duration"]["totalMilliseconds"].as_f64()?),
            ..Default::default()
        },
        cover,
    })
}

async fn read_response(client: &reqwest::Client, url: reqwest::Url) -> Option<Vec<u8>> {
    let mut response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_RESPONSE {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

pub(super) fn normalized_art(bytes: &[u8], allow_near_square: bool) -> Option<image::RgbImage> {
    let mut decode = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(24 * 1024 * 1024);
    decode.limits(limits);
    let pixels = decode.decode().ok()?;
    let aspect_difference = pixels.width().abs_diff(pixels.height());
    (pixels.width().min(pixels.height()) >= 64
        && (aspect_difference == 0
            || (allow_near_square && aspect_difference * 100 <= pixels.width().max(pixels.height()))))
    .then(|| {
        pixels
            .resize_exact(64, 64, image::imageops::FilterType::Triangle)
            .into_rgb8()
    })
}

pub(super) fn artwork_matches(left: &[u8], right: &[u8], allow_near_square: bool) -> Option<()> {
    let left = normalized_art(left, allow_near_square)?;
    let right = normalized_art(right, allow_near_square)?;
    let diff: usize = left
        .as_raw()
        .iter()
        .zip(right.as_raw())
        .map(|(&a, &b)| a.abs_diff(b) as usize)
        .sum();
    (diff <= left.as_raw().len() * 4).then_some(())
}

pub(super) fn same_artwork(folder: &Path, reference: &[u8]) -> Option<()> {
    artwork_matches(&folder_artwork(folder)?, reference, false)
}

pub(super) fn folder_artwork(folder: &Path) -> Option<Vec<u8>> {
    let name = folder.file_name()?.to_str()?;
    let path = folder.join(format!("{name}.jpg"));
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    BufReader::new(std::fs::File::open(path).ok()?)
        .take((MAX_RESPONSE + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_RESPONSE {
        return None;
    }
    Some(bytes)
}

fn matches_credit(local: &LocalTrack, remote: &TrackCandidate) -> bool {
    let local = split_collaborative_artists(&local.track.artist, &local.track.artists);
    let remote = split_collaborative_artists(&remote.artist, &remote.artists);
    !local.is_empty()
        && local
            .iter()
            .all(|name| remote.iter().any(|r| exact_artist_identity(name, r)))
}

fn competing_native_medium(local: &LocalTrack, album: &AlbumCandidate, recording: &str) -> bool {
    album
        .album
        .as_deref()
        .is_some_and(|name| exact_album_identity(name, &local.album))
        && album.tracks.iter().any(|track| {
            !is_video_medium(track.media_type.as_deref())
                && (track.musicbrainz_track_id.as_deref() == Some(recording)
                    || matched_recording(local, track, album.source == LookupSource::Musicbrainz)
                        != RecordingMatch::None)
                && (track.disc_number.is_some_and(|disc| disc != 1)
                    || (album.source == LookupSource::Musicbrainz
                        && !complete_musicbrainz_media(album)))
        })
}

pub(super) async fn gather<'a>(
    folder: &Path,
    local: &LocalTrack,
    retail: &[AppleTrack],
    native_candidates: impl Iterator<Item = &'a AlbumCandidate>,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> ProgramEvidence {
    let mut evidence = ProgramEvidence::default();
    let Some((recording, year)) = local
        .track
        .musicbrainz_track_id
        .as_deref()
        .zip(local.year.as_deref())
    else {
        return evidence;
    };
    let Some(name) = local.track.title.as_deref() else {
        return evidence;
    };
    if !local.fields.contains(&Field::DiscNumber)
        || !exact_album_identity(&local.album, name)
        || folder
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| !exact_album_identity(name, &local.album))
        || local.track.tagged_track_number != Some(1)
        || local.track.tagged_track_total.is_some_and(|n| n != 1)
        || local.track.disc_total.is_some_and(|n| n != 1)
    {
        return evidence;
    }
    if native_candidates
        .into_iter()
        .any(|album| competing_native_medium(local, album, recording))
    {
        evidence.diagnostic = json!({"status":"competing_medium"});
        return evidence;
    }
    let provider = MusicBrainzClient::at(
        services.providers.http(),
        services.providers.musicbrainz_base(),
    );
    let releases = match provider.recording_release_titles(recording).await {
        Ok(rows) => rows,
        Err(reason) => {
            evidence.diagnostic =
                json!({"status":"recording_release_inventory_unavailable","reason":reason});
            return evidence;
        }
    };
    let candidates: BTreeSet<_> = releases
        .iter()
        .filter(|(_, release)| exact_album_identity(release, &local.album))
        .map(|(id, _)| id)
        .collect();
    let (Some(id), None) = (candidates.first(), candidates.iter().nth(1)) else {
        evidence.diagnostic =
            json!({"status":"single_release_identity_inconclusive","matches":candidates});
        return evidence;
    };
    let id = id.as_str();
    if local
        .musicbrainz_release_id
        .as_deref()
        .is_some_and(|captured| captured != id)
        || local.discogs_release_id.is_some()
        || cancelled.load(Ordering::Acquire)
    {
        return evidence;
    }
    let (release, links) = match provider.linked_digital_single(id).await {
        Ok(valid) => valid,
        Err(reason) => {
            evidence.diagnostic =
                json!({"status":"single_release_detail_unavailable","release":id,"reason":reason});
            return evidence;
        }
    };
    let native = musicbrainz_candidate(release);
    let [track] = native.tracks.as_slice() else {
        return evidence;
    };
    let partners: BTreeSet<_> = links
        .iter()
        .filter_map(|url| spotify_album_id(url))
        .collect();
    let (Some(partner), None) = (partners.first(), partners.iter().nth(1)) else {
        evidence.diagnostic = json!({"status":"independent_single_not_linked","release":id});
        return evidence;
    };
    if native.year.as_deref() != Some(year)
        || native
            .album
            .as_deref()
            .is_none_or(|title| !exact_album_identity(title, &local.album))
        || split_collaborative_artists(&native.album_artist, &native.album_artists)
            .first()
            .is_none_or(|artist| !exact_artist_identity(artist, &local.album_artist))
        || track.musicbrainz_track_id.as_deref() != Some(recording)
        || track.track_number != Some(1)
        || track.disc_number != Some(1)
        || matched_recording(local, track, true) != RecordingMatch::Exact
        || !matches_credit(local, track)
    {
        evidence.diagnostic =
            json!({"status":"native_single_conflicts_with_local_tags","release":id});
        return evidence;
    }
    let partner_url = format!("https://open.spotify.com/album/{partner}");
    let Ok(client) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("Soundrobe/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(10))
        .build()
    else {
        return evidence;
    };
    let single = match read_response(
        &client,
        reqwest::Url::parse(&partner_url).expect("validated album ID"),
    )
    .await
    {
        Some(bytes) => String::from_utf8(bytes)
            .ok()
            .and_then(|html| digital_single(&html, partner)),
        None => None,
    };
    let Some(single) = single else {
        evidence.diagnostic =
            json!({"status":"linked_single_unavailable_or_incomplete","source":partner_url});
        return evidence;
    };
    if title_key(&single.title) != title_key(&local.album)
        || !exact_artist_identity(&single.primary, &local.album_artist)
        || single.year != year
        || matched_recording(local, &single.track, true) != RecordingMatch::Exact
        || !matches_credit(local, &single.track)
    {
        evidence.diagnostic =
            json!({"status":"linked_single_conflicts_with_local_tags","source":partner_url});
        return evidence;
    }
    let artwork = read_response(&client, single.cover).await;
    if artwork
        .as_deref()
        .and_then(|data| same_artwork(folder, data))
        .is_none()
    {
        evidence.diagnostic = json!({"status":"single_artwork_not_verified","source":partner_url});
        return evidence;
    }
    let Some(path) = local.track.source.as_ref().map(|s| &s.path) else {
        return evidence;
    };
    let Ok(full) = raw_fingerprint_file_with(&fpcalc_executable(), path, cancelled).await else {
        evidence.diagnostic = json!({"status":"local_audio_unavailable","source":partner_url});
        return evidence;
    };
    let mut matched_preview = None;
    for row in retail
        .iter()
        .filter(|row| {
            row.kind == "song"
                && row.track_id != 0
                && !row.preview_url.is_empty()
                && matched_recording(
                    local,
                    &TrackCandidate {
                        artist: Some(row.artist_name.clone()),
                        title: Some(without_guest_suffix(&row.track_name).into()),
                        length: Some(row.track_time_millis),
                        ..Default::default()
                    },
                    true,
                ) == RecordingMatch::Exact
        })
        .take(3)
    {
        if cancelled.load(Ordering::Acquire) {
            return evidence;
        }
        if aligned_preview_match(&row.preview_url, &full, cancelled).await == Some(true) {
            matched_preview = Some(row.track_id);
            break;
        }
    }
    let Some(preview) = matched_preview else {
        evidence.diagnostic =
            json!({"status":"single_recording_preview_not_verified","source":partner_url});
        return evidence;
    };
    observe(
        local,
        &mut evidence.observations,
        Field::DiscNumber,
        json!(1),
        "MusicBrainz",
        &format!("https://musicbrainz.org/release/{id}"),
    );
    observe(
        local,
        &mut evidence.observations,
        Field::DiscNumber,
        json!(1),
        "Spotify",
        &partner_url,
    );
    evidence.diagnostic = json!({"status":"verified_linked_single","release":id,
        "source":partner_url,"recordingMemberships":releases.len(),"previewTrackId":preview});
    evidence
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_single_requires_the_exact_product_and_one_explicit_medium() {
        let id = "1234567890123456789012";
        let uri = format!("spotify:album:{id}");
        let artists = json!({"items":[{"profile":{"name":"Artist"}}]});
        let mut row = json!({
            "id":id, "uri":uri, "name":"Song", "type":"SINGLE", "date":{"year":2014},
            "artists":artists,
            "tracksV2":{"totalCount":1,"items":[{"track":{
                "name":"Song", "artists":artists, "discNumber":1, "trackNumber":1,
                "duration":{"totalMilliseconds":273480}
            }}]},
            "coverArt":{"sources":[{"width":64,"height":64,
                "url":"https://i.scdn.co/image/0123456789abcdef0123456789abcdef01234567"
            }]}
        });
        let html = |row: &Value| {
            let data = json!({"entities":{"items":{uri.clone():row}}}).to_string();
            let encoded = base64::engine::general_purpose::STANDARD.encode(data);
            format!(r#"<script id="initialState" type="text/plain">{encoded}</script>"#)
        };
        assert_eq!(
            digital_single(&html(&row), id).unwrap().track.length,
            Some(273480.0)
        );
        assert!(digital_single(&html(&row), "1234567890123456789013").is_none());
        row["tracksV2"]["items"][0]["track"]["discNumber"] = json!(2);
        assert!(digital_single(&html(&row), id).is_none());
        row["tracksV2"]["items"][0]["track"]["discNumber"] = json!(1);
        row["tracksV2"]["totalCount"] = json!(2);
        assert!(digital_single(&html(&row), id).is_none());
    }

    #[test]
    fn linked_urls_must_be_unadorned_spotify_album_products() {
        let id = "1234567890123456789012";
        let album = format!("https://open.spotify.com/album/{id}");
        assert_eq!(spotify_album_id(&album).as_deref(), Some(id));
        assert!(spotify_album_id(&format!("{album}?to=elsewhere")).is_none());
        assert!(
            spotify_album_id(&format!("https://open.spotify.com.example/album/{id}")).is_none()
        );
        assert!(spotify_album_id(&format!("https://open.spotify.com/track/{id}")).is_none());
    }

    #[test]
    fn featured_billing_is_separate_from_a_remix_name() {
        assert_eq!(
            without_guest_suffix("Song Remix (feat. Guest)"),
            "Song Remix"
        );
        assert_eq!(
            without_guest_suffix("Song (Named Remix)"),
            "Song (Named Remix)"
        );
        assert_eq!(without_guest_suffix("Song [Clean]"), "Song [Clean]");
    }

    #[test]
    fn a_known_competing_recording_blocks_even_without_duration() {
        let local = LocalTrack {
            file_name: "Song.mp3".into(),
            album: "Single".into(),
            album_artist: "Artist".into(),
            year: Some("2014".into()),
            fields: vec![Field::DiscNumber],
            binding: String::new(),
            track: TrackCandidate::default(),
            musicbrainz_release_id: None,
            discogs_release_id: None,
        };
        let other = AlbumCandidate {
            album: Some("Single".into()),
            source: LookupSource::Musicbrainz,
            tracks: vec![TrackCandidate {
                musicbrainz_track_id: Some("same".into()),
                disc_number: Some(2),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(competing_native_medium(&local, &other, "same"));
        assert!(!competing_native_medium(&local, &other, "different"));
    }
}
