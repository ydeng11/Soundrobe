//! Shared provider foundation for remote metadata and artwork.
//!
//! Providers own no mutable request state; the managed client is cheaply cloneable,
//! so no state lock is held while a request is in flight.

#[cfg(test)]
use crate::infra::http::parse_retry_after;
use crate::infra::http::retry_after_seconds;
use opencc_fmmseg::OpenCC;
use regex::Regex;
use reqwest::Client;
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

pub use super::provider_title_aliases::TitleAliasEvidence;

/// MusicBrainz requires `app/version (contact)` and throttles agents without one.
pub(crate) const USER_AGENT: &str = concat!(
    "soundrobe/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/ydeng11/Soundrobe)"
);
const DISCOGS_BASE: &str = "https://api.discogs.com";
// Bound persistent evidence only; oversized metadata still follows the same parser.
const DISCOGS_RECEIPT_MAX_BYTES: usize = 2 * 1024 * 1024;
static OPENCC: OnceLock<OpenCC> = OnceLock::new();
static DISCOGS_LIMITER: OnceLock<Arc<DiscogsRateLimiter>> = OnceLock::new();
static MUSICBRAINZ_LAST_REQUEST: OnceLock<tokio::sync::Mutex<Option<Instant>>> = OnceLock::new();

const AUTO_TAG_MAX_PROVIDER_ATTEMPTS: u8 = 3;

#[derive(Clone, Default)]
pub(crate) struct ProviderRetryMetrics {
    retry_count: Arc<AtomicU32>,
    transient_failure: Arc<AtomicBool>,
    max_retry_after_seconds: Arc<AtomicU64>,
}

impl ProviderRetryMetrics {
    pub(crate) fn transient_failure(&self) -> bool {
        self.transient_failure.load(Ordering::Acquire)
    }
    pub(crate) fn observe_transient_failure(&self, retry_after: Option<u64>) {
        self.transient_failure.store(true, Ordering::Release);
        if let Some(value) = retry_after {
            self.max_retry_after_seconds
                .fetch_max(value, Ordering::AcqRel);
        }
    }

    pub(crate) fn retry_count(&self) -> u32 {
        self.retry_count.load(Ordering::Acquire)
    }

    pub(crate) fn max_retry_after_seconds(&self) -> Option<u64> {
        let value = self.max_retry_after_seconds.load(Ordering::Acquire);
        (value > 0).then_some(value)
    }

    fn record_retry(&self, retry_after_seconds: Option<u64>) {
        self.retry_count.fetch_add(1, Ordering::AcqRel);
        if let Some(value) = retry_after_seconds {
            self.max_retry_after_seconds
                .fetch_max(value, Ordering::AcqRel);
        }
    }
}

#[derive(Clone)]
pub(crate) struct ProviderRetryContext {
    cancelled: Arc<AtomicBool>,
    max_attempts: u8,
    retry_delays: Arc<Vec<Duration>>,
    metrics: ProviderRetryMetrics,
}

impl ProviderRetryContext {
    pub(crate) fn new(cancelled: Arc<AtomicBool>, metrics: ProviderRetryMetrics) -> Self {
        Self {
            cancelled,
            max_attempts: AUTO_TAG_MAX_PROVIDER_ATTEMPTS,
            retry_delays: Arc::new(vec![Duration::from_secs(2), Duration::from_secs(8)]),
            metrics,
        }
    }

    #[cfg(test)]
    fn with_retry_delays(mut self, delays: Vec<Duration>) -> Self {
        self.retry_delays = Arc::new(delays);
        self
    }

    fn inline_retry_delay(
        &self,
        retry_index: usize,
        retry_after: Option<u64>,
    ) -> Result<Duration, String> {
        let delay = self.retry_delay(retry_index, retry_after);
        if delay > Duration::from_secs(30) {
            self.metrics.observe_transient_failure(retry_after);
            return Err("transient provider request deferred until Retry-After deadline".into());
        }
        Ok(delay)
    }

    /// Retry-After is a floor: a provider asking for one second must not cut
    /// the backoff short.
    fn retry_delay(&self, retry_index: usize, retry_after_seconds: Option<u64>) -> Duration {
        let backoff = self.retry_delays.get(retry_index).copied().unwrap_or_default();
        retry_after_seconds.map_or(backoff, |seconds| backoff.max(Duration::from_secs(seconds)))
    }

    pub(crate) fn metrics(&self) -> ProviderRetryMetrics {
        self.metrics.clone()
    }

    pub(crate) fn with_metrics(mut self, metrics: ProviderRetryMetrics) -> Self {
        self.metrics = metrics;
        self
    }
}

pub fn convert_chinese_text(value: &str, target: &str) -> String {
    let converter = OPENCC.get_or_init(OpenCC::new);
    match target {
        "traditional" => converter.convert(value, "s2t", false),
        "simplified" => converter.convert(value, "t2s", false),
        _ => value.to_string(),
    }
}

#[cfg(test)]
pub(crate) fn mock_provider_origin(base_url: &str) -> Option<String> {
    let url = reqwest::Url::parse(base_url).ok()?;
    let host = url.host_str()?;
    (host == "localhost" || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())).then(|| url.origin().ascii_serialization())
}

struct DiscogsRateLimiter {
    timestamps: tokio::sync::Mutex<Vec<Instant>>,
    maximum: AtomicUsize,
}

impl DiscogsRateLimiter {
    fn shared() -> Arc<Self> {
        Arc::clone(DISCOGS_LIMITER.get_or_init(|| {
            Arc::new(Self {
                timestamps: tokio::sync::Mutex::new(Vec::new()),
                maximum: AtomicUsize::new(25),
            })
        }))
    }

    #[cfg(test)]
    fn for_test_origin(base_url: &str) -> Arc<Self> {
        static ORIGINS: OnceLock<Mutex<HashMap<String, Arc<DiscogsRateLimiter>>>> = OnceLock::new();
        if let Some(origin) = mock_provider_origin(base_url) {
            return Arc::clone(ORIGINS.get_or_init(|| Mutex::new(HashMap::new()))
                .lock().unwrap().entry(origin)
                .or_insert_with(|| Arc::new(Self {
                    timestamps: tokio::sync::Mutex::new(Vec::new()),
                    maximum: AtomicUsize::new(25),
                })));
        }
        Self::shared()
    }

    fn observe(&self, response: &reqwest::Response) {
        if let Some(limit) = response
            .headers()
            .get("X-Discogs-Ratelimit")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|limit| *limit > 0)
        {
            // One shared limiter serves authenticated and anonymous clients.
            // Keep the stricter local ceiling and adopt any lower server cap.
            self.maximum.fetch_min(limit.min(25), Ordering::Relaxed);
        }
    }

    async fn wait(&self, cancelled: Option<&AtomicBool>) -> bool {
        loop {
            if cancelled.is_some_and(|value| value.load(Ordering::Acquire)) {
                return false;
            }
            let delay = {
                let mut timestamps = self.timestamps.lock().await;
                let now = Instant::now();
                timestamps
                    .retain(|timestamp| now.duration_since(*timestamp) < Duration::from_secs(60));
                if timestamps.len() < self.maximum.load(Ordering::Relaxed) {
                    timestamps.push(now);
                    return true;
                }
                Duration::from_secs(60).saturating_sub(now.duration_since(timestamps[0]))
                    + Duration::from_millis(100)
            };
            if !sleep_with_cancellation(delay, cancelled).await {
                return false;
            }
        }
    }
}

async fn sleep_with_cancellation(duration: Duration, cancelled: Option<&AtomicBool>) -> bool {
    let Some(cancelled) = cancelled else {
        tokio::time::sleep(duration).await;
        return true;
    };
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if cancelled.load(Ordering::Acquire) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(remaining.min(Duration::from_millis(50))).await;
    }
    !cancelled.load(Ordering::Acquire)
}

fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

pub struct ProviderState {
    http: Client,
    musicbrainz_base: String,
    discogs_base: String,
    apple_catalog_base: Option<String>,
    artist_cache: Mutex<HashMap<String, CachedArtistIdentity>>,
}

impl ProviderState {
    pub fn new() -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(USER_AGENT)
            .build()
            .expect("reqwest RustLS client configuration is valid");
        let state = Self {
            http,
            musicbrainz_base: "https://musicbrainz.org/ws/2".to_string(),
            discogs_base: DISCOGS_BASE.to_string(),
            apple_catalog_base: (!cfg!(test)).then(|| "https://itunes.apple.com".into()),
            artist_cache: Mutex::new(HashMap::new()),
        };
        #[cfg(feature = "provider-replay")]
        if let Ok(endpoint) = std::env::var("SOUNDROBE_E2E_PROVIDER_BASE") {
            let base = replay_provider_base(&endpoint).expect("E2E provider must be a literal loopback endpoint");
            return Self { musicbrainz_base: format!("{base}/mb"), discogs_base: format!("{base}/dg"),
                apple_catalog_base: None, ..state };
        }
        state
    }

    #[cfg(test)]
    pub(crate) fn at(http: Client, musicbrainz_base: &str, discogs_base: &str) -> Self {
        Self {
            http,
            musicbrainz_base: musicbrainz_base.trim_end_matches('/').to_string(),
            discogs_base: discogs_base.trim_end_matches('/').to_string(),
            apple_catalog_base: None,
            artist_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn http(&self) -> Client {
        self.http.clone()
    }

    pub fn musicbrainz_base(&self) -> &str {
        &self.musicbrainz_base
    }

    pub fn discogs_base(&self) -> &str {
        &self.discogs_base
    }

    #[cfg(test)]
    pub(crate) fn with_apple_catalog(mut self, endpoint: &str) -> Self {
        self.apple_catalog_base = Some(endpoint.into());
        self
    }

    pub(crate) fn apple_catalog_base(&self) -> Option<&str> {
        self.apple_catalog_base.as_deref()
    }

    pub async fn resolve_artist_identity(
        &self,
        artist: &str,
        discogs_token: Option<String>,
        use_musicbrainz: bool,
        use_discogs: bool,
    ) -> ArtistIdentity {
        self.resolve_artist_identity_result(artist, discogs_token, use_musicbrainz, use_discogs)
            .await
            .identity
    }

    pub async fn resolve_artist_identity_result(
        &self,
        artist: &str,
        discogs_token: Option<String>,
        use_musicbrainz: bool,
        use_discogs: bool,
    ) -> ArtistIdentityResolution {
        self.resolve_artist_identity_result_with_context(
            artist,
            discogs_token,
            use_musicbrainz,
            use_discogs,
            None,
            None,
        )
        .await
    }

    pub(crate) async fn resolve_artist_identity_result_with_context(
        &self,
        artist: &str,
        discogs_token: Option<String>,
        use_musicbrainz: bool,
        use_discogs: bool,
        musicbrainz_retry_context: Option<ProviderRetryContext>,
        discogs_retry_context: Option<ProviderRetryContext>,
    ) -> ArtistIdentityResolution {
        let key = format!(
            "{}|mb={use_musicbrainz}|discogs={use_discogs}",
            artist.trim().to_lowercase()
        );
        let cached = self
            .artist_cache
            .lock()
            .unwrap_or_else(|poisoned| {
                tracing::error!("artist identity cache mutex poisoned");
                poisoned.into_inner()
            })
            .get(&key)
            .filter(|entry| entry.stored.elapsed() < Duration::from_secs(24 * 60 * 60))
            .map(|entry| entry.identity.clone());
        if let Some(cached) = cached {
            return ArtistIdentityResolution {
                identity: cached,
                ..ArtistIdentityResolution::default()
            };
        }

        let musicbrainz = MusicBrainzClient::at(self.http(), &self.musicbrainz_base);
        let discogs = DiscogsClient::at(self.http(), discogs_token, &self.discogs_base);
        let musicbrainz = if let Some(context) = musicbrainz_retry_context {
            musicbrainz.with_retry_context(context)
        } else {
            musicbrainz
        };
        let discogs = if let Some(context) = discogs_retry_context {
            discogs.with_retry_context(context)
        } else {
            discogs
        };
        let resolution = resolve_artist_identity_with_clients_result(
            &musicbrainz,
            &discogs,
            artist,
            use_musicbrainz,
            use_discogs,
        )
        .await;
        let complete = resolution.musicbrainz_error.is_none()
            && resolution.discogs_error.is_none()
            && (!use_musicbrainz || resolution.identity.musicbrainz_artist_id.is_some())
            && (!use_discogs || resolution.identity.discogs_artist_id.is_some())
            && (use_musicbrainz || use_discogs);
        if complete {
            self.artist_cache
                .lock()
                .unwrap_or_else(|poisoned| {
                    tracing::error!("artist identity cache mutex poisoned");
                    poisoned.into_inner()
                })
                .insert(
                    key,
                    CachedArtistIdentity {
                        identity: resolution.identity.clone(),
                        stored: Instant::now(),
                    },
                );
        }
        resolution
    }

    /// Resolve a MusicBrainz artist ID for interactive commands that must
    /// distinguish a genuine no-match from a provider failure. Positive IDs
    /// reuse the shared identity cache; failures and no-match results are not
    /// cached so a later retry can recover.
    pub async fn resolve_musicbrainz_artist_id_result(
        &self,
        artist: &str,
    ) -> Result<Option<String>, String> {
        if artist.trim().is_empty() {
            return Ok(None);
        }
        let key = format!("{}|mb=true|discogs=false", artist.trim().to_lowercase());
        let cached_id = self
            .artist_cache
            .lock()
            .unwrap_or_else(|poisoned| {
                tracing::error!("artist identity cache mutex poisoned");
                poisoned.into_inner()
            })
            .get(&key)
            .filter(|entry| entry.stored.elapsed() < Duration::from_secs(24 * 60 * 60))
            .and_then(|entry| entry.identity.musicbrainz_artist_id.clone());
        if cached_id.is_some() {
            return Ok(cached_id);
        }

        let musicbrainz = MusicBrainzClient::at(self.http(), &self.musicbrainz_base);
        let Some(resolved) = musicbrainz.search_artist_by_name_result(artist).await? else {
            return Ok(None);
        };
        let id = resolved.id;
        self.artist_cache
            .lock()
            .unwrap_or_else(|poisoned| {
                tracing::error!("artist identity cache mutex poisoned");
                poisoned.into_inner()
            })
            .insert(
                key,
                CachedArtistIdentity {
                    identity: ArtistIdentity {
                        musicbrainz_artist_id: Some(id.clone()),
                        discogs_artist_id: None,
                        aliases: resolved.aliases,
                    },
                    stored: Instant::now(),
                },
            );
        Ok(Some(id))
    }
}

impl Default for ProviderState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtistIdentity {
    pub musicbrainz_artist_id: Option<String>,
    pub discogs_artist_id: Option<String>,
    pub aliases: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtistIdentityResolution {
    pub identity: ArtistIdentity,
    pub musicbrainz_error: Option<String>,
    pub discogs_error: Option<String>,
}

struct CachedArtistIdentity {
    identity: ArtistIdentity,
    stored: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderArtist {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTrack {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub performer_entities: Vec<String>,
    pub title: Option<String>,
    pub match_titles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub title_alias_evidence: Vec<TitleAliasEvidence>,
    pub artist: Option<String>,
    pub artists: Vec<String>,
    pub track_number: Option<u32>,
    pub track_total: Option<u32>,
    pub disc_number: Option<u32>,
    /// Discogs media label (for example `CD` or `DVD`) when the position
    /// explicitly carries one. This prevents audiovisual bonus content from
    /// being flattened into the audio tracklist.
    #[serde(default)]
    pub media_type: Option<String>,
    pub recording_id: Option<String>,
    /// Raw provider duration, preserving Electron's provider-specific units.
    pub length: Option<f64>,
    /// MusicBrainz length of this release's own track. `length` is its
    /// recording's, shared by every release and often timed from another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_length: Option<f64>,
}

/// Raw Discogs release `artists[artist_index]` observation, not an accepted alias.
/// Release/artist IDs bind the pair; capture provenance remains on the HTTP receipt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscogsArtistNameVariant {
    pub release_id: String,
    pub artist_index: usize,
    pub artist_id: String,
    pub canonical_name: String,
    pub credited_name: String,
}

/// Originating concrete-release response, not a catalog certificate.
/// The digest covers decoded HTTP entity bytes, not headers or freshness.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscogsReleaseReceipt {
    pub request_method: String,
    pub request_path: String,
    pub request_url: String,
    pub response_url: String,
    pub resource_kind: String,
    pub resource_id: String,
    pub response_status: u16,
    pub response_sha256: String,
    pub response_body: String,
    // BEGIN PAIRED_PROVIDER_RECEIPT_FIELD
    #[serde(skip)]
    retrieval_origin: Option<DiscogsReceiptCapture>,
    // END PAIRED_PROVIDER_RECEIPT_FIELD
}
// BEGIN PAIRED_PROVIDER_RECEIPT_HELPERS
#[cfg(test)]
pub(crate) const OFFLINE_DISCOGS_PATH_PREFIX: &str = "/discogs";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiscogsReceiptOrigin {
    OfficialDiscogs,
    #[cfg(test)]
    SyntheticLoopback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiscogsReceiptCapture {
    origin: DiscogsReceiptOrigin,
    request_method: String,
    request_path: String,
    request_url: String,
    response_url: String,
    resource_kind: String,
    resource_id: String,
    response_status: u16,
    response_sha256: String,
}

pub(crate) struct DiscogsGenreNotesObservation {
    resource_id: String,
    response_sha256: String,
    text_sha256: String,
    text: String,
    origin: DiscogsReceiptOrigin,
}

impl DiscogsGenreNotesObservation {
    pub(crate) fn resource_id(&self) -> &str {
        &self.resource_id
    }

    pub(crate) fn response_sha256(&self) -> &str {
        &self.response_sha256
    }

    pub(crate) fn text_sha256(&self) -> &str {
        &self.text_sha256
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn selector(&self) -> &'static str {
        "/notes"
    }

    pub(crate) fn origin_label(&self) -> &'static str {
        match self.origin {
            DiscogsReceiptOrigin::OfficialDiscogs => "discogs",
            #[cfg(test)]
            DiscogsReceiptOrigin::SyntheticLoopback => "synthetic_loopback",
        }
    }
}

impl DiscogsReleaseReceipt {
    /// Deserialized receipts intentionally have no retrieval origin.
    fn verified_release_body(
        &self,
        expected_release_id: &str,
    ) -> Option<serde_json::Value> {
        use crate::infra::hash::Sha256;

        let capture = self.retrieval_origin.as_ref()?;
        let request_path = format!("/releases/{expected_release_id}");
        let response_path = match capture.origin {
            DiscogsReceiptOrigin::OfficialDiscogs => request_path.clone(),
            #[cfg(test)]
            DiscogsReceiptOrigin::SyntheticLoopback => {
                format!("{OFFLINE_DISCOGS_PATH_PREFIX}{request_path}")
            }
        };
        if self.request_method != capture.request_method
            || self.request_path != capture.request_path
            || self.request_url != capture.request_url
            || self.response_url != capture.response_url
            || self.resource_kind != capture.resource_kind
            || self.resource_id != capture.resource_id
            || self.response_status != capture.response_status
            || self.response_sha256 != capture.response_sha256
            || self.request_method != "GET"
            || self.request_path != request_path
            || self.resource_kind != "release"
            || self.resource_id != expected_release_id
            || expected_release_id
                .parse::<u64>()
                .ok()
                .is_none_or(|id| id == 0)
            || self.response_status != 200
            || format!("{:x}", Sha256::digest(self.response_body.as_bytes()))
                != capture.response_sha256
        {
            return None;
        }
        let request_url = reqwest::Url::parse(&self.request_url).ok()?;
        let response_url = reqwest::Url::parse(&self.response_url).ok()?;
        if self.request_url != self.response_url
            || [request_url.as_str(), response_url.as_str()]
                .iter()
                .any(|url| url.contains('?') || url.contains('#'))
            || request_url.path() != response_path
            || response_url.path() != response_path
            || !request_url.username().is_empty()
            || request_url.password().is_some()
        {
            return None;
        }
        match capture.origin {
            DiscogsReceiptOrigin::OfficialDiscogs
                if request_url.scheme() == "https"
                    && request_url.host_str() == Some("api.discogs.com") => {}
            #[cfg(test)]
            DiscogsReceiptOrigin::SyntheticLoopback
                if numeric_loopback_url(&request_url)
                    && numeric_loopback_url(&response_url)
                    && request_url.scheme() == "http" => {}
            _ => return None,
        }
        let raw: serde_json::Value = serde_json::from_str(&self.response_body).ok()?;
        if positive_integer(raw.get("id"))
            .map(|id| id.to_string())
            .as_deref()
            != Some(expected_release_id)
        {
            return None;
        }
        Some(raw)
    }

    /// Bare integer positions only establish disc 1 when the raw tracklist
    /// contains every position on an explicitly single-CD release.
    pub(crate) fn numbered_single_cd_track_count(&self, id: &str) -> Option<usize> {
        let raw = self.verified_release_body(id)?;
        let [format] = raw["formats"].as_array()?.as_slice() else {
            return None;
        };
        if format["name"].as_str() != Some("CD") || format["qty"].as_str() != Some("1") {
            return None;
        }
        let rows = raw["tracklist"].as_array()?;
        (rows.len() >= 2 && rows.iter().enumerate().all(|(index, row)| {
            row["type_"].as_str() == Some("track")
                && row["position"].as_str().and_then(|p| p.parse::<usize>().ok())
                    == Some(index + 1)
        }))
        .then_some(rows.len())
    }

    /// Return bounded release notes only when this process captured and bound
    /// the response itself.
    pub(crate) fn genre_notes_observation(
        &self,
        expected_release_id: &str,
    ) -> Option<DiscogsGenreNotesObservation> {
        use crate::infra::hash::Sha256;

        let raw = self.verified_release_body(expected_release_id)?;
        if merge_genre_style(raw.get("genres"), raw.get("styles")).is_some() {
            return None;
        }
        let text = raw.get("notes")?.as_str()?.trim();
        if text.is_empty() || text.len() > 4096 {
            return None;
        }
        Some(DiscogsGenreNotesObservation {
            resource_id: expected_release_id.to_string(),
            response_sha256: self.response_sha256.clone(),
            text_sha256: format!("{:x}", Sha256::digest(text.as_bytes())),
            text: text.to_string(),
            origin: self.retrieval_origin.as_ref()?.origin,
        })
    }
}

#[cfg(test)]
fn numeric_loopback_url(url: &reqwest::Url) -> bool {
    url.host_str() == Some("127.0.0.1")
}

fn discogs_receipt_origin(request_url: &str, response_url: &str) -> Option<DiscogsReceiptOrigin> {
    if request_url != response_url {
        return None;
    }
    let request = reqwest::Url::parse(request_url).ok()?;
    let response = reqwest::Url::parse(response_url).ok()?;
    if request.path() != response.path()
        || !request.username().is_empty()
        || request.password().is_some()
    {
        return None;
    }
    if request.scheme() == "https" && request.host_str() == Some("api.discogs.com") {
        return Some(DiscogsReceiptOrigin::OfficialDiscogs);
    }
    #[cfg(test)]
    if request.scheme() == "http"
        && numeric_loopback_url(&request)
        && numeric_loopback_url(&response)
    {
        return Some(DiscogsReceiptOrigin::SyntheticLoopback);
    }
    None
}
// END PAIRED_PROVIDER_RECEIPT_HELPERS

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAlbum {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub disambiguation: Option<String>,
    pub artist: Option<String>,
    pub artists: Vec<String>,
    pub artist_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discogs_artist_name_variants: Vec<DiscogsArtistNameVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discogs_release_receipt: Option<DiscogsReleaseReceipt>,
    pub year: Option<String>,
    pub genre: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(default)]
    pub catalog_number: Option<String>,
    #[serde(default)]
    pub barcode: Option<String>,
    #[serde(default)]
    pub linked_discogs_release_id: Option<String>,
    pub tracks: Vec<ProviderTrack>,
}

#[derive(serde::Serialize, Deserialize)]
pub(crate) struct SingleMediumGroup {
    pub(crate) id: String,
    pub(crate) releases: Vec<ProviderAlbum>,
}

#[derive(Debug)]
pub(crate) enum ReleaseGroupFailure {
    Unavailable { reason: String, group: Option<String> },
    Rejected(String),
}

impl From<&str> for ReleaseGroupFailure {
    fn from(reason: &str) -> Self {
        Self::Rejected(reason.into())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderReleaseSummary {
    pub id: String,
    pub title: String,
    pub year: Option<u32>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub artist_name: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(default)]
    pub catalog_number: Option<String>,
    #[serde(default)]
    pub barcode: Option<String>,
    #[serde(default)]
    pub track_count: Option<u32>,
}

/// Lightweight search result returned by `search_release_summaries`.
/// Does not include tracks — use `release_by_id` / `release_metadata` for detail.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseSearchSummary {
    pub provider: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub barcode: Option<String>,
}

/// A single provider catalog page. `returned` is the number of raw releases
/// returned by the provider, before malformed entries are filtered out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseSummaryPage {
    pub summaries: Vec<ReleaseSearchSummary>,
    pub total: Option<u32>,
    pub returned: u32,
    next_offset: Option<u32>,
    next_page: Option<u32>,
}

impl ReleaseSummaryPage {
    pub fn next_offset(&self) -> Option<u32> {
        self.next_offset
    }

    pub fn next_page(&self) -> Option<u32> {
        self.next_page
    }
}

fn next_musicbrainz_offset(offset: u32, returned: u32, total: Option<u32>) -> Option<u32> {
    if returned == 0 {
        return None;
    }
    let next = offset.saturating_add(returned);
    if total.is_some_and(|total| next >= total) {
        None
    } else {
        Some(next)
    }
}

pub struct MusicBrainzClient {
    base_url: String,
    http: Client,
    retry_context: Option<ProviderRetryContext>,
}

impl MusicBrainzClient {
    pub fn new(http: Client) -> Self {
        Self::at(http, "https://musicbrainz.org/ws/2")
    }

    pub fn at(http: Client, base_url: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            http,
            retry_context: None,
        }
    }

    pub(crate) fn with_retry_context(mut self, context: ProviderRetryContext) -> Self {
        self.retry_context = Some(context);
        self
    }

    async fn send_with_retry(
        &self,
        url: String,
        query: &[(&str, String)],
    ) -> Result<reqwest::Response, String> {
        let attempts = self
            .retry_context
            .as_ref()
            .map(|context| context.max_attempts)
            .unwrap_or(1);
        for attempt in 0..attempts {
            if let Some(context) = &self.retry_context {
                if context.cancelled.load(Ordering::Acquire) {
                    return Err("MusicBrainz request cancelled".to_string());
                }
            }
            if !wait_for_musicbrainz_with_cancellation(
                &url,
                self.retry_context
                    .as_ref()
                    .map(|context| context.cancelled.as_ref()),
            )
            .await
            {
                return Err("MusicBrainz request cancelled".to_string());
            }
            let response = match self.http.get(&url).query(query).send().await {
                Ok(response) => response,
                Err(error) => {
                    let retryable =
                        self.retry_context.is_some() && (error.is_timeout() || error.is_connect());
                    if !retryable || attempt + 1 >= attempts {
                        if retryable {
                            self.retry_context
                                .as_ref()
                                .unwrap()
                                .metrics
                                .observe_transient_failure(None);
                        }
                        return Err("MusicBrainz request failed: transport error".to_string());
                    }
                    let context = self.retry_context.as_ref().expect("retry context exists");
                    let retry_index = usize::from(attempt);
                    let delay = context.retry_delay(retry_index, None);
                    context.metrics.record_retry(None);
                    tracing::warn!(
                        attempt = attempt + 1,
                        delay_ms = delay.as_millis(),
                        "MusicBrainz transient request error; retrying"
                    );
                    if !sleep_with_cancellation(delay, Some(&context.cancelled)).await {
                        return Err("MusicBrainz request cancelled".to_string());
                    }
                    continue;
                }
            };
            let status = response.status();
            let retry_after = retry_after_seconds(&response);
            let retryable = self.retry_context.is_some() && retryable_status(status);
            if retryable && attempt + 1 < attempts {
                let context = self.retry_context.as_ref().expect("retry context exists");
                let delay = context.inline_retry_delay(usize::from(attempt), retry_after)?;
                context.metrics.record_retry(retry_after);
                tracing::warn!(
                    attempt = attempt + 1,
                    status = status.as_u16(),
                    delay_ms = delay.as_millis(),
                    "MusicBrainz transient HTTP response; retrying"
                );
                if !sleep_with_cancellation(delay, Some(&context.cancelled)).await {
                    return Err("MusicBrainz request cancelled".to_string());
                }
                continue;
            }
            if retryable {
                self.retry_context
                    .as_ref()
                    .unwrap()
                    .metrics
                    .observe_transient_failure(retry_after);
            }
            return Ok(response);
        }
        unreachable!("MusicBrainz retry loop always returns")
    }

    pub async fn release_by_id(&self, release_id: &str) -> Option<ProviderAlbum> {
        self.release_by_id_result(release_id).await.ok()
    }

    /// Retain release-track lengths and media for field evidence. The general
    /// album matcher deliberately uses recording lengths instead.
    pub(crate) async fn release_evidence_json(
        &self,
        release: Option<uuid::Uuid>,
        query: &[(&str, String)],
    ) -> Result<serde_json::Value, String> {
        let endpoint = reqwest::Url::parse(&self.base_url).map_err(|_| "invalid_provider_base")?;
        let path = release.map_or_else(|| "release".into(), |id| format!("release/{id}"));
        let mut response = self
            .send_with_retry(format!("{}/{path}", self.base_url), query)
            .await?;
        if response.url().origin() != endpoint.origin() {
            return Err("unexpected_provider_origin".into());
        }
        if !response.status().is_success() {
            return Err(format!("http_{}", response.status().as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "release_evidence_body_failed")? {
            if bytes.len().saturating_add(chunk.len()) > 2 * 1024 * 1024 {
                return Err("release_evidence_too_large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| "invalid_release_evidence".into())
    }

    /// Fetch career-wide MusicBrainz artist genre votes for a bound credit.
    pub(crate) async fn artist_genre_evidence_json(
        &self,
        artist_id: uuid::Uuid,
    ) -> Result<serde_json::Value, String> {
        let endpoint = reqwest::Url::parse(&self.base_url).map_err(|_| "invalid_provider_base")?;
        let mut response = self
            .send_with_retry(
                format!("{}/artist/{artist_id}", self.base_url),
                &[("fmt", "json".into()), ("inc", "genres".into())],
            )
            .await?;
        if response.url().origin() != endpoint.origin() {
            return Err("unexpected_provider_origin".into());
        }
        if !response.status().is_success() {
            return Err(format!("http_{}", response.status().as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "artist_evidence_body_failed")? {
            if bytes.len().saturating_add(chunk.len()) > 128 * 1024 {
                return Err("artist_evidence_too_large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| "invalid_artist_evidence".into())
    }

    /// Fetch the complete media count without parsing or enriching an album.
    pub async fn search_track_count(&self, release_id: &str) -> Result<Option<u32>, String> {
        let response = self
            .send_with_retry(
                format!("{}/release/{release_id}", self.base_url),
                &[
                    ("fmt", "json".to_string()),
                    ("inc", "recordings".to_string()),
                ],
            )
            .await?;
        if !response.status().is_success() {
            return Err(format!(
                "MusicBrainz count request failed with HTTP {}",
                response.status()
            ));
        }
        let value = response
            .json::<serde_json::Value>()
            .await
            .map_err(|error| format!("MusicBrainz count response could not be parsed: {error}"))?;
        Ok(musicbrainz_track_count(&value))
    }

    /// Bounded catalog hypotheses, never local-audio recognition or accepted core.
    pub(crate) async fn discover_recordings(
        &self,
        artist: &str,
        title: &str,
        version: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        let mut query = format!(
            "recording:\"{}\" AND artist:\"{}\"",
            escape_musicbrainz_query(title),
            escape_musicbrainz_query(artist)
        );
        if let Some(version) = version.filter(|v| !v.trim().is_empty()) {
            let version = escape_musicbrainz_query(version);
            query.push_str(&format!(
                " AND (recording:\"{version}\" OR comment:\"{version}\")"
            ));
        }
        let mut response = self
            .send_with_retry(
                format!("{}/recording", self.base_url),
                &[
                    ("query", query.clone()),
                    ("fmt", "json".into()),
                    ("limit", "10".into()),
                    ("offset", "0".into()),
                ],
            )
            .await?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "MusicBrainz recording search HTTP {status}; Retry-After seconds: {:?}",
                retry_after_seconds(&response)
            ));
        }
        let endpoint =
            reqwest::Url::parse(&self.base_url).map_err(|_| "invalid provider endpoint")?;
        if endpoint.origin() != response.url().origin() {
            return Err("MusicBrainz recording search redirect origin changed".into());
        }
        let url = response.url().to_string();
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "recording search body failed")?
        {
            if bytes.len().saturating_add(chunk.len()) > 2 * 1024 * 1024 {
                return Err("recording search response exceeds 2 MiB".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "invalid recording search JSON")?;
        let recordings = value["recordings"]
            .as_array()
            .ok_or("recording search missing recordings array")?;
        let total = value["count"]
            .as_u64()
            .ok_or("recording search missing result count")?;
        if value["offset"].as_u64() != Some(0)
            || recordings.len() > 10
            || total < recordings.len() as u64
            || (total > 0 && recordings.is_empty())
            || recordings.iter().any(|r| !r.is_object())
        {
            return Err("inconsistent recording search page".into());
        }
        use crate::infra::hash::Sha256;
        let distinct: BTreeSet<_> = recordings.iter().filter_map(|r| r["id"].as_str()).collect();
        Ok(
            serde_json::json!({"version":1,"provider":"musicbrainz","sourceLevel":"recording_search",
            "query":query,"responseUrl":url,"httpStatus":status.as_u16(),
            "status":if total == 0 {"successful_empty"} else {"successful_nonempty"},
            "fetchedAt":time::OffsetDateTime::now_utc().unix_timestamp(),
            "responseDigest":format!("{:x}",Sha256::digest(&bytes)),"digestBasis":"response_bytes_sha256",
            "totalResults":total,"displayedResults":recordings.len(),"distinctRetainedIds":distinct.len(),
            "omittedResults":total-recordings.len() as u64,"retainedSetComplete":total == recordings.len() as u64,
            "recordings":recordings,"roleScope":"only_relationships_present_in_response_not_inferred",
            "identityScope":"Catalog hypotheses only; search scores, IDs and billing do not bind local audio."}),
        )
    }

    /// Separate escaped clauses for every credited performer; catalog hypotheses only.
    /// The scalar discovery API above deliberately retains its original wire contract.
    pub(crate) async fn discover_recordings_for_credits(
        &self,
        credits: &[String],
        title: &str,
    ) -> Result<serde_json::Value, String> {
        if !(2..=8).contains(&credits.len())
            || credits
                .iter()
                .map(String::as_str)
                .chain(std::iter::once(title))
                .any(|s| s.trim().is_empty() || s.len() > 400 || s.chars().any(char::is_control))
        {
            return Err("invalid recording discovery credits or title".into());
        }
        let mut query = format!("recording:\"{}\"", escape_musicbrainz_query(title));
        for credit in credits {
            query.push_str(&format!(
                " AND artist:\"{}\"",
                escape_musicbrainz_query(credit)
            ));
        }
        let document = self
            .catalog_evidence_document(
                "recording",
                &[
                    ("query", query.clone()),
                    ("fmt", "json".into()),
                    ("limit", "10".into()),
                    ("offset", "0".into()),
                ],
            )
            .await?;
        let value = &document["document"];
        let rows = value["recordings"]
            .as_array()
            .ok_or("recording search missing recordings array")?;
        let total = value["count"]
            .as_u64()
            .ok_or("recording search missing result count")?;
        if value["offset"].as_u64() != Some(0)
            || rows.len() > 10
            || total < rows.len() as u64
            || (total > 0 && rows.is_empty())
            || rows.iter().any(|r| !r.is_object())
        {
            return Err("inconsistent recording search page".into());
        }
        Ok(
            serde_json::json!({"provider":"musicbrainz","query":query,"recordings":rows,
            "responseUrl":document["responseUrl"],"responseDigest":document["responseDigest"],
            "digestBasis":"response_bytes_sha256","totalResults":total,
            "retainedSetComplete":total == rows.len() as u64,"omittedResults":total-rows.len() as u64}),
        )
    }

    /// Raw-byte receipt for bounded research; does not change the ordinary detail API.
    pub(crate) async fn release_evidence_document(
        &self,
        release: uuid::Uuid,
    ) -> Result<serde_json::Value, String> {
        self.catalog_evidence_document(
            &format!("release/{release}"),
            &[
                ("fmt", "json".into()),
                ("inc", "recordings+artist-credits+release-groups".into()),
            ],
        )
        .await
    }

    async fn catalog_evidence_document(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<serde_json::Value, String> {
        let endpoint = reqwest::Url::parse(&self.base_url).map_err(|_| "invalid_provider_base")?;
        let mut response = self
            .send_with_retry(format!("{}/{path}", self.base_url), query)
            .await?;
        if response.url().origin() != endpoint.origin() {
            return Err("unexpected_provider_origin".into());
        }
        if !response.status().is_success() {
            return Err(format!("http_{}", response.status().as_u16()));
        }
        let url = response.url().to_string();
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "catalog_evidence_body_failed")?
        {
            if bytes.len().saturating_add(chunk.len()) > 2 * 1024 * 1024 {
                return Err("catalog_evidence_too_large".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let body: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "invalid_catalog_evidence")?;
        use crate::infra::hash::Sha256;
        Ok(serde_json::json!({"document":body,"responseUrl":url,
            "responseDigest":format!("{:x}",Sha256::digest(&bytes)),"digestBasis":"response_bytes_sha256"}))
    }

    /// Recording identity is independent of an edition or album track position.
    pub(crate) async fn recording_by_id_result(
        &self,
        id: &str,
    ) -> Result<ProviderRecording, RecordingLookupFailure> {
        let metrics = ProviderRetryMetrics::default();
        let mut context = self.retry_context.clone().unwrap_or_else(|| {
            let mut context =
                ProviderRetryContext::new(Arc::new(AtomicBool::new(false)), metrics.clone());
            context.max_attempts = 1;
            context
        });
        context.metrics = metrics.clone();
        let client = Self {
            http: self.http.clone(),
            base_url: self.base_url.clone(),
            retry_context: Some(context),
        };
        let response = client
            .send_with_retry(
                format!("{}/recording/{id}", self.base_url),
                &[("fmt", "json".into()), ("inc", "artist-credits".into())],
            )
            .await;
        if let Some(context) = &self.retry_context {
            context
                .metrics
                .retry_count
                .fetch_add(metrics.retry_count(), Ordering::AcqRel);
            if metrics.transient_failure() {
                context
                    .metrics
                    .observe_transient_failure(metrics.max_retry_after_seconds());
            }
        }
        let failure = |kind: &str, reason: String, status: Option<u16>, retryable: bool| {
            RecordingLookupFailure {
                kind: kind.into(),
                reason,
                status,
                retryable,
                retry_after_seconds: metrics.max_retry_after_seconds(),
                attempts: metrics.retry_count() + 1,
                observation: None,
            }
        };
        let response = response
            .map_err(|reason| failure("request", reason, None, metrics.transient_failure()))?;
        let status = response.status();
        let retry_after = retry_after_seconds(&response);
        if !response.status().is_success() {
            let mut error = failure(
                "http",
                format!("MusicBrainz recording HTTP {status}"),
                Some(status.as_u16()),
                retryable_status(status),
            );
            error.retry_after_seconds = error.retry_after_seconds.max(retry_after);
            return Err(error);
        }
        // Only an HTTP redirect on the same provider origin establishes a
        // canonical ID. A different ID in an unredirected JSON body is invalid.
        let endpoint = reqwest::Url::parse(&self.base_url).map_err(|_| {
            failure(
                "endpoint",
                "MusicBrainz recording endpoint invalid".into(),
                None,
                false,
            )
        })?;
        let canonical_id = if response.url().origin() == endpoint.origin() {
            response
                .url()
                .path_segments()
                .and_then(|mut parts| parts.next_back())
                .unwrap_or(id)
                .to_string()
        } else {
            return Err(failure(
                "identity",
                "MusicBrainz recording redirect origin changed".into(),
                Some(status.as_u16()),
                false,
            ));
        };
        let mut response_url = response.url().clone();
        let _ = response_url.set_username("");
        let _ = response_url.set_password(None);
        let value: serde_json::Value = response.json().await.map_err(|error| {
            failure(
                "response",
                "MusicBrainz recording response invalid".into(),
                Some(status.as_u16()),
                !error.is_decode(),
            )
        })?;
        use crate::infra::hash::Sha256;
        let observation = serde_json::json!({"version":1,"provider":"musicbrainz","sourceLevel":"recording",
            "requestedId":id,"canonicalId":canonical_id,"responseId":value["id"],"responseUrl":response_url.as_str(),
            "httpStatus":status.as_u16(),"fetchedAt":time::OffsetDateTime::now_utc().unix_timestamp(),
            "queryScope":"recording_id_with_artist_credits","responseDigest":format!("{:x}",Sha256::digest(value.to_string().as_bytes())),"digestBasis":"parsed_json_serialization_sha256",
            "title":value["title"],"disambiguation":value["disambiguation"],"recordingDurationMs":value["length"],"releaseTrackDurationMs":null,
            "rawOrderedBilling":value["artist-credit"],"roleRelationships":value["relations"],"roleScope":"only_relationships_present_in_response_not_requested_or_inferred"});
        let mut recording = parse_musicbrainz_recording(&value, &canonical_id).map_err(|kind| {
            let mut error = failure(
                kind,
                format!("MusicBrainz recording identity incomplete: {kind}"),
                Some(status.as_u16()),
                false,
            );
            error.observation = Some(observation.clone());
            error
        })?;
        recording.requested_id = id.into();
        recording.observation = Some(observation);
        Ok(recording)
    }

    /// Like [`Self::release_by_id`], but returns the failure reason instead of
    /// collapsing every transport/HTTP/parse error into "not found". Used by
    /// the manual Search dialog so a rate limit or network error is not
    /// misreported as a missing release.
    pub async fn release_by_id_result(&self, release_id: &str) -> Result<ProviderAlbum, String> {
        let response = self
            .send_with_retry(
                format!("{}/release/{release_id}", self.base_url),
                &[
                    ("fmt", "json".to_string()),
                    (
                        "inc",
                        "recordings+artist-credits+labels+url-rels".to_string(),
                    ),
                ],
            )
            .await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(format!("MusicBrainz release not found: {release_id}"));
        }
        if !status.is_success() {
            let retry_hint = retry_after_seconds(&response)
                .map(|value| format!(" (retry after {value}s)"))
                .unwrap_or_default();
            return Err(format!(
                "MusicBrainz request failed with HTTP {status}{retry_hint}"
            ));
        }
        let value = response
            .json::<serde_json::Value>()
            .await
            .map_err(|e| format!("MusicBrainz response could not be parsed: {e}"))?;
        parse_musicbrainz_release(&value, release_id)
            .ok_or_else(|| format!("MusicBrainz release not found: {release_id}"))
    }

    pub async fn search_album(
        &self,
        artist: &str,
        album: &str,
        max_candidates: usize,
    ) -> Vec<ProviderAlbum> {
        self.search_album_result(artist, album, max_candidates)
            .await
            .unwrap_or_default()
    }

    pub async fn search_album_result(
        &self,
        artist: &str,
        album: &str,
        max_candidates: usize,
    ) -> Result<Vec<ProviderAlbum>, String> {
        if artist.is_empty() || album.is_empty() || max_candidates == 0 {
            return Ok(Vec::new());
        }
        let stripped = strip_album_subtitle(album);
        let query = format!(
            "artist:\"{}\" AND release:\"{}\"",
            escape_musicbrainz_query(artist),
            escape_musicbrainz_query(&stripped)
        );
        let response = self
            .send_with_retry(
                format!("{}/release", self.base_url),
                &[
                    ("query", query),
                    ("fmt", "json".to_string()),
                    ("limit", max_candidates.min(25).to_string()),
                ],
            )
            .await
            .map_err(|error| format!("MusicBrainz search failed: {error}"))?
            .error_for_status()
            .map_err(|error| format!("MusicBrainz search failed: {error}"))?;
        let body = response
            .json::<serde_json::Value>()
            .await
            .map_err(|error| format!("MusicBrainz search could not be parsed: {error}"))?;
        let releases = body
            .get("releases")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "MusicBrainz search response missing releases array".to_string())?;
        let releases = releases
            .iter()
            .take(max_candidates)
            .filter_map(|release| {
                let id = release.get("id")?.as_str()?.to_string();
                Some((id, parse_musicbrainz_search_release(release)))
            })
            .collect::<Vec<_>>();
        let mut albums = Vec::new();
        let mut detail_error = None;
        for (release_id, _) in releases {
            match self.release_by_id_result(&release_id).await {
                Ok(album) => albums.push(album),
                Err(error) => detail_error = Some(error),
            }
        }
        if let Some(error) = detail_error {
            return Err(error);
        }
        Ok(albums)
    }

    pub async fn artist_release_page(
        &self,
        artist_id: &str,
        page: u32,
        limit: u32,
    ) -> Vec<ProviderReleaseSummary> {
        self.artist_release_page_result(artist_id, page, limit)
            .await
            .unwrap_or_default()
    }

    /// Discover the unique matching release group and require a complete,
    /// bounded inventory before using any across-edition position invariant.
    pub(crate) async fn single_medium_release_group(
        &self,
        artist: &str,
        album: &str,
    ) -> Result<SingleMediumGroup, ReleaseGroupFailure> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let query = format!(
            "artist:\"{}\" AND release:\"{}\"",
            escape_musicbrainz_query(artist),
            escape_musicbrainz_query(album)
        );
        let search = self
            .release_group_projection(
                &[
                    ("query", query),
                    ("fmt", "json".into()),
                    ("limit", "25".into()),
                ],
                deadline,
                None,
            )
            .await?;
        let found = search["releases"]
            .as_array()
            .ok_or("missing release search rows")?;
        if found.len() > 25 || search["count"].as_u64() != Some(found.len() as u64) {
            return Err("release group discovery is incomplete".into());
        }
        let groups = found
            .iter()
            .filter(|row| {
                row["status"].as_str() != Some("Bootleg")
                    && row["title"].as_str().is_some_and(|name| {
                        name.eq_ignore_ascii_case(album)
                            || name
                                .split_once('(')
                                .is_some_and(|(base, _)| base.trim().eq_ignore_ascii_case(album))
                    })
            })
            .map(|row| {
                row["release-group"]["id"].as_str()
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    .ok_or("invalid release group ID")
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        if groups.len() != 1 {
            return Err("release group identity is missing or ambiguous".into());
        }
        let group = groups.first().unwrap().to_string();
        let browse = self
            .release_group_projection(
                &[
                    ("release-group", group.clone()),
                    ("fmt", "json".into()),
                    ("limit", "25".into()),
                    ("inc", "recordings+artist-credits".into()),
                ],
                deadline,
                Some(&group),
            )
            .await?;
        let rows = browse["releases"]
            .as_array()
            .ok_or("missing release group rows")?;
        if rows.is_empty()
            || rows.len() > 25
            || browse["release-offset"].as_u64() != Some(0)
            || browse["release-count"].as_u64() != Some(rows.len() as u64)
        {
            return Err("release group inventory is incomplete".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        let releases = rows
            .iter()
            .map(|row| {
                let id = row["id"].as_str().ok_or("missing release ID")?;
                if uuid::Uuid::parse_str(id).is_err() || !ids.insert(id) {
                    return Err("invalid or duplicate release group entry".into());
                }
                if row.get("release-group").is_some_and(|value| value["id"] != group) {
                    return Err("release group membership mismatch".into());
                }
                parse_single_medium_release(row, id)
            })
            .collect::<Result<Vec<_>, String>>()
            .map_err(ReleaseGroupFailure::Rejected)?;
        Ok(SingleMediumGroup { id: group, releases })
    }

    async fn release_group_projection(
        &self,
        query: &[(&str, String)],
        deadline: tokio::time::Instant,
        group: Option<&str>,
    ) -> Result<serde_json::Value, ReleaseGroupFailure> {
        let unavailable = |reason| ReleaseGroupFailure::Unavailable {
            reason,
            group: group.map(str::to_owned),
        };
        tokio::time::timeout_at(deadline, async {
            let mut response = self.send_with_retry(format!("{}/release", self.base_url), query)
                .await.map_err(unavailable)?;
            let status = response.status();
            if !status.is_success() {
                let reason = format!("MusicBrainz HTTP {status}");
                return Err(if retryable_status(status) {
                    unavailable(reason)
                } else {
                    ReleaseGroupFailure::Rejected(reason)
                });
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|error| unavailable(error.to_string()))? {
                if body.len() + chunk.len() > 4 * 1024 * 1024 {
                    return Err("release group response exceeds the byte limit".into());
                }
                body.extend_from_slice(&chunk);
            }
            serde_json::from_slice(&body).map_err(|error| ReleaseGroupFailure::Rejected(error.to_string()))
        }).await.map_err(|_| unavailable("deadline".into()))?
    }

    pub(crate) async fn single_medium_release_by_id(
        &self,
        id: &str,
    ) -> Result<ProviderAlbum, String> {
        let (id, body) = self.single_medium_release_response(id).await?;
        parse_single_medium_release(&body, &id)
    }

    async fn single_medium_release_response(
        &self,
        id: &str,
    ) -> Result<(String, serde_json::Value), String> {
        let id = uuid::Uuid::parse_str(id)
            .map_err(|error| error.to_string())?
            .to_string();
        let body = self
            .send_with_retry(
                format!("{}/release/{id}", self.base_url),
                &[
                    ("fmt", "json".into()),
                    ("inc", "recordings+artist-credits+labels+url-rels".into()),
                ],
            )
            .await?
            .error_for_status()
            .map_err(|error| error.to_string())?
            .json::<serde_json::Value>()
            .await
            .map_err(|error| error.to_string())?;
        Ok((id, body))
    }

    pub(crate) async fn recording_release_titles(
        &self,
        id: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let id = uuid::Uuid::parse_str(id).map_err(|e| e.to_string())?.to_string();
        let body = request_musicbrainz_json(
            &self.http,
            format!("{}/release", self.base_url),
            &[("recording", id), ("fmt", "json".into()), ("limit", "25".into())],
            "recording release membership",
            self.retry_context.as_ref(),
        ).await?;
        parse_recording_release_titles(&body)
    }

    pub(crate) async fn linked_digital_single(
        &self, id: &str,
    ) -> Result<(ProviderAlbum, Vec<String>), String> {
        let (id, body) = self.single_medium_release_response(id).await?;
        let album = parse_single_medium_release(&body, &id)?;
        if body["status"].as_str() != Some("Official")
            || album.formats.as_slice() != ["Digital Media"] || album.tracks.len() != 1 {
            return Err("recording release is not an official one-track digital issue".into());
        }
        let links = body["relations"].as_array().into_iter().flatten()
            .filter(|row| matches!(row["type"].as_str(), Some("free streaming" | "streaming")))
            .filter_map(|row| row["url"]["resource"].as_str().map(str::to_owned))
            .collect();
        Ok((album, links))
    }

    pub async fn artist_release_page_result(
        &self,
        artist_id: &str,
        page: u32,
        limit: u32,
    ) -> Result<Vec<ProviderReleaseSummary>, String> {
        let offset = page.saturating_sub(1).saturating_mul(limit);
        let response = self
            .send_with_retry(
                format!("{}/release", self.base_url),
                &[
                    ("artist", artist_id.to_string()),
                    ("limit", limit.to_string()),
                    ("offset", offset.to_string()),
                    ("fmt", "json".to_string()),
                    (
                        "inc",
                        "artist-credits+labels+media+release-groups".to_string(),
                    ),
                ],
            )
            .await
            .map_err(|error| format!("MusicBrainz artist releases failed: {error}"))?
            .error_for_status()
            .map_err(|error| format!("MusicBrainz artist releases failed: {error}"))?;
        let body = response
            .json::<serde_json::Value>()
            .await
            .map_err(|error| format!("MusicBrainz artist releases could not be parsed: {error}"))?;
        let releases = body
            .get("releases")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                "MusicBrainz artist releases response missing releases array".to_string()
            })?;
        Ok(releases
            .iter()
            .filter_map(|release| {
                let id = release.get("id")?.as_str()?.to_string();
                let title = release.get("title")?.as_str()?.to_string();
                let year = release
                    .get("date")
                    .and_then(serde_json::Value::as_str)
                    .filter(|date| date.len() >= 4)
                    .and_then(|date| date[..4].parse().ok());
                let artist_name = release
                    .get("artist-credit")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|credit| credit.first())
                    .and_then(|credit| credit.get("name"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let country = release
                    .get("country")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let formats = release
                    .get("media")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|medium| {
                        medium
                            .get("format")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
                    .collect();
                let catalog_number = release
                    .get("label-info")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|labels| labels.first())
                    .and_then(|label| label.get("catalog-number"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let barcode = release
                    .get("barcode")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                Some(ProviderReleaseSummary {
                    id,
                    title,
                    year,
                    kind: release
                        .get("release-group")
                        .and_then(|group| group.get("primary-type"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    artist_name,
                    country,
                    formats,
                    catalog_number,
                    barcode,
                    track_count: musicbrainz_track_count(release),
                })
            })
            .collect())
    }

    /// Fetch one complete lightweight artist catalog page without fetching
    /// release details. MusicBrainz may return fewer rows than `limit` because
    /// release pages are bounded by their total track count.
    pub async fn artist_release_summary_page_result(
        &self,
        artist_id: &str,
        offset: u32,
        limit: u32,
    ) -> Result<ReleaseSummaryPage, String> {
        let response = self
            .send_with_retry(
                format!("{}/release", self.base_url),
                &[
                    ("artist", artist_id.to_string()),
                    ("limit", limit.to_string()),
                    ("offset", offset.to_string()),
                    ("fmt", "json".to_string()),
                    ("inc", "artist-credits+media+release-groups".to_string()),
                ],
            )
            .await
            .map_err(|error| format!("MusicBrainz artist release summaries failed: {error}"))?
            .error_for_status()
            .map_err(|error| format!("MusicBrainz artist release summaries failed: {error}"))?;
        let body = response
            .json::<serde_json::Value>()
            .await
            .map_err(|error| {
                format!("MusicBrainz artist release summaries could not be parsed: {error}")
            })?;
        let releases = body
            .get("releases")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                "MusicBrainz artist release summaries response missing releases array".to_string()
            })?;
        let returned = u32::try_from(releases.len()).unwrap_or(u32::MAX);
        let total = body
            .get("release-count")
            .or_else(|| body.get("count"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        if returned == 0 && total.is_some_and(|total| offset < total) {
            return Err(format!(
                "MusicBrainz artist release discovery incomplete: empty page at offset {offset} before advertised total {}",
                total.unwrap_or_default()
            ));
        }
        let summaries = releases
            .iter()
            .filter_map(parse_musicbrainz_search_summary)
            .collect::<Vec<_>>();
        let next_offset = next_musicbrainz_offset(offset, returned, total);
        Ok(ReleaseSummaryPage {
            summaries,
            total,
            returned,
            next_offset,
            next_page: None,
        })
    }

    pub async fn search_artist_by_name(&self, artist: &str) -> Option<ProviderArtist> {
        self.search_artist_by_name_result(artist)
            .await
            .ok()
            .flatten()
    }

    pub async fn search_artist_by_name_result(
        &self,
        artist: &str,
    ) -> Result<Option<ProviderArtist>, String> {
        if artist.trim().is_empty() {
            return Ok(None);
        }
        let query = format!("artist:\"{}\"", escape_musicbrainz_query(artist));
        let mut query = vec![
            ("query", query),
            ("fmt", "json".to_string()),
            ("limit", "5".to_string()),
        ];
        let mut response = request_musicbrainz_json(
            &self.http,
            format!("{}/artist/", self.base_url),
            &query,
            "artist",
            self.retry_context.as_ref(),
        )
        .await?;
        let alias_lookup = contains_cjk(artist)
            && response
                .get("artists")
                .and_then(serde_json::Value::as_array)
                .is_some_and(Vec::is_empty);
        if alias_lookup {
            query[0].1 = format!("alias:\"{}\"", escape_musicbrainz_query(artist));
            response = request_musicbrainz_json(
                &self.http,
                format!("{}/artist/", self.base_url),
                &query,
                "artist alias",
                self.retry_context.as_ref(),
            )
            .await?;
        }
        let artists = response
            .get("artists")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "MusicBrainz artist response is missing artists".to_string())?;
        let Some(candidate) = artists
            .iter()
            .find(|candidate| musicbrainz_artist_matches_name(candidate, artist))
            .or_else(|| (!alias_lookup).then(|| artists.first()).flatten())
        else {
            return Ok(None);
        };
        let id = candidate
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "MusicBrainz artist response has an invalid artist ID".to_string())?
            .to_string();
        let name = candidate
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "MusicBrainz artist response has an invalid artist name".to_string())?
            .to_string();
        let mut aliases = candidate
            .get("aliases")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|alias| alias.get("name").and_then(serde_json::Value::as_str))
            .map(str::to_string)
            .collect::<Vec<_>>();
        if musicbrainz_artist_matches_name(candidate, artist)
            && name != artist
            && !aliases.contains(&name)
        {
            aliases.push(name.clone());
        }
        Ok(Some(ProviderArtist { id, name, aliases }))
    }

    /// Paged release search returning lightweight summaries (no track detail).
    /// Returns `Err` for network/parse failures — unlike `search_album` which
    /// silently returns an empty vec. Leaves existing `search_album` unchanged.
    pub async fn search_release_summaries(
        &self,
        query_parts: &[(&str, &str)],
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<ReleaseSearchSummary>, u32), String> {
        let query: String = query_parts
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| {
                if v.contains(' ') {
                    format!("{k}:\"{}\"", escape_musicbrainz_query(v))
                } else {
                    format!("{k}:{}", escape_musicbrainz_query(v))
                }
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        if query.is_empty() {
            return Err("At least one search parameter is required".to_string());
        }
        let query = vec![
            ("query", query),
            ("limit", limit.to_string()),
            ("offset", offset.to_string()),
            ("fmt", "json".to_string()),
        ];
        let response = request_musicbrainz_json(
            &self.http,
            format!("{}/release", self.base_url),
            &query,
            "",
            self.retry_context.as_ref(),
        )
        .await?;
        let count = response
            .get("count")
            .ok_or_else(|| "MusicBrainz response is missing count".to_string())?
            .as_u64()
            .and_then(|count| u32::try_from(count).ok())
            .ok_or_else(|| "MusicBrainz response has an invalid count".to_string())?;
        let summaries = response
            .get("releases")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(parse_musicbrainz_search_summary)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok((summaries, count))
    }

    /// Browse all releases associated with one canonical artist. This uses
    /// MusicBrainz's browse endpoint rather than the Lucene search index and
    /// includes medium metadata needed for lightweight track counts.
    pub async fn browse_release_summaries(
        &self,
        artist_id: &str,
        page: u32,
        limit: u32,
    ) -> Result<(Vec<ReleaseSearchSummary>, u32), String> {
        let offset = page.saturating_sub(1).saturating_mul(limit);
        let query = vec![
            ("artist", artist_id.to_string()),
            ("limit", limit.to_string()),
            ("offset", offset.to_string()),
            ("fmt", "json".to_string()),
            ("inc", "artist-credits+media".to_string()),
        ];
        let response = request_musicbrainz_json(
            &self.http,
            format!("{}/release", self.base_url),
            &query,
            "",
            self.retry_context.as_ref(),
        )
        .await?;
        let total = response
            .get("release-count")
            .ok_or_else(|| "MusicBrainz browse response is missing release-count".to_string())?
            .as_u64()
            .and_then(|count| u32::try_from(count).ok())
            .ok_or_else(|| {
                "MusicBrainz browse response has an invalid release-count".to_string()
            })?;
        let summaries = response
            .get("releases")
            .and_then(serde_json::Value::as_array)
            .map(|releases| {
                releases
                    .iter()
                    .filter_map(parse_musicbrainz_search_summary)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok((summaries, total))
    }
}

async fn request_musicbrainz_json(
    http: &Client,
    url: String,
    query: &[(&str, String)],
    context: &str,
    retry_context: Option<&ProviderRetryContext>,
) -> Result<serde_json::Value, String> {
    let label = if context.is_empty() {
        "MusicBrainz".to_string()
    } else {
        format!("MusicBrainz {context}")
    };
    let attempts = retry_context.map(|value| value.max_attempts).unwrap_or(2);
    for attempt in 0..attempts {
        if let Some(retry_context) = retry_context {
            if retry_context.cancelled.load(Ordering::Acquire) {
                return Err(format!("{label} request cancelled"));
            }
        }
        if !wait_for_musicbrainz_with_cancellation(
            &url,
            retry_context.map(|value| value.cancelled.as_ref()),
        )
        .await
        {
            return Err(format!("{label} request cancelled"));
        }
        let response = match http.get(&url).query(query).send().await {
            Ok(response) => response,
            Err(error) => {
                let retryable =
                    retry_context.is_some() && (error.is_timeout() || error.is_connect());
                if !retryable || attempt + 1 >= attempts {
                    if retryable {
                        retry_context
                            .unwrap()
                            .metrics
                            .observe_transient_failure(None);
                    }
                    return Err(format!("{label} request failed: transport error"));
                }
                let retry_context = retry_context.expect("retry context exists");
                let delay = retry_context.retry_delay(usize::from(attempt), None);
                retry_context.metrics.record_retry(None);
                tracing::warn!(
                    provider = "musicbrainz",
                    context = %context,
                    attempt = attempt + 1,
                    delay_ms = delay.as_millis(),
                    "transient provider request error; retrying"
                );
                if !sleep_with_cancellation(delay, Some(&retry_context.cancelled)).await {
                    return Err(format!("{label} request cancelled"));
                }
                continue;
            }
        };
        let status = response.status();
        let retry_after = retry_after_seconds(&response);
        let should_retry = if retry_context.is_some() {
            retryable_status(status)
        } else {
            status == reqwest::StatusCode::SERVICE_UNAVAILABLE
        };
        if should_retry && attempt + 1 < attempts {
            if let Some(retry_context) = retry_context {
                let delay = retry_context.inline_retry_delay(usize::from(attempt), retry_after)?;
                retry_context.metrics.record_retry(retry_after);
                tracing::warn!(
                    provider = "musicbrainz",
                    context = %context,
                    attempt = attempt + 1,
                    status = status.as_u16(),
                    delay_ms = delay.as_millis(),
                    "transient provider HTTP response; retrying"
                );
                if !sleep_with_cancellation(delay, Some(&retry_context.cancelled)).await {
                    return Err(format!("{label} request cancelled"));
                }
            } else {
                let retry_after = retry_after.unwrap_or(1);
                tokio::time::sleep(Duration::from_secs(retry_after)).await;
            }
            continue;
        }
        if !status.is_success() {
            if retryable_status(status) {
                if let Some(context) = retry_context {
                    context.metrics.observe_transient_failure(retry_after);
                }
            }
            let retry_hint = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .map(|value| format!(" (retry after {value}s)"))
                .unwrap_or_default();
            return Err(format!("{label} HTTP error: HTTP {status}{retry_hint}"));
        }
        return response
            .json::<serde_json::Value>()
            .await
            .map_err(|error| format!("{label} parse error: {error}"));
    }
    unreachable!("MusicBrainz request retry loop always returns")
}

/// Escape value for a quoted MusicBrainz Lucene field term.
/// Used by search_artist_by_name and search_album where exact
/// name matching is critical (artist and title fields).
fn escape_musicbrainz_query(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn musicbrainz_artist_matches_name(candidate: &serde_json::Value, artist: &str) -> bool {
    ["name", "sort-name"].into_iter().any(|field| {
        candidate
            .get(field)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| artist_exact_match(name, artist))
    }) || candidate
        .get("aliases")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|alias| alias.get("name").and_then(serde_json::Value::as_str))
        .any(|alias| artist_exact_match(alias, artist))
}

pub async fn resolve_artist_identity_with_clients(
    musicbrainz: &MusicBrainzClient,
    discogs: &DiscogsClient,
    artist: &str,
    use_musicbrainz: bool,
    use_discogs: bool,
) -> ArtistIdentity {
    resolve_artist_identity_with_clients_result(
        musicbrainz,
        discogs,
        artist,
        use_musicbrainz,
        use_discogs,
    )
    .await
    .identity
}

pub async fn resolve_artist_identity_with_clients_result(
    musicbrainz: &MusicBrainzClient,
    discogs: &DiscogsClient,
    artist: &str,
    use_musicbrainz: bool,
    use_discogs: bool,
) -> ArtistIdentityResolution {
    if artist.trim().is_empty() {
        return ArtistIdentityResolution::default();
    }
    let musicbrainz_lookup = if use_musicbrainz {
        musicbrainz.search_artist_by_name_result(artist).await
    } else {
        Ok(None)
    };
    let musicbrainz_error = musicbrainz_lookup.as_ref().err().cloned();
    let musicbrainz_artist = musicbrainz_lookup.ok().flatten();
    let direct_discogs_lookup = if use_discogs {
        discogs.search_artist_exact_result(artist).await
    } else {
        Ok(None)
    };
    let direct_discogs_succeeded = direct_discogs_lookup.is_ok();
    let mut discogs_error = direct_discogs_lookup.as_ref().err().cloned();
    let mut discogs_artist_id = direct_discogs_lookup.ok().flatten();
    if discogs_artist_id.is_none() && use_discogs {
        let mut found = None;
        if let Some(musicbrainz_artist) = musicbrainz_artist.as_ref() {
            for alias in musicbrainz_artist
                .aliases
                .iter()
                .filter(|alias| alias.is_ascii())
            {
                match discogs.search_artist_exact_result(alias).await {
                    Ok(Some(id)) => {
                        found = Some(id);
                        break;
                    }
                    Ok(None) => {}
                    Err(error) if !direct_discogs_succeeded && discogs_error.is_none() => {
                        discogs_error = Some(error);
                    }
                    Err(_) => {}
                }
            }
        }
        if found.is_some() {
            discogs_error = None;
        }
        discogs_artist_id = found;
    }
    ArtistIdentityResolution {
        identity: ArtistIdentity {
            musicbrainz_artist_id: musicbrainz_artist.as_ref().map(|artist| artist.id.clone()),
            discogs_artist_id,
            aliases: musicbrainz_artist
                .map(|artist| artist.aliases)
                .unwrap_or_default(),
        },
        musicbrainz_error,
        discogs_error,
    }
}

/// Strip common parenthesised subtitles and edition annotations from an
/// album name so they do not poison MusicBrainz Lucene field searches.
fn strip_album_subtitle(album: &str) -> String {
    let re = Regex::new(
        r"(?i)[（(][^）)]*(?:精選|精歌|精选|精选集|新歌|新曲|首張|經典|專輯|album|edition|version|disc|remaster)[^）)]*[）)]",
    )
    .expect("valid subtitle regex");
    re.replace_all(album, "").trim().to_string()
}

fn parse_musicbrainz_search_release(value: &serde_json::Value) -> Option<ProviderAlbum> {
    let id = value.get("id")?.as_str()?.to_string();
    let title = value.get("title")?.as_str()?.to_string();
    let credit = value
        .get("artist-credit")
        .and_then(serde_json::Value::as_array)
        .and_then(|credit| credit.first());
    let artist = credit
        .and_then(|credit| credit.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Some(ProviderAlbum {
        id,
        title,
        artists: artist.iter().cloned().collect(),
        artist,
        artist_id: credit
            .and_then(|credit| credit.get("artist"))
            .and_then(|artist| artist.get("id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        year: value
            .get("date")
            .and_then(serde_json::Value::as_str)
            .filter(|date| date.len() >= 4)
            .map(|date| date[..4].to_string()),
        genre: None,
        tracks: Vec::new(),
        ..ProviderAlbum::default()
    })
}

/// Parse a single MusicBrainz search result into a lightweight `ReleaseSearchSummary`.
/// Uses only the release-search response fields — does NOT fetch `/release/{id}`.
fn parse_musicbrainz_search_summary(value: &serde_json::Value) -> Option<ReleaseSearchSummary> {
    let id = value.get("id")?.as_str()?.to_string();
    let title = value.get("title")?.as_str()?.to_string();
    let credit = value
        .get("artist-credit")
        .and_then(serde_json::Value::as_array)
        .and_then(|credit| credit.first());
    let artist = credit
        .and_then(|credit| credit.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let year = value
        .get("date")
        .and_then(serde_json::Value::as_str)
        .filter(|date| date.len() >= 4)
        .map(|date| date[..4].to_string());
    let country = value
        .get("country")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let formats = value
        .get("media")
        .and_then(serde_json::Value::as_array)
        .map(|media| {
            media
                .iter()
                .filter_map(|m| {
                    m.get("format")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let barcode = value
        .get("barcode")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let catalog_number = value
        .get("label-info")
        .and_then(serde_json::Value::as_array)
        .and_then(|labels| {
            labels
                .first()
                .and_then(|li| li.get("catalog-number"))
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    Some(ReleaseSearchSummary {
        provider: "musicbrainz".to_string(),
        id,
        kind: value
            .get("release-group")
            .and_then(|group| group.get("primary-type"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        title,
        artist,
        year,
        country,
        formats,
        track_count: musicbrainz_track_count(value),
        catalog_number,
        barcode,
    })
}

fn musicbrainz_track_count(value: &serde_json::Value) -> Option<u32> {
    if let Some(media) = value.get("media").and_then(serde_json::Value::as_array) {
        if media.iter().any(|medium| {
            medium
                .get("tracks")
                .and_then(serde_json::Value::as_array)
                .is_some()
        }) {
            // Resolver parsing deduplicates identical media (for example SACD
            // and CD copies), so count the same playable tracks here.
            return musicbrainz_media_track_count(media);
        }
        if !media.is_empty() {
            return media.iter().try_fold(0_u32, |total, medium| {
                let count = u32::try_from(medium.get("track-count")?.as_u64()?).ok()?;
                total.checked_add(count)
            });
        }
    }
    value
        .get("track-count")
        .and_then(serde_json::Value::as_u64)
        .and_then(|count| u32::try_from(count).ok())
}

fn musicbrainz_medium_signature(medium: &serde_json::Value) -> Option<Vec<String>> {
    let tracks = medium.get("tracks")?.as_array()?;
    Some(
        tracks
            .iter()
            .map(|track| {
                let number = track
                    .get("number")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        track
                            .get("position")
                            .and_then(serde_json::Value::as_i64)
                            .map(|position| position.to_string())
                    })
                    .unwrap_or_default();
                let recording = track.get("recording");
                let title = track
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| {
                        recording
                            .and_then(|value| value.get("title"))
                            .and_then(serde_json::Value::as_str)
                    })
                    .unwrap_or_default();
                format!("{number}:{title}")
            })
            .collect(),
    )
}

fn musicbrainz_media_track_count(media: &[serde_json::Value]) -> Option<u32> {
    if media.is_empty()
        || !media.iter().all(|medium| {
            medium
                .get("tracks")
                .and_then(serde_json::Value::as_array)
                .is_some()
        })
    {
        return None;
    }
    let mut seen_signatures = Vec::new();
    let mut total = 0_u32;
    for (index, medium) in media.iter().enumerate() {
        let tracks = medium.get("tracks")?.as_array()?;
        if tracks.is_empty() {
            continue;
        }
        let format = musicbrainz_medium_format(medium);
        let signature = (
            is_video_medium(format),
            (format == Some("Blu-ray Audio")).then_some(index),
            musicbrainz_medium_signature(medium)?,
        );
        if seen_signatures.contains(&signature) {
            continue;
        }
        seen_signatures.push(signature);
        total = total.checked_add(u32::try_from(tracks.len()).ok()?)?;
    }
    (total > 0).then_some(total)
}

pub(crate) fn is_video_medium(label: Option<&str>) -> bool {
    label.is_some_and(|label| {
        let label = label.to_ascii_lowercase();
        label.contains("video")
            || (label.contains("blu-ray") && label != "blu-ray audio")
            || label == "vcd"
            || label == "dvd"
    })
}

pub(crate) fn musicbrainz_medium_format(medium: &serde_json::Value) -> Option<&str> {
    let format = medium["format"].as_str()?;
    if matches!(format.to_ascii_lowercase().as_str(), "blu-ray" | "blu-ray audio") {
        if medium["tracks"].as_array().is_some_and(|tracks| {
            !tracks.is_empty()
                && medium["track-count"].as_u64() == Some(tracks.len() as u64)
                && tracks.iter().all(|track| track["recording"]["video"].is_boolean())
                && tracks.iter().any(|track| track["recording"]["video"].as_bool() == Some(false))
        })
        {
            return Some("Blu-ray Audio");
        }
        return Some("Blu-ray");
    }
    Some(format)
}

fn parse_recording_release_titles(body: &serde_json::Value) -> Result<Vec<(String, String)>, String> {
    let rows = body["releases"]
        .as_array()
        .ok_or("missing recording release inventory")?;
    if rows.is_empty() || rows.len() > 25
        || body["release-offset"].as_u64() != Some(0)
        || body["release-count"].as_u64() != Some(rows.len() as u64)
    {
        return Err("recording release inventory is incomplete".into());
    }
    let mut ids = HashSet::new();
    rows.iter().map(|row| {
        let id = row["id"].as_str().and_then(|raw| uuid::Uuid::parse_str(raw).ok())
            .ok_or("missing recording release ID")?.to_string();
        if !ids.insert(id.clone()) {
            return Err("duplicate recording release ID".into());
        }
        let title = row["title"].as_str().filter(|title| !title.trim().is_empty())
            .ok_or("missing recording release title")?.to_owned();
        Ok((id, title))
    }).collect()
}

/// Cover Art Archive lists `http://` image URLs and serves them without
/// redirecting; the archive hosts serve the same paths over HTTPS.
fn archive_image_url(url: &str) -> std::borrow::Cow<'_, str> {
    let Some(rest) = url.strip_prefix("http://") else {
        return url.into();
    };
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    if host == "coverartarchive.org" || host == "archive.org" || host.ends_with(".archive.org") {
        format!("https://{rest}").into()
    } else {
        url.into()
    }
}

#[cfg(test)]
#[test]
fn cover_art_archive_images_are_fetched_over_https() {
    // The archive's JSON lists http:// image URLs and serves them without a
    // redirect; those bytes are embedded in tags, so they must not be swappable.
    assert_eq!(
        archive_image_url("http://coverartarchive.org/release/x/1-500.jpg"),
        "https://coverartarchive.org/release/x/1-500.jpg"
    );
    assert_eq!(
        archive_image_url("http://ia800.us.archive.org/9/items/mbid-x/1.jpg"),
        "https://ia800.us.archive.org/9/items/mbid-x/1.jpg"
    );
    // Test replay servers and look-alike hosts keep their URL.
    assert_eq!(archive_image_url("http://127.0.0.1:4100/1.jpg"), "http://127.0.0.1:4100/1.jpg");
    assert_eq!(
        archive_image_url("http://notarchive.org.evil.test/1.jpg"),
        "http://notarchive.org.evil.test/1.jpg"
    );
}

#[cfg(test)]
#[test]
fn recording_release_inventory_must_begin_at_zero_and_have_distinct_rows() {
    let mut body = serde_json::json!({"release-count":2,"release-offset":0,"releases":[
        {"id":"11111111-1111-4111-8111-111111111111","title":"Title"},
        {"id":"22222222-2222-4222-8222-222222222222","title":"Other Issue"}
    ]});
    assert_eq!(parse_recording_release_titles(&body).unwrap().len(), 2);
    body["release-offset"] = 1.into();
    assert!(parse_recording_release_titles(&body).is_err());
    body["release-offset"] = 0.into();
    body["releases"][1]["id"] = body["releases"][0]["id"].clone();
    assert!(parse_recording_release_titles(&body).is_err());
}

fn parse_single_medium_release(row: &serde_json::Value, id: &str) -> Result<ProviderAlbum, String> {
    let [medium] = row["media"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return Err("release has a competing medium".into());
    };
    let tracks = medium["tracks"].as_array().ok_or("missing medium tracks")?;
    let format = musicbrainz_medium_format(medium);
    if row["id"].as_str() != Some(id)
        || medium["position"].as_u64() != Some(1)
        || is_video_medium(format)
        || (format == Some("Blu-ray Audio")
            && tracks.iter().any(|track| track["recording"]["video"].as_bool() == Some(true)))
        || tracks.is_empty()
        || medium["track-count"].as_u64() != Some(tracks.len() as u64)
        || tracks
            .iter()
            .enumerate()
            .any(|(index, track)| track["position"].as_u64() != Some(index as u64 + 1))
    {
        return Err("release medium is incomplete".into());
    }
    parse_musicbrainz_release(row, id).ok_or_else(|| "release tracklist could not be parsed".into())
}

#[cfg(test)]
#[test]
fn an_identical_second_medium_cannot_establish_disc_one() {
    let medium = serde_json::json!({"position":1,"track-count":1,"tracks":[
        {"position":1,"recording":{"id":"track","title":"Song","length":100000}}
    ]});
    let mut release = serde_json::json!({"id":"fixture","title":"Single","media":[medium.clone()]});
    assert!(parse_single_medium_release(&release, "fixture").is_ok());
    release["media"][0]["track-count"] = 2.into();
    assert!(parse_single_medium_release(&release, "fixture").is_err());
    release["media"] = serde_json::json!([medium.clone(), medium]);
    release["media"][1]["position"] = 2.into();
    assert!(parse_single_medium_release(&release, "fixture").is_err());
}

#[cfg(test)]
#[test]
fn musicbrainz_blu_ray_requires_complete_explicit_audio_track_metadata() {
    let track = serde_json::json!({
        "position":1,"title":"Come Together (2019 mix)",
        "recording":{"id":"track","title":"Come Together (2019 mix)","video":false}
    });
    let mut release = serde_json::json!({
        "id":"fixture","title":"Abbey Road (anniversary super deluxe edition)",
        "media":[{"position":1,"format":"Blu-ray","track-count":1,"tracks":[track]}]
    });
    let parsed = parse_single_medium_release(&release, "fixture").unwrap();
    assert!(!is_video_medium(parsed.tracks[0].media_type.as_deref()));
    assert!(!is_video_medium(Some(&parsed.formats[0])));
    let candidate = crate::commands::auto_tag::musicbrainz_candidate(parsed);
    assert_eq!(candidate.tracks[0].disc_number, Some(1));

    for video in [Some(true), None] {
        let recording = release["media"][0]["tracks"][0]["recording"]
            .as_object_mut().unwrap();
        if let Some(video) = video {
            recording.insert("video".into(), video.into());
        } else {
            recording.remove("video");
        }
        assert!(parse_single_medium_release(&release, "fixture").is_err());
        let candidate = crate::commands::auto_tag::musicbrainz_candidate(
            parse_musicbrainz_release(&release, "fixture").unwrap()
        );
        assert!(candidate.tracks.is_empty());
    }
    release["media"][0]["tracks"][0]["recording"]["video"] = false.into();
    release["media"][0]["track-count"] = 2.into();
    assert!(parse_single_medium_release(&release, "fixture").is_err());
    release["media"][0]["track-count"] = 1.into();
    release["media"][0]["format"] = "DVD-Video".into();
    assert!(parse_single_medium_release(&release, "fixture").is_err());

    release["media"][0]["format"] = "Blu-ray".into();
    release["media"][0]["track-count"] = 2.into();
    release["media"][0]["tracks"].as_array_mut().unwrap().push(serde_json::json!({
        "position":2,"title":"Come Together (video)","recording":{"id":"video","video":true}
    }));
    let candidate = crate::commands::auto_tag::musicbrainz_candidate(
        parse_musicbrainz_release(&release, "fixture").unwrap()
    );
    assert_eq!(candidate.tracks.len(), 1);
    assert_eq!(candidate.tracks[0].musicbrainz_track_id.as_deref(), Some("track"));
    assert!(parse_single_medium_release(&release, "fixture").is_err());

    let mut cd = release["media"][0].clone();
    cd["format"] = "CD".into();
    cd["position"] = 2.into();
    release["media"].as_array_mut().unwrap().push(cd);
    assert_eq!(musicbrainz_media_track_count(release["media"].as_array().unwrap()), Some(4));
    let candidate = crate::commands::auto_tag::musicbrainz_candidate(
        parse_musicbrainz_release(&release, "fixture").unwrap()
    );
    assert_eq!(candidate.tracks.iter().filter(|t| t.musicbrainz_track_id.as_deref() == Some("track"))
        .map(|t| t.disc_number).collect::<Vec<_>>(), [Some(1),Some(2)]);
}

fn parse_musicbrainz_release(
    value: &serde_json::Value,
    fallback_id: &str,
) -> Option<ProviderAlbum> {
    let title = value.get("title")?.as_str()?.to_string();
    let release_credit = value
        .get("artist-credit")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice);
    let artist = release_credit
        .and_then(|credit| credit.first())
        .and_then(|credit| credit.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let artists = release_credit
        .map(billed_credits)
        .and_then(complete_performer_entities)
        .filter(|names| !names.is_empty())
        .unwrap_or_else(|| artist.iter().cloned().collect());
    let artist_id = release_credit
        .and_then(|credit| credit.first())
        .and_then(|credit| credit.get("artist"))
        .and_then(|artist| artist.get("id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let media = value
        .get("media")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut tracks = Vec::new();
    let mut seen_signatures = Vec::new();
    for (index, medium) in media.iter().enumerate() {
        let disc_number = positive_integer(medium.get("position"));
        let media_type = musicbrainz_medium_format(medium);
        let medium_tracks = medium
            .get("tracks")
            .and_then(serde_json::Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        // Each track's total is its medium's track count (per-disc), not the
        // whole release count.
        let track_total = u32::try_from(medium_tracks.len()).ok();

        // Skip empty mediums (no tracks to contribute).
        if medium_tracks.is_empty() {
            continue;
        }

        // Deduplicate: skip this medium if another earlier medium already has
        // the same number of tracks with the same numbers and titles at the
        // same positions (e.g., SACD + CD editions of an otherwise identical
        // release).  Recording IDs are intentionally excluded from the
        // signature because different formats often use different recordings
        // for the same track.
        let signature = (
            is_video_medium(media_type),
            (media_type == Some("Blu-ray Audio")).then_some(index),
            musicbrainz_medium_signature(medium).unwrap_or_default(),
        );
        if seen_signatures.contains(&signature) {
            continue;
        }
        seen_signatures.push(signature);

        for track in medium_tracks {
            let recording = track.get("recording");
            let track_media_type = if media_type == Some("Blu-ray Audio")
                && track["recording"]["video"].as_bool() == Some(true)
            {
                Some("Blu-ray Video")
            } else {
                media_type
            };
            let recording_title = recording
                .and_then(|recording| recording.get("title"))
                .and_then(serde_json::Value::as_str);
            let title = track
                .get("title")
                .and_then(serde_json::Value::as_str)
                .or(recording_title)
                .map(str::to_string);
            let credit = non_empty_credit(track.get("artist-credit")).or_else(|| {
                non_empty_credit(recording.and_then(|value| value.get("artist-credit")))
            });
            let track_artist = credit
                .map(format_artist_credit)
                .filter(|name| !name.is_empty())
                .or_else(|| artist.clone());
            let track_artists = if credit.is_some() {
                artist_names(credit)
            } else {
                artist.iter().cloned().collect()
            };
            tracks.push(ProviderTrack {
                performer_entities: credit.and_then(complete_performer_entities).unwrap_or_default(),
                match_titles: recording_title
                    .filter(|recording_title| Some(*recording_title) != title.as_deref())
                    .map(|title| vec![title.to_string()])
                    .unwrap_or_default(),
                title_alias_evidence: Vec::new(),
                title,
                artist: track_artist,
                artists: track_artists,
                track_number: positive_integer(track.get("number"))
                    .or_else(|| positive_integer(track.get("position"))),
                track_total,
                disc_number,
                media_type: track_media_type.map(str::to_owned),
                recording_id: recording
                    .and_then(|recording| recording.get("id"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                length: recording
                    .and_then(|recording| recording.get("length"))
                    .and_then(serde_json::Value::as_f64),
                release_length: track.get("length").and_then(serde_json::Value::as_f64),
            });
        }
    }

    let mut album = ProviderAlbum {
        id: value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(fallback_id)
            .to_string(),
        title,
        disambiguation: value
            .get("disambiguation")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        artist,
        artists,
        artist_id,
        discogs_artist_name_variants: Vec::new(),
        discogs_release_receipt: None,
        year: value
            .get("date")
            .and_then(serde_json::Value::as_str)
            .filter(|date| date.len() >= 4)
            .map(|date| date[..4].to_string()),
        genre: None,
        country: value
            .get("country")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        formats: media
            .iter()
            .filter_map(musicbrainz_medium_format)
            .map(str::to_string)
            .collect(),
        catalog_number: value
            .get("label-info")
            .and_then(serde_json::Value::as_array)
            .and_then(|labels| labels.first())
            .and_then(|label| label.get("catalog-number"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        barcode: value
            .get("barcode")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        linked_discogs_release_id: value
            .get("relations")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .find_map(|relation| {
                if relation.get("type").and_then(serde_json::Value::as_str) != Some("discogs") {
                    return None;
                }
                relation
                    .get("url")
                    .and_then(|url| url.get("resource"))
                    .and_then(serde_json::Value::as_str)
                    .and_then(|url| url.trim_end_matches('/').rsplit('/').next())
                    .filter(|id| id.chars().all(|character| character.is_ascii_digit()))
                    .map(str::to_string)
            }),
        tracks,
    };
    super::provider_title_aliases::enrich(&mut album);
    Some(album)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecordingLookupFailure {
    pub kind: String,
    pub reason: String,
    pub status: Option<u16>,
    pub retryable: bool,
    pub retry_after_seconds: Option<u64>,
    pub attempts: u32,
    #[serde(default)]
    pub observation: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
pub(crate) struct ProviderRecording {
    pub requested_id: String,
    pub disambiguation: Option<String>,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub duration: f64,
    #[serde(default)]
    pub observation: Option<serde_json::Value>,
}

fn parse_musicbrainz_recording(
    value: &serde_json::Value,
    expected_id: &str,
) -> Result<ProviderRecording, &'static str> {
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("recording_identity_invalid")?;
    if id != expected_id {
        return Err("recording_identity_invalid");
    }
    let title = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or("recording_title_missing")?;
    let credit =
        non_empty_credit(value.get("artist-credit")).ok_or("recording_credit_incomplete")?;
    if !credit.iter().all(|item| {
        item.get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|name| !name.trim().is_empty())
            && item
                .get("joinphrase")
                .is_none_or(serde_json::Value::is_string)
    }) {
        return Err("recording_credit_incomplete");
    }
    let artist = format_artist_credit(credit);
    let artists = artist_names(Some(credit));
    if artist.trim().is_empty() || artists.is_empty() {
        return Err("recording_credit_incomplete");
    }
    let duration = value
        .get("length")
        .and_then(serde_json::Value::as_f64)
        .map(|v| v / 1000.0)
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or("recording_duration_missing")?;
    if value
        .get("disambiguation")
        .is_some_and(|v| !v.is_null() && !v.is_string())
    {
        return Err("recording_annotation_invalid");
    }
    Ok(ProviderRecording {
        requested_id: expected_id.into(),
        observation: None,
        disambiguation: value
            .get("disambiguation")
            .and_then(serde_json::Value::as_str)
            .filter(|v| !v.trim().is_empty())
            .map(str::to_owned),
        id: id.into(),
        title: title.into(),
        artist,
        artists,
        duration,
    })
}

fn non_empty_credit(value: Option<&serde_json::Value>) -> Option<&[serde_json::Value]> {
    value
        .and_then(serde_json::Value::as_array)
        .filter(|credit| !credit.is_empty())
        .map(Vec::as_slice)
}

fn format_artist_credit(credit: &[serde_json::Value]) -> String {
    credit
        .iter()
        .map(|item| {
            format!(
                "{}{}",
                item.get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
                item.get("joinphrase")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
            )
        })
        .collect()
}

fn artist_names(credit: Option<&[serde_json::Value]>) -> Vec<String> {
    credit
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("name").and_then(serde_json::Value::as_str))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

fn positive_integer(value: Option<&serde_json::Value>) -> Option<u32> {
    match value? {
        serde_json::Value::Number(number) => number
            .as_u64()
            .filter(|number| *number > 0)
            .and_then(|number| u32::try_from(number).ok()),
        serde_json::Value::String(number) => number
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|number| *number > 0),
        _ => None,
    }
}

fn discogs_position_bearing(track: &serde_json::Value) -> bool {
    track
        .get("position")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|position| !position.trim().is_empty())
}

/// Preserves names as supplied in separate provider objects. An unnamed
/// object leaves the entire assertion incomplete.
fn complete_performer_entities(credits: &[serde_json::Value]) -> Option<Vec<String>> {
    credits
        .iter()
        .map(|item| {
            item["name"]
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .collect()
}

/// The release credit up to its first featured guest: "Lead feat. Guest" bills
/// only Lead as the album artist. MusicBrainz names the join `joinphrase`,
/// Discogs `join`.
fn billed_credits(credits: &[serde_json::Value]) -> &[serde_json::Value] {
    let features_next = |item: &serde_json::Value| {
        let join = item["joinphrase"].as_str().or(item["join"].as_str()).unwrap_or_default();
        let join = join.trim().trim_start_matches('(').to_ascii_lowercase();
        ["feat", "ft.", "featuring"].iter().any(|word| join.starts_with(word)) || join == "ft"
    };
    match credits.iter().position(features_next) {
        Some(lead) => &credits[..=lead],
        None => credits,
    }
}

fn discogs_featured_credits(track: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    track["extraartists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|credit| {
            credit["role"].as_str().is_some_and(|role| {
                role.split(',')
                    .any(|role| role.trim().eq_ignore_ascii_case("Featuring"))
            })
        })
}

fn discogs_track_performer_entities(
    track: &serde_json::Value,
    release_artists: Option<&[serde_json::Value]>,
    single_track: bool,
) -> Option<Vec<String>> {
    if track.get("type_").is_some_and(|kind| kind.as_str() != Some("track"))
        || track.get("sub_tracks").is_some_and(|children| !children.as_array().is_some_and(Vec::is_empty))
    {
        return None;
    }
    let guests = discogs_featured_credits(track).cloned().collect::<Vec<_>>();
    let primary = non_empty_credit(track.get("artists")).or_else(|| {
        release_artists.filter(|artists| single_track || (artists.len() == 1 && !guests.is_empty()))
    })?;
    let mut performers = complete_performer_entities(primary)?;
    performers.extend(complete_performer_entities(&guests)?);
    Some(performers.iter().map(|name| clean_discogs_artist(name)).collect())
}

/// Count the same position-bearing entries that the release resolver exposes.
fn discogs_track_count(value: &serde_json::Value) -> Option<u32> {
    let tracklist = value.get("tracklist")?.as_array()?;
    let count = u32::try_from(
        tracklist
            .iter()
            .filter(|track| discogs_position_bearing(track))
            .count(),
    )
    .ok()?;
    (count > 0).then_some(count)
}

fn parse_discogs_release(
    value: &serde_json::Value,
    fallback_id: &str,
    resource_kind: Option<&str>,
) -> Option<ProviderAlbum> {
    let title = value.get("title")?.as_str()?.to_string();
    let artist = artist_display_name(&discogs_artists(value.get("artists"), None), None);
    let mut names_seen = HashSet::new();
    let artists = non_empty_credit(value.get("artists"))
        .map(billed_credits)
        .and_then(complete_performer_entities)
        .map(|names| {
            names
                .iter()
                .map(|name| clean_discogs_artist(name))
                .filter(|name| !name.is_empty() && names_seen.insert(name.to_ascii_lowercase()))
                .collect::<Vec<_>>()
        })
        .filter(|names| !names.is_empty())
        .unwrap_or_else(|| artist.iter().cloned().collect());
    let discogs_artist_name_variants = positive_integer(value.get("id"))
        .map(|id| id.to_string())
        .filter(|id| resource_kind == Some("release") && id == fallback_id)
        .into_iter()
        .flat_map(|release_id| {
            value
                .get("artists")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
                .filter_map(move |(artist_index, credit)| {
                    let canonical_name = credit.get("name")?.as_str()?;
                    let credited_name = credit.get("anv")?.as_str()?;
                    if canonical_name.trim().is_empty() || credited_name.trim().is_empty() {
                        return None;
                    }
                    Some(DiscogsArtistNameVariant {
                        release_id: release_id.clone(),
                        artist_index,
                        artist_id: positive_integer(credit.get("id"))?.to_string(),
                        canonical_name: canonical_name.into(),
                        credited_name: credited_name.into(),
                    })
                })
        })
        .collect();
    let raw_tracks = value
        .get("tracklist")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let position_bearing = |track: &&serde_json::Value| {
        track
            .get("position")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|position| !position.trim().is_empty())
    };
    // Track totals are per disc/media: count position-bearing tracks grouped
    // by the parsed disc number and explicit media label. A CD/DVD release
    // therefore retains separate audio and audiovisual groups.
    let mut disc_track_counts: HashMap<(Option<u32>, Option<String>), u32> = HashMap::new();
    for track in raw_tracks.iter().filter(position_bearing) {
        let (disc_number, _, media_type) = parse_discogs_position(
            track
                .get("position")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default(),
        );
        *disc_track_counts
            .entry((disc_number, media_type))
            .or_default() += 1;
    }
    let single_track = raw_tracks.len() == 1;
    let release_artists = non_empty_credit(value.get("artists"));
    let mut tracks = Vec::new();
    for (index, track) in raw_tracks
        .iter()
        .filter(|track| discogs_position_bearing(track))
        .enumerate()
    {
        let position = track
            .get("position")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let (disc_number, parsed_track_number, media_type) = parse_discogs_position(position);
        let track_total = disc_track_counts
            .get(&(disc_number, media_type.clone()))
            .copied();
        let mut track_artists = discogs_artists(track.get("artists"), artist.as_deref());
        for name in discogs_featured_credits(track)
            .filter_map(|credit| credit["name"].as_str().map(clean_discogs_artist))
            .filter(|name| !name.is_empty())
        {
            if !track_artists.contains(&name) {
                track_artists.push(name);
            }
        }
        tracks.push(ProviderTrack {
            performer_entities: discogs_track_performer_entities(track, release_artists, single_track)
                .unwrap_or_default(),
            title: track
                .get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            match_titles: Vec::new(),
            title_alias_evidence: Vec::new(),
            artist: artist_display_name(&track_artists, artist.as_deref()),
            artists: if track_artists.is_empty() {
                artists.clone()
            } else {
                track_artists
            },
            track_number: parsed_track_number.or_else(|| u32::try_from(index + 1).ok()),
            track_total,
            disc_number,
            media_type,
            recording_id: None,
            length: track
                .get("duration")
                .and_then(serde_json::Value::as_str)
                .and_then(parse_discogs_duration),
            release_length: None,
        });
    }

    Some(ProviderAlbum {
        id: value
            .get("id")
            .and_then(|id| {
                id.as_u64()
                    .map(|id| id.to_string())
                    .or_else(|| id.as_str().map(str::to_string))
            })
            .unwrap_or_else(|| fallback_id.to_string()),
        title,
        disambiguation: None,
        artist,
        artists,
        discogs_artist_name_variants,
        discogs_release_receipt: None,
        artist_id: value
            .get("artists")
            .and_then(serde_json::Value::as_array)
            .and_then(|artists| artists.first())
            .and_then(|artist| artist.get("id"))
            .and_then(|id| {
                id.as_u64()
                    .map(|id| id.to_string())
                    .or_else(|| id.as_str().map(str::to_string))
            }),
        year: value.get("year").and_then(|year| {
            year.as_u64()
                .map(|year| year.to_string())
                .or_else(|| year.as_str().map(str::to_string))
        }),
        genre: merge_genre_style(value.get("genres"), value.get("styles")),
        country: value
            .get("country")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        formats: value
            .get("formats")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|format| format.get("name").and_then(serde_json::Value::as_str))
            .map(str::to_string)
            .collect(),
        catalog_number: value
            .get("labels")
            .and_then(serde_json::Value::as_array)
            .and_then(|labels| labels.first())
            .and_then(|label| label.get("catno"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        barcode: value
            .get("identifiers")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .find(|identifier| {
                identifier.get("type").and_then(serde_json::Value::as_str) == Some("Barcode")
            })
            .and_then(|identifier| identifier.get("value"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        linked_discogs_release_id: None,
        tracks,
    })
}

fn discogs_artists(value: Option<&serde_json::Value>, fallback: Option<&str>) -> Vec<String> {
    let raw_names = value
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|artist| artist.get("name").and_then(serde_json::Value::as_str))
        .map(clean_discogs_artist)
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    let names = if raw_names.is_empty() {
        fallback.into_iter().map(str::to_string).collect()
    } else {
        raw_names
    };
    split_artist_names(&names)
}

pub(crate) fn clean_discogs_artist(name: &str) -> String {
    Regex::new(r"\s+\(\d+\)$")
        .expect("valid Discogs artist suffix regex")
        .replace(name, "")
        .trim()
        .to_string()
}

pub(crate) fn split_artist_names(names: &[String]) -> Vec<String> {
    let mut output = Vec::new();
    for part in split_artist_name_occurrences(names) {
        if !output
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(&part))
        {
            output.push(part);
        }
    }
    output
}

pub(crate) fn split_artist_name_occurrences(names: &[String]) -> Vec<String> {
    let separator = Regex::new(r"(?i)\s+(?:feat\.?|ft\.?|featuring)\s+|\s*[&/;,|＋+、，；·‧]\s*")
        .expect("valid multi-artist regex");
    let mut output = Vec::new();
    for name in names {
        let name = replace_cjk_dots(name);
        for part in separator.split(&name) {
            let part = part.trim();
            if !part.is_empty() {
                output.push(part.to_string());
            }
        }
    }
    output
}

fn replace_cjk_dots(value: &str) -> String {
    let characters = value.chars().collect::<Vec<_>>();
    characters
        .iter()
        .enumerate()
        .map(|(index, character)| {
            if *character == '.'
                && index > 0
                && index + 1 < characters.len()
                && is_cjk(characters[index - 1])
                && is_cjk(characters[index + 1])
            {
                ';'
            } else {
                *character
            }
        })
        .collect()
}

fn artist_display_name(artists: &[String], fallback: Option<&str>) -> Option<String> {
    if artists.is_empty() {
        return fallback.map(str::to_string);
    }
    Some(artists.join(" & "))
}

fn parse_discogs_position(position: &str) -> (Option<u32>, Option<u32>, Option<String>) {
    let compact = position.trim();
    let media = Regex::new(r"(?i)^(CD|DVD)\s*[-.]?\s*(\d+)(?:[-. ]+(\d+))?$")
        .expect("valid Discogs media position regex");
    if let Some(captures) = media.captures(compact) {
        let media_type = captures
            .get(1)
            .map(|value| value.as_str().to_ascii_uppercase());
        let first = captures
            .get(2)
            .and_then(|value| value.as_str().parse().ok());
        let second = captures
            .get(3)
            .and_then(|value| value.as_str().parse().ok());
        return (second.and(first), second.or(first), media_type);
    }
    let trailing = Regex::new(r"(\d+)$").expect("valid Discogs position regex");
    (
        None,
        trailing
            .captures(compact)
            .and_then(|captures| captures.get(1))
            .and_then(|value| value.as_str().parse().ok()),
        None,
    )
}

fn parse_discogs_duration(duration: &str) -> Option<f64> {
    let parts = duration
        .split(':')
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    match parts.as_slice() {
        [minutes, seconds] => Some(minutes * 60.0 + seconds),
        [hours, minutes, seconds] => Some(hours * 3600.0 + minutes * 60.0 + seconds),
        _ => None,
    }
}

fn parse_discogs_release_summary(value: &serde_json::Value) -> Option<ReleaseSearchSummary> {
    let id = value
        .get("main_release")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| value.get("id").and_then(serde_json::Value::as_u64))?
        .to_string();
    let raw_title = value.get("title")?.as_str()?;
    let (artist_from_title, album_title) = raw_title
        .split_once(" - ")
        .map(|(artist, album)| (Some(artist.trim().to_string()), album.trim().to_string()))
        .unwrap_or((None, raw_title.to_string()));
    let kind = value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .filter(|kind| matches!(*kind, "master" | "release"))
        .map(str::to_string);
    let year = value
        .get("year")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            value
                .get("year")
                .and_then(serde_json::Value::as_str)
                .and_then(|year| year.parse().ok())
        })
        .map(|year: u64| year.to_string());
    let formats = value
        .get("format")
        .and_then(serde_json::Value::as_array)
        .map(|formats| {
            formats
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let barcode = value
        .get("barcode")
        .and_then(serde_json::Value::as_array)
        .and_then(|barcodes| barcodes.first())
        .and_then(serde_json::Value::as_str)
        .filter(|barcode| !barcode.is_empty())
        .map(str::to_string);
    let catalog_number = value
        .get("catno")
        .and_then(serde_json::Value::as_str)
        .filter(|catalog_number| !catalog_number.is_empty())
        .map(str::to_string);
    Some(ReleaseSearchSummary {
        provider: "discogs".to_string(),
        id,
        kind,
        title: album_title,
        artist: value
            .get("artist")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .or(artist_from_title),
        year,
        track_count: discogs_track_count(value),
        country: value
            .get("country")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        formats,
        catalog_number,
        barcode,
    })
}

fn merge_genre_style(
    genres: Option<&serde_json::Value>,
    styles: Option<&serde_json::Value>,
) -> Option<String> {
    let mut values = Vec::new();
    for value in [genres, styles]
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_array)
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if !values.contains(&value) {
            values.push(value);
        }
    }
    (!values.is_empty()).then(|| values.join(crate::commands::plural_tags::GENRE_SEPARATOR))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteImage {
    pub source: &'static str,
    pub bytes: Vec<u8>,
    pub mime: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiscogsAliasResolution {
    Direct,
    Alias(String),
    Unresolved,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    results: Vec<DiscogsSearchResult>,
}

#[derive(Debug, Deserialize)]
struct ArtistReleasesResponse {
    #[serde(default)]
    releases: Vec<ArtistRelease>,
    pagination: Option<Pagination>,
}

#[derive(Debug, Deserialize)]
struct Pagination {
    pages: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct ArtistRelease {
    id: Option<u64>,
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DiscogsSearchResult {
    id: Option<u64>,
    title: Option<String>,
    cover_image: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ArtistDetail {
    #[serde(default)]
    images: Vec<DiscogsImage>,
}

#[derive(Debug, Deserialize)]
struct ReleaseDetail {
    #[serde(default)]
    images: Vec<DiscogsImage>,
}

#[derive(Debug, Deserialize)]
struct DiscogsImage {
    #[serde(rename = "type")]
    kind: Option<String>,
    uri: Option<String>,
}

pub struct DiscogsClient {
    base_url: String,
    token: Option<String>,
    http: Client,
    limiter: Arc<DiscogsRateLimiter>,
    retry_context: Option<ProviderRetryContext>,
}

impl DiscogsClient {
    pub fn new(http: Client, token: Option<String>) -> Self {
        Self::at(http, token, DISCOGS_BASE)
    }

    pub fn at(http: Client, token: Option<String>, base_url: &str) -> Self {
        #[cfg(test)]
        let limiter = DiscogsRateLimiter::for_test_origin(base_url);
        #[cfg(not(test))]
        let limiter = DiscogsRateLimiter::shared();
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            http,
            limiter,
            retry_context: None,
        }
    }

    pub(crate) fn with_retry_context(mut self, context: ProviderRetryContext) -> Self {
        self.retry_context = Some(context);
        self
    }

    /// Exact Electron order: known release → known artist releases → validated search.
    pub async fn album_cover(
        &self,
        artist: &str,
        album: &str,
        release_id: Option<&str>,
        artist_id: Option<&str>,
    ) -> Option<RemoteImage> {
        if let Some(release_id) = release_id.filter(|id| !id.is_empty()) {
            if let Some(image) = self.release_cover(release_id).await {
                return Some(image);
            }
        }
        if let Some(artist_id) = artist_id.filter(|id| !id.is_empty()) {
            if let Some(image) = self.artist_release_cover(artist_id, album).await {
                return Some(image);
            }
        }
        self.search_cover(artist, album).await
    }

    pub async fn artist_image(&self, artist_id: &str) -> Option<RemoteImage> {
        let artist: ArtistDetail = self.get_json(&format!("artists/{artist_id}")).await?;
        let image_url = preferred_image_url(&artist.images)?;
        self.fetch_image("discogs", &image_url).await
    }

    pub async fn search_track_count(
        &self,
        release_id: &str,
        kind: Option<&str>,
    ) -> Result<Option<u32>, String> {
        let route = match kind {
            None | Some("release") => "releases",
            Some("master") => "masters",
            Some(other) => return Err(format!("Unsupported Discogs result kind: {other}")),
        };
        let value: serde_json::Value = self
            .get_json_result(&format!("{route}/{release_id}"))
            .await?;
        Ok(discogs_track_count(&value))
    }

    pub async fn release_metadata(&self, release_id: &str) -> Option<ProviderAlbum> {
        self.release_metadata_result(release_id).await.ok()
    }

    pub async fn release_metadata_result(&self, release_id: &str) -> Result<ProviderAlbum, String> {
        use crate::infra::hash::Sha256;
        let path = format!("releases/{release_id}");
        let url = format!("{}/{}", self.base_url, path);
        let response = self
            .request_response(|| self.authorized(self.http.get(&url)))
            .await?;
        let status = response.status().as_u16();
        // Never persist credentials, query parameters or authentication headers.
        let endpoint = |mut url: reqwest::Url| {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        };
        let response_url = endpoint(response.url().clone());
        let bytes = response
            .bytes()
            .await
            .map_err(|error| format!("Discogs response could not be parsed: {error}"))?;
        let release: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|error| format!("Discogs response could not be parsed: {error}"))?;
        let mut album = parse_discogs_release(&release, release_id, Some("release"))
            .ok_or_else(|| format!("Discogs release could not be parsed: {release_id}"))?;
        if bytes.len() <= DISCOGS_RECEIPT_MAX_BYTES
            && positive_integer(release.get("id"))
                .map(|id| id.to_string())
                .as_deref()
                == Some(release_id)
        {
            // BEGIN PAIRED_PROVIDER_RECEIPT_CAPTURE
            let request_url =
                endpoint(reqwest::Url::parse(&url).map_err(|_| "Invalid Discogs endpoint")?);
            let retrieval_origin = discogs_receipt_origin(&request_url, &response_url);
            let request_method = "GET".to_string();
            let request_path = format!("/{path}");
            let resource_kind = "release".to_string();
            let resource_id = release_id.to_string();
            let response_sha256 = format!("{:x}", Sha256::digest(&bytes));
            let response_body =
                String::from_utf8(bytes.to_vec()).map_err(|_| "Discogs response is not UTF-8")?;
            let retrieval_origin = retrieval_origin.map(|origin| DiscogsReceiptCapture {
                origin,
                request_method: request_method.clone(),
                request_path: request_path.clone(),
                request_url: request_url.clone(),
                response_url: response_url.clone(),
                resource_kind: resource_kind.clone(),
                resource_id: resource_id.clone(),
                response_status: status,
                response_sha256: response_sha256.clone(),
            });
            album.discogs_release_receipt = Some(DiscogsReleaseReceipt {
                request_method,
                request_path,
                request_url,
                response_url,
                resource_kind,
                resource_id,
                response_status: status,
                response_sha256,
                response_body,
                retrieval_origin,
            });
            // END PAIRED_PROVIDER_RECEIPT_CAPTURE
        }
        Ok(album)
    }

    /// Concrete release IDs under a master; master IDs are never tag candidates.
    pub async fn master_versions_page_result(
        &self,
        master_id: &str,
        page: u32,
    ) -> Result<(Vec<ProviderReleaseSummary>, u32), String> {
        let body: serde_json::Value = self
            .get_json_result(&format!(
                "masters/{master_id}/versions?per_page=100&page={page}"
            ))
            .await?;
        let pages = body["pagination"]["pages"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| "Discogs versions missing page count".to_string())?;
        let versions = body["versions"]
            .as_array()
            .ok_or_else(|| "Discogs versions missing versions array".to_string())?;
        let releases = versions
            .iter()
            .map(|version| {
                Ok(ProviderReleaseSummary {
                    id: version["id"]
                        .as_u64()
                        .filter(|id| *id > 0)
                        .ok_or_else(|| "Discogs version missing release ID".to_string())?
                        .to_string(),
                    title: version["title"]
                        .as_str()
                        .ok_or_else(|| "Discogs version missing title".to_string())?
                        .to_string(),
                    year: version["released"]
                        .as_str()
                        .and_then(|s| s.get(..4))
                        .and_then(|s| s.parse().ok()),
                    kind: Some("release".into()),
                    country: version["country"].as_str().map(str::to_string),
                    formats: version["major_formats"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect(),
                    catalog_number: version["catno"].as_str().map(str::to_string),
                    ..Default::default()
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        if pages < page || (releases.is_empty() && pages > page) {
            return Err("Discogs versions returned incomplete pagination".into());
        }
        Ok((releases, pages))
    }

    /// Resolve a Discogs master release. The master JSON has the same
    /// structure as a release for our purposes (title, artists, tracklist).
    pub async fn master_metadata(&self, master_id: &str) -> Option<ProviderAlbum> {
        let master: serde_json::Value = self.get_json(&format!("masters/{master_id}")).await?;
        parse_discogs_release(&master, master_id, Some("master"))
    }

    pub async fn search_album(
        &self,
        artist: &str,
        album: &str,
        max_candidates: usize,
    ) -> Vec<ProviderAlbum> {
        self.search_album_result(artist, album, max_candidates)
            .await
            .unwrap_or_default()
    }

    pub async fn search_album_result(
        &self,
        artist: &str,
        album: &str,
        max_candidates: usize,
    ) -> Result<Vec<ProviderAlbum>, String> {
        if (artist.is_empty() && album.is_empty()) || max_candidates == 0 {
            return Ok(Vec::new());
        }
        let releases = self
            .search_album_type_result(artist, album, max_candidates, "release")
            .await?;
        if releases.is_empty() {
            self.search_album_type_result(artist, album, max_candidates, "master")
                .await
        } else {
            Ok(releases)
        }
    }

    /// Search Discogs with structured release fields so edition-aware results
    /// are present before the detail-fetch limit is applied. The returned
    /// albums remain ordered by release identity evidence; callers perform
    /// the local-track plausibility gate after details are available.
    pub async fn search_album_result_with_context(
        &self,
        artist: &str,
        album: &str,
        year: Option<&str>,
        country: Option<&str>,
        format: Option<&str>,
        max_candidates: usize,
    ) -> Result<Vec<ProviderAlbum>, String> {
        if (artist.is_empty() && album.is_empty()) || max_candidates == 0 {
            return Ok(Vec::new());
        }
        let mut params = vec![
            ("artist", artist),
            ("release_title", album),
            ("type", "release"),
        ];
        if let Some(year) = year.filter(|value| !value.is_empty()) {
            params.push(("year", year));
        }
        if let Some(country) = country.filter(|value| !value.is_empty()) {
            params.push(("country", country));
        }
        if let Some(format) = format.filter(|value| !value.is_empty()) {
            params.push(("format", format));
        }
        let per_page = u32::try_from(max_candidates.max(10)).unwrap_or(50).min(50);
        let (summaries, _) = self.search_release_summaries(&params, 1, per_page).await?;
        let summaries = rank_discogs_release_summaries(summaries, album, year, country, format);
        let mut albums = Vec::new();
        for summary in summaries.into_iter().take(max_candidates) {
            let path = if summary.kind.as_deref() == Some("master") {
                format!("masters/{}", summary.id)
            } else {
                format!("releases/{}", summary.id)
            };
            let album = if summary.kind.as_deref() == Some("release") {
                self.release_metadata_result(&summary.id).await?
            } else {
                let detail = self.get_json_result::<serde_json::Value>(&path).await?;
                parse_discogs_release(&detail, &summary.id, summary.kind.as_deref()).ok_or_else(
                    || {
                        format!(
                            "Discogs release response could not be parsed: {}",
                            summary.id
                        )
                    },
                )?
            };
            albums.push(album);
        }
        if albums.is_empty() {
            return self
                .search_album_result(artist, album, max_candidates)
                .await;
        }
        Ok(albums)
    }

    async fn search_album_type_result(
        &self,
        artist: &str,
        album: &str,
        max_candidates: usize,
        search_type: &str,
    ) -> Result<Vec<ProviderAlbum>, String> {
        let body = self
            .get_json_with_query_result::<serde_json::Value>(
                "database/search",
                &[
                    ("q", format!("{artist} {album}").trim().to_string()),
                    ("type", search_type.to_string()),
                    ("per_page", max_candidates.saturating_mul(3).to_string()),
                ],
            )
            .await?;
        let results = body
            .get("results")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "Discogs search response missing results array".to_string())?;
        let mut albums = Vec::new();
        for result in results.iter().take(max_candidates) {
            let title = result
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let (result_artist, result_album) = title
                .split_once(" - ")
                .map(|(artist, album)| (artist.trim(), album.trim()))
                .unwrap_or((artist, title));
            if !artist.is_empty() && !artist_search_matches(result_artist, artist) {
                continue;
            }
            let release_id = result.get("id").and_then(serde_json::Value::as_u64);
            if let Some(release_id) = release_id {
                if search_type == "release" {
                    albums.push(
                        self.release_metadata_result(&release_id.to_string())
                            .await?,
                    );
                    continue;
                }
                let path = format!("{search_type}s/{release_id}");
                match self.get_json_result::<serde_json::Value>(&path).await {
                    Ok(detail) => {
                        if search_type == "master" {
                            let main_id = detail["main_release"]
                                .as_u64()
                                .ok_or_else(|| "Discogs master missing main release".to_string())?;
                            albums.push(self.release_metadata_result(&main_id.to_string()).await?);
                            continue;
                        }
                        if let Some(detail) = parse_discogs_release(
                            &detail,
                            &release_id.to_string(),
                            Some(search_type),
                        ) {
                            albums.push(detail);
                            continue;
                        }
                        return Err(format!(
                            "Discogs {search_type} response could not be parsed: {release_id}"
                        ));
                    }
                    Err(error) => return Err(error),
                }
            }
            let artists = split_artist_names(&[result_artist.to_string()]);
            albums.push(ProviderAlbum {
                id: release_id.map(|id| id.to_string()).unwrap_or_default(),
                title: result_album.to_string(),
                disambiguation: None,
                artist: artist_display_name(&artists, Some(result_artist)),
                artists,
                artist_id: None,
                discogs_artist_name_variants: Vec::new(),
                discogs_release_receipt: None,
                year: result.get("year").and_then(|year| {
                    year.as_u64()
                        .map(|year| year.to_string())
                        .or_else(|| year.as_str().map(str::to_string))
                }),
                genre: merge_genre_style(result.get("genre"), result.get("style")),
                country: result
                    .get("country")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                formats: result
                    .get("format")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect(),
                catalog_number: result
                    .get("catno")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                barcode: result
                    .get("barcode")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|barcodes| barcodes.first())
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                linked_discogs_release_id: None,
                tracks: Vec::new(),
            });
        }
        Ok(albums)
    }

    pub async fn artist_release_page(
        &self,
        artist_id: &str,
        page: u32,
        per_page: u32,
    ) -> Vec<ProviderReleaseSummary> {
        self.artist_release_page_result(artist_id, page, per_page)
            .await
            .unwrap_or_default()
    }

    pub async fn artist_release_page_result(
        &self,
        artist_id: &str,
        page: u32,
        per_page: u32,
    ) -> Result<Vec<ProviderReleaseSummary>, String> {
        let body = self
            .get_json_result::<serde_json::Value>(&format!(
                "artists/{artist_id}/releases?per_page={per_page}&page={page}&sort=year&sort_order=desc"
            ))
            .await?;
        let releases = body
            .get("releases")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "Discogs artist releases response missing releases array".to_string())?;
        Ok(releases
            .iter()
            .filter_map(|release| {
                let id = release
                    .get("main_release")
                    .and_then(serde_json::Value::as_u64)
                    .or_else(|| release.get("id").and_then(serde_json::Value::as_u64))?
                    .to_string();
                let title = release.get("title")?.as_str()?.to_string();
                let kind = release
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .filter(|kind| matches!(*kind, "master" | "release"))
                    .map(str::to_string);
                let country = release
                    .get("country")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let formats = release
                    .get("format")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect();
                let catalog_number = release
                    .get("catno")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                let barcode = release
                    .get("barcode")
                    .and_then(serde_json::Value::as_array)
                    .and_then(|barcodes| barcodes.first())
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                Some(ProviderReleaseSummary {
                    id,
                    title,
                    year: release
                        .get("year")
                        .and_then(serde_json::Value::as_u64)
                        .and_then(|year| u32::try_from(year).ok()),
                    kind,
                    artist_name: release
                        .get("artist")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    country,
                    formats,
                    catalog_number,
                    barcode,
                    track_count: discogs_track_count(release),
                })
            })
            .collect())
    }

    /// Fetch one Discogs artist catalog page as normalized lightweight summaries.
    pub async fn artist_release_summary_page_result(
        &self,
        artist_id: &str,
        page: u32,
        per_page: u32,
    ) -> Result<ReleaseSummaryPage, String> {
        let body = self
            .get_json_result::<serde_json::Value>(&format!(
                "artists/{artist_id}/releases?per_page={per_page}&page={page}&sort=year&sort_order=desc"
            ))
            .await?;
        let releases = body
            .get("releases")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| {
                "Discogs artist release summaries response missing releases array".to_string()
            })?;
        let returned = u32::try_from(releases.len()).unwrap_or(u32::MAX);
        let total = body
            .get("pagination")
            .and_then(|pagination| pagination.get("items"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        let pages = body
            .get("pagination")
            .and_then(|pagination| pagination.get("pages"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        let summaries = releases
            .iter()
            .filter_map(parse_discogs_release_summary)
            .collect::<Vec<_>>();
        let next_page = match pages {
            Some(pages) if page < pages => Some(page + 1),
            Some(0) if returned > 0 => Some(page + 1),
            Some(_) => None,
            None if returned > 0 => Some(page + 1),
            None => None,
        };
        Ok(ReleaseSummaryPage {
            summaries,
            total,
            returned,
            next_offset: None,
            next_page,
        })
    }

    pub async fn search_artist_exact(&self, name: &str) -> Option<String> {
        self.search_artist_exact_result(name).await.ok().flatten()
    }

    pub async fn search_artist_exact_result(&self, name: &str) -> Result<Option<String>, String> {
        let mut last_error = None;
        let mut had_success = false;
        for key in ["artist", "q"] {
            let response = match self
                .get_json_with_query_result::<SearchResponse>(
                    "database/search",
                    &[
                        ("type", "artist".to_string()),
                        (key, name.to_string()),
                        ("per_page", "5".to_string()),
                    ],
                )
                .await
            {
                Ok(response) => {
                    had_success = true;
                    response
                }
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
            for result in response.results {
                let (Some(id), Some(title)) = (result.id, result.title.as_deref()) else {
                    continue;
                };
                if artist_exact_match(title, name) {
                    return Ok(Some(id.to_string()));
                }
            }
        }
        if had_success {
            Ok(None)
        } else {
            match last_error {
                Some(error) => Err(error),
                None => Ok(None),
            }
        }
    }

    pub async fn release_cover(&self, release_id: &str) -> Option<RemoteImage> {
        let release: ReleaseDetail = self.get_json(&format!("releases/{release_id}")).await?;
        let image_url = preferred_image_url(&release.images)?;
        self.fetch_image("discogs", &image_url).await
    }

    async fn artist_release_cover(&self, artist_id: &str, album: &str) -> Option<RemoteImage> {
        let mut best = None;
        for page in 1..=3 {
            let response: ArtistReleasesResponse = self
                .get_json(&format!(
                    "artists/{artist_id}/releases?per_page=50&page={page}"
                ))
                .await?;
            for release in &response.releases {
                if release
                    .title
                    .as_deref()
                    .is_some_and(|title| album_title_score(album, title) >= 75)
                {
                    best = release.id;
                    break;
                }
            }
            if best.is_some()
                || response
                    .pagination
                    .and_then(|p| p.pages)
                    .is_some_and(|pages| page >= pages)
            {
                break;
            }
        }
        self.release_cover(&best?.to_string()).await
    }

    async fn search_cover(&self, artist: &str, album: &str) -> Option<RemoteImage> {
        if artist.is_empty() || album.is_empty() {
            return None;
        }
        let response: SearchResponse = self
            .get_json_with_query(
                "database/search",
                &[
                    ("q", format!("{artist} {album}")),
                    ("type", "release".to_string()),
                    ("per_page", "10".to_string()),
                ],
            )
            .await?;
        for candidate in response.results {
            let Some(title) = candidate.title.as_deref() else {
                continue;
            };
            if !discogs_candidate_matches(title, artist, album) {
                continue;
            }
            if let Some(url) = candidate.cover_image.filter(|url| !url.is_empty()) {
                if let Some(image) = self.fetch_image("discogs", &url).await {
                    return Some(image);
                }
            } else if let Some(id) = candidate.id {
                if let Some(image) = self.release_cover(&id.to_string()).await {
                    return Some(image);
                }
            }
        }
        None
    }

    async fn get_json<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Option<T> {
        self.get_json_result(path).await.ok()
    }

    async fn get_json_with_query<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Option<T> {
        self.get_json_with_query_result(path, query).await.ok()
    }

    async fn get_json_result<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, String> {
        let url = format!("{}/{}", self.base_url, path);
        self.request_json(|| self.authorized(self.http.get(&url)))
            .await
    }

    async fn get_json_with_query_result<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, String> {
        let url = format!("{}/{}", self.base_url, path);
        self.request_json(|| self.authorized(self.http.get(&url)).query(query))
            .await
    }

    async fn request_json<T, F>(&self, build_request: F) -> Result<T, String>
    where
        T: for<'de> Deserialize<'de>,
        F: Fn() -> reqwest::RequestBuilder,
    {
        self.request_response(build_request)
            .await?
            .json()
            .await
            .map_err(|error| format!("Discogs response could not be parsed: {error}"))
    }

    async fn request_response<F>(&self, build_request: F) -> Result<reqwest::Response, String>
    where
        F: Fn() -> reqwest::RequestBuilder,
    {
        let attempts = self
            .retry_context
            .as_ref()
            .map(|context| context.max_attempts)
            .unwrap_or(1);
        for attempt in 0..attempts {
            let cancelled = self
                .retry_context
                .as_ref()
                .map(|context| context.cancelled.as_ref());
            if !self.limiter.wait(cancelled).await {
                return Err("Discogs request cancelled".to_string());
            }
            let request = build_request();
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    let retryable =
                        self.retry_context.is_some() && (error.is_timeout() || error.is_connect());
                    if !retryable || attempt + 1 >= attempts {
                        if retryable {
                            self.retry_context
                                .as_ref()
                                .unwrap()
                                .metrics
                                .observe_transient_failure(None);
                        }
                        return Err("Discogs request failed: transport error".to_string());
                    }
                    let context = self.retry_context.as_ref().expect("retry context exists");
                    let delay = context.retry_delay(usize::from(attempt), None);
                    context.metrics.record_retry(None);
                    tracing::warn!(
                        attempt = attempt + 1,
                        delay_ms = delay.as_millis(),
                        "Discogs transient request error; retrying"
                    );
                    if !sleep_with_cancellation(delay, Some(&context.cancelled)).await {
                        return Err("Discogs request cancelled".to_string());
                    }
                    continue;
                }
            };
            self.limiter.observe(&response);
            let status = response.status();
            let retry_after = retry_after_seconds(&response);
            let should_retry =
                self.retry_context.is_some() && retryable_status(status) && attempt + 1 < attempts;
            if should_retry {
                let context = match self.retry_context.as_ref() {
                    Some(context) => context,
                    None => unreachable!("retry context is required for a retry"),
                };
                let delay = context.inline_retry_delay(usize::from(attempt), retry_after)?;
                context.metrics.record_retry(retry_after);
                tracing::warn!(
                    attempt = attempt + 1,
                    status = status.as_u16(),
                    delay_ms = delay.as_millis(),
                    "Discogs transient HTTP response; retrying"
                );
                if !sleep_with_cancellation(delay, Some(&context.cancelled)).await {
                    return Err("Discogs request cancelled".to_string());
                }
                continue;
            }
            if retryable_status(status) {
                if let Some(context) = &self.retry_context {
                    context.metrics.observe_transient_failure(retry_after);
                }
            }
            let response = response
                .error_for_status()
                .map_err(|error| format!("Discogs request failed: {error}"))?;
            return Ok(response);
        }
        unreachable!("Discogs retry loop always returns")
    }

    fn authorized(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match self.token.as_deref().filter(|token| !token.is_empty()) {
            Some(token) => request.header("Authorization", format!("Discogs token={token}")),
            None => request,
        }
    }

    pub async fn fetch_image(&self, source: &'static str, url: &str) -> Option<RemoteImage> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let mime = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("image/jpeg")
            .to_string();
        let bytes = response.bytes().await.ok()?.to_vec();
        (!bytes.is_empty()).then_some(RemoteImage {
            source,
            bytes,
            mime,
            url: url.to_string(),
        })
    }

    /// Paged release search returning lightweight summaries (no track detail).
    /// Accepts Discogs `database/search` params: `q`, `artist`, `release_title`,
    /// `year`, `country`, `format`, `catno`, `barcode`, `type`.
    pub async fn search_release_summaries(
        &self,
        params: &[(&str, &str)],
        page: u32,
        per_page: u32,
    ) -> Result<(Vec<ReleaseSearchSummary>, u32), String> {
        let clean_params: Vec<(&str, String)> = params
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (*k, v.to_string()))
            .collect();
        let mut query_pairs: Vec<(&str, String)> = Vec::new();
        for (k, v) in &clean_params {
            query_pairs.push((k, v.clone()));
        }
        query_pairs.push(("per_page", per_page.to_string()));
        query_pairs.push(("page", page.to_string()));
        // No type filter by default so both releases and masters appear
        // in search results. The renderer distinguishes them via `kind`.
        let body = self
            .get_json_with_query_result::<serde_json::Value>(
                "database/search",
                query_pairs
                    .iter()
                    .map(|(k, v)| (*k, v.clone()))
                    .collect::<Vec<_>>()
                    .as_slice(),
            )
            .await?;
        let total = body
            .get("pagination")
            .and_then(|p| p.get("items"))
            .and_then(|i| i.as_u64())
            .unwrap_or(0) as u32;
        let results = body
            .get("results")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "Discogs search response missing results array".to_string())?;
        let summaries = results
            .iter()
            .filter_map(|r| {
                let id = r.get("id")?.as_u64()?.to_string();
                let title = r.get("title")?.as_str()?;
                let (result_artist, result_album) = title
                    .split_once(" - ")
                    .map(|(a, al)| (Some(a.trim().to_string()), Some(al.trim().to_string())))
                    .unwrap_or((None, Some(title.to_string())));
                let kind = r
                    .get("type")
                    .and_then(|t| t.as_str())
                    .map(|t| t.to_string());
                let year = r
                    .get("year")
                    .and_then(|y| y.as_u64())
                    .or_else(|| {
                        r.get("year")
                            .and_then(|y| y.as_str())
                            .and_then(|s| s.parse().ok())
                    })
                    .map(|y| y.to_string());
                let formats = r
                    .get("format")
                    .and_then(|f| f.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|f| f.as_str().map(|s| s.to_string()))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let barcode = r
                    .get("barcode")
                    .and_then(|b| b.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|b| b.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let catalog_number = r
                    .get("catno")
                    .and_then(|c| c.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let country = r
                    .get("country")
                    .and_then(|c| c.as_str())
                    .map(|s| s.to_string());
                Some(ReleaseSearchSummary {
                    provider: "discogs".to_string(),
                    id,
                    kind,
                    title: result_album.unwrap_or_default(),
                    artist: result_artist.or_else(|| {
                        r.get("title").and_then(|t| {
                            t.as_str()
                                .and_then(|s| s.split(" - ").next())
                                .map(|a| a.to_string())
                        })
                    }),
                    year,
                    track_count: None,
                    country,
                    formats,
                    catalog_number,
                    barcode,
                })
            })
            .collect::<Vec<_>>();
        Ok((summaries, total))
    }
}

fn rank_discogs_release_summaries(
    summaries: Vec<ReleaseSearchSummary>,
    album: &str,
    year: Option<&str>,
    country: Option<&str>,
    format: Option<&str>,
) -> Vec<ReleaseSearchSummary> {
    let country = country.map(normalize_discogs_country);
    let format = format.map(normalize);
    let mut ranked = summaries
        .into_iter()
        .enumerate()
        .map(|(order, summary)| {
            let title_exact = u8::from(normalize(&summary.title) == normalize(album));
            let country_score = match (country.as_deref(), summary.country.as_deref()) {
                (Some(expected), Some(actual)) if normalize_discogs_country(actual) == expected => {
                    2
                }
                (Some(_), None) => 1,
                _ => 0,
            };
            let format_score = match (format.as_deref(), summary.formats.as_slice()) {
                (Some(expected), formats)
                    if formats.iter().any(|actual| normalize(actual) == expected) =>
                {
                    1
                }
                _ => 0,
            };
            let year_score = match (year, summary.year.as_deref()) {
                (Some(expected), Some(actual)) if expected == actual => 1,
                _ => 0,
            };
            (
                title_exact,
                country_score,
                format_score,
                year_score,
                order,
                summary,
            )
        })
        .collect::<Vec<_>>();
    ranked.sort_by(
        |(left_title, left_country, left_format, left_year, left_order, _),
         (right_title, right_country, right_format, right_year, right_order, _)| {
            right_title
                .cmp(left_title)
                .then_with(|| right_country.cmp(left_country))
                .then_with(|| right_format.cmp(left_format))
                .then_with(|| right_year.cmp(left_year))
                .then_with(|| left_order.cmp(right_order))
        },
    );
    ranked
        .into_iter()
        .map(|(_, _, _, _, _, summary)| summary)
        .collect()
}

fn normalize_discogs_country(value: &str) -> String {
    match normalize(value).as_str() {
        "jp" | "japan" | "japanese" => "japan".to_string(),
        "us" | "usa" | "united states" => "united states".to_string(),
        "xe" | "europe" | "european" => "europe".to_string(),
        other => other.to_string(),
    }
}

fn artist_search_matches(candidate: &str, hint: &str) -> bool {
    let candidate = candidate.to_lowercase();
    let hint = hint.to_lowercase();
    candidate.contains(hint.trim()) || hint.contains(candidate.trim())
}

fn preferred_image_url(images: &[DiscogsImage]) -> Option<String> {
    images
        .iter()
        .find(|image| image.kind.as_deref() == Some("primary"))
        .or_else(|| images.first())?
        .uri
        .clone()
        .filter(|url| !url.is_empty())
}

pub fn discogs_candidate_matches(title: &str, artist: &str, album: &str) -> bool {
    let Some((candidate_artist, candidate_album)) = title.split_once(" - ") else {
        return false;
    };
    artist_matches(candidate_artist, artist) && album_matches(candidate_album, album, Some(artist))
}

fn artist_exact_match(candidate: &str, query: &str) -> bool {
    let candidate_variants = normalized_variants(candidate);
    let query_variants = normalized_variants(query);
    candidate_variants
        .iter()
        .any(|value| query_variants.contains(value))
        || normalize(candidate).replace(' ', "") == normalize(query).replace(' ', "")
}

fn artist_matches(candidate: &str, query: &str) -> bool {
    if candidate
        .split_whitespace()
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("various"))
    {
        return false;
    }
    let candidate = candidate.trim_end_matches('*').trim();
    candidate.split(" = ").any(|part| {
        let candidate_variants = normalized_variants(part);
        let query_variants = normalized_variants(query);
        candidate_variants.iter().any(|candidate| {
            query_variants.iter().any(|query| {
                candidate == query
                    || (candidate.len() >= 3
                        && query.len() >= 3
                        && (candidate.contains(query) || query.contains(candidate)))
            })
        })
    })
}

fn album_matches(candidate: &str, query: &str, query_artist: Option<&str>) -> bool {
    let candidate_variants = normalized_variants(candidate);
    if candidate_variants.contains(&normalize(query)) {
        return true;
    }
    let candidate_normalized = normalize(candidate);
    matches!(candidate_normalized.as_str(), "同名专辑" | "同名")
        && query_artist.is_some_and(|artist| normalize(query) == normalize(artist))
}

pub fn album_names_match(hint: &str, candidate: &str) -> bool {
    let hint_forms = lookup_variants(hint);
    let candidate_forms = lookup_variants(candidate);
    hint_forms.iter().any(|hint| {
        candidate_forms.iter().any(|candidate| {
            hint == candidate
                || hint.contains(candidate)
                || candidate.contains(hint)
                || ((contains_cjk(hint) || contains_cjk(candidate))
                    && fuzzy_similarity(hint, candidate) >= 80)
        })
    })
}

fn album_title_score(local: &str, remote: &str) -> u32 {
    let local_forms = lookup_variants(local);
    let remote_forms = lookup_variants(remote);
    let mut score = 0;
    for local in &local_forms {
        for remote in &remote_forms {
            if local == remote {
                score = score.max(100);
            } else if remote.contains(local) && containment_is_specific(local) {
                score = score.max(85);
            } else if local.contains(remote) && containment_is_specific(remote) {
                score = score.max(70);
            } else if contains_cjk(local) || contains_cjk(remote) {
                let similarity = fuzzy_similarity(local, remote);
                if similarity >= 80 {
                    score = score.max((similarity * 85 + 50) / 100);
                }
            }
        }
    }
    score
}

fn containment_is_specific(value: &str) -> bool {
    if contains_cjk(value) {
        value
            .chars()
            .filter(|character| !character.is_whitespace())
            .count()
            >= 4
    } else {
        value
            .split_whitespace()
            .any(|token| token.chars().count() >= 3)
    }
}

fn contains_cjk(value: &str) -> bool {
    value
        .chars()
        .any(|character| matches!(character, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'))
}

pub(crate) fn fuzzy_similarity(left: &str, right: &str) -> u32 {
    let left = left.chars().collect::<Vec<_>>();
    let right = right.chars().collect::<Vec<_>>();
    if left.is_empty() && right.is_empty() {
        return 100;
    }
    let mut previous = vec![0_u32; right.len() + 1];
    let mut current = vec![0_u32; right.len() + 1];
    for left_character in left.iter().copied() {
        for (index, right_character) in right.iter().copied().enumerate() {
            current[index + 1] = if left_character == right_character {
                previous[index] + 1
            } else {
                previous[index + 1].max(current[index])
            };
        }
        std::mem::swap(&mut previous, &mut current);
        current.fill(0);
    }
    (200 * previous[right.len()] + (left.len() + right.len()) as u32 / 2)
        / (left.len() + right.len()) as u32
}

fn lookup_variants(input: &str) -> BTreeSet<String> {
    let converter = OPENCC.get_or_init(OpenCC::new);
    [
        input.to_string(),
        converter.convert(input, "s2t", false),
        converter.convert(input, "t2s", false),
    ]
    .into_iter()
    .map(|value| normalize_lookup(&value))
    .collect()
}

fn normalize_lookup(input: &str) -> String {
    let prepared = crate::infra::text::comparison_text(input);
    let input = prepared.as_str();
    let decomposed = input
        .replace('斉', "齊")
        .replace('妳', "你")
        .nfkd()
        .filter(|character| !is_combining_mark(*character))
        .flat_map(char::to_lowercase)
        .map(|character| {
            if character.is_alphanumeric() || character.is_whitespace() {
                character
            } else {
                ' '
            }
        })
        .collect::<String>();
    let tokens = decomposed
        .split_whitespace()
        .map(|token| match token {
            "viii" => "8",
            "vii" => "7",
            "vi" => "6",
            "iv" => "4",
            "iii" => "3",
            "ii" => "2",
            "ix" => "9",
            "v" => "5",
            "x" => "10",
            "i" => "1",
            other => other,
        })
        .collect::<Vec<_>>();
    let joined = tokens.join(" ");
    let mut output = String::with_capacity(joined.len());
    let mut characters = joined.chars().peekable();
    while let Some(character) = characters.next() {
        if character == ' '
            && output.chars().last().is_some_and(is_cjk)
            && characters.peek().copied().is_some_and(is_cjk)
        {
            continue;
        }
        output.push(character);
    }
    output
}

fn is_cjk(character: char) -> bool {
    matches!(character, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}')
}

fn normalized_variants(input: &str) -> BTreeSet<String> {
    let converter = OPENCC.get_or_init(OpenCC::new);
    [
        input.to_string(),
        converter.convert(input, "s2t", false),
        converter.convert(input, "t2s", false),
    ]
    .into_iter()
    .map(|value| normalize(&value))
    .collect()
}

fn normalize(input: &str) -> String {
    crate::infra::text::comparison_text(input)
        .nfkc()
        .flat_map(char::to_lowercase)
        .map(|character| {
            if character.is_alphanumeric() || character.is_whitespace() {
                character
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone)]
pub struct ArtworkEndpoints {
    pub cover_art_archive: String,
    pub the_audio_db: String,
    pub wikidata_api: String,
    pub wikidata_entity: String,
    pub commons_file: String,
    pub musicbrainz: String,
}

impl Default for ArtworkEndpoints {
    fn default() -> Self {
        Self {
            cover_art_archive: "https://coverartarchive.org".to_string(),
            the_audio_db: "https://theaudiodb.com/api/v1/json".to_string(),
            wikidata_api: "https://www.wikidata.org/w/api.php".to_string(),
            wikidata_entity: "https://www.wikidata.org/wiki/Special:EntityData".to_string(),
            commons_file: "https://commons.wikimedia.org/wiki/Special:FilePath".to_string(),
            musicbrainz: "https://musicbrainz.org/ws/2".to_string(),
        }
    }
}

pub struct RemoteArtworkClient {
    http: Client,
    discogs: DiscogsClient,
    endpoints: ArtworkEndpoints,
    the_audio_db_key: Option<String>,
    /// Unit tests never reach production artwork providers, as
    /// `ProviderState::new` leaves the Apple catalog unset there. A leaked
    /// request queues on the process-wide Discogs and MusicBrainz budgets that
    /// every test shares. Remote-artwork tests name loopback fixtures via `at`.
    #[cfg(test)]
    offline: bool,
}

impl RemoteArtworkClient {
    pub fn new(
        http: Client,
        discogs_token: Option<String>,
        the_audio_db_key: Option<String>,
    ) -> Self {
        Self {
            #[cfg(test)]
            offline: true,
            ..Self::at(
                http,
                discogs_token,
                the_audio_db_key,
                DISCOGS_BASE,
                ArtworkEndpoints::default(),
            )
        }
    }

    pub fn at(
        http: Client,
        discogs_token: Option<String>,
        the_audio_db_key: Option<String>,
        discogs_base: &str,
        endpoints: ArtworkEndpoints,
    ) -> Self {
        Self {
            discogs: DiscogsClient::at(http.clone(), discogs_token, discogs_base),
            http,
            endpoints,
            the_audio_db_key,
            #[cfg(test)]
            offline: false,
        }
    }

    /// Remote album order after the local provider: CAA → Discogs → TheAudioDB.
    pub async fn album_cover(
        &self,
        artist: Option<&str>,
        album: Option<&str>,
        musicbrainz_album_id: Option<&str>,
        discogs_artist_id: Option<&str>,
        discogs_release_id: Option<&str>,
    ) -> Option<RemoteImage> {
        #[cfg(test)]
        if self.offline {
            return None;
        }
        if let Some(mbid) = musicbrainz_album_id.filter(|value| !value.is_empty()) {
            if let Some(image) = self.cover_art_archive(mbid).await.filter(valid_image) {
                return Some(image);
            }
        }
        if let Some(image) = self
            .discogs
            .album_cover(
                artist.unwrap_or_default(),
                album.unwrap_or_default(),
                discogs_release_id,
                discogs_artist_id,
            )
            .await
            .filter(valid_image)
        {
            return Some(image);
        }
        if let (Some(artist), Some(album)) = (artist, album) {
            if let Some(image) = self.the_audio_db(artist, album).await.filter(valid_image) {
                return Some(image);
            }
        }
        None
    }

    /// Remote artist order after local: Discogs direct/identity → Wikimedia.
    pub async fn artist_image(
        &self,
        artist: &str,
        discogs_artist_id: Option<&str>,
    ) -> Option<RemoteImage> {
        #[cfg(test)]
        if self.offline {
            return None;
        }
        if let Some(id) = discogs_artist_id.filter(|value| !value.is_empty()) {
            if let Some(image) = self.discogs.artist_image(id).await.filter(valid_image) {
                return Some(image);
            }
        }
        let mut resolved_id = self.discogs.search_artist_exact(artist).await;
        if resolved_id.is_none() {
            for alias in self.musicbrainz_aliases(artist).await {
                if let Some(id) = self.discogs.search_artist_exact(&alias).await {
                    resolved_id = Some(id);
                    break;
                }
            }
        }
        if let Some(id) = resolved_id.filter(|id| Some(id.as_str()) != discogs_artist_id) {
            if let Some(image) = self.discogs.artist_image(&id).await.filter(valid_image) {
                return Some(image);
            }
        }
        self.wikimedia(artist).await.filter(valid_image)
    }

    /// Resolve a Latin lookup alias only when the original name does not
    /// already resolve and Discogs independently validates the alias.
    pub async fn validated_discogs_alias(&self, artist: &str) -> DiscogsAliasResolution {
        #[cfg(test)]
        if self.offline {
            return DiscogsAliasResolution::Unresolved;
        }
        if self.discogs.search_artist_exact(artist).await.is_some() {
            return DiscogsAliasResolution::Direct;
        }
        for alias in self.musicbrainz_aliases(artist).await {
            if self.discogs.search_artist_exact(&alias).await.is_some() {
                return DiscogsAliasResolution::Alias(alias);
            }
        }
        DiscogsAliasResolution::Unresolved
    }

    pub async fn validate_discogs_artist_name(&self, name: &str) -> bool {
        #[cfg(test)]
        if self.offline {
            return false;
        }
        self.discogs.search_artist_exact(name).await.is_some()
    }

    async fn cover_art_archive(&self, mbid: &str) -> Option<RemoteImage> {
        #[derive(Deserialize)]
        struct ArchiveResponse {
            #[serde(default)]
            images: Vec<ArchiveImage>,
        }
        #[derive(Deserialize)]
        struct ArchiveImage {
            image: Option<String>,
            #[serde(default)]
            types: Vec<String>,
        }
        let url = format!(
            "{}/release/{mbid}",
            self.endpoints.cover_art_archive.trim_end_matches('/')
        );
        let response = self.send_with_one_transport_retry(&url).await?;
        let archive: ArchiveResponse = response.json().await.ok()?;
        let image_url = archive
            .images
            .iter()
            .find(|image| image.types.iter().any(|kind| kind == "Front"))
            .or_else(|| archive.images.first())?
            .image
            .as_deref()?;
        self.fetch_image_with_retry("cover-art-archive", &archive_image_url(image_url))
            .await
    }

    async fn the_audio_db(&self, artist: &str, album: &str) -> Option<RemoteImage> {
        #[derive(Deserialize)]
        struct AudioDbResponse {
            album: Option<Vec<AudioDbAlbum>>,
        }
        #[derive(Deserialize)]
        struct AudioDbAlbum {
            #[serde(rename = "strAlbumThumb")]
            thumbnail: Option<String>,
        }
        let key = self
            .the_audio_db_key
            .as_deref()
            .filter(|value| !value.is_empty())?;
        let url = format!(
            "{}/{key}/searchalbum.php",
            self.endpoints.the_audio_db.trim_end_matches('/')
        );
        let response = self
            .http
            .get(url)
            .query(&[("s", artist), ("a", album)])
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let body: AudioDbResponse = response.json().await.ok()?;
        let albums = body.album?;
        let image_url = albums.first()?.thumbnail.as_deref()?;
        self.fetch_image("theaudiodb", image_url).await
    }

    async fn musicbrainz_aliases(&self, artist: &str) -> Vec<String> {
        wait_for_musicbrainz(&self.endpoints.musicbrainz).await;
        let query = format!("artist:\"{}\"", artist.replace('"', "\\\""));
        let response = self
            .http
            .get(format!(
                "{}/artist/",
                self.endpoints.musicbrainz.trim_end_matches('/')
            ))
            .query(&[
                ("query", query),
                ("fmt", "json".to_string()),
                ("limit", "5".to_string()),
            ])
            .send()
            .await;
        let Ok(response) = response.and_then(reqwest::Response::error_for_status) else {
            return Vec::new();
        };
        let Ok(body) = response.json::<serde_json::Value>().await else {
            return Vec::new();
        };
        body.get("artists")
            .and_then(serde_json::Value::as_array)
            .and_then(|artists| {
                artists
                    .iter()
                    .find(|candidate| {
                        candidate.get("name").and_then(serde_json::Value::as_str) == Some(artist)
                            || candidate
                                .get("sort-name")
                                .and_then(serde_json::Value::as_str)
                                == Some(artist)
                    })
                    .or_else(|| artists.first())
            })
            .and_then(|candidate| candidate.get("aliases"))
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|alias| alias.get("name").and_then(serde_json::Value::as_str))
            .filter(|alias| alias.is_ascii())
            .map(str::to_string)
            .collect()
    }

    async fn wikimedia(&self, artist: &str) -> Option<RemoteImage> {
        let mut search_url = reqwest::Url::parse(&self.endpoints.wikidata_api).ok()?;
        search_url
            .query_pairs_mut()
            .append_pair("action", "wbsearchentities")
            .append_pair("search", artist)
            .append_pair("language", "en")
            .append_pair("limit", "5")
            .append_pair("format", "json");
        let search = self
            .send_with_one_transport_retry(search_url.as_str())
            .await?
            .json::<serde_json::Value>()
            .await
            .ok()?;
        let entity_id = search
            .get("search")?
            .as_array()?
            .first()?
            .get("id")?
            .as_str()?;
        let entity_url = format!(
            "{}/{entity_id}.json",
            self.endpoints.wikidata_entity.trim_end_matches('/')
        );
        let entity = self
            .send_with_one_transport_retry(&entity_url)
            .await?
            .json::<serde_json::Value>()
            .await
            .ok()?;
        let filename = entity
            .get("entities")?
            .get(entity_id)?
            .get("claims")?
            .get("P18")?
            .as_array()?
            .first()?
            .get("mainsnak")?
            .get("datavalue")?
            .get("value")?
            .as_str()?;
        let image_url = format!(
            "{}/{}",
            self.endpoints.commons_file.trim_end_matches('/'),
            filename.replace(' ', "_")
        );
        self.fetch_image_with_retry("wikimedia", &image_url).await
    }

    async fn send_with_one_transport_retry(&self, url: &str) -> Option<reqwest::Response> {
        match self.http.get(url).send().await {
            Ok(response) => response.error_for_status().ok(),
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(250)).await;
                self.http
                    .get(url)
                    .send()
                    .await
                    .ok()?
                    .error_for_status()
                    .ok()
            }
        }
    }

    async fn fetch_image(&self, source: &'static str, url: &str) -> Option<RemoteImage> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let mime = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("image/jpeg")
            .to_string();
        let bytes = response.bytes().await.ok()?.to_vec();
        (!bytes.is_empty()).then_some(RemoteImage {
            source,
            bytes,
            mime,
            url: url.to_string(),
        })
    }

    async fn fetch_image_with_retry(&self, source: &'static str, url: &str) -> Option<RemoteImage> {
        let response = self.send_with_one_transport_retry(url).await?;
        let mime = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("image/jpeg")
            .to_string();
        let bytes = response.bytes().await.ok()?.to_vec();
        (!bytes.is_empty()).then_some(RemoteImage {
            source,
            bytes,
            mime,
            url: url.to_string(),
        })
    }
}

pub(crate) async fn wait_for_musicbrainz(url: &str) {
    let _ = wait_for_musicbrainz_with_cancellation(url, None).await;
}

async fn wait_for_musicbrainz_with_cancellation(_url: &str, cancelled: Option<&AtomicBool>) -> bool {
    let limiter = MUSICBRAINZ_LAST_REQUEST.get_or_init(|| tokio::sync::Mutex::new(None));
    #[cfg(test)]
    let mock_limiter = mock_provider_origin(_url).map(|origin| {
        // Loopback fixture servers are independent providers; real providers
        // and all production builds retain the process-wide one-second queue.
        #[allow(clippy::type_complexity)]
        static ORIGINS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<Instant>>>>>> = OnceLock::new();
        Arc::clone(ORIGINS.get_or_init(|| Mutex::new(HashMap::new()))
            .lock().unwrap().entry(origin)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(None))))
    });
    #[cfg(test)]
    let limiter = mock_limiter.as_deref().unwrap_or(limiter);
    let delay = {
        let mut last_request = limiter.lock().await;
        let now = Instant::now();
        let scheduled = last_request
            .map(|last| last + Duration::from_secs(1))
            .filter(|next| *next > now)
            .unwrap_or(now);
        *last_request = Some(scheduled);
        scheduled.saturating_duration_since(now)
    };
    delay.is_zero() || sleep_with_cancellation(delay, cancelled).await
}

fn valid_image(image: &RemoteImage) -> bool {
    image::load_from_memory(&image.bytes).is_ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn musicbrainz_release_keeps_ordered_album_performers_and_primary_identity() {
        let body = serde_json::json!({
            "id": "release", "title": "Single",
            "artist-credit": [
                {"name": "Billie Eilish", "joinphrase": " | ", "artist": {"id": "lead"}},
                {"name": "ROSALÍA", "artist": {"id": "guest"}}
            ],
            "media": [{"position": 1, "tracks": [{"position": 1, "title": "Song"}]}]
        });
        let album = super::parse_musicbrainz_release(&body, "release").unwrap();
        assert_eq!(album.artist.as_deref(), Some("Billie Eilish"));
        assert_eq!(album.artist_id.as_deref(), Some("lead"));
        assert_eq!(album.artists, ["Billie Eilish", "ROSALÍA"]);
        assert_eq!(album.tracks[0].artists, ["Billie Eilish"]);
        assert!(album.tracks[0].performer_entities.is_empty());
    }

    #[test]
    fn featured_guest_on_a_release_credit_is_not_an_album_artist() {
        // The album artist is the billed act; a featured guest belongs only on
        // the track credit, or "Lead feat. Guest" gets written as "Lead & Guest".
        let mut body = serde_json::json!({
            "id": "release", "title": "A Great Big Sled",
            "artist-credit": [
                {"name": "The Killers", "joinphrase": " feat. ", "artist": {"id": "lead"}},
                {"name": "Toni Halliday", "artist": {"id": "guest"}}
            ],
            "media": [{"position": 1, "tracks": [{"position": 1, "title": "A Great Big Sled"}]}]
        });
        let album = super::parse_musicbrainz_release(&body, "release").unwrap();
        assert_eq!(album.artists, ["The Killers"]);
        body["artist-credit"][0]["joinphrase"] = " & ".into();
        let album = super::parse_musicbrainz_release(&body, "release").unwrap();
        assert_eq!(album.artists, ["The Killers", "Toni Halliday"]);

        let mut discogs = serde_json::json!({
            "id": 1, "title": "A Great Big Sled",
            "artists": [
                {"name": "The Killers", "join": "Featuring", "id": 1},
                {"name": "Toni Halliday", "join": "", "id": 2}
            ],
            "tracklist": [{"position": "1", "title": "A Great Big Sled", "duration": "4:58"}]
        });
        let album = super::parse_discogs_release(&discogs, "1", Some("release")).unwrap();
        assert_eq!(album.artists, ["The Killers"]);
        discogs["artists"][0]["join"] = "&".into();
        let album = super::parse_discogs_release(&discogs, "1", Some("release")).unwrap();
        assert_eq!(album.artists, ["The Killers", "Toni Halliday"]);
    }

    #[tokio::test]
    async fn musicbrainz_mock_origins_do_not_queue_behind_another_fixtures_requests() {
        let busy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let busy_base = format!("http://{}", busy_listener.local_addr().unwrap());
        fn route(_: &str, _: &str) -> (&'static str, String, &'static str) {
            ("200 OK", r#"{"media":[{"track-count":1}]}"#.into(), "application/json")
        }
        let (other_base, requests) = server(1, route);
        let busy = MusicBrainzClient::at(Client::new(), &busy_base);
        // Each timed-out native request reserves the next shared slot before
        // cancellation, reproducing a parallel fixture queue without HTTP.
        for _ in 0..3 {
            assert!(tokio::time::timeout(Duration::from_millis(20), busy.search_track_count("busy"))
                .await.is_err());
        }
        let same = MusicBrainzClient::at(Client::new(), &busy_base);
        assert!(tokio::time::timeout(Duration::from_millis(100), same.search_track_count("same"))
            .await.is_err(), "same-origin clients must still share pacing");
        let other = MusicBrainzClient::at(Client::new(), &other_base);
        let result = tokio::time::timeout(Duration::from_millis(500), other.search_track_count("42")).await;
        assert!(result.is_ok(), "unrelated MusicBrainz fixture queued behind another origin");
        assert_eq!(result.unwrap().unwrap(), Some(1));
        assert!(requests.recv_timeout(Duration::from_millis(100)).unwrap().contains("/release/42"));
    }

    #[tokio::test]
    async fn discogs_mock_origins_do_not_consume_each_others_request_budget() {
        let busy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let busy_base = format!("http://{}", busy_listener.local_addr().unwrap());
        fn route(_: &str, _: &str) -> (&'static str, String, &'static str) {
            ("200 OK", r#"{"tracklist":[{"type_":"track","position":"1"}]}"#.into(), "application/json")
        }
        let (other_base, requests) = server(1, route);
        let http = Client::new();
        let busy = DiscogsClient::at(http.clone(), None, &busy_base);
        let same = DiscogsClient::at(http.clone(), Some("fixture-token".into()), &busy_base);
        let other = DiscogsClient::at(http.clone(), None, &other_base);
        assert!(Arc::ptr_eq(&busy.limiter, &same.limiter),
            "same-origin fixtures still exercise the shared authenticated/anonymous ceiling");
        for _ in 0..25 {
            assert!(busy.limiter.wait(None).await);
        }
        let blocked = tokio::time::timeout(Duration::from_millis(100), same.limiter.wait(None)).await;
        assert!(blocked.is_err(), "exhaustion must still block the same origin");
        let result = tokio::time::timeout(Duration::from_millis(500), other.search_track_count("42", None)).await;
        assert!(result.is_ok(), "an unrelated fixture origin waited on another test's exhausted budget");
        assert_eq!(result.unwrap().unwrap(), Some(1));
        assert!(requests.recv_timeout(Duration::from_millis(100)).unwrap().contains("/releases/42"),
            "the native request must actually reach the unrelated origin");
        let anonymous = DiscogsClient::new(http.clone(), None);
        let authenticated = DiscogsClient::new(http.clone(), Some("fixture-token".into()));
        let remote = DiscogsClient::at(http, None, "https://example.invalid/discogs");
        assert!(Arc::ptr_eq(&anonymous.limiter, &authenticated.limiter));
        assert!(Arc::ptr_eq(&anonymous.limiter, &remote.limiter),
            "test isolation must never create a separate budget for non-loopback providers");
    }

    #[tokio::test]
    async fn production_artwork_client_sends_nothing_from_unit_tests() {
        // A leaked request queues on the process-wide Discogs and MusicBrainz
        // budgets every other test shares; this proxy records any that escape.
        let (proxy, requests) = server(1, |_, _| ("502 Bad Gateway", String::new(), "text/plain"));
        let http = Client::builder().proxy(reqwest::Proxy::all(&proxy).unwrap()).build().unwrap();
        let remote = RemoteArtworkClient::new(http, Some("fixture-token".into()), Some("fixture-key".into()));
        let cover = remote.album_cover(Some("Lead"), Some("Album"), Some("mbid"), Some("42"), Some("37"));
        assert!(cover.await.is_none());
        assert!(remote.artist_image("Lead", Some("42")).await.is_none());
        assert_eq!(remote.validated_discogs_alias("Lead").await, DiscogsAliasResolution::Unresolved);
        assert!(!remote.validate_discogs_artist_name("Lead").await);
        assert!(requests.recv_timeout(Duration::from_millis(100)).is_err(),
            "a unit test reached a production artwork provider");
    }

    #[test]
    fn discogs_album_credit_preserves_named_entities() {
        let body = serde_json::json!({
            "id": 42, "title": "Single",
            "artists": [{"name": "Earth, Wind & Fire", "id": 1},
                        {"name": "Guest (2)", "id": 2}, {"name": "Guest (2)", "id": 2}],
            "tracklist": [{"position": "1", "title": "Song"}]
        });
        let album = super::parse_discogs_release(&body, "42", Some("release")).unwrap();
        assert_eq!(album.artists, ["Earth, Wind & Fire", "Guest"]);
    }

    #[test]
    fn discogs_performer_evidence_keeps_band_entities_and_featured_roles() {
        let body = serde_json::json!({
            "id": 42, "title": "Album",
            "artists": [{"name": "Simon & Garfunkel"}],
            "tracklist": [
                {"position": "1", "extraartists": [
                    {"name": "Guest (2)", "role": "Featuring, Vocals"},
                    {"name": "Engineer", "role": "Engineer"}
                ]},
                {"position": "2"},
                {"position": "3", "artists": [{"name": "Lead"}, {"id": 99}]}
            ]
        });
        let album = super::parse_discogs_release(&body, "42", Some("release")).unwrap();
        assert_eq!(album.tracks[0].performer_entities, ["Simon & Garfunkel", "Guest"]);
        assert!(album.tracks[1].performer_entities.is_empty());
        assert!(album.tracks[2].performer_entities.is_empty());
        let single = serde_json::json!({
            "id": 43, "title": "Single", "artists": [{"name": "Lead"}, {"name": "Guest"}],
            "tracklist": [{"position": "1"}]
        });
        let single = super::parse_discogs_release(&single, "43", Some("release")).unwrap();
        assert_eq!(single.tracks[0].performer_entities, ["Lead", "Guest"]);
        let nested = serde_json::json!({
            "id": 44, "title": "Indexed tracks", "artists": [{"name": "Lead"}, {"name": "Guest"}],
            "tracklist": [
                {"position": "", "sub_tracks": [{"position": "1", "title": "Child"}]},
                {"position": "2", "title": "Other"}
            ]
        });
        let nested = super::parse_discogs_release(&nested, "44", Some("release")).unwrap();
        assert!(nested.tracks[0].performer_entities.is_empty());
        let index = serde_json::json!({
            "id": 45, "title": "Medley", "artists": [{"name": "Lead"}, {"name": "Guest"}],
            "tracklist": [{"position": "1", "title": "Medley", "type_": "index"}]
        });
        let index = super::parse_discogs_release(&index, "45", Some("release")).unwrap();
        assert!(index.tracks[0].performer_entities.is_empty());
    }

    #[test]
    fn musicbrainz_performer_evidence_requires_complete_track_or_recording_credit() {
        let body = serde_json::json!({
            "id": "release", "title": "Album", "artist-credit": [{"name": "Lead"}, {"name": "Guest"}],
            "media": [{"position": 1, "tracks": [
                {"position": 1, "title": "Complete", "artist-credit": [{"name": "Lead"}, {"name": "Guest"}]},
                {"position": 2, "title": "Missing"},
                {"position": 3, "title": "Incomplete", "artist-credit": [{"name": "Lead"}, {"id": 99}]}
            ]}]
        });
        let album = super::parse_musicbrainz_release(&body, "release").unwrap();
        assert_eq!(album.tracks[0].performer_entities, ["Lead", "Guest"]);
        assert!(album.tracks[1].performer_entities.is_empty());
        assert!(album.tracks[2].performer_entities.is_empty());
    }

    #[test]
    fn coverage_v3_recording_identity_requires_every_credit() {
        let id = "11111111-1111-4111-8111-111111111111";
        for extra in [
            serde_json::json!({}),
            serde_json::json!({"name":""}),
            serde_json::json!({"name":7}),
        ] {
            let value = serde_json::json!({"id":id,"title":"Song","length":1000,"artist-credit":[{"name":"Singer"},extra]});
            assert!(
                super::parse_musicbrainz_recording(&value, id).is_err(),
                "a missing guest credit must not become apparently complete consensus"
            );
        }
    }
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::thread;

    type Route = fn(&str, &str) -> (&'static str, String, &'static str);

    #[tokio::test]
    async fn release_group_positions_need_only_the_tracklist_projection() {
        fn route(path: &str, _: &str) -> (&'static str, String, &'static str) {
            if path.contains("query=") {
                let search = serde_json::json!({"count":1,"releases":[{
                    "title":"Here I Stand",
                    "release-group":{"id":"7f9fe29a-b7db-3218-be0e-a8abbf1b2683"}
                }]});
                return ("200 OK", search.to_string(), "application/json");
            }
            if path.contains("release-group=7f9fe29a-b7db-3218-be0e-a8abbf1b2683")
                && path.contains("inc=recordings%2Bartist-credits")
                && !path.contains("labels")
            {
                let inventory = serde_json::json!({"release-offset":0,"release-count":1,"releases":[{
                    "id":"365d725a-127a-4842-8df4-a39ed039b99c",
                    "title":"Here I Stand",
                    "media":[{"format":"Digital Media","position":1,"track-count":2,"tracks":[
                        {"position":1,"title":"Intro","recording":{"id":"intro","length":73000}},
                        {"position":2,"title":"Love in This Club","recording":{"id":"song","length":259720}}
                    ]}]
                }]});
                return ("200 OK", inventory.to_string(), "application/json");
            }
            ("503 Service Unavailable", "{}".into(), "application/json")
        }
        let (base, _) = server(2, route);
        let group = MusicBrainzClient::at(Client::new(), &base)
            .single_medium_release_group("Usher", "Here I Stand")
            .await
            .expect("position proof should not require overloaded label and link projections");
        let position = &group.releases[0].tracks[1];
        assert_eq!((position.disc_number, position.track_number), (Some(1), Some(2)));
    }

    #[tokio::test]
    async fn partial_recording_observations_survive_strict_duration_failure() {
        fn route(_: &str, _: &str) -> (&'static str, String, &'static str) {
            ("200 OK", serde_json::json!({"id":"11111111-1111-4111-8111-111111111111","title":"Mix","artist-credit":[{"name":"Primary","joinphrase":" feat. ","artist":{"id":"primary"}},{"name":"Guest","joinphrase":"","artist":{"id":"guest"}}],"relations":[{"type":"remixer","artist":{"name":"Not a performer"}}]}).to_string(), "application/json")
        }
        let (base, _requests) = server(1, route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);
        let failure = client
            .recording_by_id_result("11111111-1111-4111-8111-111111111111")
            .await
            .unwrap_err();
        assert_eq!(failure.kind, "recording_duration_missing");
        let value = serde_json::to_value(failure).unwrap();
        assert_eq!(
            value["observation"]["rawOrderedBilling"][0]["name"], "Primary",
            "partial facts must not disappear when strict identity parsing fails"
        );
        assert_eq!(
            value["observation"]["rawOrderedBilling"][1]["name"],
            "Guest"
        );
        assert_eq!(
            value["observation"]["roleRelationships"][0]["type"],
            "remixer"
        );
        assert!(value["observation"]["recordingDurationMs"].is_null());
        assert!(value["observation"]["fetchedAt"].is_i64());
        assert_eq!(value["observation"]["sourceLevel"], "recording");
        assert_eq!(value["observation"]["httpStatus"], 200);
    }

    fn retry_server() -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server_base = base.clone();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let (mut dropped, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let count = dropped.read(&mut request).unwrap();
            let _ = send.send(String::from_utf8_lossy(&request[..count]).into_owned());
            drop(dropped);

            let (mut metadata, _) = listener.accept().unwrap();
            let count = metadata.read(&mut request).unwrap();
            let _ = send.send(String::from_utf8_lossy(&request[..count]).into_owned());
            let body =
                format!(r#"{{"images":[{{"image":"{server_base}/image","types":["Front"]}}]}}"#);
            write!(metadata, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();

            let (mut image_stream, _) = listener.accept().unwrap();
            let count = image_stream.read(&mut request).unwrap();
            let _ = send.send(String::from_utf8_lossy(&request[..count]).into_owned());
            let image = image::DynamicImage::new_rgb8(1, 1);
            let mut body = Vec::new();
            image::codecs::jpeg::JpegEncoder::new(&mut body)
                .encode_image(&image)
                .unwrap();
            write!(image_stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: image/jpeg\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            image_stream.write_all(&body).unwrap();
        });
        (base, receive)
    }

    fn server(count: usize, route: Route) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server_base = base.clone();
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for _ in 0..count {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let count = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..count]).into_owned();
                let path = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, body, content_type) = route(path, &server_base);
                let body = if body == "VALID_IMAGE" {
                    let image = image::DynamicImage::new_rgb8(1, 1);
                    let mut bytes = Vec::new();
                    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
                        .encode_image(&image)
                        .unwrap();
                    bytes
                } else {
                    body.into_bytes()
                };
                let _ = send.send(request);
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        (base, receive)
    }

    fn generic_route(path: &str, base: &str) -> (&'static str, String, &'static str) {
        if path.starts_with("/database/search?") {
            return (
                "200 OK",
                format!(
                    r#"{{"results":[{{"title":"Wrong - Album","cover_image":"{base}/bad"}},{{"title":"F.I.R. = 飛兒樂團 - 無限","cover_image":"{base}/image"}}]}}"#
                ),
                "application/json",
            );
        }
        ("200 OK", "VALID_IMAGE".to_string(), "image/jpeg")
    }

    fn direct_route(path: &str, base: &str) -> (&'static str, String, &'static str) {
        if path == "/releases/42" {
            return (
                "200 OK",
                format!(r#"{{"images":[{{"type":"primary","uri":"{base}/image"}}]}}"#),
                "application/json",
            );
        }
        ("200 OK", "VALID_IMAGE".to_string(), "image/jpeg")
    }

    fn fallback_route(path: &str, base: &str) -> (&'static str, String, &'static str) {
        if path == "/releases/404" {
            return ("404 Not Found", "{}".to_string(), "application/json");
        }
        if path.starts_with("/artists/7/releases?") {
            return ("200 OK", "not-json".to_string(), "application/json");
        }
        if path.starts_with("/database/search?") {
            return (
                "200 OK",
                format!(
                    r#"{{"results":[{{"title":"Artist - Album","cover_image":"{base}/fallback"}}]}}"#
                ),
                "application/json",
            );
        }
        ("200 OK", "VALID_IMAGE".to_string(), "image/jpeg")
    }

    fn album_provider_route(path: &str, base: &str) -> (&'static str, String, &'static str) {
        if path == "/caa/release/mbid" {
            return (
                "200 OK",
                format!(r#"{{"images":[{{"image":"{base}/invalid","types":["Front"]}}]}}"#),
                "application/json",
            );
        }
        if path == "/invalid" {
            return ("200 OK", "not-an-image".to_string(), "image/jpeg");
        }
        if path.starts_with("/discogs/database/search?") {
            return (
                "200 OK",
                r#"{"results":[]}"#.to_string(),
                "application/json",
            );
        }
        if path.starts_with("/audio/key/searchalbum.php?") {
            return (
                "200 OK",
                format!(r#"{{"album":[{{"strAlbumThumb":"{base}/audio-image"}}]}}"#),
                "application/json",
            );
        }
        ("200 OK", "VALID_IMAGE".to_string(), "image/jpeg")
    }

    fn artist_provider_route(path: &str, base: &str) -> (&'static str, String, &'static str) {
        if path == "/discogs/artists/9" {
            return ("200 OK", r#"{"images":[]}"#.to_string(), "application/json");
        }
        if path.starts_with("/discogs/database/search?") && path.contains("artist=Alias") {
            return (
                "200 OK",
                r#"{"results":[{"id":7,"title":"Alias"}]}"#.to_string(),
                "application/json",
            );
        }
        if path.starts_with("/discogs/database/search?") {
            return (
                "200 OK",
                r#"{"results":[]}"#.to_string(),
                "application/json",
            );
        }
        if path.starts_with("/mb/artist/?") {
            return (
                "200 OK",
                r#"{"artists":[{"id":"mb","name":"原名","aliases":[{"name":"Alias"}]}]}"#
                    .to_string(),
                "application/json",
            );
        }
        if path == "/discogs/artists/7" {
            return (
                "200 OK",
                format!(r#"{{"images":[{{"type":"primary","uri":"{base}/artist-image"}}]}}"#),
                "application/json",
            );
        }
        ("200 OK", "VALID_IMAGE".to_string(), "image/jpeg")
    }

    fn direct_discogs_and_musicbrainz_identity_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.starts_with("/discogs/database/search?type=artist&artist=Mariah+Carey") {
            return (
                "200 OK",
                r#"{"results":[{"id":33534,"title":"Mariah Carey"}]}"#.to_string(),
                "application/json",
            );
        }
        if path.starts_with("/mb/artist/?query=") {
            return (
                "200 OK",
                r#"{"artists":[{"id":"mb-mariah","name":"Mariah Carey","aliases":[]}]}"#
                    .to_string(),
                "application/json",
            );
        }
        ("404 Not Found", "{}".to_string(), "application/json")
    }

    fn unavailable_artist_identity_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/mb/artist/") || path.starts_with("/discogs/database/search?"));
        (
            "500 Internal Server Error",
            "{}".to_string(),
            "application/json",
        )
    }

    fn partial_artist_identity_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            let responses = [
                ("500 Internal Server Error", "{}"),
                ("200 OK", r#"{"results":[{"id":33534,"title":"Artist"}]}"#),
                (
                    "200 OK",
                    r#"{"artists":[{"id":"mb-recovered","name":"Artist","aliases":[]}] }"#,
                ),
                ("200 OK", r#"{"results":[{"id":33534,"title":"Artist"}]}"#),
            ];
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        base
    }

    fn discogs_structured_emotions_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.starts_with("/database/search?") {
            assert!(path.contains("artist=Mariah+Carey"));
            assert!(path.contains("release_title=Emotions"));
            assert!(path.contains("country=Japan"));
            assert!(path.contains("format=CD"));
            let mut results = (0..9)
                .map(|index| {
                    serde_json::json!({
                        "id": 1000 + index,
                        "title": "Mariah Carey - Emotions",
                        "year": 1991,
                        "country": "Europe",
                        "format": ["CD"],
                        "type": "release"
                    })
                })
                .collect::<Vec<_>>();
            results.push(serde_json::json!({
                "id": 1521689,
                "title": "Mariah Carey - Emotions",
                "year": 1991,
                "country": "Japan",
                "format": ["CD"],
                "type": "release"
            }));
            return (
                "200 OK",
                serde_json::json!({"results": results, "pagination": {"items": 45}}).to_string(),
                "application/json",
            );
        }
        if path.starts_with("/releases/") {
            let id = path
                .trim_start_matches("/releases/")
                .parse::<u64>()
                .unwrap();
            return (
                "200 OK",
                serde_json::json!({
                    "id": id,
                    "title": "Emotions",
                    "year": 1991,
                    "country": if id == 1521689 { "Japan" } else { "Europe" },
                    "artists": [{"id": 33534, "name": "Mariah Carey"}],
                    "formats": [{"name": "CD"}],
                    "tracklist": [{"position": "1", "title": "Emotions", "duration": "4:08"}]
                })
                .to_string(),
                "application/json",
            );
        }
        ("404 Not Found", "{}".to_string(), "application/json")
    }

    fn discogs_unknown_format_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.starts_with("/database/search?") {
            assert!(!path.contains("format="));
            return (
                "200 OK",
                r#"{"results":[{"id":1,"title":"Artist - Album","type":"release"}],"pagination":{"items":1}}"#.to_string(),
                "application/json",
            );
        }
        assert!(path.starts_with("/releases/1"));
        (
            "200 OK",
            r#"{"id":1,"title":"Album","artists":[{"name":"Artist"}],"tracklist":[]}"#.to_string(),
            "application/json",
        )
    }

    fn musicbrainz_missing_count_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/release?query="));
        (
            "200 OK",
            r#"{"releases":[]}"#.to_string(),
            "application/json",
        )
    }

    fn musicbrainz_missing_releases_array_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/release?query="));
        ("200 OK", r#"{"count":0}"#.to_string(), "application/json")
    }

    fn musicbrainz_missing_artist_releases_array_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/release?artist="));
        ("200 OK", r#"{"count":0}"#.to_string(), "application/json")
    }

    fn discogs_missing_results_array_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/database/search?"));
        (
            "200 OK",
            r#"{"pagination":{}}"#.to_string(),
            "application/json",
        )
    }

    fn discogs_missing_artist_releases_array_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/artists/7/releases?"));
        (
            "200 OK",
            r#"{"pagination":{}}"#.to_string(),
            "application/json",
        )
    }

    fn musicbrainz_invalid_count_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/release?query="));
        (
            "200 OK",
            r#"{"releases":[],"count":"341"}"#.to_string(),
            "application/json",
        )
    }

    fn wikimedia_route(path: &str, _base: &str) -> (&'static str, String, &'static str) {
        if path.starts_with("/wiki/search?") {
            return (
                "200 OK",
                r#"{"search":[{"id":"Q1"}]}"#.to_string(),
                "application/json",
            );
        }
        if path == "/wiki/entity/Q1.json" {
            return (
                "200 OK",
                r#"{"entities":{"Q1":{"claims":{"P18":[{"mainsnak":{"datavalue":{"value":"Artist Photo.jpg"}}}]}}}}"#.to_string(),
                "application/json",
            );
        }
        ("200 OK", "VALID_IMAGE".to_string(), "image/jpeg")
    }

    fn endpoints(base: &str) -> ArtworkEndpoints {
        ArtworkEndpoints {
            cover_art_archive: format!("{base}/caa"),
            the_audio_db: format!("{base}/audio"),
            wikidata_api: format!("{base}/wiki/search"),
            wikidata_entity: format!("{base}/wiki/entity"),
            commons_file: format!("{base}/wiki/file"),
            musicbrainz: format!("{base}/mb"),
        }
    }

    fn musicbrainz_release_route(path: &str, _base: &str) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/release/release-id?"));
        (
            "200 OK",
            r#"{
              "id":"release-id","title":"Canonical Album","date":"2004-08-01",
              "artist-credit":[{"name":"Album Artist","artist":{"id":"artist-id"}}],
              "media":[
                {"position":1,"track-count":1,"tracks":[{
                  "position":1,
                  "recording":{"id":"track-1","title":"Solo","length":181000,"artist-credit":[{"name":"Album Artist"}]}
                }]},
                {"position":2,"track-count":1,"tracks":[{
                  "position":1,
                  "length":205000,"recording":{"id":"track-2","title":"Featured","length":202000,"artist-credit":[
                    {"name":"Album Artist","joinphrase":" feat. "},{"name":"Guest"}
                  ]}
                }]}
              ]
            }"#
            .to_string(),
            "application/json",
        )
    }

    fn musicbrainz_release_not_found_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/release/missing?"));
        ("404 Not Found", "{}".to_string(), "application/json")
    }

    fn musicbrainz_identical_media_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/release/dedup-id?"));
        (
            "200 OK",
            r#"{
              "id":"dedup-id","title":"Best Of","date":"2004-01-01",
              "artist-credit":[{"name":"Artist","artist":{"id":"artist-id"}}],
              "media":[
                {"position":1,"track-count":2,"tracks":[
                  {"number":"1","position":1,"title":"Song A",
                   "recording":{"id":"rec-a1","title":"Song A"}},
                  {"number":"2","position":2,"title":"Song B",
                   "recording":{"id":"rec-b1","title":"Song B"}}
                ]},
                {"position":2,"track-count":2,"tracks":[
                  {"number":"1","position":1,"title":"Song A",
                   "recording":{"id":"rec-a2","title":"Song A"}},
                  {"number":"2","position":2,"title":"Song B",
                   "recording":{"id":"rec-b2","title":"Song B"}}
                ]}
              ]
            }"#
            .to_string(),
            "application/json",
        )
    }

    fn musicbrainz_two_disc_route(path: &str, _base: &str) -> (&'static str, String, &'static str) {
        assert!(path.starts_with("/release/two-disc?"));
        (
            "200 OK",
            r#"{
              "id":"two-disc","title":"Live Concert","date":"2008-08-01",
              "artist-credit":[{"name":"Artist","artist":{"id":"artist-id"}}],
              "media":[
                {"position":1,"track-count":2,"tracks":[
                  {"number":"1","position":1,"title":"Song A1"},
                  {"number":"2","position":2,"title":"Song A2"}
                ]},
                {"position":2,"track-count":3,"tracks":[
                  {"number":"1","position":1,"title":"Song B1"},
                  {"number":"2","position":2,"title":"Song B2"},
                  {"number":"3","position":3,"title":"Song B3"}
                ]}
              ]
            }"#
            .to_string(),
            "application/json",
        )
    }

    fn discogs_metadata_route(path: &str, _base: &str) -> (&'static str, String, &'static str) {
        assert_eq!(path, "/releases/42");
        (
            "200 OK",
            r#"{
              "id":42,"title":"Canonical Album","year":2004,
              "artists":[{"name":"Album Artist (2)"}],
              "genres":["Rock","Pop"],"styles":["Pop","Indie Rock"],
              "tracklist":[
                {"position":"CD1-01","title":"Solo","duration":"3:01"},
                {"position":"CD2-03","title":"Featured","duration":"3:22",
                 "artists":[{"name":"Album Artist (2)"},{"name":"Guest"}]}
              ]
            }"#
            .to_string(),
            "application/json",
        )
    }

    fn discogs_two_disc_route(path: &str, _base: &str) -> (&'static str, String, &'static str) {
        assert_eq!(path, "/releases/43");
        (
            "200 OK",
            r#"{
              "id":43,"title":"Two Disc Album","year":2008,
              "artists":[{"name":"Album Artist"}],
              "tracklist":[
                {"position":"CD1-01","title":"Solo One","duration":"3:01"},
                {"position":"CD1-02","title":"Solo Two","duration":"3:02"},
                {"position":"CD2-01","title":"Side Two One","duration":"3:03"},
                {"position":"CD2-02","title":"Side Two Two","duration":"3:04"},
                {"position":"CD2-03","title":"Side Two Three","duration":"3:05"}
              ]
            }"#
            .to_string(),
            "application/json",
        )
    }

    fn musicbrainz_search_route(path: &str, _base: &str) -> (&'static str, String, &'static str) {
        if path.starts_with("/release?query=") {
            return (
                "200 OK",
                r#"{"releases":[{"id":"wrong"},{"id":"best"}]}"#.to_string(),
                "application/json",
            );
        }
        let (id, title) = if path.starts_with("/release/wrong?") {
            ("wrong", "Wrong Album")
        } else {
            assert!(path.starts_with("/release/best?"));
            ("best", "Right Album")
        };
        (
            "200 OK",
            format!(
                r#"{{"id":"{id}","title":"{title}","artist-credit":[{{"name":"Artist","artist":{{"id":"artist-id"}}}}],"media":[]}}"#
            ),
            "application/json",
        )
    }

    fn musicbrainz_search_detail_failure_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.starts_with("/release?query=") {
            return (
                "200 OK",
                r#"{"releases":[{"id":"fallback","title":"Search Album","date":"2003-01-01","artist-credit":[{"name":"Search Artist","artist":{"id":"artist-id"}}]}]}"#.to_string(),
                "application/json",
            );
        }
        ("503 Unavailable", "{}".to_string(), "application/json")
    }

    fn musicbrainz_mixed_detail_failure_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.starts_with("/release?query=") {
            return (
                "200 OK",
                r#"{"releases":[{"id":"usable"},{"id":"failed"}]}"#.to_string(),
                "application/json",
            );
        }
        if path.starts_with("/release/usable?") {
            return (
                "200 OK",
                r#"{"id":"usable","title":"Wrong Album","artist-credit":[{"name":"Artist"}],"date":"2000","media":[{"position":1,"format":"CD","tracks":[{"position":"1","title":"Only","recording":{"id":"recording","length":1000}}]}]}"#.to_string(),
                "application/json",
            );
        }
        assert!(path.starts_with("/release/failed?"));
        (
            "503 Service Unavailable",
            "{}".to_string(),
            "application/json",
        )
    }

    fn musicbrainz_artist_page_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.starts_with(
            "/release?artist=artist-id&limit=100&offset=100&fmt=json&inc=artist-credits%2Blabels%2Bmedia%2Brelease-groups"
        ));
        (
            "200 OK",
            r#"{"releases":[
              {"id":"one","title":"Album One","date":"2001-02-03","artist-credit":[{"name":"Artist"}],"release-group":{"primary-type":"Album"}},
              {"id":"two","title":"Album Two","artist-credit":[]}
            ]}"#
            .to_string(),
            "application/json",
        )
    }

    fn musicbrainz_artist_browse_summary_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.starts_with("/artist/?") {
            return (
                "200 OK",
                r#"{"artists":[{"id":"artist-id","name":"Mariah Carey"}]}"#.to_string(),
                "application/json",
            );
        }
        assert!(path.starts_with(
            "/release?artist=artist-id&limit=100&offset=0&fmt=json&inc=artist-credits%2Bmedia"
        ));
        (
            "200 OK",
            r#"{
              "release-count":2,"release-offset":0,
              "releases":[
                {"id":"one","title":"First","date":"1990","country":"US",
                 "barcode":"123","artist-credit":[{"name":"Mariah Carey"}],
                 "media":[{"format":"CD","track-count":10}]},
                {"id":"two","title":"Second","artist-credit":[],
                 "media":[{"format":"CD","track-count":8},{"format":"DVD","track-count":2}]}
              ]
            }"#
            .to_string(),
            "application/json",
        )
    }

    fn discogs_artist_page_route(path: &str, _base: &str) -> (&'static str, String, &'static str) {
        assert_eq!(
            path,
            "/artists/7/releases?per_page=100&page=2&sort=year&sort_order=desc"
        );
        (
            "200 OK",
            r#"{"releases":[
              {"id":11,"main_release":42,"title":"Master Album","artist":"Artist","year":2004,"type":"master"},
              {"id":12,"title":"Release Album","type":"release"},
              {"id":13,"title":"Invalid Kind","type":"label"}
            ]}"#
            .to_string(),
            "application/json",
        )
    }

    fn discogs_search_metadata_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.starts_with("/database/search?") {
            return (
                "200 OK",
                r#"{"results":[
                  {"id":1,"title":"Other - Album"},
                  {"id":42,"title":"Artist - Album","year":2004}
                ]}"#
                .to_string(),
                "application/json",
            );
        }
        assert_eq!(path, "/releases/42");
        (
            "200 OK",
            r#"{"id":42,"title":"Album","artists":[{"name":"Artist"}],"tracklist":[]}"#.to_string(),
            "application/json",
        )
    }

    #[tokio::test]
    async fn discogs_name_search_rejects_artist_mismatch_and_loads_release_detail() {
        let (base, requests) = server(2, discogs_search_metadata_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let albums = client.search_album("Artist", "Album", 3).await;

        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0].id, "42");
        assert_eq!(albums[0].artist.as_deref(), Some("Artist"));
        let search = requests.recv().unwrap();
        assert!(search.contains("q=Artist+Album"));
        assert!(search.contains("type=release"));
        assert!(requests.recv().unwrap().contains("GET /releases/42 "));
    }

    #[tokio::test]
    async fn discogs_artist_release_page_prefers_main_release_and_sanitizes_type() {
        let (base, _requests) = server(1, discogs_artist_page_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let releases = client.artist_release_page("7", 2, 100).await;

        assert_eq!(releases.len(), 3);
        assert_eq!(releases[0].id, "42");
        assert_eq!(releases[0].year, Some(2004));
        assert_eq!(releases[0].kind.as_deref(), Some("master"));
        assert_eq!(releases[0].artist_name.as_deref(), Some("Artist"));
        assert_eq!(releases[1].id, "12");
        assert_eq!(releases[2].kind, None);
    }

    #[tokio::test]
    async fn musicbrainz_artist_release_page_requests_edition_summary_fields() {
        let (base, requests) = server(1, musicbrainz_artist_page_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let releases = client.artist_release_page("artist-id", 2, 100).await;

        assert!(requests
            .recv()
            .unwrap()
            .contains("inc=artist-credits%2Blabels%2Bmedia%2Brelease-groups"));
        assert_eq!(releases.len(), 2);
        assert_eq!(releases[0].id, "one");
        assert_eq!(releases[0].year, Some(2001));
        assert_eq!(releases[0].kind.as_deref(), Some("Album"));
        assert_eq!(releases[0].artist_name.as_deref(), Some("Artist"));
        assert_eq!(releases[1].year, None);
    }

    #[tokio::test]
    async fn musicbrainz_name_search_loads_release_details_in_api_order() {
        let (base, requests) = server(3, musicbrainz_search_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let albums = client.search_album("Artist", "Right Album", 2).await;

        assert_eq!(albums.len(), 2);
        assert_eq!(albums[0].id, "wrong");
        assert_eq!(albums[1].id, "best");
        let search = requests.recv().unwrap();
        assert!(search
            .contains("GET /release?query=artist%3A%22Artist%22+AND+release%3A%22Right+Album%22"));
        assert!(requests.recv().unwrap().contains("GET /release/wrong?"));
        assert!(requests.recv().unwrap().contains("GET /release/best?"));
    }

    #[tokio::test]
    async fn musicbrainz_artist_browse_summaries_support_multiword_names_and_track_counts() {
        let (base, requests) = server(2, musicbrainz_artist_browse_summary_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let artist = client
            .search_artist_by_name_result("Mariah Carey")
            .await
            .unwrap()
            .unwrap();
        let (summaries, total) = client
            .browse_release_summaries(&artist.id, 1, 100)
            .await
            .unwrap();

        assert_eq!(total, 2);
        assert_eq!(summaries[0].artist.as_deref(), Some("Mariah Carey"));
        assert_eq!(summaries[0].track_count, Some(10));
        assert_eq!(summaries[1].track_count, Some(10));
        assert!(requests
            .recv()
            .unwrap()
            .contains("artist%3A%22Mariah+Carey%22"));
        assert!(requests
            .recv()
            .unwrap()
            .contains("/release?artist=artist-id&"));
    }

    fn musicbrainz_artist_catalog_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.contains("offset=0") {
            return (
                "200 OK",
                r#"{"release-count":3,"releases":[
                  {"id":"one","title":"First","date":"1990","country":"US",
                   "artist-credit":[{"name":"Artist"}],"release-group":{"primary-type":"Album"},
                   "media":[{"format":"CD","track-count":10}]},
                  {"id":"two","title":"Second","date":"1991","artist-credit":[{"name":"Artist"}],"media":[{"format":"CD","track-count":8}]}
                ]}"#
                    .to_string(),
                "application/json",
            );
        }
        assert!(path.contains("offset=2"), "unexpected path: {path}");
        (
            "200 OK",
            r#"{"release-count":3,"releases":[
              {"id":"three","title":"Third","date":"1992","artist-credit":[{"name":"Artist"}],"media":[{"format":"CD","track-count":12}]}
            ]}"#
                .to_string(),
            "application/json",
        )
    }

    #[tokio::test]
    async fn musicbrainz_artist_catalog_page_advances_by_actual_return_count() {
        let (base, requests) = server(2, musicbrainz_artist_catalog_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let first = client
            .artist_release_summary_page_result("artist-id", 0, 100)
            .await
            .unwrap();
        assert_eq!(first.summaries.len(), 2);
        assert_eq!(first.total, Some(3));
        assert_eq!(first.next_offset(), Some(2));
        assert_eq!(first.summaries[0].track_count, Some(10));
        assert_eq!(first.summaries[0].kind.as_deref(), Some("Album"));
        assert_eq!(first.summaries[0].year.as_deref(), Some("1990"));
        assert_eq!(first.summaries[0].country.as_deref(), Some("US"));
        assert_eq!(first.summaries[0].artist.as_deref(), Some("Artist"));

        let second = client
            .artist_release_summary_page_result("artist-id", first.next_offset().unwrap(), 100)
            .await
            .unwrap();
        assert_eq!(second.summaries.len(), 1);
        assert_eq!(second.next_offset(), None);
        assert!(requests.recv().unwrap().contains("offset=0"));
        assert!(requests.recv().unwrap().contains("offset=2"));
    }

    fn musicbrainz_unknown_total_catalog_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.contains("offset=0") {
            return (
                "200 OK",
                r#"{"releases":[{"id":"one","title":"First"}]}"#.to_string(),
                "application/json",
            );
        }
        assert!(path.contains("offset=1"), "unexpected path: {path}");
        (
            "200 OK",
            r#"{"releases":[]}"#.to_string(),
            "application/json",
        )
    }

    #[tokio::test]
    async fn musicbrainz_unknown_total_short_page_requires_empty_page_to_confirm_completion() {
        let (base, requests) = server(2, musicbrainz_unknown_total_catalog_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let first = client
            .artist_release_summary_page_result("artist-id", 0, 100)
            .await
            .unwrap();
        assert_eq!(first.next_offset(), Some(1));

        let second = client
            .artist_release_summary_page_result("artist-id", first.next_offset().unwrap(), 100)
            .await
            .unwrap();
        assert_eq!(second.next_offset(), None);
        assert!(requests.recv().unwrap().contains("offset=0"));
        assert!(requests.recv().unwrap().contains("offset=1"));
    }

    fn musicbrainz_contradictory_empty_catalog_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        assert!(path.contains("offset=1"), "unexpected path: {path}");
        (
            "200 OK",
            r#"{"release-count":2,"releases":[]}"#.to_string(),
            "application/json",
        )
    }

    #[tokio::test]
    async fn musicbrainz_empty_page_before_advertised_total_is_incomplete() {
        let (base, _requests) = server(1, musicbrainz_contradictory_empty_catalog_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let error = client
            .artist_release_summary_page_result("artist-id", 1, 100)
            .await
            .unwrap_err();

        assert!(error.contains("incomplete"), "{error}");
    }

    fn discogs_artist_catalog_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.contains("&page=1") {
            return (
                "200 OK",
                r#"{"pagination":{"items":3,"pages":2},"releases":[
                  {"id":11,"title":"Artist - First","year":2001,"type":"master","artist":"Artist",
                   "tracklist":[{"position":"1"},{"position":"2"}]},
                  {"id":12,"title":"Artist - Second","year":2002,"type":"release","artist":"Artist"}
                ]}"#
                .to_string(),
                "application/json",
            );
        }
        assert!(path.contains("&page=2"), "unexpected path: {path}");
        (
            "200 OK",
            r#"{"pagination":{"items":3,"pages":2},"releases":[
              {"id":13,"title":"Artist - Third","year":2003,"type":"release","artist":"Artist"}
            ]}"#
            .to_string(),
            "application/json",
        )
    }

    #[tokio::test]
    async fn discogs_artist_catalog_page_exposes_all_reported_pages() {
        let (base, requests) = server(2, discogs_artist_catalog_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let first = client
            .artist_release_summary_page_result("7", 1, 100)
            .await
            .unwrap();
        assert_eq!(first.summaries.len(), 2);
        assert_eq!(first.total, Some(3));
        assert_eq!(first.next_page(), Some(2));
        assert_eq!(first.summaries[0].track_count, Some(2));

        let second = client
            .artist_release_summary_page_result("7", first.next_page().unwrap(), 100)
            .await
            .unwrap();
        assert_eq!(second.summaries.len(), 1);
        assert_eq!(second.next_page(), None);
        assert!(requests.recv().unwrap().contains("&page=1"));
        assert!(requests.recv().unwrap().contains("&page=2"));
    }

    fn discogs_unknown_pagination_catalog_route(
        path: &str,
        _base: &str,
    ) -> (&'static str, String, &'static str) {
        if path.contains("&page=1") {
            return (
                "200 OK",
                r#"{"releases":[{"id":11,"title":"Artist - First","artist":"Artist"}]}"#
                    .to_string(),
                "application/json",
            );
        }
        assert!(path.contains("&page=2"), "unexpected path: {path}");
        (
            "200 OK",
            r#"{"releases":[]}"#.to_string(),
            "application/json",
        )
    }

    #[tokio::test]
    async fn discogs_missing_pagination_metadata_requires_empty_page_to_confirm_completion() {
        let (base, requests) = server(2, discogs_unknown_pagination_catalog_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let first = client
            .artist_release_summary_page_result("7", 1, 100)
            .await
            .unwrap();
        assert_eq!(first.next_page(), Some(2));

        let second = client
            .artist_release_summary_page_result("7", first.next_page().unwrap(), 100)
            .await
            .unwrap();
        assert_eq!(second.next_page(), None);
        assert!(requests.recv().unwrap().contains("&page=1"));
        assert!(requests.recv().unwrap().contains("&page=2"));
    }

    #[tokio::test]
    async fn musicbrainz_search_retries_one_transient_503() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for (status, body) in [
                ("503 Service Unavailable", "{}"),
                (
                    "200 OK",
                    r#"{"count":1,"releases":[{"id":"release-id","title":"Album"}]}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let count = stream.read(&mut request).unwrap();
                send.send(String::from_utf8_lossy(&request[..count]).into_owned())
                    .unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let (summaries, total) = client
            .search_release_summaries(&[("artist", "Artist")], 10, 0)
            .await
            .unwrap();

        assert_eq!(total, 1);
        assert_eq!(summaries[0].id, "release-id");
        assert!(receive.recv().unwrap().contains("/release?query="));
        assert!(receive.recv().unwrap().contains("/release?query="));
    }

    #[tokio::test]
    async fn musicbrainz_name_search_reports_detail_failure_as_unavailable() {
        let (base, _requests) = server(2, musicbrainz_search_detail_failure_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let error = client
            .search_album_result("Search Artist", "Search Album", 1)
            .await
            .unwrap_err();

        assert!(error.contains("MusicBrainz request failed"), "{error}");
    }

    #[tokio::test]
    async fn musicbrainz_name_search_keeps_mixed_detail_failure_unavailable() {
        let (base, _requests) = server(3, musicbrainz_mixed_detail_failure_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let result = client.search_album_result("Artist", "Album", 2).await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn musicbrainz_name_search_wrapper_returns_no_candidates_after_detail_failure() {
        let (base, _requests) = server(2, musicbrainz_search_detail_failure_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let albums = client
            .search_album("Search Artist", "Search Album", 1)
            .await;

        assert!(albums.is_empty());
    }

    #[tokio::test]
    async fn musicbrainz_search_rejects_a_successful_malformed_response() {
        let (base, _requests) = server(1, musicbrainz_missing_releases_array_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let error = client
            .search_album_result("Artist", "Album", 1)
            .await
            .unwrap_err();

        assert!(error.contains("releases"), "{error}");
    }

    #[tokio::test]
    async fn musicbrainz_artist_search_rejects_a_successful_malformed_response() {
        let (base, _requests) = server(1, musicbrainz_missing_artist_releases_array_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let error = client
            .artist_release_page_result("artist-id", 1, 100)
            .await
            .unwrap_err();

        assert!(error.contains("releases"), "{error}");
    }

    #[tokio::test]
    async fn discogs_search_rejects_a_successful_malformed_response() {
        let (base, _requests) = server(2, discogs_missing_results_array_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let error = client
            .search_album_result("Artist", "Album", 1)
            .await
            .unwrap_err();

        assert!(error.contains("results"), "{error}");
    }

    #[tokio::test]
    async fn discogs_artist_search_rejects_a_successful_malformed_response() {
        let (base, _requests) = server(1, discogs_missing_artist_releases_array_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let error = client
            .artist_release_page_result("7", 1, 100)
            .await
            .unwrap_err();

        assert!(error.contains("releases"), "{error}");
    }

    #[tokio::test]
    async fn search_track_count_musicbrainz_fetches_media_and_preserves_unknown_counts() {
        fn route(_path: &str, _body: &str) -> (&'static str, String, &'static str) {
            (
                "200 OK",
                r#"{"media":[{"track-count":2},{"track-count":3}]}"#.into(),
                "application/json",
            )
        }
        let (base, requests) = server(1, route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);
        assert_eq!(client.search_track_count("42").await.unwrap(), Some(5));
        let request = requests.recv().unwrap();
        assert!(request.contains("/release/42"));
        assert!(request.contains("inc=recordings"));
    }

    #[tokio::test]
    async fn search_track_count_discogs_http_failure_is_not_zero() {
        fn route(_path: &str, _body: &str) -> (&'static str, String, &'static str) {
            ("503 Service Unavailable", "{}".into(), "application/json")
        }
        let (base, _requests) = server(1, route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
        assert!(client
            .search_track_count("42", None)
            .await
            .unwrap_err()
            .contains("503"));
    }

    #[test]
    fn search_track_counts_require_complete_media_and_count_discogs_tracks_not_headings() {
        use serde_json::json;
        assert_eq!(
            musicbrainz_track_count(&json!({"media":[{"track-count":2},{"track-count":3}]})),
            Some(5)
        );
        assert_eq!(
            musicbrainz_track_count(&json!({"media":[{"track-count":2},{}]})),
            None
        );
        assert_eq!(
            musicbrainz_track_count(&json!({"media":[
                {"tracks":[{"number":"1","title":"Song A"},{"number":"2","title":"Song B"}]},
                {"tracks":[{"number":"1","title":"Song A"},{"number":"2","title":"Song B"}]}
            ]})),
            Some(2)
        );
        let discogs = json!({"title":"Album","artists":[{"name":"Artist"}],"tracklist":[
            {"type_":"heading","title":"Disc one"},
            {"type_":"track","position":"1-1"},
            {"type_":"index","position":"2","sub_tracks":[{"type_":"track","position":"2-1"},{"type_":"track","position":"2-2"}]}
        ]});
        assert_eq!(discogs_track_count(&discogs), Some(2));
        assert_eq!(
            parse_discogs_release(&discogs, "fallback", Some("release"))
                .unwrap()
                .tracks
                .len(),
            2
        );
        assert_eq!(discogs_track_count(&json!({})), None);
        assert_eq!(discogs_track_count(&json!({"tracklist":[]})), None);
    }

    #[tokio::test]
    async fn search_track_count_uses_release_and_master_routes_without_enrichment() {
        fn route(request: &str, _body: &str) -> (&'static str, String, &'static str) {
            assert!(request.contains("/releases/42") || request.contains("/masters/42"));
            ("200 OK", r#"{"tracklist":[{"type_":"track","position":"1-1"},{"type_":"track","position":"2-1"}]}"#.into(), "application/json")
        }
        let (base, requests) = server(2, route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
        assert_eq!(
            client.search_track_count("42", None).await.unwrap(),
            Some(2)
        );
        assert_eq!(
            client
                .search_track_count("42", Some("master"))
                .await
                .unwrap(),
            Some(2)
        );
        assert!(requests.recv().unwrap().contains("/releases/42"));
        assert!(requests.recv().unwrap().contains("/masters/42"));
    }

    #[tokio::test]
    async fn discogs_runtime_receipt_limits_retention_not_metadata() {
        // Synthetic byte-boundary control; whitespace is not catalog evidence.
        fn route(path: &str, _: &str) -> (&'static str, String, &'static str) {
            let mut body = include_str!("../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/reviewed-22-completion-20261108/discogs-036e0c8fc2fc0165.json").to_string();
            let size = 2 * 1024 * 1024 + usize::from(path.starts_with("/over/"));
            body.push_str(&" ".repeat(size - body.len()));
            ("200 OK", body, "application/json")
        }
        let (base, _) = server(2, route);
        for (prefix, retained) in [("limit", true), ("over", false)] {
            let client = DiscogsClient::at(
                ProviderState::new().http(),
                None,
                &format!("{base}/{prefix}"),
            );
            let album = client.release_metadata_result("37231524").await.unwrap();
            assert_eq!(album.title, "勵志論");
            assert_eq!(album.tracks.len(), 11);
            assert_eq!(album.discogs_artist_name_variants.len(), 1);
            assert_eq!(
                album.discogs_release_receipt.is_some(),
                retained,
                "large ignored response data must not become unbounded persistent evidence"
            );
        }
    }
    // BEGIN PAIRED_PROVIDER_RECEIPT_TEST
    #[tokio::test]
    async fn numbered_discogs_positions_require_a_verified_single_cd() {
        use serde_json::json;

        fn route(path: &str, _: &str) -> (&'static str, String, &'static str) {
            let id: u64 = path.rsplit('/').next().unwrap().parse().unwrap();
            (
                "200 OK",
                json!({
                    "id": id, "title": "Mixes",
                    "formats": [{"name":"CD", "qty": if id == 51 {"2"} else {"1"}}],
                    "tracklist": [
                        {"type_":"track","position":"1","title":"Track One"},
                        {"type_":"track","position":if id == 52 {"3"} else {"2"},"title":"Track Two"}
                    ]
                }).to_string(),
                "application/json",
            )
        }
        let (base, _) = server(3, route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &format!("{base}/discogs"));
        for (id, count) in [("50", Some(2)), ("51", None), ("52", None)] {
            let album = client.release_metadata_result(id).await.unwrap();
            let receipt = album.discogs_release_receipt.unwrap();
            assert_eq!(receipt.numbered_single_cd_track_count(id), count);
            let cached: DiscogsReleaseReceipt = serde_json::from_value(json!(receipt)).unwrap();
            assert_eq!(cached.numbered_single_cd_track_count(id), None);
        }
    }

    #[tokio::test]
    async fn discogs_genre_notes_require_a_same_run_bound_receipt() {
        use crate::infra::hash::Sha256;

        fn route(_: &str, _: &str) -> (&'static str, String, &'static str) {
            (
                "200 OK",
                serde_json::json!({
                    "id":42,
                    "title":"Synthetic Album",
                    "artists":[{"id":7,"name":"Synthetic Artist","anv":""}],
                    "notes":"Synthetic loopback source: this record is described as dream pop.",
                    "genres":[],
                    "styles":[],
                    "tracklist":[{"position":"1","title":"Synthetic Song","duration":"03:00"}]
                })
                .to_string(),
                "application/json",
            )
        }
        let (base, requests) = server(1, route);
        let providers = crate::commands::auto_tag::eval_tests::offline_eval_providers(&base).unwrap();
        let client = DiscogsClient::at(providers.http(), None, providers.discogs_base());
        let album = client.release_metadata_result("42").await.unwrap();
        let receipt = album.discogs_release_receipt.as_ref().unwrap();
        let observation = receipt
            .genre_notes_observation("42")
            .unwrap_or_else(|| panic!("captured offline receipt rejected: {receipt:#?}"));

        assert_eq!(observation.origin_label(), "synthetic_loopback");
        assert_eq!(observation.resource_id(), "42");
        assert_eq!(observation.selector(), "/notes");
        assert_eq!(
            observation.text(),
            "Synthetic loopback source: this record is described as dream pop."
        );
        assert_eq!(observation.response_sha256(), receipt.response_sha256);
        assert_eq!(
            observation.text_sha256().len(),
            64,
            "the exact selected text needs its own digest"
        );
        let request = requests.recv().unwrap();
        assert!(request.contains("/discogs/releases/42"), "{request}");

        let mut official = receipt.clone();
        official.request_url = "https://api.discogs.com/releases/42".into();
        official.response_url = official.request_url.clone();
        let capture = official.retrieval_origin.as_mut().unwrap();
        capture.origin = DiscogsReceiptOrigin::OfficialDiscogs;
        capture.request_url = official.request_url.clone();
        capture.response_url = official.response_url.clone();
        assert!(official.genre_notes_observation("42").is_some());
        let mut official_with_loopback_prefix = official.clone();
        official_with_loopback_prefix.request_url =
            "https://api.discogs.com/discogs/releases/42".into();
        official_with_loopback_prefix.response_url =
            official_with_loopback_prefix.request_url.clone();
        let capture = official_with_loopback_prefix.retrieval_origin.as_mut().unwrap();
        capture.request_url = official_with_loopback_prefix.request_url.clone();
        capture.response_url = official_with_loopback_prefix.response_url.clone();
        assert!(official_with_loopback_prefix
            .genre_notes_observation("42")
            .is_none());

        let reloaded: DiscogsReleaseReceipt =
            serde_json::from_value(serde_json::to_value(receipt).unwrap()).unwrap();
        assert!(
            reloaded.genre_notes_observation("42").is_none(),
            "a serialized or cached receipt has no current-run retrieval authority"
        );
        let mut changed = receipt.clone();
        changed.response_body.push(' ');
        assert!(
            changed.genre_notes_observation("42").is_none(),
            "a caller cannot alter the source text while retaining the trusted retrieval marker"
        );

        let mut rewritten_capture = receipt.clone();
        let rewritten_body = serde_json::json!({
            "id":43,
            "title":"Rewritten Album",
            "artists":[{"id":7,"name":"Synthetic Artist","anv":""}],
            "notes":"Genre: Jazz",
            "genres":[],
            "styles":[],
            "tracklist":[{"position":"1","title":"Synthetic Song","duration":"03:00"}]
        })
        .to_string();
        rewritten_capture.request_path = "/discogs/releases/43".into();
        rewritten_capture.request_url = format!("{base}/discogs/releases/43");
        rewritten_capture.response_url = format!("{base}/discogs/releases/43");
        rewritten_capture.resource_id = "43".into();
        rewritten_capture.response_body = rewritten_body.clone();
        rewritten_capture.response_sha256 =
            format!("{:x}", Sha256::digest(rewritten_body.as_bytes()));
        assert!(
            rewritten_capture.genre_notes_observation("43").is_none(),
            "rewriting the public ID, URLs, body, and body hash cannot transfer capture authority"
        );

        let (other_base, other_requests) = server(1, route);
        let other_client = DiscogsClient::at(
            ProviderState::new().http(),
            None,
            &format!("{other_base}/other"),
        );
        let other_album = other_client.release_metadata_result("42").await.unwrap();
        assert!(other_requests.recv().unwrap().contains("/other/releases/42"));
        assert!(other_album
            .discogs_release_receipt
            .unwrap()
            .genre_notes_observation("42")
            .is_none());
    }
    // END PAIRED_PROVIDER_RECEIPT_TEST

    #[tokio::test]
    async fn discogs_runtime_receipt_binds_http_snapshot_candidates_and_cache() {
        use crate::commands::{album_search, auto_tag};
        use crate::state::sqlite::CacheState;
        fn route(_: &str, _: &str) -> (&'static str, String, &'static str) {
            ("200 OK", include_str!("../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/reviewed-22-completion-20261108/discogs-036e0c8fc2fc0165.json").into(), "application/json")
        }
        let (base, requests) = server(2, route);
        let client = DiscogsClient::at(
            ProviderState::new().http(),
            Some("not-a-real-token".into()),
            &base,
        );
        let album = client.release_metadata_result("37231524").await.unwrap();
        let value = serde_json::to_value(&album).unwrap();
        let receipt = &value["discogsReleaseReceipt"];
        assert!(receipt.is_object(), "originating HTTP snapshot must survive parsing, not be reconstructed from an equal later body");
        assert_eq!(receipt["requestMethod"], "GET");
        assert_eq!(receipt["requestPath"], "/releases/37231524");
        assert_eq!(receipt["resourceKind"], "release");
        assert_eq!(receipt["resourceId"], "37231524");
        assert_eq!(receipt["responseStatus"], 200);
        assert_eq!(
            receipt["responseSha256"],
            "1798a65076cb0ab25f376751bf30fbc42677702ec54b5ffe29f4139f0c939b1a"
        );
        assert_eq!(receipt["responseBody"], route("", "").1);
        assert!(!receipt.to_string().contains("not-a-real-token"));
        let automatic = auto_tag::discogs_candidate(album.clone());
        let manual = album_search::discogs_candidate(album);
        for candidate in [
            serde_json::to_value(&automatic).unwrap(),
            serde_json::to_value(manual).unwrap(),
        ] {
            assert_eq!(&candidate["discogsReleaseReceipt"], receipt);
        }
        let root = std::env::temp_dir().join(format!(
            "soundrobe-runtime-receipt-{}",
            uuid::Uuid::new_v4()
        ));
        let path = root.join("cache.db");
        let cache = CacheState::new(root.clone());
        assert!(cache.initialize(Some(path.to_str().unwrap())));
        cache
            .set_release_detail("discogs-v4", "37231524", &value)
            .unwrap();
        cache
            .set_lookup(
                "receipt",
                &serde_json::json!({}),
                &serde_json::to_value(automatic).unwrap(),
                "discogs",
            )
            .unwrap();
        drop(cache);
        let cache = CacheState::new(root.clone());
        assert!(cache.initialize(Some(path.to_str().unwrap())));
        let restored: ProviderAlbum =
            serde_json::from_value(cache.release_detail("discogs-v4", "37231524").unwrap())
                .unwrap();
        assert_eq!(
            &serde_json::to_value(restored).unwrap()["discogsReleaseReceipt"],
            receipt
        );
        let candidate: auto_tag::AlbumCandidate =
            serde_json::from_value(cache.lookup("receipt").unwrap()).unwrap();
        assert_eq!(
            &serde_json::to_value(candidate).unwrap()["discogsReleaseReceipt"],
            receipt
        );
        let master = client.master_metadata("37231524").await.unwrap();
        assert!(serde_json::to_value(master)
            .unwrap()
            .get("discogsReleaseReceipt")
            .is_none());
        assert!(requests.recv().unwrap().contains("/releases/37231524"));
        assert!(requests.recv().unwrap().contains("/masters/37231524"));
        assert!(
            requests.try_recv().is_err(),
            "cache reload cannot force another request"
        );
        drop(cache);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn discogs_primary_variants_require_concrete_release_route() {
        // Synthetic resource-kind control using the authentic release body.
        // The master route is real; this body is not a captured master assertion.
        fn route(_: &str, _: &str) -> (&'static str, String, &'static str) {
            ("200 OK", include_str!("../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/reviewed-22-completion-20261108/discogs-036e0c8fc2fc0165.json").into(), "application/json")
        }
        let (base, requests) = server(2, route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
        let master = client.master_metadata("37231524").await.unwrap();
        let release = client.release_metadata_result("37231524").await.unwrap();
        assert!(requests.recv().unwrap().contains("/masters/37231524"));
        assert!(requests.recv().unwrap().contains("/releases/37231524"));
        assert_eq!(master.title, release.title);
        assert_eq!(master.tracks, release.tracks);
        assert!(
            master.discogs_artist_name_variants.is_empty(),
            "equal numeric IDs in different resource namespaces cannot bind a concrete release"
        );
        assert_eq!(release.discogs_artist_name_variants.len(), 1);
        let raw = serde_json::from_str(&route("", "").1).unwrap();
        for kind in [None, Some("search"), Some("unknown")] {
            assert!(parse_discogs_release(&raw, "37231524", kind)
                .unwrap()
                .discogs_artist_name_variants
                .is_empty());
        }
    }

    #[tokio::test]
    async fn discogs_primary_variants_survive_candidates_and_cache_without_alias_authority() {
        use crate::commands::{album_search, auto_tag};
        use crate::state::sqlite::CacheState;
        use serde_json::json;

        fn route(_: &str, _: &str) -> (&'static str, String, &'static str) {
            ("200 OK", include_str!("../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/reviewed-22-completion-20261108/discogs-036e0c8fc2fc0165.json").into(), "application/json")
        }
        let raw = route("", "").1;
        assert_eq!(
            format!("{:x}", crate::infra::hash::Sha256::digest(raw.as_bytes())),
            "1798a65076cb0ab25f376751bf30fbc42677702ec54b5ffe29f4139f0c939b1a"
        );
        let (base, _) = server(1, route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
        let album = client.release_metadata_result("37231524").await.unwrap();
        let expected = json!([{"releaseId":"37231524", "artistIndex":0,
            "artistId":"2461941", "canonicalName":"Crowd Lu", "creditedName":"盧廣仲"}]);
        let observed = serde_json::to_value(&album).unwrap();
        assert_eq!(
            observed["discogsArtistNameVariants"], expected,
            "the fetched primary credit must remain paired, not become an accepted alias"
        );
        assert_eq!(album.artist.as_deref(), Some("Crowd Lu"));
        let automatic = auto_tag::discogs_candidate(album.clone());
        let manual = album_search::discogs_candidate(album.clone());
        println!(
            "VARIANT_WIRE:{}",
            json!({"automatic":automatic, "manual":manual})
        );
        assert_eq!(
            serde_json::to_value(&automatic).unwrap()["discogsArtistNameVariants"],
            expected
        );
        assert_eq!(
            serde_json::to_value(&manual).unwrap()["discogsArtistNameVariants"],
            expected
        );
        let converted = auto_tag::convert_candidate_chinese(&automatic, Some("simplified"));
        assert_eq!(
            serde_json::to_value(converted).unwrap()["discogsArtistNameVariants"],
            expected,
            "raw observations must not be converted as display text"
        );
        let preferred = auto_tag::musicbrainz_candidate(ProviderAlbum {
            id: "independent-mb-release".into(),
            artist: Some("盧廣仲".into()),
            ..ProviderAlbum::default()
        });
        let merged = auto_tag::merge_candidate_fields(vec![preferred, automatic.clone()]);
        assert!(
            serde_json::to_value(&merged[0])
                .unwrap()
                .get("discogsArtistNameVariants")
                .is_none(),
            "a preferred MusicBrainz candidate must not inherit another candidate's observations"
        );
        assert_eq!(
            serde_json::to_value(&merged[1]).unwrap()["discogsArtistNameVariants"],
            expected
        );

        let root =
            std::env::temp_dir().join(format!("soundrobe-variant-cache-{}", uuid::Uuid::new_v4()));
        let path = root.join("cache.db");
        let cache = CacheState::new(root.clone());
        assert!(cache.initialize(Some(path.to_str().unwrap())));
        cache
            .set_release_detail("discogs-v4", "37231524", &observed)
            .unwrap();
        cache
            .set_lookup(
                "variant",
                &json!({}),
                &serde_json::to_value(&automatic).unwrap(),
                "discogs",
            )
            .unwrap();
        for (key, candidate) in [
            ("old-auto", serde_json::to_value(&automatic).unwrap()),
            ("old-manual", serde_json::to_value(&manual).unwrap()),
        ] {
            let mut legacy = candidate;
            let pair = legacy
                .as_object_mut()
                .unwrap()
                .remove("discogsArtistNameVariants")
                .unwrap();
            legacy["discogs_artist_name_variants"] = pair;
            cache
                .set_lookup(key, &json!({}), &legacy, "discogs")
                .unwrap();
            legacy
                .as_object_mut()
                .unwrap()
                .remove("discogs_artist_name_variants");
            cache
                .set_lookup(&format!("{key}-empty"), &json!({}), &legacy, "discogs")
                .unwrap();
        }
        drop(cache);
        let cache = CacheState::new(root.clone());
        assert!(cache.initialize(Some(path.to_str().unwrap())));
        let restored: ProviderAlbum =
            serde_json::from_value(cache.release_detail("discogs-v4", "37231524").unwrap())
                .unwrap();
        assert_eq!(
            serde_json::to_value(restored).unwrap()["discogsArtistNameVariants"],
            expected
        );
        let restored: auto_tag::AlbumCandidate =
            serde_json::from_value(cache.lookup("variant").unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(restored).unwrap()["discogsArtistNameVariants"],
            expected
        );
        for (key, populated) in [
            ("old-auto", true),
            ("old-manual", true),
            ("old-auto-empty", false),
            ("old-manual-empty", false),
        ] {
            let value = cache.lookup(key).unwrap();
            let automatic: auto_tag::AlbumCandidate =
                serde_json::from_value(value.clone()).unwrap();
            let manual: album_search::AlbumCandidate = serde_json::from_value(value).unwrap();
            for value in [
                serde_json::to_value(automatic).unwrap(),
                serde_json::to_value(manual).unwrap(),
            ] {
                assert_eq!(
                    value.get("discogsArtistNameVariants"),
                    populated.then_some(&expected)
                );
                assert!(value.get("discogs_artist_name_variants").is_none());
                assert_eq!(value["discogs_release_id"], "37231524");
                assert!(
                    value.get("discogsReleaseId").is_none(),
                    "unrelated wire fields must not change"
                );
            }
        }
        let mut legacy = observed;
        legacy
            .as_object_mut()
            .unwrap()
            .remove("discogsArtistNameVariants");
        let legacy: ProviderAlbum = serde_json::from_value(legacy).unwrap();
        assert!(serde_json::to_value(legacy)
            .unwrap()
            .get("discogsArtistNameVariants")
            .is_none());
        drop(cache);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn discogs_primary_variants_keep_entity_and_release_scope_across_requests() {
        use serde_json::json;
        // Deliberate negative controls derived from the genuine captured release.
        // These mutated bodies are not catalog claims or native replay fixtures.
        fn route(path: &str, _: &str) -> (&'static str, String, &'static str) {
            let mut raw: serde_json::Value = serde_json::from_str(include_str!("../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/reviewed-22-completion-20261108/discogs-036e0c8fc2fc0165.json")).unwrap();
            let id: u64 = path.trim_start_matches("/releases/").parse().unwrap();
            raw["id"] = json!(id);
            match id {
                1 => {
                    raw["artists"][0].as_object_mut().unwrap().remove("anv");
                }
                2 => raw["artists"][0]["anv"] = json!("  "),
                3 => raw["artists"][0]["id"] = json!(null),
                4 => raw["id"] = json!(37231524), // Body belongs to a different release.
                5 => {
                    raw["artists"] = json!([{"name":"Other primary", "id":88}]);
                    raw["extraartists"] = json!([{"name":"Crowd Lu", "anv":"盧廣仲", "id":2461941, "role":"Featuring"}]);
                    raw["tracklist"][0]["artists"] = raw["extraartists"].clone();
                }
                6 => raw["artists"][0]["name"] = json!(" "),
                7 => raw["artists"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name":"Other primary", "anv":"另一位", "id":88})),
                8 => raw["artists"] = json!([{"name":"Other primary", "anv":"另一位", "id":88}]),
                _ => unreachable!(),
            }
            ("200 OK", raw.to_string(), "application/json")
        }
        let (base, _) = server(8, route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
        for id in 1..=8 {
            let album = client
                .release_metadata_result(&id.to_string())
                .await
                .unwrap();
            let observed = serde_json::to_value(album).unwrap();
            let expected = match id {
                7 => json!([
                    {"releaseId":"7", "artistIndex":0,"artistId":"2461941", "canonicalName":"Crowd Lu", "creditedName":"盧廣仲"},
                    {"releaseId":"7", "artistIndex":1,"artistId":"88", "canonicalName":"Other primary", "creditedName":"另一位"}]),
                8 => {
                    json!([{"releaseId":"8", "artistIndex":0,"artistId":"88", "canonicalName":"Other primary", "creditedName":"另一位"}])
                }
                _ => json!(null),
            };
            assert_eq!(
                observed["discogsArtistNameVariants"], expected,
                "release {id}"
            );
        }
    }

    #[tokio::test]
    async fn discogs_primary_variants_do_not_turn_homonym_search_hits_into_identity() {
        fn route(path: &str, _: &str) -> (&'static str, String, &'static str) {
            let raw = if path.starts_with("/releases/") {
                include_str!("../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/reviewed-22-completion-20261108/discogs-036e0c8fc2fc0165.json")
            } else if path.contains("artist=") {
                include_str!("../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/nine-case-discovery-20261108/discogs-065cd169fc7f73df.json")
            } else {
                include_str!("../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/nine-case-discovery-20261108/discogs-09538f0cbd8736fc.json")
            };
            ("200 OK", raw.into(), "application/json")
        }
        let (base, _) = server(3, route);
        let state = ProviderState::at(ProviderState::new().http(), &format!("{base}/mb"), &base);
        let client = DiscogsClient::at(state.http(), None, &base);
        let album = client.release_metadata_result("37231524").await.unwrap();
        assert_eq!(album.artist_id.as_deref(), Some("2461941"));
        let identity = state
            .resolve_artist_identity_result("盧廣仲", None, false, true)
            .await
            .identity;
        assert!(identity.aliases.is_empty());
        assert!(identity.musicbrainz_artist_id.is_none());
        assert!(
            identity.discogs_artist_id.is_none(),
            "a fetched ANV must not promote a plausible search result to artist equivalence"
        );
    }

    #[tokio::test]
    async fn discogs_direct_release_parses_genres_positions_and_clean_artists() {
        let (base, requests) = server(1, discogs_metadata_route);
        let client = DiscogsClient::at(ProviderState::new().http(), Some("secret".into()), &base);

        let album = client.release_metadata("42").await.unwrap();

        assert_eq!(album.title, "Canonical Album");
        assert_eq!(album.artist.as_deref(), Some("Album Artist"));
        assert_eq!(album.year.as_deref(), Some("2004"));
        assert_eq!(album.genre.as_deref(), Some("Rock; Pop; Indie Rock"));
        assert_eq!(album.tracks[0].track_number, Some(1));
        assert_eq!(album.tracks[0].disc_number, Some(1));
        assert_eq!(album.tracks[0].track_total, Some(1));
        assert_eq!(album.tracks[1].track_number, Some(3));
        assert_eq!(album.tracks[1].disc_number, Some(2));
        assert_eq!(album.tracks[1].track_total, Some(1));
        assert_eq!(album.tracks[1].length, Some(202.0));
        assert_eq!(
            album.tracks[1].artist.as_deref(),
            Some("Album Artist & Guest")
        );
        assert!(requests
            .recv()
            .unwrap()
            .to_ascii_lowercase()
            .contains("authorization: discogs token=secret"));
    }

    #[test]
    fn discogs_cd_dvd_positions_keep_media_groups_separate() {
        let value = serde_json::from_str(include_str!(
            "../../../test/fixtures/tauri/enya-discogs/release-2029801.json"
        ))
        .expect("Enya deluxe fixture");
        let album =
            parse_discogs_release(&value, "2029801", Some("release")).expect("release fixture");

        let cds = album
            .tracks
            .iter()
            .filter(|track| track.media_type.as_deref() == Some("CD"))
            .collect::<Vec<_>>();
        let dvds = album
            .tracks
            .iter()
            .filter(|track| track.media_type.as_deref() == Some("DVD"))
            .collect::<Vec<_>>();
        assert_eq!(album.tracks.len(), 38, "blank heading is not a track");
        assert_eq!(cds.len(), 22);
        assert_eq!(dvds.len(), 16);
        assert_eq!(cds.first().and_then(|track| track.track_number), Some(1));
        assert_eq!(cds.last().and_then(|track| track.track_number), Some(22));
        assert!(cds.iter().all(|track| track.track_total == Some(22)));
        assert!(dvds.iter().all(|track| track.track_total == Some(16)));
        assert!(dvds.iter().all(|track| track.length.is_none()));
    }

    #[tokio::test]
    async fn discogs_two_disc_tracks_carry_per_disc_totals() {
        // Position-bearing tracks are grouped by parsed disc number, so a
        // 2-CD release yields per-disc totals (2 on disc 1, 3 on disc 2),
        // not the whole-release count (5).
        let (base, _requests) = server(1, discogs_two_disc_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let album = client.release_metadata("43").await.unwrap();

        assert_eq!(album.tracks.len(), 5);
        assert_eq!(album.tracks[0].disc_number, Some(1));
        assert_eq!(album.tracks[0].track_total, Some(2));
        assert_eq!(album.tracks[1].track_total, Some(2));
        assert_eq!(album.tracks[2].disc_number, Some(2));
        assert_eq!(album.tracks[2].track_total, Some(3));
        assert_eq!(album.tracks[4].track_total, Some(3));
    }

    #[test]
    fn discogs_undisc_positioned_tracks_share_one_total_group() {
        // Positions without a disc prefix (e.g. "1", "2") keep a single group:
        // the whole tracklist count, matching the previous behavior.
        let value = serde_json::json!({
            "id": 44,
            "title": "Single Disc",
            "artists": [{"name": "Artist"}],
            "tracklist": [
                {"position": "1", "title": "Track 1"},
                {"position": "2", "title": "Track 2"},
                {"position": "3", "title": "Track 3"}
            ]
        });

        let album = parse_discogs_release(&value, "44", Some("release")).unwrap();

        assert_eq!(album.tracks.len(), 3);
        assert_eq!(album.tracks[0].track_total, Some(3));
        assert_eq!(album.tracks[2].track_total, Some(3));
    }

    #[test]
    fn discogs_edition_includes_featured_performers_but_not_writers() {
        let value = serde_json::from_str(include_str!(
            "../../../test/fixtures/tauri/discogs-editions/release-16211782.json"
        ))
        .unwrap();
        let album = parse_discogs_release(&value, "16211782", Some("release")).unwrap();
        assert!(album.tracks[1].artists.contains(&"Iggy Azalea".to_string()));
        assert!(album.tracks[17]
            .artists
            .contains(&"Taro Hakase".to_string()));
        assert_eq!(album.tracks[15].artists, vec!["Ariana Grande"]);
    }

    #[tokio::test]
    async fn discogs_summaries_reject_malformed_success_instead_of_no_match() {
        for body in ["{}", r#"{"results":null}"#, r#"{"results":{}}"#] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                assert!(stream.read(&mut request).unwrap() > 0);
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            let client = DiscogsClient::at(reqwest::Client::new(), None, &base);
            let result = client
                .search_release_summaries(&[("type", "master")], 1, 100)
                .await;
            server.join().unwrap();
            assert!(
                result.is_err(),
                "malformed provider response must not authorize AI: {body}"
            );
        }
    }

    #[tokio::test]
    async fn musicbrainz_direct_release_preserves_discs_and_recording_artist_credit() {
        let (base, requests) = server(1, musicbrainz_release_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let album = client.release_by_id("release-id").await.unwrap();

        assert_eq!(album.title, "Canonical Album");
        assert_eq!(album.artist.as_deref(), Some("Album Artist"));
        assert_eq!(album.artist_id.as_deref(), Some("artist-id"));
        assert_eq!(album.year.as_deref(), Some("2004"));
        assert_eq!(album.tracks.len(), 2);
        assert_eq!(album.tracks[0].disc_number, Some(1));
        assert_eq!(album.tracks[1].disc_number, Some(2));
        assert_eq!(
            album.tracks[1].artist.as_deref(),
            Some("Album Artist feat. Guest")
        );
        assert_eq!(album.tracks[1].length, Some(202000.0));
        assert_eq!(album.tracks[1].release_length, Some(205000.0));
        let request = requests.recv().unwrap();
        assert!(request.contains(
            "GET /release/release-id?fmt=json&inc=recordings%2Bartist-credits%2Blabels%2Burl-rels"
        ));
    }

    #[test]
    fn reviewed_title_alias_ingestion_matches_filename_without_discarding_versions() {
        let raw: serde_json::Value = serde_json::from_str(include_str!(
            "../../../test/fixtures/tauri/auto-tag-eval/provider-snapshots/review-expansion-2-20261108/musicbrainz-release-8c3d0f30-247e-4b56-809c-79f795f66d4e.json"
        )).unwrap();
        let album = parse_musicbrainz_release(&raw, "unused").unwrap();
        let candidate = crate::commands::auto_tag::musicbrainz_candidate(album);
        let remote = &candidate.tracks[16];
        assert!(remote
            .match_titles
            .contains(&"Hymne A L'Amour - Ai No Anthem".into()));
        assert_eq!(
            serde_json::to_value(remote).unwrap()["title_alias_evidence"][0]["receiptId"],
            "apple-1440748484-utada-vol2-localization-20261108"
        );
        for (suffix, expected) in [
            ("2014 Remastered", true),
            ("2010 Remastered", false),
            ("2014 Remastered) (Live", false),
        ] {
            let local = crate::commands::auto_tag::TrackCandidate {
                length: Some(389.947),
                filename: Some(format!(
                    "17 Hikaru Utada - Hymne A L'Amour -Ai No Anthem- ({suffix}).flac"
                )),
                ..Default::default()
            };
            let request = crate::commands::auto_tag::LookupRequest {
                artist_hint: candidate.artist.clone(),
                album_hint: candidate.album.clone(),
                tracks: vec![local],
                ..Default::default()
            };
            let mut selected = candidate.clone();
            selected.tracks = vec![remote.clone()];
            assert_eq!(
                crate::commands::auto_tag::provider_candidate_credibility(&request, &selected)
                    .is_ok(),
                expected,
                "{suffix}"
            );
        }
        for duration in [None, Some(0.0), Some(f64::NAN), Some(420.0)] {
            let request = crate::commands::auto_tag::LookupRequest {
                artist_hint: candidate.artist.clone(),
                album_hint: candidate.album.clone(),
                tracks: vec![crate::commands::auto_tag::TrackCandidate {
                    title: Some("Hymne A L'Amour - Ai No Anthem (2014 Remastered)".into()),
                    length: duration,
                    ..Default::default()
                }],
                ..Default::default()
            };
            let mut selected = candidate.clone();
            selected.tracks = vec![remote.clone()];
            assert!(
                crate::commands::auto_tag::provider_candidate_credibility(&request, &selected)
                    .is_err(),
                "{duration:?}"
            );
        }
        for (pointer, replacement) in [
            ("/id", serde_json::json!("different-release")),
            (
                "/artist-credit/0/artist/id",
                serde_json::json!("different-artist"),
            ),
            (
                "/media/0/tracks/16/recording/id",
                serde_json::json!("different-recording"),
            ),
            ("/media/0/tracks/16/number", serde_json::json!("18")),
            (
                "/media/0/tracks/16/recording/length",
                serde_json::json!(400000),
            ),
            (
                "/media/0/tracks/16/title",
                serde_json::json!("Hymne à l'amour (Live)"),
            ),
            ("/disambiguation", serde_json::json!("2010 Remastered")),
            ("/media/0/position", serde_json::json!(2)),
            (
                "/media/0/tracks/16/recording/title",
                serde_json::json!("Hymne à l'amour (Live)"),
            ),
            (
                "/media/0/tracks/16/artist-credit/0/name",
                serde_json::json!("Other artist"),
            ),
            (
                "/media/0/tracks/15/recording/id",
                serde_json::json!("331ad074-f703-4816-b7e1-3ed225e6b225"),
            ),
        ] {
            let mut changed = raw.clone();
            *changed.pointer_mut(pointer).unwrap() = replacement;
            let album = parse_musicbrainz_release(&changed, "unused").unwrap();
            assert!(
                !album.tracks[16]
                    .match_titles
                    .contains(&"Hymne A L'Amour - Ai No Anthem".into()),
                "{pointer}"
            );
        }
    }

    #[test]
    fn musicbrainz_release_exposes_edition_and_linked_discogs_evidence() {
        let value = serde_json::json!({
            "id": "e01b7fc8-7ead-3ee0-afbf-daabef5f0d04",
            "title": "Emotions",
            "disambiguation": "2014 Remastered, 96kHz/24bit",
            "artist-credit": [{"name": "Mariah Carey", "artist": {"id": "artist-id"}}],
            "date": "1991-09-17",
            "country": "JP",
            "barcode": "4988009606729",
            "label-info": [{"catalog-number": "SRCS 5672"}],
            "relations": [{
                "type": "discogs",
                "url": {"resource": "https://www.discogs.com/release/1521689"}
            }],
            "media": [{
                "format": "CD",
                "position": 1,
                "track-count": 1,
                "tracks": [{
                    "position": "1",
                    "title": "Emotions",
                    "recording": {"id": "recording-id", "title": "Emotions"}
                }]
            }]
        });

        let release = parse_musicbrainz_release(&value, "fallback").unwrap();

        assert_eq!(release.country.as_deref(), Some("JP"));
        assert_eq!(release.formats, vec!["CD"]);
        assert_eq!(release.catalog_number.as_deref(), Some("SRCS 5672"));
        assert_eq!(release.barcode.as_deref(), Some("4988009606729"));
        assert_eq!(
            release.linked_discogs_release_id.as_deref(),
            Some("1521689")
        );
        let candidate = crate::commands::auto_tag::musicbrainz_candidate(release);
        assert_eq!(
            serde_json::to_value(candidate).unwrap()["tracks"][0]["release_disambiguation"],
            "2014 Remastered, 96kHz/24bit"
        );
    }

    #[tokio::test]
    async fn musicbrainz_release_404_reports_not_found_and_wrapper_stays_none() {
        let (base, _requests) = server(2, musicbrainz_release_not_found_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let err = client.release_by_id_result("missing").await.unwrap_err();
        assert_eq!(err, "MusicBrainz release not found: missing");
        assert_eq!(client.release_by_id("missing").await, None);
    }

    #[tokio::test]
    async fn musicbrainz_release_rate_limit_reports_status_and_retry_hint() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            let body = "{}";
            write!(
                stream,
                "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 60\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let err = client.release_by_id_result("busy").await.unwrap_err();
        assert!(err.contains("HTTP 503"), "{err}");
        assert!(err.contains("retry after 60"), "{err}");
        assert!(!err.contains("not found"), "{err}");
    }

    #[tokio::test]
    async fn musicbrainz_release_transport_failure_reports_request_failed() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);

        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let err = client
            .release_by_id_result("unreachable")
            .await
            .unwrap_err();
        assert!(err.contains("MusicBrainz request failed"), "{err}");
    }

    #[tokio::test]
    async fn musicbrainz_identical_media_deduplicates_tracklist() {
        // Two media (SACD + CD) with the same track numbers and titles:
        // only the first medium's tracks should appear.
        let (base, _requests) = server(1, musicbrainz_identical_media_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let album = client.release_by_id("dedup-id").await.unwrap();

        assert_eq!(album.title, "Best Of");
        // 2 media × 2 tracks = 4 flat, but dedup collapses to 2.
        assert_eq!(album.tracks.len(), 2);
        assert_eq!(album.tracks[0].title.as_deref(), Some("Song A"));
        assert_eq!(album.tracks[0].track_number, Some(1));
        assert_eq!(album.tracks[0].disc_number, Some(1));
        // Recording ID belongs to the first medium (SACD).
        assert_eq!(album.tracks[0].recording_id.as_deref(), Some("rec-a1"));
        assert_eq!(album.tracks[1].title.as_deref(), Some("Song B"));
        assert_eq!(album.tracks[1].track_number, Some(2));
        assert_eq!(album.tracks[1].disc_number, Some(1));
        assert_eq!(album.tracks[1].recording_id.as_deref(), Some("rec-b1"));
    }

    #[tokio::test]
    async fn musicbrainz_two_disc_tracks_carry_per_medium_totals() {
        // Each track's track_total must be its medium's track count, not the
        // whole release count (2-CD album: 2 on disc 1, 3 on disc 2).
        let (base, _requests) = server(1, musicbrainz_two_disc_route);
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let album = client.release_by_id("two-disc").await.unwrap();

        assert_eq!(album.tracks.len(), 5);
        assert_eq!(album.tracks[0].disc_number, Some(1));
        assert_eq!(album.tracks[0].track_total, Some(2));
        assert_eq!(album.tracks[1].track_total, Some(2));
        assert_eq!(album.tracks[2].disc_number, Some(2));
        assert_eq!(album.tracks[2].track_total, Some(3));
        assert_eq!(album.tracks[4].track_total, Some(3));
    }

    #[tokio::test]
    async fn cover_art_archive_retries_one_transport_failure() {
        let (base, requests) = retry_server();
        let client = RemoteArtworkClient::at(
            ProviderState::new().http(),
            None,
            None,
            &base,
            ArtworkEndpoints {
                cover_art_archive: base.clone(),
                ..ArtworkEndpoints::default()
            },
        );
        let image = client.cover_art_archive("retry").await.unwrap();
        assert!(valid_image(&image));
        let paths = (0..3)
            .map(|_| requests.recv().unwrap().lines().next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths[0].contains("/release/retry"));
        assert!(paths[1].contains("/release/retry"));
        assert!(paths[2].contains("/image"));
    }

    #[test]
    fn validation_rejects_various_and_matches_punctuation_and_chinese_variants() {
        assert!(!discogs_candidate_matches(
            "Various Artists - Album",
            "Artist",
            "Album"
        ));
        assert!(discogs_candidate_matches(
            "F.I.R. = 飛兒樂團 - 無限",
            "飞儿乐团",
            "无限"
        ));
        assert!(discogs_candidate_matches(
            "Artist* - My Album",
            "artist",
            "my album"
        ));
        assert!(!discogs_candidate_matches(
            "Other - Album",
            "Artist",
            "Album"
        ));
        assert!(discogs_candidate_matches(
            "Artist - 同名专辑",
            "Artist",
            "Artist"
        ));
        assert_eq!(album_title_score("無限", "无限"), 100);
        assert!(album_title_score("十年紀念專輯收藏版", "十年记念专辑收藏版") >= 75);
        assert!(album_title_score("Great Album", "Great Album Deluxe") >= 75);
        assert_eq!(album_title_score("Café IV", "Cafe 4"), 100);
        assert_eq!(album_title_score("红 光 辉", "红光辉"), 100);
        assert!(album_title_score("A", "Another") < 75);
    }

    #[tokio::test]
    async fn validated_generic_search_skips_mismatch_and_uses_authorized_candidate() {
        let (base, requests) = server(2, generic_route);
        let client = DiscogsClient::at(ProviderState::new().http(), Some("secret".into()), &base);
        let image = client
            .album_cover("飞儿乐团", "无限", None, None)
            .await
            .unwrap();
        assert!(valid_image(&image));
        let search = requests.recv().unwrap();
        assert!(search.contains("GET /database/search?"));
        assert!(search.contains("type=release"));
        assert!(search
            .to_ascii_lowercase()
            .contains("authorization: discogs token=secret"));
        assert!(requests.recv().unwrap().contains("GET /image "));
    }

    #[tokio::test]
    async fn direct_release_precedes_artist_and_generic_search() {
        let (base, requests) = server(2, direct_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
        let image = client
            .album_cover("Artist", "Album", Some("42"), Some("7"))
            .await
            .unwrap();
        assert!(valid_image(&image));
        assert!(requests.recv().unwrap().contains("GET /releases/42 "));
        assert!(requests.recv().unwrap().contains("GET /image "));
    }

    #[tokio::test]
    async fn non_ok_and_malformed_json_fall_through_to_validated_search() {
        let (base, requests) = server(4, fallback_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);
        let image = client
            .album_cover("Artist", "Album", Some("404"), Some("7"))
            .await
            .unwrap();
        assert!(valid_image(&image));
        let paths = (0..4)
            .map(|_| requests.recv().unwrap().lines().next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths[0].contains("/releases/404"));
        assert!(paths[1].contains("/artists/7/releases"));
        assert!(paths[2].contains("/database/search"));
        assert!(paths[3].contains("/fallback"));
    }

    #[tokio::test]
    async fn remote_album_falls_through_caa_and_discogs_to_theaudiodb() {
        let (base, requests) = server(5, album_provider_route);
        let client = RemoteArtworkClient::at(
            ProviderState::new().http(),
            None,
            Some("key".into()),
            &format!("{base}/discogs"),
            endpoints(&base),
        );
        let image = client
            .album_cover(Some("Artist"), Some("Album"), Some("mbid"), None, None)
            .await
            .unwrap();
        assert_eq!(image.source, "theaudiodb");
        assert!(valid_image(&image));
        let paths = (0..5)
            .map(|_| requests.recv().unwrap().lines().next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths[0].contains("/caa/release/mbid"));
        assert!(paths[1].contains("/invalid"));
        assert!(paths[2].contains("/discogs/database/search"));
        assert!(paths[3].contains("/audio/key/searchalbum.php"));
        assert!(paths[4].contains("/audio-image"));
    }

    #[tokio::test]
    async fn wikimedia_resolves_search_entity_and_commons_image() {
        let (base, requests) = server(3, wikimedia_route);
        let client = RemoteArtworkClient::at(
            ProviderState::new().http(),
            None,
            None,
            &format!("{base}/discogs"),
            endpoints(&base),
        );
        let image = client.wikimedia("Artist").await.unwrap();
        assert_eq!(image.source, "wikimedia");
        assert!(valid_image(&image));
        let paths = (0..3)
            .map(|_| requests.recv().unwrap().lines().next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths[0].contains("/wiki/search?"));
        assert!(paths[1].contains("/wiki/entity/Q1.json"));
        assert!(paths[2].contains("/wiki/file/Artist_Photo.jpg"));
    }

    #[tokio::test]
    async fn artist_uses_direct_then_musicbrainz_alias_discogs_identity() {
        let (base, requests) = server(7, artist_provider_route);
        let client = RemoteArtworkClient::at(
            ProviderState::new().http(),
            None,
            None,
            &format!("{base}/discogs"),
            endpoints(&base),
        );
        let image = client.artist_image("原名", Some("9")).await.unwrap();
        assert_eq!(image.source, "discogs");
        assert!(valid_image(&image));
        let paths = (0..7)
            .map(|_| requests.recv().unwrap().lines().next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths[0].contains("/discogs/artists/9"));
        assert!(paths[1].contains("artist=%E5%8E%9F%E5%90%8D"));
        assert!(paths[2].contains("q=%E5%8E%9F%E5%90%8D"));
        assert!(paths[3].contains("/mb/artist/"));
        assert!(paths[4].contains("artist=Alias"));
        assert!(paths[5].contains("/discogs/artists/7"));
        assert!(paths[6].contains("/artist-image"));
    }

    #[tokio::test]
    async fn artist_identity_uses_musicbrainz_id_and_validated_discogs_alias() {
        let (base, requests) = server(4, artist_provider_route);
        let http = ProviderState::new().http();
        let musicbrainz = MusicBrainzClient::at(http.clone(), &format!("{base}/mb"));
        let discogs = DiscogsClient::at(http, None, &format!("{base}/discogs"));

        let identity =
            resolve_artist_identity_with_clients(&musicbrainz, &discogs, "原名", true, true).await;

        assert_eq!(identity.musicbrainz_artist_id.as_deref(), Some("mb"));
        assert_eq!(identity.discogs_artist_id.as_deref(), Some("7"));
        assert_eq!(identity.aliases, vec!["Alias"]);
        let paths = (0..4)
            .map(|_| requests.recv().unwrap().lines().next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths
            .iter()
            .any(|path| path.contains("artist=%E5%8E%9F%E5%90%8D")));
        assert!(paths
            .iter()
            .any(|path| path.contains("q=%E5%8E%9F%E5%90%8D")));
        assert!(paths.iter().any(|path| path.contains("/mb/artist/?")));
        assert!(paths.iter().any(|path| path.contains("artist=Alias")));
    }

    #[tokio::test]
    async fn direct_discogs_identity_does_not_suppress_musicbrainz_resolution() {
        let (base, requests) = server(2, direct_discogs_and_musicbrainz_identity_route);
        let http = ProviderState::new().http();
        let musicbrainz = MusicBrainzClient::at(http.clone(), &format!("{base}/mb"));
        let discogs = DiscogsClient::at(http, None, &format!("{base}/discogs"));

        let identity = resolve_artist_identity_with_clients(
            &musicbrainz,
            &discogs,
            "Mariah Carey",
            true,
            true,
        )
        .await;

        assert_eq!(identity.musicbrainz_artist_id.as_deref(), Some("mb-mariah"));
        assert_eq!(identity.discogs_artist_id.as_deref(), Some("33534"));
        let paths = (0..2)
            .map(|_| requests.recv().unwrap().lines().next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths.iter().any(|path| {
            path.contains("/discogs/database/search?type=artist&artist=Mariah+Carey")
        }));
        assert!(paths
            .iter()
            .any(|path| path.starts_with("GET /mb/artist/?query=")));
    }

    #[tokio::test]
    async fn artist_identity_resolution_preserves_enabled_provider_failures() {
        let (base, _requests) = server(3, unavailable_artist_identity_route);
        let http = ProviderState::new().http();
        let musicbrainz = MusicBrainzClient::at(http.clone(), &format!("{base}/mb"));
        let discogs = DiscogsClient::at(http, None, &format!("{base}/discogs"));

        let resolution = resolve_artist_identity_with_clients_result(
            &musicbrainz,
            &discogs,
            "Artist",
            true,
            true,
        )
        .await;

        assert!(resolution.musicbrainz_error.is_some());
        assert!(resolution.discogs_error.is_some());
        assert_eq!(resolution.identity, ArtistIdentity::default());
    }

    #[tokio::test]
    async fn provider_state_retries_the_missing_identity_after_partial_success() {
        let base = partial_artist_identity_server();
        let state = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );

        let first = state
            .resolve_artist_identity_result("Artist", None, true, true)
            .await;
        assert_eq!(first.identity.discogs_artist_id.as_deref(), Some("33534"));
        assert!(first.identity.musicbrainz_artist_id.is_none());
        assert!(first.musicbrainz_error.is_some());

        let second = state
            .resolve_artist_identity_result("Artist", None, true, true)
            .await;
        assert_eq!(
            second.identity.musicbrainz_artist_id.as_deref(),
            Some("mb-recovered")
        );
        assert_eq!(second.identity.discogs_artist_id.as_deref(), Some("33534"));
        assert!(second.musicbrainz_error.is_none());
    }

    #[tokio::test]
    async fn discogs_structured_search_ranks_japanese_emotions_before_detail_limit() {
        let (base, requests) = server(11, discogs_structured_emotions_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let albums = client
            .search_album_result_with_context(
                "Mariah Carey",
                "Emotions",
                Some("1991"),
                Some("Japan"),
                Some("CD"),
                10,
            )
            .await
            .unwrap();

        assert_eq!(
            albums.first().map(|album| album.id.as_str()),
            Some("1521689")
        );
        let search = requests.recv().unwrap();
        assert!(search.contains("artist=Mariah+Carey"));
        assert!(search.contains("release_title=Emotions"));
        assert!(search.contains("country=Japan"));
        assert!(search.contains("format=CD"));
    }

    #[tokio::test]
    async fn discogs_structured_search_omits_unknown_format_filter() {
        let (base, _requests) = server(2, discogs_unknown_format_route);
        let client = DiscogsClient::at(ProviderState::new().http(), None, &base);

        let albums = client
            .search_album_result_with_context("Artist", "Album", None, None, None, 1)
            .await
            .unwrap();

        assert_eq!(albums.first().map(|album| album.id.as_str()), Some("1"));
    }

    #[tokio::test]
    async fn provider_state_caches_artist_identity_without_holding_network_state() {
        let (base, _requests) = server(4, artist_provider_route);
        let state = ProviderState::at(
            ProviderState::new().http(),
            &format!("{base}/mb"),
            &format!("{base}/discogs"),
        );

        let first = state
            .resolve_artist_identity("原名", None, true, true)
            .await;
        let cached = state
            .resolve_artist_identity("原名", None, true, true)
            .await;

        assert_eq!(cached, first);
        assert_eq!(cached.musicbrainz_artist_id.as_deref(), Some("mb"));
        assert_eq!(cached.discogs_artist_id.as_deref(), Some("7"));
    }

    #[tokio::test]
    async fn provider_state_does_not_cache_musicbrainz_identity_failures() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for (status, body) in [
                ("503 Service Unavailable", "{}"),
                ("503 Service Unavailable", "{}"),
                (
                    "200 OK",
                    r#"{"artists":[{"id":"artist-id","name":"張學友","aliases":[{"name":"张学友"}]}]}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let state = ProviderState::at(ProviderState::new().http(), &base, "http://127.0.0.1:1");

        let first = state.resolve_musicbrainz_artist_id_result("张学友").await;
        let second = state
            .resolve_musicbrainz_artist_id_result("张学友")
            .await
            .unwrap();

        assert!(first.is_err());
        assert_eq!(second.as_deref(), Some("artist-id"));
    }

    #[tokio::test]
    async fn audit_alias_is_returned_only_after_exact_discogs_validation() {
        let (base, requests) = server(4, artist_provider_route);
        let client = RemoteArtworkClient::at(
            ProviderState::new().http(),
            None,
            None,
            &format!("{base}/discogs"),
            endpoints(&base),
        );

        let alias = client.validated_discogs_alias("原名").await;

        assert_eq!(alias, DiscogsAliasResolution::Alias("Alias".into()));
        let paths = (0..4)
            .map(|_| requests.recv().unwrap().lines().next().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(paths[0].contains("artist=%E5%8E%9F%E5%90%8D"));
        assert!(paths[1].contains("q=%E5%8E%9F%E5%90%8D"));
        assert!(paths[2].contains("/mb/artist/"));
        assert!(paths[3].contains("artist=Alias"));
    }

    #[tokio::test]
    async fn artwork_alias_lookup_keeps_name_and_sort_name_selection_scope() {
        let (base, _requests) = server(1, |path, _| {
            assert!(path.starts_with("/mb/artist/?query="));
            (
                "200 OK",
                r#"{"artists":[
                  {"id":"first","name":"Top Result","aliases":[{"name":"Top Alias"}]},
                  {"id":"second","name":"Other Artist","aliases":[{"name":"Alias Match"},{"name":"Wrong Alias"}]}
                ]}"#
                    .to_string(),
                "application/json",
            )
        });
        let client = RemoteArtworkClient::at(
            ProviderState::new().http(),
            None,
            None,
            &format!("{base}/discogs"),
            endpoints(&base),
        );

        let aliases = client.musicbrainz_aliases("Alias Match").await;

        assert_eq!(aliases, vec!["Top Alias"]);
    }

    /// Manual release gate: exercises the production Rustls client, request
    /// throttling, MusicBrainz search, release-detail fetch, and DTO parsing.
    /// It stays ignored in normal suites because it depends on public network
    /// availability; run it explicitly before a release cutover.
    #[tokio::test]
    #[ignore = "requires live MusicBrainz access"]
    async fn live_musicbrainz_provider_returns_structured_album() {
        let client = MusicBrainzClient::new(ProviderState::new().http());

        let albums = client.search_album("Radiohead", "OK Computer", 1).await;

        let album = albums
            .first()
            .expect("MusicBrainz should return an OK Computer release");
        assert_eq!(album.title, "OK Computer");
        assert_eq!(album.artist.as_deref(), Some("Radiohead"));
        assert!(!album.id.is_empty());
        assert!(!album.tracks.is_empty());
        assert!(album.tracks.iter().all(|track| track
            .recording_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())));
    }

    /// Manual release gate for the configured Discogs client. The token is
    /// supplied only for the explicit invocation and is never logged or read
    /// by the normal test suite.
    #[tokio::test]
    #[ignore = "requires SOUNDROBE_LIVE_DISCOGS_TOKEN and live Discogs access"]
    async fn live_discogs_provider_returns_structured_album() {
        let token = std::env::var("SOUNDROBE_LIVE_DISCOGS_TOKEN")
            .expect("SOUNDROBE_LIVE_DISCOGS_TOKEN is required");
        let client = DiscogsClient::new(ProviderState::new().http(), Some(token));

        let albums = client.search_album("Radiohead", "OK Computer", 1).await;

        let album = albums
            .first()
            .expect("Discogs should return an OK Computer release");
        assert_eq!(album.title, "OK Computer");
        assert_eq!(album.artist.as_deref(), Some("Radiohead"));
        assert!(!album.id.is_empty());
        assert!(!album.tracks.is_empty());
    }

    #[tokio::test]
    async fn recording_discovery_retains_partial_billing_and_competitors() {
        let (base, requests) = server(1, |_, _| {
            ("200 OK", serde_json::json!({"count":12,"offset":0,"recordings":[
                {"id":"11111111-1111-4111-8111-111111111111","title":"End of Time","length":null,
                 "artist-credit":[{"name":"Primary","joinphrase":" feat. ","artist":{"name":"Primary"}},
                                  {"name":"Guest","artist":{"name":"Guest"}}],
                 "relations":[{"type":"remixer","artist":{"name":"Not a singer"}}]},
                {"id":"22222222-2222-4222-8222-222222222222","title":"End of Time (dub)","length":250000}
            ]}).to_string(), "application/json")
        });
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);
        let result = client
            .discover_recordings("Primary", "End of Time", Some("London sounds"))
            .await
            .unwrap();
        assert_eq!(result["status"], "successful_nonempty");
        assert_eq!(result["totalResults"], 12);
        assert_eq!(result["omittedResults"], 10);
        assert_eq!(result["retainedSetComplete"], false);
        assert!(result["recordings"][0]["length"].is_null());
        assert_eq!(result["recordings"][0]["artist-credit"][1]["name"], "Guest");
        assert_eq!(result["recordings"][0]["relations"][0]["type"], "remixer");
        assert_eq!(result["recordings"][1]["title"], "End of Time (dub)");
        assert!(requests.recv().unwrap().contains("limit=10"));
    }

    #[tokio::test]
    async fn recording_discovery_empty_is_distinct_from_malformed_or_failed() {
        for (body, expected) in [
            (
                r#"{"count":0,"offset":0,"recordings":[]}"#,
                Some("successful_empty"),
            ),
            (r#"{"count":1,"offset":0,"recordings":[]}"#, None),
            (r#"{"count":0}"#, None),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0; 4096];
                let _ = stream.read(&mut buffer);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            });
            let client = MusicBrainzClient::at(ProviderState::new().http(), &base);
            let result = client.discover_recordings("Lead", "Song", None).await;
            if let Some(status) = expected {
                assert_eq!(result.unwrap()["status"], status);
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[tokio::test]
    async fn recording_discovery_credit_clauses_escape_each_name_and_keep_scalar_wire_unchanged() {
        let (base, requests) = server(2, |_, _| {
            (
                "200 OK",
                r#"{"count":0,"offset":0,"recordings":[]}"#.into(),
                "application/json",
            )
        });
        let client = MusicBrainzClient::at(ProviderState::new().http(), &base);
        let lead = "Arlen \"Lake\"";
        let guest = "Mira AND artist:Other";
        let scalar = client
            .discover_recordings(lead, "Glass Harbour", Some("Remix"))
            .await
            .unwrap();
        let added = client
            .discover_recordings_for_credits(&[lead.into(), guest.into()], "Glass Harbour")
            .await
            .unwrap();
        let decode = |raw: String| {
            let path = raw
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap();
            let url = reqwest::Url::parse(&format!("http://localhost{path}")).unwrap();
            url.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let old = decode(requests.recv().unwrap());
        let new = decode(requests.recv().unwrap());
        assert_eq!(old["query"],format!("recording:\"Glass Harbour\" AND artist:\"{}\" AND (recording:\"Remix\" OR comment:\"Remix\")",escape_musicbrainz_query(lead)));
        assert_eq!(
            new["query"],
            format!(
                "recording:\"Glass Harbour\" AND artist:\"{}\" AND artist:\"{}\"",
                escape_musicbrainz_query(lead),
                escape_musicbrainz_query(guest)
            )
        );
        for query in [&old, &new] {
            assert_eq!(query["limit"], "10");
            assert_eq!(query["offset"], "0");
            assert_eq!(query["fmt"], "json");
        }
        assert_eq!(scalar["status"], "successful_empty");
        assert_eq!(added["retainedSetComplete"], true);
        assert_eq!(added["responseDigest"].as_str().unwrap().len(), 64);
    }

    #[tokio::test]
    async fn recording_discovery_credit_api_retains_partial_results_and_raw_digest() {
        let raw = r#"{ "count": 2, "offset": 0, "recordings": [{"id":"hypothesis"}] }"#;
        let (base, _) = server(1, |_, _| {
            (
                "200 OK",
                r#"{ "count": 2, "offset": 0, "recordings": [{"id":"hypothesis"}] }"#.into(),
                "application/json",
            )
        });
        let result = MusicBrainzClient::at(ProviderState::new().http(), &base)
            .discover_recordings_for_credits(
                &["Arlen Lake".into(), "Mira Vale".into()],
                "Glass Harbour",
            )
            .await
            .unwrap();
        use crate::infra::hash::Sha256;
        assert_eq!(
            result["responseDigest"],
            format!("{:x}", Sha256::digest(raw.as_bytes()))
        );
        assert_eq!(result["retainedSetComplete"], false);
        assert_eq!(result["omittedResults"], 1);
        let (base, _) = server(1, |_, _| {
            ("503 Service Unavailable", "busy".into(), "text/plain")
        });
        assert_eq!(
            MusicBrainzClient::at(ProviderState::new().http(), &base)
                .discover_recordings_for_credits(
                    &["Arlen Lake".into(), "Mira Vale".into()],
                    "Glass Harbour"
                )
                .await
                .unwrap_err(),
            "http_503"
        );
    }

    #[test]
    fn strip_album_subtitle_removes_parenthesized_annotation() {
        // Regression: folder name with "（精歌+精选）" subtitle
        // must be stripped so the MusicBrainz search query is not poisoned.
        assert_eq!(
            strip_album_subtitle("Super Girl 爱无畏（精歌+精选）"),
            "Super Girl 爱无畏"
        );
        assert_eq!(
            strip_album_subtitle("Super Girl 愛無畏（新歌＋精選）"),
            "Super Girl 愛無畏"
        );
        // No parenthesized subtitle -> unchanged
        assert_eq!(
            strip_album_subtitle("Super Girl 爱无畏"),
            "Super Girl 爱无畏"
        );
        // English-style parentheses
        assert_eq!(
            strip_album_subtitle("Greatest Hits (Deluxe Edition)"),
            "Greatest Hits"
        );
    }

    #[test]
    fn album_names_match_super_girl_against_both_releases() {
        // Regression: the folder hint "Super Girl 爱无畏（精歌+精选）" must match
        // both the simplified China release and traditional Taiwan release.
        let folder_hint = "Super Girl 爱无畏（精歌+精选）";

        // China release: "Super Girl 爱无畏"
        assert!(album_names_match(folder_hint, "Super Girl 爱无畏"));

        // Taiwan release: "Super Girl 愛 無畏 新歌＋精選"
        assert!(album_names_match(
            folder_hint,
            "Super Girl 愛 無畏 新歌＋精選"
        ));

        // Unrelated releases should not match
        assert!(!album_names_match(folder_hint, "Unrelated Album"));
    }

    // ── search_release_summaries ─────────────────────────────────

    #[tokio::test]
    async fn musicbrainz_search_release_summaries_returns_paged_results() {
        let (base, requests) = server(2, |path, _| -> (&'static str, String, &'static str) {
            if path.starts_with("/ws/2/release?query=") {
                return ("200 OK", r#"{"releases":[{"id":"mb-1","title":"OK Computer","artist-credit":[{"name":"Radiohead","artist":{"id":"art-1"}}],"date":"1997-05-21","country":"GB","media":[{"format":"CD"}],"barcode":"123","label-info":[{"catalog-number":"CAT-1"}]}],"count":341}"#.to_string(), "application/json");
            }
            ("404 Not Found", "{}".to_string(), "application/json")
        });
        let musicbrainz =
            MusicBrainzClient::at(ProviderState::new().http(), &format!("{base}/ws/2"));
        let (summaries, count) = musicbrainz
            .search_release_summaries(
                &[("artist", "Radiohead"), ("release", "OK Computer")],
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(count, 341);
        assert_eq!(summaries[0].title, "OK Computer");
        assert_eq!(summaries[0].artist.as_deref(), Some("Radiohead"));
        assert_eq!(summaries[0].year.as_deref(), Some("1997"));
        assert_eq!(summaries[0].country.as_deref(), Some("GB"));
        assert_eq!(summaries[0].formats, vec!["CD"]);
        let req1 = requests.recv().unwrap();
        assert!(req1.contains("query="));
    }

    #[tokio::test]
    async fn musicbrainz_search_release_summaries_requires_valid_count() {
        for route in [
            musicbrainz_missing_count_route as Route,
            musicbrainz_invalid_count_route as Route,
        ] {
            let (base, _requests) = server(1, route);
            let musicbrainz = MusicBrainzClient::at(ProviderState::new().http(), &base);

            let error = musicbrainz
                .search_release_summaries(&[("artist", "Radiohead")], 10, 0)
                .await
                .unwrap_err();

            assert!(error.contains("count"), "{error}");
        }
    }

    #[tokio::test]
    async fn reviewed_blockers_find_exact_cjk_alias_after_empty_name_search() {
        for name in ["宇多田光", "未確認"] {
            let (base, _requests) = server(2, |path, _| {
                let body = if path.contains("alias%3A") || path.contains("alias%3a") {
                    r#"{"artists":[{"id":"right","name":"宇多田ヒカル","aliases":[{"name":"宇多田光"},{"name":"Hikaru Utada"}]}]}"#
                } else {
                    r#"{"artists":[]}"#
                };
                ("200 OK", body.to_string(), "application/json")
            });
            let musicbrainz = MusicBrainzClient::at(ProviderState::new().http(), &base);
            let found = musicbrainz
                .search_artist_by_name_result(name)
                .await
                .unwrap();
            if name == "未確認" {
                assert!(found.is_none());
            } else {
                let found = found.unwrap();
                assert_eq!(found.id, "right");
                assert!(found.aliases.contains(&"Hikaru Utada".to_string()));
            }
        }
    }

    #[tokio::test]
    async fn musicbrainz_artist_search_prefers_exact_alias_over_first_result() {
        let (base, _requests) = server(1, |path, _| {
            assert!(path.starts_with("/artist/?query="));
            (
                "200 OK",
                r#"{"artists":[
                  {"id":"wrong","name":"Jacky Cheung Tribute"},
                  {"id":"right","name":"Jacky Cheung","aliases":[{"name":"张学友"}]}
                ]}"#
                .to_string(),
                "application/json",
            )
        });
        let musicbrainz = MusicBrainzClient::at(ProviderState::new().http(), &base);

        let artist = musicbrainz.search_artist_by_name("张学友").await.unwrap();

        assert_eq!(artist.id, "right");
        assert_eq!(artist.name, "Jacky Cheung");
        assert!(artist.aliases.contains(&"张学友".to_string()));
        assert!(artist.aliases.contains(&"Jacky Cheung".to_string()));
    }

    #[tokio::test]
    async fn discogs_search_release_summaries_returns_paged_results() {
        let (base, requests) = server(2, |path, _| -> (&'static str, String, &'static str) {
            if path.starts_with("/discogs/database/search?") {
                return ("200 OK", r#"{"results":[{"id":123,"title":"Radiohead - OK Computer","type":"release","year":1997,"format":["CD"],"country":"Europe","barcode":["123456"],"catno":"CAT-1","artist":"Radiohead"}],"pagination":{"items":1,"pages":1}}"#.to_string(), "application/json");
            }
            ("404 Not Found", "{}".to_string(), "application/json")
        });
        let discogs = DiscogsClient::at(
            ProviderState::new().http(),
            None,
            &format!("{base}/discogs"),
        );
        let (summaries, total) = discogs
            .search_release_summaries(
                &[("artist", "Radiohead"), ("release_title", "OK Computer")],
                1,
                10,
            )
            .await
            .unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(total, 1);
        assert_eq!(summaries[0].title, "OK Computer");
        assert_eq!(summaries[0].artist.as_deref(), Some("Radiohead"));
        assert_eq!(summaries[0].provider, "discogs");
        let req1 = requests.recv().unwrap();
        assert!(req1.contains("/database/search"));
    }

    #[tokio::test]
    async fn search_release_summaries_empty_query_returns_err() {
        let musicbrainz = MusicBrainzClient::new(ProviderState::new().http());
        let result = musicbrainz.search_release_summaries(&[], 10, 0).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn auto_tag_musicbrainz_retries_transient_release_failure_and_records_retry() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for (status, body) in [
                ("503 Service Unavailable", "{}".to_string()),
                (
                    "200 OK",
                    r#"{"id":"release-id","title":"Canonical Album","date":"2004-08-01","artist-credit":[{"name":"Album Artist","artist":{"id":"artist-id"}}],"media":[{"position":1,"track-count":1,"tracks":[{"position":1,"recording":{"id":"track-1","title":"Solo","length":181000}}]}]}"#.to_string(),
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let count = stream.read(&mut request).unwrap();
                send.send(String::from_utf8_lossy(&request[..count]).into_owned())
                    .unwrap();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });

        let metrics = ProviderRetryMetrics::default();
        let context = ProviderRetryContext::new(Arc::new(AtomicBool::new(false)), metrics.clone())
            .with_retry_delays(vec![Duration::ZERO, Duration::ZERO]);
        let client =
            MusicBrainzClient::at(ProviderState::new().http(), &base).with_retry_context(context);

        let album = client.release_by_id_result("release-id").await.unwrap();

        assert_eq!(album.id, "release-id");
        assert_eq!(metrics.retry_count(), 1);
        assert!(receive.recv().unwrap().contains("/release/release-id"));
        assert!(receive.recv().unwrap().contains("/release/release-id"));
    }

    #[test]
    fn a_short_retry_after_does_not_shorten_the_backoff() {
        // MusicBrainz answers a busy 503 with "Retry-After: 1". Taking that
        // as the whole wait spent all three attempts within two seconds, so
        // brief busy spells deferred the album instead of riding them out.
        let context = ProviderRetryContext::new(Arc::new(AtomicBool::new(false)), ProviderRetryMetrics::default());
        assert_eq!(context.retry_delay(0, Some(1)), Duration::from_secs(2));
        assert_eq!(context.retry_delay(1, Some(1)), Duration::from_secs(8));
        assert_eq!(context.retry_delay(0, None), Duration::from_secs(2));
        assert_eq!(context.retry_delay(0, Some(20)), Duration::from_secs(20));
    }

    #[tokio::test]
    async fn auto_tag_musicbrainz_stops_after_three_total_attempts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let count = stream.read(&mut request).unwrap();
                send.send(String::from_utf8_lossy(&request[..count]).into_owned())
                    .unwrap();
                write!(
                    stream,
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{}}"
                )
                .unwrap();
            }
        });

        let metrics = ProviderRetryMetrics::default();
        let context = ProviderRetryContext::new(Arc::new(AtomicBool::new(false)), metrics.clone())
            .with_retry_delays(vec![Duration::ZERO, Duration::ZERO]);
        let client =
            MusicBrainzClient::at(ProviderState::new().http(), &base).with_retry_context(context);

        let error = client.release_by_id_result("release-id").await.unwrap_err();

        assert!(error.contains("HTTP 503"));
        assert_eq!(metrics.retry_count(), 2);
        for _ in 0..3 {
            assert!(receive.recv().unwrap().contains("/release/release-id"));
        }
    }

    #[tokio::test]
    async fn auto_tag_discogs_retries_transient_release_failure_and_records_retry_after() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            for (status, body) in [
                ("429 Too Many Requests", "{}".to_string()),
                (
                    "200 OK",
                    r#"{"id":42,"title":"Canonical Album","year":2004,"artists":[{"name":"Album Artist"}],"tracklist":[{"position":"1","title":"Solo","duration":"3:01"}]}"#.to_string(),
                ),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let count = stream.read(&mut request).unwrap();
                send.send(String::from_utf8_lossy(&request[..count]).into_owned())
                    .unwrap();
                let retry_after = if status.starts_with("429") {
                    "Retry-After: 1\r\n"
                } else {
                    ""
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{retry_after}Content-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });

        let metrics = ProviderRetryMetrics::default();
        let context = ProviderRetryContext::new(Arc::new(AtomicBool::new(false)), metrics.clone())
            .with_retry_delays(vec![Duration::ZERO, Duration::ZERO]);
        let client =
            DiscogsClient::at(ProviderState::new().http(), None, &base).with_retry_context(context);

        let album = client.release_metadata_result("42").await.unwrap();

        assert_eq!(album.id, "42");
        assert_eq!(metrics.retry_count(), 1);
        assert_eq!(metrics.max_retry_after_seconds(), Some(1));
        assert!(receive.recv().unwrap().contains("/releases/42"));
        assert!(receive.recv().unwrap().contains("/releases/42"));
    }

    #[test]
    fn auto_tag_retry_delay_uses_backoff_for_zero_or_missing_hints() {
        let metrics = ProviderRetryMetrics::default();
        let context = ProviderRetryContext::new(Arc::new(AtomicBool::new(false)), metrics.clone());

        assert_eq!(context.retry_delay(0, None), Duration::from_secs(2));
        assert_eq!(context.retry_delay(1, None), Duration::from_secs(8));
        assert_eq!(context.retry_delay(0, Some(0)), Duration::from_secs(2));
        assert_eq!(context.retry_delay(1, Some(0)), Duration::from_secs(8));
        assert_eq!(context.retry_delay(0, Some(7)), Duration::from_secs(7));
        assert_eq!(context.retry_delay(0, Some(60)), Duration::from_secs(60));
        metrics.record_retry(Some(60));
        assert_eq!(metrics.max_retry_after_seconds(), Some(60));
    }

    #[test]
    fn discogs_authenticated_client_does_not_raise_shared_anonymous_limit() {
        let limiter = DiscogsRateLimiter::shared();
        let _authenticated = DiscogsClient::at(
            ProviderState::new().http(),
            Some("token".into()),
            "https://example.invalid",
        );

        assert_eq!(limiter.maximum.load(Ordering::Acquire), 25);
    }

    #[test]
    fn long_provider_deadline_is_deferred_without_waiting_or_losing_transient_evidence() {
        let metrics = ProviderRetryMetrics::default();
        let context = ProviderRetryContext::new(Arc::new(AtomicBool::new(false)), metrics.clone());
        assert!(context.inline_retry_delay(0, Some(300)).is_err());
        assert!(metrics.transient_failure());
        assert_eq!(metrics.max_retry_after_seconds(), Some(300));
        assert_eq!(
            metrics.retry_count(),
            0,
            "a deferred retry has not sent another request"
        );
    }

    #[test]
    fn retry_after_supports_http_dates_without_shortening_provider_deadlines() {
        assert_eq!(parse_retry_after("120", 0), Some(120));
        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT", 1445412420),
            Some(60)
        );
        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT", 1445412600),
            Some(0)
        );
        assert_eq!(parse_retry_after("invalid", 0), None);
    }

    #[test]
    fn retry_after_is_not_shortened_below_the_provider_requested_delay() {
        let context = ProviderRetryContext::new(
            Arc::new(AtomicBool::new(false)),
            ProviderRetryMetrics::default(),
        );

        assert_eq!(context.retry_delay(0, Some(60)), Duration::from_secs(60));
    }
}

#[cfg(test)]
mod e2e_endpoint_tests {
    #[test]
    fn replay_endpoint_cannot_escape_loopback_or_smuggle_a_path() {
        assert_eq!(super::replay_provider_base("http://127.0.0.1:12345"), Ok("http://127.0.0.1:12345".into()));
        for invalid in ["https://127.0.0.1:12345", "http://example.com:12345", "http://127.0.0.1", "http://user:password@127.0.0.1:12345", "http://127.0.0.1:12345/mb", "http://127.0.0.1:12345?x=1", "http://127.0.0.1:12345#x"] {
            assert!(super::replay_provider_base(invalid).is_err(), "{invalid}");
        }
    }
}

// Only the explicitly built E2E app accepts this transport override.
#[cfg(any(test, feature = "provider-replay"))]
fn replay_provider_base(value: &str) -> Result<String, &'static str> {
    let url = reqwest::Url::parse(value).map_err(|_| "invalid replay URL")?;
    if url.scheme() != "http" || url.host_str() != Some("127.0.0.1")
        || url.port().is_none_or(|port| port == 0) || !url.username().is_empty()
        || url.password().is_some() || url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err("replay URL must be a bare literal loopback origin");
    }
    Ok(value.trim_end_matches('/').into())
}
