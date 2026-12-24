/**
 * Tauri adapter for the renderer-neutral `DesktopAPI` contract.
 *
 * Maps each renderer method to its canonical Tauri command (`<group>:<action>` ->
 * `<group>_<action>`), and the pushed event streams subscribe via `listen`.
 *
 * Structured Rust command errors (see `src-tauri/src/error.rs`) serialize to a
 * display string; `invokeCommand` converts any rejection back into a rejected
 * JavaScript `Error`, preserving the renderer try/catch contract.
 *
 * Request/response commands resolve once the matching Rust command is wired
 * (`generate_handler!`). Until a slice is green, an unregistered command rejects
 * with an `Error` rather than succeeding silently (Rule 11 — fail loud).
 */

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { AppUpdateProgress, DesktopAPI } from "../../../src/shared/desktop-api";

/** Map a desktop API channel to a Tauri command name.
 *
 * Every non-identifier character (`:`, `-`) is normalized to `_` so the
 * resulting name is a valid Rust command (e.g. `tracks:batch-write` ->
 * `tracks_batch_write`, `track:extra-tags:read` -> `track_extra_tags_read`).
 */
function commandForChannel(channel: string): string {
  return channel.replace(/[^A-Za-z0-9_]/g, "_");
}

/** Convert any invoke rejection into a JavaScript `Error` with a stable message. */
function toError(reason: unknown): Error {
  if (reason instanceof Error) return reason;
  if (typeof reason === "string" && reason.length > 0) return new Error(reason);
  if (reason && typeof reason === "object" && "message" in reason) {
    const msg = String((reason as { message: unknown }).message || reason);
    return new Error(msg);
  }
  return new Error(String(reason ?? "Tauri command failed"));
}

/** Invoke a Tauri command, rejecting as a JS `Error` on failure. */
async function invokeCommand<T>(
  channel: string,
  args?: Record<string, unknown>,
): Promise<T> {
  try {
    return (await invoke(commandForChannel(channel), args)) as T;
  } catch (reason) {
    throw toError(reason);
  }
}

/**
 * Subscribe to a pushed Tauri event stream, returning the synchronous disposer
 * the `DesktopAPI` on* methods promise. The returned function is safe to call
 * immediately and asynchronously detaches the listener.
 */
function subscribe<T>(channel: string, callback: (payload: T) => void): () => void {
  // A failed attach never throws out of subscribe (the renderer's on* methods
  // return a plain disposer). But unlike a silent swallow, it is logged so a
  // broken stream is observable in DevTools rather than vanishing.
  const noopUnlisten: UnlistenFn = () => {};
  const unlisten: Promise<UnlistenFn> = listen<T>(channel, (event) =>
    callback(event.payload),
  ).then(
    (fn) => fn,
    (err) => {
      console.error(`[soundrobe] failed to attach Tauri event listener for "${channel}":`, err);
      return noopUnlisten;
    },
  );
  return () => {
    unlisten.then((fn) => fn()).catch(() => {});
  };
}

/** Build the `DesktopAPI` facade backed by Tauri commands and events. */
export function createTauriDesktopApi(): DesktopAPI {
  return {
    // App
    appInfo: () => invokeCommand("app:info"),
    getStateNotices: () => invokeCommand("state:notices"),
    checkForUpdate: () => invokeCommand("updater:check"),
    installUpdate: async (onProgress) => {
      const unlisten = await listen<AppUpdateProgress>(
        "updater:progress",
        (event) => onProgress(event.payload),
      ).catch((reason) => {
        throw toError(reason);
      });
      try {
        await invokeCommand("updater:install");
      } finally {
        unlisten();
      }
    },

    // Library
    listLibraryRoots: () => invokeCommand("library:list-roots"),
    scanLibrary: (dirPath) => invokeCommand("library:scan", { dirPath }),
    refreshAlbum: (albumPath) => invokeCommand("album:refresh", { albumPath }),

    // Dialogs
    openFolderDialog: () => invokeCommand("dialog:open-folder", undefined),

    // Tracks
    readAlbum: (albumPath) => invokeCommand("album:read", { albumPath }),
    writeTrack: (trackPath, fields) =>
      invokeCommand("track:write", { path: trackPath, fields }),
    writeTracks: (updates) => invokeCommand("tracks:batch-write", { updates }),
    readExtraTags: (trackPath) =>
      invokeCommand("track:extra-tags:read", { trackPath }),
    writeExtraTags: (trackPath, tags) =>
      invokeCommand("track:extra-tags:write", { trackPath, tags }),
    writeExtraTagsBatch: (updates) =>
      invokeCommand("tracks:batch-write-extra-tags", { updates }),
    renameTrack: (oldPath, newPath) =>
      invokeCommand("track:rename", { oldPath, newPath }),
    checkFileExists: (filePath) => invokeCommand("file:exists", { filePath }),
    probeWriteVolume: (filePath) => invokeCommand("volume:probe-write", { path: filePath }),
    probeWriteVolumeReal: (filePath, patch) =>
      invokeCommand("volume:probe-write-real", {
        path: filePath,
        patchJson: patch,
      }),

    showTrackContextMenu: (trackPath, labels) =>
      invokeCommand("track:context-menu", { trackPath, labels }),

    deleteFiles: (filePaths) => invokeCommand("track:delete-files", { filePaths }),

    // Cover
    getCoverDataUrl: (albumPath, preferredTrackPath) =>
      invokeCommand("cover:data-url", { albumPath, preferredTrackPath }),
    setCover: (albumPath) => invokeCommand("cover:set", { albumPath }),
    removeCover: (albumPath) => invokeCommand("cover:remove", { albumPath }),
    downloadCoverArt: (albumPath) => invokeCommand("cover:download", { albumPath }),
    downloadArtistArt: (albumPath) =>
      invokeCommand("cover:download-artist-art", { albumPath }),

    // Directory browser
    listDirectory: (dirPath) => invokeCommand("directory:list", { dirPath }),
    readDirectory: (dirPath) => invokeCommand("directory:read", { dirPath }),

    // Lyrics
    fetchLyrics: (trackName, artistName, albumName, duration) =>
      invokeCommand("lyrics:fetch", {
        trackName,
        artistName,
        albumName,
        duration,
      }),

    // Config
    getConfig: () => invokeCommand("config:get", undefined),
    setConfig: (key, value) => invokeCommand("config:set", { key, value }),
    suggestTagNames: (query) => invokeCommand("tags:suggest", { query }),

    // Auto-tag
    clearAutoTagReviews: () => invokeCommand("auto-tag:reviews:clear"),
    listAutoTagReviews: () => invokeCommand("auto-tag:reviews:list"),
    getAutoTagReview: (reviewId) => invokeCommand("auto-tag:review:get", { reviewId }),
    markAutoTagReviewed: (reviewId) => invokeCommand("auto-tag:review:keep", { reviewId }),
    revertAutoTagReview: (reviewId) => invokeCommand("auto-tag:review:revert", { reviewId }),
    keepAutoTagRecoveryFile: (reviewId, path, expectedSha256) =>
      invokeCommand("auto-tag:review:keep-recovery-file", { reviewId, path, expectedSha256 }),
    getAutoTagReviewArtwork: (reviewId, artworkId) => invokeCommand("auto-tag:review:artwork", { reviewId, artworkId }),
    autoTagAlbum: (albumPath, fieldReview) =>
      invokeCommand("album:auto-tag", fieldReview ? { albumPath, fieldReview } : { albumPath }),
    downloadAlbumLyrics: (albumPath) =>
      invokeCommand("album:download-lyrics", { albumPath }),
    onAutoTagEvent: (callback) =>
      subscribe("auto-tag:event", callback),
    onTrackWriteEvent: (callback) =>
      subscribe("tracks:write-event", callback),
    getTaskProgress: (taskId) => invokeCommand("task:progress", { taskId }),
    cancelTask: (taskId) => invokeCommand("task:cancel", { taskId }),
    getDatasetStatus: () => invokeCommand("dataset:status", undefined),

    // Audit
    runAudit: (libraryPath) => invokeCommand("audit:run", { libraryPath }),
    runAuditOnTracks: (trackPaths) =>
      invokeCommand("audit:run-specified", { trackPaths }),
    runAuditOnAlbums: (albumPaths) =>
      invokeCommand("audit:run-specified", { albumPaths }),
    runAlbumAudit: (albumPath) => invokeCommand("audit:run-album", { albumPath }),
    applyAuditFixes: (albumResults) =>
      invokeCommand("audit:apply-fixes", { albumResults }),
    onAuditEvent: (callback) => subscribe("audit:event", callback),
    cancelAudit: () => invokeCommand("audit:cancel", undefined),

    // Assistant
    assistantSend: (input) => invokeCommand("assistant:send", { input }),
    assistantCancel: () => invokeCommand("assistant:cancel", undefined),
    assistantClear: () => invokeCommand("assistant:clear", undefined),
    assistantApplyActions: (actionBatchId) =>
      invokeCommand("assistant:apply-actions", { actionBatchId }),
    assistantCompleteTaskActions: (actionBatchId, error) =>
      invokeCommand("assistant:complete-task-actions", {
        actionBatchId,
        error: error ?? null,
      }),
    assistantRejectActions: (actionBatchId) =>
      invokeCommand("assistant:reject-actions", { actionBatchId }),
    assistantGetBatches: () => invokeCommand("assistant:get-batches", undefined),
    assistantInitRuntime: () =>
      invokeCommand("assistant:init-runtime", undefined),
    assistantInitServices: (config) =>
      invokeCommand("assistant:init-services", { config }),
    testLlmConnection: (apiKey, model, provider, baseUrl) =>
      invokeCommand("test-llm-connection", { apiKey, model, provider, baseUrl }),
    onAssistantEvent: (callback) => subscribe("assistant:event", callback),

    // Debug
    subscribeDebugLogs: () => invokeCommand("debug:subscribe", undefined),
    setDebugMode: (enabled) => invokeCommand("debug:set-mode", { enabled }),

    // Window events
    onFocus: () => invokeCommand("window:focused", undefined),

    // Manual search
    searchReleases: (req) =>
      invokeCommand("album:search-releases", { request: req }),
    releaseTrackCount: (provider, releaseId, kind) =>
      invokeCommand("album:release-track-count", { request: { provider, releaseId, kind } }),
    resolveRelease: (provider, releaseId, kind) =>
      invokeCommand("album:resolve-release", { request: { provider, releaseId, kind } }),
    previewReleaseMatch: (req) =>
      invokeCommand("album:preview-release-match", { request: req }),
    searchApplyCandidate: (albumPath, candidate, selectedTrackIndices) =>
      invokeCommand("album:search-apply-candidate", {
        request: { albumPath, candidate, selectedTrackIndices },
      }),

    // Organizer
    sortByAlbum: (sourceDir, options) =>
      invokeCommand("files:sort-by-album", { sourceDir, options }),

    // Conversation logs
    listSessions: (limit) => invokeCommand("assistant:list-sessions", { limit }),
    getConversation: (sessionUuidOrNumber) =>
      invokeCommand("assistant:get-conversation", { sessionUuidOrNumber }),
    getSession: (sessionUuidOrNumber) =>
      invokeCommand("assistant:get-session", { sessionUuidOrNumber }),
    getCurrentSession: () =>
      invokeCommand("assistant:current-session", undefined),
  };
}
