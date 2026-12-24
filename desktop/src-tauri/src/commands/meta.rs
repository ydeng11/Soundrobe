//! Build identity + scaffold health-check command.

/// Static build identity returned by [`app_info`]. Mirrors the information the
/// Electron shell exposes implicitly; the renderer can probe it to detect which
/// native runtime backs `window.api` (Electron vs Tauri) during migration.
#[derive(serde::Serialize)]
pub struct AppInfo {
    /// Tauri shell identifier (`com.ihelio.soundrobe`).
    pub identifier: &'static str,
    /// Crate version (kept in lockstep with `package.json`).
    pub version: &'static str,
    /// Native runtime the facade is bound to in this build.
    pub runtime: &'static str,
    /// `true` for the dev shell, `false` for production.
    pub dev: bool,
}

/// The state files this app uses that it could not: `window.api.getStateNotices()`.
/// Only the learned artist names and the settings; background tagging and
/// staging belong to the server.
#[tauri::command]
pub async fn state_notices(
    config: tauri::State<'_, soundrobe_lib::state::config::ConfigState>,
) -> Result<Vec<soundrobe_lib::state::notices::StateNotice>, soundrobe_lib::error::ApiError> {
    let aliases = soundrobe_lib::state::notices::StateNotice::of_aliases(&config.alias_file_path());
    Ok(aliases.into_iter().chain(config.notice()).collect())
}

/// Scaffold health-check: `await window.api.appInfo()` via the adapter, or
/// `invoke("app_info")` directly. No Electron equivalent; this is the one
/// scaffold-only command and is the only command wired until slices land.
#[tauri::command]
pub async fn app_info() -> Result<AppInfo, soundrobe_lib::error::ApiError> {
    Ok(AppInfo {
        identifier: "com.ihelio.soundrobe",
        version: env!("CARGO_PKG_VERSION"),
        runtime: "tauri",
        dev: cfg!(debug_assertions),
    })
}
