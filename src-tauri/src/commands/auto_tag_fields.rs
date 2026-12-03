//! Field-level review inside the native album task. Every observation binds
//! to one physical file, whether discovered automatically or supplied by a reviewer.
use super::{checkpoint_evidence, AutoTagRunResult, RecordingSource};
use crate::commands::{
    mutations::{write_track_queued_guarded, Patch, TrackPatch},
    tracks::{read_track_metadata_without_lyrics, TrackData},
};
use crate::{error::ApiError, state::write_queue::WriteQueue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub(super) enum Field {
    AlbumArtist,
    DiscNumber,
    TrackNumber,
    Year,
    Genre,
}

impl Field {
    pub(super) const ALL: [Self; 5] = [
        Self::AlbumArtist,
        Self::DiscNumber,
        Self::TrackNumber,
        Self::Year,
        Self::Genre,
    ];

    fn value(self, track: &TrackData) -> Value {
        match self {
            Self::AlbumArtist => json!(track.album_artist),
            Self::DiscNumber => json!(track.disc_number),
            Self::TrackNumber => json!(track.track_number),
            Self::Year => json!(track.year),
            Self::Genre => json!(track.genre),
        }
    }

    pub(super) fn is_id(self, id: &str) -> bool {
        id == match self {
            Self::AlbumArtist => "albumArtist",
            Self::DiscNumber => "discNumber",
            Self::TrackNumber => "trackNumber",
            Self::Year => "year",
            Self::Genre => "genre",
        }
    }

    fn valid(self, value: &Value) -> bool {
        match self {
            Self::DiscNumber | Self::TrackNumber => value
                .as_u64()
                .is_some_and(|n| n > 0 && n <= u32::MAX.into()),
            Self::Year => value.as_str().is_some_and(|text| {
                text.len() == 4 && text.bytes().all(|b| b.is_ascii_digit()) && text != "0000"
            }),
            Self::AlbumArtist | Self::Genre => value.as_str().is_some_and(|text| {
                !text.is_empty()
                    && text.trim() == text
                    && text.len() <= 1024
                    && !text.chars().any(char::is_control)
                    // Punctuation can decorate a label, but cannot classify music.
                    && (self != Self::Genre || (text.chars().any(char::is_alphanumeric)
                        && !text.strip_prefix('.').is_some_and(|suffix| suffix.chars().all(char::is_alphanumeric))))
            }),
        }
    }

    pub(super) fn present(self, track: &TrackData) -> bool {
        let has_text = |value: Option<&str>| value.is_some_and(|s| !s.trim().is_empty());
        match self {
            Self::AlbumArtist => {
                has_text(track.album_artist.as_deref()) || !track.album_artists.is_empty()
            }
            Self::Year => has_text(track.year.as_deref()),
            Self::Genre => has_text(track.genre.as_deref()),
            Self::DiscNumber => track.disc_number.is_some(),
            Self::TrackNumber => track.track_number.is_some(),
        }
    }

    pub(super) fn scope(self) -> Scope {
        if self == Self::Genre {
            Scope::Recording
        } else {
            Scope::ReleaseProgram
        }
    }

    fn set(self, patch: &mut TrackPatch, value: &Value) {
        match self {
            Self::AlbumArtist => {
                patch.album_artist = Patch::Value(value.as_str().unwrap().to_owned())
            }
            Self::DiscNumber => patch.disc_number = Patch::Value(value.as_u64().unwrap() as u32),
            Self::TrackNumber => patch.track_number = Patch::Value(value.as_u64().unwrap() as u32),
            Self::Year => patch.year = Patch::Value(value.as_str().unwrap().to_owned()),
            Self::Genre => patch.genre = Patch::Value(value.as_str().unwrap().to_owned()),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Scope {
    Recording,
    ReleaseProgram,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Observation {
    pub(super) file_name: String,
    pub(super) input_sha256: String,
    pub(super) field: Field,
    pub(super) value: Value,
    pub(super) authority: String,
    pub(super) source: String,
    pub(super) scope: Scope,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldReviewRequest {
    // Preview by default. Only a caller explicitly submitting reviewed
    // observations for application can request a write.
    #[serde(default)]
    pub(super) apply: bool,
    #[serde(default)]
    pub(super) observations: Vec<Observation>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldReviewResult {
    pub(super) file_name: String,
    pub(super) field: Field,
    pub(super) status: &'static str,
    pub(super) reason: &'static str,
    value: Option<Value>,
    sources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    research: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<PolicyOrigin>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum PolicyOrigin {
    ProviderMatch,
    AiSelectedEdition,
    LibraryInference,
    LocalOrdering,
    ModelEstimate,
}

pub(super) struct PolicyValue {
    pub(super) input_sha256: String,
    pub(super) value: Value,
    pub(super) origin: PolicyOrigin,
    pub(super) source: String,
}

pub(super) type PolicyValues = BTreeMap<(String, Field), PolicyValue>;

impl FieldReviewResult {
    pub(super) fn attach_research(&mut self, evidence: Value) {
        self.research = Some(evidence);
    }

    pub(super) fn explain_missing_evidence(&mut self, reason: &'static str, clear: &[String]) {
        if self.reason == "missing_evidence" {
            self.reason = if clear.iter().any(|field| self.field.is_id(field)) {
                "configured_to_clear"
            } else if self.field == Field::Year {
                "edition_year_requires_review"
            } else if self.field == Field::DiscNumber && reason == "no_compatible_provider_occurrence" {
                "edition_medium_requires_review"
            } else {
                reason
            };
        }
    }
}

fn decide<'a>(
    file_name: &str,
    field: Field,
    hash: &str,
    existing: bool,
    evidence: impl Iterator<Item = &'a Observation>,
) -> FieldReviewResult {
    let mut decision = FieldReviewResult {
        file_name: file_name.to_owned(),
        field,
        status: "held",
        reason: "missing_evidence",
        value: None,
        sources: Vec::new(),
        error: None,
        research: None,
        origin: None,
    };
    let supplied: Vec<_> = evidence.collect();
    if existing {
        decision.reason = "existing_value";
    } else if !supplied.is_empty() {
        let matching: Vec<_> = supplied
            .iter()
            .copied()
            .filter(|o| o.input_sha256 == hash)
            .collect();
        decision.sources = matching
            .iter()
            .map(|o| o.source.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if matching.is_empty() {
            decision.reason = "stale_source";
        } else if matching.iter().any(|o| {
            o.scope != field.scope()
                || !field.valid(&o.value)
                || o.authority.trim().is_empty()
                || o.source.trim().is_empty()
        }) {
            decision.reason = "invalid_evidence";
        } else if matching.iter().any(|o| o.value != matching[0].value) {
            decision.reason = "conflicting_evidence";
        } else if decision.sources.len() < 2
            || matching
                .iter()
                .map(|o| o.authority.trim().to_ascii_lowercase())
                .collect::<BTreeSet<_>>()
                .len()
                < 2
        {
            decision.reason = "insufficient_independent_evidence";
        } else {
            decision.status = "proposed";
            decision.reason = "corroborated_missing_field";
            decision.value = Some(matching[0].value.clone());
        }
    }
    decision
}

pub(super) async fn review_album(
    album: &Path,
    request: FieldReviewRequest,
    queue: &WriteQueue,
    cancelled: &AtomicBool,
) -> Result<AutoTagRunResult, ApiError> {
    review_album_with_policy(album, request, &PolicyValues::new(), queue, cancelled).await
}

pub(super) async fn review_album_with_policy(
    album: &Path,
    request: FieldReviewRequest,
    policy: &PolicyValues,
    queue: &WriteQueue,
    cancelled: &AtomicBool,
) -> Result<AutoTagRunResult, ApiError> {
    if request.apply {
        queue.admit_album(album)?;
    }
    let files = super::super::library::collect_audio_files(album);
    let mut names = BTreeMap::new();
    for file in files {
        let path = PathBuf::from(file);
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| {
                ApiError::Message("field review requires a UTF-8 track filename".into())
            })?;
        if names.insert(name.to_owned(), path).is_some() {
            return Err(ApiError::Message(
                "field review found ambiguous track filenames".into(),
            ));
        }
    }
    let mut by_file = BTreeMap::<(&str, Field), Vec<&Observation>>::new();
    for item in &request.observations {
        if !names.contains_key(&item.file_name)
            || item.source.len() > 2048
            || item.authority.len() > 128
        {
            return Err(ApiError::Message(
                "field review evidence is outside the selected album or exceeds its limits".into(),
            ));
        }
        by_file
            .entry((&item.file_name, item.field))
            .or_default()
            .push(item);
    }
    let mut decisions = Vec::new();
    let mut writes = Vec::new();
    for (name, path) in names {
        super::check_cancelled(cancelled)?;
        let source = Field::ALL
            .iter()
            .any(|field| by_file.contains_key(&(name.as_str(), *field)) || policy.contains_key(&(name.clone(), *field)))
            .then(|| RecordingSource::capture(&path))
            .transpose()?;
        let hash = source.as_ref().map_or("", RecordingSource::content_sha256);
        let track = read_track_metadata_without_lyrics(&path)?;
        let mut indices = Vec::new();
        for field in Field::ALL {
            let present = field.present(&track);
            let evidence = by_file
                .get(&(name.as_str(), field))
                .into_iter()
                .flatten()
                .copied();
            if present && evidence.clone().next().is_none() {
                continue;
            }
            let mut decision = decide(&name, field, hash, present, evidence.clone());
            let catalog_genre_choice = field == Field::Genre && decision.reason == "conflicting_evidence"
                && policy.get(&(name.clone(), field)).is_some_and(|value| {
                    value.origin == PolicyOrigin::ModelEstimate && evidence.clone()
                        .any(|row| row.input_sha256 == hash && row.value == value.value)
                });
            let authorized_choice = policy.get(&(name.clone(), field)).is_some_and(|value| {
                match value.origin {
                    PolicyOrigin::AiSelectedEdition => value.source.starts_with("https://musicbrainz.org/release/")
                        || value.source.starts_with("https://www.discogs.com/release/"),
                    PolicyOrigin::LocalOrdering => matches!((field,value.source.as_str()),
                        (Field::TrackNumber,"library:stable-filename-order")
                        | (Field::DiscNumber,"library:disc-group-size" | "model:local-disc-order")),
                    PolicyOrigin::ModelEstimate => matches!((field,value.source.as_str()),
                        (Field::Genre,"model:genre") | (Field::Year,"model:album-year"|"model:track-year")
                        | (Field::AlbumArtist,"model:album-credit")),
                    _ => false,
                }
            });
            let replace_proposal = policy.get(&(name.clone(), field))
                .is_some_and(|value| value.origin == PolicyOrigin::AiSelectedEdition)
                && decision.reason == "corroborated_missing_field";
            if matches!(decision.reason, "missing_evidence" | "insufficient_independent_evidence")
                || (authorized_choice && (decision.reason == "conflicting_evidence" || replace_proposal)) {
                if let Some(value) = policy.get(&(name.clone(), field)) {
                    if value.input_sha256 != hash {
                        decision.reason = "stale_source";
                    } else if !authorized_choice && evidence.filter(|row| row.input_sha256 == hash).any(|row| row.value != value.value) {
                        decision.reason = "conflicting_evidence";
                    } else if field.valid(&value.value) {
                        decision.status = "proposed";
                        decision.reason = if value.origin == PolicyOrigin::AiSelectedEdition { "album_first_selected_edition" }
                            else if catalog_genre_choice { "album_first_catalog_genre_choice" }
                            else { "album_first_fallback" };
                        decision.value = Some(value.value.clone());
                        decision.origin = Some(value.origin);
                        decision.sources.push(value.source.clone());
                    } else if field == Field::Genre {
                        decision.reason = "invalid_genre_value";
                        decision.sources.push(value.source.clone());
                    }
                }
            }
            if decision.status == "proposed" {
                indices.push(decisions.len());
            }
            decisions.push(decision);
        }
        if !indices.is_empty() {
            writes.push((
                path,
                source.expect("corroborated fields have a bound source"),
                indices,
            ));
        }
    }
    let mut written = 0;
    if request.apply && !writes.is_empty() {
        checkpoint_evidence(json!({"fieldReview": decisions})).map_err(ApiError::Message)?;
        for (path, source, indices) in writes {
            if cancelled.load(Ordering::Acquire) {
                for index in indices {
                    decisions[index].status = "held";
                    decisions[index].reason = "cancelled_before_write";
                }
                continue;
            }
            let mut patch = TrackPatch::default();
            let mut expected = Vec::new();
            for index in &indices {
                let row = &decisions[*index];
                let value = row.value.as_ref().unwrap();
                row.field.set(&mut patch, value);
                expected.push((row.field, value.clone()));
            }
            let result = write_track_queued_guarded(
                queue,
                path,
                patch,
                true,
                Some(source),
                move |input| {
                    let before = read_track_metadata_without_lyrics(input)?;
                    if expected.iter().any(|(field, _)| field.present(&before)) {
                        return Err(ApiError::Message(
                            "a field is already present in the bound source".into(),
                        ));
                    }
                    Ok(expected)
                },
                |target, _, expected| {
                    let after = read_track_metadata_without_lyrics(target)?;
                    if expected
                        .into_iter()
                        .all(|(field, value)| field.value(&after) == value)
                    {
                        Ok(())
                    } else {
                        Err(ApiError::Message(
                            "field review readback differs from the approved values".into(),
                        ))
                    }
                },
            )
            .await;
            if result.is_ok() {
                written += 1;
            }
            for index in indices {
                if let Err(error) = &result {
                    decisions[index].status = "write_failed";
                    decisions[index].reason = "write_or_readback_failed";
                    decisions[index].error = Some(error.to_string());
                } else {
                    decisions[index].status = "applied";
                }
            }
        }
    }
    Ok(AutoTagRunResult {
        written,
        reason_code: Some(
            if request.apply {
                "field_review_applied"
            } else {
                "field_review_preview"
            }
            .into(),
        ),
        field_review: decisions,
        ..AutoTagRunResult::default()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn quality_four_genre_requires_words_but_preserves_unicode_and_arrangement_roles() {
        for text in [".", "...", "—", " / & ", "🎵", ".dub", ".pop", ".mp3"] {
            assert!(!Field::Genre.valid(&json!(text)), "punctuation cannot classify music: {text}");
        }
        for text in ["R&B", "Dance-Pop", "电子", "ソウル", "Instrumental", "Dub", "Dub Techno", "2-step"] {
            assert!(Field::Genre.valid(&json!(text)), "meaningful genre labels remain valid: {text}");
        }
        assert!(Field::AlbumArtist.valid(&json!("!!!")), "genre validity must not rewrite unrelated credit conventions");
    }

    #[tokio::test]
    async fn quality_four_placeholder_model_genre_cannot_reach_the_guarded_writer() {
        use super::super::tests::{corpus_wav, temp_root};
        for proposed in [".",".dub"] {
        let root=temp_root();let path=root.join("track.wav");std::fs::copy(corpus_wav(),&path).unwrap();
        let before=std::fs::read(&path).unwrap();
        let hash=RecordingSource::capture(&path).unwrap().content_sha256().to_owned();
        let policy=PolicyValues::from([(("track.wav".into(),Field::Genre),PolicyValue {
            input_sha256:hash,value:json!(proposed),origin:PolicyOrigin::ModelEstimate,source:"model:genre".into(),
        })]);
        let result=review_album_with_policy(&root,FieldReviewRequest{apply:true,observations:vec![]},&policy,
            &WriteQueue::default(),&AtomicBool::new(false)).await.unwrap();
        assert_eq!(result.written,0,"a schema-valid placeholder must be held before native writes");
        let receipt=result.field_review.iter().find(|row|row.field==Field::Genre).unwrap();
        assert_eq!(receipt.status,"held");assert_eq!(receipt.reason,"invalid_genre_value");
        assert!(receipt.sources.iter().any(|source|source=="model:genre"));
        assert!(read_track_metadata_without_lyrics(&path).unwrap().genre.is_none());
        assert_eq!(std::fs::read(&path).unwrap(),before);
        }
    }

    #[tokio::test]
    async fn authorized_edition_choices_estimates_and_local_assignments_keep_distinct_origins() {
        use super::super::tests::{corpus_wav,temp_root};
        for (field,origin,value,source,other) in [
            (Field::TrackNumber,PolicyOrigin::AiSelectedEdition,json!(7),"https://musicbrainz.org/release/aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",json!(2)),
            (Field::DiscNumber,PolicyOrigin::LocalOrdering,json!(1),"library:disc-group-size",json!(2)),
            (Field::Genre,PolicyOrigin::ModelEstimate,json!("Rock"),"model:genre",json!("Pop")),
            (Field::Year,PolicyOrigin::ModelEstimate,json!("2007"),"model:album-year",json!("2006")),
        ] {
            let root=temp_root();let path=root.join("track.wav");std::fs::copy(corpus_wav(),&path).unwrap();
            let hash=RecordingSource::capture(&path).unwrap().content_sha256().to_owned();
            let observations=[value.clone(),other].into_iter().enumerate().map(|(i,value)|Observation {
                file_name:"track.wav".into(),input_sha256:hash.clone(),field,value,scope:field.scope(),
                authority:format!("catalog-{i}"),source:format!("https://example.org/{i}"),
            }).collect();
            let policy=PolicyValues::from([(("track.wav".into(),field),PolicyValue {
                input_sha256:hash,value:value.clone(),origin,source:source.into(),
            })]);
            let result=review_album_with_policy(&root,FieldReviewRequest{apply:true,observations},&policy,
                &WriteQueue::default(),&AtomicBool::new(false)).await.unwrap();
            assert_eq!(result.written,1,"{origin:?}: {:?}",result.field_review);
            let decision=result.field_review.iter().find(|r|r.field==field).unwrap();
            assert_eq!(decision.origin,Some(origin));assert_eq!(decision.value,Some(value));
            assert!(decision.sources.iter().any(|r|r==source));
        }
    }

    use super::*;

    #[tokio::test]
    async fn opt_in_model_can_choose_an_observed_genre_as_an_estimate_without_resolving_release_facts() {
        use super::super::tests::{corpus_wav, temp_root};
        let dir = temp_root();
        let file = dir.join("track.wav");
        std::fs::copy(corpus_wav(), &file).unwrap();
        let hash = RecordingSource::capture(&file).unwrap().content_sha256().to_owned();
        let observations = ["Pop", "R&B/Soul"].into_iter().enumerate().map(|(i, genre)| Observation {
            file_name: "track.wav".into(), input_sha256: hash.clone(), field: Field::Genre,
            value: json!(genre), authority: format!("catalog-{i}"), source: format!("https://example.org/{i}"),
            scope: Field::Genre.scope(),
        }).collect::<Vec<_>>();
        let queue = WriteQueue::default();
        let preview = review_album(&dir, FieldReviewRequest { apply:false, observations:observations.clone() },
            &queue, &AtomicBool::new(false)).await.unwrap();
        assert!(preview.field_review.iter().any(|row|row.field==Field::Genre && row.reason=="conflicting_evidence"));
        let policy = PolicyValues::from([(("track.wav".into(),Field::Genre),PolicyValue {
            input_sha256:hash, value:json!("R&B/Soul"), source:"model:genre".into(), origin:PolicyOrigin::ModelEstimate,
        })]);
        let result = review_album_with_policy(&dir, FieldReviewRequest { apply:true, observations },
            &policy, &queue, &AtomicBool::new(false)).await.unwrap();
        let decision = result.field_review.iter().find(|row|row.field==Field::Genre).unwrap();
        assert_eq!(result.written,1,"an authorized classification choice is not a claim of catalog consensus");
        assert_eq!(decision.status,"applied");
        assert_eq!(decision.reason,"album_first_catalog_genre_choice");
        assert_eq!(decision.origin,Some(PolicyOrigin::ModelEstimate));
        assert_eq!(decision.sources.len(),3,"keep both competing sources and the model origin");
        assert_eq!(read_track_metadata_without_lyrics(&file).unwrap().genre.as_deref(),Some("R&B/Soul"));
    }

    #[tokio::test]
    async fn catalog_genre_choice_keeps_unsupported_stale_and_release_position_policies_held() {
        use super::super::tests::{corpus_wav,temp_root};
        for (field,origin,values,proposed,stale) in [
            (Field::Genre,PolicyOrigin::ModelEstimate,[json!("Pop"),json!("Soul")],json!("Soul"),true),
            (Field::Genre,PolicyOrigin::LibraryInference,[json!("Pop"),json!("Soul")],json!("Soul"),false),
            (Field::Year,PolicyOrigin::ModelEstimate,[json!("2006"),json!("2007")],json!("2007"),false),
            (Field::TrackNumber,PolicyOrigin::ModelEstimate,[json!(8),json!(10)],json!(10),false),
            (Field::DiscNumber,PolicyOrigin::ModelEstimate,[json!(1),json!(2)],json!(1),false),
        ] {
            let dir=temp_root();let file=dir.join("track.wav");std::fs::copy(corpus_wav(),&file).unwrap();
            let hash=RecordingSource::capture(&file).unwrap().content_sha256().to_owned();
            let observations=values.into_iter().enumerate().map(|(i,value)|Observation {
                file_name:"track.wav".into(),input_sha256:hash.clone(),field,value,
                authority:format!("catalog-{i}"),source:format!("https://example.org/{i}"),scope:field.scope(),
            }).collect();
            let policy=PolicyValues::from([(("track.wav".into(),field),PolicyValue {
                input_sha256:if stale {"stale".into()}else{hash},value:proposed,origin,source:"model:genre".into(),
            })]);
            let before=std::fs::read(&file).unwrap();
            let report=review_album_with_policy(&dir,FieldReviewRequest {apply:true,observations},&policy,
                &WriteQueue::default(),&AtomicBool::new(false)).await.unwrap();
            assert_eq!(report.written,0,"{field:?} {origin:?} stale={stale}");
            assert_eq!(std::fs::read(&file).unwrap(),before);
        }
    }

    #[tokio::test]
    async fn catalog_genre_choice_preserves_existing_tags() {
        use super::super::tests::{corpus_wav,temp_root};
        let dir=temp_root();let file=dir.join("track.wav");std::fs::copy(corpus_wav(),&file).unwrap();
        let queue=WriteQueue::default();
        crate::commands::mutations::write_track_queued(&queue,file.clone(),
            serde_json::from_value(json!({"genre":"Jazz"})).unwrap()).await.unwrap();
        let hash=RecordingSource::capture(&file).unwrap().content_sha256().to_owned();
        let observations=["Pop","Soul"].into_iter().enumerate().map(|(i,value)|Observation {
            file_name:"track.wav".into(),input_sha256:hash.clone(),field:Field::Genre,value:json!(value),
            authority:format!("catalog-{i}"),source:format!("https://example.org/{i}"),scope:Scope::Recording,
        }).collect();
        let policy=PolicyValues::from([(("track.wav".into(),Field::Genre),PolicyValue {
            input_sha256:hash,value:json!("Soul"),origin:PolicyOrigin::ModelEstimate,source:"model:genre".into(),
        })]);
        let before=std::fs::read(&file).unwrap();
        let result=review_album_with_policy(&dir,FieldReviewRequest{apply:true,observations},&policy,
            &queue,&AtomicBool::new(false)).await.unwrap();
        assert_eq!(result.written,0);assert_eq!(std::fs::read(&file).unwrap(),before);
        assert_eq!(read_track_metadata_without_lyrics(&file).unwrap().genre.as_deref(),Some("Jazz"));
    }

    #[tokio::test]
    async fn policy_value_cannot_replace_a_conflicting_single_observation() {
        use super::super::tests::{corpus_wav, temp_root};
        let dir = temp_root();
        let file = dir.join("track.wav");
        std::fs::copy(corpus_wav(), &file).unwrap();
        let hash = RecordingSource::capture(&file).unwrap().content_sha256().to_owned();
        let observation = Observation { file_name: "track.wav".into(), input_sha256: hash.clone(),
            field: Field::DiscNumber, value: json!(2), authority: "MusicBrainz".into(),
            source: "verified occurrence".into(), scope: Field::DiscNumber.scope() };
        let policy = PolicyValues::from([(("track.wav".into(),Field::DiscNumber),PolicyValue {
            input_sha256: hash, value: json!(1), source: "library:single-disc".into(), origin: PolicyOrigin::LocalOrdering,
        })]);
        let before = std::fs::read(&file).unwrap();
        let result = review_album_with_policy(&dir, FieldReviewRequest { apply:true, observations:vec![observation] },
            &policy, &WriteQueue::default(), &AtomicBool::new(false)).await.unwrap();
        assert_eq!(result.written,0);
        assert!(result.field_review.iter().any(|r|r.field==Field::DiscNumber && r.reason=="conflicting_evidence"));
        assert_eq!(std::fs::read(&file).unwrap(),before);
    }

    fn observation(authority: &str, value: u32) -> Observation {
        Observation {
            file_name: "file.flac".into(),
            input_sha256: "hash".into(),
            field: Field::DiscNumber,
            value: json!(value),
            authority: authority.into(),
            source: format!("{authority} release"),
            scope: Scope::ReleaseProgram,
        }
    }

    #[test]
    fn positions_need_fresh_independent_program_evidence() {
        let a = observation("Apple", 1);
        let duplicate = observation(" apple ", 1);
        let b = observation("MusicBrainz", 1);
        let conflict = observation("Discogs", 2);
        let review = |evidence: &[&Observation], sha, present| {
            decide(
                "file.flac",
                Field::DiscNumber,
                sha,
                present,
                evidence.iter().copied(),
            )
        };
        assert_eq!(review(&[], "hash", false).reason, "missing_evidence");
        assert_eq!(
            review(&[&a, &duplicate], "hash", false).reason,
            "insufficient_independent_evidence"
        );
        assert_eq!(
            review(&[&a, &conflict], "hash", false).reason,
            "conflicting_evidence"
        );
        assert_eq!(review(&[&a, &b], "new hash", false).reason, "stale_source");
        assert_eq!(review(&[&a, &b], "hash", true).reason, "existing_value");
        assert_eq!(review(&[&a, &b], "hash", false).value, Some(json!(1)));
    }
}
