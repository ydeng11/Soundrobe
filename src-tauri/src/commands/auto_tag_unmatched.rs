//! Albums that no catalogue lists: the album artist by a fixed precedence and
//! an AI proposal for the track artist and title.
//!
//! A catalogue match always wins and never reaches this code. Here the album
//! artist is the lead act every track credits, else the library artist folder
//! as the tracks spell it, else it is left alone. The AI may rewrite only track
//! title, artist and artists; the album artist is then computed from the final
//! credits. Every write goes through the shared `WriteQueue`.

use std::path::Path;

use regex::Regex;

use super::*;

/// What the AI step of an unmatched album did.
pub(super) enum AiStep {
    /// Tags were written, or are held; the run result is complete.
    Done(Box<AutoTagRunResult>),
    /// No proposal was usable; the failure names why.
    Failed(AiValidationFailure),
}

pub(super) struct Unmatched {
    pub step: AiStep,
    pub album_artist_written: usize,
    pub diagnostics: Vec<serde_json::Value>,
}

type Credit = (Option<String>, Vec<String>);

/// The credit before its first featured guest: "L feat. G" leads with L.
fn lead_of(artist: &str) -> &str {
    static JOIN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let join = JOIN.get_or_init(|| {
        Regex::new(r"(?i)\s+\(?(?:feat\.?|ft\.?|featuring)\s+").expect("valid featuring regex")
    });
    join.find(artist).map_or(artist, |found| &artist[..found.start()]).trim()
}

/// Names compared as an artist folder is: case, punctuation and a leading
/// article ignored, with "$" read as the "s" it stands for ("Ke$ha").
fn same_act(left: &str, right: &str) -> bool {
    let key = |name: &str| {
        let key = name
            .replace('$', "s")
            .chars()
            .filter(|character| character.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>();
        key.strip_prefix("the").map(str::to_string).unwrap_or(key)
    };
    key(left) == key(right)
}

/// The one lead act every track credits, as billed names.
fn lead_act(credits: &[Credit]) -> Option<Vec<String>> {
    let leads = credits
        .iter()
        .map(|(artist, artists)| {
            artist
                .as_deref()
                .or_else(|| artists.first().map(String::as_str))
                .map(lead_of)
                .filter(|lead| !lead.is_empty())
        })
        .collect::<Option<Vec<_>>>()?;
    let lead = *leads.first()?;
    if !leads.iter().all(|other| same_act(lead, other)) {
        return None;
    }
    // A shared credit ("Zedd & Kesha") keeps both names when the structured
    // credit lists them in that order.
    let billed = credits
        .iter()
        .map(|(_, artists)| (1..=artists.len()).find(|count| same_act(&artists[..*count].join(" & "), lead)))
        .collect::<Vec<_>>();
    match billed.first().copied().flatten() {
        Some(count) if count > 1 && billed.iter().all(|other| *other == Some(count)) => {
            Some(credits[0].1[..count].to_vec())
        }
        _ => Some(vec![lead.to_string()]),
    }
}

pub(super) struct AlbumArtistChoice {
    pub artists: Vec<String>,
    /// The lead act differs from the artist folder the album sits in.
    pub misfiled_in: Option<String>,
    pub from: &'static str,
}

/// The album artist for an album no catalogue matched.
pub(super) fn choose_album_artist(album_path: &Path, credits: &[Credit]) -> Option<AlbumArtistChoice> {
    let folder = folder_album_artist_credit(album_path);
    if let Some(artists) = lead_act(credits) {
        let misfiled_in = folder
            .filter(|folder| !is_compilation_folder(folder))
            .filter(|folder| !artists.iter().any(|artist| same_act(artist, folder)) && !same_act(&artists.join(" & "), folder));
        return Some(AlbumArtistChoice { artists, misfiled_in, from: "lead_act" });
    }
    let folder = folder?;
    let spelled = fields::spelled_as_credited(&folder, credits.iter().map(|(artist, artists)| (artist, artists)));
    Some(AlbumArtistChoice { artists: vec![spelled], misfiled_in: None, from: "folder" })
}

#[derive(Default)]
struct FilePatch(serde_json::Map<String, serde_json::Value>);

/// Write the given fields to each file, skipping files with nothing to write.
async fn write_patches(
    files: &[String],
    patches: Vec<FilePatch>,
    request: &LookupRequest,
    clear_tags: &[String],
    queue: &WriteQueue,
) -> Result<usize, ApiError> {
    let mut written = 0;
    for ((file, patch), track) in files.iter().zip(patches).zip(&request.tracks) {
        let mut fields = patch.0;
        if fields.is_empty() {
            continue;
        }
        apply_clear_tag_fields(&mut fields, clear_tags);
        let patch: TrackPatch = serde_json::from_value(fields.into())
            .map_err(|error| ApiError::WriteTask(error.to_string()))?;
        write_track_queued_guarded(
            queue,
            file.clone().into(),
            patch,
            false,
            track.source.clone(),
            |_| Ok(()),
            |_, _, _| Ok(()),
        )
        .await?;
        written += 1;
    }
    Ok(written)
}

/// The files that already carry this album artist, or name its lead act alone:
/// a shared track credit does not widen an album artist that bills the lead.
fn already_credited(file: &str, artists: &[String]) -> bool {
    crate::commands::tracks::read_track_metadata(Path::new(file)).is_ok_and(|tags| {
        let exact = tags.album_artist.as_deref() == Some(artists.join(" & ").as_str())
            && (tags.album_artists == artists || (artists.len() == 1 && tags.album_artists.is_empty()));
        let names_lead = artists.len() > 1
            && tags.album_artist.as_deref().is_some_and(|current| same_act(current, &artists[0]))
            && tags.album_artists.len() <= 1;
        exact || names_lead
    })
}

fn album_artist_fields(files: &[String], artists: &[String]) -> Vec<FilePatch> {
    files
        .iter()
        .map(|file| {
            let mut patch = FilePatch::default();
            if !already_credited(file, artists) {
                patch.0.insert("albumArtist".into(), artists.join(" & ").into());
                patch.0.insert("albumArtists".into(), serde_json::json!(artists));
            }
            patch
        })
        .collect()
}

fn credit_changes(local: &TrackCandidate, proposed: &TrackCandidate) -> FilePatch {
    let mut patch = FilePatch::default();
    // An identified recording keeps the title and credit its ID names.
    if local.musicbrainz_track_id.is_some() {
        return patch;
    }
    fn text(value: &Option<String>) -> Option<&str> {
        value.as_deref().map(str::trim).filter(|value| !value.is_empty())
    }
    if let Some(title) = text(&proposed.title).filter(|title| Some(*title) != text(&local.title)) {
        patch.0.insert("title".into(), title.into());
    }
    let artist_changed = text(&proposed.artist).is_some_and(|artist| Some(artist) != text(&local.artist));
    if artist_changed {
        patch.0.insert("artist".into(), text(&proposed.artist).unwrap_or_default().into());
    }
    if !proposed.artists.is_empty() && (artist_changed || proposed.artists != local.artists) {
        patch.0.insert("artists".into(), serde_json::json!(proposed.artists));
    }
    patch
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn resolve(
    album_path: &Path,
    request: &LookupRequest,
    config: &AutoTagConfig,
    queue: &WriteQueue,
    cancelled: &AtomicBool,
    review_intent: &mut impl FnMut(&AlbumCandidate) -> Result<(), ApiError>,
    report: &mut impl FnMut(&'static str, String, Option<serde_json::Value>),
    provider_attempts: &[ProviderAttempt],
    provider_diagnostics: &[serde_json::Value],
) -> Result<Unmatched, ApiError> {
    let files = collect_audio_files(album_path);
    if files.len() != request.tracks.len() {
        return Err(ApiError::Message("audio source coverage changed before lookup".into()));
    }
    let clear_tags = configured_clear_tag_ids(config);
    let local_credits = request
        .tracks
        .iter()
        .map(|track| (track.artist.clone(), track.artists.clone()))
        .collect::<Vec<_>>();
    let mut diagnostics = Vec::new();

    let proposal = if ai_circuit_open() {
        Err(ai_failure("ai_circuit_open", "AI billing circuit is open for this run; check credits before retrying"))
    } else {
        match tag_correction_client(config, request.tracks.len()) {
            Err(failure) => Err(failure),
            Ok(client) => {
                let (messages, schema) = tag_correction_request(request);
                match client.complete_json(messages, "TagCorrectionResponse", schema, cancelled).await {
                    Err(error) => {
                        tracing::warn!(error_code = error.diagnostic_code(), "auto-tag LLM failed");
                        Err(ai_validation_failure_from_error(&error))
                    }
                    Ok(response) => validated_ai_candidate(request, &response.data),
                }
            }
        }
    };
    check_cancelled(cancelled)?;

    let mut proposal = match proposal {
        Ok(proposal) => convert_candidate_chinese(&proposal, config.chinese_script.as_deref()),
        Err(failure) => {
            let patches = album_artist_patches(album_path, &files, &local_credits, &mut diagnostics);
            let written = write_patches(&files, patches, request, &clear_tags, queue).await?;
            diagnostics.push(serde_json::json!({"stage": "ai_fallback", "status": failure.code, "reason": failure.detail}));
            return Ok(Unmatched { step: AiStep::Failed(failure), album_artist_written: written, diagnostics });
        }
    };
    let confidence = proposal.confidence.unwrap_or_default();
    let held = confidence < AI_TAG_CONFIDENCE_THRESHOLD;
    let reason_code = AlbumCandidate { source: LookupSource::Llm, ..Default::default() }.review_reason();
    checkpoint_candidate_review(&mut proposal, review_intent)?;
    let written =
        write_proposal(album_path, &files, request, &proposal, held, &clear_tags, queue, &mut diagnostics)
            .await?;

    let (status, reason) = if held {
        (
            "review_pending",
            format!("AI proposal held for review: confidence {confidence:.3} is below {AI_TAG_CONFIDENCE_THRESHOLD:.2}"),
        )
    } else {
        ("applied", format!("AI proposal applied at confidence {confidence:.3}"))
    };
    report(
        "needs_review",
        reason.clone(),
        Some(serde_json::json!({"reasonCode": reason_code})),
    );
    let mut all_diagnostics = provider_diagnostics.to_vec();
    all_diagnostics.append(&mut diagnostics);
    all_diagnostics.push(serde_json::json!({"stage": "ai_fallback", "status": status, "reason": reason}));
    all_diagnostics.push(album_coverage(request, None, written));
    Ok(Unmatched {
        step: AiStep::Done(Box::new(AutoTagRunResult {
            written,
            ai_confidence: proposal.confidence,
            ai_status: Some(status.into()),
            ai_threshold: Some(AI_TAG_CONFIDENCE_THRESHOLD),
            candidate: Some(proposal),
            reason_code: Some(reason_code.into()),
            diagnostics: all_diagnostics,
            provider_attempts: provider_attempts.to_vec(),
            cleared_tags: configured_clear_tag_labels(config),
            kept_tags: configured_kept_tag_labels(config),
            ..AutoTagRunResult::default()
        })),
        album_artist_written: 0,
        diagnostics: Vec::new(),
    })
}

/// Write a proposal's titles and credits (none when it is `held`), then the
/// album artist the resulting credits name.
#[allow(clippy::too_many_arguments)]
async fn write_proposal(
    album_path: &Path,
    files: &[String],
    request: &LookupRequest,
    proposal: &AlbumCandidate,
    held: bool,
    clear_tags: &[String],
    queue: &WriteQueue,
    diagnostics: &mut Vec<serde_json::Value>,
) -> Result<usize, ApiError> {
    let credit_patches = if held {
        request.tracks.iter().map(|_| FilePatch::default()).collect()
    } else {
        request
            .tracks
            .iter()
            .zip(&proposal.tracks)
            .map(|(local, proposed)| credit_changes(local, proposed))
            .collect::<Vec<_>>()
    };
    let final_credits = request
        .tracks
        .iter()
        .zip(&proposal.tracks)
        .zip(&credit_patches)
        .map(|((local, proposed), patch)| {
            (
                if patch.0.contains_key("artist") { proposed.artist.clone() } else { local.artist.clone() },
                if patch.0.contains_key("artists") { proposed.artists.clone() } else { local.artists.clone() },
            )
        })
        .collect::<Vec<_>>();
    // One patch per file: a second write would find the source it was bound to changed.
    let patches = credit_patches
        .into_iter()
        .zip(album_artist_patches(album_path, files, &final_credits, diagnostics))
        .map(|(mut credit, album_artist)| {
            credit.0.extend(album_artist.0);
            credit
        })
        .collect();
    write_patches(files, patches, request, clear_tags, queue).await
}

/// Write a proposal an operator approved after the run held it. The album is
/// read again, so a file changed since the run is refused rather than
/// overwritten, and a proposal for a different set of tracks writes nothing.
#[cfg(any(test, feature = "server"))]
pub(crate) async fn approve(
    album_path: &Path,
    proposal: &AlbumCandidate,
    config: &AutoTagConfig,
    queue: &WriteQueue,
) -> Result<usize, ApiError> {
    let request = build_lookup_request(album_path)?;
    let files = collect_audio_files(album_path);
    if files.len() != request.tracks.len() || proposal.tracks.len() != files.len() {
        return Err(ApiError::Message(
            "the album's tracks have changed since the AI proposal; run auto-tag again".into(),
        ));
    }
    let clear_tags = configured_clear_tag_ids(config);
    write_proposal(album_path, &files, &request, proposal, false, &clear_tags, queue, &mut Vec::new()).await
}

/// A run whose only write was the album artist of an unmatched album: it left
/// year, genre and the track tags to the field research that follows.
pub(super) fn wrote_only_album_artist(result: &AutoTagRunResult) -> bool {
    result.reason_code.as_deref() != Some("ai_fallback")
        && result.diagnostics.iter().any(|d| d["stage"] == "unmatched_album_artist")
}

/// The album-artist fields for every file, with a diagnostic naming the choice.
fn album_artist_patches(
    album_path: &Path,
    files: &[String],
    credits: &[Credit],
    diagnostics: &mut Vec<serde_json::Value>,
) -> Vec<FilePatch> {
    let Some(choice) = choose_album_artist(album_path, credits) else {
        return files.iter().map(|_| FilePatch::default()).collect();
    };
    diagnostics.push(serde_json::json!({
        "stage": "unmatched_album_artist",
        "albumArtists": choice.artists,
        "source": choice.from,
        "misfiledIn": choice.misfiled_in,
    }));
    album_artist_fields(files, &choice.artists)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use super::super::tests::{corpus_wav, temp_root};
    use serde_json::json;

    fn credit(artist: &str, artists: &[&str]) -> Credit {
        (Some(artist.into()), artists.iter().map(|name| (*name).to_string()).collect())
    }

    #[test]
    fn every_track_naming_one_lead_act_makes_it_the_album_artist() {
        let featured = [credit("Taio Cruz feat. Ke$ha", &[])];
        assert_eq!(lead_act(&featured), Some(vec!["Taio Cruz".to_string()]));
        let mixed = [credit("Ke$ha feat. 3OH!3", &[]), credit("Ke$ha", &[]), credit("Ke$ha", &[])];
        assert_eq!(lead_act(&mixed), Some(vec!["Ke$ha".to_string()]));
        let shared = [credit("Zedd & Kesha", &["Zedd", "Kesha"]), credit("Zedd & Kesha", &["Zedd", "Kesha"])];
        assert_eq!(lead_act(&shared), Some(vec!["Zedd".to_string(), "Kesha".to_string()]));
        let band = [credit("Earth, Wind & Fire ft. Guest", &["Earth, Wind & Fire", "Guest"])];
        assert_eq!(lead_act(&band), Some(vec!["Earth, Wind & Fire".to_string()]));
    }

    #[test]
    fn tracks_with_different_lead_acts_name_no_lead_act() {
        let split = [credit("Kesha", &[]), credit("Britney Spears feat. Kesha", &[])];
        assert_eq!(lead_act(&split), None);
        assert_eq!(lead_act(&[credit("Kesha", &[]), (None, Vec::new())]), None);
    }

    fn folder_album(root: &Path, folder: &str) -> std::path::PathBuf {
        let album = root.join(folder).join("Album");
        std::fs::create_dir_all(&album).unwrap();
        album
    }

    #[test]
    fn lead_act_beats_the_folder_and_a_mismatch_is_reported_as_misfiled() {
        let root = temp_root();
        let album = folder_album(&root, "Kesha");
        let single = choose_album_artist(&album, &[credit("Taio Cruz feat. Ke$ha", &[])]).unwrap();
        assert_eq!(single.artists, ["Taio Cruz"]);
        assert_eq!(single.misfiled_in.as_deref(), Some("Kesha"));
        let own = choose_album_artist(&album, &[credit("Ke$ha feat. 3OH!3", &[]), credit("Ke$ha", &[])]).unwrap();
        assert_eq!(own.artists, ["Ke$ha"]);
        assert_eq!(own.misfiled_in, None, "Ke$ha is filed as Kesha, not misfiled");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn without_one_lead_act_the_folder_credit_is_spelled_as_the_tracks_credit_it() {
        let root = temp_root();
        let album = folder_album(&root, "Ke$ha");
        let credits = [credit("Ke$ha feat. 3OH!3", &["Ke$ha", "3OH!3"]), credit("Other Act", &[])];
        let chosen = choose_album_artist(&album, &credits).unwrap();
        assert_eq!(chosen.from, "folder");
        assert_eq!(chosen.artists, ["Ke$ha"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn write_wav(dir: &Path, name: &str, seconds: u32) -> std::path::PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(format!("{name}.wav"));
        let n = 88200 * seconds;
        let mut wav = std::fs::read(corpus_wav()).unwrap();
        wav.resize(44 + n as usize, 0);
        wav[4..8].copy_from_slice(&(36 + n).to_le_bytes());
        wav[40..44].copy_from_slice(&n.to_le_bytes());
        std::fs::write(&path, wav).unwrap();
        path
    }

    async fn tag(queue: &WriteQueue, path: &Path, fields: serde_json::Value) {
        write_track_queued(queue, path.to_path_buf(), serde_json::from_value(fields).unwrap())
            .await
            .unwrap();
    }

    /// Every catalogue answers "nothing"; the model answers `proposal`.
    fn fixture(proposal: Option<serde_json::Value>) -> (String, super::super::collection_tests::ReviewFixtureStop, std::thread::JoinHandle<Vec<String>>) {
        super::super::collection_tests::review_fixture_server(move |request| {
            if request.starts_with("POST /v1/chat/completions ") {
                let content = proposal.clone().map_or("not json".to_string(), |value| value.to_string());
                return ("200 OK".into(), json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]}).to_string());
            }
            ("200 OK".into(), json!({"count":0,"artists":[],"releases":[],"results":[],"pagination":{"pages":0}}).to_string())
        })
    }

    fn proposal(confidence: f64, title: &str) -> serde_json::Value {
        json!({"artist":"Taio Cruz","artists":["Taio Cruz"],"albumArtist":"Someone Else","albumArtists":["Someone Else"],
            "album":"Invented Album","year":"1999","genre":"Pop","confidence":confidence,
            "tracks":[{"index":0,"title":title,"artist":"Taio Cruz feat. Ke$ha","artists":["Taio Cruz","Ke$ha"],
                "trackNumber":1,"trackTotal":1,"discNumber":1,"discTotal":1}]})
    }

    async fn run(root: &Path, album: &Path, base: &str, key: Option<&str>) -> AutoTagRunResult {
        let providers = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &format!("{base}/dg"));
        let cache = CacheState::new_in(root.join("cache"));
        assert!(cache.initialize(None));
        let queue = WriteQueue::default();
        let config = AutoTagConfig {
            remote_lookup_enabled: Some(true),
            discogs_enabled: Some(false),
            acoustid_enabled: Some(false),
            llm_api_key: key.map(Into::into),
            llm_model: Some("fixture/metadata".into()),
            llm_base_url: Some(format!("{base}/v1")),
            llm_provider: Some("openai".into()),
            ..Default::default()
        };
        resolve_and_apply_album(
            album,
            &config,
            AutoTagServices { providers: &providers, cache: &cache, queue: &queue, alias_file: &root.join("aliases.json") },
            &AtomicBool::new(false),
            |_, _| {},
            |_, _, _| {},
        )
        .await
        .unwrap()
    }

    async fn single_in_kesha_folder(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let album = root.join("Kesha/Dirty Picture");
        let path = write_wav(&album, "01 dirty picture", 3);
        let queue = WriteQueue::default();
        tag(&queue, &path, json!({"title":"01 dirty picture","album":"Dirty Picture","artist":"Taio Cruz feat. Ke$ha","year":"2010"})).await;
        (album, path)
    }

    #[tokio::test]
    async fn a_confident_proposal_is_written_but_only_titles_and_credits_and_the_album_artist() {
        let root = temp_root();
        let (album, path) = single_in_kesha_folder(&root).await;
        let (base, stop, server) = fixture(Some(proposal(0.93, "Dirty Picture")));
        let result = run(&root, &album, &base, Some("test-only")).await;
        drop(stop);
        server.join().unwrap();
        let tags = crate::commands::tracks::read_track_metadata(&path).unwrap();
        assert_eq!(tags.title.as_deref(), Some("Dirty Picture"));
        assert_eq!(tags.artists, ["Taio Cruz", "Ke$ha"]);
        assert_eq!(tags.album_artist.as_deref(), Some("Taio Cruz"), "the proposal's album artist is ignored");
        assert_eq!(tags.album.as_deref(), Some("Dirty Picture"), "the AI must not write the album");
        assert_eq!(tags.year.as_deref(), Some("2010"), "the AI must not write the year");
        assert_eq!(result.ai_status.as_deref(), Some("applied"));
        assert_eq!(result.ai_confidence, Some(0.93));
        assert_eq!(result.reason_code.as_deref(), Some("ai_fallback"));
        assert!(result.written >= 1);
        assert!(
            result.diagnostics.iter().any(|d| d["stage"] == "unmatched_album_artist" && d["misfiledIn"] == "Kesha"),
            "the misfiled album is reported: {:?}",
            result.diagnostics
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_proposal_below_the_threshold_is_held_and_writes_no_track_tags() {
        let root = temp_root();
        let (album, path) = single_in_kesha_folder(&root).await;
        let (base, stop, server) = fixture(Some(proposal(0.62, "Dirty Picture")));
        let result = run(&root, &album, &base, Some("test-only")).await;
        drop(stop);
        server.join().unwrap();
        let tags = crate::commands::tracks::read_track_metadata(&path).unwrap();
        assert_eq!(tags.title.as_deref(), Some("01 dirty picture"));
        assert_eq!(tags.artist.as_deref(), Some("Taio Cruz feat. Ke$ha"));
        assert_eq!(result.ai_status.as_deref(), Some("review_pending"));
        assert_eq!(result.ai_confidence, Some(0.62));
        assert_eq!(result.ai_threshold, Some(AI_TAG_CONFIDENCE_THRESHOLD));
        assert_eq!(result.candidate.as_ref().unwrap().tracks[0].title.as_deref(), Some("Dirty Picture"));
        assert!(result.diagnostics.iter().any(|d| d["reason"].as_str().is_some_and(|r| r.contains("0.620"))));
        std::fs::remove_dir_all(root).unwrap();
    }

    // An operator who approves a held proposal gets exactly what a confident
    // one would have written: titles and credits, the album artist from them,
    // and never the model's album, year or album artist.
    #[tokio::test]
    async fn an_approved_held_proposal_is_written_as_a_confident_one_would_be() {
        let root = temp_root();
        let (album, path) = single_in_kesha_folder(&root).await;
        let (base, stop, server) = fixture(Some(proposal(0.62, "Dirty Picture")));
        let held = run(&root, &album, &base, Some("test-only")).await;
        drop(stop);
        server.join().unwrap();
        let queue = WriteQueue::default();
        let written = approve(&album, held.candidate.as_ref().unwrap(), &AutoTagConfig::default(), &queue)
            .await
            .unwrap();
        let tags = crate::commands::tracks::read_track_metadata(&path).unwrap();
        assert_eq!(written, 1);
        assert_eq!(tags.title.as_deref(), Some("Dirty Picture"));
        assert_eq!(tags.artists, ["Taio Cruz", "Ke$ha"]);
        assert_eq!(tags.album_artist.as_deref(), Some("Taio Cruz"), "the proposal's album artist is ignored");
        assert_eq!(tags.album.as_deref(), Some("Dirty Picture"), "the AI must not write the album");
        assert_eq!(tags.year.as_deref(), Some("2010"), "the AI must not write the year");
        std::fs::remove_dir_all(root).unwrap();
    }

    // A proposal is positional: once the album holds other files it would
    // retitle the wrong tracks, so approving it must write nothing.
    #[tokio::test]
    async fn a_held_proposal_for_tracks_that_have_changed_is_refused() {
        let root = temp_root();
        let (album, path) = single_in_kesha_folder(&root).await;
        let (base, stop, server) = fixture(Some(proposal(0.62, "Dirty Picture")));
        let held = run(&root, &album, &base, Some("test-only")).await;
        drop(stop);
        server.join().unwrap();
        write_wav(&album, "02 bonus", 3);
        let queue = WriteQueue::default();
        let refused = approve(&album, held.candidate.as_ref().unwrap(), &AutoTagConfig::default(), &queue).await;
        assert!(refused.is_err());
        let tags = crate::commands::tracks::read_track_metadata(&path).unwrap();
        assert_eq!(tags.title.as_deref(), Some("01 dirty picture"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn the_reason_names_a_missing_key_only_when_no_key_is_set() {
        let root = temp_root();
        let (album, path) = single_in_kesha_folder(&root).await;
        let (base, stop, server) = fixture(None);
        let without_key = run(&root, &album, &base, None).await;
        assert_eq!(without_key.reason_code.as_deref(), Some("ai_not_configured"));
        let tags = crate::commands::tracks::read_track_metadata(&path).unwrap();
        assert_eq!(tags.album_artist.as_deref(), Some("Taio Cruz"), "the album artist needs no AI");
        let malformed = run(&root, &album, &base, Some("test-only")).await;
        drop(stop);
        server.join().unwrap();
        assert_eq!(malformed.reason_code.as_deref(), Some("ai_malformed"));
        assert_ne!(malformed.reason_code.as_deref(), Some("ai_not_configured"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn an_open_circuit_is_reported_and_asks_the_model_nothing() {
        let root = temp_root();
        let (album, _) = single_in_kesha_folder(&root).await;
        let (base, stop, server) = fixture(Some(proposal(0.99, "Dirty Picture")));
        let result = AI_RUN_CIRCUIT
            .scope(Arc::new(AtomicBool::new(true)), run(&root, &album, &base, Some("test-only")))
            .await;
        drop(stop);
        let requests = server.join().unwrap();
        assert_eq!(result.reason_code.as_deref(), Some("ai_circuit_open"));
        assert!(!requests.iter().any(|request| request.starts_with("POST /v1/chat/completions ")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn an_album_artist_that_is_already_tagged_is_not_rewritten() {
        let root = temp_root();
        let (_, path) = single_in_kesha_folder(&root).await;
        let files = [path.to_string_lossy().into_owned()];
        let lead = vec!["Taio Cruz".to_string()];
        assert!(!album_artist_fields(&files, &lead)[0].0.is_empty());
        tag(&WriteQueue::default(), &path, json!({"albumArtist":"Taio Cruz","albumArtists":["Taio Cruz"]})).await;
        assert!(album_artist_fields(&files, &lead)[0].0.is_empty());
        // A shared track credit must not widen an album artist that already
        // names the lead act ("Beyoncé, Cella" tracks keep album artist "Beyoncé").
        let shared = vec!["Taio Cruz".to_string(), "Ke$ha".to_string()];
        assert!(album_artist_fields(&files, &shared)[0].0.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_ai_does_not_retitle_a_track_whose_recording_is_identified() {
        // The recording ID names the title the catalogue holds; a new title
        // would leave the ID pointing at a different song.
        let local = TrackCandidate {
            title: Some("01 dirty picture".into()),
            artist: Some("Taio Cruz".into()),
            musicbrainz_track_id: Some("11111111-1111-4111-8111-111111111111".into()),
            ..TrackCandidate::default()
        };
        let proposed = TrackCandidate {
            title: Some("Dirty Picture".into()),
            artist: Some("Taio Cruz feat. Ke$ha".into()),
            artists: vec!["Taio Cruz".into(), "Ke$ha".into()],
            ..TrackCandidate::default()
        };
        assert!(credit_changes(&local, &proposed).0.is_empty());
        let unidentified = TrackCandidate { musicbrainz_track_id: None, ..local };
        assert!(!credit_changes(&unidentified, &proposed).0.is_empty());
    }
}
