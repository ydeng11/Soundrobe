//! Desktop commands over `soundrobe_lib::commands::album_search`.

use soundrobe_lib::commands::album_search::{
    apply_search_candidate, discogs_token, normalise_page, normalise_page_size,
    release_track_count_inner, resolve_release_inner, search_releases_inner, ApplyCandidateRequest,
    PreviewMatchRequest, PreviewMatchResult, ResolveReleaseRequest, SearchReleasesRequest,
    SearchReleasesResponse,
};
use soundrobe_lib::state::config::ConfigState;
use soundrobe_lib::state::providers::{ProviderAlbum, ProviderState};
use soundrobe_lib::state::write_queue::WriteQueue;
use tauri::State;

/// Lightweight paged release search.
/// Returns summary records only — no per-result track detail fetch.
#[tauri::command]
pub async fn album_search_releases(
    request: SearchReleasesRequest,
    providers: State<'_, ProviderState>,
    config: State<'_, ConfigState>,
) -> Result<SearchReleasesResponse, String> {
    let page = normalise_page(request.page);
    let page_size = normalise_page_size(request.page_size);

    let token = discogs_token(&config);
    search_releases_inner(
        &request.provider,
        request.artist.clone(),
        request.album.clone(),
        request.year.clone(),
        request.country.clone(),
        request.format.clone(),
        request.catalog_number.clone(),
        request.barcode.clone(),
        page,
        page_size,
        &providers,
        token,
    )
    .await
}

/// Read only the provider track count; never run genre or candidate enrichment.
#[tauri::command]
pub async fn album_release_track_count(
    request: ResolveReleaseRequest,
    providers: State<'_, ProviderState>,
    config: State<'_, ConfigState>,
) -> Result<Option<u32>, String> {
    release_track_count_inner(&request, &providers, &config).await
}

/// Resolve a single release by provider + ID, returning full `ProviderAlbum` with tracks.
#[tauri::command]
pub async fn album_resolve_release(
    request: ResolveReleaseRequest,
    providers: State<'_, ProviderState>,
    config: State<'_, ConfigState>,
) -> Result<ProviderAlbum, String> {
    resolve_release_inner(&request, &providers, &config).await
}

/// Apply a user-edited album candidate to the given album directory.
/// Validates the positional track selection, applies the configured
/// Chinese-script conversion, then writes only explicitly selected rows.
#[tauri::command]
pub async fn album_search_apply_candidate(
    request: ApplyCandidateRequest,
    config: State<'_, ConfigState>,
    queue: State<'_, WriteQueue>,
) -> Result<usize, String> {
    apply_search_candidate(&request, &config, &queue)
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn album_preview_release_match(
    request: PreviewMatchRequest,
) -> Result<PreviewMatchResult, String> {
    soundrobe_lib::commands::album_search::album_preview_release_match(request).await
}
