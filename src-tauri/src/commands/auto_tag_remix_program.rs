//! Compare a compact remix folder with a complete digital single and a physical issue.
use super::interlude_program::{aligned_preview_match, discover, programs, ProgramEvidence};
use super::*;
use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};

fn remix_title(title: &str) -> Option<(&str, &str)> {
    let (song, mix) = title
        .trim()
        .strip_suffix([')', ']'])?
        .rsplit_once(['(', '['])?;
    let mix = mix.trim();
    (mix.len() > 6 && mix.to_ascii_lowercase().ends_with(" remix")).then_some((song.trim(), mix))
}

fn layout(
    tracks: &[LocalTrack],
    release: &[TrackCandidate],
    milliseconds: bool,
) -> Option<Vec<usize>> {
    let positions = tracks
        .iter()
        .map(|local| {
            let mut matches = release.iter().enumerate().filter(|(_, track)| {
                matched_recording(local, track, milliseconds) != RecordingMatch::None
            });
            let (index, track) = matches.next()?;
            (matches.next().is_none()
                && matched_recording(local, track, milliseconds) == RecordingMatch::Exact)
                .then_some(index)
        })
        .collect::<Option<Vec<_>>>()?;
    (positions.iter().collect::<BTreeSet<_>>().len() == tracks.len()).then_some(positions)
}

fn catalog_title(title: &str) -> String {
    let title = title_key(title);
    [" remixes single", " remixes ep", " remixes"]
        .iter()
        .find_map(|suffix| title.strip_suffix(suffix))
        .unwrap_or(&title)
        .to_owned()
}

fn retail_primary<'a>(track: &'a AppleTrack, album_artist: &str) -> Option<&'a str> {
    if exact_artist_identity(&track.artist_name, album_artist) {
        return Some(&track.artist_name);
    }
    // Apple can put the named remixer in the track artist slot. Require the
    // separately credited collection artist before comparing the recording.
    let (_, mix) = remix_title(&track.track_name)?;
    let remixer = title_key(mix);
    (exact_artist_identity(&track.collection_artist_name, album_artist)
        && remixer
            .strip_suffix(" remix")
            .is_some_and(|name| exact_artist_identity(&track.artist_name, name)))
    .then_some(track.collection_artist_name.as_str())
}

fn retail_recording(track: &AppleTrack, album_artist: &str) -> TrackCandidate {
    TrackCandidate {
        artist: retail_primary(track, album_artist).map(str::to_owned),
        title: Some(track.track_name.clone()),
        length: Some(track.track_time_millis),
        ..Default::default()
    }
}

fn verified_cd_track_count(album: &AlbumCandidate) -> Option<usize> {
    album
        .discogs_release_receipt
        .as_ref()?
        .numbered_single_cd_track_count(album.discogs_release_id.as_deref()?)
}

fn competing_positions<'a>(
    local: &LocalTrack,
    native: &[&AlbumCandidate],
    retail_rows: impl Iterator<Item = &'a AppleTrack>,
    track_numbers: [Option<u32>; 2],
) -> (bool, bool) {
    let unexpected_track =
        |number: Option<u32>| number.is_some() && !track_numbers.contains(&number);
    let mut disc_conflict = false;
    let mut track_conflict = false;
    for release in native {
        let mb = release.source == LookupSource::Musicbrainz;
        for track in &release.tracks {
            if is_video_medium(track.media_type.as_deref())
                || matched_recording(local, track, mb) == RecordingMatch::None
            {
                continue;
            }
            disc_conflict |= track.disc_number.is_some_and(|disc| disc != 1)
                || (mb && !complete_musicbrainz_media(release))
                || (release.source == LookupSource::Discogs
                    && verified_cd_track_count(release).is_none());
            track_conflict |= unexpected_track(track.track_number);
        }
    }
    let album = title_key(&local.album);
    for row in retail_rows {
        if row.wrapper_type != "track"
            || row.kind != "song"
            || catalog_title(&row.collection_name) != album
            || matched_recording(local, &retail_recording(row, &local.album_artist), true)
                == RecordingMatch::None
        {
            continue;
        }
        disc_conflict |= row.disc_number.is_some_and(|disc| disc != 1)
            || row.disc_count.is_some_and(|count| count > 1);
        track_conflict |= unexpected_track(row.track_number);
    }
    (disc_conflict, track_conflict)
}

pub(super) async fn gather<'a>(
    folder: &Path,
    tracks: &[LocalTrack],
    native: impl Iterator<Item = &'a AlbumCandidate>,
    default_retail: &[AppleTrack],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> ProgramEvidence {
    let mut evidence = ProgramEvidence::default();
    if !(2..=6).contains(&tracks.len()) {
        return evidence;
    }
    let Some((first, lead_title, mix)) = tracks
        .iter()
        .filter_map(|local| {
            let name = local.track.title.as_deref()?;
            let (_, mix) = remix_title(name)?;
            Some((local, name, mix))
        })
        .min_by_key(|(_, _, mix)| mix.len())
    else {
        return evidence;
    };
    let Some(year) = first.year.as_deref() else {
        return evidence;
    };
    let title = title_key(&first.album);
    if !tracks.iter().all(|local| {
        local.year.as_deref() == Some(year)
            && local.musicbrainz_release_id.is_none()
            && local.discogs_release_id.is_none()
            && local.track.disc_number.is_none_or(|disc| disc == 1)
            && local.track.disc_total.is_none_or(|total| total == 1)
            && local
                .track
                .title
                .as_deref()
                .and_then(remix_title)
                .is_some_and(|(song, _)| title_key(song) == title)
    }) || !tracks.iter().any(|row| {
        row.fields.contains(&Field::DiscNumber) || row.fields.contains(&Field::TrackNumber)
    }) {
        return evidence;
    }

    let native: Vec<_> = native
        .filter(|album| {
            album.album.as_deref().is_some_and(|name| {
                exact_album_identity(name, &first.album) || catalog_title(name) == title
            }) && album
                .album_artist
                .as_ref()
                .or(album.artist.as_ref())
                .is_some_and(|artist| exact_artist_identity(artist, &first.album_artist))
        })
        .collect();
    let mut cd_programs = native.iter().filter_map(|album| {
        let id = album.discogs_release_id.as_deref()?;
        let count = verified_cd_track_count(album)?;
        if album.year.as_deref() != Some(year) || count != album.tracks.len() || count > 8 {
            return None;
        }
        Some((id, *album, layout(tracks, &album.tracks, false)?))
    });
    let Some((cd_id, cd, cd_layout)) = cd_programs.next() else {
        evidence.diagnostic = json!({"status":"single_cd_evidence_unavailable"});
        return evidence;
    };
    if cd_programs.any(|(id, _, _)| id != cd_id) {
        evidence.diagnostic = json!({"status":"multiple_physical_programs"});
        return evidence;
    }

    // Some international remix singles are absent in the default US storefront.
    let artist_key = title_key(&first.album_artist);
    let artist_term = latin_key(&artist_key).unwrap_or(artist_key);
    let mix = title_key(mix);
    let mix_term = mix.strip_suffix(" remix").unwrap_or(&mix);
    let term = format!("{artist_term} {title} {mix_term}");
    let lead_key = title_key(lead_title);
    let search = match discover(
        services,
        "search",
        &[
            ("term", &term),
            ("entity", "song"),
            ("country", "au"),
            ("limit", "40"),
            ("media", "music"),
        ],
    )
    .await
    {
        Ok(rows) => rows,
        Err(reason) => {
            evidence.diagnostic =
                json!({"status":"international_search_unavailable","reason":reason});
            return evidence;
        }
    };
    let ids: BTreeSet<_> = search
        .iter()
        .filter(|row| {
            row.kind == "song"
                && row.collection_id != 0
                && catalog_title(&row.collection_name) == title
                && retail_primary(row, &first.album_artist).is_some()
                && title_key(&row.track_name) == lead_key
        })
        .map(|row| row.collection_id)
        .collect();
    if ids.is_empty() || ids.len() > 3 || cancelled.load(Ordering::Acquire) {
        evidence.diagnostic = json!({"status":"international_program_not_identified","collections":ids,"query":term,"returned":search.len()});
        return evidence;
    }
    let ids_parameter = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let rows = match discover(
        services,
        "lookup",
        &[
            ("id", &ids_parameter),
            ("entity", "song"),
            ("country", "au"),
            ("limit", "200"),
        ],
    )
    .await
    {
        Ok(rows) => rows,
        Err(reason) => {
            evidence.diagnostic = json!({"status":"international_lookup_unavailable","collections":ids,"reason":reason});
            return evidence;
        }
    };
    let Some(programs) = programs(&ids, &rows) else {
        evidence.diagnostic = json!({"status":"retail_program_incomplete","collections":ids});
        return evidence;
    };
    let mut complete = programs.iter().filter_map(|program| {
        if catalog_title(program.album) != title
            || program.year != year
            || program.tracks.len() != tracks.len()
            || !rows.iter().any(|row| {
                row.wrapper_type == "collection"
                    && row.collection_id == program.id
                    && exact_artist_identity(&row.artist_name, &first.album_artist)
            })
            || !program
                .tracks
                .iter()
                .all(|track| track.disc_count == Some(1))
            || program
                .tracks
                .iter()
                .map(|track| track.track_id)
                .collect::<BTreeSet<_>>()
                .len()
                != tracks.len()
        {
            return None;
        }
        let retail: Vec<_> = program
            .tracks
            .iter()
            .map(|track| retail_recording(track, &first.album_artist))
            .collect();
        Some((program, layout(tracks, &retail, true)?))
    });
    let Some((program, retail_layout)) = complete.next() else {
        evidence.diagnostic = json!({"status":"no_complete_recording_layout","collections":ids});
        return evidence;
    };
    if ids.len() != 1 || complete.next().is_some() {
        evidence.diagnostic = json!({"status":"multiple_retail_programs","collections":ids});
        return evidence;
    }

    for (local, (&apple_index, &cd_index)) in
        tracks.iter().zip(retail_layout.iter().zip(&cd_layout))
    {
        if local.track.tagged_track_total.is_some_and(|total| {
            total as usize != program.tracks.len() || total as usize != cd.tracks.len()
        }) || local.track.tagged_track_number.is_some_and(|track| {
            Some(track) != program.tracks[apple_index].track_number
                || Some(track) != cd.tracks[cd_index].track_number
        }) {
            evidence.diagnostic = json!({"status":"captured_position_conflicts"});
            return evidence;
        }
    }
    let cd_url = format!("https://www.discogs.com/release/{cd_id}");
    let mut competing = Vec::new();
    let mut digital_positions = Vec::new();
    let mut votes = Vec::new();
    for (local, (&apple_index, &cd_index)) in
        tracks.iter().zip(retail_layout.iter().zip(&cd_layout))
    {
        let apple = program.tracks[apple_index];
        let apple_url = format!(
            "https://music.apple.com/au/album/{}?i={}",
            program.id, apple.track_id
        );
        let (disc_conflict, track_conflict) = competing_positions(
            local,
            &native,
            default_retail.iter().chain(&search),
            [apple.track_number, cd.tracks[cd_index].track_number],
        );
        if disc_conflict || track_conflict {
            competing.push(
                json!({"fileName":local.file_name,"disc":disc_conflict,"track":track_conflict}),
            );
        }
        for (field, vetoed) in [
            (Field::DiscNumber, disc_conflict),
            (Field::TrackNumber, track_conflict),
        ] {
            if vetoed {
                evidence
                    .withheld_positions
                    .insert((local.file_name.clone(), field));
            }
        }
        let disc = (!disc_conflict).then_some(1);
        if !disc_conflict
            && !track_conflict
            && local.fields.contains(&Field::TrackNumber)
            && apple.track_number != cd.tracks[cd_index].track_number
        {
            digital_positions.push((local, apple));
        }
        // Keep the two actual positions distinct. The common review holds
        // track numbers when the programs disagree, independently of the disc.
        observe_position(
            local,
            &mut votes,
            apple.track_number.filter(|_| !track_conflict),
            disc,
            "Apple",
            &apple_url,
        );
        observe_position(
            local,
            &mut votes,
            cd.tracks[cd_index].track_number.filter(|_| !track_conflict),
            disc,
            "Discogs",
            &cd_url,
        );
    }
    for (local, &index) in tracks.iter().zip(&retail_layout) {
        let Some(path) = local.track.source.as_ref().map(|source| &source.path) else {
            return evidence;
        };
        let Ok(full) = raw_fingerprint_file_with(&fpcalc_executable(), path, cancelled).await
        else {
            evidence.diagnostic = json!({"status":"local_audio_unavailable","fileName":local.file_name,
                "competingPositions":competing});
            return evidence;
        };
        if aligned_preview_match(&program.tracks[index].preview_url, &full, cancelled).await
            != Some(true)
        {
            evidence.diagnostic = json!({"status":"preview_not_verified","fileName":local.file_name,
                "competingPositions":competing});
            return evidence;
        }
    }
    evidence.observations = votes;
    evidence.diagnostic = json!({"status":"verified_competing_remix_programs","digital":program.id,"physical":cd_id,"competingPositions":competing});
    if digital_positions.is_empty()
        || cancelled.load(Ordering::Acquire)
        || services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
    {
        return evidence;
    }
    let retail: Vec<_> = retail_layout
        .iter()
        .map(|&index| program.tracks[index])
        .collect();
    evidence.diagnostic["digitalBindingTargets"] = json!(digital_positions
        .iter()
        .map(|(local, _)| json!({"fileName":local.file_name,"field":"trackNumber"}))
        .collect::<Vec<_>>());
    let binding = tokio::time::timeout(
        // Resolve the complete search, artwork and detail within one budget,
        // including the distributor client's bounded retry and artwork fallback.
        Duration::from_secs(50),
        distributor_year::bind_remix_program(folder, tracks, &retail, year),
    )
    .await;
    let id = match binding {
        Ok(Ok(Some(id))) if !cancelled.load(Ordering::Acquire) => id,
        Ok(Ok(_)) => {
            evidence.diagnostic["digitalBinding"] = json!({"status":"unbound"});
            return evidence;
        }
        Ok(Err(reason)) => {
            evidence.diagnostic["digitalBinding"] =
                json!({"status":"unavailable","reason":reason});
            return evidence;
        }
        Err(_) => {
            evidence.diagnostic["digitalBinding"] =
                json!({"status":"unavailable","reason":"deadline"});
            return evidence;
        }
    };
    let source = format!("https://www.kuwo.cn/album_detail/{id}");
    for (local, apple) in digital_positions {
        evidence
            .observations
            .retain(|row| row.file_name != local.file_name || row.field != Field::TrackNumber);
        evidence
            .withheld_positions
            .insert((local.file_name.clone(), Field::TrackNumber));
        let retail_source = format!(
            "https://music.apple.com/au/album/{}?i={}",
            program.id, apple.track_id
        );
        for (authority, url) in [("Kuwo", source.as_str()), ("Apple", retail_source.as_str())] {
            observe_position(
                local,
                &mut evidence.observations,
                apple.track_number,
                None,
                authority,
                url,
            );
        }
    }
    evidence.diagnostic["digitalBinding"] =
        json!({"status":"verified","distributorAlbum":id});
    evidence
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remixer_credit_needs_the_confirmed_collection_artist() {
        let mut track = AppleTrack {
            track_name: "Song (Girls) [Kito Remix]".into(),
            artist_name: "KITO".into(),
            collection_artist_name: "Artist".into(),
            ..Default::default()
        };
        assert_eq!(retail_primary(&track, "Artist"), Some("Artist"));
        track.artist_name = "Different Performer".into();
        assert_eq!(retail_primary(&track, "Artist"), None);
        track.artist_name = "KITO".into();
        track.collection_artist_name.clear();
        assert_eq!(retail_primary(&track, "Artist"), None);
    }

    #[test]
    fn same_recordings_can_have_different_program_positions() {
        let recording = |name: &str, length| TrackCandidate {
            title: Some(name.into()),
            artist: Some("Artist".into()),
            length: Some(length),
            ..Default::default()
        };
        let local = |title, length| LocalTrack {
            file_name: format!("{title}.mp3"),
            fields: vec![Field::TrackNumber, Field::DiscNumber],
            binding: String::new(),
            album: "Song (Girls)".into(),
            album_artist: "Artist".into(),
            year: Some("2011".into()),
            track: recording(title, length),
            musicbrainz_release_id: None,
            discogs_release_id: None,
        };
        let tracks = [
            local("Song (Girls) (First Remix)", 216.2),
            local("Song (Girls) (Second Remix)", 332.2),
        ];
        let mut media = vec![
            recording("Song (Girls) [Second Remix]", 332_200.0),
            recording("Song (Girls) [First Remix]", 216_200.0),
        ];
        assert_eq!(
            catalog_title("Song (Girls) [Remixes] - Single"),
            title_key("Song (Girls)")
        );
        assert_eq!(layout(&tracks, &media, true), Some(vec![1, 0]));
        media.swap(0, 1);
        assert_eq!(layout(&tracks, &media, true), Some(vec![0, 1]));
        media.push(media[0].clone());
        assert_eq!(layout(&tracks, &media, true), None);

        let ambiguous = AlbumCandidate {
            source: LookupSource::Musicbrainz,
            formats: vec!["CD".into(), "SACD".into()],
            tracks: vec![TrackCandidate {
                disc_number: Some(1),
                track_number: Some(1),
                ..recording("Song (Girls) (First Remix)", 216_200.0)
            }],
            ..Default::default()
        };
        assert_eq!(
            competing_positions(
                &tracks[0],
                &[&ambiguous],
                std::iter::empty(),
                [Some(1), Some(2)]
            ),
            (true, false)
        );
        let other = AppleTrack {
            collection_name: "Song (Girls) [Remixes] - Single".into(),
            wrapper_type: "track".into(),
            kind: "song".into(),
            artist_name: "Artist".into(),
            track_name: "Song (Girls) [First Remix]".into(),
            track_time_millis: 216_200.0,
            disc_number: Some(2),
            track_number: Some(3),
            ..Default::default()
        };
        assert_eq!(
            competing_positions(&tracks[0], &[], [&other].into_iter(), [Some(1), Some(2)]),
            (true, true)
        );
    }
}
