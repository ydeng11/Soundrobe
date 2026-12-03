//! Closest-edition conventions: validate recording occurrences, not original pressing identity.
use super::*;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

pub(super) struct Mapping {
    pub row: usize,
    pub tracks: Vec<Option<TrackCandidate>>,
    pub entries: Vec<Value>,
    pub covered: usize,
}

pub(super) fn song_key(title: &str) -> String {
    static BILLING: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let title = BILLING
        .get_or_init(|| Regex::new(r"(?i)\s*[\[(](?:feat\.?|featuring)\b[^\])]*[\])]\s*$").unwrap())
        .replace(title, "");
    normalized_release_identity(&title)
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect()
}

pub(super) fn pair(local: &TrackCandidate, remote: &TrackCandidate) -> bool {
    let Some((a, b)) = local.length.zip(remote.length) else {
        return false;
    };
    if !a.is_finite() || !b.is_finite() || a <= 0.0 || b <= 0.0 || (a - b).abs() > 1.5 {
        return false;
    }
    let Some((a, b)) = local.title.as_deref().zip(remote.title.as_deref()) else {
        return false;
    };
    if song_key(a).is_empty()
        || song_key(a) != song_key(b)
        || !crate::commands::auto_tag_acoustid::recording_versions_compatible(local, b, None)
        || !crate::commands::auto_tag_acoustid::recording_versions_compatible(remote, a, None)
        || !crate::commands::track_matcher::track_versions_compatible(
            local,
            local.filename.as_deref().unwrap_or(a),
            remote,
        )
    {
        return false;
    }
    static RECORDING_VERSION: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let explicit_version = RECORDING_VERSION.get_or_init(|| Regex::new(
        r"(?i)\b(live|remix|mix|edit|version|extended|dub|demo|acoustic|instrumental|karaoke|acapella|clean|explicit|mono|stereo|remaster(?:ed)?)\b").unwrap());
    if remote.match_titles.iter().any(|title| {
        !crate::commands::auto_tag_acoustid::recording_versions_compatible(local, title, None)
            || !crate::commands::auto_tag_acoustid::versions_compatible(title, a)
            || (explicit_version.is_match(title) && song_key(title) != song_key(a))
    }) {
        return false;
    }
    if local
        .musicbrainz_track_id
        .as_ref()
        .zip(remote.musicbrainz_track_id.as_ref())
        .is_some_and(|(a, b)| a != b)
    {
        return false;
    }
    let local = split_collaborative_artists(&local.artist, &local.artists);
    let remote = if remote.provider_performer_entities.is_empty() {
        split_collaborative_artists(&remote.artist, &remote.artists)
    } else {
        remote.provider_performer_entities.clone()
    };
    !local.is_empty() && local.len() == remote.len()
        && local.iter().zip(&remote).all(|(a, b)| exact_artist_identity(a, b))
}

pub(super) fn map(
    row: usize,
    request: &LookupRequest,
    album: &AlbumCandidate,
    remote: &[TrackCandidate],
    holds: &BTreeMap<usize, &str>,
) -> Mapping {
    let family = request
        .album_hint
        .as_deref()
        .zip(album.album.as_deref())
        .is_some_and(|(a, b)| exact_album_identity(a, b));
    let matrix: Vec<Vec<usize>> = request
        .tracks
        .iter()
        .enumerate()
        .map(|(i, local)| {
            if !family || holds.contains_key(&i) {
                return Vec::new();
            }
            remote
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    !crate::state::providers::is_video_medium(r.media_type.as_deref())
                        && pair(local, r)
                })
                .map(|(i, _)| i)
                .collect()
        })
        .collect();
    let mut tracks = Vec::new();
    let mut entries = Vec::new();
    for (i, possibilities) in matrix.iter().enumerate() {
        let reason = if !family {
            "different_album_family"
        } else if let Some(reason) = holds.get(&i) {
            *reason
        } else if possibilities.is_empty() {
            "recording_title_credit_version_or_duration_mismatch"
        } else if possibilities.len() != 1 {
            "ambiguous_selected_occurrence"
        } else if matrix
            .iter()
            .filter(|rows| rows.contains(&possibilities[0]))
            .count()
            != 1
        {
            "contested_selected_occurrence"
        } else {
            "unique_title_credit_version_duration_match"
        };
        let mut chosen = (reason == "unique_title_credit_version_duration_match")
            .then(|| remote[possibilities[0]].clone());
        let mut held_fields = Vec::new();
        if let Some(r) = chosen.as_mut() {
            let remote_position = r.track_number;
            if request.tracks[i]
                .disc_number
                .zip(r.disc_number)
                .is_some_and(|(a, b)| a != b)
            {
                r.track_number = None;
                held_fields.push("trackNumber");
            }
            if request.tracks[i]
                .tagged_track_number
                .zip(remote_position)
                .is_some_and(|(a, b)| a != b)
            {
                r.disc_number = None;
                held_fields.push("discNumber");
            }
        }
        entries.push(
            json!({"track":i,"status":if chosen.is_some(){"mapped"}else{"unmapped"},
            "reason":reason,"position":chosen.as_ref().and_then(|r|r.track_number),
            "disc":chosen.as_ref().and_then(|r|r.disc_number),"heldFields":held_fields}),
        );
        tracks.push(chosen);
    }
    let covered = tracks.iter().filter(|track| track.is_some()).count();
    Mapping {
        row,
        tracks,
        entries,
        covered,
    }
}

pub(super) fn normalized_rows(album: &AlbumCandidate) -> Vec<TrackCandidate> {
    album
        .tracks
        .iter()
        .cloned()
        .map(|mut row| {
            if album.source == LookupSource::Musicbrainz {
                row.length = row.length.map(|n| n / 1000.0);
            }
            row
        })
        .collect()
}

fn seconds(value: &str) -> Option<f64> {
    value
        .split(':')
        .try_fold(0.0, |sum, n| Some(sum * 60.0 + n.parse::<f64>().ok()?))
}

fn printed_position(value: &Value) -> (Option<u32>, Option<u32>) {
    if let Some(n) = value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
    {
        return (None, Some(n));
    }
    let Some(s) = value.as_str() else {
        return (None, None);
    };
    let s = s.trim().trim_start_matches("CD").trim_start_matches("cd");
    let pos = |s: &str| s.parse::<u32>().ok().filter(|n| *n > 0);
    if let Some((d, t)) = s.split_once('-').or_else(|| s.split_once('.')) {
        (pos(d), pos(t))
    } else {
        (None, pos(s))
    }
}

fn audio_label(label: &Value) -> Option<String> {
    static AUDIO: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let captures = AUDIO
        .get_or_init(|| {
            Regex::new(r"(?i)^(cd|compact disc|sacd|dvd-audio|blu-ray audio)(?:$|[\s\d:–—-])")
                .unwrap()
        })
        .captures(label.as_str()?.trim())?;
    Some(captures[1].to_owned())
}

pub(super) fn raw_rows(raw: &Value, album: &AlbumCandidate) -> Option<Vec<TrackCandidate>> {
    if raw["complete"] != true {
        return None;
    }
    let make = |r: &Value, disc: Option<u32>, format: Option<String>| {
        let credits: Vec<_> = r["credits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let artist = credits
            .first()
            .cloned()
            .or_else(|| album.album_artist.clone())
            .or_else(|| album.artist.clone());
        let recording_credits: Vec<_> = r["recordingCredits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let mut match_titles: Vec<_> = r["recordingTitle"]
            .as_str()
            .map(str::to_owned)
            .into_iter()
            .collect();
        if let Some(qualifier) = r["disambiguation"].as_str() {
            if let Some(title) = r["recordingTitle"].as_str().or_else(|| r["title"].as_str()) {
                match_titles.push(format!("{title} ({qualifier})"));
            }
        }
        TrackCandidate {
            title: r["title"].as_str().map(str::to_owned),
            match_titles,
            artist,
            artists: credits.clone(),
            provider_performer_entities: if recording_credits.is_empty() {
                credits
            } else {
                recording_credits
            },
            length: r["lengthMs"]
                .as_f64()
                .map(|n| n / 1000.0)
                .or_else(|| r["duration"].as_str().and_then(seconds)),
            track_number: printed_position(&r["position"]).1,
            disc_number: disc,
            media_type: format,
            musicbrainz_track_id: r["recordingId"].as_str().map(str::to_owned),
            ..Default::default()
        }
    };
    let mut rows = Vec::new();
    if album.source == LookupSource::Musicbrainz {
        for m in raw["media"].as_array()? {
            let format = m["format"].as_str().map(str::to_owned);
            if crate::state::providers::is_video_medium(format.as_deref()) {
                continue;
            }
            for r in m["tracks"].as_array()? {
                if r["video"] == true {
                    continue;
                }
                rows.push(make(
                    r,
                    m["medium"].as_u64().and_then(|n| u32::try_from(n).ok()),
                    format.clone(),
                ));
            }
        }
    } else {
        let video = album
            .formats
            .iter()
            .any(|s| crate::state::providers::is_video_medium(Some(s)));
        let mut heading = None;
        for r in raw["tracklist"].as_array()? {
            if r["type"] == "heading" {
                heading = audio_label(&r["title"]);
                continue;
            }
            if let Some(sub) = r["subtracks"].as_array() {
                let format = audio_label(&r["title"]);
                if (video && format.is_none())
                    || r["title"]
                        .as_str()
                        .is_some_and(|s| crate::state::providers::is_video_medium(Some(s)))
                {
                    continue;
                }
                for r in sub {
                    let (d, _) = printed_position(&r["position"]);
                    rows.push(make(
                        r,
                        d,
                        format.clone().or_else(|| album.formats.first().cloned()),
                    ));
                }
            } else if r["type"] != "index" {
                let (d, _) = printed_position(&r["position"]);
                if !video || heading.is_some() {
                    rows.push(make(
                        r,
                        d,
                        heading.clone().or_else(|| album.formats.first().cloned()),
                    ));
                }
            }
        }
    }
    Some(rows)
}

// Different local version claims sharing the same acoustic content cannot
// identify a provider occurrence. Unqualified anchor files remain eligible.
pub(super) async fn recording_holds(
    groups: &[Group],
    cancelled: &AtomicBool,
) -> BTreeMap<usize, &'static str> {
    use crate::infra::acoustid::{fpcalc_executable, raw_fingerprint_file_with};
    let tracks: Vec<_> = groups.iter().flat_map(|g| &g.tracks).collect();
    let mut families = BTreeMap::<String, Vec<usize>>::new();
    for (i, t) in tracks.iter().enumerate() {
        if let Some(title) = t.data.title.as_deref() {
            let credit = split_collaborative_artists(&t.data.artist, &t.data.artists);
            let family = format!(
                "{}|{}",
                credit
                    .first()
                    .map(|c| normalized_release_identity(c))
                    .unwrap_or_default(),
                song_key(title.split(['(', '[']).next().unwrap_or(title))
            );
            families.entry(family).or_default().push(i);
        }
    }
    let mut holds = BTreeMap::new();
    let mut budget = 10;
    for members in families.values().filter(|m| m.len() > 1) {
        let versioned: Vec<_> = members
            .iter()
            .copied()
            .filter(|&i| {
                tracks[i].data.title.as_deref().is_some_and(|t| {
                    song_key(t) != song_key(t.split(['(', '[']).next().unwrap_or(t))
                })
            })
            .collect();
        if versioned.is_empty() {
            continue;
        }
        if members.len() > budget {
            for i in versioned {
                holds.insert(i, "local_version_audio_budget_exhausted");
            }
            continue;
        }
        budget -= members.len();
        let mut fingerprints = Vec::new();
        let mut unavailable = false;
        for &i in members {
            let result = tokio::time::timeout(
                Duration::from_secs(15),
                raw_fingerprint_file_with(&fpcalc_executable(), &tracks[i].bound.path, cancelled),
            )
            .await;
            if let Ok(Ok(fp)) = result {
                fingerprints.push(fp);
            } else {
                unavailable = true;
            }
        }
        let collision = fingerprints.iter().enumerate().any(|(i, a)| {
            fingerprints.iter().skip(i + 1).any(|b| {
                let n = a.len().min(b.len());
                n >= 100 && a.iter().zip(b).filter(|(a, b)| a == b).count() * 100 >= n * 98
            })
        });
        if unavailable || collision {
            for i in versioned {
                holds.insert(
                    i,
                    if collision {
                        "local_version_audio_collision"
                    } else {
                        "local_version_audio_unavailable"
                    },
                );
            }
        }
    }
    holds
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recording_level_version_claims_survive_release_row_projection() {
        for recording in [
            json!({"title":"Road (live)","video":false,"artist-credit":[{"name":"Solo"}]}),
            json!({"title":"Road (Extended Mix)","video":false,"artist-credit":[{"name":"Solo"}]}),
            json!({"title":"Road (Acoustic)","video":false,"artist-credit":[{"name":"Solo"}]}),
            json!({"title":"Road","disambiguation":"live","video":false,"artist-credit":[{"name":"Solo"}]}),
        ] {
            let body = json!({"media":[{"position":1,"format":"CD","track-count":1,"tracks":[
                {"position":7,"title":"Road","length":2000,"recording":recording}]}]});
            let raw = supplied_rows(&body, true).unwrap();
            let rows = raw_rows(&raw, &album()).unwrap();
            assert!(
                !pair(&song("Road", 2.0), &rows[0]),
                "a plain release title cannot hide an explicitly different recording version: {raw}"
            );
        }
    }
    #[test]
    fn mixed_discogs_media_require_explicit_audio_context_not_numeric_positions() {
        let mut release = album();
        release.source = LookupSource::Discogs;
        release.formats = vec!["CD".into(), "DVD".into()];
        let row = |position: &str, title: &str| {
            json!({"position":position,"title":title,
            "duration":"0:02","credits":["Solo"],"type":"track"})
        };
        let raw = json!({"complete":true,"tracklist":[
            {"type":"heading","title":"CD"}, row("1-01","Road"),
            {"type":"heading","title":"DVD"}, row("2-03","Video")
        ]});
        let rows = raw_rows(&raw, &release).unwrap();
        assert_eq!(
            rows.len(),
            1,
            "numeric DVD positions are not audio medium evidence"
        );
        assert_eq!(rows[0].title.as_deref(), Some("Road"));
        let unbound = json!({"complete":true,"tracklist":[row("2-03","Road")]});
        assert!(raw_rows(&unbound, &release).unwrap().is_empty());
    }
    #[test]
    fn ambiguous_occurrences_cannot_make_an_edition_eligible() {
        let result = map(
            0,
            &request(vec![song("Road", 2.0)]),
            &album(),
            &[song("Road", 2.0), song("Road", 2.0)],
            &BTreeMap::new(),
        );
        assert_eq!(
            result.covered, 0,
            "only uniquely usable mappings can authorize a selected edition"
        );
    }
    fn song(title: &str, seconds: f64) -> TrackCandidate {
        TrackCandidate {
            title: Some(title.into()),
            artist: Some("Solo".into()),
            length: Some(seconds),
            track_number: Some(7),
            disc_number: Some(2),
            ..Default::default()
        }
    }
    fn album() -> AlbumCandidate {
        AlbumCandidate {
            album: Some("Sessions".into()),
            artist: Some("Solo".into()),
            source: LookupSource::Musicbrainz,
            ..Default::default()
        }
    }
    fn request(tracks: Vec<TrackCandidate>) -> LookupRequest {
        LookupRequest {
            album_hint: Some("Sessions".into()),
            tracks,
            ..Default::default()
        }
    }
    #[test]
    fn closest_mapping_is_partial_unique_and_never_uses_positions_as_recording_identity() {
        let source = vec![song("Road", 2.0)];
        let local = request(vec![song("Road", 2.0), song("Unknown", 3.0)]);
        let result = map(0, &local, &album(), &source, &BTreeMap::new());
        assert_eq!(result.covered, 1);
        assert!(result.tracks[0].is_some());
        assert!(result.tracks[1].is_none());
        for tracks in [
            vec![song("Road", 2.0), song("Road", 2.0)],
            vec![song("Road", 2.0), song("Road", 2.0)]
                .into_iter()
                .rev()
                .collect(),
        ] {
            assert!(
                map(0, &request(tracks), &album(), &source, &BTreeMap::new())
                    .tracks
                    .iter()
                    .all(Option::is_none)
            );
        }
        assert!(map(
            0,
            &request(vec![song("Road", 2.0)]),
            &album(),
            &[song("Road", 2.0), song("Road", 2.0)],
            &BTreeMap::new()
        )
        .tracks[0]
            .is_none());
    }
    #[test]
    fn selected_recording_rejects_versions_credits_duration_and_identity_conflicts() {
        let local = song("Road", 2.0);
        assert!(!pair(&local, &song("Road (Remix)", 2.0)));
        assert!(!pair(&song("Road (Remix)", 2.0), &local));
        assert!(!pair(&local, &song("Road", 20.0)));
        let mut other = local.clone();
        other.artist = Some("Other".into());
        assert!(!pair(&local, &other));
        let mut guest = local.clone();
        guest.artists = vec!["Solo".into(), "Guest".into()];
        assert!(!pair(&guest, &local));
        assert!(!pair(&local, &guest),
            "a missing local guest credit cannot authorize the featured catalogue occurrence");
        let mut ordered = local.clone();
        ordered.artists = vec!["Solo".into(), "Guest A".into(), "Guest B".into()];
        let mut reversed = ordered.clone();
        reversed.provider_performer_entities = vec!["Solo".into(), "Guest B".into(), "Guest A".into()];
        assert!(!pair(&ordered, &reversed), "ordered credits are occurrence evidence, not a set");
        reversed.provider_performer_entities = ordered.artists.clone();
        assert!(pair(&ordered, &reversed), "complete agreeing credits remain eligible");
        let mut a = local.clone();
        a.musicbrainz_track_id = Some("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".into());
        let mut b = local;
        b.musicbrainz_track_id = Some("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".into());
        assert!(!pair(&a, &b));
    }
    #[test]
    fn selected_positions_do_not_create_a_false_pair_with_populated_conjugate_position() {
        let mut local = song("Road", 2.0);
        local.disc_number = Some(1);
        let r = map(
            0,
            &request(vec![local]),
            &album(),
            &[song("Road", 2.0)],
            &BTreeMap::new(),
        );
        assert!(r.tracks[0].as_ref().unwrap().track_number.is_none());
        let mut local = song("Road", 2.0);
        local.disc_number = None;
        local.tagged_track_number = Some(3);
        let r = map(
            0,
            &request(vec![local]),
            &album(),
            &[song("Road", 2.0)],
            &BTreeMap::new(),
        );
        assert!(r.tracks[0].as_ref().unwrap().disc_number.is_none());
    }
    #[test]
    fn complete_raw_media_preserve_duplicate_occurrences_and_exclude_video() {
        let row =
            json!({"title":"Road","position":7,"lengthMs":2000,"credits":["Solo"],"video":false});
        let raw = json!({"complete":true,"media":[
            {"medium":1,"format":"CD","tracks":[row.clone()]},
            {"medium":2,"format":"SACD","tracks":[row.clone()]},
            {"medium":3,"format":"DVD-Video","tracks":[row.clone()]},
            {"medium":4,"format":"Blu-ray","tracks":[{"video":true,"title":"Road","position":7,"lengthMs":2000}]}]});
        let tracks = raw_rows(&raw, &album()).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].length, Some(2.0));
        assert!(map(
            0,
            &request(vec![song("Road", 2.0)]),
            &album(),
            &tracks,
            &BTreeMap::new()
        )
        .tracks[0]
            .is_none());
        assert_eq!(printed_position(&json!("2-03")), (Some(2), Some(3)));
        assert_eq!(printed_position(&json!("A1")), (None, None));
    }
}
