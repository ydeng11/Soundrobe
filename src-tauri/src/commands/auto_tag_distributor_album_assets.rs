//! Bind individually sourced MP3s in a mixed folder to a corroborated digital program.
use super::*;
use std::io::{Seek, SeekFrom};

fn gapless_duration_ms(frame: &[u8; 180], bytes: u64) -> Option<u64> {
    gapless_mpeg_duration_ms(frame, bytes, 320_000)
}

fn gapless_mpeg_duration_ms(frame: &[u8; 180], bytes: u64, bitrate: u64) -> Option<u64> {
    // A stereo MPEG-1 Layer III 44.1 kHz frame with no CRC.
    // The Info header must include frames, bytes, TOC and quality before LAME.
    let (header, byte_tolerance) = match bitrate {
        128_000 => (0x90, 0),
        320_000 => (0xe0, 1_045),
        _ => return None,
    };
    if frame[..2] != [0xff, 0xfb]
        || frame[2] & 0xfc != header
        || frame[3] & 0xc0 == 0xc0
        || &frame[36..44] != b"Info\0\0\0\x0f"
        || !(&frame[156..160] == b"LAME" || bitrate == 128_000 && &frame[156..160] == b"Lavc")
    {
        return None;
    }
    let frames = u64::from(u32::from_be_bytes(frame[44..48].try_into().ok()?));
    let reported = u64::from(u32::from_be_bytes(frame[48..52].try_into().ok()?));
    let frame_bytes = (frames + 1) * 144 * bitrate / 44_100;
    // The descriptor may include a short tail removed by the local tagger.
    if frames == 0 || reported.abs_diff(frame_bytes) > 2 || reported.abs_diff(bytes) > byte_tolerance {
        return None;
    }
    let delay = (u64::from(frame[177]) << 4) | (u64::from(frame[178]) >> 4);
    let padding = (u64::from(frame[178] & 15) << 8) | u64::from(frame[179]);
    if delay >= 1_152 || padding >= 2_304 {
        return None;
    }
    let samples = (frames * 1_152).checked_sub(delay + padding)?;
    (samples > 0).then_some((samples * 1_000 + 22_050) / 44_100)
}

pub(super) fn mp3_asset(path: &Path) -> Option<(u64, u64)> {
    read_mp3_asset(path, gapless_duration_ms)
}

pub(super) fn live_mp3_asset(path: &Path) -> Option<(u64, u64)> {
    read_mp3_asset(path, live_mp3_duration_ms)
}

fn live_mp3_duration_ms(frame: &[u8; 180], bytes: u64) -> Option<u64> {
    if frame[..2] != [0xff, 0xfb] || frame[2] & 0xfc != 0xe0 || frame[3] & 0xc0 == 0xc0
        || &frame[36..43] != b"Info\0\0\0" || !matches!(frame[43], 7 | 15)
    {
        return None;
    }
    let frames = u64::from(u32::from_be_bytes(frame[44..48].try_into().ok()?));
    let reported = u64::from(u32::from_be_bytes(frame[48..52].try_into().ok()?));
    let expected = (frames + 1) * 144 * 320_000 / 44_100;
    // Use encoded duration for these distributor assets. FFmpeg Info
    // headers may omit the quality field or the encoder delay and padding.
    (frames > 0 && reported == bytes && expected.abs_diff(reported) <= 2)
        .then(|| (frames * 1_152_000 + 22_050) / 44_100)
}

pub(super) fn exact_128_mp3_asset(path: &Path) -> Option<(u64, u64)> {
    read_mp3_asset(path, |frame, bytes| gapless_mpeg_duration_ms(frame, bytes, 128_000))
}

fn read_mp3_asset(path: &Path, duration: impl FnOnce(&[u8; 180], u64) -> Option<u64>) -> Option<(u64, u64)> {
    if !path.extension()?.eq_ignore_ascii_case("mp3") {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let mut header = [0; 10];
    file.read_exact(&mut header).ok()?;
    if &header[..3] != b"ID3" || !matches!(header[3], 3 | 4) {
        return None;
    }
    let start = u64::from(crate::commands::tracks::syncsafe_u32(&header[6..10])?)
        + if header[3] == 4 && header[5] & 0x10 != 0 {
            20
        } else {
            10
        };
    let trailer = length.checked_sub(128)?;
    if trailer < start + 180 {
        return None;
    }
    file.seek(SeekFrom::Start(trailer)).ok()?;
    let mut end = [0; 3];
    file.read_exact(&mut end).ok()?;
    let bytes = if &end == b"TAG" { trailer } else { length } - start;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut frame = [0; 180];
    file.read_exact(&mut frame).ok()?;
    Some((bytes, duration(&frame, bytes)?))
}

fn audio_title(name: &str) -> String {
    let normalized = crate::infra::text::comparison_text(name);
    let name = normalized.trim();
    let base = name
        .strip_suffix(')')
        .and_then(|title| title.rsplit_once('('))
        .filter(|(_, detail)| {
            let detail = detail.to_ascii_lowercase();
            detail == "album version"
                || detail.starts_with("from the motion picture ")
                || detail.starts_with("from \"")
        })
        .map_or(name, |(base, _)| base);
    title_key(base)
}

fn same_audio_title(left: &str, right: &str) -> bool {
    use crate::commands::auto_tag_acoustid::versions_compatible;
    if !versions_compatible(left, right) || !versions_compatible(right, left) {
        return false;
    }
    let left = audio_title(left);
    let right = audio_title(right);
    !left.is_empty()
        && (left == right
            || latin_key(&left)
                .zip(latin_key(&right))
                .is_some_and(|(a, b)| a == b))
}

fn credit_names(artist: &str) -> Vec<String> {
    let artist = crate::infra::text::comparison_text(artist);
    crate::state::providers::split_artist_name_occurrences(&[artist])
}

fn retail_credits(row: &AppleTrack) -> Vec<String> {
    let mut credits = credit_names(&row.artist_name);
    if let Some(guest) = super::super::distributor_credits::featured_credit(&row.track_name) {
        credits.extend(credit_names(guest));
    }
    credits
}

fn credits_agree(left: &[String], right: &[String]) -> bool {
    !left.is_empty()
        && left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            exact_artist_identity(left, right)
                || latin_key(&title_key(left))
                    .zip(latin_key(&title_key(right)))
                    .is_some_and(|(a, b)| a == b)
        })
}

fn retail_audio_layout<'a>(
    program: &Program,
    rows: &'a [AppleTrack],
    collection: &AppleTrack,
) -> Option<Vec<&'a AppleTrack>> {
    complete_retail_collection(rows, collection.collection_id)?;
    if edition_key(&program.name) != edition_key(&collection.collection_name)
        || !exact_artist_identity(&program.artist, &collection.artist_name)
        || program.release_year() != date_year(&collection.release_date)
    {
        return None;
    }
    let (mut audio, mut videos): (Vec<_>, Vec<_>) = rows
        .iter()
        .filter(|row| row.collection_id == collection.collection_id && row.wrapper_type == "track")
        .partition(|row| row.kind == "song");
    audio.sort_by_key(|row| row.track_number);
    videos.sort_by_key(|row| row.track_number);
    let discs = if videos.is_empty() { 1 } else { 2 };
    let total = audio.len() as u32;
    if audio.len() != program.musiclist.len()
        || !videos.iter().enumerate().all(|(i, row)| {
            row.disc_number == Some(2)
                && row.disc_count == Some(2)
                && row.track_number == Some(i as u32 + 1)
        })
        || !audio
            .iter()
            .zip(&program.musiclist)
            .enumerate()
            .all(|(i, (row, song))| {
                let number = i as u32 + 1;
                row.disc_number == Some(1)
                    && row.disc_count == Some(discs)
                    && row.track_number == Some(number)
                    && row.track_count == total
                    && song.track.parse::<u32>().ok() == Some(number)
                    && same_audio_title(&song.songname, &row.track_name)
                    && credits_agree(&credit_names(&song.artist), &retail_credits(row))
                    && song.duration.parse::<f64>().is_ok_and(|seconds| {
                        (row.track_time_millis - seconds * 1_000.0).abs() < 2_000.0
                    })
            })
    {
        return None;
    }
    Some(audio)
}

pub(super) fn numbered_size(song: &Song, bytes: u64) -> Option<bool> {
    let mut formats = song
        .format_info
        .split(';')
        .filter(|format| {
            format.split(',').any(|part| part == "bitrate:320")
                && format.split(',').any(|part| part == "format:mp3")
                && format
                    .split(',')
                    .filter_map(|part| part.strip_prefix("size:"))
                    .any(|value| {
                        value
                            .strip_suffix("Mb")
                            .and_then(|size| size.parse::<f64>().ok())
                            .is_some_and(|size| size.is_finite() && size > 0.0)
                    })
        })
        .peekable();
    formats.peek()?;
    Some(formats.any(|format| format_size_matches(format, "mp3", bytes)))
}

fn alternate_source_occurrence(
    program: &Program,
    title: &str,
    credits: &[String],
    bytes: u64,
    duration: u64,
    position: u32,
    year: &str,
) -> (bool, bool) {
    let mut unresolved = false;
    let mut distinguished = false;
    for row in &program.musiclist {
        if !row.track.parse::<u32>().is_ok_and(|candidate| {
            candidate > 0 && (candidate != position || program.release_year() != Some(year))
        }) || !same_audio_title(title, &row.songname)
            || !credits_agree(credits, &credit_names(&row.artist))
            || row
                .duration
                .parse::<u64>()
                .is_ok_and(|seconds| seconds.abs_diff(duration / 1_000) > 1)
        {
            continue;
        }
        match numbered_size(row, bytes) {
            Some(false) => distinguished = true,
            _ => unresolved = true,
        }
    }
    (unresolved, distinguished)
}

fn corroborates_disc(release: &Value, issue: &IssueQuery<'_>, audio: &[&AppleTrack]) -> bool {
    if !issue.digital(release) {
        return false;
    }
    let Some([medium]) = release["media"].as_array().map(Vec::as_slice) else {
        return false;
    };
    let Some(tracks) = medium["tracks"].as_array() else {
        return false;
    };
    medium["position"] == 1
        && positive_position(&medium["track-count"]) == Some(tracks.len() as u32)
        && tracks.len() >= audio.len()
        && tracks
            .iter()
            .enumerate()
            .all(|(i, row)| positive_position(&row["position"]) == Some(i as u32 + 1))
        && tracks.iter().zip(audio).all(|(track, row)| {
            track["recording"]["video"] == false
                && track["title"]
                    .as_str()
                    .is_some_and(|title| same_audio_title(title, &row.track_name))
                && track["artist-credit"].as_array().is_some_and(|credits| {
                    let credits = credits
                        .iter()
                        .filter_map(|credit| credit["name"].as_str())
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    credits_agree(&credits, &retail_credits(row))
                })
        })
}

async fn disc_source(
    local: &LocalTrack,
    collection: &AppleTrack,
    audio: &[&AppleTrack],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<Uuid, String> {
    let edition = edition_key(&collection.collection_name);
    let date = collection
        .release_date
        .get(..10)
        .ok_or("missing_retail_date")?;
    let issue = IssueQuery {
        edition: &edition,
        artist: &local.album_artist,
        date,
    };
    let quoted = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
    let query = format!(
        "release:\"{}\" AND artist:\"{}\" AND format:\"Digital Media\" AND date:{date}",
        quoted(&local.album),
        quoted(&local.album_artist)
    );
    let search = mb_json(
        services,
        None,
        &[
            ("query", query),
            ("fmt", "json".into()),
            ("limit", "10".into()),
        ],
        cancelled,
    )
    .await?;
    let releases = search["releases"]
        .as_array()
        .ok_or("missing_medium_search")?;
    if search["count"].as_u64() != Some(releases.len() as u64) || releases.len() > 4 {
        return Err("incomplete_medium_search".into());
    }
    let mut unavailable = None;
    for row in releases.iter().filter(|row| issue.digital(row)) {
        let id = row["id"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or("invalid_medium_release")?;
        let detail = mb_json(
            services,
            Some(id),
            &[
                ("inc", "recordings+artist-credits".into()),
                ("fmt", "json".into()),
            ],
            cancelled,
        )
        .await;
        let detail = match detail {
            Ok(detail) => detail,
            Err(reason) => {
                unavailable = Some(reason);
                continue;
            }
        };
        if detail["id"] == id.to_string() && corroborates_disc(&detail, &issue, audio) {
            return Ok(id);
        }
    }
    Err(unavailable.unwrap_or_else(|| "no_corroborating_audio_medium".into()))
}

pub(super) async fn distributor_artwork(http: &reqwest::Client, program: &Program) -> Result<Vec<u8>, String> {
    let mut cover = cover_url(&program.hts_img).ok_or("untrusted_distributor_artwork")?;
    match fetch(http, cover.clone(), &[]).await {
        Err(reason) if reason == "request_failed" && cover.host_str() != Some("img2.kuwo.cn") => {
            // Known replicas share the exact catalog artwork path.
            cover
                .set_host(Some("img2.kuwo.cn"))
                .map_err(|_| "untrusted_distributor_artwork")?;
            fetch(http, cover, &[]).await
        }
        result => result,
    }
}

pub(super) async fn gather(
    folder: &Path,
    tracks: &[LocalTrack],
    first: &LocalTrack,
    edition: &str,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut evidence = ProgramEvidence::default();
    if !(5..=MAX_TRACKS).contains(&tracks.len())
        || folder
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| edition_key(name) != edition)
    {
        return Ok(evidence);
    }
    let input: Vec<_> = tracks
        .iter()
        .filter_map(|local| {
            if edition_key(&local.album) != edition
                || !exact_artist_identity(&local.album_artist, &first.album_artist)
                || !distributor_file(local)
            {
                return None;
            }
            let (bytes, duration) = mp3_asset(&local.track.source.as_ref()?.path)?;
            let title = local.track.title.as_deref()?;
            let credits = split_collaborative_artists(&local.track.artist, &local.track.artists);
            Some((local, title, credits, bytes, duration))
        })
        .collect();
    if input.len() < 4 || input.len() == tracks.len() {
        return Ok(evidence);
    }

    // Match the escaped exported basename while requiring one unambiguous sidecar.
    let notes: Vec<_> = std::fs::read_dir(folder)
        .map_err(|_| "unavailable_distributor_note")?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix("简介.txt"))
                .is_some_and(|name| edition_key(name) == edition)
        })
        .take(2)
        .collect();
    let [note] = notes.as_slice() else {
        return Ok(evidence);
    };
    let note =
        description(&read_description_file(&note.path()).ok_or("unavailable_distributor_note")?);
    if note.chars().count() < 80 {
        return Ok(evidence);
    }
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let query = format!("{} {}", first.album_artist, first.album);
    let search = search_programs(&http, &query, "100").await?;
    let ids: BTreeSet<_> = search
        .iter()
        .filter(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| edition_key(name) == edition)
                && row["artist"]
                    .as_str()
                    .is_some_and(|artist| exact_artist_identity(artist, &first.album_artist))
        })
        .map(|row| {
            row["albumid"]
                .as_str()
                .filter(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
                .ok_or("invalid_distributor_program_id")
        })
        .collect::<Result<_, _>>()?;
    if !(2..=5).contains(&ids.len()) {
        return Err("incomplete_distributor_family".into());
    }
    let mut programs = Vec::new();
    for id in ids {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled".into());
        }
        let program = get_catalog_program(&http, id).await?;
        if edition_key(&program.name) != edition
            || !exact_artist_identity(&program.artist, &first.album_artist)
        {
            return Err("inconsistent_distributor_program".into());
        }
        programs.push(program);
    }
    // A matching unnumbered local export is evidence that a mixed folder
    // cannot inherit positions from its folder-level description.
    if !programs.iter().any(|program| {
        let synopsis = description(&program.info);
        synopsis.chars().count() >= 80
            && note.contains(&synopsis)
            && program.musiclist.iter().all(|song| song.track == "0")
    }) {
        return Err("mixed_distributor_export_unconfirmed".into());
    }
    let (_, rows) = sound_samples(first, edition, SampleScope::Related, services).await?;
    for program in &programs {
        for collection in rows.iter().filter(|row| row.wrapper_type == "collection") {
            let Some(audio) = retail_audio_layout(program, &rows, collection) else {
                continue;
            };
            let mut matches = Vec::new();
            let mut held = Vec::new();
            let mut distinguishing = 0;
            for (local, title, credits, bytes, duration) in &input {
                let mut matched = program.musiclist.iter().zip(&audio).filter(|(song, row)| {
                    same_audio_title(title, &song.songname)
                        && credits_agree(credits, &credit_names(&song.artist))
                        && (row.track_time_millis - *duration as f64).abs() <= 1.0
                        && song.duration.parse::<u64>().ok() == Some(duration / 1_000)
                        && numbered_size(song, *bytes) == Some(true)
                        && crate::commands::auto_tag_acoustid::recording_versions_compatible(
                            &local.track,
                            &row.track_name,
                            None,
                        )
                        && local
                            .track
                            .tagged_track_number
                            .is_none_or(|n| row.track_number == Some(n))
                        && local
                            .track
                            .disc_number
                            .is_none_or(|n| row.disc_number == Some(n))
                        && local
                            .year
                            .as_deref()
                            .is_none_or(|year| Some(year) == program.release_year())
                });
                let Some((song, &row)) = matched.next() else {
                    continue;
                };
                if matched.next().is_some() {
                    continue;
                }
                let alternatives: Vec<_> = rows
                    .iter()
                    .filter(|other| {
                        other.wrapper_type == "track" && other.kind == "song"
                        && other.collection_id != row.collection_id
                        && same_audio_title(&row.track_name, &other.track_name)
                        // An alternate storefront may omit the guest credit.
                        && exact_artist_identity(&other.artist_name, &row.artist_name)
                        && (other.track_time_millis - *duration as f64).abs() < 2_000.0
                    })
                    .collect();
                let conflict = |other: &AppleTrack| {
                    other.track_number != row.track_number
                        || other.disc_number != row.disc_number
                        || rows
                            .iter()
                            .find(|release| {
                                release.wrapper_type == "collection"
                                    && release.collection_id == other.collection_id
                            })
                            .and_then(|release| date_year(&release.release_date))
                            != program.release_year()
                };
                if alternatives.iter().any(|other| {
                    conflict(other) && (other.track_time_millis - *duration as f64).abs() <= 1.0
                }) {
                    held.push(*local);
                    continue;
                }
                let position = row.track_number.ok_or("missing_retail_position")?;
                let year = program.release_year().ok_or("missing_distributor_date")?;
                let mut rivals = programs
                    .iter()
                    .filter(|other| other.albumid != program.albumid)
                    .map(|other| {
                        alternate_source_occurrence(
                            other, title, credits, *bytes, *duration, position, year,
                        )
                    });
                let mut different_size = false;
                if rivals.any(|(unresolved, distinguished)| {
                    different_size |= distinguished;
                    unresolved
                }) {
                    held.push(*local);
                    continue;
                }
                let distinguishes =
                    different_size && alternatives.iter().any(|other| conflict(other));
                distinguishing += usize::from(distinguishes);
                matches.push((*local, song, row, distinguishes));
            }
            if matches.len() < 4
                || distinguishing < 2
                || matches
                    .iter()
                    .map(|(_, _, row, _)| row.track_id)
                    .collect::<BTreeSet<_>>()
                    .len()
                    != matches.len()
            {
                continue;
            }
            if !evidence.observations.is_empty() {
                return Err("ambiguous_numbered_digital_program".into());
            }
            let mut artwork = retail_artwork_url(collection).ok_or("untrusted_retail_artwork")?;
            let medium = artwork
                .path()
                .strip_suffix("/100x100bb.jpg")
                .map(|path| format!("{path}/600x600bb.jpg"))
                .ok_or("unknown_retail_artwork_size")?;
            artwork.set_path(&medium);
            let retail_cover = fetch(&http, artwork, &[]).await?;
            let distributor_cover = distributor_artwork(&http, program).await?;
            if linked_single::artwork_matches(&retail_cover, &distributor_cover, true).is_none() {
                continue;
            }
            let mut verified = Vec::new();
            for (local, song, row, distinguishes) in matches {
                let source = local.track.source.as_ref().ok_or("missing_local_source")?;
                let fingerprint =
                    raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled)
                        .await
                        .map_err(|_| "local_fingerprint_unavailable")?;
                if aligned_preview_match(&row.preview_url, &fingerprint, cancelled).await
                    != Some(true)
                {
                    continue;
                }
                verified.push((local, song, row, distinguishes));
            }
            let distinguishing = verified.iter().filter(|slot| slot.3).count();
            if verified.len() < 4 || distinguishing < 2 {
                continue;
            }
            let medium_source = disc_source(first, collection, &audio, services, cancelled).await;
            let mut witnesses = Vec::new();
            for local in &held {
                for field in [Field::DiscNumber, Field::TrackNumber, Field::Year] {
                    if local.fields.contains(&field) {
                        evidence
                            .withheld_positions
                            .insert((local.file_name.clone(), field));
                    }
                }
            }
            for (local, song, row, _) in verified {
                let distributor = format!("https://www.kuwo.cn/album_detail/{}", program.albumid);
                let retail = format!(
                    "https://music.apple.com/us/album/{}?i={}",
                    row.collection_id, row.track_id
                );
                for (field, value, authority, reference) in [
                    (
                        Field::TrackNumber,
                        json!(row.track_number),
                        "Kuwo",
                        distributor.as_str(),
                    ),
                    (
                        Field::TrackNumber,
                        json!(row.track_number),
                        "Apple Music",
                        retail.as_str(),
                    ),
                    (
                        Field::Year,
                        json!(program.release_year()),
                        "Kuwo",
                        distributor.as_str(),
                    ),
                    (
                        Field::Year,
                        json!(program.release_year()),
                        "Apple Music",
                        retail.as_str(),
                    ),
                ] {
                    evidence
                        .withheld_positions
                        .insert((local.file_name.clone(), field));
                    observe(
                        local,
                        &mut evidence.observations,
                        field,
                        value,
                        authority,
                        reference,
                    );
                }
                evidence
                    .withheld_positions
                    .insert((local.file_name.clone(), Field::DiscNumber));
                if let Ok(id) = &medium_source {
                    let medium = format!("https://musicbrainz.org/release/{id}");
                    observe_position(
                        local,
                        &mut evidence.observations,
                        None,
                        row.disc_number,
                        "MusicBrainz",
                        &medium,
                    );
                    observe_position(
                        local,
                        &mut evidence.observations,
                        None,
                        row.disc_number,
                        "Apple Music",
                        &retail,
                    );
                }
                witnesses.push(json!({"fileName":local.file_name,"distributorAsset":song.musicrid,"previewTrack":row.track_id}));
            }
            evidence.diagnostic = json!({"status":"numbered_digital_assets","distributorAlbum":program.albumid,
                "retailCollection":collection.collection_id,"mediumRelease":medium_source.as_ref().ok().map(ToString::to_string),
                "mediumHold":medium_source.as_ref().err(),
                "distinguishingAssets":distinguishing,"witnesses":witnesses,
                "conflictingAssets":held.iter().map(|local| &local.file_name).collect::<Vec<_>>()});
        }
    }
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_capture_accepts_both_info_layouts_with_exact_cbr_size() {
        for (flags, frames, bytes, encoder, offset, expected_ms) in [
            (15, 8733_u32, 9_126_137_u32, b"Lavc", 156, 228_127),
            (7, 7413, 7_746_872, b"Lavf", 152, 193_646),
            (15, 6801, 7_107_395, b"LAME", 156, 177_659),
        ] {
            let mut frame = [0; 180];
            frame[..4].copy_from_slice(&[0xff, 0xfb, 0xe0, 0x00]);
            frame[36..43].copy_from_slice(b"Info\0\0\0");
            frame[43] = flags;
            frame[44..48].copy_from_slice(&frames.to_be_bytes());
            frame[48..52].copy_from_slice(&bytes.to_be_bytes());
            frame[offset..offset+4].copy_from_slice(encoder);
            assert_eq!(live_mp3_duration_ms(&frame, u64::from(bytes)), Some(expected_ms));
            assert_eq!(live_mp3_duration_ms(&frame, u64::from(bytes) - 1), None);
            frame[2] = 0x90;
            assert_eq!(live_mp3_duration_ms(&frame, u64::from(bytes)), None);
        }
    }

    #[test]
    fn archived_128_kbps_asset_requires_its_own_exact_mpeg_byte_count() {
        let mut frame = [0; 180];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
        frame[36..44].copy_from_slice(b"Info\0\0\0\x0f");
        frame[44..48].copy_from_slice(&8_022_u32.to_be_bytes());
        frame[48..52].copy_from_slice(&3_353_285_u32.to_be_bytes());
        frame[156..160].copy_from_slice(b"LAME");
        frame[177..180].copy_from_slice(&[0x24, 0x04, 0x51]);
        assert_eq!(gapless_mpeg_duration_ms(&frame, 3_353_285, 128_000), Some(209_516));
        assert_eq!(gapless_mpeg_duration_ms(&frame, 3_353_284, 128_000), None);
        assert_eq!(gapless_duration_ms(&frame, 3_353_285), None);
        frame[156..160].copy_from_slice(b"Lavc");
        assert_eq!(gapless_mpeg_duration_ms(&frame, 3_353_285, 128_000), Some(209_516),
            "FFmpeg uses the same complete Info layout on the Summertime instrumental");
        assert_eq!(gapless_mpeg_duration_ms(&frame, 3_353_284, 128_000), None);
        frame[43] = 7;
        assert_eq!(gapless_mpeg_duration_ms(&frame, 3_353_285, 128_000), None);
    }

    #[test]
    fn gapless_info_duration_distinguishes_editions_of_the_same_recording() {
        let mut frame = [0; 180];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0xe0, 0x44]);
        frame[36..40].copy_from_slice(b"Info");
        frame[40..44].copy_from_slice(&15_u32.to_be_bytes());
        frame[44..48].copy_from_slice(&7880_u32.to_be_bytes());
        frame[48..52].copy_from_slice(&8_234_840_u32.to_be_bytes());
        frame[156..160].copy_from_slice(b"LAME");
        frame[177..180].copy_from_slice(&[0x24, 0x03, 0x30]);
        assert_eq!(gapless_duration_ms(&frame, 8_234_840), Some(205_813));
        assert_eq!(gapless_duration_ms(&frame, 8_200_000), None);
        frame[44..48].copy_from_slice(&7800_u32.to_be_bytes());
        assert_eq!(gapless_duration_ms(&frame, 8_234_840), None);
        frame[44..48].copy_from_slice(&7880_u32.to_be_bytes());
        frame[36..40].copy_from_slice(b"Xing");
        assert_eq!(gapless_duration_ms(&frame, 8_234_840), None);
    }

    #[test]
    fn an_unresolved_numbered_distributor_rival_blocks_an_individual_occurrence() {
        let rival = |size| {
            parse_program(json!({
            "albumid":"42","name":"Album","artist":"Artist","pub":"2006-08-31",
            "hts_img":"","songnum":"1","musiclist":[
                {"albumId":42,"musicrid":"1","songname":"Song (Album Version)","artist":"Artist",
                 "duration":"200","track":"13","MINFO":size}
            ]}), "42").unwrap()
        };
        let credits = ["Artist".to_owned()];
        let candidate = |album: &Program| {
            alternate_source_occurrence(album, "Song", &credits, 524_288, 200_100, 12, "2006")
        };
        assert_eq!(
            candidate(&rival("format:mp3,bitrate:320,size:0.50Mb")),
            (true, false)
        );
        assert_eq!(candidate(&rival("")), (true, false));
        assert_eq!(
            candidate(&rival("format:mp3,bitrate:320,size:0.60Mb")),
            (false, true)
        );
        assert!(!same_audio_title("Song (Album Version)", "Song (Clean)"));
        assert!(!same_audio_title("Song (Explicit)", "Song"));
    }

    #[test]
    fn the_complete_audio_roster_preserves_video_media_and_song_versions() {
        let raw = json!({"albumid":"42","name":"Album","artist":"Artist","pub":"2006-08-31",
        "hts_img":"","songnum":"2","musiclist":[
            {"albumId":42,"musicrid":"1","songname":"One (Album Version)","artist":"Artist","duration":"200","track":"1"},
            {"albumId":42,"musicrid":"2","songname":"Two","artist":"Artist","duration":"220","track":"2"}
        ]});
        let program = parse_program(raw, "42").unwrap();
        let mut rows: Vec<AppleTrack> = serde_json::from_value(json!([
            {"wrapperType":"collection","collectionId":44,"collectionName":"Album","artistName":"Artist","trackCount":3,"releaseDate":"2006-09-04"},
            {"wrapperType":"track","kind":"song","collectionId":44,"trackId":10,"trackName":"One","artistName":"Artist","trackNumber":1,"trackCount":2,"discNumber":1,"discCount":2,"trackTimeMillis":200100},
            {"wrapperType":"track","kind":"song","collectionId":44,"trackId":11,"trackName":"Two","artistName":"Artist","trackNumber":2,"trackCount":2,"discNumber":1,"discCount":2,"trackTimeMillis":220100},
            {"wrapperType":"track","kind":"music-video","collectionId":44,"trackId":12,"trackName":"One","trackNumber":1,"discNumber":2,"discCount":2}
        ])).unwrap();
        assert_eq!(
            retail_audio_layout(&program, &rows, &rows[0])
                .unwrap()
                .len(),
            2
        );
        rows[2].track_name = "Two (Live)".into();
        assert!(retail_audio_layout(&program, &rows, &rows[0]).is_none());
        rows[2].track_name = "Two".into();
        rows[3].disc_number = Some(1);
        assert!(retail_audio_layout(&program, &rows, &rows[0]).is_none());
        rows.pop();
        assert!(retail_audio_layout(&program, &rows, &rows[0]).is_none());
    }
}
