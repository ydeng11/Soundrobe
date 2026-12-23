//! Managed state for the Tauri shell.
//!
//! Per the plan: configuration, task registry, cancellation tokens, write queue,
//! provider clients, and SQLite connections. Held behind a [`tauri::State`]
//! guard and split so SQLite locks are never held across network requests.
//!
//! Not yet ported — populated per slice.

pub mod paths;

/// Hidden per-library trash folder: move-aside deletes and retention purge.
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod trash;

#[cfg(any(feature = "desktop", feature = "server"))]
pub mod album;
#[cfg(feature = "desktop")]
pub mod assistant;
#[cfg(feature = "desktop")]
pub mod assistant_task;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod audit;
/// Background-tagging settings, schedule evaluation, and run history.
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod background;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod config;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod conversation;
/// In-process crontab evaluation for the background-tagging schedule.
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod cron;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod events;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod library;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod library_authority;
#[cfg(any(feature = "desktop", feature = "server"))]
pub(crate) mod library_layout;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod authority_io;
/// State files that were reset or cannot be used, for the UI to explain.
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod notices;
#[cfg(feature = "server")]
pub mod operation;
#[cfg(any(feature = "desktop", feature = "server"))]
mod provider_title_aliases;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod providers;
#[cfg(feature = "desktop")]
pub mod quit_guard;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod sqlite;
/// Server staging area: prepares dropped downloads and imports them.
#[cfg(feature = "server")]
pub mod staging;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod tag_source;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod tasks;
#[cfg(feature = "desktop")]
pub mod updater;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod worker;
#[cfg(any(feature = "desktop", feature = "server"))]
pub mod write_queue;

/// `~/.soundrobe/window-state.json` persistence + off-screen recovery.
#[cfg(feature = "desktop")]
pub mod window_state;
