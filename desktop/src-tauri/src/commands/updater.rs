use crate::state::updater::UpdaterState;
use serde::Serialize;
use soundrobe_lib::error::ApiError;
use soundrobe_lib::state::write_queue::WriteQueue;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_updater::UpdaterExt;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateInfo {
    current_version: String,
    available_version: String,
    date: Option<String>,
    notes: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AppUpdateProgress {
    phase: &'static str,
    downloaded: u64,
    total: Option<u64>,
}

fn updater_enabled(
    debug_build: bool,
    target_os: &str,
    bundle_type_known: bool,
    executable: &Path,
) -> bool {
    if debug_build {
        return false;
    }
    if target_os == "macos" {
        return executable
            .ancestors()
            .any(|path| path.extension().is_some_and(|extension| extension == "app"));
    }
    bundle_type_known
}

fn packaged_production_app() -> bool {
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(_) => return false,
    };
    updater_enabled(
        cfg!(debug_assertions),
        std::env::consts::OS,
        tauri::utils::platform::bundle_type().is_some(),
        &executable,
    )
}

fn update_info(update: &tauri_plugin_updater::Update) -> AppUpdateInfo {
    AppUpdateInfo {
        current_version: update.current_version.clone(),
        available_version: update.version.clone(),
        date: update.date.and_then(|date| {
            date.format(&time::format_description::well_known::Rfc3339)
                .ok()
        }),
        notes: update.body.clone(),
    }
}

async fn coordinate_pending_install<T, F, Fut>(
    state: &crate::state::updater::PendingUpdateState<T>,
    queue: &WriteQueue,
    install: F,
) -> Result<(), String>
where
    T: Clone,
    F: FnOnce(T) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let update = state.begin_install().await.map_err(str::to_owned)?;
    let installation = queue
        .try_run_exclusive_checked(async { install(update).await })
        .await;
    let result = match installation {
        Ok(Some(result)) => result,
        Ok(None) => {
            Err("Cannot install an update while a protected disk operation is active".into())
        }
        Err(error) => Err(format!("Cannot acquire write queue lock: {error}")),
    };
    state.finish_install(result.is_ok()).await;
    result
}

#[tauri::command]
pub async fn updater_check(
    app: AppHandle,
    state: State<'_, UpdaterState>,
) -> Result<Option<AppUpdateInfo>, ApiError> {
    if !packaged_production_app() {
        return Err(ApiError::Message(
            "Update checks are disabled outside packaged production builds".into(),
        ));
    }

    let _check = state.lock_check().await;
    let update = app
        .updater()
        .map_err(|error| ApiError::Message(format!("failed to initialize updater: {error}")))?
        .check()
        .await
        .map_err(|error| ApiError::Message(format!("failed to check for updates: {error}")))?;
    let info = update.as_ref().map(update_info);
    state
        .replace(update)
        .await
        .map_err(|message| ApiError::Message(message.into()))?;
    Ok(info)
}

#[tauri::command]
pub async fn updater_install(
    app: AppHandle,
    state: State<'_, UpdaterState>,
    queue: State<'_, WriteQueue>,
) -> Result<(), ApiError> {
    let progress_app = app.clone();
    let finish_app = app.clone();
    let downloaded = Arc::new(AtomicU64::new(0));
    let total = Arc::new(AtomicU64::new(0));
    let total_known = Arc::new(AtomicBool::new(false));
    let chunk_downloaded = Arc::clone(&downloaded);
    let chunk_total = Arc::clone(&total);
    let chunk_total_known = Arc::clone(&total_known);
    let finish_downloaded = Arc::clone(&downloaded);
    let finish_total = Arc::clone(&total);
    let finish_total_known = Arc::clone(&total_known);

    coordinate_pending_install(state.inner(), queue.inner(), move |update| async move {
        update
            .download_and_install(
                move |chunk_length, content_length| {
                    let current = chunk_downloaded.fetch_add(chunk_length as u64, Ordering::AcqRel)
                        + chunk_length as u64;
                    if let Some(content_length) = content_length {
                        chunk_total.store(content_length, Ordering::Release);
                        chunk_total_known.store(true, Ordering::Release);
                    }
                    let _ = progress_app.emit(
                        "updater:progress",
                        AppUpdateProgress {
                            phase: "downloading",
                            downloaded: current,
                            total: chunk_total_known
                                .load(Ordering::Acquire)
                                .then(|| chunk_total.load(Ordering::Acquire)),
                        },
                    );
                },
                move || {
                    let _ = finish_app.emit(
                        "updater:progress",
                        AppUpdateProgress {
                            phase: "installing",
                            downloaded: finish_downloaded.load(Ordering::Acquire),
                            total: finish_total_known
                                .load(Ordering::Acquire)
                                .then(|| finish_total.load(Ordering::Acquire)),
                        },
                    );
                },
            )
            .await
            .map_err(|error| format!("failed to download or install update: {error}"))
    })
    .await
    .map_err(ApiError::Message)?;

    #[cfg(not(target_os = "windows"))]
    app.restart();

    #[cfg(target_os = "windows")]
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{coordinate_pending_install, updater_enabled};
    use crate::state::updater::PendingUpdateState;
    use soundrobe_lib::state::write_queue::WriteQueue;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn unavailable_queue_preserves_update_and_does_not_invoke_installer() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let queue = WriteQueue::for_profile(&root, None).unwrap();
        std::fs::remove_file(root.join("write-queue.lock")).unwrap();
        let state = PendingUpdateState::default();
        state.replace(Some("v2")).await.unwrap();
        let result = coordinate_pending_install(&state, &queue, |_| {
            panic!("installer must not run without the lock");
            #[allow(unreachable_code)]
            async {
                Ok(())
            }
        })
        .await;
        assert!(result.unwrap_err().contains("write queue lock"));
        assert!(!state.is_installing());
        assert_eq!(state.begin_install().await.unwrap(), "v2");
        state.finish_install(false).await;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn updater_is_disabled_for_all_debug_builds() {
        assert!(!updater_enabled(
            true,
            "linux",
            true,
            Path::new("/opt/Soundrobe/soundrobe")
        ));
    }

    #[test]
    fn updater_requires_an_installed_bundle() {
        assert!(!updater_enabled(
            false,
            "linux",
            false,
            Path::new("/work/target/release/soundrobe")
        ));
        assert!(updater_enabled(
            false,
            "linux",
            true,
            Path::new("/usr/bin/soundrobe")
        ));
        assert!(!updater_enabled(
            false,
            "macos",
            true,
            Path::new("/work/target/release/soundrobe")
        ));
        assert!(updater_enabled(
            false,
            "macos",
            true,
            Path::new("/Applications/Soundrobe.app/Contents/MacOS/soundrobe")
        ));
    }

    /// Intent: the command's install path must consume pending state only
    /// after owning the shared write exclusion and must preserve progress
    /// emitted by the installer operation.
    #[tokio::test]
    async fn coordinated_install_crosses_pending_state_queue_and_progress() {
        let state = PendingUpdateState::default();
        state.replace(Some("v2")).await.unwrap();
        let queue = WriteQueue::default();
        let operation_queue = queue.clone();
        let progress = Arc::new(Mutex::new(Vec::new()));
        let operation_progress = Arc::clone(&progress);

        coordinate_pending_install(&state, &queue, move |update| async move {
            assert_eq!(update, "v2");
            assert!(operation_queue.is_active());
            operation_progress.lock().unwrap().push("downloading");
            operation_progress.lock().unwrap().push("installing");
            Ok(())
        })
        .await
        .unwrap();

        assert_eq!(*progress.lock().unwrap(), ["downloading", "installing"]);
        assert!(!queue.is_active());
        assert!(!state.is_installing());
        assert_eq!(
            state.begin_install().await.unwrap_err(),
            "there is no pending update to install"
        );
    }
}
