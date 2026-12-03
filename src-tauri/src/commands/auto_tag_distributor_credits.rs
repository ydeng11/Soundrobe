//! Fill only fields that agree across a distributor cohort and licensed occurrences.
use super::distributor_occurrence::{
    distributor_file, format_size_matches, get_program, search_programs,
};
use super::*;
use uuid::Uuid;

fn same_credits(expected: &[String], actual: &[String]) -> bool {
    expected.len() == actual.len()
        && expected
            .iter()
            .zip(actual)
            .all(|(left, right)| exact_artist_identity(left, right))
}

pub(super) fn featured_credit(title: &str) -> Option<&str> {
    let (_, qualifier) = title
        .trim()
        .strip_suffix([')', ']'])?
        .rsplit_once(['(', '['])?;
    let (introducer, guest) = qualifier.trim().split_once(' ')?;
    (matches!(
        introducer.to_ascii_lowercase().as_str(),
        "feat." | "feat" | "featuring"
    ) && !guest.trim().is_empty())
    .then_some(guest.trim())
}

fn retail_guest(row: &AppleTrack, album: &str, credits: &[String], duration: f64) -> bool {
    let [lead, guest] = credits else {
        return false;
    };
    row.wrapper_type == "track"
        && row.kind == "song"
        && row.collection_id != 0
        && row.track_id != 0
        && title_key(&row.track_name) == title_key(album)
        && exact_artist_identity(lead, &row.artist_name)
        && featured_credit(&row.track_name).is_some_and(|name| exact_artist_identity(guest, name))
        && (row.track_time_millis - duration * 1000.0).abs() <= 1_000.0
}

fn credit_targets(tracks: &[LocalTrack]) -> impl Iterator<Item = (usize, &LocalTrack)> {
    tracks.iter().enumerate().filter(|(_, local)| local.fields.iter()
        .any(|field| matches!(field, Field::AlbumArtist | Field::Year)))
}

pub(in super::super) async fn gather(
    tracks: &[LocalTrack],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<ProgramEvidence, String> {
    let [first, second] = tracks else {
        return Ok(ProgramEvidence::default());
    };
    if services.providers.apple_catalog_base() != Some("https://itunes.apple.com")
        || services.providers.musicbrainz_base() != "https://musicbrainz.org/ws/2"
        || cancelled.load(Ordering::Acquire)
        || title_key(&first.album) != title_key(&second.album)
        || !exact_artist_identity(&first.album_artist, &second.album_artist)
        || !tracks.iter().all(distributor_file)
    {
        return Ok(ProgramEvidence::default());
    }
    let album = &first.album;
    let artist = &first.album_artist;
    let credits: Vec<_> = tracks
        .iter()
        .map(|local| split_collaborative_artists(&local.track.artist, &local.track.artists))
        .collect();
    if credits.iter().any(|names| names.len() != 2)
        || exact_artist_identity(&credits[0][1], &credits[1][1])
        || !tracks.iter().all(|t| {
            t.track
                .title
                .as_deref()
                .is_some_and(|s| title_key(s) == title_key(album))
        })
    {
        return Ok(ProgramEvidence::default());
    }
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "distributor_client_unavailable")?;
    let term = format!("{artist} {album}");
    let search = search_programs(&http, &term, "100").await?;
    let programs: Vec<_> = search
        .iter()
        .filter(|row| {
            row["name"]
                .as_str()
                .is_some_and(|n| catalog_title(n) == catalog_title(album))
                && row["artist"]
                    .as_str()
                    .is_some_and(|name| exact_artist_identity(name, artist))
        })
        .collect();
    if !(2..=4).contains(&programs.len()) {
        return Err("distributor_credit_programs_inconclusive".into());
    }
    let year = programs[0]["pub"]
        .as_str()
        .and_then(date_year)
        .ok_or("distributor_credit_year_missing")?;
    if !programs
        .iter()
        .all(|row| row["pub"].as_str().and_then(date_year) == Some(year))
        || tracks
            .iter()
            .any(|row| row.year.as_deref().is_some_and(|known| known != year))
    {
        return Err("distributor_credit_year_conflict".into());
    }
    let mut cohorts = Vec::new();
    for row in programs {
        if row["musiccnt"].as_str() != Some("2") {
            continue;
        }
        let id = row["albumid"]
            .as_str()
            .ok_or("distributor_credit_id_missing")?;
        let program = get_program(&http, id).await?;
        if !exact_artist_identity(&program.artist, artist)
            || catalog_title(&program.name) != catalog_title(album)
            || program.release_year() != Some(year)
            || program.musiclist.len() != 2
        {
            return Err("distributor_credit_detail_conflict".into());
        }
        let mapped = tracks
            .iter()
            .zip(&credits)
            .map(|(local, credit)| {
                let source = local.track.source.as_ref()?;
                let duration = local.track.length?;
                if !duration.is_finite()
                    || duration < 90.0
                    || !source.path.extension()?.eq_ignore_ascii_case("mp3")
                {
                    return None;
                }
                let bytes = source.path.metadata().ok()?.len();
                let mut rows = program.musiclist.iter().filter(|song| {
                    catalog_title(&song.songname) == catalog_title(album)
                        && same_credits(
                            credit,
                            &split_collaborative_artists(
                                &Some(crate::infra::text::comparison_text(&song.artist)),
                                &[],
                            ),
                        )
                        && song.duration.parse::<u64>().ok() == Some(duration.floor() as u64)
                        && format_size_matches(&song.format_info, "mp3", bytes)
                });
                let asset = rows.next()?;
                (rows.next().is_none()).then_some(asset.musicrid.clone())
            })
            .collect::<Option<Vec<_>>>();
        if let Some(assets) = mapped.filter(|assets| assets[0] != assets[1]) {
            cohorts.push((program.albumid, assets));
        }
    }
    let [(distributor, assets)] = cohorts.as_slice() else {
        return Err("distributor_credit_assets_unbound".into());
    };
    let rows = discover(
        services,
        "search",
        &[
            ("term", &term),
            ("media", "music"),
            ("entity", "song"),
            ("country", "us"),
            ("limit", "40"),
        ],
    )
    .await?;
    let client = MusicBrainzClient::at(
        services.providers.http(),
        services.providers.musicbrainz_base(),
    );
    let mut result = ProgramEvidence::default();
    let mut witnesses = Vec::new();
    for (index, local) in credit_targets(tracks) {
        let credit = &credits[index];
        let asset = &assets[index];
        let Some(duration) = local.track.length else {
            continue;
        };
        let mut matching = rows
            .iter()
            .filter(|row| retail_guest(row, album, credit, duration));
        let Some(hit) = matching.next() else {
            continue;
        };
        if matching.next().is_some() || date_year(&hit.release_date) != Some(year) {
            continue;
        }
        let id = hit.collection_id.to_string();
        let complete = discover(
            services,
            "lookup",
            &[
                ("id", &id),
                ("entity", "song"),
                ("country", "us"),
                ("limit", "40"),
            ],
        )
        .await?;
        let Some(collection) = complete
            .iter()
            .find(|row| row.wrapper_type == "collection" && row.collection_id == hit.collection_id)
        else {
            continue;
        };
        let songs: Vec<_> = complete
            .iter()
            .filter(|row| {
                row.wrapper_type == "track"
                    && row.kind == "song"
                    && row.collection_id == hit.collection_id
            })
            .collect();
        if !exact_artist_identity(&collection.artist_name, artist)
            || date_year(&collection.release_date) != Some(year)
            || songs.len() != collection.track_count as usize
            || songs
                .iter()
                .map(|row| row.track_id)
                .collect::<BTreeSet<_>>()
                .len()
                != songs.len()
        {
            continue;
        }
        let mut matches = songs
            .iter()
            .copied()
            .filter(|row| retail_guest(row, album, credit, duration));
        let Some(retail) = matches.next() else {
            continue;
        };
        if matches.next().is_some()
            || retail.track_id != hit.track_id
            || date_year(&retail.release_date) != Some(year)
        {
            continue;
        }
        if let Some(recording) = local.track.musicbrainz_track_id.as_deref() {
            if recording.parse::<Uuid>().is_err() {
                continue;
            }
            let Ok(identity) = client.recording_by_id_result(recording).await else {
                continue;
            };
            if identity.id != recording
                || title_key(&identity.title) != title_key(album)
                || !same_credits(credit, &identity.artists)
                || (identity.duration - duration).abs() > 1.0
            {
                continue;
            }
        } else if !collection
            .collection_name
            .strip_suffix(" - Single")
            .is_some_and(|name| title_key(name) == title_key(album))
        {
            // Without a captured recording identifier require the licensed single itself.
            continue;
        }
        let Some(source) = local.track.source.as_ref() else {
            continue;
        };
        let Ok(full) =
            raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled).await
        else {
            continue;
        };
        if aligned_preview_match(&retail.preview_url, &full, cancelled).await != Some(true) {
            continue;
        }
        for (field, value) in [
            (Field::AlbumArtist, json!(collection.artist_name)),
            (Field::Year, json!(year)),
        ] {
            observe(
                local,
                &mut result.observations,
                field,
                value.clone(),
                "Kuwo",
                &format!("https://www.kuwo.cn/album_detail/{distributor}"),
            );
            observe(
                local,
                &mut result.observations,
                field,
                value,
                "Apple Music",
                &format!(
                    "https://music.apple.com/us/album/{}?i={}",
                    retail.collection_id, retail.track_id
                ),
            );
        }
        witnesses.push(
            json!({"fileName":local.file_name,"asset":asset,"retailTrackId":retail.track_id}),
        );
    }
    result.diagnostic = json!({"status":"distributor_credit_occurrences_reviewed","albumId":distributor,"witnesses":witnesses});
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[test]
    fn completed_companion_does_not_add_a_post_binding_network_dependency() {
        use super::*;
        let local = |name: &str, fields| LocalTrack {
            file_name:name.into(),fields,binding:"fixture".into(),album:"Song".into(),album_artist:"Lead".into(),year:None,
            track:TrackCandidate::default(),musicbrainz_release_id:None,discogs_release_id:None,
        };
        let tracks=[local("target",vec![Field::Year]),local("complete",vec![]),local("genre-only",vec![Field::Genre])];
        assert_eq!(credit_targets(&tracks).map(|(i,_)|i).collect::<Vec<_>>(),vec![0],
            "both assets constrain the shared cohort, but a completed companion's later Apple/MB/preview failure cannot erase a target's verified result");
    }

    use super::*;

    #[test]
    fn a_near_duration_and_shared_title_cannot_substitute_a_guest() {
        let mut song = AppleTrack {
            wrapper_type: "track".into(),
            kind: "song".into(),
            collection_id: 1,
            track_id: 2,
            artist_name: "Lead".into(),
            track_time_millis: 220_004.0,
            track_name: "Song (feat. Guest)".into(),
            ..Default::default()
        };
        let credits = vec!["Lead".into(), "Guest".into()];
        assert!(retail_guest(&song, "Song", &credits, 220.0));
        song.track_name = "Song (feat. Someone Else)".into();
        assert!(!retail_guest(&song, "Song", &credits, 220.0));
        song.track_name = "Song (Live) (feat. Guest)".into();
        assert!(!retail_guest(&song, "Song", &credits, 220.0));
    }
}
