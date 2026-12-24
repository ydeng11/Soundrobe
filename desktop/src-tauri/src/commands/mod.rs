//! Tauri commands. Those named like a module of `soundrobe_lib::commands` only
//! hand the renderer's request to it; the rest exist for the desktop app alone.

pub mod album_search;
pub mod assistant;
pub(crate) mod assistant_intent;
pub(crate) mod assistant_metadata_tools;
pub(crate) mod assistant_tools;
pub mod audit;
pub mod auto_tag;
pub mod auto_tag_review;
pub mod configuration;
/// `assistant:list-sessions` / `get-conversation` / `get-session` / `current-session`.
pub mod conversation;
pub mod covers;
pub mod dataset;
/// `debug:subscribe` / `debug:set-mode` and renderer log forwarding.
pub mod debug;
/// `directory:list`, `directory:read`.
pub mod directories;
pub mod library;
pub mod lyrics;
/// Build identity and health check.
pub mod meta;
pub mod mutations;
pub mod organizer;
/// Folder dialog, context menu, window activation.
pub mod shell;
/// `task:progress`, `task:cancel`.
pub mod tasks;
pub mod tracks;
/// Signed packaged-app update checks and coordinated installation.
pub mod updater;
