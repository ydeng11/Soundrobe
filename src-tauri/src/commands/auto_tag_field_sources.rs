//! Collect bounded, file-bound field evidence from ordinary provider discovery.
//! A catalog occurrence alone is not an exact edition or acoustic identity.
use super::{
    exact_album_identity, exact_artist_identity,
    fields::{Field, Observation},
    lookup_source_name, musicbrainz_candidate, normalized_release_identity,
    split_collaborative_artists, AlbumCandidate, AutoTagServices, LookupRequest, LookupSource,
    TrackCandidate,
};
use crate::{
    commands::tracks::read_track_metadata_without_lyrics,
    state::providers::{is_video_medium, MusicBrainzClient, ProviderRetryContext},
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    sync::OnceLock,
    time::Duration,
};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

#[derive(Default)]
pub(super) struct CatalogEvidence {
    pub(super) request: Option<LookupRequest>,
    pub(super) candidates: Vec<AlbumCandidate>,
    pub(super) attempts: Vec<super::ProviderAttempt>,
    pub(super) recording_conflicts: BTreeSet<PathBuf>,
}

impl CatalogEvidence {
    pub(super) fn capture_recording_conflicts(
        &mut self,
        request: &mut LookupRequest,
        evidence: &crate::commands::auto_tag_acoustid::AcoustidEvidence,
    ) -> Result<(), crate::error::ApiError> {
        // The resolver emits rows in source order. A basename alone cannot
        // distinguish identically named files on two discs.
        if request.tracks.len() != evidence.track_matches.len() {
            return Err(crate::error::ApiError::Message("AcoustID track coverage changed".into()));
        }
        for (track, row) in request.tracks.iter_mut().zip(&evidence.track_matches) {
            if !matches!(row.reason.as_deref(), Some("recording_audio_conflict" | "duplicate_comparison_incomplete")) {
                continue;
            }
            let source = track.source.as_ref()
                .filter(|s| s.path.file_name().and_then(|n| n.to_str()) == Some(row.file_name.as_str()))
                .ok_or_else(|| crate::error::ApiError::Message("AcoustID conflict lost its file binding".into()))?;
            self.recording_conflicts.insert(source.path.clone());
            // A captured ID on this file cannot seed independent catalogue
            // research. This changes only the in-memory lookup input.
            track.musicbrainz_track_id = None;
        }
        Ok(())
    }
}

pub(super) struct FieldEvidence {
    pub(super) observations: Vec<Observation>,
    pub(super) diagnostic: Value,
    pub(super) hold_reason: &'static str,
    pub(super) year_anchors: Vec<research::YearAnchor>,
}

pub(super) fn leaves_all_gaps(
    request: &LookupRequest,
    candidate: &AlbumCandidate,
) -> Result<bool, crate::error::ApiError> {
    if request.tracks.len() != candidate.tracks.len() {
        return Ok(false);
    }
    let has_text = |value: Option<&str>| value.is_some_and(|text| !text.trim().is_empty());
    let mut has_missing = false;
    for (local, proposed) in request.tracks.iter().zip(&candidate.tracks) {
        let Some(source) = local.source.as_ref() else {
            return Ok(false);
        };
        let tagged = read_track_metadata_without_lyrics(&source.path)?;
        if !has_text(tagged.title.as_deref())
            || !has_text(tagged.artist.as_deref())
            || !has_text(tagged.album.as_deref())
        {
            return Ok(false);
        }
        for field in Field::ALL.into_iter().filter(|field| !field.present(&tagged)) {
            has_missing = true;
            let provided = match field {
                Field::DiscNumber => proposed.disc_number.is_some_and(|n| n > 0),
                Field::TrackNumber => proposed.track_number.is_some_and(|n| n > 0),
                Field::Year => has_text(candidate.year.as_deref()),
                Field::Genre => has_text(proposed.genre.as_deref()) || has_text(candidate.genre.as_deref()),
                Field::AlbumArtist => has_text(candidate.album_artist.as_deref()) || !candidate.album_artists.is_empty(),
            };
            if provided {
                return Ok(false);
            }
        }
    }
    Ok(has_missing)
}

struct LocalTrack {
    file_name: String,
    fields: Vec<Field>,
    binding: String,
    album: String,
    album_artist: String,
    year: Option<String>,
    track: TrackCandidate,
    musicbrainz_release_id: Option<String>,
    discogs_release_id: Option<String>,
}

#[path = "auto_tag_interlude_program.rs"]
mod interlude_program;

#[path = "auto_tag_single_program.rs"]
mod single_program;

#[path = "auto_tag_linked_single.rs"]
mod linked_single;
#[path = "auto_tag_public_single.rs"]
pub(super) mod public_single;
#[path = "auto_tag_catalog_single_year.rs"]
mod catalog_single_year;

#[path = "auto_tag_remix_program.rs"]
mod remix_program;

#[path = "auto_tag_edit_credit.rs"]
mod edit_credit;

#[path = "auto_tag_distributor_year.rs"]
mod distributor_year;
pub(super) use distributor_year::distributor_live_program;


#[path = "auto_tag_field_research.rs"]
pub(super) mod research;

#[cfg(test)]
#[path = "auto_tag_field_research_tests.rs"]
mod research_tests;

#[path = "auto_tag_licensed_context.rs"]
pub(super) mod licensed_context;

#[path = "auto_tag_public_release_context.rs"]
pub(super) mod public_release_context;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AppleTrack {
    wrapper_type: String,
    kind: String,
    collection_id: u64,
    track_id: u64,
    collection_name: String,
    artist_name: String,
    collection_artist_name: String,
    track_name: String,
    track_time_millis: f64,
    track_number: Option<u32>,
    disc_number: Option<u32>,
    disc_count: Option<u32>,
    primary_genre_name: String,
    track_count: u32,
    release_date: String,
    preview_url: String,
    artwork_url100: String,
}

fn title_key(title: &str) -> String {
    static FEATURES: OnceLock<Regex> = OnceLock::new();
    let features = FEATURES.get_or_init(|| {
        Regex::new(r"(?i)\s*[\[(](?:feat\.?|featuring|explicit|clean)\b[^\])]*[\])]\s*$").unwrap()
    });
    // Remove billing and clean/explicit annotations for title comparison only.
    // Version compatibility separately checks both the title and filename.
    let base = features.replace(title.trim(), "");
    normalized_release_identity(&base)
}

#[derive(PartialEq, Eq)]
enum RecordingMatch {
    None,
    Exact,
    AlternateSpelling,
}

pub(super) fn latin_key(key: &str) -> Option<String> {
    let folded: String = key.nfd().filter(|ch| !is_combining_mark(*ch)).collect();
    folded.is_ascii().then_some(folded)
}

fn matched_recording(
    local: &LocalTrack,
    remote: &TrackCandidate,
    milliseconds: bool,
) -> RecordingMatch {
    let Some((a, b)) = local.track.length.zip(remote.length) else {
        return RecordingMatch::None;
    };
    let b = if milliseconds { b / 1000.0 } else { b };
    if !a.is_finite() || !b.is_finite() || a <= 0.0 || b <= 0.0 || (a - b).abs() > 1.5 {
        return RecordingMatch::None;
    }
    let local_artists = split_collaborative_artists(&local.track.artist, &local.track.artists);
    let provider_artists = split_collaborative_artists(&remote.artist, &remote.artists);
    if local_artists
        .first()
        .zip(provider_artists.first())
        .is_none_or(|(local, remote)| !exact_artist_identity(local, remote))
    {
        return RecordingMatch::None;
    }
    let Some(title) = local.track.title.as_deref() else {
        return RecordingMatch::None;
    };
    let key = title_key(title);
    if key.is_empty() {
        return RecordingMatch::None;
    }
    let latin = latin_key(&key);
    let mut alternate = false;
    for candidate in remote.title.iter().chain(&remote.match_titles) {
        let remote_key = title_key(candidate);
        let exact = remote_key == key;
        let same_latin = latin
            .as_ref()
            .is_some_and(|key| latin_key(&remote_key).as_ref() == Some(key));
        if (exact || same_latin)
            && crate::commands::auto_tag_acoustid::recording_versions_compatible(
                &local.track,
                candidate,
                None,
            )
        {
            if exact {
                return RecordingMatch::Exact;
            }
            alternate = true;
        }
    }
    if alternate {
        RecordingMatch::AlternateSpelling
    } else {
        RecordingMatch::None
    }
}

fn observe(
    local: &LocalTrack,
    out: &mut Vec<Observation>,
    field: Field,
    value: Value,
    authority: &str,
    source: &str,
) {
    if !value.is_null() && value.as_str() != Some("") && local.fields.contains(&field) {
        out.push(Observation {
            file_name: local.file_name.clone(),
            input_sha256: local.binding.clone(),
            field,
            value,
            authority: authority.into(),
            source: source.into(),
            scope: field.scope(),
        });
    }
}

#[derive(Default)]
struct PositionEvidence {
    release_medium: bool,
    track_on_captured_disc: bool,
    disc_at_captured_track: bool,
    spelling_alternatives: Vec<Observation>,
}

impl PositionEvidence {
    fn record(&mut self, local: &LocalTrack, track: Option<u32>, disc: Option<u32>) {
        self.track_on_captured_disc |= track.is_some() && local.track.disc_number == disc;
        self.disc_at_captured_track |= disc.is_some() && local.track.tagged_track_number == track;
    }

    fn merge(&mut self, other: Self) {
        self.release_medium |= other.release_medium;
        self.track_on_captured_disc |= other.track_on_captured_disc;
        self.disc_at_captured_track |= other.disc_at_captured_track;
        self.spelling_alternatives
            .extend(other.spelling_alternatives);
    }
}

fn observe_position(
    local: &LocalTrack,
    out: &mut Vec<Observation>,
    track_number: Option<u32>,
    disc_number: Option<u32>,
    authority: &str,
    source: &str,
) {
    observe(
        local,
        out,
        Field::TrackNumber,
        json!(track_number),
        authority,
        source,
    );
    observe(
        local,
        out,
        Field::DiscNumber,
        json!(disc_number),
        authority,
        source,
    );
}

fn complete_musicbrainz_media(release: &AlbumCandidate) -> bool {
    let represented_media = release
        .tracks
        .iter()
        .filter(|track| !is_video_medium(track.media_type.as_deref()))
        .filter_map(|track| track.disc_number)
        .collect::<BTreeSet<_>>();
    let declared_audio_media = release
        .formats
        .iter()
        .filter(|format| !is_video_medium(Some(format)))
        .count();
    0 < declared_audio_media && declared_audio_media <= represented_media.len()
}

fn native_observations(
    local: &LocalTrack,
    candidates: &[AlbumCandidate],
    out: &mut Vec<Observation>,
) -> PositionEvidence {
    let mut support = PositionEvidence::default();
    for release in candidates {
        let (authority, id) = match release.source {
            LookupSource::Musicbrainz => ("MusicBrainz", release.musicbrainz_album_id.as_deref()),
            LookupSource::Discogs => ("Discogs", release.discogs_release_id.as_deref()),
            _ => continue,
        };
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            continue;
        };
        if release
            .album
            .as_deref()
            .is_none_or(|album| !exact_album_identity(album, &local.album))
            || release
                .album_artist
                .as_ref()
                .or(release.artist.as_ref())
                .is_none_or(|artist| !exact_artist_identity(artist, &local.album_artist))
        {
            continue;
        }
        let source = if release.source == LookupSource::Musicbrainz {
            format!("https://musicbrainz.org/release/{id}")
        } else {
            format!("https://www.discogs.com/release/{id}")
        };
        let bound = match release.source {
            LookupSource::Musicbrainz => match local.musicbrainz_release_id.as_deref() {
                Some(captured) => {
                    captured == id
                        && local.discogs_release_id.as_ref().is_none_or(|other_id| {
                            release
                                .linked_discogs_release_id
                                .as_ref()
                                .is_none_or(|linked| linked == other_id)
                        })
                }
                None => local.discogs_release_id.as_ref().is_some_and(|captured| {
                    release.linked_discogs_release_id.as_ref() == Some(captured)
                }),
            },
            LookupSource::Discogs => local.discogs_release_id.as_deref() == Some(id),
            _ => false,
        };
        // The MusicBrainz parser collapses duplicate CD/SACD tracklists for
        // album matching. A release ID alone cannot select one of those discs.
        let complete_media = release.source != LookupSource::Musicbrainz
            || complete_musicbrainz_media(release);
        let mut matched = false;
        for track in &release.tracks {
            if is_video_medium(track.media_type.as_deref()) {
                continue;
            }
            match matched_recording(local, track, release.source == LookupSource::Musicbrainz) {
                RecordingMatch::None => continue,
                RecordingMatch::AlternateSpelling => {
                    observe_position(
                        local,
                        &mut support.spelling_alternatives,
                        track.track_number,
                        track.disc_number,
                        authority,
                        &source,
                    );
                    continue;
                }
                RecordingMatch::Exact => {}
            }
            matched = true;
            support.release_medium |= bound
                && complete_media
                && track.disc_number.is_some()
                && track
                    .media_type
                    .as_ref()
                    .is_some_and(|format| !format.is_empty());
            support.record(local, track.track_number, track.disc_number);
            observe_position(
                local,
                out,
                track.track_number,
                track.disc_number,
                authority,
                &source,
            );
            // Album-level classifications do not establish a recording genre.
            observe(
                local,
                out,
                Field::Genre,
                json!(track.genre),
                authority,
                &source,
            );
        }
        if !matched {
            continue;
        }
        if bound {
            observe(
                local,
                out,
                Field::Year,
                json!(release.year),
                authority,
                &source,
            );
        }
        observe(
            local,
            out,
            Field::AlbumArtist,
            json!(release.album_artist.as_ref().or(release.artist.as_ref())),
            authority,
            &source,
        );
    }
    support
}

fn apple_observations(
    local: &LocalTrack,
    rows: &[AppleTrack],
    out: &mut Vec<Observation>,
) -> PositionEvidence {
    let mut support = PositionEvidence::default();
    for track in rows {
        if track.wrapper_type != "track"
            || track.kind != "song"
            || track.track_id == 0
            || track.collection_id == 0
            || !exact_album_identity(&track.collection_name, &local.album)
        {
            continue;
        }
        let source = format!(
            "https://music.apple.com/us/album/{0}?i={1}",
            track.collection_id, track.track_id
        );
        let remote = TrackCandidate {
            title: Some(track.track_name.clone()),
            artist: Some(track.artist_name.clone()),
            length: Some(track.track_time_millis),
            ..TrackCandidate::default()
        };
        match matched_recording(local, &remote, true) {
            RecordingMatch::None => continue,
            RecordingMatch::AlternateSpelling => {
                observe_position(
                    local,
                    &mut support.spelling_alternatives,
                    track.track_number,
                    track.disc_number,
                    "Apple",
                    &source,
                );
                observe(
                    local, &mut support.spelling_alternatives, Field::Genre,
                    json!(track.primary_genre_name), "Apple", &source,
                );
                continue;
            }
            RecordingMatch::Exact => {}
        }
        support.record(local, track.track_number, track.disc_number);
        observe_position(
            local,
            out,
            track.track_number,
            track.disc_number,
            "Apple",
            &source,
        );
        observe(
            local,
            out,
            Field::Genre,
            json!(track.primary_genre_name),
            "Apple",
            &source,
        );
    }
    support
}

async fn apple_search(
    services: &AutoTagServices<'_>,
    artist: &str,
    album: &str,
) -> Result<Vec<AppleTrack>, String> {
    let term = format!("{artist} {album}");
    apple_rows(
        services,
        "search",
        &[
            ("term", &term),
            ("entity", "song"),
            ("country", "us"),
            ("limit", "100"),
        ],
    )
    .await
}

async fn apple_rows(
    services: &AutoTagServices<'_>,
    endpoint: &str,
    query: &[(&str, &str)],
) -> Result<Vec<AppleTrack>, String> {
    apple_rows_receipted(services, endpoint, query).await.map(|response| response.rows)
}

struct AppleCatalogResponse {
    rows: Vec<AppleTrack>,
    receipt: Value,
}

async fn apple_rows_receipted(
    services: &AutoTagServices<'_>,
    endpoint: &str,
    query: &[(&str, &str)],
) -> Result<AppleCatalogResponse, String> {
    let base = services
        .providers
        .apple_catalog_base()
        .ok_or("catalog_not_configured")?;
    let url = format!("{base}/{endpoint}");
    let mut response = services
        .providers
        .http()
        .get(&url)
        .timeout(Duration::from_secs(9))
        .query(query)
        .send()
        .await
        .map_err(|_| "request_failed")?
        .error_for_status()
        .map_err(|e| {
            e.status().map_or_else(
                || "request_failed".into(),
                |s| format!("http_{}", s.as_u16()),
            )
        })?;
    if response.url().origin()
        != reqwest::Url::parse(&url)
            .map_err(|_| "invalid_url")?
            .origin()
    {
        return Err("unexpected_response_origin".into());
    }
    let status = response.status().as_u16();
    let response_url = response.url().to_string();
    let mut request_url = reqwest::Url::parse(&url).map_err(|_| "invalid_url")?;
    request_url.query_pairs_mut().extend_pairs(query);
    let mut payload = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "body_failed")? {
        if payload.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err("catalog_response_too_large".into());
        }
        payload.extend_from_slice(&chunk);
    }
    #[derive(Deserialize)]
    struct Catalog {
        results: Vec<AppleTrack>,
    }
    let catalog =
        serde_json::from_slice::<Catalog>(&payload).map_err(|_| "invalid_catalog_json")?;
    use crate::infra::hash::Sha256;
    let body = String::from_utf8(payload).map_err(|_| "invalid_catalog_json")?;
    Ok(AppleCatalogResponse { rows:catalog.results, receipt:json!({
        "requestedUrl":request_url.as_str(),"responseUrl":response_url,"httpStatus":status,
        "responseSha256":format!("{:x}",Sha256::digest(body.as_bytes())),"responseBody":body
    }) })
}

// Public response bytes may be identical across queries or artwork URLs.
// Retain each request's receipt while keeping its body digest independently checkable.
pub(super) fn source_cache_identity(request_url: &str, body_sha256: &str) -> String {
    use crate::infra::hash::Sha256;
    format!("{:x}",Sha256::digest(format!("{request_url}\n{body_sha256}").as_bytes()))
}

struct LocalContext {
    tracks: Vec<LocalTrack>,
    album_tracks: Vec<LocalTrack>,
    unbound_guest_tracks: Vec<LocalTrack>,
    credit_tracks: Vec<LocalTrack>,
    anchors: Vec<(String, String, TrackCandidate)>,
}

fn collect_local_context(album: &Path, request: &LookupRequest) -> LocalContext {
    let canonical_album = album.canonicalize().ok();
    let mut tracks = Vec::new();
    let mut album_tracks = Vec::new();
    let mut unbound_guest_tracks = Vec::new();
    let mut credit_tracks = Vec::new();
    let mut anchors = Vec::new();
    for track in &request.tracks {
        let Some(source) = track.source.as_ref() else {
            continue;
        };
        if source.path.parent() != canonical_album.as_deref() {
            continue;
        }
        let Some(name) = source.path.file_name().and_then(|x| x.to_str()) else {
            continue;
        };
        let Ok(media) = read_track_metadata_without_lyrics(&source.path) else {
            continue;
        };
        let fields = Field::ALL
            .into_iter()
            .filter(|field| !field.present(&media))
            .collect::<Vec<_>>();
        let Some(title) = media.album else {
            continue;
        };
        let credits = split_collaborative_artists(&track.artist, &track.artists);
        let make_local = |artist: String| LocalTrack {
            file_name: name.into(),
            fields: fields.clone(),
            binding: source.content_sha256().into(),
            album: title.clone(),
            album_artist: artist,
            year: media.year.clone(),
            track: track.clone(),
            musicbrainz_release_id: media.musicbrainz_album_id.clone(),
            discogs_release_id: media.discogs_release_id.clone(),
        };
        if let [lead, _] = credits.as_slice() {
            if !title.trim().is_empty() && !lead.trim().is_empty()
                && track.title.as_deref().is_some_and(|song| title_key(song) == title_key(&title))
                && media.album_artist.as_deref().is_none_or(|artist| exact_artist_identity(artist, lead))
            {
                // Completed recordings constrain the program on reruns; the
                // missing-field mask still prevents any write to that context.
                credit_tracks.push(make_local(lead.clone()));
            }
        }
        let (artist, unbound_guest) = match (media.album_artist, credits.as_slice()) {
            (Some(artist), _) => (Some(artist), false),
            (None, [_]) => (track.artist.clone(), false),
            (None, [lead, _, ..])
                if request.tracks.len() == 1 && title.ends_with(" - Single")
                    && fields.contains(&Field::TrackNumber) =>
            {
                (Some(lead.clone()), true)
            }
            (None, [lead, _])
                if track.title.as_deref().is_some_and(|song| distributor_year::program_version_title(&title, song, &title))
                    && fields.iter().any(|f| matches!(f, Field::AlbumArtist | Field::Year)) =>
            {
                // The lead is only a search hypothesis. It is kept out of
                // the ordinary album collectors until bound by two sources.
                (Some(lead.clone()), true)
            }
            _ => (None, false),
        };
        let Some(artist) = artist else {
            continue;
        };
        if let Some(year) = media.year.as_deref().filter(|_| !unbound_guest) {
            anchors.push((title.clone(), year.to_owned(), track.clone()));
        }
        if title.trim().is_empty() || artist.trim().is_empty() {
            continue;
        }
        if !unbound_guest {
            album_tracks.push(make_local(artist.clone()));
        }
        if fields.is_empty() { continue; }
        let local = make_local(artist);
        if unbound_guest {
            unbound_guest_tracks.push(local);
        } else {
            tracks.push(local);
        }
    }
    let pending_families: Vec<_> = credit_tracks.iter()
        .filter(|track| track.fields.iter().any(|field| matches!(field, Field::AlbumArtist | Field::Year)))
        .map(|track| (track.album.clone(), track.album_artist.clone())).collect();
    credit_tracks.retain(|track| pending_families.iter().any(|(album, artist)|
        title_key(&track.album) == title_key(album) && exact_artist_identity(&track.album_artist, artist)));
    LocalContext { tracks, album_tracks, unbound_guest_tracks, credit_tracks, anchors }
}

pub(super) async fn album_context(
    album: &Path,
    input: &CatalogEvidence,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Value {
    let Some(request) = input.request.as_ref() else { return Value::Null; };
    let local = collect_local_context(album, request);
    let tracks = match (request.tracks.len(), local.album_tracks.as_slice(), local.unbound_guest_tracks.as_slice()) {
        // A compatible single programme can establish contextual evidence for
        // the complete recording credits even while its album credit is blank.
        (1, [], [guest])
            if guest.fields.contains(&Field::Year)
                && guest.track.title.as_deref().is_some_and(|title| distributor_year::program_version_title(&guest.album, title, &guest.album))
                && super::validated_recording_credit(guest.track.artist.as_deref(), &guest.track.artists)
                    .is_some_and(|credits| credits.len() == 2) =>
        {
            std::slice::from_ref(guest)
        }
        (_, tracks, _) => tracks,
    };
    if tracks.len() != request.tracks.len() {
        return json!({"status":"held","reason":"album_context_inventory_incomplete"});
    }
    match tokio::time::timeout(Duration::from_secs(40),
        distributor_year::gather_album_context(album, tracks, services, cancelled)).await {
        Ok(Ok(context)) => context,
        Ok(Err(reason)) => json!({"status":"held","reason":reason}),
        Err(_) => json!({"status":"unavailable","reason":"deadline"}),
    }
}

pub(super) async fn individual_program_context(
    album: &Path,
    input: &CatalogEvidence,
    order: &[usize],
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
) -> Value {
    let Some(request) = input.request.as_ref().filter(|request| request.tracks.len() > 1) else { return Value::Null; };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    let mut programs = Vec::new();
    let mut attempts = Vec::new();
    for &index in order.iter().take(3) {
        if cancelled.load(Ordering::Acquire) { break; }
        let Some(track) = request.tracks.get(index) else { continue; };
        let Some(source) = track.source.as_ref() else { continue; };
        if super::RecordingSource::capture(&source.path).ok().as_ref() != Some(source) {
            attempts.push(json!({"track":index,"status":"held","reason":"source_changed"}));
            continue;
        }
        let Ok(media) = read_track_metadata_without_lyrics(&source.path) else {
            attempts.push(json!({"track":index,"status":"held","reason":"local_metadata_unavailable"}));
            continue;
        };
        if Field::Year.present(&media) { continue; }
        let subset = CatalogEvidence {request:Some(LookupRequest {
            tracks:vec![track.clone()], ..request.clone()
        }), ..Default::default()};
        match tokio::time::timeout_at(deadline, album_context(album, &subset, services, cancelled)).await {
            Ok(context) => {
                let rows = context["programs"].as_array().cloned().unwrap_or_default();
                attempts.push(json!({"track":index,"status":if rows.is_empty(){context["status"].as_str().unwrap_or("held")}else{"context_found"},
                    "reason":context["reason"].as_str().unwrap_or("no_compatible_individual_program"),
                    "programs":rows.iter().map(|row|row["releaseId"].clone()).collect::<Vec<_>>()}));
                if programs.len() + rows.len() > 3 {
                    return json!({"programs":[],"attempts":attempts,"status":"held",
                        "reason":"excessive_recording_context_alternatives","trackLimit":3});
                }
                for mut context in rows {
                    // Single-file receipt rows omit track from their hash;
                    // retain the exact inputSource and restore the album slot.
                    if let Some(bindings) = context["localBindings"].as_array_mut() {
                        for row in bindings { row["track"] = json!(index); }
                    }
                    programs.push(context);
                }
            }
            Err(_) => { attempts.push(json!({"track":index,"status":"unavailable","reason":"deadline"})); break; }
        }
    }
    json!({"programs":programs,"attempts":attempts,"searchScope":"bounded_not_exhaustive","trackLimit":3,
        "status":if cancelled.load(Ordering::Acquire){"cancelled"}else{"completed"}})
}

pub(super) fn local_note_context(album: &Path, input: &CatalogEvidence) -> Option<Value> {
    let request = input.request.as_ref()?;
    let tracks = collect_local_context(album, request).album_tracks;
    let [local] = tracks.as_slice() else { return None; };
    if request.tracks.len() != 1 || !local.fields.contains(&Field::Year) { return None; }
    distributor_year::local_note_context(album, &local.album, local.track.artist.as_deref()?)
}

pub(super) async fn gather(
    album: &Path,
    input: &CatalogEvidence,
    services: &AutoTagServices<'_>,
    cancelled: &AtomicBool,
    musicbrainz_retry: Option<ProviderRetryContext>,
) -> FieldEvidence {
    let mut observations = Vec::new();
    let mut year_anchors = Vec::new();
    let mut diagnostic =
        json!({"stage":"field_evidence","reason":"no_compatible_provider_occurrence"});
    let Some(request) = input.request.as_ref() else {
        return FieldEvidence {
            observations,
            diagnostic,
            hold_reason: "no_provider_evidence",
            year_anchors,
        };
    };
    let LocalContext { tracks, unbound_guest_tracks, credit_tracks, anchors, .. } =
        collect_local_context(album, request);
    // A bounded album task queries one product family. Mixed albums still
    // receive field-level holds, while existing in-run donors can be used.
    let identities: BTreeSet<_> = tracks
        .iter()
        .map(|row| {
            (
                normalized_release_identity(&row.album),
                normalized_release_identity(&row.album_artist),
            )
        })
        .collect();
    let mut supplemental = Vec::new();
    let mut apple = Vec::new();
    if identities.len() == 1 && !cancelled.load(Ordering::Acquire) {
        let first = &tracks[0];
        let album_term = normalized_release_identity(&first.album);
        match apple_search(services, &first.album_artist, &album_term).await {
            Ok(rows) => {
                diagnostic["apple"] = json!({"status":"available", "returned":rows.len()});
                apple = rows;
            }
            Err(error) => diagnostic["apple"] = json!({"status":"unavailable","reason":error}),
        }
        // A collaborator display used by the main search can hide a verified
        // album artist. Try one bounded alternate catalog query under that
        // artist when Apple found a compatible occurrence and the native
        // candidates offer no release-level observation.
        let mut existing = Vec::new();
        let mut retail = Vec::new();
        for local in &tracks {
            native_observations(local, &input.candidates, &mut existing);
            apple_observations(local, &apple, &mut retail);
        }
        if !retail.is_empty()
            && !cancelled.load(Ordering::Acquire)
            && !existing.iter().any(|row| row.authority == "MusicBrainz")
            && request
                .artist_hint
                .as_deref()
                .is_some_and(|hint| !exact_artist_identity(hint, &first.album_artist))
        {
            let client = MusicBrainzClient::at(
                services.providers.http(),
                services.providers.musicbrainz_base(),
            );
            match tokio::time::timeout(
                Duration::from_secs(12),
                client.search_album_result(&first.album_artist, &album_term, 3),
            )
            .await
            {
                Ok(Ok(albums)) => {
                    diagnostic["musicbrainzAlbumArtist"] =
                        json!({"status":"available","returned":albums.len()});
                    supplemental.extend(albums.into_iter().map(musicbrainz_candidate));
                }
                Ok(Err(_)) => {
                    diagnostic["musicbrainzAlbumArtist"] = json!({"status":"unavailable"})
                }
                Err(_) => {
                    diagnostic["musicbrainzAlbumArtist"] =
                        json!({"status":"unavailable","reason":"deadline"})
                }
            }
        }
    }
    let program_evidence = if identities.len() == 1
        && request.selected_disc_number.is_none_or(|disc| disc == 1)
        && !cancelled.load(Ordering::Acquire)
    {
        interlude_program::gather(
            &tracks,
            &anchors,
            &input.candidates,
            &supplemental,
            services,
            cancelled,
        )
        .await
    } else {
        Default::default()
    };
    let mut withheld_remix_positions = BTreeSet::new();
    let mut bound_remix_observations = Vec::new();
    if identities.len() == 1
        && tracks.len() == request.tracks.len()
        && request.selected_disc_number.is_none_or(|disc| disc == 1)
        && !cancelled.load(Ordering::Acquire)
    {
        let remixes = remix_program::gather(
            album,
            &tracks,
            input.candidates.iter().chain(&supplemental),
            &apple,
            services,
            cancelled,
        ).await;
        if !remixes.diagnostic.is_null() {
            diagnostic["remixPrograms"] = remixes.diagnostic;
        }
        withheld_remix_positions = remixes.withheld_positions;
        for row in remixes.observations {
            // Edition-bound votes replace the unscoped catalog positions.
            if withheld_remix_positions.contains(&(row.file_name.clone(), row.field)) {
                bound_remix_observations.push(row);
            } else {
                observations.push(row);
            }
        }
    }
    diagnostic["interludePrograms"] = program_evidence.diagnostic;
    if let [local] = tracks.as_slice() {
        if request.tracks.len() == 1
            && request.selected_disc_number.is_none_or(|disc| disc == 1)
            && !cancelled.load(Ordering::Acquire)
        {
            let evidence = single_program::gather(
                album, local, &input.candidates, &supplemental, services, cancelled, musicbrainz_retry,
            ).await;
            diagnostic["singleTrackProgram"] = evidence.diagnostic;
            observations.extend(evidence.observations);
            let evidence = linked_single::gather(
                album, local, &apple, input.candidates.iter().chain(&supplemental), services, cancelled,
            ).await;
            if !evidence.diagnostic.is_null() {
                diagnostic["linkedDigitalSingle"] = evidence.diagnostic;
            }
            observations.extend(evidence.observations);
            match tokio::time::timeout(
                Duration::from_secs(45),
                catalog_single_year::gather(album, local, services, cancelled),
            )
            .await
            {
                Ok(Ok(evidence)) => {
                    if !evidence.diagnostic.is_null() {
                        diagnostic["catalogSingleYear"] = evidence.diagnostic;
                    }
                    observations.extend(evidence.observations);
                }
                Ok(Err(reason)) => diagnostic["catalogSingleYear"] =
                    json!({"status":"held","reason":reason}),
                Err(_) => diagnostic["catalogSingleYear"] =
                    json!({"status":"held","reason":"deadline"}),
            }
            match tokio::time::timeout(
                Duration::from_secs(60),
                distributor_year::gather_remix_year(
                    album, local, input.candidates.iter().chain(&supplemental), services, cancelled,
                ),
            )
            .await
            {
                Ok(Ok(evidence)) => {
                    if !evidence.diagnostic.is_null() {
                        diagnostic["distributorRemixYear"] = evidence.diagnostic;
                    }
                    observations.extend(evidence.observations);
                }
                Ok(Err(reason)) => diagnostic["distributorRemixYear"] =
                    json!({"status":"held","reason":reason}),
                Err(_) => diagnostic["distributorRemixYear"] =
                    json!({"status":"held","reason":"deadline"}),
            }
            match tokio::time::timeout(
                Duration::from_secs(60),
                distributor_year::gather_recorded_single(album, local, services, cancelled),
            ).await {
                Ok(Ok(evidence)) => {
                    if !evidence.diagnostic.is_null() {
                        diagnostic["recordedDigitalSingle"] = evidence.diagnostic;
                    }
                    observations.extend(evidence.observations);
                }
                Ok(Err(reason)) => diagnostic["recordedDigitalSingle"] =
                    json!({"status":"held","reason":reason}),
                Err(_) => diagnostic["recordedDigitalSingle"] =
                    json!({"status":"held","reason":"deadline"}),
            }
        }
    }
    let mut unbound_discs = Vec::new();
    let mut companion_conflicts = Vec::new();
    let mut catalog_track_positions_observed = false;
    for local in &tracks {
        let start = observations.len();
        let mut support = native_observations(local, &input.candidates, &mut observations);
        support.merge(native_observations(local, &supplemental, &mut observations));
        support.merge(apple_observations(local, &apple, &mut observations));
        // A position withheld for edition/companion review is still evidence
        // of a catalog order, not an empty-provider result on a later run.
        catalog_track_positions_observed |= observations[start..]
            .iter().any(|row| row.field == Field::TrackNumber);
        let track_conflict = local.track.disc_number.is_some() && !support.track_on_captured_disc;
        let disc_conflict =
            local.track.tagged_track_number.is_some() && !support.disc_at_captured_track;
        let mut held = Vec::new();
        let mut conflicts = Vec::new();
        let local_observations = observations.split_off(start);
        for o in local_observations {
            if (o.field == Field::TrackNumber && track_conflict)
                || (o.field == Field::DiscNumber && disc_conflict)
            {
                conflicts.push(json!({"field":o.field,"value":o.value,"source":o.source}));
            } else if o.field == Field::DiscNumber && !support.release_medium {
                held.push(json!({"value":o.value,"source":o.source}));
            } else {
                observations.push(o);
            }
        }
        // Spelling variants can expose a possible competing program. Only
        // exact matches may supply affirmative votes or establish a medium.
        // Alternate genres likewise enter only as conflicting classifications,
        // never as an agreeing or alternate-only consensus vote.
        let conflicting_spellings: Vec<_> = support
            .spelling_alternatives
            .into_iter()
            .filter(|alternate| {
                observations[start..]
                    .iter()
                    .any(|exact| exact.field == alternate.field && exact.value != alternate.value)
            })
            .collect();
        observations.extend(conflicting_spellings);
        if identities.len() == 1 && local.fields.contains(&Field::AlbumArtist) {
            match edit_credit::gather(
                local,
                &observations[start..],
                input.candidates.iter().chain(&supplemental),
                services,
                cancelled,
            ).await {
                Ok(Some(credit)) => observations.push(credit),
                Ok(None) => {}
                Err(reason) => diagnostic["retailEditCredit"] =
                    json!({"status":"unavailable","reason":reason}),
            }
        }
        if !held.is_empty() {
            unbound_discs.push(json!({"fileName":local.file_name,"observations":held}));
        }
        if !conflicts.is_empty() {
            companion_conflicts.push(json!({"fileName":local.file_name,"observations":conflicts}));
        }
    }
    observations.extend(program_evidence.observations);
    if identities.len() == 1
        && tracks.len() == request.tracks.len()
        && request.selected_disc_number.is_none()
    {
        match distributor_year::gather(album, &tracks, services, cancelled).await {
            Ok(evidence) => {
                if !evidence.diagnostic.is_null() {
                    diagnostic["distributorYear"] = evidence.diagnostic;
                }
                observations.extend(evidence.observations);
            }
            Err(reason) => diagnostic["distributorYear"] =
                json!({"status":"unavailable","reason":reason}),
        }
    }
    if request.selected_disc_number.is_none() {
        match tokio::time::timeout(
            Duration::from_secs(55),
            distributor_year::gather_archived_medium(album, &tracks, &input.candidates, services, cancelled),
        ).await {
            Ok(Ok(evidence)) if !evidence.diagnostic.is_null() => {
                diagnostic["archivedMediumProgram"] = evidence.diagnostic;
                observations.extend(evidence.observations);
            }
            Ok(Ok(_)) => {}
            Ok(Err(reason)) => diagnostic["archivedMediumProgram"] =
                json!({"status":"held","reason":reason}),
            Err(_) => diagnostic["archivedMediumProgram"] =
                json!({"status":"held","reason":"deadline"}),
        }
        if let (1, [local]) = (request.tracks.len(), unbound_guest_tracks.as_slice()) {
            match distributor_year::gather_single_position(album, local, services, cancelled).await {
                Ok(evidence) => {
                    if !evidence.diagnostic.is_null() {
                        diagnostic["distributorSinglePosition"] = evidence.diagnostic;
                    }
                    observations.extend(evidence.observations);
                }
                Err(reason) => diagnostic["distributorSinglePosition"] =
                    json!({"status":"held","reason":reason}),
            }
        }
        match distributor_year::gather_credits(&credit_tracks, services, cancelled).await {
            Ok(evidence) => {
                if !evidence.diagnostic.is_null() {
                    diagnostic["distributorCredits"] = evidence.diagnostic;
                }
                observations.extend(evidence.observations);
            }
            Err(reason) => diagnostic["distributorCredits"] =
                json!({"status":"unavailable","reason":reason}),
        }
        match distributor_year::gather_occurrence(album, &tracks, services, cancelled).await {
            Ok(evidence) => {
                year_anchors = evidence.year_anchors;
                if !evidence.diagnostic.is_null() {
                    diagnostic["distributorOccurrence"] = evidence.diagnostic;
                }
                observations.retain(|row| {
                    !evidence.withheld_positions.contains(&(row.file_name.clone(), row.field))
                });
                bound_remix_observations.retain(|row| {
                    !evidence.withheld_positions.contains(&(row.file_name.clone(), row.field))
                });
                observations.extend(evidence.observations);
            }
            Err(reason) => diagnostic["distributorOccurrence"] =
                json!({"status":"unavailable","reason":reason}),
        }
    }
    if !withheld_remix_positions.is_empty() {
        observations.retain(|row| {
            !withheld_remix_positions.contains(&(row.file_name.clone(), row.field))
        });
    }
    observations.extend(bound_remix_observations);
    diagnostic["unboundDiscEvidence"] = json!(unbound_discs);
    diagnostic["companionPositionConflicts"] = json!(companion_conflicts);
    diagnostic["catalogTrackPositionsObserved"] = json!(catalog_track_positions_observed);
    diagnostic["matches"] = json!(observations.len());
    diagnostic["nativeCandidates"] = json!(input.candidates.len());
    diagnostic["nativeAuthorities"] = json!(input
        .candidates
        .iter()
        .map(|c| lookup_source_name(c.source))
        .collect::<BTreeSet<_>>());
    let hold_reason = if tracks.is_empty() {
        "missing_local_identity"
    } else if matches!(
        diagnostic["remixPrograms"]["status"].as_str(),
        Some("international_search_unavailable" | "international_lookup_unavailable")
    ) || (diagnostic["apple"]["status"] == "unavailable" && observations.is_empty()) {
        "field_catalog_unavailable"
    } else {
        "no_compatible_provider_occurrence"
    };
    diagnostic["reason"] = json!(if observations.is_empty() {
        hold_reason
    } else {
        "field_observations_available"
    });
    FieldEvidence {
        observations,
        diagnostic,
        hold_reason,
        year_anchors,
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn individual_program_context_preserves_populated_years_source_identity_and_budget() {
        use super::*;
        use super::super::{tests::{temp_root,corpus_wav},build_lookup_request,RecordingSource,WriteQueue};
        use crate::commands::mutations::write_track_queued;
        use crate::state::{providers::ProviderState,sqlite::CacheState};
        let root=temp_root(); let album=root.join("Other Artist/Collection");
        std::fs::create_dir_all(&album).unwrap(); let queue=WriteQueue::default();
        for (index,title) in ["A","B","C","D"].into_iter().enumerate() {
            let path=album.join(format!("{title}.wav"));std::fs::copy(corpus_wav(),&path).unwrap();
            write_track_queued(&queue,path,serde_json::from_value(json!({
                "title":title,"artist":"Other Artist","album":"Collection",
                "year":if index==0{json!("2020")}else{Value::Null},
            })).unwrap()).await.unwrap();
        }
        let mut request=build_lookup_request(&album).unwrap();
        for track in &mut request.tracks {
            track.source=Some(RecordingSource::capture(&album.join(format!("{}.wav",track.title.as_deref().unwrap()))).unwrap());
        }
        let changed=album.join("C.wav");let mut bytes=std::fs::read(&changed).unwrap();bytes.push(0);std::fs::write(&changed,bytes).unwrap();
        let providers=ProviderState::new();let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let evidence=CatalogEvidence{request:Some(request),..Default::default()};
        let services=AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")};
        let result=individual_program_context(&album,&evidence,&[0,1,2,3],&services,&AtomicBool::new(false)).await;
        let attempts=result["attempts"].as_array().unwrap();
        assert_eq!(attempts.iter().map(|row|row["track"].as_u64().unwrap()).collect::<Vec<_>>(),vec![1,2],
            "populated A is not researched and D cannot escape the three-slot bound");
        assert_eq!(attempts[1]["reason"],"source_changed");
        assert_eq!(result["programs"],json!([]));
        assert_eq!(read_track_metadata_without_lyrics(&album.join("A.wav")).unwrap().year.as_deref(),Some("2020"));
        let cancelled=individual_program_context(&album,&evidence,&[1],&services,&AtomicBool::new(true)).await;
        assert_eq!(cancelled["status"],"cancelled");assert_eq!(cancelled["attempts"],json!([]));
    }

    #[tokio::test]
    async fn compilation_context_holds_when_any_local_row_was_omitted() {
        use super::*;
        use super::super::{tests::{temp_root,corpus_wav},build_lookup_request,RecordingSource,WriteQueue};
        use crate::commands::mutations::write_track_queued;
        use crate::state::{providers::ProviderState,sqlite::CacheState};
        let root=temp_root();let album=root.join("Solo/Collection");std::fs::create_dir_all(&album).unwrap();
        let album=album.canonicalize().unwrap();let queue=WriteQueue::default();
        for i in 0..5 {
            let path=album.join(format!("Song {i}.wav"));std::fs::copy(corpus_wav(),&path).unwrap();
            write_track_queued(&queue,path,serde_json::from_value(json!({
                "title":format!("Song {i}"),"artist":"Solo","albumArtist":"Solo",
                "album":if i==4 {Value::Null}else{json!("Collection")},
            })).unwrap()).await.unwrap();
        }
        let mut request=build_lookup_request(&album).unwrap();
        for row in &mut request.tracks {row.source=Some(RecordingSource::capture(&album.join(format!("{}.wav",row.title.as_deref().unwrap()))).unwrap());}
        assert_eq!(request.tracks.len(),5);
        let providers=ProviderState::new();let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
        let diagnostic=album_context(&album,&CatalogEvidence{request:Some(request),..Default::default()},
            &AutoTagServices{providers:&providers,cache:&cache,queue:&queue,alias_file:&root.join("aliases.json")},
            &AtomicBool::new(false)).await;
        assert_eq!(diagnostic["reason"],json!("album_context_inventory_incomplete"),
            "a silently omitted fifth file must hold album-wide context before it can supply that file's year");
    }

    #[tokio::test]
    async fn single_recording_context_accepts_complete_guests_with_or_without_album_artist() {
        use super::*;
        use super::super::{build_lookup_request, tests::{corpus_wav, temp_root}, RecordingSource, WriteQueue};
        use crate::commands::mutations::write_track_queued;
        use crate::state::{providers::ProviderState, sqlite::CacheState};
        let root = temp_root();
        let caption = "Telephone (Official Instrumental with Background Vocals)";
        let album = root.join("Lady Gaga").join(caption);
        std::fs::create_dir_all(&album).unwrap();
        let path = album.join("Telephone.wav");
        std::fs::copy(corpus_wav(), &path).unwrap();
        let queue = WriteQueue::default();
        let providers = ProviderState::new(); // Apple is disabled in tests.
        let cache = CacheState::new_in(root.join("cache"));
        let services = AutoTagServices { providers:&providers, cache:&cache, queue:&queue, alias_file:&root.join("aliases.json") };
        for (album_artist, performer, title, admitted) in [
            (Some("Lady Gaga"), "Lady Gaga&Beyoncé", "Telephone(Official Instrumental with Background Vocals)", true),
            (None, "Lady Gaga&Beyoncé", "Telephone(Official Instrumental with Background Vocals)", true),
            (None, "Lady Gaga&Beyoncé", "Telephone", true),
            (None, "Lady Gaga&Beyoncé", "Telephone (Full Vocal)", false),
            (None, "Unrelated Artist", "Telephone(Official Instrumental with Background Vocals)", false),
        ] {
            write_track_queued(&queue, path.clone(), serde_json::from_value(json!({
                "title":title,"artist":performer,"artists":["Lady Gaga","Beyoncé"],"album":caption,
                "albumArtist":album_artist,"discNumber":1,"trackNumber":1,"genre":"Pop"
            })).unwrap()).await.unwrap();
            let mut request = build_lookup_request(&album).unwrap();
            request.tracks[0].source = Some(RecordingSource::capture(&path).unwrap());
            let before = std::fs::read(&path).unwrap();
            let local = collect_local_context(&album, &request);
            if album_artist.is_none() {
                assert!(local.tracks.is_empty() && local.album_tracks.is_empty(),
                    "admitting programme estimates must not relax factual field eligibility");
            }
            let evidence = CatalogEvidence { request:Some(request), ..Default::default() };
            let context = album_context(&album, &evidence, &services, &AtomicBool::new(true)).await;
            if admitted {
                assert!(context.is_null(),
                    "eligible inventory should reach the existing bounded programme collector even when album artist is missing: {context}");
            } else {
                assert_eq!(context["reason"], "album_context_inventory_incomplete");
            }
            assert_eq!(std::fs::read(&path).unwrap(), before, "distributor context is read-only");
        }
    }

    #[tokio::test]
    async fn completed_guest_companion_remains_context_for_a_missing_year() {
        use super::*;
        use super::super::{tests::{temp_root,corpus_wav},build_lookup_request,RecordingSource,WriteQueue};
        use crate::commands::mutations::write_track_queued;
        let root=temp_root(); let album=root.join("Beyoncé/Party");
        std::fs::create_dir_all(&album).unwrap();let album=album.canonicalize().unwrap();
        let queue=WriteQueue::default();
        for (name,artist,aa,year) in [
            ("Andre","Beyoncé featuring André 3000",Some("Beyonce\u{301}"),None),
            ("Cole","Beyoncé featuring J. Cole",Some("Beyoncé"),Some("2011")),
            ("Brown","Chris Brown featuring Usher & Gucci Mane",None,None),
            ("Live","Beyoncé",None,Some("2019")),
            ("Other","Another featuring Guest",Some("Someone Else"),None),
            ("CompleteOther","Other Lead featuring Other Guest",Some("Other Lead"),Some("2010")),
        ] {
            let path=album.join(format!("{name}.wav"));std::fs::copy(corpus_wav(),&path).unwrap();
            write_track_queued(&queue,path,serde_json::from_value(json!({"title":"Party","album":"Party",
                "artist":artist,"albumArtist":aa,"year":year,"genre":"Pop","discNumber":1,"trackNumber":1})).unwrap()).await.unwrap();
        }
        let mut request=build_lookup_request(&album).unwrap();
        for row in &mut request.tracks {
            row.source=Some(RecordingSource::capture(&album.join(format!("{}.wav",match row.artist.as_deref().unwrap() {
                "Beyoncé featuring André 3000"=>"Andre","Beyoncé featuring J. Cole"=>"Cole",
                "Chris Brown featuring Usher & Gucci Mane"=>"Brown","Beyoncé"=>"Live",
                "Other Lead featuring Other Guest"=>"CompleteOther",_=>"Other"}))).unwrap());
        }
        let context=collect_local_context(&album,&request);
        assert!(context.album_tracks.iter().any(|r|r.file_name=="Cole.wav" && r.fields.is_empty()),
            "completed context must also remain available to compilation research after partial fills");
        let names: BTreeSet<_>=context.credit_tracks.iter().map(|r|r.file_name.as_str()).collect();
        assert_eq!(names,BTreeSet::from(["Andre.wav","Cole.wav"]),
            "completed companion and Unicode-equivalent lead credit must survive rerun routing; unrelated credits cannot join");
        assert!(context.credit_tracks.iter().find(|r|r.file_name=="Cole.wav").unwrap().fields.is_empty(),
            "context does not authorize rewriting completed fields");
        assert_eq!(context.credit_tracks.iter().find(|r|r.file_name=="Andre.wav").unwrap().fields,vec![Field::Year]);
        let mut observations=Vec::new();
        for local in &context.credit_tracks {
            observe(local,&mut observations,Field::Year,json!("2011"),"fixture","https://example.org/year");
            observe(local,&mut observations,Field::AlbumArtist,json!("Beyoncé"),"fixture","https://example.org/credit");
        }
        assert_eq!(observations.len(),1);
        assert_eq!(observations[0].file_name,"Andre.wav");
        assert_eq!(observations[0].field,Field::Year);
        write_track_queued(&queue,album.join("Cole.wav"),serde_json::from_value(json!({"year":"2012"})).unwrap()).await.unwrap();
        assert_eq!(collect_local_context(&album,&request).credit_tracks.iter().find(|r|r.file_name=="Cole.wav").unwrap().year.as_deref(),Some("2012"),
            "the collector must receive an existing conflicting year so its program-year guard can hold it");
        write_track_queued(&queue,album.join("Andre.wav"),serde_json::from_value(json!({"year":"2011"})).unwrap()).await.unwrap();
        assert!(collect_local_context(&album,&request).credit_tracks.is_empty(),
            "a completed pair must not trigger research just because unrelated songs still have gaps");
        write_track_queued(&queue,album.join("Andre.wav"),serde_json::from_value(json!({"year":null,"albumArtist":"Another"})).unwrap()).await.unwrap();
        assert!(collect_local_context(&album,&request).credit_tracks.iter().all(|r|r.file_name!="Andre.wav"),
            "a conflicting existing album artist cannot become a provisional lead");
    }

    #[test]
    fn accent_variant_genres_are_counterevidence_not_affirmative_recording_votes() {
        use super::*;
        let local = LocalTrack {
            file_name:"Déjà-vu.flac".into(),fields:vec![Field::Genre,Field::TrackNumber],
            binding:"hash".into(),album:"Sessions".into(),album_artist:"Solo".into(),year:None,
            musicbrainz_release_id:None,discogs_release_id:None,
            track:TrackCandidate{title:Some("Déjà-vu".into()),artist:Some("Solo".into()),
                length:Some(200.0),..Default::default()},
        };
        let row = |id,title:&str,genre:&str| AppleTrack {
            wrapper_type:"track".into(),kind:"song".into(),collection_id:1,track_id:id,
            collection_name:"Sessions".into(),artist_name:"Solo".into(),track_name:title.into(),
            track_time_millis:200000.0,track_number:Some(id as u32),primary_genre_name:genre.into(),
            ..Default::default()
        };
        let mut exact=Vec::new();
        let mut wrong_artist=row(14,"Deja Vu","Jazz");
        wrong_artist.artist_name="Another Artist".into();
        let mut wrong_duration=row(15,"Deja Vu","Blues");
        wrong_duration.track_time_millis=250000.0;
        let alternate=apple_observations(&local,&[
            row(1,"Déjà-vu","Pop"),row(12,"Deja Vu","Soul"),
            row(13,"Deja Vu (Remix)","Dance"),wrong_artist,wrong_duration],&mut exact);
        assert_eq!(exact.iter().filter(|r|r.field==Field::Genre).map(|r|r.value.clone())
            .collect::<Vec<_>>(),vec![json!("Pop")]);
        let genres:Vec<_>=alternate.spelling_alternatives.iter().filter(|r|r.field==Field::Genre).collect();
        assert_eq!(genres.len(),1,"compatible accent variants must retain a competing classification; a remix must not");
        assert_eq!(genres[0].value,json!("Soul"));
        assert_eq!(genres[0].source,"https://music.apple.com/us/album/1?i=12");
    }

    #[tokio::test]
    async fn genre_alternatives_use_real_collection_and_stay_held_without_opt_in() {
        use super::*;
        use super::super::{fields,build_lookup_request,RecordingSource,WriteQueue,
            tests::{temp_root,corpus_wav}};
        use crate::commands::mutations::write_track_queued;
        use crate::state::{providers::ProviderState,sqlite::CacheState};
        for (exact,alternative,expected) in [(true,"Soul",2),(false,"Soul",0),(true,"Pop",1)] {
            let root=temp_root();let album=root.join("Solo/Sessions");
            std::fs::create_dir_all(&album).unwrap();let album=album.canonicalize().unwrap();
            let file=album.join("track.wav");
            std::fs::copy(corpus_wav(),&file).unwrap();let queue=WriteQueue::default();
            write_track_queued(&queue,file.clone(),serde_json::from_value(json!({
                "title":"Déjà-vu","artist":"Solo","albumArtist":"Solo","album":"Sessions",
                "trackNumber":1,"discNumber":1,"year":"2007","genre":null
            })).unwrap()).await.unwrap();
            let before=std::fs::read(&file).unwrap();
            assert!(!Field::Genre.present(&read_track_metadata_without_lyrics(&file).unwrap()));
            let duration=read_track_metadata_without_lyrics(&file).unwrap().duration;
            let (base,stop,server)=super::super::collection_tests::review_fixture_server(move |request| {
                let body=if request.starts_with("GET /apple/search?") {
                    let row=|id,title,genre|json!({"wrapperType":"track","kind":"song","collectionId":1,
                        "trackId":id,"collectionName":"Sessions","artistName":"Solo","trackName":title,
                        "trackTimeMillis":duration*1000.0,"primaryGenreName":genre});
                    let mut rows=vec![row(12,"Deja Vu",alternative)];
                    if exact {rows.push(row(1,"Déjà-vu","Pop"));}
                    json!({"results":rows})
                } else {json!({"count":0,"artists":[],"releases":[],"results":[]})};
                ("200 OK".into(),body.to_string())
            });
            let providers=ProviderState::at(reqwest::Client::new(),&format!("{base}/mb"),&format!("{base}/dg"))
                .with_apple_catalog(&format!("{base}/apple"));
            let cache=CacheState::new_in(root.join("cache"));assert!(cache.initialize(None));
            let mut request=build_lookup_request(&album).unwrap();
            assert_eq!(request.tracks.len(),1);
            request.tracks[0].source=Some(RecordingSource::capture(&file).unwrap());
            let input=CatalogEvidence{request:Some(request),..Default::default()};
            let evidence=gather(&album,&input,&AutoTagServices{providers:&providers,cache:&cache,queue:&queue,
                alias_file:&root.join("aliases.json")},&AtomicBool::new(false),None).await;
            drop(stop);server.join().unwrap();
            assert_eq!(evidence.observations.iter().filter(|r|r.field==Field::Genre).count(),expected,
                "alternate-only and agreeing rows cannot add affirmative genre evidence: {}",evidence.diagnostic);
            let report=fields::review_album(&album,fields::FieldReviewRequest{apply:true,
                observations:evidence.observations},&queue,&AtomicBool::new(false)).await.unwrap();
            assert_eq!(report.written,0,"classification alternatives require opted-in judgment");
            assert_eq!(std::fs::read(&file).unwrap(),before);
        }
    }

    #[tokio::test]
    async fn a_provider_match_that_fills_no_gap_does_not_authorize_retagging() {
        use super::super::{tests::temp_root, RecordingSource};
        use crate::commands::mutations::{write_track_queued, Patch, TrackPatch};
        use crate::state::write_queue::WriteQueue;

        let root = temp_root();
        let path = root.join("song.wav");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../test/fixtures/tauri/media-corpus/minimal.wav"),
            &path,
        ).unwrap();
        write_track_queued(&WriteQueue::default(), path.clone(), TrackPatch {
            title: Patch::Value("Original Casing".into()), artist: Patch::Value("Artist".into()),
            album: Patch::Value("Album".into()), album_artist: Patch::Value("Artist".into()),
            track_number: Patch::Value(1), disc_number: Patch::Value(1), year: Patch::Value("2008".into()),
            ..Default::default()
        }).await.unwrap();
        let request = LookupRequest {
            tracks: vec![TrackCandidate { source: Some(RecordingSource::capture(&path).unwrap()), ..Default::default() }],
            ..Default::default()
        };
        let mut candidate = AlbumCandidate {
            album: Some("Album".into()), musicbrainz_artist_id: Some("irrelevant-id".into()),
            tracks: vec![TrackCandidate { title: Some("Original casing".into()), ..Default::default() }],
            ..Default::default()
        };
        assert!(leaves_all_gaps(&request, &candidate).unwrap());
        candidate.genre = Some("Soul".into());
        assert!(!leaves_all_gaps(&request, &candidate).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shorter_spoken_interlude_credit_needs_local_preview() {
        let local = LocalTrack {
            file_name: "follow me.flac".into(),
            fields: vec![Field::TrackNumber, Field::DiscNumber, Field::Year],
            binding: "hash".into(),
            album: "Album".into(),
            album_artist: "Artist".into(),
            year: None,
            track: TrackCandidate {
                title: Some("follow me (simba & rafiki interlude)".into()),
                artist: Some("John Kani".into()),
                length: Some(31.39),
                ..Default::default()
            },
            musicbrainz_release_id: None,
            discogs_release_id: None,
        };
        let remote = AppleTrack {
            wrapper_type: "track".into(),
            kind: "song".into(),
            collection_id: 1,
            track_id: 2,
            collection_name: "Album".into(),
            artist_name: "Donald Glover & John Kani".into(),
            track_name: "follow me (simba & rafiki interlude)".into(),
            track_time_millis: 31392.0,
            track_number: Some(18),
            disc_number: Some(1),
            ..Default::default()
        };
        let mut votes = Vec::new();
        apple_observations(&local, std::slice::from_ref(&remote), &mut votes);
        assert!(
            votes.is_empty(),
            "the retailer credit cannot replace the local artist"
        );
        assert!(
            interlude_program::eligible_clip(&local, &remote),
            "the ordinary collector must be able to corroborate this existing partial credit"
        );
    }
    use super::*;
    #[test]
    fn a_retail_album_observation_matches_a_recording_without_using_its_position() {
        let local = LocalTrack {
            file_name: "a.flac".into(),
            fields: vec![Field::TrackNumber],
            binding: "hash".into(),
            album: "Here I Stand (Deluxe Version)".into(),
            album_artist: "Usher".into(),
            year: None,
            musicbrainz_release_id: None,
            discogs_release_id: None,
            track: TrackCandidate {
                artist: Some("Usher & Jeezy".into()),
                title: Some("Love in This Club".into()),
                length: Some(259.7),
                tagged_track_number: Some(99),
                ..TrackCandidate::default()
            },
        };
        let mut row = AppleTrack {
            wrapper_type: "track".into(),
            kind: "song".into(),
            collection_id: 1,
            track_id: 2,
            collection_name: "Here I Stand".into(),
            artist_name: "USHER".into(),
            track_name: "Love in This Club (feat. Young Jeezy)".into(),
            track_time_millis: 259720.0,
            track_number: Some(2),
            ..AppleTrack::default()
        };
        let mut observations = Vec::new();
        apple_observations(&local, std::slice::from_ref(&row), &mut observations);
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].value, json!(2));
        row.track_name = "Love in This Club, Part II".into();
        apple_observations(&local, &[row], &mut observations);
        assert_eq!(observations.len(), 1);
    }
    #[test]
    fn field_evidence_retains_audio_positions_when_video_and_repeated_audio_coexist() {
        let mut local = LocalTrack {
            file_name: "track.flac".into(),
            fields: vec![Field::TrackNumber, Field::DiscNumber],
            binding: "hash".into(),
            album: "B’Day (Deluxe Edition)".into(),
            album_artist: "Beyoncé".into(),
            year: None,
            musicbrainz_release_id: None,
            discogs_release_id: None,
            track: TrackCandidate {
                title: Some("Upgrade U".into()),
                artist: Some("Beyoncé".into()),
                length: Some(273.134),
                ..Default::default()
            },
        };
        local.track.disc_number = Some(2); // An unreliable existing tag cannot conceal alternatives.
        let occurrence = |track, disc, format: &str| TrackCandidate {
            title: local.track.title.clone(),
            artist: local.track.artist.clone(),
            length: Some(272_255.0),
            track_number: Some(track),
            disc_number: Some(disc),
            media_type: Some(format.into()),
            ..Default::default()
        };
        let release = AlbumCandidate {
            album: Some(local.album.clone()),
            album_artist: Some(local.album_artist.clone()),
            musicbrainz_album_id: Some("hong-kong-release".into()),
            source: LookupSource::Musicbrainz,
            tracks: vec![
                occurrence(5, 1, "DVD-Video"),
                occurrence(6, 2, "CD"),
                occurrence(7, 3, "CD"),
            ],
            ..Default::default()
        };
        let mut evidence = Vec::new();
        native_observations(&local, &[release], &mut evidence);
        let values = |field| {
            evidence
                .iter()
                .filter(move |o| o.field == field)
                .map(|o| o.value.as_u64().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(values(Field::TrackNumber), vec![6, 7]);
        assert_eq!(values(Field::DiscNumber), vec![2, 3]);
    }

    #[test]
    fn alternate_latin_spelling_keeps_a_competing_position_visible() {
        let local = LocalTrack {
            file_name: "track.flac".into(),
            fields: vec![Field::TrackNumber],
            binding: "hash".into(),
            album: "B’Day (Deluxe Edition)".into(),
            album_artist: "Beyoncé".into(),
            year: None,
            track: TrackCandidate {
                title: Some("Déjà-vu".into()),
                artist: Some("Beyoncé".into()),
                length: Some(240.347),
                disc_number: Some(1),
                ..Default::default()
            },
            musicbrainz_release_id: None,
            discogs_release_id: None,
        };
        let release = AlbumCandidate {
            album: Some(local.album.clone()),
            album_artist: Some(local.album_artist.clone()),
            musicbrainz_album_id: Some("reviewed-cd".into()),
            source: LookupSource::Musicbrainz,
            tracks: vec![TrackCandidate {
                title: Some("Deja vu".into()),
                artist: local.track.artist.clone(),
                length: Some(240_000.0),
                track_number: Some(12),
                disc_number: Some(1),
                media_type: Some("CD".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut direct = vec![];
        let support = native_observations(&local, &[release], &mut direct);
        assert!(
            direct.is_empty(),
            "alternate spellings do not establish a position"
        );
        assert!(!support.track_on_captured_disc);
        assert_eq!(support.spelling_alternatives.len(), 1);
        assert_eq!(support.spelling_alternatives[0].value, json!(12));
    }

    #[test]
    fn native_audio_candidate_withholds_musicbrainz_video_tracks() {
        use crate::state::providers::{ProviderAlbum, ProviderTrack};
        let candidate = musicbrainz_candidate(ProviderAlbum {
            tracks: vec![
                ProviderTrack {
                    title: Some("Upgrade U".into()),
                    disc_number: Some(1),
                    media_type: Some("DVD-Video".into()),
                    ..Default::default()
                },
                ProviderTrack {
                    title: Some("Upgrade U".into()),
                    disc_number: Some(2),
                    media_type: Some("CD".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        assert_eq!(candidate.tracks.len(), 1);
        assert_eq!(candidate.tracks[0].disc_number, Some(2));
        assert_eq!(candidate.tracks[0].media_type.as_deref(), Some("CD"));
    }

    #[test]
    fn exact_release_id_binds_the_year_and_preserves_medium_provenance() {
        let local = LocalTrack {
            file_name: "track.flac".into(),
            fields: vec![Field::DiscNumber, Field::Year],
            binding: "hash".into(),
            album: "Album".into(),
            album_artist: "Artist".into(),
            year: None,
            track: TrackCandidate {
                title: Some("Song".into()),
                artist: Some("Artist".into()),
                length: Some(123.0),
                ..Default::default()
            },
            musicbrainz_release_id: Some("exact-id".into()),
            discogs_release_id: None,
        };
        let mut release = AlbumCandidate {
            album: Some("Album".into()),
            artist: Some("Artist".into()),
            year: Some("2009".into()),
            formats: vec!["CD".into()],
            musicbrainz_album_id: Some("other-id".into()),
            tracks: vec![TrackCandidate {
                title: local.track.title.clone(),
                artist: local.track.artist.clone(),
                length: Some(123_000.0),
                disc_number: Some(2),
                media_type: Some("CD".into()),
                ..Default::default()
            }],
            source: LookupSource::Musicbrainz,
            ..Default::default()
        };
        let mut observations = Vec::new();
        assert!(
            !native_observations(&local, std::slice::from_ref(&release), &mut observations)
                .release_medium
        );
        assert!(!observations.iter().any(|o| o.field == Field::Year));
        release.musicbrainz_album_id = local.musicbrainz_release_id.clone();
        assert!(
            native_observations(&local, std::slice::from_ref(&release), &mut observations)
                .release_medium
        );
        release.formats = vec!["SACD".into(), "CD".into()];
        assert!(!native_observations(&local, &[release], &mut observations).release_medium);
        assert!(observations
            .iter()
            .any(|o| o.field == Field::Year && o.value == json!("2009")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ordinary_auto_tag_corroborates_one_track_and_leaves_other_file_unmatched() {
        use super::super::{build_lookup_request, query_hash, resolve_and_apply_album};
        use crate::{
            commands::mutations::{write_track_queued, Patch, TrackPatch},
            state::{
                config::AutoTagConfig, providers::ProviderState, sqlite::CacheState,
                write_queue::WriteQueue,
            },
        };
        use std::fs;
        let tmp =
            std::env::temp_dir().join(format!("soundrobe-field-fixture-{}", uuid::Uuid::new_v4()));
        let album = tmp
            .join("Native Review Quartet")
            .join("Crossing at Midnight");
        fs::create_dir_all(&album).unwrap();
        let known = album.join("Native Review Quartet - Song.wav");
        let unknown = album.join("Native Review Quartet - Unidentified.flac");
        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../test/fixtures/tauri/media-corpus");
        fs::copy(corpus.join("minimal.wav"), &known).unwrap();
        fs::copy(corpus.join("minimal.flac"), &unknown).unwrap();
        let queue = WriteQueue::default();
        for (path, title) in [(&known, "Song"), (&unknown, "Unidentified")] {
            write_track_queued(
                &queue,
                path.clone(),
                TrackPatch {
                    title: Patch::Value(title.into()),
                    artist: Patch::Value("Native Review Quartet".into()),
                    album_artist: Patch::Value("Native Review Quartet".into()),
                    album: Patch::Value("Crossing at Midnight".into()),
                    track_number: Patch::Null,
                    disc_number: Patch::Null,
                    musicbrainz_album_id: Patch::Null,
                    musicbrainz_artist_id: Patch::Null,
                    musicbrainz_track_id: Patch::Null,
                    ..TrackPatch::default()
                },
            )
            .await
            .unwrap();
        }
        let unknown_before_tags = read_track_metadata_without_lyrics(&unknown).unwrap();
        let unknown_payload = crate::commands::mutations::track_payload_digest(&unknown).unwrap();
        let duration = read_track_metadata_without_lyrics(&known).unwrap().duration;
        assert!(duration > 0.0);
        let mb_track = TrackCandidate {
            title: Some("Song".into()),
            artist: Some("Native Review Quartet".into()),
            length: Some(duration * 1000.0),
            track_number: Some(2),
            disc_number: Some(1),
            ..TrackCandidate::default()
        };
        let candidate = AlbumCandidate {
            album: Some("Crossing at Midnight".into()),
            artist: Some("Native Review Quartet".into()),
            album_artist: Some("Native Review Quartet".into()),
            musicbrainz_album_id: Some("review-fixture-id".into()),
            source: LookupSource::Musicbrainz,
            tracks: vec![mb_track],
            ..AlbumCandidate::default()
        };
        let (base, stop, server) = super::super::collection_tests::review_fixture_server(
            move |request| {
                let body = if request.starts_with("GET /apple/search?") {
                    json!({"results":[{"wrapperType":"track","kind":"song","collectionId":1,"trackId":2,
                    "collectionName":"Crossing at Midnight","artistName":"Native Review Quartet","trackName":"Song","trackTimeMillis":duration * 1000.0,
                    "trackNumber":2,"discNumber":1}]})
                } else {
                    json!({"count":0,"offset":0,"artists":[],"releases":[],"release-count":0,"release-offset":0})
                };
                ("200 OK".into(), body.to_string())
            },
        );
        let providers = ProviderState::at(
            reqwest::Client::new(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        )
        .with_apple_catalog(&format!("{base}/apple"));
        let cache = CacheState::new_in(tmp.join("cache"));
        assert!(cache.initialize(None));
        let request = build_lookup_request(&album).unwrap();
        cache
            .set_lookup(
                &query_hash(&request),
                &json!(request),
                &json!([candidate]),
                "musicbrainz",
            )
            .unwrap();
        let config = AutoTagConfig {
            remote_lookup_enabled: Some(true),
            discogs_enabled: Some(false),
            ..AutoTagConfig::default()
        };
        let alias_file = tmp.join("aliases.json");
        let result = resolve_and_apply_album(
            &album,
            &config,
            AutoTagServices {
                providers: &providers,
                cache: &cache,
                queue: &queue,
                alias_file: &alias_file,
            },
            &AtomicBool::new(false),
            |_, _| {},
            |_, _, _| {},
        )
        .await
        .unwrap();
        drop(stop);
        let requests = server.join().unwrap();
        let result = json!(result);
        assert!(
            requests
                .iter()
                .any(|request| request.starts_with("GET /apple/search?")),
            "missing Apple request: {requests:?}; result: {result}"
        );
        assert_eq!(result["outcome"], "needs_review");
        let actual = read_track_metadata_without_lyrics(&known).unwrap();
        // Both catalogs describe the song, so the agreed position is written. The
        // copy has no release or medium evidence: only the local disc-folder
        // convention fills its disc, and the unidentified file gets local order only.
        assert_eq!((actual.track_number, actual.disc_number), (Some(2), Some(1)));
        for row in result["fieldReview"].as_array().unwrap().iter().filter(|row| row["status"] == "applied") {
            let catalogued = row["fileName"] == "Native Review Quartet - Song.wav" && row["field"] == "trackNumber";
            assert!(catalogued || row["origin"] == "localOrdering", "{row}");
        }
        let unidentified = read_track_metadata_without_lyrics(&unknown).unwrap();
        assert_eq!((unidentified.track_number, unidentified.disc_number), (Some(1), Some(1)));
        assert_eq!(unidentified.title, unknown_before_tags.title);
        assert_eq!(crate::commands::mutations::track_payload_digest(&unknown).unwrap(), unknown_payload);
        drop(cache);
        fs::remove_dir_all(tmp).unwrap();
    }
}
