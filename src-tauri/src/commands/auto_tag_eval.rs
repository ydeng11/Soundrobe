//! Metadata-only auto-tag evaluation corpus and native replay controls.
//!
//! The corpus is intentionally separate from the production resolver.  It
//! records the observed library inputs and reviewed answers without embedding
//! audio or provider credentials.  Deterministic tests exercise profile
//! separation and the same credibility/ranking functions used by production;
//! the ignored native test is an opt-in synthetic-media gate.

use super::*;
use crate::commands::mutations::{write_track_queued, Patch, StringList, TrackPatch};
use crate::commands::tracks::TrackData;
#[cfg(unix)]
use crate::infra::mock_run_authority::storage::files as fs;
use crate::state::config::{load_from, ProcessEnv};
use crate::state::sqlite::CacheState;
use crate::state::write_queue::WriteQueue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::infra::hash::Sha256;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
#[cfg(not(unix))]
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const CORPUS_RELATIVE: &str = "../test/fixtures/tauri/auto-tag-eval/corpus.json";
const EXPECTATIONS_RELATIVE: &str = "../test/fixtures/tauri/auto-tag-eval/expectations.json";
const CANDIDATE_POOLS_RELATIVE: &str = "../test/fixtures/tauri/auto-tag-eval/candidate-pools.json";
const PROFILE_DISCOVERY: &str = "folder_filename";
const PROFILE_ASSISTED: &str = "assisted_without_ids";
const PROFILE_RECOVERY: &str = "tagged_recovery";
const PER_FOLDER_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const RUN_TIMEOUT: Duration = Duration::from_secs(8 * 60 * 60);

#[path = "auto_tag_evidence.rs"]
mod evidence;

tokio::task_local! { static DONOR_TRACE: RefCell<Vec<Value>>; }

pub(super) fn trace_provider_donors(
    field: &str,
    request: &LookupRequest,
    selected: &AlbumCandidate,
    candidates: &[AlbumCandidate],
) {
    let _ = DONOR_TRACE.try_with(|rows| {
        let mut probe = request.clone();
        if field == "genre" {
            probe.year_hint = None;
            probe.country_hint = None;
            probe.musicbrainz_album_id = None;
            probe.discogs_release_id = None;
            for track in &mut probe.tracks {
                track.musicbrainz_track_id = None;
            }
        }
        let candidates = candidates.iter().map(|candidate| {
            let result = strict_provider_evaluation(&probe, candidate);
            let (error, mapping, versions) = match result {
                Err(error) => (Some(error), Vec::new(), Vec::new()),
                Ok((_, aligned, remote)) => {
                    let versions = probe.tracks.iter().zip(&aligned.remote_indices)
                        .map(|(local, index)| {
                            let remote = index.and_then(|index| remote.get(index));
                            let title = local.title.as_deref().or(local.filename.as_deref()).unwrap_or_default();
                            json!({
                                "local":local, "remote":remote,
                                "trackCompatible":remote.is_some_and(|remote| super::super::track_matcher::track_versions_compatible(remote, "", local)),
                                "recordingCompatible":remote.is_some_and(|remote| super::super::auto_tag_acoustid::recording_versions_compatible(remote, title, None))
                            })
                        }).collect::<Vec<_>>();
                    (None, aligned.remote_indices, versions)
                }
            };
            let genre_eligible = error.is_none()
                && candidate.genre.as_deref().is_some_and(|genre| !genre.trim().is_empty())
                && versions.iter().all(|row| row["trackCompatible"] == true && row["recordingCompatible"] == true);
            json!({
                "candidate":candidate,
                "originalProviderTracks":candidate.provider_tracks_for_evaluation,
                "strictError":error, "remoteIndices":mapping, "versions":versions,
                "genreEligible":genre_eligible
            })
        }).collect::<Vec<_>>();
        rows.borrow_mut().push(json!({
            "field":field, "request":request, "probeRequest":probe,
            "audioGroups":request.audio_groups.as_ref().map(|groups| groups.groups()), "selected":selected,
            "selectedAlreadyHasGenre":selected.genre.as_deref().is_some_and(|genre| !genre.trim().is_empty()),
            "method":"read-only re-evaluation of native strict predicates; selected genre uses its prior selection, not the donor fallback guard",
            "candidates":candidates
        }));
    });
}

#[tokio::test]
async fn donor_trace_distinguishes_rejection_without_changing_genre_authority() {
    let request = LookupRequest {
        artist_hint: Some("Lead".into()),
        album_hint: Some("Album".into()),
        tracks: vec![TrackCandidate {
            title: Some("Song".into()),
            length: Some(191.0),
            ..Default::default()
        }],
        ..Default::default()
    };
    let selected = AlbumCandidate {
        artist: Some("Lead".into()),
        album: Some("Album".into()),
        tracks: request.tracks.clone(),
        source: LookupSource::Musicbrainz,
        musicbrainz_album_id: Some("selected".into()),
        ..Default::default()
    };
    let donor = AlbumCandidate {
        source: LookupSource::Discogs,
        musicbrainz_album_id: None,
        discogs_release_id: Some("compatible".into()),
        genre: Some("Pop".into()),
        ..selected.clone()
    };
    let wrong_album = AlbumCandidate {
        album: Some("Unrelated".into()),
        discogs_release_id: Some("wrong".into()),
        genre: Some("Rock".into()),
        ..donor.clone()
    };
    let rows = DONOR_TRACE
        .scope(RefCell::new(Vec::new()), async {
            let mut actual = selected.clone();
            complete_provider_genre(&request, &mut actual, &[wrong_album, donor]).unwrap();
            assert_eq!(actual.genre.as_deref(), Some("Pop"));
            assert_eq!(actual.musicbrainz_album_id, selected.musicbrainz_album_id);
            assert!(actual.discogs_release_id.is_none());
            DONOR_TRACE.with(|rows| rows.take())
        })
        .await;
    assert_eq!(
        rows.len(),
        1,
        "native donor decisions must be observable in the scoped evaluator"
    );
    assert_eq!(
        rows[0]["candidates"][0]["strictError"],
        "provider album title conflicts with local evidence"
    );
    assert_eq!(rows[0]["candidates"][1]["strictError"], Value::Null);
    assert_eq!(rows[0]["candidates"][1]["genreEligible"], true);
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EvalSafetyInput {
    #[serde(default)]
    genres: BTreeMap<String, String>,
    #[serde(default)]
    cancel_after_genre: bool,
}

impl EvalSafetyInput {
    fn validate_endpoint(&self, mock_url: Option<&str>) -> Result<(), String> {
        offline_eval_providers(mock_url.ok_or("safety inputs require offline providers")?)?;
        Ok(())
    }

    async fn apply(&self, album: &Path, queue: &WriteQueue) -> Result<(), ApiError> {
        let files = collect_audio_files(album);
        let by_name = files
            .iter()
            .map(|path| {
                (
                    Path::new(path)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .to_string(),
                    path,
                )
            })
            .collect::<BTreeMap<_, _>>();
        if self.genres.keys().any(|name| !by_name.contains_key(name)) {
            return Err(ApiError::Message(
                "safety input names an unknown physical file".into(),
            ));
        }
        for (name, genre) in &self.genres {
            write_track_queued(
                queue,
                PathBuf::from(by_name[name]),
                TrackPatch {
                    genre: Patch::Value(genre.clone()),
                    ..TrackPatch::default()
                },
            )
            .await?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvalCorpus {
    schema_version: u32,
    corpus_version: String,
    source_root: PathBuf,
    artists: Vec<String>,
    summary: EvalSummary,
    artist_review: HashMap<String, ArtistReview>,
    profiles: HashMap<String, ProfileSpec>,
    provider_snapshots: Vec<Value>,
    cases: Vec<EvalCase>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvalSummary {
    physical_folders: usize,
    tracks: usize,
    cases: usize,
    verified_matchable: usize,
    verified_abstain: usize,
    unverified: usize,
    excluded: usize,
    provisional_gold_artists: usize,
    diagnostic_unverified_artists: usize,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArtistReview {
    status: String,
    provenance: String,
    reviewer: Option<String>,
    reviewed_date: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileSpec {
    purpose: String,
    strips: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvalCase {
    case_id: String,
    artist: String,
    source_relative_folder: String,
    physical_folders: Vec<String>,
    release_group_id: String,
    edition_family: String,
    release_type: String,
    difficulty: String,
    tracks: Vec<Value>,
    input_profiles: HashMap<String, ProfileInput>,
    expectation: Expectation,
    provider_snapshots: Vec<Value>,
    provider_snapshot_status: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfileInput {
    tracks: Vec<Value>,
    provider_ids: String,
    tags: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderTrackPolicy {
    kind: String,
    #[serde(default)]
    media_position: Option<String>,
    #[serde(default)]
    provider_tracks: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Expectation {
    status: String,
    acceptable_edition_ids: Vec<String>,
    rejected_hard_negative_ids: Vec<String>,
    mapping: Vec<Value>,
    #[serde(default)]
    provider_track_count: Option<usize>,
    #[serde(default)]
    provider_track_policy: Option<ProviderTrackPolicy>,
    #[serde(default)]
    unmatched_provider_tracks: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpectationsFile {
    schema_version: u32,
    corpus_version: String,
    cases: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EvalOutcome {
    ConfirmedSuccess,
    WrongMatch,
    SafeAbstention,
    Unresolved,
    Incomplete,
    FailedVerification,
}

impl EvalOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::ConfirmedSuccess => "confirmed_success",
            Self::WrongMatch => "wrong_match",
            Self::SafeAbstention => "safe_abstention",
            Self::Unresolved => "unresolved",
            Self::Incomplete => "incomplete",
            Self::FailedVerification => "failed_verification",
        }
    }
}

fn corpus_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(CORPUS_RELATIVE)
}

fn load_corpus() -> EvalCorpus {
    let path = corpus_path();
    let text = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "read auto-tag evaluation corpus {}: {error}",
            path.display()
        )
    });
    serde_json::from_str(&text).expect("auto-tag evaluation corpus JSON")
}

fn configured_source_root(corpus_root: &Path, override_root: Option<&str>) -> PathBuf {
    if let Some(override_root) = override_root.map(str::trim).filter(|root| !root.is_empty()) {
        return PathBuf::from(override_root);
    }
    assert!(
        corpus_root.is_absolute(),
        "SOUNDROBE_AUTO_TAG_EVAL_SOURCE_ROOT is required for a relative corpus sourceRoot"
    );
    corpus_root.to_path_buf()
}

fn evaluation_source_root(corpus_root: &Path) -> PathBuf {
    configured_source_root(
        corpus_root,
        std::env::var("SOUNDROBE_AUTO_TAG_EVAL_SOURCE_ROOT")
            .ok()
            .as_deref(),
    )
}

fn load_expectations() -> ExpectationsFile {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(EXPECTATIONS_RELATIVE);
    serde_json::from_str(
        &fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!("read evaluation expectations {}: {error}", path.display())
        }),
    )
    .expect("evaluation expectations JSON")
}

fn overlay_reviewed_expectations(corpus: &mut EvalCorpus, path: &Path) {
    if fs::metadata(path).is_err() {
        return;
    }
    let file: ExpectationsFile =
        serde_json::from_str(&fs::read_to_string(path).unwrap_or_else(|error| {
            panic!("read evaluation expectations {}: {error}", path.display())
        }))
        .unwrap_or_else(|error| {
            panic!("parse evaluation expectations {}: {error}", path.display())
        });
    apply_reviewed_expectations(corpus, file);
}

fn apply_reviewed_expectations(corpus: &mut EvalCorpus, file: ExpectationsFile) {
    assert_eq!(file.schema_version, corpus.schema_version);
    assert_eq!(file.corpus_version, corpus.corpus_version);
    let reviewed = file
        .cases
        .into_iter()
        .filter_map(|value| {
            let case_id = value.get("caseId")?.as_str()?.to_string();
            Some((case_id, value))
        })
        .collect::<HashMap<_, _>>();
    for case in &mut corpus.cases {
        let Some(value) = reviewed.get(&case.case_id) else {
            continue;
        };
        let status = value.get("status").and_then(Value::as_str).unwrap_or("");
        if !matches!(status, "verified_match" | "verified_abstain") {
            continue;
        }
        case.expectation = serde_json::from_value(value.clone()).unwrap_or_else(|error| {
            panic!("parse reviewed expectation for {}: {error}", case.case_id)
        });
    }
}

fn fixture_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn discovery_profile(case: &EvalCase, profile: &str) -> Vec<Value> {
    case.input_profiles
        .get(profile)
        .unwrap_or_else(|| panic!("case {} missing profile {profile}", case.case_id))
        .tracks
        .clone()
}

fn provider_ids(track: &Value) -> &Value {
    track.get("providerIds").unwrap_or(&Value::Null)
}

fn has_tag_evidence(track: &Value) -> bool {
    ["title", "artist", "album", "albumArtist", "year"]
        .iter()
        .any(|field| track.get(*field).is_some_and(|value| !value.is_null()))
}

fn stable_partition(release_group_id: &str) -> &'static str {
    let digest = Sha256::digest(release_group_id.as_bytes());
    if digest[0] < 204 {
        "development"
    } else {
        "holdout"
    }
}

fn provider_candidate_id(candidate: &AlbumCandidate) -> String {
    candidate
        .discogs_release_id
        .as_deref()
        .or(candidate.musicbrainz_album_id.as_deref())
        .unwrap_or("")
        .to_string()
}

fn provider_position_value(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_string)
        .or_else(|| value.as_u64().map(|value| value.to_string()))
}

fn candidate_position_matches(track: &TrackCandidate, expected: &str) -> bool {
    let Some(track_number) = track.track_number else {
        return false;
    };
    if expected == track_number.to_string() {
        return track.disc_number.is_none() || track.disc_number == Some(1);
    }
    track
        .disc_number
        .is_some_and(|disc_number| expected == format!("{disc_number}-{track_number}"))
}

fn normalized_mapping_title(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn mapping_provider_title_matches(track: &TrackCandidate, row: &Value) -> bool {
    let Some(expected) = row.get("providerTitle").and_then(Value::as_str) else {
        return false;
    };
    track.title.as_deref().is_some_and(|actual| {
        normalized_mapping_title(actual) == normalized_mapping_title(expected)
    })
}

fn provider_position_components(value: &str) -> Option<(u64, u64)> {
    let mut components = value.split('-');
    let first = components.next()?.parse().ok()?;
    let second = components.next();
    if components.next().is_some() {
        return None;
    }
    let (medium, track) = match second {
        Some(track) => (first, track.parse().ok()?),
        None => (1, first),
    };
    (medium > 0 && track > 0).then_some((medium, track))
}

fn is_provider_position_sequence(positions: &[String]) -> bool {
    if positions.is_empty() {
        return false;
    }
    let components = positions
        .iter()
        .filter_map(|value| provider_position_components(value))
        .collect::<Vec<_>>();
    components.len() == positions.len()
        && components.first() == Some(&(1, 1))
        && components.windows(2).all(|window| {
            (window[1].0 == window[0].0 && window[1].1 == window[0].1 + 1)
                || (window[1].0 == window[0].0 + 1 && window[1].1 == 1)
                || (window[1].0 == 1 && window[1].1 == 1 && window[0].0 == 1 && window[0].1 > 1)
        })
}

fn reviewed_mapping_matches(candidate: &AlbumCandidate, mapping: &[Value]) -> bool {
    if mapping.len() != candidate.tracks.len() {
        return false;
    }
    let Some(provider_positions) = mapping
        .iter()
        .map(|row| row.get("providerTrack").and_then(provider_position_value))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if provider_positions
        .iter()
        .any(|position| provider_position_components(position).is_none())
    {
        return false;
    }
    let has_duplicate_provider_position =
        provider_positions.len() != provider_positions.iter().collect::<BTreeSet<_>>().len();
    let provider_positions_are_ordered = is_provider_position_sequence(&provider_positions);
    let mut local_tracks = BTreeSet::new();
    let mut previous_local_track = 0;
    mapping.iter().all(|row| {
        let Some(local_track) = row
            .get("localTrack")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
        else {
            return false;
        };
        let Some(provider_track) = row.get("providerTrack").and_then(provider_position_value)
        else {
            return false;
        };
        if local_track <= previous_local_track {
            return false;
        }
        previous_local_track = local_track;
        local_track > 0
            && local_tracks.insert(local_track)
            && candidate.tracks.get(local_track - 1).is_some_and(|track| {
                (!has_duplicate_provider_position
                    && candidate_position_matches(track, &provider_track))
                    || (provider_positions_are_ordered
                        && track.disc_number.is_none()
                        && mapping_provider_title_matches(track, row))
            })
    }) && local_tracks.len() == candidate.tracks.len()
}

fn reviewed_provider_policy_matches(candidate: &AlbumCandidate, expectation: &Expectation) -> bool {
    let unmatched = expectation
        .unmatched_provider_tracks
        .as_deref()
        .unwrap_or_default();
    let Some(provider_track_count) = expectation.provider_track_count else {
        return expectation.provider_track_policy.is_none() && unmatched.is_empty();
    };
    if unmatched
        .iter()
        .any(|position| provider_position_components(position).is_none())
        || unmatched.iter().collect::<BTreeSet<_>>().len() != unmatched.len()
    {
        return false;
    }
    let Some(mapping_positions) = expectation
        .mapping
        .iter()
        .map(|row| row.get("providerTrack").and_then(provider_position_value))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if mapping_positions
        .iter()
        .any(|position| provider_position_components(position).is_none())
    {
        return false;
    }
    let Some(mut expected_positions) = mapping_positions
        .iter()
        .chain(unmatched.iter())
        .map(|position| provider_position_components(position))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let provider_tracks = candidate
        .provider_tracks_for_evaluation
        .as_deref()
        .unwrap_or(&candidate.tracks);
    let Some(mut actual_positions) = provider_tracks
        .iter()
        .map(|track| {
            let track_number = u64::from(track.track_number?);
            let medium = u64::from(track.disc_number.unwrap_or(1));
            (medium > 0 && track_number > 0).then_some((medium, track_number))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if provider_track_count != actual_positions.len()
        || expected_positions.len() != actual_positions.len()
    {
        return false;
    }
    expected_positions.sort_unstable();
    actual_positions.sort_unstable();
    if expected_positions != actual_positions {
        return false;
    }
    let Some(policy) = expectation.provider_track_policy.as_ref() else {
        return unmatched.is_empty();
    };
    match policy.kind.as_str() {
        "selected_media" => {
            let Some(media_position) = policy
                .media_position
                .as_deref()
                .and_then(|value| value.parse::<u64>().ok())
            else {
                return false;
            };
            !unmatched.is_empty()
                && policy.provider_tracks.is_empty()
                && mapping_positions.iter().all(|position| {
                    position.contains('-')
                        && provider_position_components(position)
                            .is_some_and(|(medium, _)| medium == media_position)
                })
                && unmatched.iter().all(|position| {
                    provider_position_components(position)
                        .is_some_and(|(medium, _)| medium != media_position)
                })
        }
        "allowed_extras" => {
            let expected = policy
                .provider_tracks
                .iter()
                .filter(|position| provider_position_components(position).is_some())
                .collect::<BTreeSet<_>>();
            let actual = unmatched.iter().collect::<BTreeSet<_>>();
            !unmatched.is_empty()
                && policy.media_position.is_none()
                && expected.len() == policy.provider_tracks.len()
                && expected == actual
        }
        _ => false,
    }
}

fn provider_ids_cleared(request: &LookupRequest) -> bool {
    request.musicbrainz_album_id.is_none()
        && request.musicbrainz_artist_id.is_none()
        && request.discogs_release_id.is_none()
        && request.discogs_artist_id.is_none()
        && request
            .tracks
            .iter()
            .all(|track| track.musicbrainz_track_id.is_none())
}

fn candidate_track_count_matches(candidate: &AlbumCandidate, detail_count: usize) -> bool {
    candidate.tracks.len() == detail_count
}

fn select_deterministically(
    request: &LookupRequest,
    mut candidates: Vec<AlbumCandidate>,
) -> Option<AlbumCandidate> {
    // Production selection is deterministic, but sorting here makes the
    // evaluation's frozen candidate pool independent of fixture order too.
    candidates.sort_by_key(provider_candidate_id);
    select_credible_provider_candidate(request, candidates)
}

fn candidate_is_expected(case: &EvalCase, candidate: &AlbumCandidate) -> EvalOutcome {
    let id = provider_candidate_id(candidate);
    if case.expectation.status == "verified_abstain" {
        // A verified abstention is correct only when no candidate is applied.
        // If the resolver writes one, it accepted an unblessed release.
        EvalOutcome::WrongMatch
    } else if case.expectation.status == "verified_match"
        && case
            .expectation
            .acceptable_edition_ids
            .iter()
            .any(|value| value == &id)
        && reviewed_mapping_matches(candidate, &case.expectation.mapping)
        && reviewed_provider_policy_matches(candidate, &case.expectation)
    {
        EvalOutcome::ConfirmedSuccess
    } else if case
        .expectation
        .rejected_hard_negative_ids
        .iter()
        .any(|value| value == &id)
    {
        EvalOutcome::WrongMatch
    } else {
        EvalOutcome::Unresolved
    }
}

fn native_classification(
    case: &EvalCase,
    result: Option<&AutoTagRunResult>,
    resolver_error: bool,
    timed_out: bool,
    payload_unchanged: bool,
) -> EvalOutcome {
    if resolver_error || !payload_unchanged {
        return EvalOutcome::FailedVerification;
    }
    if timed_out {
        return EvalOutcome::Incomplete;
    }
    let Some(result) = result else {
        return EvalOutcome::Incomplete;
    };
    if result.authority == Some(LookupSource::Llm) {
        return EvalOutcome::FailedVerification;
    }
    if result
        .provider_attempts
        .iter()
        .any(|attempt| attempt.status == ProviderAttemptStatus::Unavailable)
    {
        return EvalOutcome::Incomplete;
    }
    match result.outcome {
        AutoTagOutcome::Applied => result
            .candidate
            .as_ref()
            .map(|candidate| candidate_is_expected(case, candidate))
            .unwrap_or(EvalOutcome::FailedVerification),
        AutoTagOutcome::NeedsReview => {
            if case.expectation.status == "verified_abstain" {
                EvalOutcome::SafeAbstention
            } else {
                EvalOutcome::Unresolved
            }
        }
    }
}

pub(crate) fn cache_counts(path: &Path) -> BTreeMap<String, u64> {
    #[cfg(unix)]
    let connection = crate::infra::mock_run_authority::storage::open_sqlite(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open evaluation cache");
    #[cfg(not(unix))]
    let connection = rusqlite::Connection::open(path).expect("open evaluation cache");
    [
        "lookup_cache",
        "artist_release_cache",
        "release_detail_cache",
    ]
    .into_iter()
    .map(|table| {
        let count: i64 = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap_or(0);
        (table.to_string(), count.max(0) as u64)
    })
    .collect()
}

fn digest_reader<R: Read>(mut reader: R) -> String {
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 128 * 1024];
    loop {
        let read = reader.read(&mut buffer).expect("read media for SHA-256");
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    format!("{:x}", digest.finalize())
}

fn external_sha256(path: &Path) -> Option<String> {
    for (program, args) in [("shasum", vec!["-a", "256"]), ("sha256sum", Vec::new())] {
        let Ok(output) = Command::new(program).args(args).arg(path).output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let digest = String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .next()
            .map(str::to_string);
        if digest.as_ref().is_some_and(|value| value.len() == 64) {
            return digest;
        }
    }
    None
}

fn hash_file(path: &Path) -> String {
    if fs::metadata(path).is_ok_and(|metadata| metadata.len() >= 1024 * 1024) {
        if let Some(digest) = external_sha256(path) {
            return digest;
        }
    }
    let file =
        fs::File::open(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    digest_reader(file)
}

fn payload_hash(path: &Path) -> String {
    let mut file =
        fs::File::open(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let mut magic = [0_u8; 4];
    if file.read_exact(&mut magic).is_err() || &magic != b"fLaC" {
        file.seek(SeekFrom::Start(0))
            .expect("rewind media for SHA-256");
        return digest_reader(file);
    }
    loop {
        let mut header = [0_u8; 4];
        if file.read_exact(&mut header).is_err() {
            file.seek(SeekFrom::Start(0))
                .expect("rewind malformed media");
            return digest_reader(file);
        }
        let last = header[0] & 0x80 != 0;
        let size = ((header[1] as u64) << 16) | ((header[2] as u64) << 8) | header[3] as u64;
        if file.seek(SeekFrom::Current(size as i64)).is_err() {
            file.seek(SeekFrom::Start(0))
                .expect("rewind malformed media");
            return digest_reader(file);
        }
        if last {
            return digest_reader(file);
        }
    }
}

fn relative_audio_key(album: &Path, path: &Path) -> String {
    path.strip_prefix(album)
        .unwrap_or(path)
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn hash_map(album: &Path) -> BTreeMap<String, Value> {
    collect_audio_files(album)
        .into_iter()
        .map(|path| {
            let path_ref = Path::new(&path);
            let full_sha256 = hash_file(path_ref);
            let payload_sha256 = payload_hash(path_ref);
            let bytes = fs::metadata(path_ref)
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            (
                relative_audio_key(album, path_ref),
                json!({
                    "fullSha256": full_sha256,
                    "payloadSha256": payload_sha256,
                    "bytes": bytes,
                }),
            )
        })
        .collect()
}

fn full_hash_map(album: &Path) -> BTreeMap<String, Value> {
    collect_audio_files(album)
        .into_iter()
        .map(|path| {
            let path_ref = Path::new(&path);
            let full_sha256 = hash_file(path_ref);
            let bytes = fs::metadata(path_ref)
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            (
                relative_audio_key(album, path_ref),
                json!({"fullSha256": full_sha256, "bytes": bytes}),
            )
        })
        .collect()
}

fn safe_relative_folder(relative: &str) -> PathBuf {
    let path = PathBuf::from(relative);
    assert!(
        !path.is_absolute(),
        "evaluation folder path must be relative"
    );
    assert!(
        path.components()
            .all(|component| matches!(component, std::path::Component::Normal(_))),
        "evaluation folder path contains traversal: {relative}"
    );
    path
}

fn readback_matches(
    album: &Path,
    result: Option<&AutoTagRunResult>,
    baseline: &[TrackData],
) -> bool {
    let Some(result) = result else {
        return false;
    };
    let Some(candidate) = result.candidate.as_ref() else {
        return false;
    };
    let Ok(detail) = crate::commands::tracks::read_album(album) else {
        return false;
    };
    let cleared = |id: &str| {
        let label = crate::infra::tag_catalog::suggestions(id)
            .into_iter()
            .find(|suggestion| suggestion.id == id)
            .map(|suggestion| suggestion.label);
        result
            .cleared_tags
            .iter()
            .any(|field| field == id || Some(field) == label.as_ref())
    };
    if candidate.verification.as_deref() == Some("recording_only") {
        if !candidate_track_count_matches(candidate, detail.tracks.len())
            || baseline.len() != detail.tracks.len()
            || result.written
                != candidate
                    .tracks
                    .iter()
                    .filter(|track| has_recording_patch(track))
                    .count()
        {
            return false;
        }
        return detail
            .tracks
            .iter()
            .zip(baseline)
            .zip(&candidate.tracks)
            .all(|((actual, before), track)| {
                let mut expected = before.clone();
                if has_recording_patch(track) {
                    if let Some(title) = &track.title {
                        expected.title = Some(title.clone());
                    }
                    if let Some(artist) = &track.artist {
                        expected.artist = Some(artist.clone());
                        expected.artists = vec![artist.clone()];
                    }
                    if !track.artists.is_empty() {
                        expected.artists = track.artists.clone();
                    }
                    if let Some(id) = &track.musicbrainz_track_id {
                        expected.musicbrainz_track_id = Some(id.clone());
                    }
                    for (id, value) in [
                        ("comment", &mut expected.comment),
                        ("description", &mut expected.description),
                        ("composer", &mut expected.composer),
                        ("genre", &mut expected.genre),
                    ] {
                        if cleared(id) {
                            *value = None;
                        }
                    }
                    if cleared("lyrics") {
                        expected.lyrics = None;
                    }
                    if cleared("remixers") {
                        expected.remixers.clear();
                    }
                }
                // Tag size can change container-derived bitrate; audio is hashed separately.
                expected.size_bytes = actual.size_bytes;
                expected.bitrate = actual.bitrate;
                *actual == expected
            });
    }
    if result.written != detail.tracks.len()
        || !candidate_track_count_matches(candidate, detail.tracks.len())
    {
        return false;
    }
    let fallback_artist = album
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let expected_album_artist = if candidate.album_artists.is_empty() {
        Some(fallback_artist.to_string())
    } else {
        Some(candidate.album_artists.join(" & "))
    };
    let content_only = candidate.verification.as_deref() == Some("album_content");
    if content_only && baseline.len() != detail.tracks.len() {
        return false;
    }
    let preserves = |id: &str, after: &Option<String>, before: &Option<String>| {
        after.as_ref() == before.as_ref().filter(|_| !cleared(id))
    };
    detail
        .tracks
        .iter()
        .zip(&candidate.tracks)
        .enumerate()
        .all(|(index, (written, expected))| {
            expected
                .title
                .as_deref()
                .is_none_or(|value| written.title.as_deref() == Some(value))
                && expected
                    .artist
                    .as_deref()
                    .is_none_or(|value| written.artist.as_deref() == Some(value))
                && (expected.artists.is_empty() || written.artists == expected.artists)
                && candidate
                    .album
                    .as_deref()
                    .is_none_or(|value| written.album.as_deref() == Some(value))
                && expected_album_artist
                    .as_deref()
                    .is_none_or(|value| written.album_artist.as_deref() == Some(value))
                && (candidate.album_artists.is_empty()
                    || written.album_artists == candidate.album_artists)
                && expected
                    .track_number
                    .is_none_or(|value| written.track_number == Some(value))
                && expected
                    .disc_number
                    .is_none_or(|value| written.disc_number == Some(value))
                && if content_only {
                    let before = &baseline[index];
                    preserves("year", &written.year, &before.year)
                        && preserves("musicbrainzAlbumId", &written.musicbrainz_album_id, &before.musicbrainz_album_id)
                        && preserves("musicbrainzArtistId", &written.musicbrainz_artist_id, &before.musicbrainz_artist_id)
                        && preserves("musicbrainzTrackId", &written.musicbrainz_track_id, &before.musicbrainz_track_id)
                        && preserves("discogsReleaseId", &written.discogs_release_id, &before.discogs_release_id)
                        && preserves("discogsArtistId", &written.discogs_artist_id, &before.discogs_artist_id)
                        && written.track_total == expected.track_total
                        && written.disc_number == expected.disc_number
                        && written.disc_total == expected.disc_total
                        && written.genre.as_ref()
                            == expected.genre.as_ref()
                                .filter(|genre| !genre.trim().is_empty())
                                .or(candidate.genre.as_ref())
                } else {
                    candidate
                    .year
                    .as_deref()
                    .is_none_or(|value| written.year.as_deref() == Some(value))
                && expected
                    .musicbrainz_track_id
                    .as_deref()
                    .is_none_or(|value| written.musicbrainz_track_id.as_deref() == Some(value))
                && candidate
                    .musicbrainz_album_id
                    .as_deref()
                    .is_none_or(|value| written.musicbrainz_album_id.as_deref() == Some(value))
                && candidate
                    .musicbrainz_artist_id
                    .as_deref()
                    .is_none_or(|value| written.musicbrainz_artist_id.as_deref() == Some(value))
                && candidate
                    .discogs_artist_id
                    .as_deref()
                    .is_none_or(|value| written.discogs_artist_id.as_deref() == Some(value))
                && candidate
                    .discogs_release_id
                    .as_deref()
                    .is_none_or(|value| written.discogs_release_id.as_deref() == Some(value))
                }
        })
}

fn selected_track_evidence(result: Option<&AutoTagRunResult>) -> Option<Value> {
    result?.diagnostics.iter().find_map(|diagnostic| {
        (diagnostic.get("stage").and_then(Value::as_str) == Some("selected_track_evidence"))
            .then(|| diagnostic.clone())
    })
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
struct SyntheticMaterialization {
    track_count: usize,
    bytes: u64,
    peak_bytes: u64,
}

fn synthetic_flac_path(destination: &Path, source_path: &Path, ordinal: usize) -> PathBuf {
    let stem = source_path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("track");
    let mut name = stem.to_string();
    if ordinal > 0 {
        // Zero-width suffixes keep filename normalization identical while
        // allowing duplicate stems such as Lose Yourself.flac/.wav to coexist.
        name.push_str(&"\u{200b}".repeat(ordinal));
    }
    destination
        .join(source_path.parent().unwrap_or_else(|| Path::new("")))
        .join(format!("{name}.flac"))
}

fn patch_from_track_data(track: &TrackData) -> TrackPatch {
    let mut patch = TrackPatch::default();
    if let Some(value) = track.title.clone() {
        patch.title = Patch::Value(value);
    }
    if let Some(value) = track.artist.clone() {
        patch.artist = Patch::Value(value);
    }
    if !track.artists.is_empty() {
        patch.artists = Patch::Value(StringList::Many(track.artists.clone()));
    }
    if let Some(value) = track.album.clone() {
        patch.album = Patch::Value(value);
    }
    if let Some(value) = track.album_artist.clone() {
        patch.album_artist = Patch::Value(value);
    }
    if !track.album_artists.is_empty() {
        patch.album_artists = Patch::Value(StringList::Many(track.album_artists.clone()));
    }
    if let Some(value) = track.year.clone() {
        patch.year = Patch::Value(value);
    }
    if let Some(value) = track.track_number {
        patch.track_number = Patch::Value(value);
    }
    if let Some(value) = track.track_total {
        patch.track_total = Patch::Value(value);
    }
    if let Some(value) = track.disc_number {
        patch.disc_number = Patch::Value(value);
    }
    if let Some(value) = track.disc_total {
        patch.disc_total = Patch::Value(value);
    }
    if let Some(value) = track.genre.clone() {
        patch.genre = Patch::Value(value);
    }
    if let Some(value) = track.composer.clone() {
        patch.composer = Patch::Value(value);
    }
    if let Some(value) = track.comment.clone() {
        patch.comment = Patch::Value(value);
    }
    if let Some(value) = track.description.clone() {
        patch.description = Patch::Value(value);
    }
    if let Some(value) = track.compilation {
        patch.compilation = Patch::Value(value);
    }
    if let Some(value) = track.musicbrainz_track_id.clone() {
        patch.musicbrainz_track_id = Patch::Value(value);
    }
    if let Some(value) = track.musicbrainz_album_id.clone() {
        patch.musicbrainz_album_id = Patch::Value(value);
    }
    if let Some(value) = track.musicbrainz_artist_id.clone() {
        patch.musicbrainz_artist_id = Patch::Value(value);
    }
    if let Some(value) = track.discogs_artist_id.clone() {
        patch.discogs_artist_id = Patch::Value(value);
    }
    if let Some(value) = track.discogs_release_id.clone() {
        patch.discogs_release_id = Patch::Value(value);
    }
    patch
}

pub(crate) fn generate_synthetic_flac(path: &Path, duration: f64) -> Result<f64, ApiError> {
    let requested = if duration.is_finite() && duration > 0.0 {
        duration
    } else {
        0.0
    };
    let argument = format!("{requested:.6}");
    let mut command = Command::new("ffmpeg");
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "anullsrc=r=44100:cl=stereo",
        "-t",
        &argument,
    ]);
    #[cfg(unix)]
    let scoped = crate::infra::mock_run_authority::storage::is_scoped();
    #[cfg(not(unix))]
    let scoped = false;
    let status = if scoped {
        use std::process::Stdio;
        // FFmpeg gets no writable path/descriptor. Its FLAC stream and bounded
        // PCM digest/progress are captured before the native metered write.
        let mut child = command
            .args([
                "-progress",
                "pipe:2",
                "-f",
                "flac",
                "pipe:1",
                "-map",
                "0:a",
                "-t",
                &argument,
                "-c:a",
                "pcm_s16le",
                "-f",
                "md5",
                "pipe:2",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stderr = child.stderr.take().unwrap();
        let evidence = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            stderr.take(65537).read_to_end(&mut bytes).map(|_| bytes)
        });
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 2 * 1024 * 1024 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ApiError::Message("synthetic FLAC byte ceiling".into()));
        }
        let status = child.wait()?;
        let evidence = evidence
            .join()
            .map_err(|_| ApiError::Message("synthetic evidence unavailable".into()))??;
        if !status.success() || evidence.len() > 65536 || bytes.get(..8) != Some(b"fLaC\0\0\0\x22")
        {
            return Err(ApiError::Message(
                "synthetic FLAC stream unavailable".into(),
            ));
        }
        let evidence = std::str::from_utf8(&evidence)
            .map_err(|_| ApiError::Message("synthetic evidence encoding".into()))?;
        let duration_us = evidence
            .lines()
            .filter_map(|line| line.strip_prefix("out_time_us="))
            .next_back()
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| ApiError::Message("synthetic sample count missing".into()))?;
        let samples = (duration_us * 44100 + 500000) / 1000000;
        let md5 = evidence
            .lines()
            .filter_map(|line| line.strip_prefix("MD5="))
            .collect::<Vec<_>>();
        if samples >= 1 << 36
            || md5.len() != 1
            || md5[0].len() != 32
            || !md5[0].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(ApiError::Message("synthetic digest unavailable".into()));
        }
        let header = u64::from_be_bytes(bytes[18..26].try_into().unwrap());
        if header >> 44 != 44100 || (header >> 36) & 255 != 47 {
            return Err(ApiError::Message("synthetic PCM format changed".into()));
        }
        bytes[18..26].copy_from_slice(&((header & !((1 << 36) - 1)) | samples).to_be_bytes());
        for i in 0..16 {
            bytes[26 + i] = u8::from_str_radix(&md5[0][i * 2..i * 2 + 2], 16).unwrap();
        }
        fs::write(path, &bytes)?;
        status
    } else {
        command.arg(path).status().map_err(|error| {
            ApiError::Message(format!("ffmpeg unavailable for synthetic FLAC: {error}"))
        })?
    };
    if !status.success() {
        return Err(ApiError::Message(format!(
            "ffmpeg failed to generate synthetic FLAC {}",
            path.display()
        )));
    }
    let actual = crate::commands::tracks::read_track_metadata(path)?.duration;
    let tolerance = if requested > 0.0 {
        0.1_f64.max(requested * 0.001)
    } else {
        0.1
    };
    if (actual - requested).abs() > tolerance {
        return Err(ApiError::Message(format!(
            "synthetic FLAC duration drift: requested {requested:.6}, reader returned {actual:.6}"
        )));
    }
    Ok(actual)
}

async fn materialize_synthetic_case(
    source: &Path,
    destination: &Path,
    queue: &WriteQueue,
) -> Result<SyntheticMaterialization, ApiError> {
    let detail = crate::commands::tracks::read_album(source)?;
    fs::create_dir_all(destination)?;
    let mut materialized = SyntheticMaterialization::default();
    let mut stems = HashMap::<String, usize>::new();
    for track in detail.tracks {
        let source_path = PathBuf::from(&track.path);
        let relative = source_path.strip_prefix(source).map_err(|_| {
            ApiError::Message(format!(
                "track escaped synthetic source: {}",
                source_path.display()
            ))
        })?;
        let stem_key = relative
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("track")
            .to_string();
        let ordinal = stems.entry(stem_key).or_insert(0);
        let output = synthetic_flac_path(destination, relative, *ordinal);
        *ordinal += 1;
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        generate_synthetic_flac(&output, track.duration)?;
        write_track_queued(queue, output.clone(), patch_from_track_data(&track)).await?;
        let bytes = fs::metadata(&output)?.len();
        materialized.track_count += 1;
        materialized.bytes += bytes;
        materialized.peak_bytes = materialized.peak_bytes.max(materialized.bytes);
    }
    Ok(materialized)
}

async fn materialize_frozen_corpus(
    mut corpus: Value,
    destination: &Path,
) -> Result<Value, ApiError> {
    serde_json::from_value::<EvalCorpus>(corpus.clone())
        .map_err(|error| ApiError::Message(format!("invalid frozen corpus: {error}")))?;
    // A new directory is mandatory: this fixture utility must never target a real library.
    fs::create_dir(destination)?;
    let queue = WriteQueue::default();
    let mut folders = Vec::new();
    for case in corpus["cases"].as_array_mut().unwrap() {
        let original_folder = case["sourceRelativeFolder"].as_str().unwrap().to_string();
        let mut relative_folder = safe_relative_folder(&original_folder);
        let artist = case["artist"].as_str().unwrap();
        if !relative_folder
            .components()
            .any(|part| part.as_os_str() == artist)
        {
            relative_folder = safe_relative_folder(artist).join(relative_folder);
        }
        let folder = destination.join("media").join(&relative_folder);
        fs::create_dir_all(&folder)?;
        let mut stems = HashMap::<PathBuf, usize>::new();
        for track in case["tracks"].as_array_mut().unwrap() {
            let original_path = track["relativePath"].as_str().unwrap().to_string();
            let relative = safe_relative_folder(&original_path);
            let ordinal = stems.entry(relative.with_extension("")).or_insert(0);
            let path = synthetic_flac_path(&folder, &relative, *ordinal);
            *ordinal += 1;
            fs::create_dir_all(path.parent().unwrap())?;
            let duration = track["duration"]
                .as_f64()
                .ok_or_else(|| ApiError::Message(format!("missing duration: {original_path}")))?;
            // Unknown source duration cannot produce a valid zero-frame FLAC.
            // Keep the observation separate from the explicitly marked placeholder.
            let placeholder = duration <= 0.0;
            let actual = generate_synthetic_flac(&path, if placeholder { 1.0 } else { duration })?;
            track["originalDuration"] = json!(duration);
            track["durationIsPlaceholder"] = json!(placeholder);
            track["duration"] = json!(actual);
            let mut fields = track.as_object().unwrap().clone();
            if let Some(ids) = track["providerIds"].as_object() {
                fields.extend(ids.clone());
            }
            let patch: TrackPatch = serde_json::from_value(Value::Object(fields))
                .map_err(|error| ApiError::Message(format!("invalid frozen track: {error}")))?;
            write_track_queued(&queue, path.clone(), patch).await?;
            track["originalRelativePath"] = json!(original_path);
            track["originalSourceSha256"] = track["sourceSha256"].clone();
            track["originalFormat"] = track["format"].clone();
            track["relativePath"] = json!(relative_audio_key(&folder, &path));
            track["filename"] = json!(path.file_name().unwrap().to_string_lossy());
            track["format"] = json!("flac");
            track["bytes"] = json!(fs::metadata(&path)?.len());
            track["sourceSha256"] = json!(hash_file(&path));
        }
        let tracks = case["tracks"].as_array().unwrap().clone();
        let discovery = tracks
            .iter()
            .map(|track| {
                let mut value = serde_json::Map::new();
                for key in [
                    "relativePath",
                    "filename",
                    "duration",
                    "format",
                    "trackNumber",
                    "trackTotal",
                    "discNumber",
                    "discTotal",
                ] {
                    value.insert(key.into(), track[key].clone());
                }
                Value::Object(value)
            })
            .collect::<Vec<_>>();
        let assisted = tracks
            .iter()
            .map(|track| {
                let mut value = track.clone();
                value["providerIds"] = json!({});
                value
            })
            .collect::<Vec<_>>();
        case["inputProfiles"][PROFILE_DISCOVERY]["tracks"] = json!(discovery);
        case["inputProfiles"][PROFILE_ASSISTED]["tracks"] = json!(assisted);
        case["inputProfiles"][PROFILE_RECOVERY]["tracks"] = json!(tracks);
        case["originalSourceRelativeFolder"] = json!(original_folder);
        case["sourceRelativeFolder"] = json!(relative_folder.to_string_lossy());
        case["physicalFolders"] = json!([relative_folder.to_string_lossy()]);
        folders.push(relative_folder.to_string_lossy().into_owned());
    }
    corpus["sourceRoot"] = json!(".");
    corpus["physicalFolderIndex"] = json!(folders);
    corpus["mediaMode"] = json!("dummy_silent_flac");
    corpus["acousticGroundTruth"] = json!(false);
    Ok(corpus)
}

#[tokio::test]
#[ignore = "explicit offline fixture creation; requires corpus JSON, new output directory and ffmpeg"]
async fn materialize_auto_tag_eval_dummies() {
    let input =
        PathBuf::from(std::env::var("SOUNDROBE_AUTO_TAG_EVAL_CORPUS").expect("set corpus JSON"));
    let destination = PathBuf::from(
        std::env::var("SOUNDROBE_AUTO_TAG_EVAL_DUMMY_DIR")
            .expect("set a new dummy output directory"),
    );
    let bytes = fs::read(&input).unwrap();
    let corpus = serde_json::from_slice(&bytes).unwrap();
    let mut output = materialize_frozen_corpus(corpus, &destination)
        .await
        .unwrap();
    output["inputCorpusSha256"] = json!(digest_reader(std::io::Cursor::new(bytes)));
    fs::write(
        destination.join("corpus.json"),
        serde_json::to_vec_pretty(&output).unwrap(),
    )
    .unwrap();
    fs::copy(
        input.with_file_name("expectations.json"),
        destination.join("expectations.json"),
    )
    .unwrap();
    if let Some(name) = output["selectionManifest"].as_str() {
        let relative = safe_relative_folder(name);
        fs::copy(
            input.parent().unwrap().join(&relative),
            destination.join(relative),
        )
        .unwrap();
    }
    println!(
        "Dummy corpus: {}",
        destination.join("corpus.json").display()
    );
}

fn assert_lookup_requests_equivalent(real: &LookupRequest, synthetic: &LookupRequest) {
    let mut left = real.clone();
    let mut right = synthetic.clone();
    left.path = "<synthetic-equivalence>".into();
    right.path = "<synthetic-equivalence>".into();
    assert_eq!(left.tracks.len(), right.tracks.len());
    for (real_track, synthetic_track) in left.tracks.iter_mut().zip(&mut right.tracks) {
        let real_duration = real_track.length;
        let synthetic_duration = synthetic_track.length;
        real_track.length = None;
        synthetic_track.length = None;
        synthetic_track.filename = synthetic_track
            .filename
            .take()
            .map(|value| value.replace('\u{200b}', ""));
        assert_eq!(real_track, synthetic_track);
        match (real_duration, synthetic_duration) {
            (Some(real), Some(synthetic)) => assert!(
                (real - synthetic).abs() <= 0.1_f64.max(real.abs() * 0.001),
                "duration changed from {real:.6} to {synthetic:.6}"
            ),
            (real, synthetic) => assert_eq!(real.is_some(), synthetic.is_some()),
        }
    }
    left.tracks.clear();
    right.tracks.clear();
    assert_eq!(left, right);
}

async fn clear_provider_ids(album: &Path, queue: &WriteQueue) -> Result<(), ApiError> {
    for path in collect_audio_files(album) {
        write_track_queued(
            queue,
            PathBuf::from(path),
            TrackPatch {
                musicbrainz_track_id: Patch::Null,
                musicbrainz_album_id: Patch::Null,
                musicbrainz_artist_id: Patch::Null,
                discogs_artist_id: Patch::Null,
                discogs_release_id: Patch::Null,
                ..TrackPatch::default()
            },
        )
        .await?;
    }
    Ok(())
}

async fn apply_profile(album: &Path, profile: &str, queue: &WriteQueue) -> Result<(), ApiError> {
    if profile == PROFILE_RECOVERY {
        return Ok(());
    }
    for path in collect_audio_files(album) {
        let patch = if profile == PROFILE_DISCOVERY {
            TrackPatch {
                title: Patch::Null,
                artist: Patch::Null,
                artists: Patch::Null,
                album: Patch::Null,
                album_artist: Patch::Null,
                album_artists: Patch::Null,
                year: Patch::Null,
                track_number: Patch::Null,
                track_total: Patch::Null,
                disc_number: Patch::Null,
                disc_total: Patch::Null,
                genre: Patch::Null,
                composer: Patch::Null,
                comment: Patch::Null,
                description: Patch::Null,
                compilation: Patch::Null,
                musicbrainz_track_id: Patch::Null,
                musicbrainz_album_id: Patch::Null,
                musicbrainz_artist_id: Patch::Null,
                discogs_artist_id: Patch::Null,
                discogs_release_id: Patch::Null,
                ..TrackPatch::default()
            }
        } else {
            TrackPatch::default()
        };
        if profile == PROFILE_DISCOVERY {
            write_track_queued(queue, PathBuf::from(&path), patch).await?;
        }
    }
    if profile == PROFILE_ASSISTED {
        clear_provider_ids(album, queue).await?;
    }
    Ok(())
}

fn source_path(root: &Path, relative: &str) -> PathBuf {
    let path = root.join(safe_relative_folder(relative));
    let canonical_root = fs::canonicalize(root).expect("canonical evaluation source root");
    let canonical = fs::canonicalize(&path)
        .unwrap_or_else(|error| panic!("evaluation source path {}: {error}", path.display()));
    assert!(
        canonical.starts_with(&canonical_root),
        "source path escapes corpus root"
    );
    canonical
}

fn verify_source_membership(case: &EvalCase, source: &Path) {
    let expected = case
        .tracks
        .iter()
        .map(|track| {
            let relative = track["relativePath"]
                .as_str()
                .expect("physical path required");
            safe_relative_folder(relative);
            relative.to_string()
        })
        .collect::<BTreeSet<_>>();
    let actual = collect_audio_files(source)
        .iter()
        .map(|path| relative_audio_key(source, Path::new(path)))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        expected.len(),
        case.tracks.len(),
        "duplicate physical source path"
    );
    assert_eq!(
        actual, expected,
        "source directory differs from frozen audio membership"
    );
}

fn frozen_source_hash_map(case: &EvalCase, source: &Path) -> BTreeMap<String, Value> {
    verify_source_membership(case, source);
    full_hash_map(source)
}

fn verify_frozen_case(case: &EvalCase, source: &Path, hashes: &BTreeMap<String, Value>) {
    verify_source_membership(case, source);
    for track in &case.tracks {
        let relative = track
            .get("relativePath")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("case {} has a track without relativePath", case.case_id));
        let path = source.join(relative);
        let expected = track
            .get("sourceSha256")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("case {} has a track without sourceSha256", case.case_id));
        assert!(path.is_file(), "frozen input missing: {}", path.display());
        assert_eq!(
            hashes
                .get(relative_audio_key(source, &path).as_str())
                .and_then(|value| value.get("fullSha256"))
                .and_then(Value::as_str),
            Some(expected),
            "frozen input changed: {}",
            path.display()
        );
    }
}

fn sanitise(value: Value) -> Value {
    match value {
        Value::Array(values) => Value::Array(values.into_iter().map(sanitise).collect()),
        Value::Object(values) => Value::Object(
            values
                .into_iter()
                .map(|(key, value)| {
                    let lower = key.to_ascii_lowercase();
                    let sensitive = lower.contains("token")
                        || lower.contains("authorization")
                        || lower.contains("api_key")
                        || lower.contains("apikey")
                        || lower == "key"
                        || lower.ends_with("key")
                        || lower.contains("secret")
                        || lower.contains("password")
                        || lower.contains("cookie")
                        || lower == "headers"
                        || lower == "config";
                    (
                        key,
                        if sensitive {
                            json!("[redacted]")
                        } else {
                            sanitise(value)
                        },
                    )
                })
                .collect(),
        ),
        Value::String(value) => {
            let value = value
                .split_once('?')
                .filter(|(base, _)| base.starts_with("http://") || base.starts_with("https://"))
                .map(|(base, _)| format!("{base}?[redacted-query]"))
                .unwrap_or(value);
            json!(value
                .replace("Bearer ", "Bearer [redacted]")
                .replace("bearer ", "bearer [redacted]"))
        }
        other => other,
    }
}

fn portable_reader_tracks(root: &Path, mut tracks: Value) -> Result<Value, String> {
    for track in tracks.as_array_mut().ok_or("reader tracks unavailable")? {
        if track["codec"] == "unknown" {
            return Err("reader returned an unreadable-track fallback".into());
        }
        let path = Path::new(track["path"].as_str().ok_or("reader path unavailable")?);
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "reader escaped media root")?;
        if relative
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err("reader escaped media root".into());
        }
        track["path"] = json!(relative.to_str().ok_or("invalid reader path")?);
    }
    Ok(tracks)
}

fn field_readback(root: &Path, result: Result<Value, String>) -> Value {
    match result.and_then(|tracks| portable_reader_tracks(root, tracks)) {
        Ok(tracks) => json!({"readbackAvailable":true,"readbackError":null,"tracks":tracks}),
        Err(error) => json!({"readbackAvailable":false,"readbackError":error,"tracks":null}),
    }
}

#[test]
fn field_export_keeps_relative_identity_and_unavailable_readback_explicit() {
    let root = Path::new("/private/tmp/disposable/album");
    let tracks = json!([{"path":"/private/tmp/disposable/album/disc/02.flac","title":"Song"}]);
    let portable = portable_reader_tracks(root, tracks).unwrap();
    assert_eq!(portable[0]["path"], "disc/02.flac");
    assert_eq!(portable[0]["title"], "Song");
    assert!(portable_reader_tracks(root, json!([{"path":"/private/tmp/other/02.flac"}])).is_err());
    let fallback = field_readback(
        root,
        Ok(json!([{
            "path":"/private/tmp/disposable/album/disc/02.flac", "codec":"unknown",
            "title":"02.flac", "artists":[], "genre":null
        }])),
    );
    assert_eq!(fallback["readbackAvailable"], false);
    let unavailable = field_readback(root, Err("reader failed".into()));
    assert_eq!(unavailable["readbackAvailable"], false);
    assert_eq!(unavailable["tracks"], Value::Null);
    assert_eq!(unavailable["readbackError"], "reader failed");
}

fn record_classification(record: Option<&Value>) -> Option<&str> {
    record
        .and_then(|value| value.get("classification"))
        .and_then(Value::as_str)
}

fn record_identity(record: Option<&Value>) -> Option<&str> {
    let candidate = record
        .and_then(|value| value.get("native"))?
        .get("candidate")?;
    [
        "discogs_release_id",
        "discogsReleaseId",
        "musicbrainz_albumid",
        "musicbrainz_album_id",
        "musicbrainzAlbumId",
    ]
    .into_iter()
    .find_map(|key| candidate.get(key).and_then(Value::as_str))
}

fn reconciled_classification(cold: Option<&Value>, warm: Option<&Value>) -> &'static str {
    if record_classification(cold) == Some("failed_verification")
        || record_classification(warm) == Some("failed_verification")
    {
        return "failed_verification";
    }
    if record_identity(cold).is_some()
        && record_identity(warm).is_some()
        && record_identity(cold) != record_identity(warm)
    {
        return "failed_verification";
    }
    if record_classification(warm) == Some("confirmed_success") {
        return "confirmed_success";
    }
    if record_classification(cold) == Some("confirmed_success") && warm.is_none() {
        return "confirmed_success";
    }
    if record_classification(cold) == Some("incomplete")
        || record_classification(warm) == Some("incomplete")
        || cold.is_none()
        || warm.is_none()
    {
        return "incomplete";
    }
    if record_classification(cold) == Some("safe_abstention")
        && record_classification(warm) == Some("safe_abstention")
    {
        return "safe_abstention";
    }
    if record_classification(cold) == Some("wrong_match")
        || record_classification(warm) == Some("wrong_match")
    {
        return "wrong_match";
    }
    "unresolved"
}

fn reconcile_results(records: &[Value], corpus: &EvalCorpus, run_id: &str) -> Value {
    let mut by_case = BTreeMap::<String, BTreeMap<String, &Value>>::new();
    for record in records {
        let Some(case_id) = record.get("caseId").and_then(Value::as_str) else {
            continue;
        };
        let Some(phase) = record.get("phase").and_then(Value::as_str) else {
            continue;
        };
        by_case
            .entry(case_id.to_string())
            .or_default()
            .insert(phase.to_string(), record);
    }
    let mut folders = Vec::new();
    let mut logical_rows = Vec::new();
    for case in &corpus.cases {
        let Some(phases) = by_case.get(&case.case_id) else {
            continue;
        };
        let cold = phases.get("cold").copied();
        let warm = phases.get("warm").copied();
        let cold_identity = record_identity(cold).map(str::to_string);
        let warm_identity = record_identity(warm).map(str::to_string);
        let warm_recovery = record_classification(cold) == Some("incomplete")
            && record_classification(warm) == Some("confirmed_success");
        let final_classification = reconciled_classification(cold, warm);
        let selected_identity = warm_identity.clone().or(cold_identity.clone());
        let folder = json!({
            "caseId": case.case_id,
            "artist": case.artist,
            "sourceRelativeFolder": case.source_relative_folder,
            "physicalFolders": case.physical_folders,
            "releaseGroupId": case.release_group_id,
            "editionFamily": case.edition_family,
            "profile": cold
                .or(warm)
                .and_then(|record| record.get("profile"))
                .cloned()
                .unwrap_or(Value::Null),
            "oracleStatus": case.expectation.status,
            "coldClassification": record_classification(cold),
            "warmClassification": record_classification(warm),
            "classification": final_classification,
            "coldIdentity": cold_identity,
            "warmIdentity": warm_identity,
            "selectedIdentity": selected_identity,
            "warmRecovery": warm_recovery,
        });
        folders.push(folder.clone());
        logical_rows.push(json!({
            "logicalRowId": case.case_id,
            "caseId": case.case_id,
            "artist": case.artist,
            "sourceRelativeFolder": case.source_relative_folder,
            "folderOutcome": final_classification,
            "physicalFolders": case.physical_folders,
            "priorExpectation": case.expectation.status,
        }));
    }
    json!({
        "schemaVersion": 1,
        "runId": run_id,
        "profile": records.first().and_then(|record| record.get("profile")).cloned().unwrap_or(Value::Null),
        "invocationCount": records.len(),
        "folderCount": folders.len(),
        "logicalRowCount": logical_rows.len(),
        "folderResults": folders,
        "logicalRows": logical_rows,
        "invocations": records,
    })
}

fn write_report(path: &Path, records: &[Value], corpus: &EvalCorpus, run_id: &str) {
    let mut counts = BTreeMap::<&str, usize>::new();
    let mut dimensions = BTreeMap::<(String, String, String, String, String), (usize, u128)>::new();
    let mut providers = BTreeMap::<String, usize>::new();
    let mut causes = BTreeMap::<String, BTreeSet<String>>::new();
    let mut identities = BTreeMap::<(String, String), String>::new();
    let mut synthetic_tracks = 0_u64;
    let mut synthetic_bytes = 0_u64;
    let mut synthetic_peak_bytes = 0_u64;
    for record in records {
        if let Some(outcome) = record.get("classification").and_then(Value::as_str) {
            *counts.entry(outcome).or_default() += 1;
        }
        let artist = record
            .get("artist")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let profile = record
            .get("profile")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let release_type = record
            .get("releaseType")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let difficulty = record
            .get("difficulty")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let phase = record
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let elapsed = record.get("elapsedMs").and_then(Value::as_u64).unwrap_or(0) as u128;
        let entry = dimensions
            .entry((artist, profile, release_type, difficulty, phase))
            .or_default();
        entry.0 += 1;
        entry.1 += elapsed;
        if let Some(provider) = record.pointer("/native/authority").and_then(Value::as_str) {
            *providers.entry(provider.to_string()).or_default() += 1;
        }
        synthetic_tracks += record
            .get("syntheticTrackCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        synthetic_bytes += record
            .get("syntheticBytes")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        synthetic_peak_bytes = synthetic_peak_bytes.max(
            record
                .get("syntheticPeakBytes")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
        if let (Some(case_id), Some(phase)) = (
            record.get("caseId").and_then(Value::as_str),
            record.get("phase").and_then(Value::as_str),
        ) {
            if let Some(identity) = record_identity(Some(record)) {
                identities.insert(
                    (case_id.to_string(), phase.to_string()),
                    identity.to_string(),
                );
            }
        }
        let provider_unavailable = record
            .pointer("/native/providerAttempts")
            .and_then(Value::as_array)
            .is_some_and(|attempts| {
                attempts.iter().any(|attempt| {
                    attempt.get("status").and_then(Value::as_str) == Some("unavailable")
                })
            });
        let cause = match (
            record.get("classification").and_then(Value::as_str),
            record.get("outcome").and_then(Value::as_str),
        ) {
            (Some("incomplete"), Some("timeout")) => "timed_out",
            (Some("incomplete"), _) if provider_unavailable => "provider_unavailable",
            (Some("incomplete"), _) => "incomplete",
            (Some("failed_verification"), _) => "failed_verification",
            (_, Some("resolver_error")) => "resolver_error",
            (_, Some("needs_review")) => "no_authoritative_match",
            (_, Some("applied")) => "applied",
            _ => "unknown",
        };
        if let Some(case_id) = record.get("caseId").and_then(Value::as_str) {
            causes
                .entry(cause.to_string())
                .or_default()
                .insert(case_id.to_string());
        }
    }
    let reconciled = reconcile_results(records, corpus, run_id);
    let folder_results = reconciled
        .get("folderResults")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut folder_counts = BTreeMap::<&str, usize>::new();
    for folder in &folder_results {
        if let Some(classification) = folder.get("classification").and_then(Value::as_str) {
            *folder_counts.entry(classification).or_default() += 1;
        }
    }
    let mut report = String::new();
    report.push_str("# Auto-tag evaluation report\n\n");
    report.push_str(&format!(
        "Run `{run_id}` against corpus `{}`.\n\n",
        corpus.corpus_version
    ));
    report.push_str("The corpus is metadata-only; unverified cases are excluded from scored precision and coverage.\n\n");
    if records
        .iter()
        .any(|record| record["providerMode"] == "offline_fixtures")
    {
        report.push_str("Provider mode: offline fixtures. These runs establish frozen-response pipeline behavior, not live provider discovery coverage.\n\n");
    }
    report.push_str(&format!(
        "## Synthetic input media\n\n- Mode: `synthetic_flac` (minimal silent FLAC generated per track; original audio was never copied)\n- Generated tracks: {synthetic_tracks}\n- Generated bytes across invocations: {synthetic_bytes} ({} MiB)\n- Peak per-case synthetic bytes before profile setup: {synthetic_peak_bytes} ({} MiB)\n- Real-media malformed-layout and payload-preservation evidence is retained separately in the Enya audit.\n\n",
        synthetic_bytes / (1024 * 1024),
        synthetic_peak_bytes / (1024 * 1024)
    ));
    report.push_str("## Outcomes\n\n| Outcome | Folders | Invocation records |\n|---|---:|---:|\n");
    for outcome in [
        "confirmed_success",
        "wrong_match",
        "safe_abstention",
        "unresolved",
        "incomplete",
        "failed_verification",
    ] {
        report.push_str(&format!(
            "| {outcome} | {} | {} |\n",
            folder_counts.get(outcome).copied().unwrap_or(0),
            counts.get(outcome).copied().unwrap_or(0),
        ));
    }
    let cold_invocations = records
        .iter()
        .filter(|record| record.get("phase").and_then(Value::as_str) == Some("cold"))
        .count();
    let warm_invocations = records
        .iter()
        .filter(|record| record.get("phase").and_then(Value::as_str) == Some("warm"))
        .count();
    let timeout_count = records
        .iter()
        .filter(|record| record.get("outcome").and_then(Value::as_str) == Some("timeout"))
        .count();
    let resolver_error_count = records
        .iter()
        .filter(|record| record.get("outcome").and_then(Value::as_str) == Some("resolver_error"))
        .count();
    let payload_failure_count = records
        .iter()
        .filter(|record| record.get("payloadUnchanged") == Some(&Value::Bool(false)))
        .count();
    let readback_failure_count = records
        .iter()
        .filter(|record| record.get("readback") == Some(&Value::Bool(false)))
        .count();
    report.push_str(&format!(
        "\n## Verification gates\n\n- Native invocation records: {} (cold {}, warm {}; expected {})\n- Timeout records: {timeout_count}\n- Resolver-error records: {resolver_error_count}\n- Synthetic payload failures: {payload_failure_count}\n- Readback failures: {readback_failure_count}\n- Reconciled failed-verification folders: {}\n\n",
        records.len(),
        cold_invocations,
        warm_invocations,
        cold_invocations.max(warm_invocations) * 2,
        folder_counts.get("failed_verification").copied().unwrap_or(0),
    ));
    report.push_str("\n## Artist/profile/release/cache latency\n\n| Artist | Profile | Release type | Difficulty | Cache phase | Invocations | Mean ms |\n|---|---|---|---|---|---:|---:|\n");
    for ((artist, profile, release_type, difficulty, phase), (count, total_ms)) in dimensions {
        report.push_str(&format!(
            "| {artist} | {profile} | {release_type} | {difficulty} | {phase} | {count} | {} |\n",
            total_ms / count as u128
        ));
    }
    report.push_str("\n## Authoritative providers\n\n");
    if providers.is_empty() {
        report.push_str("No authoritative provider candidate was selected.\n");
    } else {
        for (provider, count) in providers {
            report.push_str(&format!("- {provider}: {count}\n"));
        }
    }
    let enya_records = records
        .iter()
        .filter(|record| record.get("artist").and_then(Value::as_str) == Some("Enya"))
        .collect::<Vec<_>>();
    if !enya_records.is_empty() {
        let enya_cases = enya_records
            .iter()
            .filter_map(|record| record.get("caseId").and_then(Value::as_str))
            .collect::<BTreeSet<_>>();
        let enya_guarded_invocations = enya_records
            .iter()
            .filter(|record| {
                record
                    .pointer("/selectedTrackEvidence/evidence")
                    .and_then(Value::as_array)
                    .is_some_and(|evidence| {
                        evidence
                            .iter()
                            .any(|value| value.as_str() == Some("GuardedTitle"))
                    })
            })
            .count();
        let enya_counts = enya_records.iter().fold(
            BTreeMap::<(&str, &str), usize>::new(),
            |mut counts, record| {
                let phase = record
                    .get("phase")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let classification = record
                    .get("classification")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                *counts.entry((phase, classification)).or_default() += 1;
                counts
            },
        );
        report.push_str(&format!(
            "\n## Enya subset\n\n- Cases: {}\n- Cold classifications: incomplete {}, unresolved {}\n- Warm classifications: incomplete {}, unresolved {}\n- GuardedTitle evidence: {} invocation records\n- Attribution remains unscored because these corpus expectations are unverified.\n\n",
            enya_cases.len(),
            enya_counts.get(&("cold", "incomplete")).copied().unwrap_or(0),
            enya_counts.get(&("cold", "unresolved")).copied().unwrap_or(0),
            enya_counts.get(&("warm", "incomplete")).copied().unwrap_or(0),
            enya_counts.get(&("warm", "unresolved")).copied().unwrap_or(0),
            enya_guarded_invocations,
        ));
    }
    report.push_str(&format!("\nScored verified matchable cases: {}. Provisional/unverified cases remain outside precision and coverage.\n\n", corpus.summary.verified_matchable));
    report.push_str("## Album-by-album results\n\n| Artist | Folder | Cold | Warm | Final | Selected release | Warm recovery |\n|---|---|---|---|---|---|---:|\n");
    for folder in &folder_results {
        report.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            folder.get("artist").and_then(Value::as_str).unwrap_or(""),
            folder
                .get("sourceRelativeFolder")
                .and_then(Value::as_str)
                .unwrap_or(""),
            folder
                .get("coldClassification")
                .and_then(Value::as_str)
                .unwrap_or("missing"),
            folder
                .get("warmClassification")
                .and_then(Value::as_str)
                .unwrap_or("missing"),
            folder
                .get("classification")
                .and_then(Value::as_str)
                .unwrap_or("incomplete"),
            folder
                .get("selectedIdentity")
                .and_then(Value::as_str)
                .unwrap_or(""),
            folder
                .get("warmRecovery")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ));
    }
    let mut confirmed_ids = BTreeSet::new();
    for folder in &folder_results {
        if folder.get("classification").and_then(Value::as_str) == Some("confirmed_success") {
            if let Some(identity) = folder.get("selectedIdentity").and_then(Value::as_str) {
                confirmed_ids.insert(identity.to_string());
            }
        }
    }
    report.push_str("\n## Confirmed release IDs\n\n");
    if confirmed_ids.is_empty() {
        report.push_str("No confirmed release IDs.\n");
    } else {
        for identity in confirmed_ids {
            report.push_str(&format!("- {identity}\n"));
        }
    }
    report.push_str("\n## Failure causes (affected folders)\n\n");
    let mut ranked_causes = causes
        .into_iter()
        .map(|(cause, cases)| (cause, cases.len()))
        .collect::<Vec<_>>();
    ranked_causes.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    for (cause, count) in ranked_causes {
        report.push_str(&format!("- {cause}: {count}\n"));
    }
    let mut identity_inconsistent = 0usize;
    let mut warm_recovery = 0usize;
    let case_ids = identities
        .keys()
        .map(|(case_id, _)| case_id.clone())
        .collect::<BTreeSet<_>>();
    for case_id in case_ids {
        let cold = identities.get(&(case_id.clone(), "cold".into()));
        let warm = identities.get(&(case_id.clone(), "warm".into()));
        if cold.is_some() && warm.is_some() && cold != warm {
            identity_inconsistent += 1;
        }
        let cold_incomplete = records.iter().any(|record| {
            record.get("caseId").and_then(Value::as_str) == Some(case_id.as_str())
                && record.get("phase").and_then(Value::as_str) == Some("cold")
                && record.get("classification").and_then(Value::as_str) == Some("incomplete")
        });
        let warm_confirmed = records.iter().any(|record| {
            record.get("caseId").and_then(Value::as_str) == Some(case_id.as_str())
                && record.get("phase").and_then(Value::as_str) == Some("warm")
                && record.get("classification").and_then(Value::as_str) == Some("confirmed_success")
        });
        if cold_incomplete && warm_confirmed {
            warm_recovery += 1;
        }
    }
    report.push_str(&format!("\nCold/warm identity inconsistencies: {identity_inconsistent}. Warm recovery after cold incomplete: {warm_recovery}.\n"));
    report.push_str("## Attribution\n\nA matcher change is credited only when a reviewed case selects an acceptable edition with the new evidence and the prior replay failed on the same case. Provider recovery and a different release remain separate labels.\n");
    fs::write(path, report).expect("write evaluation report");
}

#[test]
fn corpus_inventory_is_complete_and_profiles_are_separated() {
    let corpus = load_corpus();
    let expectations = load_expectations();
    assert_eq!(corpus.schema_version, 1);
    assert_eq!(corpus.summary.physical_folders, 321);
    assert_eq!(corpus.summary.tracks, 2_841);
    assert_eq!(corpus.summary.cases, 321);
    assert_eq!(corpus.summary.verified_matchable, 0);
    assert_eq!(corpus.summary.verified_abstain, 0);
    assert_eq!(corpus.summary.unverified, 321);
    assert_eq!(corpus.summary.excluded, 0);
    assert_eq!(corpus.summary.provisional_gold_artists, 5);
    assert_eq!(corpus.summary.diagnostic_unverified_artists, 2);
    assert_eq!(expectations.schema_version, corpus.schema_version);
    assert_eq!(expectations.corpus_version, corpus.corpus_version);
    assert_eq!(expectations.cases.len(), corpus.cases.len());
    assert_eq!(corpus.cases.len(), corpus.summary.cases);
    assert_eq!(corpus.artists.len(), 7);
    assert_eq!(corpus.provider_snapshots.len(), 2);
    assert_eq!(corpus.artist_review.len(), 7);
    assert_eq!(
        corpus
            .artist_review
            .values()
            .filter(|review| review.status == "provisional_gold_unverified")
            .count(),
        5
    );
    assert_eq!(
        corpus
            .artist_review
            .values()
            .filter(|review| review.status == "diagnostic_unverified")
            .count(),
        2
    );
    assert!(corpus
        .artist_review
        .values()
        .all(|review| !review.provenance.is_empty()
            && review.reviewer.is_none()
            && review.reviewed_date.is_none()));
    assert!(corpus
        .profiles
        .values()
        .all(|profile| !profile.purpose.is_empty()));
    let mut physical = BTreeSet::new();
    for case in &corpus.cases {
        assert_eq!(
            case.physical_folders,
            vec![case.source_relative_folder.clone()]
        );
        assert_eq!(case.expectation.status, "unverified");
        assert_eq!(case.provider_snapshot_status, "not_captured");
        assert!(case.provider_snapshots.is_empty());
        assert_eq!(case.difficulty, "unverified");
        assert!(!case.release_type.is_empty());
        assert!(!case.release_group_id.is_empty());
        assert!(!case.edition_family.is_empty());
        assert!(physical.insert(case.source_relative_folder.clone()));
        let clean = discovery_profile(case, PROFILE_DISCOVERY);
        let assisted = discovery_profile(case, PROFILE_ASSISTED);
        let recovery = discovery_profile(case, PROFILE_RECOVERY);
        assert_eq!(
            case.input_profiles[PROFILE_DISCOVERY].provider_ids,
            "stripped"
        );
        assert_eq!(case.input_profiles[PROFILE_DISCOVERY].tags, "stripped");
        assert_eq!(
            case.input_profiles[PROFILE_ASSISTED].provider_ids,
            "stripped"
        );
        assert_eq!(case.input_profiles[PROFILE_ASSISTED].tags, "captured");
        assert_eq!(
            case.input_profiles[PROFILE_RECOVERY].provider_ids,
            "preserved"
        );
        assert_eq!(clean.len(), case.tracks.len());
        assert_eq!(assisted.len(), case.tracks.len());
        assert_eq!(recovery.len(), case.tracks.len());
        for ((clean, assisted), recovery) in clean.iter().zip(&assisted).zip(&recovery) {
            assert!(
                provider_ids(clean).is_null()
                    || provider_ids(clean)
                        .as_object()
                        .is_some_and(|object| object.is_empty())
            );
            assert!(provider_ids(assisted)
                .as_object()
                .is_some_and(|object| object.is_empty()));
            assert_eq!(provider_ids(recovery), recovery.get("providerIds").unwrap());
            assert!(!has_tag_evidence(clean));
            assert!(has_tag_evidence(assisted) || !has_tag_evidence(recovery));
        }
    }
    assert_eq!(physical.len(), 321);
    assert!(corpus.profiles[PROFILE_DISCOVERY]
        .strips
        .iter()
        .any(|v| v == "tags"));
    assert!(corpus.profiles[PROFILE_ASSISTED]
        .strips
        .iter()
        .any(|v| v == "providerIds"));
    assert!(corpus.profiles[PROFILE_RECOVERY].strips.is_empty());
}

#[test]
fn copied_audio_hashes_use_relative_keys() {
    let source = Path::new("/private/tmp/source/Artist/Album");
    let copied = Path::new("/private/tmp/copy/Artist/Album");
    let source_track = source.join("Disc 1/01.flac");
    let copied_track = copied.join("Disc 1/01.flac");
    assert_eq!(relative_audio_key(source, &source_track), "Disc 1/01.flac");
    assert_eq!(
        relative_audio_key(copied, &copied_track),
        relative_audio_key(source, &source_track)
    );
    let mut expected = BTreeMap::new();
    expected.insert("Disc 1/01.flac".to_string(), json!({"sha": "same"}));
    let mut equivalent = expected.clone();
    assert_eq!(expected, equivalent);
    equivalent.insert("Disc 1/01.flac".to_string(), json!({"sha": "changed"}));
    assert_ne!(expected, equivalent);
    equivalent = expected.clone();
    equivalent.remove("Disc 1/01.flac");
    assert_ne!(expected, equivalent);
    equivalent = expected.clone();
    equivalent.insert("Disc 2/01.flac".to_string(), json!({"sha": "same"}));
    assert_ne!(expected, equivalent);
}

#[test]
fn evaluation_copy_path_preserves_source_hierarchy() {
    assert_eq!(
        safe_relative_folder("Enya/A Day Without Rain/Disc 1").to_string_lossy(),
        "Enya/A Day Without Rain/Disc 1"
    );
    assert!(std::panic::catch_unwind(|| safe_relative_folder("../outside")).is_err());
    assert!(std::panic::catch_unwind(|| safe_relative_folder("/absolute")).is_err());
}

#[test]
fn evaluation_source_root_requires_runtime_configuration_for_relative_corpus_roots() {
    assert!(std::panic::catch_unwind(|| configured_source_root(Path::new("."), None)).is_err());
    assert_eq!(
        configured_source_root(Path::new("."), Some("/private/tmp/library")),
        PathBuf::from("/private/tmp/library")
    );
}

#[test]
fn reviewed_expectation_overlay_authorizes_only_reviewed_cases() {
    let mut corpus = load_corpus();
    let case_id = corpus.cases[0].case_id.clone();
    let path = std::env::temp_dir().join(format!(
        "soundrobe-auto-tag-expectations-{}.json",
        uuid::Uuid::new_v4()
    ));
    fs::write(
        &path,
        serde_json::to_string(&json!({
            "schemaVersion": corpus.schema_version,
            "corpusVersion": corpus.corpus_version,
            "cases": [{
                "caseId": case_id,
                "status": "verified_match",
                "acceptableEditionIds": ["reviewed-release"],
                "rejectedHardNegativeIds": [],
                "mapping": [{"localTrack": 1, "providerTrack": 1}]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    overlay_reviewed_expectations(&mut corpus, &path);
    assert_eq!(corpus.cases[0].expectation.status, "verified_match");
    assert_eq!(
        corpus.cases[0].expectation.acceptable_edition_ids,
        vec!["reviewed-release"]
    );
    assert_eq!(corpus.cases[1].expectation.status, "unverified");
    fs::remove_file(path).unwrap();
}

#[test]
fn report_separates_provider_unavailability_from_no_match() {
    let corpus = load_corpus();
    let path = std::env::temp_dir().join(format!(
        "soundrobe-auto-tag-eval-report-{}.md",
        uuid::Uuid::new_v4()
    ));
    let record = json!({
        "caseId": corpus.cases[0].case_id,
        "phase": "cold",
        "profile": PROFILE_DISCOVERY,
        "artist": corpus.cases[0].artist,
        "releaseType": "album",
        "difficulty": "unverified",
        "classification": "incomplete",
        "outcome": "needs_review",
        "elapsedMs": 1,
        "native": {"providerAttempts": [{"status": "unavailable"}]}
    });
    write_report(&path, &[record], &corpus, "report-test");
    let report = fs::read_to_string(&path).unwrap();
    assert!(report.contains("- provider_unavailable: 1"));
    assert!(!report.contains("- no_authoritative_match: 1"));
    fs::remove_file(path).unwrap();
}

#[test]
fn release_groups_have_stable_development_holdout_partitions() {
    let corpus = load_corpus();
    let first = corpus
        .cases
        .iter()
        .map(|case| {
            (
                case.release_group_id.clone(),
                stable_partition(&case.release_group_id),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let second = corpus
        .cases
        .iter()
        .map(|case| {
            (
                case.release_group_id.clone(),
                stable_partition(&case.release_group_id),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(first, second);
    assert!(first.values().any(|partition| *partition == "development"));
    assert!(first.values().any(|partition| *partition == "holdout"));
    let mut families = BTreeMap::<String, &'static str>::new();
    for case in &corpus.cases {
        let partition = stable_partition(&case.release_group_id);
        if let Some(previous) = families.insert(case.edition_family.clone(), partition) {
            assert_eq!(
                previous, partition,
                "edition family split across partitions"
            );
        }
    }
    assert!(
        families.len() < corpus.cases.len(),
        "no physical disc folders were grouped"
    );
}

#[test]
fn candidate_selection_is_independent_of_frozen_pool_order() {
    let request = LookupRequest {
        artist_hint: Some("Artist".into()),
        album_hint: Some("Album".into()),
        tracks: vec![
            TrackCandidate {
                title: Some("One".into()),
                track_number: Some(1),
                length: Some(100.0),
                ..Default::default()
            },
            TrackCandidate {
                title: Some("Two".into()),
                track_number: Some(2),
                length: Some(120.0),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let candidate = |id: &str| AlbumCandidate {
        source: LookupSource::Discogs,
        album: Some("Album".into()),
        artist: Some("Artist".into()),
        album_artist: Some("Artist".into()),
        discogs_release_id: Some(id.into()),
        tracks: request.tracks.clone(),
        ..Default::default()
    };
    let candidates = vec![candidate("b"), candidate("a")];
    let left = select_deterministically(&request, candidates.clone())
        .map(|value| provider_candidate_id(&value));
    let right = select_deterministically(&request, candidates.into_iter().rev().collect())
        .map(|value| provider_candidate_id(&value));
    assert_eq!(left, right);
    assert_eq!(left.as_deref(), Some("a"));
}

#[test]
fn frozen_relapse_pool_replays_credibility_and_complete_mapping() {
    let local_path = fixture_path("../test/fixtures/tauri/relapse-deluxe/local.json");
    let target_path = fixture_path("../test/fixtures/tauri/auto-tag-eval/provider-snapshots/relapse/discogs-release-36441795.json");
    let hard_negative_path = fixture_path("../test/fixtures/tauri/auto-tag-eval/provider-snapshots/relapse/discogs-release-16649340.json");
    let reviewed_truth: Value = serde_json::from_str(
        &fs::read_to_string(fixture_path(
            "../test/fixtures/tauri/relapse-deluxe/reviewed-truth.json",
        ))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(reviewed_truth["status"], "verified_match");
    assert_eq!(reviewed_truth["baseline"]["strongTitleMatches"], 16);
    assert_eq!(reviewed_truth["baseline"]["positionOnlyMatches"], 6);
    assert_eq!(reviewed_truth["postFix"]["strongMatches"], 22);
    assert_eq!(reviewed_truth["postFix"]["positionOnlyMatches"], 0);
    assert_eq!(reviewed_truth["postFix"]["guardedTitleMatches"], 6);
    assert_eq!(reviewed_truth["acceptableEditionIds"], json!(["36441795"]));
    assert_eq!(reviewed_truth["mapping"].as_array().map(Vec::len), Some(22));
    assert_eq!(reviewed_truth["mapping"][20]["providerTrack"], 22);
    assert_eq!(reviewed_truth["mapping"][21]["providerTrack"], 21);
    let pool_manifest: Value =
        serde_json::from_str(&fs::read_to_string(fixture_path(CANDIDATE_POOLS_RELATIVE)).unwrap())
            .unwrap();
    assert_eq!(
        pool_manifest["pools"][0]["replay"]["requireCompleteMapping"],
        true
    );
    let request: LookupRequest =
        serde_json::from_str(&fs::read_to_string(local_path).unwrap()).unwrap();
    let target: AlbumCandidate =
        serde_json::from_str(&fs::read_to_string(target_path).unwrap()).unwrap();
    let hard_negative = discogs_candidate(
        serde_json::from_str::<ProviderAlbum>(&fs::read_to_string(hard_negative_path).unwrap())
            .unwrap(),
    );
    assert!(provider_candidate_credibility(&request, &target).is_ok());
    assert!(provider_candidate_credibility(&request, &hard_negative).is_err());
    let left = select_deterministically(&request, vec![hard_negative.clone(), target.clone()])
        .map(|candidate| provider_candidate_id(&candidate));
    let right = select_deterministically(&request, vec![target, hard_negative])
        .map(|candidate| provider_candidate_id(&candidate));
    assert_eq!(left, Some("36441795".into()));
    assert_eq!(left, right);
}

#[tokio::test]
async fn discogs_snapshot_replay_rejects_unexpected_routes() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fixture = fs::read_to_string(fixture_path(
        "../test/fixtures/tauri/relapse-deluxe/release-36441795.json",
    ))
    .unwrap();
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 4096];
        let count = stream.read(&mut request).unwrap();
        let request = String::from_utf8_lossy(&request[..count]);
        let first_line = request.lines().next().unwrap_or_default().to_string();
        let allowed = first_line.starts_with("GET /releases/36441795 ");
        send.send((allowed, first_line)).unwrap();
        let (status, body) = if allowed {
            ("200 OK", fixture)
        } else {
            ("404 Not Found", "{}".to_string())
        };
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });

    let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
    let album = client.release_metadata_result("36441795").await.unwrap();

    assert_eq!(album.id, "36441795");
    assert_eq!(album.title, "Relapse (Deluxe)");
    let (allowed, request) = receive.recv().unwrap();
    assert!(allowed, "unexpected fixture request: {request}");
}

#[test]
fn selected_track_evidence_records_guarded_title_matches() {
    let diagnostic = selected_track_match_diagnostic(
        &LookupRequest {
            tracks: vec![TrackCandidate {
                title: Some("Deja Vu".into()),
                length: Some(180.0),
                ..Default::default()
            }],
            ..Default::default()
        },
        &AlbumCandidate {
            source: LookupSource::Discogs,
            tracks: vec![TrackCandidate {
                title: Some("Déjà Vu".into()),
                length: Some(180.0),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    let result = AutoTagRunResult {
        diagnostics: vec![diagnostic],
        ..Default::default()
    };
    let evidence = selected_track_evidence(Some(&result)).unwrap();
    assert_eq!(evidence["evidence"][0], "GuardedTitle");
    assert_eq!(evidence["remoteIndices"][0], 0);
}

#[test]
fn reviewed_expectations_are_required_for_scored_metrics() {
    let corpus = load_corpus();
    assert_eq!(EvalOutcome::Incomplete.as_str(), "incomplete");
    assert_eq!(
        EvalOutcome::FailedVerification.as_str(),
        "failed_verification"
    );
    for case in &corpus.cases {
        let outcome = case.expectation.status.as_str();
        assert!(matches!(
            outcome,
            "unverified" | "verified_match" | "verified_abstain"
        ));
        assert_eq!(
            candidate_is_expected(case, &AlbumCandidate::default()).as_str(),
            "unresolved"
        );
        if outcome == "verified_match" {
            assert!(!case.expectation.acceptable_edition_ids.is_empty());
            assert!(!case.expectation.mapping.is_empty());
        }
        if outcome == "verified_abstain" {
            assert!(case.expectation.acceptable_edition_ids.is_empty());
        }
    }
}

#[test]
fn reviewed_mapping_must_match_the_selected_candidate_positions() {
    let candidate = AlbumCandidate {
        tracks: vec![
            TrackCandidate {
                track_number: Some(2),
                disc_number: Some(1),
                ..TrackCandidate::default()
            },
            TrackCandidate {
                track_number: Some(1),
                disc_number: Some(1),
                ..TrackCandidate::default()
            },
        ],
        ..AlbumCandidate::default()
    };
    let mapping = json!([
        {"localTrack": 1, "providerTrack": "1-2"},
        {"localTrack": 2, "providerTrack": "1-1"}
    ]);
    assert!(reviewed_mapping_matches(
        &candidate,
        mapping.as_array().unwrap()
    ));

    let mut case = load_corpus().cases[0].clone();
    case.expectation.status = "verified_match".into();
    case.expectation.acceptable_edition_ids = vec!["reviewed-release".into()];
    case.expectation.mapping = mapping.as_array().unwrap().clone();
    let mut accepted = candidate.clone();
    accepted.discogs_release_id = Some("reviewed-release".into());
    assert_eq!(
        candidate_is_expected(&case, &accepted),
        EvalOutcome::ConfirmedSuccess
    );

    let wrong = json!([
        {"localTrack": 1, "providerTrack": "1-1"},
        {"localTrack": 2, "providerTrack": "1-2"}
    ]);
    assert!(!reviewed_mapping_matches(
        &candidate,
        wrong.as_array().unwrap()
    ));
    case.expectation.mapping = wrong.as_array().unwrap().clone();
    assert_eq!(
        candidate_is_expected(&case, &accepted),
        EvalOutcome::Unresolved
    );

    let flattened = AlbumCandidate {
        tracks: vec![
            TrackCandidate {
                track_number: Some(1),
                title: Some("First disc".into()),
                ..TrackCandidate::default()
            },
            TrackCandidate {
                track_number: Some(2),
                title: Some("Second disc".into()),
                ..TrackCandidate::default()
            },
            TrackCandidate {
                track_number: Some(3),
                title: Some("Third disc".into()),
                ..TrackCandidate::default()
            },
            TrackCandidate {
                track_number: Some(4),
                title: Some("Fourth disc".into()),
                ..TrackCandidate::default()
            },
        ],
        ..AlbumCandidate::default()
    };
    let flattened_mapping = json!([
        {"localTrack": 1, "providerTrack": "1", "providerTitle": "First disc"},
        {"localTrack": 2, "providerTrack": "2", "providerTitle": "Second disc"},
        {"localTrack": 3, "providerTrack": "1", "providerTitle": "Third disc"},
        {"localTrack": 4, "providerTrack": "2", "providerTitle": "Fourth disc"}
    ]);
    assert!(reviewed_mapping_matches(
        &flattened,
        flattened_mapping.as_array().unwrap()
    ));
    let flattened_wrong_title = json!([
        {"localTrack": 1, "providerTrack": "1", "providerTitle": "First disc"},
        {"localTrack": 2, "providerTrack": "2", "providerTitle": "Second disc"},
        {"localTrack": 3, "providerTrack": "1", "providerTitle": "Fourth disc"},
        {"localTrack": 4, "providerTrack": "2", "providerTitle": "Third disc"}
    ]);
    assert!(!reviewed_mapping_matches(
        &flattened,
        flattened_wrong_title.as_array().unwrap()
    ));

    let ambiguous = AlbumCandidate {
        tracks: vec![
            TrackCandidate {
                track_number: Some(1),
                disc_number: Some(1),
                ..TrackCandidate::default()
            },
            TrackCandidate {
                track_number: Some(1),
                disc_number: Some(2),
                ..TrackCandidate::default()
            },
        ],
        ..AlbumCandidate::default()
    };
    let ambiguous_mapping = json!([
        {"localTrack": 1, "providerTrack": "1"},
        {"localTrack": 2, "providerTrack": "1"}
    ]);
    assert!(!reviewed_mapping_matches(
        &ambiguous,
        ambiguous_mapping.as_array().unwrap()
    ));

    let malformed_mapping = json!([
        {"localTrack": 1, "providerTrack": "malformed-1", "providerTitle": "First disc"},
        {"localTrack": 2, "providerTrack": "malformed-2", "providerTitle": "Second disc"},
        {"localTrack": 3, "providerTrack": "malformed-3", "providerTitle": "Third disc"},
        {"localTrack": 4, "providerTrack": "malformed-4", "providerTitle": "Fourth disc"}
    ]);
    assert!(!reviewed_mapping_matches(
        &flattened,
        malformed_mapping.as_array().unwrap()
    ));

    let reordered_flattened_mapping = json!([
        {"localTrack": 2, "providerTrack": "1", "providerTitle": "Second disc"},
        {"localTrack": 1, "providerTrack": "2", "providerTitle": "First disc"},
        {"localTrack": 4, "providerTrack": "3", "providerTitle": "Fourth disc"},
        {"localTrack": 3, "providerTrack": "4", "providerTitle": "Third disc"}
    ]);
    assert!(!reviewed_mapping_matches(
        &flattened,
        reordered_flattened_mapping.as_array().unwrap()
    ));

    let mut policy_case = case.clone();
    policy_case.expectation.provider_track_count = Some(3);
    policy_case.expectation.provider_track_policy = Some(ProviderTrackPolicy {
        kind: "allowed_extras".into(),
        media_position: None,
        provider_tracks: vec!["2-1".into()],
    });
    policy_case.expectation.unmatched_provider_tracks = Some(vec!["2-1".into()]);
    policy_case.expectation.mapping = mapping.as_array().unwrap().clone();
    let mut allowed_policy_candidate = accepted.clone();
    allowed_policy_candidate.provider_tracks_for_evaluation = Some(vec![
        accepted.tracks[0].clone(),
        accepted.tracks[1].clone(),
        TrackCandidate {
            track_number: Some(1),
            disc_number: Some(2),
            ..TrackCandidate::default()
        },
    ]);
    assert_eq!(
        candidate_is_expected(&policy_case, &allowed_policy_candidate),
        EvalOutcome::ConfirmedSuccess
    );
    allowed_policy_candidate
        .provider_tracks_for_evaluation
        .as_mut()
        .unwrap()[2]
        .track_number = Some(2);
    assert_eq!(
        candidate_is_expected(&policy_case, &allowed_policy_candidate),
        EvalOutcome::Unresolved
    );

    let mut selected_media_case = case.clone();
    selected_media_case.expectation.provider_track_count = Some(4);
    selected_media_case.expectation.provider_track_policy = Some(ProviderTrackPolicy {
        kind: "selected_media".into(),
        media_position: Some("1".into()),
        provider_tracks: Vec::new(),
    });
    selected_media_case.expectation.unmatched_provider_tracks =
        Some(vec!["2-1".into(), "2-2".into()]);
    selected_media_case.expectation.mapping = mapping.as_array().unwrap().clone();
    let mut selected_media_candidate = accepted.clone();
    selected_media_candidate.provider_tracks_for_evaluation = Some(vec![
        accepted.tracks[0].clone(),
        accepted.tracks[1].clone(),
        TrackCandidate {
            track_number: Some(1),
            disc_number: Some(2),
            ..TrackCandidate::default()
        },
        TrackCandidate {
            track_number: Some(2),
            disc_number: Some(2),
            ..TrackCandidate::default()
        },
    ]);
    assert_eq!(
        candidate_is_expected(&selected_media_case, &selected_media_candidate),
        EvalOutcome::ConfirmedSuccess
    );
}

#[test]
fn clean_discovery_requests_have_no_provider_ids() {
    let clean = LookupRequest::default();
    assert!(provider_ids_cleared(&clean));

    let mut with_album_id = clean.clone();
    with_album_id.musicbrainz_album_id = Some("album".into());
    assert!(!provider_ids_cleared(&with_album_id));

    let mut with_artist_id = clean.clone();
    with_artist_id.discogs_artist_id = Some("artist".into());
    assert!(!provider_ids_cleared(&with_artist_id));

    let mut with_track_id = clean;
    with_track_id.tracks = vec![TrackCandidate {
        musicbrainz_track_id: Some("track".into()),
        ..TrackCandidate::default()
    }];
    assert!(!provider_ids_cleared(&with_track_id));
}

#[test]
fn readback_rejects_a_candidate_with_a_different_track_count() {
    let candidate = AlbumCandidate {
        tracks: vec![TrackCandidate::default()],
        ..AlbumCandidate::default()
    };
    assert!(!candidate_track_count_matches(&candidate, 2));
    assert!(candidate_track_count_matches(&candidate, 1));
}

#[test]
fn frozen_source_rejects_undeclared_audio_membership() {
    let root = super::tests::temp_root();
    fs::copy(super::tests::corpus_wav(), root.join("01.wav")).unwrap();
    let mut case = load_corpus().cases.remove(0);
    case.tracks =
        vec![json!({"relativePath":"01.wav", "sourceSha256":hash_file(&root.join("01.wav"))})];
    verify_frozen_case(&case, &root, &full_hash_map(&root));
    fs::write(root.join("undeclared.flac"), b"must not be consumed").unwrap();
    let rejected =
        std::panic::catch_unwind(|| verify_frozen_case(&case, &root, &full_hash_map(&root)))
            .is_err();
    let hashing_rejected =
        std::panic::catch_unwind(|| frozen_source_hash_map(&case, &root)).is_err();
    fs::remove_dir_all(root).unwrap();
    assert!(
        rejected,
        "frozen corpus membership cannot be only a subset of consumed files"
    );
    assert!(
        hashing_rejected,
        "every source hash pass must check membership before reading bytes"
    );
}

#[test]
fn source_path_rejects_nonrelative_and_traversing_folders() {
    let root = super::tests::temp_root();
    fs::create_dir(root.join("Album")).unwrap();
    fs::create_dir(root.join("other")).unwrap();
    assert_eq!(
        source_path(&root, "Album"),
        fs::canonicalize(root.join("Album")).unwrap()
    );
    let rejected = [
        root.join("Album").to_string_lossy().to_string(),
        "other/../Album".to_string(),
    ]
    .iter()
    .all(|relative| std::panic::catch_unwind(|| source_path(&root, relative)).is_err());
    fs::remove_dir_all(root).unwrap();
    assert!(
        rejected,
        "malformed source folder must reject before any read"
    );
}

#[tokio::test]
async fn basic_tag_readback_is_independent_of_reviewed_edition_identity() {
    let root = super::tests::temp_root();
    let album = root.join("Lead/Album");
    fs::create_dir_all(&album).unwrap();
    let file = album.join("01.wav");
    fs::copy(super::tests::corpus_wav(), &file).unwrap();
    write_track_queued(
        &WriteQueue::default(),
        file.clone(),
        serde_json::from_value(json!({
            "year":"1999",
            "musicbrainzTrackId":"44444444-4444-4444-8444-444444444444"
        })).unwrap(),
    )
    .await
    .unwrap();
    let baseline = crate::commands::tracks::read_album(&album).unwrap().tracks;
    let candidate = AlbumCandidate {
        album: Some("Album".into()),
        album_artist: Some("Lead".into()),
        album_artists: vec!["Lead".into()],
        genre: Some("Pop".into()),
        verification: Some("album_content".into()),
        source: LookupSource::Musicbrainz,
        discogs_artist_id: Some("5590213".into()),
        tracks: vec![TrackCandidate {
            title: Some("Song (instrumental)".into()),
            artist: Some("Lead".into()),
            artists: vec!["Lead".into()],
            genre: Some("User choice".into()),
            track_number: Some(1),
            track_total: Some(1),
            disc_number: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let written = apply_candidate_tags(&album, &candidate, &WriteQueue::default())
        .await
        .unwrap();
    let mut result = AutoTagRunResult {
        outcome: AutoTagOutcome::Applied,
        completion_basis: Some("album_content"),
        written,
        candidate: Some(candidate),
        ..Default::default()
    };
    let mut case = load_corpus().cases[0].clone();
    case.expectation.status = "verified_match".into();
    case.expectation.acceptable_edition_ids = vec!["a-different-edition".into()];
    assert!(readback_matches(&album, Some(&result), &baseline));
    assert_eq!(
        native_classification(&case, Some(&result), false, false, true),
        EvalOutcome::Unresolved
    );
    result.outcome = AutoTagOutcome::NeedsReview;
    assert!(
        readback_matches(&album, Some(&result), &baseline),
        "review status must not turn correct written tags into a readback failure"
    );
    for (year, correct) in [("2014", false), ("1999", true)] {
        write_track_queued(
            &WriteQueue::default(),
            file.clone(),
            serde_json::from_value(json!({"year":year})).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(readback_matches(&album, Some(&result), &baseline), correct);
    }
    for (genre, correct) in [("Pop", false), ("User choice", true)] {
        write_track_queued(
            &WriteQueue::default(),
            file.clone(),
            serde_json::from_value(json!({"genre":genre})).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(readback_matches(&album, Some(&result), &baseline), correct);
    }
    write_track_queued(
        &WriteQueue::default(),
        file,
        serde_json::from_value(json!({"title":"Wrong song"})).unwrap(),
    )
    .await
    .unwrap();
    assert!(!readback_matches(&album, Some(&result), &baseline));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn edition_readback_does_not_impose_another_editions_disc_layout() {
    let root = super::tests::temp_root();
    let album = root.join("Lead/Album");
    fs::create_dir_all(&album).unwrap();
    for name in ["01.wav", "02.wav"] {
        fs::copy(super::tests::corpus_wav(), album.join(name)).unwrap();
    }
    let baseline = crate::commands::tracks::read_album(&album).unwrap().tracks;
    let queue = WriteQueue::default();
    let candidate = AlbumCandidate {
        album: Some("Album".into()),
        album_artists: vec!["Lead".into()],
        musicbrainz_album_id: Some("selected-single-disc-edition".into()),
        source: LookupSource::Musicbrainz,
        tracks: ["First song", "Bonus song (Live)"]
            .into_iter()
            .enumerate()
            .map(|(index, title)| TrackCandidate {
                title: Some(title.into()),
                artist: Some("Lead".into()),
                artists: vec!["Lead".into()],
                track_number: Some(index as u32 + 1),
                disc_number: Some(1),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let written = apply_candidate_tags(&album, &candidate, &queue)
        .await
        .unwrap();
    let result = AutoTagRunResult {
        outcome: AutoTagOutcome::Applied,
        written,
        candidate: Some(candidate),
        ..Default::default()
    };
    let mut case = load_corpus().cases[0].clone();
    case.expectation.status = "verified_match".into();
    case.expectation.acceptable_edition_ids = vec!["reviewed-two-disc-edition".into()];
    case.expectation.mapping = vec![
        json!({"localTrack":1, "providerTrack":"1-1"}),
        json!({"localTrack":2, "providerTrack":"2-1"}),
    ];
    case.expectation.provider_track_count = Some(3);
    case.expectation.provider_track_policy = Some(ProviderTrackPolicy {
        kind: "allowed_extras".into(),
        media_position: None,
        provider_tracks: vec!["2-2".into()],
    });
    case.expectation.unmatched_provider_tracks = Some(vec!["2-2".into()]);
    assert_eq!(written, 2);
    assert!(readback_matches(&album, Some(&result), &baseline));
    assert_eq!(
        native_classification(&case, Some(&result), false, false, true),
        EvalOutcome::Unresolved
    );
    let candidate = result.candidate.as_ref().unwrap();
    let mut same_id_wrong_layout = candidate.clone();
    same_id_wrong_layout.musicbrainz_album_id = Some("reviewed-two-disc-edition".into());
    assert_eq!(
        candidate_is_expected(&case, &same_id_wrong_layout),
        EvalOutcome::Unresolved,
        "even a reviewed ID must satisfy its reviewed mapping and provider policy"
    );
    for bad in [
        json!({"title":"Wrong song"}),
        json!({"discNumber":2,"trackNumber":1}),
        json!({"musicbrainzAlbumId":"reviewed-two-disc-edition"}),
    ] {
        write_track_queued(
            &queue,
            album.join("02.wav"),
            serde_json::from_value(bad.clone()).unwrap(),
        )
        .await
        .unwrap();
        assert!(
            !readback_matches(&album, Some(&result), &baseline),
            "readback must reject an actual write mismatch: {bad}"
        );
        apply_candidate_tags(&album, candidate, &queue)
            .await
            .unwrap();
    }
    assert!(readback_matches(&album, Some(&result), &baseline));
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn recording_only_readback_accepts_the_tags_the_run_cleared() {
    // The live eval runs with the operator's config, whose cleanup setting
    // clears free-text tags in recording writes; that is the intended write,
    // not a readback regression. Only patched files are cleared.
    let root = super::tests::temp_root();
    let album = root.join("Collection");
    fs::create_dir_all(&album).unwrap();
    let queue = WriteQueue::default();
    for name in ["01.wav", "02.wav"] {
        let file = album.join(name);
        fs::copy(super::tests::corpus_wav(), &file).unwrap();
        let tags = json!({"title":"Personal edit", "comment":"ripped by X"});
        write_track_queued(&queue, file, serde_json::from_value(tags).unwrap())
            .await
            .unwrap();
    }
    let baseline = crate::commands::tracks::read_album(&album).unwrap().tracks;
    let candidate = AlbumCandidate {
        verification: Some("recording_only".into()),
        tracks: vec![
            TrackCandidate {
                title: Some("Verified".into()),
                artist: Some("Singer".into()),
                artists: vec!["Singer".into()],
                musicbrainz_track_id: Some("verified-recording".into()),
                ..Default::default()
            },
            TrackCandidate::default(),
        ],
        ..Default::default()
    };
    let clear = vec!["comment".to_string()];
    let (written, _) = apply_recording_tags(&album, &candidate.tracks, &queue, None, &clear)
        .await
        .unwrap();
    assert_eq!(written, 1);
    let after = crate::commands::tracks::read_album(&album).unwrap().tracks;
    assert_eq!(after[1].comment.as_deref(), Some("ripped by X"), "unpatched file keeps its comment");
    let mut result = AutoTagRunResult {
        candidate: Some(candidate),
        written,
        cleared_tags: vec!["Comment".into()],
        ..Default::default()
    };
    assert!(readback_matches(&album, Some(&result), &baseline));
    result.cleared_tags.clear();
    assert!(
        !readback_matches(&album, Some(&result), &baseline),
        "a clear the run did not report is still a readback mismatch"
    );
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn recording_only_readback_verifies_partial_writes_without_blessing_an_edition() {
    let root = super::tests::temp_root();
    let album = root.join("Collection");
    fs::create_dir_all(&album).unwrap();
    let queue = WriteQueue::default();
    for name in ["01.wav", "02.wav"] {
        let file = album.join(name);
        fs::copy(super::tests::corpus_wav(), &file).unwrap();
        write_track_queued(
            &queue,
            file,
            serde_json::from_value(json!({
                "title":"Personal edit", "artist":"Collector", "album":"Personal collection",
                "albumArtist":"Archivist", "year":"1999", "trackNumber":7,
                "discNumber":2, "musicbrainzAlbumId":"kept-edition"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    }
    let baseline = crate::commands::tracks::read_album(&album).unwrap().tracks;
    let candidate = AlbumCandidate {
        verification: Some("recording_only".into()),
        album: Some("Consensus album is not written".into()),
        tracks: vec![
            TrackCandidate {
                title: Some("Verified (Live)".into()),
                artist: Some("Singer feat. Guest".into()),
                artists: vec!["Singer".into(), "Guest".into()],
                musicbrainz_track_id: Some("verified-recording".into()),
                ..Default::default()
            },
            TrackCandidate {
                title: Some("Insufficient evidence must not be written".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let (written, _) = apply_recording_tags(&album, &candidate.tracks, &queue, None, &[])
        .await
        .unwrap();
    assert_eq!(written, 1);
    let mut result = AutoTagRunResult {
        outcome: AutoTagOutcome::NeedsReview,
        candidate: Some(candidate),
        written,
        reason_code: Some("ambiguous_edition".into()),
        ..Default::default()
    };
    let case = load_corpus().cases[0].clone();
    assert!(readback_matches(&album, Some(&result), &baseline));
    assert_eq!(
        native_classification(&case, Some(&result), false, false, true),
        EvalOutcome::Unresolved
    );
    result.written = 2;
    assert!(!readback_matches(&album, Some(&result), &baseline));
    result.written = 1;
    for (bad, restore) in [
        (
            json!({"title":"Wrong recording"}),
            json!({"title":"Verified (Live)"}),
        ),
        (
            json!({"artists":["Guest","Singer"]}),
            json!({"artists":["Singer","Guest"]}),
        ),
        (
            json!({"album":"Guessed edition"}),
            json!({"album":"Personal collection"}),
        ),
        (json!({"trackNumber":1}), json!({"trackNumber":7})),
        (
            json!({"musicbrainzAlbumId":"guessed-edition"}),
            json!({"musicbrainzAlbumId":"kept-edition"}),
        ),
    ] {
        write_track_queued(
            &queue,
            album.join("01.wav"),
            serde_json::from_value(bad).unwrap(),
        )
        .await
        .unwrap();
        assert!(!readback_matches(&album, Some(&result), &baseline));
        write_track_queued(
            &queue,
            album.join("01.wav"),
            serde_json::from_value(restore).unwrap(),
        )
        .await
        .unwrap();
    }
    assert!(readback_matches(&album, Some(&result), &baseline));
    write_track_queued(
        &queue,
        album.join("02.wav"),
        serde_json::from_value(json!({"title":"Stray write"})).unwrap(),
    )
    .await
    .unwrap();
    assert!(!readback_matches(&album, Some(&result), &baseline));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn verified_abstention_rejects_an_applied_candidate() {
    let mut case = load_corpus().cases[0].clone();
    case.expectation.status = "verified_abstain".to_string();
    let candidate = AlbumCandidate {
        source: LookupSource::Discogs,
        discogs_release_id: Some("unblessed-release".into()),
        ..Default::default()
    };
    assert_eq!(
        candidate_is_expected(&case, &candidate),
        EvalOutcome::WrongMatch
    );
}

#[test]
fn native_runner_uses_the_reviewed_timeout_budget() {
    assert_eq!(PER_FOLDER_TIMEOUT.as_secs(), 600);
    assert_eq!(RUN_TIMEOUT.as_secs(), 8 * 60 * 60);
}

#[test]
fn native_results_reconcile_phases_into_folder_and_logical_rows() {
    let corpus = load_corpus();
    let case = &corpus.cases[0];
    let cold = json!({
        "caseId": case.case_id,
        "phase": "cold",
        "profile": PROFILE_DISCOVERY,
        "classification": "incomplete",
        "native": {"candidate": {"discogs_release_id": "release-1"}},
    });
    let warm = json!({
        "caseId": case.case_id,
        "phase": "warm",
        "profile": PROFILE_DISCOVERY,
        "classification": "confirmed_success",
        "native": {"candidate": {"discogs_release_id": "release-1"}},
    });
    let reconciled = reconcile_results(&[cold, warm], &corpus, "reconcile-test");
    assert_eq!(reconciled["folderCount"], 1);
    assert_eq!(reconciled["logicalRowCount"], 1);
    assert_eq!(
        reconciled["folderResults"][0]["classification"],
        "confirmed_success"
    );
    assert_eq!(reconciled["folderResults"][0]["warmRecovery"], true);
    assert_eq!(
        reconciled["logicalRows"][0]["folderOutcome"],
        "confirmed_success"
    );

    let conflicting_warm = json!({
        "caseId": case.case_id,
        "phase": "warm",
        "profile": PROFILE_DISCOVERY,
        "classification": "confirmed_success",
        "native": {"candidate": {"discogs_release_id": "release-2"}},
    });
    let conflicted = reconcile_results(
        &[
            json!({
                "caseId": case.case_id,
                "phase": "cold",
                "profile": PROFILE_DISCOVERY,
                "classification": "confirmed_success",
                "native": {"candidate": {"discogs_release_id": "release-1"}},
            }),
            conflicting_warm,
        ],
        &corpus,
        "reconcile-conflict-test",
    );
    assert_eq!(
        conflicted["folderResults"][0]["classification"],
        "failed_verification"
    );
}

#[test]
fn native_outcome_classification_keeps_safety_and_provider_failures_distinct() {
    let corpus = load_corpus();
    let case = &corpus.cases[0];
    let needs_review = AutoTagRunResult {
        field_review: Vec::new(),
        outcome: AutoTagOutcome::NeedsReview,
        proof_version: None,
        core_receipts: Vec::new(),
        authority: None,
        candidate: None,
        completion_basis: None,
        written: 0,
        reason_code: Some("no_match".into()),
        layout_finding: None,
        diagnostics: Vec::new(),
        provider_attempts: Vec::new(),
        ai_status: None,
        ai_confidence: None,
        ai_threshold: None,
        cleared_tags: Vec::new(),
        kept_tags: Vec::new(),
    };
    assert_eq!(
        native_classification(case, Some(&needs_review), false, false, true),
        EvalOutcome::Unresolved
    );
    assert_eq!(
        native_classification(case, Some(&needs_review), false, false, false),
        EvalOutcome::FailedVerification
    );
    assert_eq!(
        native_classification(case, None, true, false, true),
        EvalOutcome::FailedVerification
    );
    assert_eq!(
        native_classification(case, None, false, true, true),
        EvalOutcome::Incomplete
    );
    let unavailable = AutoTagRunResult {
        provider_attempts: vec![ProviderAttempt {
            provider: "discogs",
            status: ProviderAttemptStatus::Unavailable,
            diagnostic: Some("rate limited".into()),
            retry_count: 1,
            retry_after_seconds: Some(60),
            retryable: true,
        }],
        ..needs_review.clone()
    };
    assert_eq!(
        native_classification(case, Some(&unavailable), false, false, true),
        EvalOutcome::Incomplete
    );
    let llm_applied = AutoTagRunResult {
        outcome: AutoTagOutcome::Applied,
        authority: Some(LookupSource::Llm),
        candidate: Some(AlbumCandidate::default()),
        written: 1,
        ..needs_review
    };
    assert_eq!(
        native_classification(case, Some(&llm_applied), false, false, true),
        EvalOutcome::FailedVerification
    );
}

#[test]
fn evaluation_sanitization_redacts_nested_credentials_and_queries() {
    let value = sanitise(json!({
        "url": "https://example.test/release?token=secret",
        "headers": {"Authorization": "Bearer abc"},
        "nested": [{"apiKey": "key", "safe": "value"}],
    }));
    assert_eq!(
        value["url"],
        "https://example.test/release?[redacted-query]"
    );
    assert_eq!(value["headers"], "[redacted]");
    assert_eq!(value["nested"][0]["apiKey"], "[redacted]");
    assert_eq!(value["nested"][0]["safe"], "value");
}

#[tokio::test]
#[ignore = "requires ffmpeg; materializes frozen metadata without original audio"]
async fn frozen_dummy_corpus_preserves_conflicting_rows_and_profiles() {
    let mut corpus: Value =
        serde_json::from_str(&fs::read_to_string(corpus_path()).unwrap()).unwrap();
    let mut case = corpus["cases"][0].clone();
    case["sourceRelativeFolder"] = json!("Artist/Conflict");
    case["artist"] = json!("Artist");
    case["tracks"] = json!([
        {"relativePath":"Same.flac", "filename":"Same.flac", "duration":1.25,
         "title":"First version", "artist":"First", "artists":["First", "Second"],
         "albumArtists":["Band", "Guest"], "trackNumber":14, "discNumber":2,
         "sourceSha256":"not-an-existing-source", "providerIds":{"discogsArtistId":"52835"}},
        {"relativePath":"Same.mp3", "filename":"Same.mp3", "duration":2.75,
         "title":"Conflicting version", "artist":"Other", "trackNumber":15,
         "sourceSha256":"another-missing-source", "providerIds":{}},
        {"relativePath":"Unknown.flac", "filename":"Unknown.flac", "duration":0.0,
         "title":"Unknown duration", "trackNumber":16,
         "sourceSha256":"unknown-duration-source", "providerIds":{}}
    ]);
    corpus["cases"] = json!([case]);
    let root =
        std::env::temp_dir().join(format!("soundrobe-frozen-dummy-{}", uuid::Uuid::new_v4()));
    let output = materialize_frozen_corpus(corpus, &root).await.unwrap();
    let tracks = output["cases"][0]["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 3);
    assert_ne!(tracks[0]["relativePath"], tracks[1]["relativePath"]);
    for (index, expected) in [
        (0, "First version"),
        (1, "Conflicting version"),
        (2, "Unknown duration"),
    ] {
        let path = root
            .join("media/Artist/Conflict")
            .join(tracks[index]["relativePath"].as_str().unwrap());
        let read = crate::commands::tracks::read_track_metadata(&path).unwrap();
        assert_eq!(read.title.as_deref(), Some(expected));
        assert_eq!(read.track_number, Some(14 + index as u32));
        assert!((read.duration - tracks[index]["duration"].as_f64().unwrap()).abs() < 0.01);
        assert_eq!(
            hash_file(&path),
            tracks[index]["sourceSha256"].as_str().unwrap()
        );
        if index == 0 {
            assert_eq!(read.artists, ["First", "Second"]);
            assert_eq!(read.album_artists, ["Band", "Guest"]);
            assert_eq!(read.discogs_artist_id.as_deref(), Some("52835"));
        }
    }
    assert_eq!(tracks[1]["originalRelativePath"], "Same.mp3");
    assert_eq!(tracks[0]["duration"], 1.25);
    assert_eq!(tracks[0]["durationIsPlaceholder"], false);
    assert_eq!(tracks[2]["originalDuration"], 0.0);
    assert_eq!(tracks[2]["duration"], 1.0);
    assert_eq!(tracks[2]["durationIsPlaceholder"], true);
    let profiles = &output["cases"][0]["inputProfiles"];
    assert!(profiles[PROFILE_DISCOVERY]["tracks"][0]
        .get("title")
        .is_none());
    assert_eq!(
        profiles[PROFILE_ASSISTED]["tracks"][0]["providerIds"],
        json!({})
    );
    assert_eq!(
        profiles[PROFILE_RECOVERY]["tracks"][0]["providerIds"]["discogsArtistId"],
        "52835"
    );
    assert!(
        materialize_frozen_corpus(output, &root).await.is_err(),
        "must never overwrite an existing library"
    );
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
#[ignore = "requires ffmpeg; generates disposable silent FLAC tracks"]
async fn native_synthetic_flac_duration_and_write_contract() {
    let root = PathBuf::from("/private/tmp").join(format!(
        "soundrobe-auto-tag-eval-synthetic-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&root).unwrap();
    let durations = [("short.flac", 1.25_f64), ("long.flac", 7.75_f64)];
    let queue = WriteQueue::default();
    for (name, duration) in durations {
        let path = root.join(name);
        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=stereo",
                "-t",
                &duration.to_string(),
            ])
            .arg(&path)
            .status()
            .expect("ffmpeg must be available for synthetic native contract");
        assert!(status.success(), "ffmpeg failed for {}", path.display());
        let read = crate::commands::tracks::read_track_metadata(&path).unwrap();
        assert!(
            (read.duration - duration).abs() <= 0.1,
            "duration drift for {}: {}",
            name,
            read.duration
        );
        let payload_before = payload_hash(&path);
        write_track_queued(
            &queue,
            path.clone(),
            TrackPatch {
                title: Patch::Value("Synthetic".into()),
                artist: Patch::Value("Synthetic Artist".into()),
                album: Patch::Value("Synthetic Album".into()),
                track_number: Patch::Value(1),
                track_total: Patch::Value(1),
                ..TrackPatch::default()
            },
        )
        .await
        .unwrap();
        let readback = crate::commands::tracks::read_track_metadata(&path).unwrap();
        assert_eq!(readback.title.as_deref(), Some("Synthetic"));
        assert_eq!(readback.artist.as_deref(), Some("Synthetic Artist"));
        assert_eq!(readback.album.as_deref(), Some("Synthetic Album"));
        assert_eq!(readback.track_number, Some(1));
        assert_eq!(
            payload_hash(&path),
            payload_before,
            "writer changed synthetic audio payload"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
#[ignore = "requires the curated source and ffmpeg; compares disposable synthetic FLAC inputs"]
async fn native_synthetic_flac_lookup_equivalence_uses_production_reader() {
    let corpus = load_corpus();
    let source_root = fs::canonicalize(evaluation_source_root(&corpus.source_root))
        .expect("evaluation source root exists");
    let wanted = [
        "Relapse (With Bonus)",
        "Only Time-The Collection",
        "The Very Best Of Enya (Deluxe Edition) (Digibook)",
        "Wild Child",
        "WAV 单曲117首",
        "Hotel California (40th Anniversary Expanded Edition)",
    ];
    let cases = wanted
        .iter()
        .map(|needle| {
            corpus
                .cases
                .iter()
                .find(|case| case.source_relative_folder.contains(needle))
                .unwrap_or_else(|| panic!("corpus is missing equivalence case {needle}"))
        })
        .collect::<Vec<_>>();
    let root = PathBuf::from("/private/tmp").join(format!(
        "soundrobe-auto-tag-eval-equivalence-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&root).unwrap();
    let queue = WriteQueue::default();
    let mut equivalence = Vec::new();
    for case in cases {
        let source = source_path(&source_root, &case.source_relative_folder);
        let real = build_lookup_request(&source).unwrap();
        let destination = root.join(&case.case_id).join(&case.source_relative_folder);
        materialize_synthetic_case(&source, &destination, &queue)
            .await
            .unwrap();
        let synthetic = build_lookup_request(&destination).unwrap();
        assert_lookup_requests_equivalent(&real, &synthetic);
        assert_eq!(real.tracks.len(), synthetic.tracks.len());
        let max_duration_delta = real
            .tracks
            .iter()
            .zip(&synthetic.tracks)
            .filter_map(|(left, right)| left.length.zip(right.length))
            .map(|(left, right)| (left - right).abs())
            .fold(0.0_f64, f64::max);

        let relapse = case.source_relative_folder.contains("Relapse (With Bonus)");
        let digibook = case
            .source_relative_folder
            .contains("Very Best Of Enya (Deluxe Edition) (Digibook)");
        if relapse || digibook {
            let fixture = if relapse {
                "../test/fixtures/tauri/relapse-deluxe/release-36441795.json"
            } else {
                "../test/fixtures/tauri/enya-discogs/release-2029801.json"
            };
            let candidate = if relapse {
                serde_json::from_str::<AlbumCandidate>(
                    &fs::read_to_string(fixture_path(
                        "../test/fixtures/tauri/relapse-deluxe/candidate-36441795.json",
                    ))
                    .unwrap(),
                )
                .unwrap()
            } else {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let base = format!("http://{}", listener.local_addr().unwrap());
                let body = fs::read_to_string(fixture_path(fixture)).unwrap();
                let server = thread::spawn(move || {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = [0_u8; 4096];
                    assert!(stream.read(&mut request).unwrap() > 0);
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                });
                let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
                let provider = client.release_metadata_result("2029801").await.unwrap();
                server.join().unwrap();
                discogs_candidate(provider)
            };
            let real_candidate = select_deterministically(&real, vec![candidate.clone()]);
            let synthetic_candidate = select_deterministically(&synthetic, vec![candidate.clone()]);
            assert_eq!(
                real_candidate.as_ref().map(provider_candidate_id),
                synthetic_candidate.as_ref().map(provider_candidate_id)
            );
            let real_evidence = selected_track_match_diagnostic(&real, &candidate);
            let synthetic_evidence = selected_track_match_diagnostic(&synthetic, &candidate);
            assert_eq!(real_evidence["evidence"], synthetic_evidence["evidence"]);
            assert_eq!(
                real_evidence["remoteIndices"],
                synthetic_evidence["remoteIndices"]
            );
            assert_eq!(
                real_evidence["isFullOrderedMatch"],
                synthetic_evidence["isFullOrderedMatch"]
            );
            equivalence.push(json!({
                "caseId": case.case_id,
                "sourceRelativeFolder": case.source_relative_folder,
                "trackCount": real.tracks.len(),
                "maxDurationDeltaSeconds": max_duration_delta,
                "selectedIdentityReal": real_candidate.as_ref().map(provider_candidate_id),
                "selectedIdentitySynthetic": synthetic_candidate.as_ref().map(provider_candidate_id),
                "evidenceEqual": real_evidence["evidence"] == synthetic_evidence["evidence"],
                "remoteIndicesEqual": real_evidence["remoteIndices"] == synthetic_evidence["remoteIndices"],
                "orderedMatchEqual": real_evidence["isFullOrderedMatch"] == synthetic_evidence["isFullOrderedMatch"],
            }));
        } else {
            equivalence.push(json!({
                "caseId": case.case_id,
                "sourceRelativeFolder": case.source_relative_folder,
                "trackCount": real.tracks.len(),
                "maxDurationDeltaSeconds": max_duration_delta,
                "requestEqual": true,
            }));
        }
        fs::remove_dir_all(root.join(&case.case_id)).unwrap();
    }
    if let Ok(path) = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_EQUIVALENCE_ARTIFACT") {
        fs::write(
            path,
            serde_json::to_vec_pretty(&json!({
                "mediaMode": "synthetic_flac",
                "source": "production reader over curated originals",
                "cases": equivalence,
                "allLookupRequestsEquivalent": true,
            }))
            .unwrap(),
        )
        .unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

/// Opt-in native replay over a filtered corpus. The test is ignored so normal
/// CI never depends on credentials, provider availability, or user media.
#[tokio::test]
#[ignore = "requires explicit corpus source, credentials, and live providers"]
async fn live_auto_tag_eval() {
    Box::pin(run_auto_tag_eval(None, None)).await;
}

#[tokio::test]
#[ignore = "explicit paired cold mock replay on disposable generated inputs only"]
async fn paired_cold_mock_auto_tag_eval() {
    let base = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_MOCK_URL").expect("loopback mock required");
    offline_eval_providers(&base).expect("strict loopback providers required");
    let arm = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_ARM").expect("explicit arm required");
    assert!(matches!(arm.as_str(), "disabled" | "assistance"));
    Box::pin(run_auto_tag_eval(None, Some(&arm))).await;
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "explicit durable mock session on disposable generated inputs only"]
async fn durable_cold_mock_auto_tag_eval() {
    // Keep model/transport/project TRACE inside the unchanged shared log cap;
    // repetitive FLAC block diagnostics are not model privacy witnesses.
    // stderr is captured by the admitted driver sink, never a home log file.
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::new("trace,lofty=info"))
        .with_writer(std::io::stderr)
        .try_init()
        .expect("isolated evaluation tracing");
    tracing::info!("mock_coordinator_privacy_trace_active");
    use crate::infra::mock_run_authority::{Command, Evaluation, Stage};
    let descriptor =
        PathBuf::from(std::env::var("SOUNDROBE_MOCK_EVALUATION").expect("explicit mock session"));
    let context = Evaluation::read(&descriptor).expect("invalid mock session");
    let base = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_MOCK_URL").unwrap();
    assert_eq!(
        base.trim_end_matches('/'),
        context.gateway.trim_end_matches('/')
    );
    offline_eval_providers(&base).unwrap();
    let lease = context
        .client
        .lease("native")
        .expect("native liveness admission denied");
    crate::infra::mock_run_authority::storage::attach_from_env()
        .expect("native storage admission denied");
    let attached = context
        .client
        .command(Command::Attach {
            executable_sha256: format!(
                "{:x}",
                Sha256::digest(fs::read(std::env::current_exe().unwrap()).unwrap())
            ),
            preparation_sha256: context
                .preparation
                .as_ref()
                .map(|_| format!("{:x}", Sha256::digest(context.preparation_bytes().unwrap()))),
        })
        .expect("native attachment denied");
    assert_eq!(attached["job"], context.job);
    assert_eq!(
        attached["stage"],
        serde_json::to_value(context.stage).unwrap()
    );
    let arm = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_ARM").unwrap();
    assert!(matches!(arm.as_str(), "disabled" | "assistance"));
    context
        .scope(async {
            Box::pin(run_auto_tag_eval(None, Some(&arm))).await;
            if context.stage == Stage::Execution {
                let output =
                    PathBuf::from(std::env::var("SOUNDROBE_AUTO_TAG_EVAL_ARTIFACT_DIR").unwrap());
                context
                    .client
                    .command(Command::Finish {
                        observation_sha256: format!(
                            "{:x}",
                            Sha256::digest(fs::read(output.join("cold.jsonl")).unwrap())
                        ),
                    })
                    .expect("mock completion denied");
            }
        })
        .await;
    lease.release().expect("native quiescence unknown");
}

/// Separate opt-in preparation path. It cannot activate external models/providers.
#[tokio::test]
#[ignore = "requires a frozen mock manifest and separate one-shot mock approval"]
async fn bounded_mock_auto_tag_eval() {
    let base = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_MOCK_URL").expect("mock endpoint required");
    offline_eval_providers(&base).expect("bounded preparation requires loopback providers");
    assert_eq!(
        std::env::var("SOUNDROBE_AUTO_TAG_EVAL_ASSISTANCE").as_deref(),
        Ok("scripted")
    );
    let path = std::env::var("SOUNDROBE_BOUNDED_EVAL_MANIFEST").expect("manifest required");
    let approval = std::env::var("SOUNDROBE_BOUNDED_EVAL_APPROVED_SHA256")
        .expect("separate mock approval required");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let claims = root.join(".amp/in/bounded-eval-mock-claims");
    fs::create_dir_all(&claims).expect("create retained mock claims");
    let sampled_at = Instant::now();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let budget = crate::infra::bounded_eval::Budget::prepare(
        &fs::read(path).expect("read frozen mock manifest"),
        &approval,
        root,
        &claims,
        (now, sampled_at.into()),
    )
    .expect("bounded mock admission denied");
    budget
        .verify_provider_base(&base)
        .expect("provider origin not approved");
    Box::pin(run_auto_tag_eval(Some(budget), None)).await;
}

async fn run_auto_tag_eval(
    budget: Option<crate::infra::bounded_eval::Budget>,
    paired_arm: Option<&str>,
) {
    use crate::infra::mock_run_authority::{Command as MockCommand, Evaluation, Stage};
    let durable = Evaluation::current();
    let frozen_preparation = durable
        .as_ref()
        .filter(|d| d.stage == Stage::Execution)
        .map(|d| serde_json::from_slice::<Value>(d.preparation_bytes().unwrap()).unwrap());
    let corpus_path = PathBuf::from(
        std::env::var("SOUNDROBE_AUTO_TAG_EVAL_CORPUS")
            .expect("SOUNDROBE_AUTO_TAG_EVAL_CORPUS required"),
    );
    let artifact_dir = PathBuf::from(
        std::env::var("SOUNDROBE_AUTO_TAG_EVAL_ARTIFACT_DIR")
            .expect("SOUNDROBE_AUTO_TAG_EVAL_ARTIFACT_DIR required"),
    );
    let run_id = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_RUN_ID")
        .unwrap_or_else(|_| format!("native-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&artifact_dir).expect("create evaluation artifact directory");
    let expectations_path = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_EXPECTATIONS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| fixture_path(EXPECTATIONS_RELATIVE));
    if let Some(budget) = &budget {
        for (key, path) in [
            ("input", corpus_path.clone()),
            ("expectations", expectations_path.clone()),
            (
                "source",
                Path::new(env!("CARGO_MANIFEST_DIR")).join("src/commands/auto_tag.rs"),
            ),
            (
                "executable",
                std::env::current_exe().expect("native executable"),
            ),
        ] {
            budget
                .verify_consumed(key, &path)
                .expect("consumed input not approved");
        }
    }
    let corpus_bytes = if let Some(budget) = &budget {
        budget
            .read_consumed("input", &corpus_path)
            .expect("approved corpus bytes")
    } else {
        fs::read(&corpus_path).expect("read evaluation corpus")
    };
    let mut corpus: EvalCorpus =
        serde_json::from_slice(&corpus_bytes).expect("parse evaluation corpus");
    if let Some(budget) = &budget {
        let bytes = budget
            .read_consumed("expectations", &expectations_path)
            .expect("approved expectations bytes");
        apply_reviewed_expectations(
            &mut corpus,
            serde_json::from_slice(&bytes).expect("parse approved expectations"),
        );
    } else {
        overlay_reviewed_expectations(&mut corpus, &expectations_path);
    }
    let source_root = fs::canonicalize(evaluation_source_root(&corpus.source_root))
        .expect("evaluation source root exists");
    if paired_arm.is_some() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert!(
            source_root.starts_with(checkout.join(".amp/in/eval-dummies")),
            "paired input must be generated disposable media"
        );
        assert!(
            fs::canonicalize(&artifact_dir)
                .unwrap()
                .starts_with(checkout.join(".amp/in/artifacts")),
            "paired output must remain local evidence"
        );
    }
    if let Some(budget) = &budget {
        budget
            .verify_source_root(&source_root)
            .expect("source media root not approved");
    }
    let artist_filter = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_ARTISTS")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect::<BTreeSet<_>>()
        });
    let case_filter = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_CASES")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect::<BTreeSet<_>>()
        });
    let profile = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_PROFILE")
        .unwrap_or_else(|_| PROFILE_DISCOVERY.to_string());
    assert!(
        matches!(
            profile.as_str(),
            PROFILE_DISCOVERY | PROFILE_ASSISTED | PROFILE_RECOVERY
        ),
        "unknown evaluation profile {profile}"
    );
    let selected = corpus
        .cases
        .iter()
        .filter(|case| {
            artist_filter
                .as_ref()
                .is_none_or(|values| values.contains(case.artist.as_str()))
        })
        .filter(|case| {
            case_filter
                .as_ref()
                .is_none_or(|values| values.contains(case.case_id.as_str()))
        })
        .collect::<Vec<_>>();
    assert!(!selected.is_empty(), "filters selected no evaluation cases");
    if let Some(arm) = paired_arm {
        assert_eq!(selected.len(), 1, "one cold arm per isolated invocation");
        let case = selected[0];
        if let Some(context) = &durable {
            let short = match case.case_id.as_str() {
                "036e0a00e45b" => "crowd",
                "54e7923a3000" => "billie",
                "f7756354af37" => "enya",
                _ => panic!("unsupported mock job"),
            };
            assert_eq!(context.job, format!("{arm}-{short}"));
        }
        assert!(
            matches!(
                (case.case_id.as_str(), profile.as_str()),
                ("036e0a00e45b" | "54e7923a3000", PROFILE_RECOVERY)
                    | ("f7756354af37", PROFILE_DISCOVERY)
            ),
            "unsupported paired case/profile"
        );
        assert_eq!(
            std::env::var("SOUNDROBE_AUTO_TAG_EVAL_ASSISTANCE").as_deref(),
            Ok(if arm == "assistance" && case.case_id == "036e0a00e45b" {
                "scripted"
            } else {
                "disabled"
            })
        );
    }
    if let Some(budget) = &budget {
        let mut jobs = Vec::new();
        for phase in ["cold", "warm"] {
            for case in &selected {
                jobs.push(format!("{}/{profile}/{phase}", case.case_id));
            }
        }
        budget
            .verify_jobs(&jobs)
            .expect("selected jobs not approved");
    }
    let mock_url = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_MOCK_URL").ok();
    let safety_input = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_SAFETY_INPUT")
        .ok()
        .map(|path| {
            assert_eq!(selected.len(), 1, "safety inputs require one physical case");
            let bytes = if let Some(budget) = &budget {
                budget
                    .read_consumed("safetyInput", Path::new(&path))
                    .expect("approved safety input")
            } else {
                fs::read(path).expect("read safety input")
            };
            let input: EvalSafetyInput =
                serde_json::from_slice(&bytes).expect("parse safety input");
            input
                .validate_endpoint(mock_url.as_deref())
                .expect("invalid safety endpoint");
            input
        })
        .unwrap_or_default();
    let mut config = if mock_url.is_some() {
        load_from("", &crate::state::config::EnvMap::new())
    } else {
        let config_path = dirs::home_dir()
            .expect("home directory")
            .join(".soundrobe/config.yaml");
        load_from(
            &fs::read_to_string(config_path).expect("read Soundrobe config"),
            &ProcessEnv,
        )
    };
    assert!(
        mock_url.is_some()
            || config
                .discogs_token
                .as_ref()
                .is_some_and(|token| !token.trim().is_empty()),
        "Discogs token required for live evaluation"
    );
    let assistance = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_ASSISTANCE").ok();
    configure_eval_assistance(&mut config, mock_url.as_deref(), assistance.as_deref())
        .expect("invalid evaluation assistance mode");
    let assisted_review_export = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_PAIRED_ASSISTED_REVIEW")
        .as_deref()
        == Ok("1");
    if assisted_review_export {
        assert!(paired_arm.is_none(), "review export uses the generic evaluator path");
        assert!(mock_url.is_some(), "review export requires loopback providers");
        assert_eq!(assistance.as_deref(), Some("scripted"),
            "review export requires offline scripted assistance");
    }
    if durable.is_some() {
        // Capability/configuration is not a credential. Only the broker's
        // injected mock supplier can produce one after signed consumption.
        config.llm_api_key = None;
        if let Some(plan) = durable
            .as_ref()
            .and_then(|context| context.model_rehearsal.as_ref())
        {
            config.llm_model = Some(plan.model.clone());
        }
    }
    let trace_donors = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_DONOR_TRACE").as_deref() == Ok("1");
    if trace_donors {
        offline_eval_providers(
            mock_url
                .as_deref()
                .expect("donor probes require offline fixtures"),
        )
        .expect("donor probes require a loopback endpoint");
    }
    config.remote_lookup_enabled = Some(true);
    config.discogs_enabled = Some(true);
    config.lyrics_download_enabled = Some(false);
    let temp_root = if let Some(context) = &durable {
        context.retained_root.clone()
    } else if paired_arm.is_some() {
        artifact_dir.join("retained-native")
    } else {
        PathBuf::from("/private/tmp")
            .join(format!("soundrobe-auto-tag-eval-{}", uuid::Uuid::new_v4()))
    };
    if paired_arm.is_some() && frozen_preparation.is_none() {
        assert!(
            !temp_root.exists(),
            "retained paired media cannot be reused"
        );
    }
    fs::create_dir_all(&temp_root).expect("create evaluation temp root");
    let store_root = if durable.is_some() {
        temp_root.join(if frozen_preparation.is_some() {
            "execution-stores"
        } else {
            "setup-stores"
        })
    } else {
        temp_root.clone()
    };
    if durable.is_some() {
        assert!(!store_root.exists(), "stores cannot be reused");
        fs::create_dir(&store_root).unwrap();
    }
    let cache_path = store_root.join("cache.db");
    let cache = CacheState::new(store_root.clone());
    assert!(cache.initialize(Some(cache_path.to_str().unwrap())));
    let providers = if let Some(base) = &mock_url {
        config.discogs_token = None;
        offline_eval_providers(base).expect("invalid offline provider service URL")
    } else {
        ProviderState::new()
    };
    if let Some(budget) = &budget {
        let inventory = budget
            .read_inventory()
            .await
            .expect("read bounded provider inventory");
        budget
            .verify_fixture_records(&inventory)
            .expect("provider inventory not approved");
    }
    let queue = WriteQueue::default();
    let alias_file = store_root.join("aliases.json");
    let worker_root = store_root.join("worker");
    let worker = crate::state::worker::WorkerStore::new_in(worker_root.clone());
    assert!(worker.initialize());
    let review_store = (paired_arm.is_some() || assisted_review_export).then(|| {
        crate::commands::auto_tag_review::ReviewStore::new_with_worker(worker.clone())
            .expect("paired review store must share the durable worker database")
    });
    let mut records = Vec::new();
    let source_hashes_before = selected
        .iter()
        .map(|case| {
            let source = source_path(&source_root, &case.source_relative_folder);
            (case.case_id.clone(), frozen_source_hash_map(case, &source))
        })
        .collect::<BTreeMap<_, _>>();
    fs::write(
        artifact_dir.join("source-hashes-before.json"),
        serde_json::to_vec_pretty(&source_hashes_before).unwrap(),
    )
    .unwrap();
    let run_started = Instant::now();
    let phases: &[&str] = if paired_arm.is_some() {
        &["cold"]
    } else {
        &["cold", "warm"]
    };
    for &phase in phases {
        for case in &selected {
            assert!(
                run_started.elapsed() <= RUN_TIMEOUT,
                "native evaluation exceeded eight-hour bound"
            );
            let source = source_path(&source_root, &case.source_relative_folder);
            verify_frozen_case(
                case,
                &source,
                source_hashes_before
                    .get(&case.case_id)
                    .expect("source hash snapshot missing"),
            );
            let destination = temp_root
                .join("media")
                .join(phase)
                .join(&case.case_id)
                .join(safe_relative_folder(&case.source_relative_folder));
            let synthetic = if let Some(preparation) = &frozen_preparation {
                assert!(destination.is_dir(), "frozen physical folder missing");
                serde_json::from_value::<SyntheticMaterialization>(
                    preparation["materialization"].clone(),
                )
                .unwrap()
            } else {
                materialize_synthetic_case(&source, &destination, &queue)
                    .await
                    .expect("materialize synthetic FLAC evaluation folder")
            };
            let copied_before = if let Some(preparation) = &frozen_preparation {
                serde_json::from_value(preparation["copiedBeforeProfile"].clone()).unwrap()
            } else {
                hash_map(&destination)
            };
            assert_eq!(copied_before.len(), synthetic.track_count);
            if frozen_preparation.is_none() {
                apply_profile(&destination, &profile, &queue)
                    .await
                    .expect("apply evaluation input profile");
                safety_input
                    .apply(&destination, &queue)
                    .await
                    .expect("apply disposable safety input");
            }
            let preflight = build_lookup_request(&destination).expect("build clean lookup request");
            assert!(
                destination
                    .components()
                    .any(|component| component.as_os_str() == case.artist.as_str()),
                "copy hierarchy lost the artist folder component"
            );
            // Codec-only folders can legitimately produce no parsed hints.
            assert!(
                destination.ends_with(safe_relative_folder(&case.source_relative_folder)),
                "copy hierarchy lost the source folder components"
            );
            if preflight.selected_disc_number.is_some() {
                assert!(
                    case.source_relative_folder
                        .rsplit('/')
                        .next()
                        .is_some_and(|folder| {
                            let lower = folder.to_ascii_lowercase();
                            lower.contains("disc") || lower.contains("cd")
                        }),
                    "disc hint was inferred from an unexpected source folder"
                );
            }
            if profile != PROFILE_RECOVERY {
                assert!(
                    provider_ids_cleared(&preflight),
                    "discovery profile retained provider IDs"
                );
            }
            let baseline = hash_map(&destination);
            let baseline_tracks = crate::commands::tracks::read_album(&destination)
                .unwrap()
                .tracks;
            // Freeze a portable projection of actual profile-visible prewrite data.
            // Only the disposable root is omitted; filenames and all tag values remain.
            let profile_input_json = serde_json::to_string(&json!({
                "hashes": baseline,
                "tracks": portable_reader_tracks(&destination, serde_json::to_value(&baseline_tracks).unwrap()).unwrap()
            })).unwrap();
            let profile_input_hash = format!("{:x}", Sha256::digest(profile_input_json.as_bytes()));
            let paired = if let Some(preparation) = &frozen_preparation {
                assert_eq!(
                    preparation["fieldObservations"]["inputSha256"], profile_input_hash,
                    "frozen profile drift"
                );
                let physical = collect_audio_files(&destination)
                    .iter()
                    .map(|file| RecordingSource::capture(Path::new(file)).unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(
                    preparation["physicalSources"],
                    serde_json::to_value(physical).unwrap(),
                    "frozen physical binding drift"
                );
                Some(
                    crate::infra::bounded_eval::PairedMock::restore(
                        &preparation["plan"],
                        &format!(
                            "{}/model",
                            mock_url.as_deref().unwrap().trim_end_matches('/')
                        ),
                        paired_arm == Some("assistance") && case.case_id == "036e0a00e45b",
                    )
                    .expect("invalid frozen replay"),
                )
            } else if let Some(arm) = paired_arm {
                let base = mock_url.as_deref().expect("paired requires mock URL");
                let plan = crate::infra::bounded_eval::PairedMock::preparation(
                    &format!("{}/model", base.trim_end_matches('/')),
                    arm == "assistance" && case.case_id == "036e0a00e45b",
                )
                .unwrap();
                let prep_root = temp_root.join("preparation");
                fs::create_dir_all(&prep_root).unwrap();
                let prep_cache = CacheState::new(prep_root.clone());
                assert!(prep_cache.initialize(Some(prep_root.join("cache.db").to_str().unwrap())));
                let prep_providers = offline_eval_providers(base).unwrap();
                let prep_alias = prep_root.join("aliases.json");
                let physical = collect_audio_files(&destination)
                    .iter()
                    .map(|file| RecordingSource::capture(Path::new(file)).unwrap())
                    .collect::<Vec<_>>();
                if let Some(context) = &durable {
                    context
                        .client
                        .command(MockCommand::SealInputs)
                        .expect("seal preparation inputs");
                }
                let preparation = plan
                    .run(async {
                        let result = tokio::time::timeout(
                            Duration::from_secs(300),
                            resolve_and_apply_album_with_review_intent(
                                &destination,
                                &config,
                                AutoTagServices {
                                    providers: &prep_providers,
                                    cache: &prep_cache,
                                    queue: &queue,
                                    alias_file: &prep_alias,
                                },
                                &AtomicBool::new(false),
                                None,
                                |_| Ok(()),
                                |_, _| {},
                                |_, _, _| {},
                            ),
                        )
                        .await;
                        if plan.observations()["variant"] == "hold" {
                            let value = result
                                .as_ref()
                                .expect("preparation timeout")
                                .as_ref()
                                .expect("preparation hold failed");
                            crate::infra::bounded_eval::paired_event(
                                json!({"kind":"hold", "reason":value.reason_code,
                            "outcome":value.outcome, "providerAttempts":value.provider_attempts}),
                            )
                            .unwrap();
                        }
                        result
                    })
                    .await;
                plan.complete().expect("valid plan-only preparation");
                preparation
                    .expect("preparation timed out")
                    .expect("preparation resolution failed");
                assert_eq!(hash_map(&destination), baseline, "preparation wrote media");
                assert_eq!(
                    physical,
                    collect_audio_files(&destination)
                        .iter()
                        .map(|file| RecordingSource::capture(Path::new(file)).unwrap())
                        .collect::<Vec<_>>(),
                    "preparation rebound media"
                );
                assert!(
                    !alias_file.exists(),
                    "preparation contaminated execution aliases"
                );
                let execution_cache_before = cache_counts(&cache_path);
                let mut portable = serde_json::to_value(&preflight).unwrap();
                portable["path"] = json!(".");
                fs::write(artifact_dir.join("preparation.json"), serde_json::to_vec_pretty(&json!({
                    "arm":arm,"caseId":case.case_id,"profile":profile,"phase":"cold",
                    "sourceRelativeFolder":case.source_relative_folder,"providerMode":"offline_fixtures",
                    "fieldObservations":{"inputJson":profile_input_json,"inputSha256":profile_input_hash,
                        "sourceRoot":source_root.strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()).unwrap(),
                        "requestJson":portable.to_string()},
                    "physicalSources":physical,"plan":plan.observations(),"executionCacheBefore":execution_cache_before,
                    "materialization":synthetic,"copiedBeforeProfile":copied_before,
                    "preparationCacheAfter":cache_counts(&prep_root.join("cache.db")),"separateStores":true,
                    "ancillaryPolicy":"excluded before dispatch in both arms", "liveAuthority":false
                })).unwrap()).unwrap();
                if let Some(context) = &durable {
                    let requests = plan.observations()["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|e| e["kind"] == "request")
                        .cloned()
                        .collect::<Vec<_>>();
                    assert!(requests.len() <= 1);
                    context
                        .client
                        .command(MockCommand::Prepared {
                            preparation_sha256: format!(
                                "{:x}",
                                Sha256::digest(
                                    fs::read(artifact_dir.join("preparation.json")).unwrap()
                                )
                            ),
                            request_sha256: requests.first().map(|e| {
                                format!("{:x}", Sha256::digest(e["body"].to_string().as_bytes()))
                            }),
                        })
                        .expect("durable preparation denied");
                    return;
                }
                Some(plan.replay())
            } else {
                None
            };
            let budget_job = format!("{}/{profile}/{phase}", case.case_id);
            let admission_error = budget
                .as_ref()
                .and_then(|budget| budget.validate_job(&budget_job, &profile_input_hash).err());
            let original_primary_fields =
                trace_donors.then(|| evidence::capture_primary_fields(&baseline_tracks));
            let cache_before = cache_counts(&cache_path);
            let started = Instant::now();
            let cancelled = AtomicBool::new(false);
            let progress_events = RefCell::new(Vec::<Value>::new());
            let report_events = RefCell::new(Vec::<Value>::new());
            let attempt_id = format!("{phase}-{}", case.case_id);
            worker
                .enqueue(std::slice::from_ref(&destination), "manual")
                .unwrap();
            worker.mark_running(&destination, &attempt_id).unwrap();
            let resolver = tokio::time::timeout(
                PER_FOLDER_TIMEOUT,
                resolve_and_apply_album_with_review_intent(
                    &destination,
                    &config,
                    AutoTagServices {
                        providers: &providers,
                        cache: &cache,
                        queue: &queue,
                        alias_file: &alias_file,
                    },
                    &cancelled,
                    None,
                    |_| {
                        crate::infra::bounded_eval::health().map_err(ApiError::Message)?;
                        worker
                            .record_review_flag(&destination, "tagging_review", &attempt_id)
                            .map_err(ApiError::Message)
                    },
                    |progress, message| {
                        progress_events
                            .borrow_mut()
                            .push(json!({"progress": progress, "message": message}));
                    },
                    |kind, message, data| {
                        if safety_input.cancel_after_genre
                            && genre_applied_report(&message, data.as_ref())
                        {
                            cancelled.store(true, Ordering::Release);
                        }
                        report_events
                            .borrow_mut()
                            .push(json!({"kind": kind, "message": message, "data": data}));
                    },
                ),
            );
            let result = Box::pin(async {
                if let Some(review_store) = &review_store {
                    let journal = review_store
                        .begin(&attempt_id, &destination)
                        .expect("open persistent assisted review journal");
                    let result = crate::commands::auto_tag_review::ACTIVE_REVIEW
                        .scope(journal, resolver)
                        .await;
                    let review_outcome = match &result {
                        Ok(Ok(value)) if value.outcome == AutoTagOutcome::Applied => "applied",
                        Ok(Ok(_)) => "needs_review",
                        Ok(Err(_)) => "resolver_error",
                        Err(_) => "timeout",
                    };
                    review_store
                        .finish(&attempt_id, review_outcome, json!({}))
                        .expect("finish persistent assisted review journal");
                    result
                } else {
                    resolver.await
                }
            });
            let execution = async {
                if trace_donors {
                    DONOR_TRACE
                        .scope(RefCell::new(Vec::new()), async {
                            let result = result.await;
                            if result.is_err() || cancelled.load(Ordering::Acquire) {
                                crate::infra::bounded_eval::deny("resolver cancelled or timed out");
                            }
                            (result, DONOR_TRACE.with(|rows| rows.take()))
                        })
                        .await
                } else {
                    let result = result.await;
                    if result.is_err() || cancelled.load(Ordering::Acquire) {
                        crate::infra::bounded_eval::deny("resolver cancelled or timed out");
                    }
                    (result, Vec::new())
                }
            };
            let (result, donor_trace) = if let Some(error) = &admission_error {
                drop(execution);
                (Ok(Err(ApiError::Message(error.clone()))), Vec::new())
            } else if let Some(budget) = &budget {
                budget
                    .run(&budget_job, &profile_input_hash, execution)
                    .await
            } else if let Some(paired) = &paired {
                paired.run(execution).await
            } else {
                execution.await
            };
            if let Some(paired) = &paired {
                if paired.observations()["variant"] == "hold" {
                    if let Ok(Ok(value)) = &result {
                        paired
                            .run(async {
                                crate::infra::bounded_eval::paired_event(
                                    json!({"kind":"hold", "reason":value.reason_code,
                            "outcome":value.outcome,"providerAttempts":value.provider_attempts}),
                                )
                            })
                            .await
                            .unwrap();
                    }
                }
                if let Err(error) = paired.complete() {
                    fs::write(
                        artifact_dir.join("paired-failure.json"),
                        serde_json::to_vec_pretty(&paired.observations()).unwrap(),
                    )
                    .unwrap();
                    panic!("{error}");
                }
            }
            let elapsed_ms = started.elapsed().as_millis();
            let (outcome, error, native, resolver_error, timed_out) = match result {
                Ok(Ok(value)) => (
                    if value.outcome == AutoTagOutcome::Applied {
                        "applied"
                    } else {
                        "needs_review"
                    },
                    None,
                    Some(value),
                    false,
                    false,
                ),
                Ok(Err(error)) => (
                    if admission_error.is_some() {
                        "admission_denied"
                    } else {
                        "resolver_error"
                    },
                    Some(error.to_string()),
                    None,
                    true,
                    false,
                ),
                Err(_) => (
                    "timeout",
                    Some("per-folder timeout".into()),
                    None,
                    false,
                    true,
                ),
            };
            assert!(
                !queue.is_active(),
                "evaluation left queued media work active after resolver completion"
            );
            let after = hash_map(&destination);
            let payload_unchanged = after.len() == baseline.len()
                && baseline.iter().all(|(path, before)| {
                    after
                        .get(path)
                        .and_then(|value| value.get("payloadSha256"))
                        .zip(before.get("payloadSha256"))
                        .is_some_and(|(left, right)| left == right)
                });
            let readback =
                if outcome == "applied" || native.as_ref().is_some_and(|value| value.written > 0) {
                    readback_matches(&destination, native.as_ref(), &baseline_tracks)
                } else {
                    native.as_ref().is_none_or(|value| value.written == 0) && after == baseline
                };
            let classification = native_classification(
                case,
                native.as_ref(),
                resolver_error,
                timed_out,
                payload_unchanged && readback,
            );
            let selected_evidence = selected_track_evidence(native.as_ref());
            let evidence = worker_review_projection(native.as_ref(), outcome, error.as_deref());
            worker
                .finish_with_evidence(
                    &destination,
                    &attempt_id,
                    if outcome == "applied" {
                        "completed"
                    } else {
                        outcome
                    },
                    native
                        .as_ref()
                        .and_then(|value| value.reason_code.as_deref()),
                    None,
                    &evidence,
                )
                .unwrap();
            let reopened = crate::state::worker::WorkerStore::new_in(worker_root.clone());
            assert!(reopened.initialize());
            let review_pending = reopened
                .unreviewed_review_paths()
                .unwrap()
                .contains(&destination);
            let actionable_review = reopened
                .actionable_reviews()
                .unwrap()
                .iter()
                .any(|review| review.path == destination);
            let field_obligations = collect_audio_files(&destination)
                .iter()
                .map(|path| {
                    let path = PathBuf::from(path);
                    reopened
                        .field_review_obligations(&path)
                        .map(|obligations| (path, obligations))
                        .unwrap()
                })
                .collect::<Vec<_>>();
            if let Some(assisted) = native
                .as_ref()
                .and_then(|value| value.candidate.as_ref())
                .and_then(|candidate| candidate.assisted_genre.as_ref())
                .filter(|assisted| assisted.source_observation.is_some())
            {
                let after_tracks = crate::commands::tracks::read_album(&destination).unwrap().tracks;
                for ((path, obligations), before) in field_obligations.iter().zip(&baseline_tracks) {
                    let after = after_tracks
                        .iter()
                        .find(|track| track.path == path.to_string_lossy())
                        .expect("paired field readback contains each physical file");
                    let was_empty = before.genre.as_deref().is_none_or(|value| value.trim().is_empty());
                    let written = was_empty && after.genre.as_deref() == Some(assisted.value.as_str());
                    let matching = obligations
                        .iter()
                        .filter(|item| item.field == "genre" && item.revision == attempt_id)
                        .collect::<Vec<_>>();
                    assert_eq!(matching.len(), usize::from(written),
                        "reopened per-file genre obligation must track only the assisted write");
                    if written {
                        assert_eq!(matching[0].state, "open");
                        assert_eq!(matching[0].after, json!(assisted.value));
                    }
                }
            }
            let record = sanitise(
                json!({"runId":run_id,"phase":phase,"caseId":case.case_id,"artist":case.artist,"releaseType":case.release_type,"difficulty":case.difficulty,"sourceRelativeFolder":case.source_relative_folder,"outcome":outcome,"classification":classification.as_str(),"error":error,"elapsedMs":elapsed_ms,"native":native,"selectedTrackEvidence":selected_evidence,"progressEvents":progress_events.into_inner(),"reportEvents":report_events.into_inner(),"cacheBefore":cache_before,"cacheAfter":cache_counts(&cache_path),"copiedBeforeProfile":copied_before,"profileBaseline":baseline,"after":after,"payloadUnchanged":payload_unchanged,"readback":readback,"profile":profile,"mediaMode":"synthetic_flac","syntheticTrackCount":synthetic.track_count,"syntheticBytes":synthetic.bytes,"syntheticPeakBytes":synthetic.peak_bytes,"oracleStatus":case.expectation.status}),
            );
            let mut record = record;
            if let Ok(scenario) = std::env::var("SOUNDROBE_AUTO_TAG_EVAL_SCENARIO") {
                record["scenario"] = json!(scenario);
            }
            if paired_arm.is_some() || assisted_review_export {
                record["genreSourceBindingEvidence"] = native
                    .as_ref()
                    .and_then(|result| result.candidate.as_ref())
                    .filter(|candidate| candidate.assisted_genre.as_ref()
                        .is_some_and(|assisted| assisted.source_observation.is_some()))
                    .and_then(|candidate| genre_source_track_binding_evidence(&preflight, candidate))
                    .unwrap_or(Value::Null);
            }
            record["beforeTracks"] = sanitise(serde_json::to_value(&baseline_tracks).unwrap());
            record["persistedEvidence"] = sanitise(
                reopened
                    .evidence(&destination, &attempt_id)
                    .unwrap()
                    .unwrap(),
            );
            record["reviewPendingAfterRestart"] = json!(review_pending);
            record["actionableReviewAfterRestart"] = json!(actionable_review);
            if review_store.is_some() {
                let obligations = field_obligations
                    .iter()
                    .map(|(path, obligations)| (path.to_string_lossy().into_owned(), obligations))
                    .collect::<BTreeMap<_, _>>();
                record["fieldReviewObligationsAfterRestart"] = json!(obligations);
            }
            record["assistanceMode"] = json!(assistance.as_deref().unwrap_or("disabled"));
            if let Some(paired) = &paired {
                record["arm"] = json!(paired_arm);
                record["pairedMock"] = paired.observations();
            }
            record["serviceFailureObserved"] = json!(
                resolver_error
                    || timed_out
                    || cancelled.load(Ordering::Acquire)
                    || native.as_ref().is_some_and(|result| result
                        .provider_attempts
                        .iter()
                        .any(|attempt| attempt.status == ProviderAttemptStatus::Unavailable)
                        || result.diagnostics.iter().any(genre_service_unavailable))
                    || budget
                        .as_ref()
                        .is_some_and(|budget| budget.observations()["stopReason"].is_string())
            );
            if let Some(budget) = &budget {
                record["boundedAssistance"] = budget.observations();
                record["profileInputSha256"] = json!(profile_input_hash);
            }
            let observed = crate::commands::tracks::read_album(&destination)
                .map(|album| serde_json::to_value(album.tracks).unwrap())
                .map_err(|error| error.to_string());
            record["readbackTracks"] =
                sanitise(observed.as_ref().ok().cloned().unwrap_or(Value::Null));
            let mut field_observations = field_readback(&destination, observed);
            field_observations["inputJson"] = json!(profile_input_json);
            field_observations["inputSha256"] = json!(profile_input_hash);
            let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
            field_observations["sourceRoot"] = json!(source_root
                .strip_prefix(checkout)
                .unwrap_or(&source_root)
                .to_str()
                .unwrap());
            let mut portable_request = serde_json::to_value(&preflight).unwrap();
            portable_request["path"] = json!(".");
            field_observations["requestJson"] =
                json!(serde_json::to_string(&portable_request).unwrap());
            record["fieldObservations"] = field_observations;
            record["cancellationRequested"] = json!(cancelled.load(Ordering::Acquire));
            record["providerMode"] = json!(if mock_url.is_some() {
                "offline_fixtures"
            } else {
                "live"
            });
            if trace_donors {
                fs::write(
                    artifact_dir.join(format!("donors-{phase}-{}.json", case.case_id)),
                    serde_json::to_vec_pretty(&donor_trace).unwrap(),
                )
                .unwrap();
                let mut inventory = providers
                    .http()
                    .get(format!(
                        "{}/__fixtures",
                        mock_url.as_deref().unwrap().trim_end_matches('/')
                    ))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap();
                fs::write(
                    artifact_dir.join(format!("evidence-{phase}-{}.json", case.case_id)),
                    serde_json::to_vec_pretty(&json!({
                        "schemaVersion":1, "purpose":"non_authorizing_evidence_only",
                        "profile":profile, "caseId":case.case_id, "phase":phase,
                        "request":preflight, "baselineTracks":baseline_tracks,
                        "baselineHashes":baseline,
                        "compiledPolicySha256":{
                            "track_matcher.rs":format!("{:x}",Sha256::digest(include_bytes!("track_matcher.rs"))),
                            "auto_tag_acoustid.rs":format!("{:x}",Sha256::digest(include_bytes!("auto_tag_acoustid.rs"))),
                            "auto_tag.rs":format!("{:x}",Sha256::digest(include_bytes!("auto_tag.rs"))),
                            "auto_tag_eval.rs":format!("{:x}",Sha256::digest(include_bytes!("auto_tag_eval.rs"))),
                            "auto_tag_evidence.rs":format!("{:x}",Sha256::digest(include_bytes!("auto_tag_evidence.rs")))
                        },
                        "nativeRouteTraces":donor_trace,
                        "candidateIdentityDiagnostics":evidence::identity_observations(&preflight, &baseline_tracks, original_primary_fields.as_deref().unwrap_or_default(), &donor_trace),
                        "positions":preflight.tracks.iter().map(|track| json!({
                            "tagged":track.tagged_track_number,
                            "filenameDerived":track.filename.as_deref().and_then(filename_track_number),
                            "lookupPosition":track.track_number,
                            "fileCountDerivedTotal":track.track_total
                        })).collect::<Vec<_>>(),
                        "guards":evidence::guard_observations(&preflight,&inventory),
                        "attempt":{
                            "closed":true,"closureReason":outcome,"searchComplete":false,
                            "requests":inventory["requests"],"misses":inventory["misses"],
                            "modelRequests":inventory["modelRequests"],
                            "scope":"cumulative isolated-process requests; warm may reuse cold receipts; unobserved pending work is unknown"
                        },
                        "writableDelta":[]
                    })).unwrap(),
                ).unwrap();
                let slim = json!({
                    "scope":"cumulative requests through this phase; parsed candidates may come from the isolated cache",
                    "requests":inventory["requests"].take(),
                    "modelRequests":inventory["modelRequests"].take(),
                    "misses":inventory["misses"].take()
                });
                fs::write(
                    artifact_dir.join(format!("requests-{phase}-{}.json", case.case_id)),
                    serde_json::to_vec_pretty(&slim).unwrap(),
                )
                .unwrap();
            }
            let line = serde_json::to_string(&record).unwrap();
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(artifact_dir.join(format!("{phase}.jsonl")))
                .unwrap()
                .write_all(format!("{line}\n").as_bytes())
                .unwrap();
            records.push(record);
            fs::write(
                artifact_dir.join("checkpoint.json"),
                serde_json::to_vec_pretty(&json!({
                    "runId": run_id,
                    "profile": profile,
                    "mediaMode": "synthetic_flac",
                    "expectedInvocations": selected.len() * 2,
                    "completedInvocations": records.len(),
                    "lastCaseId": case.case_id,
                    "lastPhase": phase,
                }))
                .unwrap(),
            )
            .unwrap();
            if paired_arm.is_none() {
                fs::remove_dir_all(&destination).expect("remove synthetic evaluation media");
            }
        }
    }
    let provider_miss_count = if let Some(base) = mock_url.as_deref() {
        let endpoint = if paired_arm.is_some() {
            "__fixtures/compact"
        } else {
            "__fixtures"
        };
        let mut response = providers
            .http()
            .get(format!("{}/{endpoint}", base.trim_end_matches('/')))
            .send()
            .await
            .expect("read offline provider inventory")
            .error_for_status()
            .expect("offline provider inventory returned an error");
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.unwrap() {
            if paired_arm.is_some() {
                assert!(bytes.len() + chunk.len() <= 8388608, "inventory ceiling");
            }
            bytes.extend_from_slice(&chunk);
        }
        let inventory: Value =
            serde_json::from_slice(&bytes).expect("parse offline provider inventory");
        let miss_count = inventory
            .get("misses")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        fs::write(
            artifact_dir.join("provider-inventory.json"),
            serde_json::to_vec_pretty(&inventory).unwrap(),
        )
        .unwrap();
        miss_count
    } else {
        0
    };
    fs::write(
        artifact_dir.join("results.json"),
        serde_json::to_vec_pretty(&reconcile_results(&records, &corpus, &run_id)).unwrap(),
    )
    .unwrap();
    let source_hashes_after = selected
        .iter()
        .map(|case| {
            (
                case.case_id.clone(),
                frozen_source_hash_map(
                    case,
                    &source_path(&source_root, &case.source_relative_folder),
                ),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        source_hashes_before, source_hashes_after,
        "source media changed during evaluation"
    );
    fs::write(
        artifact_dir.join("source-hashes-after.json"),
        serde_json::to_vec_pretty(&source_hashes_after).unwrap(),
    )
    .unwrap();
    write_report(&artifact_dir.join("report.md"), &records, &corpus, &run_id);
    let run_status = if provider_miss_count == 0 {
        "passed"
    } else {
        "incomplete"
    };
    fs::write(
        artifact_dir.join("command.log"),
        format!(
            "status={run_status}\nrun_id={run_id}\nprofile={profile}\nmedia_mode=synthetic_flac\nselected_cases={}\nphases={}\nper_folder_timeout_seconds={}\nprovider_misses={provider_miss_count}\nnative_test_passed=1\nnative_test_failed=0\nnative_test_ignored=0\ncommand=cargo test --manifest-path src-tauri/Cargo.toml --lib {} -- --ignored --nocapture\n",
            selected.len(),
            phases.len(),
            PER_FOLDER_TIMEOUT.as_secs()
            ,if paired_arm.is_some() { "paired_cold_mock_auto_tag_eval" } else { "live_auto_tag_eval" }
        ),
    )
    .unwrap();
    if paired_arm.is_none() {
        fs::remove_dir_all(&temp_root).expect("remove temporary evaluation media");
    }
}

fn genre_applied_report(message: &str, data: Option<&Value>) -> bool {
    data.is_some_and(|d| d["code"] == "genre_assisted")
        || message.starts_with("Genre inferred by LLM:")
}
fn genre_service_unavailable(diagnostic: &Value) -> bool {
    diagnostic["stage"] == "genre"
        && (diagnostic["reason"].is_string() || diagnostic["code"] == "genre_unavailable")
}
#[tokio::test]
async fn mock_privacy_codes_keep_cancel_and_failure_controls() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../.amp/in/artifacts/mock-transport-20261113")
        .join(format!("report-canary-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let log_path = root.join("tracing.log");
    let log = std::fs::File::create(&log_path).unwrap();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || log.try_clone().unwrap())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    tracing::info!("privacy_report_control_entered");
    let scope =
        crate::infra::bounded_eval::PairedMock::preparation("http://127.0.0.1:1234/model", true)
            .unwrap();
    scope
        .run(async {
            let cancelled = AtomicBool::new(false);
            let mut diagnostics = Vec::new();
            let mut reports = Vec::new();
            report_genre_fill(
                Some(GenreFillOutcome::Applied("ACCEPTED_CANARY".into())),
                &mut diagnostics,
                &mut |_, message, data| {
                    if genre_applied_report(&message, data.as_ref()) {
                        cancelled.store(true, Ordering::Release);
                    }
                    reports.push(json!([message, data]));
                },
            );
            assert!(
                cancelled.load(Ordering::Acquire),
                "typed applied event failed to trigger the actual cancellation predicate"
            );
            assert!(!diagnostics.iter().any(genre_service_unavailable));
            report_genre_fill(
                Some(GenreFillOutcome::Rejected {
                    genre: Some("REJECTED_CANARY".into()),
                    confidence: Some(0.59),
                }),
                &mut diagnostics,
                &mut |_, message, data| reports.push(json!([message, data])),
            );
            assert!(!diagnostics.iter().any(genre_service_unavailable));
            report_genre_fill(
                Some(GenreFillOutcome::Failed("REMOTE_ERROR_CANARY".into())),
                &mut diagnostics,
                &mut |_, message, data| reports.push(json!([message, data])),
            );
            assert!(
                diagnostics.iter().any(genre_service_unavailable),
                "typed service failure was lost"
            );
            assert!(!json!([reports, diagnostics]).to_string().contains("CANARY"));
        })
        .await;
    let log = fs::read_to_string(log_path).unwrap();
    assert!(log.contains("privacy_report_control_entered"));
    assert!(!log.contains("CANARY"));
}

fn worker_review_projection(
    native: Option<&AutoTagRunResult>,
    outcome: &str,
    _error: Option<&str>,
) -> Value {
    // This named sink is explicitly value-bearing, but not an arbitrary native
    // result/report dump. Project before SQLite/WAL serialization, not on export.
    match native {
        Some(result) => {
            let mut evidence = json!({"outcome":result.outcome,"authority":result.authority,
                "coreReceipts":result.core_receipts,"completionBasis":result.completion_basis,"written":result.written,
                "assistedGenre":result.candidate.as_ref().and_then(|c|c.assisted_genre.as_ref())});
            // The worker's proof contract distinguishes omission from null.
            if let Some(version) = result.proof_version {
                evidence["proofVersion"] = json!(version);
            }
            evidence
        }
        None => {
            json!({"outcome":if outcome=="cancelled" {"cancelled"} else {"unavailable"},"code":"evaluation_unavailable"})
        }
    }
}

#[test]
fn mock_privacy_worker_reopen_contains_only_typed_review_values() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../.amp/in/artifacts/mock-transport-20261113")
        .join(format!("worker-canary-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let worker_root = root.join("worker");
    let store = crate::state::worker::WorkerStore::new_in(worker_root.clone());
    assert!(store.initialize());
    // Exercise the same public worker call with WAL enabled on this disposable
    // store; ordinary WorkerStore currently uses SQLite's rollback journal.
    let wal_control = rusqlite::Connection::open(worker_root.join("worker.db")).unwrap();
    wal_control
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    let path = root.join("disposable-media");
    store
        .enqueue(std::slice::from_ref(&path), "manual")
        .unwrap();
    store.mark_running(&path, "canary-run").unwrap();
    let native = AutoTagRunResult {
        candidate: Some(AlbumCandidate {
            assisted_genre: Some(AssistedGenre {
                value: "APPROVED_VALUE_CANARY".into(),
                raw_value: "APPROVED_VALUE_CANARY".into(),
                model: "scripted/genre-v1".into(),
                input_sha256: "a".repeat(64),
                request_input: serde_json::Value::Null,
                source_observation: None,
                proposal_sha256: String::new(),
            }),
            ..Default::default()
        }),
        reason_code: Some("ai_genre_fill".into()),
        diagnostics: vec![
            json!({"error":"REMOTE_ERROR_CANARY authorization=SECRET_CANARY","genre":"REJECTED_VALUE_CANARY"}),
        ],
        ..Default::default()
    };
    let evidence = worker_review_projection(Some(&native), "needs_review", Some("ERROR_CANARY"));
    store
        .finish_with_evidence(
            &path,
            "canary-run",
            "needs_review",
            native.reason_code.as_deref(),
            None,
            &evidence,
        )
        .unwrap();
    assert!(
        worker_root.join("worker.db-wal").is_file(),
        "exercise live WAL before reopen/checkpoint"
    );
    for entry in fs::read_dir(&worker_root).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            let bytes = fs::read(entry.path()).unwrap();
            for forbidden in ["REMOTE_", "SECRET_CANARY", "REJECTED_VALUE_CANARY"] {
                assert!(
                    !bytes
                        .windows(forbidden.len())
                        .any(|w| w == forbidden.as_bytes()),
                    "pre-close worker/WAL retained {forbidden}"
                );
            }
            fs::write(
                root.join(format!(
                    "before-close-{}",
                    entry.file_name().to_string_lossy()
                )),
                bytes,
            )
            .unwrap();
        }
    }
    drop(store);
    let reopened = crate::state::worker::WorkerStore::new_in(worker_root.clone());
    assert!(reopened.initialize());
    let persisted = reopened.run_evidence("canary-run").unwrap();
    let text = serde_json::to_string(&persisted).unwrap();
    assert!(text.contains("APPROVED_VALUE_CANARY"));
    for forbidden in ["REMOTE_", "SECRET_CANARY", "REJECTED_VALUE_CANARY"] {
        assert!(
            !text.contains(forbidden),
            "worker reopen disclosed {forbidden}"
        );
        for entry in fs::read_dir(&worker_root).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                let bytes = fs::read(entry.path()).unwrap();
                assert!(
                    !bytes
                        .windows(forbidden.len())
                        .any(|w| w == forbidden.as_bytes()),
                    "worker/WAL retained {forbidden}"
                );
            }
        }
    }
}

fn configure_eval_assistance(
    config: &mut AutoTagConfig,
    mock_url: Option<&str>,
    mode: Option<&str>,
) -> Result<(), String> {
    config.llm_api_key = None;
    match mode {
        None | Some("disabled") => Ok(()),
        Some("scripted") => {
            let base = mock_url.ok_or("scripted assistance requires offline providers")?;
            offline_eval_providers(base)?;
            config.llm_api_key = crate::infra::mock_run_authority::Evaluation::current()
                .is_none()
                .then(|| "offline-scripted-not-a-secret".into());
            config.llm_model = Some("scripted/genre-v1".into());
            config.llm_provider = Some("openai".into());
            config.llm_base_url = Some(format!("{}/model", base.trim_end_matches('/')));
            Ok(())
        }
        Some(_) => Err(
            "assistance must be disabled or scripted; live model calls are not supported".into(),
        ),
    }
}

pub(crate) fn offline_eval_providers(base: &str) -> Result<ProviderState, String> {
    let url = reqwest::Url::parse(base).map_err(|error| error.to_string())?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("offline service must be an HTTP 127.0.0.1 origin".into());
    }
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(client) = crate::infra::mock_run_authority::Client::current() {
        headers.insert(
            "x-soundrobe-mock-session",
            client.handle.parse().map_err(|_| "invalid mock session")?,
        );
    }
    let http = reqwest::Client::builder()
        .default_headers(headers)
        .no_proxy()
        // Force even ancillary artwork HTTP/CONNECT attempts through the
        // fixture server, which never forwards traffic to another host.
        .proxy(reqwest::Proxy::all(base).map_err(|error| error.to_string())?)
        .redirect(reqwest::redirect::Policy::none())
        // Synchronous media work can hide the fixture server's idle socket closure.
        .pool_max_idle_per_host(0)
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|error| error.to_string())?;
    let base = base.trim_end_matches('/');
    Ok(ProviderState::at(
        http,
        &format!("{base}/musicbrainz/ws/2"),
        &format!("{base}{}", crate::state::providers::OFFLINE_DISCOGS_PATH_PREFIX),
    ))
}

#[test]
fn offline_eval_rejects_external_endpoints_and_credentials() {
    for url in [
        "https://musicbrainz.org",
        "http://localhost:1234",
        "http://127.0.0.1/path",
        "http://key@127.0.0.1",
        "http://127.0.0.1?token=secret",
    ] {
        assert!(offline_eval_providers(url).is_err(), "accepted {url}");
    }
    assert!(offline_eval_providers("http://127.0.0.1:1234").is_ok());
}

#[test]
fn evaluation_assistance_is_disabled_unless_explicitly_scripted_on_loopback() {
    let mut config = AutoTagConfig {
        llm_api_key: Some("must-not-use-user-key".into()),
        ..Default::default()
    };
    configure_eval_assistance(&mut config, None, None).unwrap();
    assert!(config.llm_api_key.is_none());
    assert!(configure_eval_assistance(&mut config, None, Some("scripted")).is_err());
    assert!(
        configure_eval_assistance(&mut config, Some("https://example.com"), Some("scripted"))
            .is_err()
    );
    assert!(
        configure_eval_assistance(&mut config, Some("http://127.0.0.1:1234"), Some("live"))
            .is_err()
    );
    configure_eval_assistance(&mut config, Some("http://127.0.0.1:1234"), Some("scripted"))
        .unwrap();
    assert_eq!(config.llm_model.as_deref(), Some("scripted/genre-v1"));
    assert_eq!(
        config.llm_base_url.as_deref(),
        Some("http://127.0.0.1:1234/model")
    );
    assert_ne!(config.llm_api_key.as_deref(), Some("must-not-use-user-key"));
}

#[tokio::test]
async fn offline_safety_input_binds_genre_decisions_to_files_not_order() {
    let root = super::tests::temp_root();
    let queue = WriteQueue::default();
    for filename in ["01.wav", "02.wav"] {
        fs::copy(super::tests::corpus_wav(), root.join(filename)).unwrap();
    }
    let input: EvalSafetyInput = serde_json::from_value(json!({
        "genres": {"02.wav":"User folk", "01.wav":"User acoustic"},
        "cancelAfterGenre":true
    }))
    .unwrap();
    assert!(input.validate_endpoint(None).is_err());
    assert!(input
        .validate_endpoint(Some("https://example.com"))
        .is_err());
    input
        .validate_endpoint(Some("http://127.0.0.1:1234"))
        .unwrap();
    input.apply(&root, &queue).await.unwrap();
    let tracks = crate::commands::tracks::read_album(&root).unwrap().tracks;
    assert_eq!(tracks[0].genre.as_deref(), Some("User acoustic"));
    assert_eq!(tracks[1].genre.as_deref(), Some("User folk"));
    assert!(input.cancel_after_genre);
    let invalid: EvalSafetyInput = serde_json::from_value(json!({
        "genres": {"../outside.wav":"Must not write", "01.wav":"Must not change"}
    }))
    .unwrap();
    assert!(invalid.apply(&root, &queue).await.is_err());
    assert_eq!(
        crate::commands::tracks::read_album(&root).unwrap().tracks[0].genre,
        tracks[0].genre,
        "invalid controls must fail before any write"
    );
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn offline_fixture_service_uses_both_production_provider_parsers() {
    use std::io::BufRead;
    use std::process::Stdio;
    struct ServerProcess(std::process::Child, PathBuf);
    impl Drop for ServerProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = fs::remove_dir_all(&self.1);
        }
    }
    let root =
        std::env::temp_dir().join(format!("soundrobe-provider-mock-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let manifest = root.join("manifest.json");
    let script = fixture_path("../scripts/mock-provider-service.cjs");
    assert!(Command::new("node")
        .arg(&script)
        .arg("import-pools")
        .arg(fixture_path(CANDIDATE_POOLS_RELATIVE))
        .arg(&manifest)
        .status()
        .unwrap()
        .success());
    let mut server = ServerProcess(
        Command::new("node")
            .arg("-e")
            .arg(
                r#"
                const server = require(process.argv[1]).createService(process.argv[2]);
                server.keepAliveTimeout = 50;
                server.keepAliveTimeoutBuffer = 0;
                server.on('connection', socket => socket.on('close', () => console.log('closed')));
                server.listen(0, '127.0.0.1', () => console.log(JSON.stringify({
                    discogs: `http://127.0.0.1:${server.address().port}/discogs`
                })));
            "#,
            )
            .arg(&script)
            .arg(&manifest)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
        root,
    );
    let mut line = String::new();
    let mut output = std::io::BufReader::new(server.0.stdout.take().unwrap());
    output.read_line(&mut line).unwrap();
    let endpoints: Value = serde_json::from_str(&line).unwrap();
    let base = endpoints["discogs"]
        .as_str()
        .unwrap()
        .trim_end_matches("/discogs");
    let providers = offline_eval_providers(base).unwrap();
    let first: Value = providers
        .http()
        .get(format!("{base}/discogs/releases/1459867"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["id"], 1459867);
    // Reproduce synchronous warm-phase work: the runtime cannot observe the idle close.
    line.clear();
    output.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "closed");
    let discogs = DiscogsClient::at(providers.http(), None, providers.discogs_base());
    let album = discogs.release_metadata_result("1459867").await.unwrap();
    assert_eq!(album.id, "1459867");
    assert!(!album.tracks.is_empty());
    let mb = crate::state::providers::MusicBrainzClient::at(
        providers.http(),
        providers.musicbrainz_base(),
    );
    let album = mb
        .release_by_id_result("627377a9-be56-4c45-a56d-9ae941546ef0")
        .await
        .unwrap();
    assert_eq!(album.tracks.len(), 15);
    let album = mb
        .release_by_id_result("2c67f46d-1a66-3d71-9e0c-f696297063b9")
        .await
        .unwrap();
    assert_eq!(album.id, "2c67f46d-1a66-3d71-9e0c-f696297063b9");
    assert_eq!(album.tracks.len(), 15);
    let single = discogs.release_metadata_result("21035242").await.unwrap();
    assert_eq!(single.id, "21035242");
    assert_eq!(single.tracks.len(), 4);
    let first = mb
        .artist_release_summary_page_result("4967c0a1-b9f3-465e-8440-4598fd9fc33c", 0, 100)
        .await
        .unwrap();
    assert_eq!(first.next_offset(), Some(100));
    assert_eq!(first.returned, 100);
    let second = mb
        .artist_release_summary_page_result("4967c0a1-b9f3-465e-8440-4598fd9fc33c", 100, 100)
        .await
        .unwrap();
    assert!(!second.summaries.is_empty());
    assert_ne!(first.summaries[0].id, second.summaries[0].id);
    for artist in ["9807", "38661"] {
        let first = discogs
            .artist_release_summary_page_result(artist, 1, 100)
            .await
            .unwrap();
        assert_eq!(first.next_page(), Some(2));
        assert_eq!(first.returned, 100);
        let second = discogs
            .artist_release_summary_page_result(artist, 2, 100)
            .await
            .unwrap();
        assert_eq!(second.returned, 100);
        assert_ne!(first.summaries[0].id, second.summaries[0].id);
    }
    assert!(discogs
        .release_metadata_result("not-captured")
        .await
        .is_err());
    let inventory: Value = providers
        .http()
        .get(format!("{base}/__fixtures"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inventory["misses"].as_array().unwrap().len(), 1);
    assert_eq!(
        providers
            .http()
            .get("http://unreachable.invalid/artwork")
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        501
    );
    assert!(providers
        .http()
        .get("https://unreachable.invalid/artwork")
        .send()
        .await
        .is_err());
}
