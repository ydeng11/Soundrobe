//! Long-lived state: configuration, task registry, cancellation tokens, write
//! queue, provider clients, and SQLite connections, split so SQLite locks are
//! never held across network requests.

pub mod paths;

/// Hidden per-library trash folder: move-aside deletes and retention purge.
pub mod trash;

pub mod album;
pub mod audit;
/// Background-tagging settings, schedule evaluation, and run history.
pub mod background;
pub mod config;
pub mod conversation;
/// In-process crontab evaluation for the background-tagging schedule.
pub mod cron;
pub mod events;
pub mod library;
pub mod library_authority;
pub(crate) mod library_layout;
pub mod authority_io;
/// State files that were reset or cannot be used, for the UI to explain.
pub mod notices;
#[cfg(feature = "server")]
pub mod operation;
mod provider_title_aliases;
pub mod providers;
pub mod sqlite;
/// Server staging area: prepares dropped downloads and imports them.
#[cfg(feature = "server")]
pub mod staging;
pub mod tag_source;
pub mod tasks;
pub mod worker;
pub mod write_queue;
