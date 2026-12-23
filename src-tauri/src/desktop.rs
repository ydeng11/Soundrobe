//! Soundrobe's Tauri 2 desktop runtime.
//!
//! The renderer-neutral `window.api` contract lives in
//! `src/shared/desktop-api.ts`. This crate implements the same
//! surface with Tauri commands (request/response via `invoke`) and Tauri
//! events (the low-frequency `auto-tag:event`, `audit:event`,
//! `assistant:event`, and `debug:log` streams). Structured Rust errors
//! are converted to rejected JavaScript `Error` objects so renderer
//! behavior is unchanged.
//!
//! Crate layout follows the plan's behavioral groups:
//!   - [`state`] — managed state (configuration, task registry, cancellation
//!     tokens, write queue, provider clients, SQLite connections).
//!   - [`commands`] — Tauri commands (library, tracks, directories, covers,
//!     configuration, dataset, tasks, audit, assistant, organizer, conversation).
//!   - [`infra`] — filesystem, SQLite, HTTP, logging, artwork, encoding
//!     conversion, and audio tag I/O.
//!
//! Each slice is ported behind a failing contract test first (TDD); nothing
//! here is wired to the renderer until its parity row is green.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use semver::Version;
use tauri::webview::PageLoadEvent;
use tauri::{Manager, PhysicalPosition, PhysicalSize, RunEvent, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::commands;
use crate::commands::shell::ContextMenuState;
use crate::infra::logging::DebugState;
use crate::state::assistant::{AssistantRuntimeState, AssistantServicesState};
use crate::state::audit::AuditState;
use crate::state::config::ConfigState;
use crate::state::conversation::ConversationState;
use crate::state::providers::ProviderState;
use crate::state::quit_guard::QuitGuard;
use crate::state::sqlite::CacheState;
use crate::state::tasks::TaskRegistry;
use crate::state::updater::UpdaterState;
use crate::state::window_state::{DisplayWorkArea, PositionAction, WindowState};
use crate::state::write_queue::WriteQueue;

#[cfg(target_os = "macos")]
const GUARDED_QUIT_MENU_ID: &str = "app.guarded-quit";

const PROTECTED_OPERATION_QUIT_MESSAGE: &str = concat!(
    "A protected disk operation is in progress (for example, writing tags).\n\n",
    "Quitting now may leave files partially updated. ",
    "Do you want to quit anyway?"
);

const UPDATE_INSTALL_QUIT_MESSAGE: &str =
    "Soundrobe is installing an update and cannot quit until installation finishes.";

#[derive(Debug, PartialEq, Eq)]
enum QuitProtection {
    None,
    ConfirmProtectedOperation,
    BlockUpdateInstall,
}

fn quit_protection(write_active: bool, update_installing: bool) -> QuitProtection {
    if update_installing {
        QuitProtection::BlockUpdateInstall
    } else if write_active {
        QuitProtection::ConfirmProtectedOperation
    } else {
        QuitProtection::None
    }
}

fn is_stable_newer_version(current: &Version, candidate: &Version) -> bool {
    candidate.pre.is_empty() && candidate > current
}

#[cfg(test)]
mod updater_policy_tests {
    use super::{is_stable_newer_version, quit_protection, QuitProtection, Version};

    #[test]
    fn updater_accepts_only_newer_stable_versions() {
        let current = Version::parse("1.2.3").unwrap();
        assert!(is_stable_newer_version(
            &current,
            &Version::parse("1.3.0").unwrap()
        ));
        assert!(!is_stable_newer_version(
            &current,
            &Version::parse("1.3.0-beta.1").unwrap()
        ));
        assert!(!is_stable_newer_version(
            &current,
            &Version::parse("1.2.3").unwrap()
        ));
    }

    #[test]
    fn updater_install_cannot_be_force_quit() {
        assert_eq!(
            quit_protection(true, true),
            QuitProtection::BlockUpdateInstall
        );
        assert_eq!(
            quit_protection(true, false),
            QuitProtection::ConfirmProtectedOperation
        );
        assert_eq!(quit_protection(false, false), QuitProtection::None);
    }
}

#[cfg(target_os = "macos")]
fn is_guarded_quit_menu_event(id: &str) -> bool {
    id == GUARDED_QUIT_MENU_ID
}

#[cfg(target_os = "macos")]
fn guarded_default_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind};

    let menu = Menu::default(app)?;
    let top_level = menu.items()?;
    let app_menu = match top_level.first() {
        Some(MenuItemKind::Submenu(submenu)) => submenu,
        _ => panic!("Tauri macOS default menu must begin with the application submenu"),
    };
    let quit_position = app_menu
        .items()?
        .len()
        .checked_sub(1)
        .expect("Tauri macOS application menu must contain Quit");
    let removed = app_menu
        .remove_at(quit_position)?
        .expect("Tauri macOS application menu must contain Quit");
    assert!(
        matches!(removed, MenuItemKind::Predefined(_)),
        "Tauri macOS application menu must end with predefined Quit"
    );
    let quit = MenuItem::with_id(
        app,
        GUARDED_QUIT_MENU_ID,
        format!("Quit {}", app.package_info().name),
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    app_menu.insert(&quit, quit_position)?;
    Ok(menu)
}

/// Initialise structured logging to stderr and append the same records to the
/// `~/.soundrobe/soundrobe.log`. `SOUNDROBE_LOG` controls the filter without
/// changing the persisted path.
pub fn init_logging() {
    let data_dir = dirs::home_dir().map(|home| crate::state::paths::app_dir(&home));
    init_logging_in(data_dir.as_deref());
}

pub fn init_logging_in(data_dir: Option<&std::path::Path>) {
    crate::infra::logging::init_tracing(data_dir);
}

/// Build and launch the Tauri application. Stays the single entry point for
/// both dev and production builds; recipes drive Vite alongside this.
pub fn run() {
    init_logging();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(
            tauri_plugin_updater::Builder::new()
                .default_version_comparator(|current, release| {
                    is_stable_newer_version(&current, &release.version)
                })
                .build(),
        )
        .on_page_load(|webview, payload| {
            tracing::debug!(
                window = webview.label(),
                event = ?payload.event(),
                "webview page-load event"
            );
            if payload.event() == PageLoadEvent::Started {
                // Page is about to reload (e.g. HMR). Cancel all running
                // operations so Rust does not try to respond to invoke callbacks
                // that the old JS context owned and the new one cannot resolve.
                cancel_pending_operations(webview.window().app_handle());
            }
            if should_reveal_window(webview.label(), payload.event()) {
                if let Err(error) = webview.window().show() {
                    tracing::error!(%error, "failed to reveal main window after page load");
                }
                // Open DevTools automatically in debug/dev builds so the
                // developer can inspect the UI and see frontend console logs.
                #[cfg(debug_assertions)]
                webview.open_devtools();
            }
        });
    #[cfg(target_os = "macos")]
    let builder = builder.menu(guarded_default_menu);
    #[cfg(feature = "wdio")]
    let builder = builder
        .plugin(tauri_plugin_wdio::init())
        .plugin(tauri_plugin_wdio_webdriver::init());

    let app = builder
        .setup(|app| {
            let mut write_concurrency = None;
            let mut write_data_dir = None;
            let mut write_recovery = None;
            // Migrate legacy application data before loading the managed
            // config from ~/.soundrobe/config.yaml + env,
            // mirroring Electron's `initializeAssistantServices(getRawApi
            // Config())` config bootstrapping (the full auto-tag TaskManager
            // port lands in a later slice; config is the first managed state).
            if let Some(home) = dirs::home_dir() {
                let paths = crate::state::paths::AppDataPaths::desktop(home);
                paths
                    .prepare()
                    .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
                let data_dir = paths.data_dir().to_path_buf();
                write_data_dir = Some(data_dir.clone());
                let config = ConfigState::init_in(data_dir.clone());
                let raw_config = config.raw();
                write_concurrency = raw_config.write_concurrency;
                let debug_enabled = raw_config.debug.unwrap_or(false);
                let cache = CacheState::new_in(data_dir.clone());
                let _ = cache.initialize(raw_config.cache_path.as_deref());
                let worker = crate::state::worker::WorkerStore::new_in(data_dir.clone());
                if !worker.initialize() {
                    return Err(std::io::Error::other(
                        "durable worker state could not be initialized",
                    )
                    .into());
                }
                let reviews =
                    commands::auto_tag_review::ReviewStore::new_with_worker(worker.clone())
                        .map_err(|error| std::io::Error::other(error.to_string()))?;
                write_recovery = Some(std::sync::Arc::new(worker.clone()));
                app.manage(worker);
                app.manage(reviews);
                app.manage(DebugState::new_in(data_dir.clone(), debug_enabled));

                // Persistent task state for the assistant harness.
                let task_path = raw_config
                    .cache_path
                    .as_deref()
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| data_dir.join("cache.db"));
                let task_state = crate::state::assistant_task::AssistantTaskState::new(task_path);
                let _ = task_state.initialize();
                app.manage(task_state);

                app.manage(ConversationState::new_in(data_dir));
                app.manage(cache);
                app.manage(config);
            } else {
                // Fallback: manage a default task state even without home.
                let task_state = crate::state::assistant_task::AssistantTaskState::new(
                    std::path::PathBuf::from(".soundrobe/cache.db"),
                );
                let _ = task_state.initialize();
                app.manage(task_state);
                app.manage(commands::auto_tag_review::ReviewStore::default());
            }
            app.manage(AssistantRuntimeState::default());
            app.manage(AssistantServicesState::default());
            app.manage(AuditState::default());
            app.manage(ContextMenuState::default());
            app.manage(ProviderState::default());
            let queue = match write_data_dir {
                Some(path) => WriteQueue::for_profile(&path, write_concurrency)?,
                None => WriteQueue::with_concurrency(write_concurrency),
            };
            let queue = match write_recovery {
                Some(worker) => {
                    queue
                        .reconcile_at_startup(&worker)
                        .map_err(std::io::Error::other)?;
                    queue.with_recovery_worker(worker)?
                }
                None => queue,
            };
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let queue = queue.with_library_authority()?;
            app.manage(queue);
            app.manage(QuitGuard::default());
            app.manage(TaskRegistry::default());
            app.manage(UpdaterState::default());
            // Tauri menu events are global; ContextMenuState scopes recognized
            // IDs to the single active popup so ordinary app/tray menu events
            // cannot resolve a renderer context-menu promise.
            app.on_menu_event(|app, event| {
                let id: &str = event.id().as_ref();
                #[cfg(target_os = "macos")]
                if is_guarded_quit_menu_event(id) {
                    app.exit(0);
                    return;
                }
                commands::shell::handle_context_menu_event(app, id);
            });
            wire_window_lifecycle(app.get_webview_window("main"));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::meta::app_info,
            commands::meta::state_notices,
            commands::configuration::config_get,
            commands::configuration::tag_suggestions,
            commands::configuration::config_set,
            commands::configuration::test_llm_connection,
            commands::shell::dialog_open_folder,
            commands::shell::track_context_menu,
            commands::shell::window_focused,
            commands::directories::directory_list,
            commands::directories::directory_read,
            commands::library::library_list_roots,
            commands::library::library_scan,
            commands::library::album_refresh,
            commands::tracks::album_read,
            commands::tracks::track_extra_tags_read,
            commands::mutations::track_write,
            commands::mutations::tracks_batch_write,
            commands::mutations::track_extra_tags_write,
            commands::mutations::tracks_batch_write_extra_tags,
            commands::mutations::track_rename,
            commands::mutations::file_exists,
            commands::mutations::volume_probe_write,
            commands::mutations::volume_probe_write_real,
            commands::mutations::track_delete_files,
            commands::covers::cover_data_url,
            commands::covers::cover_set,
            commands::covers::cover_remove,
            commands::covers::cover_download,
            commands::covers::cover_download_artist_art,
            commands::organizer::files_sort_by_album,
            commands::debug::debug_subscribe,
            commands::debug::debug_set_mode,
            commands::debug::debug_status,
            commands::debug::debug_toggle,
            commands::dataset::dataset_status,
            commands::tasks::task_progress,
            commands::tasks::task_cancel,
            commands::album_search::album_search_releases,
            commands::album_search::album_resolve_release,
            commands::album_search::album_preview_release_match,
            commands::album_search::album_search_apply_candidate,
            commands::auto_tag::album_auto_tag,
            commands::auto_tag_review::auto_tag_reviews_clear,
            commands::auto_tag_review::auto_tag_reviews_list,
            commands::auto_tag_review::auto_tag_review_get,
            commands::auto_tag_review::auto_tag_review_keep,
            commands::auto_tag_review::auto_tag_review_revert,
            commands::auto_tag_review::auto_tag_review_keep_recovery_file,
            commands::auto_tag_review::auto_tag_review_artwork,
            commands::lyrics::lyrics_fetch,
            commands::lyrics::album_download_lyrics,
            commands::conversation::assistant_init_runtime,
            commands::conversation::assistant_list_sessions,
            commands::conversation::assistant_get_conversation,
            commands::conversation::assistant_get_session,
            commands::conversation::assistant_current_session,
            commands::assistant::assistant_init_services,
            commands::assistant::assistant_send,
            commands::assistant::assistant_cancel,
            commands::assistant::assistant_clear,
            commands::assistant::assistant_apply_actions,
            commands::assistant::assistant_complete_task_actions,
            commands::assistant::assistant_reject_actions,
            commands::assistant::assistant_get_batches,
            commands::audit::audit_run,
            commands::audit::audit_run_specified,
            commands::audit::audit_run_album,
            commands::audit::audit_apply_fixes,
            commands::audit::audit_cancel,
            commands::updater::updater_check,
            commands::updater::updater_install,
        ])
        .build(tauri::generate_context!())
        .expect("error while building the Soundrobe Tauri shell");

    app.run(|app, event| {
        let RunEvent::ExitRequested { api, .. } = event else {
            return;
        };
        let queue = app.state::<WriteQueue>();
        let updater = app.state::<UpdaterState>();
        let guard = app.state::<QuitGuard>();
        match quit_protection(queue.is_active(), updater.is_installing()) {
            QuitProtection::None => {}
            QuitProtection::BlockUpdateInstall => {
                api.prevent_exit();
                if !guard.begin_dialog() {
                    return;
                }
                let prompt_app = app.clone();
                app.dialog()
                    .message(UPDATE_INSTALL_QUIT_MESSAGE)
                    .title("Update Installation in Progress")
                    .kind(MessageDialogKind::Info)
                    .buttons(MessageDialogButtons::Ok)
                    .show(move |_| {
                        prompt_app.state::<QuitGuard>().finish_dialog(false);
                    });
            }
            QuitProtection::ConfirmProtectedOperation => {
                if !guard.should_prompt(true) {
                    return;
                }
                api.prevent_exit();
                if !guard.begin_dialog() {
                    return;
                }

                let prompt_app = app.clone();
                app.dialog()
                    .message(PROTECTED_OPERATION_QUIT_MESSAGE)
                    .title("Disk Operation in Progress")
                    .kind(MessageDialogKind::Warning)
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        "Quit Anyway".to_string(),
                        "Cancel".to_string(),
                    ))
                    .show(move |quit_anyway| {
                        prompt_app.state::<QuitGuard>().finish_dialog(quit_anyway);
                        if quit_anyway {
                            prompt_app.exit(0);
                        }
                    });
            }
        }
    });
}

fn should_reveal_window(label: &str, event: PageLoadEvent) -> bool {
    label == "main" && event == PageLoadEvent::Finished
}

/// Cancel every long-running operation so pending invoke callbacks do not
/// outlive the JS context that registered them. Called when a page reload
/// starts (e.g. dev HMR) to suppress "Couldn't find callback id" warnings.
fn cancel_pending_operations(app: &tauri::AppHandle) {
    app.state::<TaskRegistry>().cancel_all();
    app.state::<AuditState>().cancel();
    app.state::<AssistantRuntimeState>().cancel();
    tracing::debug!("cancelled pending operations on page reload");
}

/// Apply saved startup geometry (with off-screen recovery) and persist
/// `~/.soundrobe/window-state.json` on
/// resize/move/maximize/close. Mirrors `electron/main.ts` createWindow + the
/// debounced savers + save-on-close behavior, using the same file in place.
fn wire_window_lifecycle(window: Option<tauri::WebviewWindow>) {
    let Some(window) = window else { return };

    let displays = window
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| DisplayWorkArea {
            x: m.position().x,
            y: m.position().y,
            width: m.size().width as i32,
            height: m.size().height as i32,
        })
        .collect::<Vec<_>>();

    let saved = dirs::home_dir().and_then(|h| WindowState::load(&WindowState::path(&h)));
    let bounds = WindowState::resolve(saved, &displays);

    // Apply saved size; place/center/leave; honor maximized.
    let _ = window.set_size(PhysicalSize::new(bounds.width, bounds.height));
    match bounds.position {
        PositionAction::SetPosition { x, y } => {
            let _ = window.set_position(PhysicalPosition::new(x, y));
        }
        PositionAction::Center => {
            let _ = window.center();
        }
        PositionAction::LeaveUnspecified => {} // OS places, like Electron's `undefined` x/y.
    }
    if bounds.is_maximized {
        let _ = window.maximize();
    }

    // WebviewWindow is a cheaply cloneable handle to the underlying window, so
    // we hand the event handler its own clone rather than borrowing the one we
    // call `on_window_event` on (which would conflict with the closure's move).
    // `handler_win` is the closure's own clone; maximize/unmaximize raise
    // `Resized` in Tauri, so geometry + `is_maximized` are captured there too.
    let handler_win = window.clone();
    let debounce = Arc::new(AtomicU64::new(0));

    window.on_window_event(move |event| match event {
        // Debounced saver for transient geometry events (Electron's 300ms).
        WindowEvent::Resized(_) | WindowEvent::Moved(_) => {
            let epoch = debounce.fetch_add(1, Ordering::Relaxed) + 1;
            let d = Arc::clone(&debounce);
            let w = handler_win.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                if d.load(Ordering::Relaxed) == epoch {
                    save_window_state(&w);
                }
            });
        }
        WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed => {
            save_window_state(&handler_win);
        }
        _ => {}
    });
}

/// Persist current geometry, mirroring Electron's `saveWindowState` (skip when
/// minimized/destroyed; best-effort on error).
fn save_window_state(window: &tauri::WebviewWindow) {
    let Some(home) = dirs::home_dir() else { return };
    if window.is_minimized().unwrap_or(false) {
        return;
    }
    let pos = window.outer_position().ok();
    let size = window.outer_size().ok();
    let is_maximized = window.is_maximized().unwrap_or(false);
    let (Some(pos), Some(size)) = (pos, size) else {
        return;
    };
    let state = WindowState {
        x: Some(pos.x),
        y: Some(pos.y),
        width: size.width as i32,
        height: size.height as i32,
        is_maximized,
    };
    let _ = WindowState::save(&WindowState::path(&home), &state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveals_only_the_main_window_after_page_load_finishes() {
        assert!(!should_reveal_window("main", PageLoadEvent::Started));
        assert!(!should_reveal_window("settings", PageLoadEvent::Finished));
        assert!(should_reveal_window("main", PageLoadEvent::Finished));
    }

    #[test]
    fn quit_messages_distinguish_forceable_writes_from_update_installation() {
        assert!(PROTECTED_OPERATION_QUIT_MESSAGE.contains("protected disk operation"));
        assert!(PROTECTED_OPERATION_QUIT_MESSAGE.contains("writing tags"));
        assert!(UPDATE_INSTALL_QUIT_MESSAGE.contains("installing an update"));
        assert!(UPDATE_INSTALL_QUIT_MESSAGE.contains("cannot quit"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_guarded_quit_event_does_not_capture_other_menu_actions() {
        assert!(is_guarded_quit_menu_event(GUARDED_QUIT_MENU_ID));
        assert!(!is_guarded_quit_menu_event("app.quit"));
        assert!(!is_guarded_quit_menu_event("context.copy-path"));
    }
}
