//! What the renderer can ask for, one module per group of `DesktopAPI` calls.
//! The web service and the desktop app each expose these over their own bridge.

// ── Parity owners (slices; wired as they turn green) ────────────────
/// `album:search-releases` / `album:resolve-release` / `album:preview-release-match` / `album:search-apply-candidate`
pub mod album_search;
/// Read-only artist-library inventory and worklist exports.
pub mod artist_inventory;
/// `audit:*` — `electron/handlers/audit.ts`.
pub mod audit;
/// `album:auto-tag` candidate normalization and orchestration.
pub mod auto_tag;
pub(crate) mod auto_tag_acoustid;
/// Why an album waiting for review is filed wrongly in the library layout.
pub(crate) mod auto_tag_layout;
/// Moving a wrongly filed album to where the library layout puts it.
#[cfg(feature = "server")]
pub(crate) mod layout_move;
/// Auto-tag review records and recovery helpers shared by desktop and server
/// tagging flows.
pub mod auto_tag_review;
/// `config:get`/`config:set` (redacted) and LLM connection checks —
/// `electron/handlers/auto-tag.ts`.
pub mod configuration;
/// `cover:*` — `electron/handlers/cover.ts`.
pub mod covers;
/// `dataset:status` — `electron/handlers/dataset.ts`.
pub mod dataset;
/// `library:scan`, `album:refresh` — `electron/handlers/library.ts`.
pub mod library;
/// `lyrics:fetch` and later album lyric download.
pub mod lyrics;
/// Pure, media-safe writer cores; command/queue wiring follows separately.
pub mod mutations;
pub(crate) mod plural_tags;
/// `files:sort-by-album` — `electron/handlers/organizer.ts`.
pub mod organizer;
/// Explicit, source-bound catalog hypotheses; never a tagging decision.
pub mod recording_discovery;
/// Deterministic provider-track alignment used by auto-tag.
mod track_matcher;
/// `album:read`, `track:write`, `tracks:batch-write`, extra-tags, rename, exists.
pub mod tracks;
