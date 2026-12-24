//! Soundrobe's library, metadata and tagging code, and the web service over it.
//!
//! The `server` feature adds the service. The desktop app in
//! `desktop/src-tauri` builds without it and calls the rest, so nothing here
//! may depend on Tauri.

pub mod state;

pub mod commands;
pub mod error;
pub mod infra;
pub mod staging;

#[cfg(feature = "server")]
pub mod server;
