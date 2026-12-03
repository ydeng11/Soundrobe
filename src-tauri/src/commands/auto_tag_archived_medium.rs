//! Use a complete archive media grid to corroborate a distributor's flat program.
use super::{archived_program::archived_title, *};

fn live_title(title: &str) -> Option<String> {
    let title = archived_title(title);
    let direct = title.strip_suffix(" live")?.trim_end_matches(" live");
    (!direct.is_empty()).then(|| direct.to_owned())
}

fn vocal_archive_target(local: &LocalTrack) -> bool {
    local
        .fields
        .iter()
        .any(|field| matches!(field, Field::TrackNumber | Field::Year))
        && distributor_file(local)
        && local.track.title.as_deref().and_then(live_title).is_some()
        && matches!(split_collaborative_artists(&local.track.artist, &local.track.artists).as_slice(),
            [credit] if exact_artist_identity(credit, &local.album_artist))
}

fn vocal_archive_position<'a>(
    release: &'a Value,
    title: &str,
    artist: &str,
    expected_recording: Option<&str>,
    millis: u64,
    number: u32,
) -> Result<Option<(u32, &'a str)>, &'static str> {
    let media = release["media"]
        .as_array()
        .filter(|media| (2..=6).contains(&media.len()))
        .ok_or("incomplete_live_archive_media")?;
    let mut occurrence = None;
    for (index, medium) in media.iter().enumerate() {
        let tracks = medium["tracks"]
            .as_array()
            .filter(|tracks| {
                !tracks.is_empty() && medium["track-count"].as_u64() == Some(tracks.len() as u64)
            })
            .ok_or("incomplete_live_archive_tracklist")?;
        if medium["position"].as_u64() != Some(index as u64 + 1) {
            return Err("invalid_live_archive_medium_position");
        }
        let format = crate::state::providers::musicbrainz_medium_format(medium);
        let uncertain_bluray = format == Some("Blu-ray")
            && tracks
                .iter()
                .any(|track| track["recording"]["video"] == false);
        if is_video_medium(format) && !uncertain_bluray {
            continue;
        }
        for track in tracks {
            let recording_id = track["recording"]["id"].as_str();
            let captured =
                expected_recording.is_some_and(|expected| Some(expected) == recording_id);
            let title_matches = track["title"]
                .as_str()
                .is_some_and(|row| live_title(row).unwrap_or_else(|| archived_title(row)) == title);
            if track["recording"]["video"] == true || (!captured && !title_matches) {
                continue;
            }
            let difference = track["length"]
                .as_u64()
                .ok_or("missing_live_archive_duration")?
                .abs_diff(millis);
            if !captured && difference > 1500 {
                continue;
            }
            if format.is_none() || uncertain_bluray || track["recording"]["video"] != false {
                return Err("unclassified_live_archive_medium");
            }
            if track["position"].as_u64() != Some(u64::from(number)) {
                return Err("competing_live_archive_occurrence");
            }
            let recording = recording_id
                .filter(|id| id.parse::<Uuid>().is_ok())
                .ok_or("missing_live_archive_recording")?;
            if expected_recording.is_some_and(|expected| expected != recording)
                || !exact_credit(track, artist)
            {
                return Err("competing_live_archive_identity");
            }
            if title_matches
                && difference <= 120
                && occurrence.replace((index as u32 + 1, recording)).is_some()
            {
                return Err("competing_live_archive_occurrence");
            }
        }
    }
    Ok(occurrence)
}

async fn gather_vocal_archive(
    programs: &[Program],
    tracks: &[LocalTrack],
    candidates: &[AlbumCandidate],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let [main, supplement] = programs else {
        return Err("distributor_program_inconclusive".into());
    };
    let (main, supplement) = if main.musiclist.len() < supplement.musiclist.len() {
        (supplement, main)
    } else {
        (main, supplement)
    };
    if main.musiclist.len() < 8
        || supplement.musiclist.len() != 1
        || main.issued != supplement.issued
        || !live_title(&supplement.musiclist[0].songname).is_some()
    {
        return Err("distributor_program_inconclusive".into());
    }
    let year = main.release_year().expect("validated distributor program");
    let ids: BTreeSet<_> = candidates
        .iter()
        .filter(|candidate| {
            candidate.source == LookupSource::Musicbrainz
                && candidate
                    .album
                    .as_deref()
                    .is_some_and(|name| exact_album_identity(name, &main.name))
                && candidate
                    .artist
                    .as_deref()
                    .is_some_and(|name| exact_artist_identity(name, &main.artist))
                && candidate.year.as_deref() == Some(year)
        })
        .filter_map(|candidate| {
            candidate
                .musicbrainz_album_id
                .as_deref()?
                .parse::<Uuid>()
                .ok()
        })
        .collect();
    if !(1..=8).contains(&ids.len()) {
        return Err("live_archive_shortlist_inconclusive".into());
    }
    let mut releases = Vec::new();
    for id in ids {
        let release = mb_json(
            services,
            Some(id),
            &[
                ("inc", "recordings artist-credits".into()),
                ("fmt", "json".into()),
            ],
            cancelled,
        )
        .await?;
        if release["id"] != id.to_string() {
            return Err("inconsistent_archive_detail".into());
        }
        if release["status"] == "Official"
            && release["date"] == main.issued
            && exact_credit(&release, &main.artist)
            && release["title"]
                .as_str()
                .is_some_and(|name| exact_album_identity(name, &main.name))
            && release["media"].as_array().is_some_and(|media| {
                media
                    .iter()
                    .filter(|medium| medium["format"] == "CD")
                    .count()
                    >= 2
            })
        {
            releases.push((id, release));
        }
    }
    if releases.is_empty() {
        return Err("live_archive_missing_official_tracklist".into());
    }
    let mut proof = ProgramEvidence::default();
    let mut witnesses = Vec::new();
    for local in tracks.iter().filter(|local| {
        vocal_archive_target(local)
            && exact_album_identity(&local.album, &main.name)
            && exact_artist_identity(&local.album_artist, &main.artist)
            && local.year.as_deref().is_none_or(|actual| actual == year)
    }) {
        let Some(title) = local.track.title.as_deref().and_then(live_title) else {
            continue;
        };
        let Some((bytes, millis)) = local
            .track
            .source
            .as_ref()
            .and_then(|source| album_assets::live_mp3_asset(&source.path))
        else {
            continue;
        };
        let mut assets = programs
            .iter()
            .flat_map(|program| program.musiclist.iter().map(move |song| (program, song)))
            .filter(|(program, song)| {
                song.release_date == program.issued
                    && live_title(&song.songname).as_deref() == Some(&title)
                    && exact_artist_identity(&song.artist, &main.artist)
                    && song.duration.parse::<u64>().ok() == Some(millis / 1000)
                    && album_assets::numbered_size(song, bytes) == Some(true)
            });
        let Some((program, asset)) = assets.next() else {
            continue;
        };
        let Some(number) = asset.track.parse::<u32>().ok().filter(|number| *number > 0) else {
            continue;
        };
        if assets.next().is_some() {
            continue;
        }
        if !local.fields.contains(&Field::TrackNumber)
            && local
                .track
                .track_number
                .is_some_and(|current| current != number)
        {
            continue;
        }
        let mut corroboration = Vec::new();
        for (id, release) in &releases {
            match vocal_archive_position(
                release,
                &title,
                &asset.artist,
                local.track.musicbrainz_track_id.as_deref(),
                millis,
                number,
            ) {
                Ok(Some((medium, recording))) => {
                    corroboration.push((id.to_string(), medium, recording))
                }
                Ok(None) => {}
                Err(_) => {
                    corroboration.clear();
                    break;
                }
            }
        }
        let Some((_, _, recording)) = corroboration.first() else {
            continue;
        };
        if corroboration.iter().any(|(_, _, rival)| rival != recording)
            || cancelled.load(Ordering::Acquire)
        {
            continue;
        }
        for (authority, url) in std::iter::once((
            "Kuwo",
            format!("https://www.kuwo.cn/album_detail/{}", program.albumid),
        ))
        .chain(corroboration.iter().map(|(id, _, _)| {
            (
                "MusicBrainz",
                format!("https://musicbrainz.org/release/{id}"),
            )
        })) {
            observe(
                local,
                &mut proof.observations,
                Field::TrackNumber,
                json!(number),
                authority,
                &url,
            );
            observe(
                local,
                &mut proof.observations,
                Field::Year,
                json!(year),
                authority,
                &url,
            );
        }
        witnesses.push(
            json!({"fileName":local.file_name,"assetId":asset.musicrid,"albumId":program.albumid,
            "trackNumber":number,"year":year,"archiveOccurrences":corroboration}),
        );
    }
    proof.diagnostic = json!({"status":if witnesses.is_empty() {"held"} else {"verified_vocal_archive"},
        "reason":witnesses.is_empty().then_some("no_corroborated_vocal_asset"),"witnesses":witnesses});
    Ok(proof)
}

fn corroborated_positions(source: &Program, release: &Value) -> Option<BTreeSet<u32>> {
    let year = source.release_year()?;
    let date = release["date"].as_str()?;
    if (date != year && date_year(date) != Some(year))
        || !exact_credit(release, &source.artist)
        || !release["title"]
            .as_str()
            .is_some_and(|title| exact_album_identity(title, &source.name))
        || source.musiclist.len() < 8
    {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut program = Vec::new();
    for song in &source.musiclist {
        let position = song.track.parse::<u32>().ok().filter(|p| *p > 0)?;
        if !seen.insert(position) || song.release_date != source.issued {
            return None;
        }
        let seconds = song
            .duration
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=36_000).contains(n))?;
        program.push((position, archived_title(&song.songname), u64::from(seconds)));
    }
    let media = release["media"].as_array()?;
    if !(1..=6).contains(&media.len()) {
        return None;
    }
    let mut candidates = Vec::new();
    for (idx, medium) in media.iter().enumerate() {
        let tracks = medium["tracks"].as_array()?;
        if tracks.is_empty()
            || medium["track-count"].as_u64() != Some(tracks.len() as u64)
            || medium["position"].as_u64() != Some(idx as u64 + 1)
            || tracks
                .iter()
                .enumerate()
                .any(|(i, row)| row["position"].as_u64() != Some(i as u64 + 1))
        {
            return None;
        }
        if is_video_medium(medium["format"].as_str()) {
            continue;
        }
        let mut exact = BTreeSet::new();
        let mut durations = 0;
        for (position, title, seconds) in &program {
            if let Some(row) = tracks.get(*position as usize - 1) {
                if row["title"]
                    .as_str()
                    .is_some_and(|name| archived_title(name) == *title)
                {
                    exact.insert(*position);
                    if row["length"]
                        .as_u64()
                        .is_some_and(|ms| ms.abs_diff(1000 * seconds) <= 1_000)
                    {
                        durations += 1;
                    }
                }
            }
        }
        // Corroborate the program with a complete ordered archive and
        // numerous timing witnesses. A changed title supplies no direct vote.
        if exact.len() + 1 >= program.len() && durations * 3 >= program.len() {
            candidates.push(exact);
        }
    }
    let [positions] = candidates.as_slice() else {
        return None;
    };
    Some(positions.clone())
}

pub(in super::super::super) async fn gather(
    folder: &Path,
    tracks: &[LocalTrack],
    candidates: &[AlbumCandidate],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let mut proof = ProgramEvidence::default();
    if services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || services.providers.musicbrainz_base() != "https://musicbrainz.org/ws/2"
        || cancelled.load(Ordering::Acquire)
    {
        return Ok(proof);
    }
    let assets: Vec<_> = tracks
        .iter()
        .filter_map(|row| {
            let credits = split_collaborative_artists(&row.track.artist, &row.track.artists);
            let [primary] = credits.as_slice() else {
                return None;
            };
            if !exact_artist_identity(primary, &row.album_artist)
                || !distributor_file(row)
                || !(row.fields.contains(&Field::Year) && row.fields.contains(&Field::TrackNumber))
            {
                return None;
            }
            let title = row.track.title.as_deref()?;
            let path = &row.track.source.as_ref()?.path;
            let asset = album_assets::exact_128_mp3_asset(path)
                .map(|info| (128, info))
                .or_else(|| album_assets::mp3_asset(path).map(|info| (320, info)))?;
            Some((row, archived_title(title), asset))
        })
        .collect();
    let vocal_anchor = tracks.iter().find(|local| {
        vocal_archive_target(local)
            && local
                .track
                .source
                .as_ref()
                .is_some_and(|source| album_assets::live_mp3_asset(&source.path).is_some())
    });
    let anchor = match assets.as_slice() {
        [first, _, _, _, ..] => Some(first.0),
        _ => vocal_anchor,
    };
    let Some(first) = anchor else {
        return Ok(proof);
    };
    let artist = &first.album_artist;
    let album = &first.album;
    if folder
        .file_name()
        .and_then(|name| name.to_str())
        .is_none_or(|name| !exact_album_identity(name, album))
        || assets.iter().any(|(row, _, _)| {
            !exact_album_identity(&row.album, album)
                || !exact_artist_identity(&row.album_artist, artist)
        })
    {
        return Ok(proof);
    }
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "archive_client_unavailable")?;
    let source_ids: BTreeSet<_> = search_programs(&http, &format!("{artist} {album}"), "100")
        .await?
        .into_iter()
        .filter(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| exact_album_identity(name, album))
                && row["artist"]
                    .as_str()
                    .is_some_and(|name| exact_artist_identity(name, artist))
        })
        .map(|row| {
            row["albumid"]
                .as_str()
                .filter(|id| id.parse::<u64>().is_ok_and(|id| id > 0))
                .map(str::to_owned)
                .ok_or("invalid_distributor_program_id")
        })
        .collect::<Result<_, _>>()?;
    if source_ids.len() == 2 && vocal_anchor.is_some() {
        let mut programs = Vec::new();
        for id in source_ids {
            let program = get_catalog_program(&http, &id).await?;
            if !exact_album_identity(&program.name, album)
                || !exact_artist_identity(&program.artist, artist)
            {
                return Err("archived_distributor_program_unbound".into());
            }
            programs.push(program);
        }
        return gather_vocal_archive(&programs, tracks, candidates, services, cancelled).await;
    }
    if source_ids.len() != 1 {
        return Err("distributor_program_inconclusive".into());
    }
    if assets.len() < 4 {
        return Ok(proof);
    }
    let id = source_ids.first().unwrap();
    let source = get_program(&http, id).await?;
    if source.musiclist.len() < 8
        || !exact_album_identity(&source.name, album)
        || !exact_artist_identity(&source.artist, artist)
    {
        return Err("archived_distributor_program_unbound".into());
    }
    let mut occurrences = Vec::new();
    let mut used = BTreeSet::new();
    for (local, title, (bitrate, (bytes, ms))) in assets {
        let bitrate = format!("bitrate:{bitrate}");
        let mut matches = source.musiclist.iter().filter(|song| {
            archived_title(&song.songname) == title
                && exact_artist_identity(&song.artist, artist)
                && song.duration.parse::<u64>().ok() == Some(ms / 1000)
                && song.format_info.split(';').any(|spec| {
                    spec.split(',').any(|part| part == bitrate)
                        && format_size_matches(spec, "mp3", bytes)
                })
        });
        let Some(row) = matches.next() else { continue };
        let number = row
            .track
            .parse::<u32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or("invalid_distributor_position")?;
        if matches.next().is_some() || !used.insert(number) {
            return Err("competing_distributor_asset".into());
        }
        occurrences.push((local, row, number));
    }
    if occurrences.len() < 4 || cancelled.load(Ordering::Acquire) {
        return Err("insufficient_source_bound_assets".into());
    }
    if linked_single::same_artwork(
        folder,
        &album_assets::distributor_artwork(&http, &source).await?,
    )
    .is_none()
    {
        return Err("archived_source_artwork_unbound".into());
    }
    let quoted = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
    let query = format!(
        "artist:\"{}\" AND release:\"{}\"",
        quoted(artist),
        quoted(album)
    );
    let search = mb_json(
        services,
        None,
        &[
            ("query", query),
            ("fmt", "json".into()),
            ("limit", "25".into()),
        ],
        cancelled,
    )
    .await?;
    let releases = search["releases"]
        .as_array()
        .ok_or("missing_archive_results")?;
    if search["count"].as_u64() != Some(releases.len() as u64) {
        return Err("truncated_archive_search".into());
    }
    let ids: BTreeSet<_> = releases
        .iter()
        .filter(|r| {
            exact_credit(r, artist)
                && r["title"]
                    .as_str()
                    .is_some_and(|t| exact_album_identity(t, album))
        })
        .map(|r| {
            r["id"]
                .as_str()
                .and_then(|id| id.parse::<Uuid>().ok())
                .ok_or("invalid_archive_id")
        })
        .collect::<Result<_, _>>()?;
    if ids.len() != 1 {
        return Err("archive_edition_not_unique".into());
    }
    let release = ids.first().unwrap();
    let record = mb_json(
        services,
        Some(*release),
        &[
            ("inc", "recordings artist-credits release-groups".into()),
            ("fmt", "json".into()),
        ],
        cancelled,
    )
    .await?;
    if record["id"] != release.to_string() {
        return Err("inconsistent_archive_detail".into());
    }
    let positions =
        corroborated_positions(&source, &record).ok_or("archive_ordinal_not_corroborated")?;
    let mut witnesses = Vec::new();
    let year = source.release_year().expect("validated program");
    for (local, asset, number) in occurrences {
        if !positions.contains(&number) || cancelled.load(Ordering::Acquire) {
            continue;
        }
        for (authority, url) in [
            ("Kuwo", format!("https://www.kuwo.cn/album_detail/{id}")),
            (
                "MusicBrainz",
                format!("https://musicbrainz.org/release/{release}"),
            ),
        ] {
            for (field, value) in [
                (Field::TrackNumber, json!(number)),
                (Field::Year, json!(year)),
                (Field::AlbumArtist, json!(source.artist)),
            ] {
                observe(
                    local,
                    &mut proof.observations,
                    field,
                    value,
                    authority,
                    &url,
                );
            }
        }
        witnesses.push(
            json!({"fileName":local.file_name,"assetId":asset.musicrid,"trackNumber":number}),
        );
    }
    proof.diagnostic = json!({"status":"verified_archived_medium_program","albumId":id,
        "archiveRelease":release.to_string(),"confirmedPositions":positions,"witnesses":witnesses});
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vocal_assets_can_share_a_track_number_across_media_without_assigning_a_disc() {
        const RECORDING: &str = "896cdf24-b290-4b91-8d51-632146d2609a";
        let row = |title, position, video| {
            let recording = if title == "Song B" {
                "164871c5-4dce-4b4e-a471-614228a0663e"
            } else {
                RECORDING
            };
            json!({"title":title,"position":position,
                "length":193025,"recording":{"video":video,"id":recording},
                "artist-credit":[{"name":"Lead"}]})
        };
        let mut release = json!({"media":[
            {"format":"CD","position":1,"track-count":1,"tracks":[row("Song A",7,false)]},
            {"format":"CD","position":2,"track-count":1,"tracks":[row("Song B",7,false)]},
            {"format":"DVD-Video","position":3,"track-count":1,"tracks":[row("Song A",3,false)]},
        ]});
        assert_eq!(
            live_title("Song A (live) - live (Live)").as_deref(),
            Some("song a")
        );
        assert_eq!(live_title("Song A (instrumental)"), None);
        assert_eq!(
            vocal_archive_position(&release, "song a", "Lead", Some(RECORDING), 193000, 7),
            Ok(Some((1, RECORDING)))
        );
        assert_eq!(
            vocal_archive_position(&release, "song b", "Lead", None, 193000, 7),
            Ok(Some((2, "164871c5-4dce-4b4e-a471-614228a0663e")))
        );
        assert_eq!(
            vocal_archive_position(
                &release,
                "song a",
                "Lead",
                Some("another recording"),
                193000,
                7
            ),
            Err("competing_live_archive_identity")
        );
        assert_eq!(
            vocal_archive_position(&release, "song a", "Wrong Artist", None, 193000, 7),
            Err("competing_live_archive_identity")
        );
        release["media"][2]["format"] = json!("Blu-ray");
        assert_eq!(
            vocal_archive_position(&release, "song a", "Lead", None, 193000, 7),
            Err("competing_live_archive_occurrence")
        );
        release["media"][2]["tracks"][0]["title"] = json!("Named differently on this release");
        release["media"][2]["tracks"][0]["length"] = json!(197000);
        assert_eq!(
            vocal_archive_position(&release, "song a", "Lead", Some(RECORDING), 193000, 7),
            Err("competing_live_archive_occurrence")
        );
        release["media"][2]["tracks"][0] = row("Song A", 3, false);
        release["media"][2]["track-count"] = json!(2);
        release["media"][2]["tracks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"title":"Unrelated bonus","length":190025,"position":4}));
        assert_eq!(
            vocal_archive_position(&release, "song a", "Lead", None, 193000, 7),
            Err("unclassified_live_archive_medium")
        );
        release["media"][2]["format"] = json!("DVD-Video");
        release["media"][1]["tracks"][0] = row("Song A", 8, false);
        assert_eq!(
            vocal_archive_position(&release, "song a", "Lead", None, 193000, 7),
            Err("competing_live_archive_occurrence")
        );
        release["media"][1]["track-count"] = json!(2);
        assert_eq!(
            vocal_archive_position(&release, "song b", "Lead", None, 193000, 7),
            Err("incomplete_live_archive_tracklist")
        );
    }

    #[test]
    fn independent_archive_must_identify_one_program_and_flags_changed_titles() {
        let album = parse_program(json!({"albumid":"21","name":"Archive","artist":"Lead",
            "pub":"2009-02-25","hts_img":"","songnum":"8","musiclist": (1..=8).map(|n| {
                json!({"albumId":21,"musicrid":n.to_string(),"songname":format!("Song {n}"),
                    "artist":"Lead","duration":"195","track":n.to_string(),"releasedate":"2009-02-25"})
            }).collect::<Vec<_>>()
        }),"21").unwrap();
        let mut medium = json!({"position":1,"track-count":8,"tracks": (1..=8).map(|n| {
            json!({"position":n,"title":format!("Song {n}"),"length":195000})
        }).collect::<Vec<_>>()});
        medium["tracks"][7]["title"] = "Song 8 alternate mix".into();
        let mut release = json!({"title":"Archive","artist-credit":[{"name":"Lead"}],
            "date":"2009","media":[medium]});
        assert_eq!(
            corroborated_positions(&album, &release),
            Some((1..=7).collect())
        );
        release["date"] = "2010".into();
        assert!(corroborated_positions(&album, &release).is_none());
        release["date"] = "2009".into();
        let mut rival = release["media"][0].clone();
        rival["position"] = 2.into();
        release["media"].as_array_mut().unwrap().push(rival);
        assert!(corroborated_positions(&album, &release).is_none());
    }
}
