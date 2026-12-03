//! Corroborate the album artist of a named edit without selecting its edition.
use super::interlude_program::{aligned_preview_match, discover, programs};
use super::*;
use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};

fn single_name(name: &str, album: &str) -> bool {
    normalized_release_identity(name)
        .strip_suffix(" single")
        .is_some_and(|base| base == normalized_release_identity(album))
}

fn retail_edits<'a>(
    local: &LocalTrack,
    ids: &BTreeSet<u64>,
    rows: &'a [AppleTrack],
) -> Option<Vec<(&'a AppleTrack, &'a AppleTrack)>> {
    let mut candidates = BTreeSet::new();
    let mut edits = Vec::new();
    for &id in ids {
        let collection = rows
            .iter()
            .find(|row| row.wrapper_type == "collection" && row.collection_id == id)?;
        let tracks: Vec<_> = rows
            .iter()
            .filter(|row| {
                row.wrapper_type == "track" && row.kind == "song" && row.collection_id == id
            })
            .collect();
        if collection.track_count == 0
            || !single_name(&collection.collection_name, &local.album)
            || tracks.len() != collection.track_count as usize
            || tracks.iter().any(|row| row.track_id == 0)
            || tracks
                .iter()
                .map(|row| row.track_id)
                .collect::<BTreeSet<_>>()
                .len()
                != tracks.len()
        {
            return None;
        }
        for track in tracks {
            let recording = TrackCandidate {
                title: Some(track.track_name.clone()),
                artist: Some(track.artist_name.clone()),
                length: Some(track.track_time_millis),
                ..Default::default()
            };
            match matched_recording(local, &recording, true) {
                RecordingMatch::None => continue,
                // An alternate spelling can conceal a competing credit.
                RecordingMatch::AlternateSpelling => return Some(Vec::new()),
                RecordingMatch::Exact => {}
            }
            if track.collection_name != collection.collection_name
                || !exact_artist_identity(&collection.artist_name, &local.album_artist)
                || (!track.collection_artist_name.is_empty()
                    && !exact_artist_identity(
                        &track.collection_artist_name,
                        &collection.artist_name,
                    ))
            {
                return Some(Vec::new());
            }
            candidates.insert(id);
            edits.push((collection, track));
        }
    }
    programs(&candidates, rows)?;
    Some(edits)
}

pub(super) async fn gather<'a>(
    local: &LocalTrack,
    existing: &[Observation],
    native: impl Iterator<Item = &'a AlbumCandidate>,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Result<Option<Observation>, String> {
    let has_named_edit = local.track.title.as_deref().is_some_and(|title| {
        title
            .trim()
            .strip_suffix(')')
            .and_then(|title| title.rsplit_once('('))
            .is_some_and(|(name, version)| {
                version.to_ascii_lowercase().ends_with(" mix edit")
                    && title_key(name) == title_key(&local.album)
            })
    });
    let has_discogs_credit = existing.iter().any(|row| {
        row.authority == "Discogs"
            && row.field == Field::AlbumArtist
            && row
                .value
                .as_str()
                .is_some_and(|name| exact_artist_identity(name, &local.album_artist))
    });
    if !has_named_edit
        || !has_discogs_credit
        || cancelled.load(Ordering::Acquire)
        || local.musicbrainz_release_id.is_some()
        || local.discogs_release_id.is_some()
    {
        return Ok(None);
    }
    let competing_credit = native
        .filter(|release| {
            release.album.as_deref().is_some_and(|album| {
                single_name(album, &local.album) || exact_album_identity(album, &local.album)
            }) && release
                .album_artist
                .as_ref()
                .or(release.artist.as_ref())
                .is_none_or(|artist| !exact_artist_identity(artist, &local.album_artist))
        })
        .any(|release| {
            release.tracks.iter().any(|track| {
                !is_video_medium(track.media_type.as_deref())
                    && matched_recording(local, track, release.source == LookupSource::Musicbrainz)
                        != RecordingMatch::None
            })
        });
    if competing_credit {
        return Ok(None);
    }
    let Some(source) = local.track.source.as_ref() else {
        return Ok(None);
    };
    let term = format!("{} {}", local.album_artist, local.album);
    let search = discover(
        services,
        "search",
        &[
            ("term", &term),
            ("entity", "album"),
            ("country", "jp"),
            ("limit", "30"),
        ],
    )
    .await?;
    let ids: BTreeSet<_> = search
        .iter()
        .filter(|row| {
            row.wrapper_type == "collection"
                && row.collection_id != 0
                && single_name(&row.collection_name, &local.album)
        })
        .map(|row| row.collection_id)
        .collect();
    if !(1..=4).contains(&ids.len()) || cancelled.load(Ordering::Acquire) {
        return Ok(None);
    }
    let ids_parameter = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
    let rows = discover(
        services,
        "lookup",
        &[
            ("id", &ids_parameter),
            ("entity", "song"),
            ("country", "jp"),
            ("limit", "40"),
        ],
    )
    .await?;
    let Some(edits) = retail_edits(local, &ids, &rows) else {
        return Err("incomplete_retail_program".into());
    };
    let [(collection, edit)] = edits.as_slice() else {
        return Ok(None);
    };
    let raw = raw_fingerprint_file_with(&fpcalc_executable(), &source.path, cancelled)
        .await
        .map_err(|_| "local_fingerprint_unavailable")?;
    if aligned_preview_match(&edit.preview_url, &raw, cancelled).await != Some(true) {
        return Err("retail_preview_unverified".into());
    }
    Ok(Some(Observation {
        file_name: local.file_name.clone(),
        input_sha256: local.binding.clone(),
        field: Field::AlbumArtist,
        value: json!(collection.artist_name),
        authority: "Apple".into(),
        source: format!(
            "https://music.apple.com/jp/album/{}?i={}",
            collection.collection_id, edit.track_id
        ),
        scope: Field::AlbumArtist.scope(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_complete_single_can_corroborate_the_release_artist_for_the_exact_mix_edit() {
        let mut local = LocalTrack {
            file_name: "Night Run (Club Mix Edit).mp3".into(),
            fields: vec![
                Field::AlbumArtist,
                Field::TrackNumber,
                Field::DiscNumber,
                Field::Year,
            ],
            binding: "frozen-bytes".into(),
            album: "Night Run".into(),
            album_artist: "Example Artist".into(),
            year: None,
            track: TrackCandidate {
                title: Some("Night Run (Club Mix Edit)".into()),
                artist: Some("Example Artist".into()),
                length: Some(236.920),
                ..TrackCandidate::default()
            },
            musicbrainz_release_id: None,
            discogs_release_id: None,
        };
        let collection = AppleTrack {
            wrapper_type: "collection".into(),
            collection_id: 10,
            collection_name: "Night Run - Single".into(),
            artist_name: "Example Artist".into(),
            track_count: 2,
            release_date: "2004-04-26".into(),
            ..AppleTrack::default()
        };
        let track = |position: u32, name: &str, duration: f64| AppleTrack {
            wrapper_type: "track".into(),
            kind: "song".into(),
            collection_id: 10,
            collection_name: "Night Run - Single".into(),
            artist_name: "Example Artist".into(),
            track_id: 100 + position as u64,
            track_name: name.into(),
            track_time_millis: duration,
            track_number: Some(position),
            disc_number: Some(1),
            ..AppleTrack::default()
        };
        let mut rows = [
            collection,
            track(1, "Night Run", 209_000.0),
            track(2, "Night Run (Club Mix Edit)", 236_904.0),
        ];
        let ids = BTreeSet::from([10]);
        assert_eq!(
            retail_edits(&local, &ids, &rows).unwrap()[0].1.track_id,
            102
        );
        local.track.length = Some(578.187); // The full mix can share the edit's preview.
        assert!(retail_edits(&local, &ids, &rows).unwrap().is_empty());
        local.track.length = Some(236.920);
        rows[0].artist_name = "Various Artists".into();
        assert!(retail_edits(&local, &ids, &rows).unwrap().is_empty());
        rows[0].artist_name = "Example Artist".into();
        rows[2].collection_artist_name = "Another Album Artist".into();
        assert!(retail_edits(&local, &ids, &rows).unwrap().is_empty());
        assert!(retail_edits(&local, &ids, &rows[..2]).is_none());

        rows[2].collection_artist_name.clear();
        let mut ambiguous = Vec::from(rows);
        ambiguous.push(AppleTrack {
            wrapper_type: "collection".into(),
            collection_id: 20,
            collection_name: "Night Run - Single".into(),
            artist_name: "Another Album Artist".into(),
            track_count: 1,
            ..Default::default()
        });
        ambiguous.push(AppleTrack {
            collection_id: 20,
            track_id: 201,
            ..track(1, "Night Run (Club Mix Edit)", 236_904.0)
        });
        assert!(retail_edits(&local, &BTreeSet::from([10, 20]), &ambiguous)
            .unwrap()
            .is_empty());
    }
}
