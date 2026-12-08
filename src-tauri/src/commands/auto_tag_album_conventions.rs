//! Fill remaining gaps from the selected album's tags and accepted field decisions.
use super::*;

const SHARED: [Field; 3] = [Field::AlbumArtist, Field::Genre, Field::Year];

#[derive(Default)]
struct AlbumAgreement {
    values: BTreeSet<String>,
    songs: BTreeSet<(String, Option<String>)>,
}

#[derive(Clone, Copy)]
enum Donor {
    Stored,
    Accepted,
}

impl AlbumAgreement {
    fn observe(
        &mut self,
        field: Field,
        value: &Value,
        title: Option<&str>,
        recording_id: Option<&str>,
        donor: Donor,
    ) {
        let Some(text) = value.as_str().filter(|_| field.valid(value)) else {
            return;
        };
        self.values.insert(text.to_owned());
        // The preview certifies a year for its particular file. A programme,
        // first-release date or partially aligned edition has no wider binding.
        if field == Field::AlbumArtist || (field == Field::Year && matches!(donor, Donor::Accepted))
        {
            return;
        }
        let Some(title) = title else { return };
        static QUALIFIER: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(r"(?i)[(\[]|\s+[-–—]\s+|\s+(?:feat\.?|ft\.?|featuring)\s+").unwrap()
        });
        let title = crate::infra::text::comparison_text(title);
        let base = QUALIFIER.split(&title).next().unwrap_or_default();
        // An unbracketed named remix can contain both a performer and a mix
        // name. Its text alone does not demonstrate a second independent song.
        static UNBOUND_VERSION: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(r"(?i)\b(?:mix|remix(?:ed)?|edit|version|dub|instrumental|a ?cap+ella|remaster(?:ed)?|demo|karaoke|acoustic)\b|\s+live\b").unwrap()
        });
        if UNBOUND_VERSION.is_match(base) {
            return;
        }
        let key = choice::song_key(base);
        if !key.is_empty() {
            self.songs.insert((
                key,
                recording_id
                    .filter(|id| !id.trim().is_empty())
                    .map(|id| id.trim().to_lowercase()),
            ));
        }
    }

    fn shared(&self, field: Field) -> Option<&str> {
        if self.values.len() != 1 {
            return None;
        }
        if field != Field::AlbumArtist
            && !self.songs.iter().any(|(title, id)| {
                self.songs.iter().any(|(other, other_id)| {
                    title != other && (id.is_none() || other_id.is_none() || id != other_id)
                })
            })
        {
            return None;
        }
        self.values.first().map(String::as_str)
    }
}

pub(super) async fn extend(
    groups: &[Group],
    policies: &mut [PolicyValues],
    observations: &[fields::Observation],
    clear: &[String],
    queue: &WriteQueue,
    cancelled: &AtomicBool,
) -> Result<(), ApiError> {
    let mut shared = BTreeMap::<Field, AlbumAgreement>::new();
    let mut accepted_positions = BTreeMap::new();
    for (index, (group, policy)) in groups.iter().zip(policies.iter()).enumerate() {
        super::super::check_cancelled(cancelled)?;
        for track in &group.tracks {
            for field in SHARED {
                let value = field.value(&track.data);
                shared.entry(field).or_default().observe(
                    field,
                    &value,
                    track.data.title.as_deref(),
                    track.data.musicbrainz_track_id.as_deref(),
                    Donor::Stored,
                );
            }
        }
        // Preview the same guarded decisions as the writer. A held estimate or
        // an uncorroborated observation must never become an album-wide seed.
        if observations.is_empty()
            && policy
                .values()
                .all(|entry| entry.origin == PolicyOrigin::LibraryInference)
        {
            continue;
        }
        let preview = fields::review_album_with_policy(
            &group.path,
            fields::FieldReviewRequest {
                apply: false,
                observations: observations.to_vec(),
            },
            policy,
            queue,
            cancelled,
        )
        .await?;
        let tracks: BTreeMap<_, _> = group
            .tracks
            .iter()
            .map(|track| (name(track), &track.data))
            .collect();
        for row in preview.field_review {
            if row.status != "proposed" {
                continue;
            }
            let Some(value) = row.value else { continue };
            if SHARED.contains(&row.field) {
                if row.origin != Some(PolicyOrigin::LibraryInference) {
                    let Some(track) = tracks.get(row.file_name.as_str()) else {
                        return Err(ApiError::Message(
                            "Album inventory changed during field review".into(),
                        ));
                    };
                    shared.entry(row.field).or_default().observe(
                        row.field,
                        &value,
                        track.title.as_deref(),
                        track.musicbrainz_track_id.as_deref(),
                        Donor::Accepted,
                    );
                }
            } else if let Some(number) = value.as_u64().and_then(|n| u32::try_from(n).ok()) {
                accepted_positions.insert((index, row.file_name, row.field), number);
            }
        }
    }

    let agreed: BTreeMap<_, _> = shared
        .iter()
        .filter_map(|(&field, evidence)| Some((field, evidence.shared(field)?)))
        .collect();
    for (index, (group, policy)) in groups.iter().zip(policies).enumerate() {
        let accepted = |track: &Track, field| {
            accepted_positions
                .get(&(index, name(track).to_owned(), field))
                .copied()
        };
        let positions = local_positions(group.tracks.iter().map(|track| {
            track
                .data
                .track_number
                .or_else(|| accepted(track, Field::TrackNumber))
        }));
        let discs: BTreeSet<_> = group
            .tracks
            .iter()
            .filter_map(|track| {
                track
                    .data
                    .disc_number
                    .or_else(|| accepted(track, Field::DiscNumber))
            })
            .collect();
        let group_disc = match discs.len() {
            0 if cd_label(label(group)) => label(group)
                .split(|c: char| !c.is_ascii_digit())
                .find_map(|run| run.parse::<u32>().ok()),
            0 => Some(index as u32 + 1),
            1 => discs.first().copied(),
            _ => None,
        };
        for (track, position) in group.tracks.iter().zip(positions) {
            for field in SHARED {
                let Some(value) = agreed.get(&field) else {
                    continue;
                };
                let key = (name(track).to_owned(), field);
                if policy
                    .get(&key)
                    .is_some_and(|entry| entry.source == "library:artist-folder")
                {
                    policy.remove(&key);
                }
                put(
                    policy,
                    track,
                    field,
                    json!(value),
                    PolicyOrigin::LibraryInference,
                    "library:shared-album-tag",
                );
            }
            put(
                policy,
                track,
                Field::TrackNumber,
                json!(position),
                PolicyOrigin::LocalOrdering,
                "library:stable-filename-order",
            );
            put(
                policy,
                track,
                Field::DiscNumber,
                json!(group_disc),
                PolicyOrigin::LocalOrdering,
                "library:disc-folder-order",
            );
        }
        policy.retain(|(_, field), _| !clear.iter().any(|id| field.is_id(id)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_years_can_veto_but_cannot_supply_a_year_for_an_unmatched_track() {
        let mut dates = AlbumAgreement::default();
        for title in ["Haunted", "Heaven"] {
            dates.observe(
                Field::Year,
                &json!("2013"),
                Some(title),
                None,
                Donor::Accepted,
            );
        }
        assert_eq!(dates.shared(Field::Year), None);
        for title in ["Blow", "Mine"] {
            dates.observe(
                Field::Year,
                &json!("2014"),
                Some(title),
                None,
                Donor::Stored,
            );
        }
        assert_eq!(
            dates.shared(Field::Year),
            None,
            "a conflicting accepted date still vetoes agreement"
        );
    }

    #[test]
    fn alternate_titles_sharing_a_recording_id_cannot_supply_two_genre_votes() {
        let mut labels = AlbumAgreement::default();
        for title in ["Listen", "Oye"] {
            labels.observe(
                Field::Genre,
                &json!("Pop"),
                Some(title),
                Some("same-recording"),
                Donor::Stored,
            );
        }
        assert_eq!(labels.shared(Field::Genre), None);
    }

    #[test]
    #[ignore = "provide a saved donor manifest via SOUNDROBE_DONOR_REPLAY"]
    fn replay_saved_album_field_donors() {
        #[derive(serde::Deserialize)]
        struct Input {
            title: Option<String>,
            recording_id: Option<String>,
            value: Value,
            stored: bool,
        }
        #[derive(serde::Deserialize)]
        struct Case {
            field: Field,
            donors: Vec<Input>,
        }
        let path = std::env::var_os("SOUNDROBE_DONOR_REPLAY").expect("saved donor manifest");
        let cases: Vec<Case> = serde_json::from_reader(std::fs::File::open(path).unwrap()).unwrap();
        let values: Vec<_> = cases
            .into_iter()
            .map(|case| {
                let mut agreement = AlbumAgreement::default();
                for row in case.donors {
                    agreement.observe(
                        case.field,
                        &row.value,
                        row.title.as_deref(),
                        row.recording_id.as_deref(),
                        if row.stored {
                            Donor::Stored
                        } else {
                            Donor::Accepted
                        },
                    );
                }
                agreement.shared(case.field).map(str::to_owned)
            })
            .collect();
        println!(
            "SOUNDROBE_DONOR_VALUES {}",
            serde_json::to_string(&values).unwrap()
        );
    }
}
