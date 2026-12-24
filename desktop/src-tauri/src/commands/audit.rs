//! Desktop commands over `soundrobe_lib::commands::audit`.

use crate::state::events::AppEvents;
use soundrobe_lib::commands::audit::{
    apply_audit_fixes_for_album_results, audit_album_with_services, audit_clients,
    audit_specific_albums, discover_album_dirs, emit_audit, finish_audit_run, start_audit,
    AuditAlbumResult, AuditApplyFixesSummary, AuditFinding, AuditRunSummary,
};
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::audit::AuditState;
use soundrobe_lib::state::config::ConfigState;
use soundrobe_lib::state::providers::ProviderState;
use soundrobe_lib::state::write_queue::WriteQueue;
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use tauri::{AppHandle, State};

fn specified_album_paths(
    track_paths: Option<Vec<String>>,
    album_paths: Option<Vec<String>>,
) -> Result<Vec<String>, ApiError> {
    if let Some(track_paths) = track_paths.filter(|paths| !paths.is_empty()) {
        let mut seen = HashSet::new();
        return Ok(track_paths
            .into_iter()
            .filter_map(|path| Path::new(&path).parent().map(Path::to_path_buf))
            .filter(|path| seen.insert(path.clone()))
            .map(|path| path.to_string_lossy().into_owned())
            .collect());
    }
    album_paths
        .filter(|paths| !paths.is_empty())
        .ok_or_else(|| ApiError::Message("No tracks or albums specified for audit".into()))
}

#[tauri::command]
pub async fn audit_run(
    library_path: String,
    app: AppHandle,
    audit: State<'_, AuditState>,
    providers: State<'_, ProviderState>,
    config: State<'_, ConfigState>,
) -> Result<AuditRunSummary, ApiError> {
    let token = start_audit(&audit)?;
    let paths = discover_album_dirs(Path::new(&library_path))
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let (client, remote) = audit_clients(&providers, &config);
    let events = AppEvents(app);
    let emit = |event| emit_audit(&events, event);
    let operation = audit_specific_albums(
        &emit,
        paths,
        client,
        remote,
        config.alias_file_path(),
        &token,
    );
    finish_audit_run(&emit, &audit, token.clone(), operation).await
}

#[tauri::command]
pub async fn audit_run_specified(
    track_paths: Option<Vec<String>>,
    album_paths: Option<Vec<String>>,
    app: AppHandle,
    audit: State<'_, AuditState>,
    providers: State<'_, ProviderState>,
    config: State<'_, ConfigState>,
) -> Result<AuditRunSummary, ApiError> {
    let token = start_audit(&audit)?;
    let paths = match specified_album_paths(track_paths, album_paths) {
        Ok(paths) => paths,
        Err(error) => {
            audit.finish(&token);
            return Err(error);
        }
    };
    let (client, remote) = audit_clients(&providers, &config);
    let events = AppEvents(app);
    let emit = |event| emit_audit(&events, event);
    let operation = audit_specific_albums(
        &emit,
        paths,
        client,
        remote,
        config.alias_file_path(),
        &token,
    );
    finish_audit_run(&emit, &audit, token.clone(), operation).await
}

#[tauri::command]
pub async fn audit_run_album(
    album_path: String,
    providers: State<'_, ProviderState>,
    config: State<'_, ConfigState>,
) -> Result<Vec<AuditFinding>, ApiError> {
    let cancelled = AtomicBool::new(false);
    let (client, remote) = audit_clients(&providers, &config);
    Ok(audit_album_with_services(
        Path::new(&album_path),
        &cancelled,
        client.as_deref(),
        remote.as_deref(),
        &config.alias_file_path(),
    )
    .await)
}

#[tauri::command]
pub async fn audit_apply_fixes(
    album_results: Vec<AuditAlbumResult>,
    queue: State<'_, WriteQueue>,
) -> Result<AuditApplyFixesSummary, ApiError> {
    apply_audit_fixes_for_album_results(&queue, album_results).await
}

#[tauri::command]
pub fn audit_cancel(state: State<'_, AuditState>) {
    state.cancel();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specified_tracks_group_by_parent_in_first_seen_order_and_take_precedence() {
        let paths = specified_album_paths(
            Some(vec![
                "/music/A/one.flac".into(),
                "/music/B/two.flac".into(),
                "/music/A/three.flac".into(),
            ]),
            Some(vec!["/ignored".into()]),
        )
        .unwrap();
        assert_eq!(paths, vec!["/music/A", "/music/B"]);
        assert_eq!(
            specified_album_paths(None, None).unwrap_err().to_string(),
            "No tracks or albums specified for audit"
        );
    }
}
