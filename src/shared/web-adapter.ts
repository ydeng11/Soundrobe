/**
 * Fetch-backed adapter for the renderer-neutral `DesktopAPI` contract.
 *
 * The browser keeps the same method names and payloads as the Tauri adapter;
 * only the transport changes from `invoke` to JSON POSTs. Native
 * dialogs, menus, and self-updates are intentionally explicit web-runtime
 * errors because those affordances belong to the browser or the container.
 */

import type { DesktopAPI } from "./desktop-api";

export interface WebDesktopApiOptions {
  fetch?: typeof globalThis.fetch;
  baseUrl?: string;
  eventSource?: (url: string) => WebEventSource;
}

export interface WebRequestOptions {
  fetch?: typeof globalThis.fetch;
  baseUrl?: string;
}

export type WebTaskStatus =
  | "running"
  | "completed"
  | "needs_review"
  | "failed"
  | "cancelled";

export interface WebTask {
  taskId: string;
  status: WebTaskStatus;
  progress: number;
  total: number;
  message: string;
  result: unknown;
}

export interface WebEventSource {
  addEventListener: (type: string, listener: (event: WebEventMessage) => void) => void;
  close: () => void;
}

interface WebEventMessage {
  data: string;
  lastEventId?: string;
}

const WEB_EVENT_CHANNELS = [
  "auto-tag:event",
  "tracks:write-event",
  "audit:event",
  "assistant:event",
  "debug:log",
  "soundrobe:replay-gap",
] as const;

function toError(reason: unknown): Error {
  if (reason instanceof Error) return reason;
  if (typeof reason === "string" && reason.length > 0) return new Error(reason);
  if (reason && typeof reason === "object" && "message" in reason) {
    return new Error(String((reason as { message: unknown }).message || reason));
  }
  return new Error(String(reason ?? "Web command failed"));
}

function unsupportedWebAction(action: string): never {
  throw new Error(`${action} is unavailable in the web runtime`);
}

class WebEventBus {
  private source: WebEventSource | null = null;
  private lastEventId: string | null = null;
  private readonly listeners = new Map<string, Set<(payload: unknown) => void>>();

  constructor(
    private readonly url: string,
    private readonly createSource: (url: string) => WebEventSource,
    private readonly channels: readonly string[] = WEB_EVENT_CHANNELS,
  ) {}

  subscribe<T>(channel: string, callback: (payload: T) => void): () => void {
    let channelListeners = this.listeners.get(channel);
    if (!channelListeners) {
      channelListeners = new Set();
      this.listeners.set(channel, channelListeners);
    }
    channelListeners.add(callback as (payload: unknown) => void);
    this.ensureSource();

    return () => {
      channelListeners?.delete(callback as (payload: unknown) => void);
      if (channelListeners?.size === 0) {
        this.listeners.delete(channel);
      }
      if (this.listeners.size === 0) {
        this.source?.close();
        this.source = null;
      }
    };
  }

  private ensureSource(): void {
    if (this.source) return;
    const channels = encodeURIComponent(this.channels.join(","));
    const cursor = this.lastEventId
      ? `&after=${encodeURIComponent(this.lastEventId)}`
      : "";
    this.source = this.createSource(
      `${this.url}/api/v1/events?channels=${channels}${cursor}`,
    );
    for (const channel of this.channels) {
      this.source.addEventListener(channel, (event) => {
        this.lastEventId = event.lastEventId ?? this.lastEventId;
        let payload: unknown;
        try {
          payload = JSON.parse(event.data) as unknown;
        } catch (reason) {
          console.error(`[soundrobe] invalid SSE payload for "${channel}":`, reason);
          return;
        }
        for (const listener of this.listeners.get(channel) ?? []) {
          listener(payload);
        }
      });
    }
    this.source.addEventListener("soundrobe:replay-gap", (event) => {
      this.lastEventId = event.lastEventId ?? this.lastEventId;
      console.error("[soundrobe] SSE replay gap; refresh is required:", event.data);
      const source = this.source;
      this.source = null;
      source?.close();
    });
  }
}

function commandUrl(baseUrl: string, channel: string): string {
  return `${baseUrl}/api/v1/commands/${encodeURIComponent(channel)}`;
}

async function requestJson<T>(
  fetchImpl: typeof globalThis.fetch,
  url: string,
  init: RequestInit,
): Promise<T> {
  let response: Response;
  try {
    response = await fetchImpl(url, init);
  } catch (reason) {
    throw toError(reason);
  }

  const text = await response.text();
  let body: unknown = undefined;
  if (text.length > 0) {
    try {
      body = JSON.parse(text) as unknown;
    } catch {
      body = text;
    }
  }
  if (!response.ok) {
    const message =
      body && typeof body === "object" && "error" in body
        ? String((body as { error: unknown }).error)
        : `Web request failed (${response.status})`;
    throw new Error(message);
  }
  return body as T;
}

async function requestCommand<T>(
  fetchImpl: typeof globalThis.fetch,
  baseUrl: string,
  channel: string,
  payload: Record<string, unknown> = {},
): Promise<T> {
  return requestJson<T>(fetchImpl, commandUrl(baseUrl, channel), {
    method: "POST",
    credentials: "same-origin",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(payload),
  });
}

function webRequestOptions(options: WebRequestOptions): {
  fetchImpl: typeof globalThis.fetch;
  baseUrl: string;
} {
  return {
    fetchImpl: options.fetch ?? globalThis.fetch.bind(globalThis),
    baseUrl: (options.baseUrl ?? "").replace(/\/$/, ""),
  };
}

/** Build the `DesktopAPI` facade backed by the headless HTTP service. */
export function createWebDesktopApi(options: WebDesktopApiOptions = {}): DesktopAPI {
  const fetchImpl = options.fetch ?? globalThis.fetch.bind(globalThis);
  const baseUrl = (options.baseUrl ?? "").replace(/\/$/, "");
  const createSource =
    options.eventSource ??
    ((url: string) => {
      if (typeof globalThis.EventSource !== "function") {
        throw new Error("EventSource is unavailable in the web runtime");
      }
      return new globalThis.EventSource(url) as unknown as WebEventSource;
    });
  const eventBus = new WebEventBus(baseUrl, createSource);
  let debugDisposer: (() => void) | null = null;
  const command = <T>(channel: string, payload?: Record<string, unknown>) =>
    requestCommand<T>(fetchImpl, baseUrl, channel, payload);

  return {
    // App
    appInfo: () => command("app:info"),
    getStateNotices: () => command("state:notices"),
    checkForUpdate: async () => null,
    installUpdate: async () => unsupportedWebAction("installUpdate"),

    // Library
    listLibraryRoots: () => command("library:list-roots"),
    scanLibrary: (dirPath) => command("library:scan", { dirPath }),
    refreshAlbum: (albumPath) => command("album:refresh", { albumPath }),

    // Browser replacements for native dialogs are supplied by the React UI.
    openFolderDialog: async () => unsupportedWebAction("openFolderDialog"),

    // Tracks
    readAlbum: (albumPath) => command("album:read", { albumPath }),
    writeTrack: (path, fields) => command("track:write", { path, fields }),
    writeTracks: (updates) => command("tracks:batch-write", { updates }),
    readExtraTags: (trackPath) => command("track:extra-tags:read", { trackPath }),
    writeExtraTags: (trackPath, tags) =>
      command("track:extra-tags:write", { trackPath, tags }),
    writeExtraTagsBatch: (updates) =>
      command("tracks:batch-write-extra-tags", { updates }),
    renameTrack: (oldPath, newPath) => command("track:rename", { oldPath, newPath }),
    checkFileExists: (filePath) => command("file:exists", { filePath }),
    probeWriteVolume: (filePath) => command("volume:probe-write", { path: filePath }),
    probeWriteVolumeReal: (filePath, patch) =>
      command("volume:probe-write-real", { path: filePath, patchJson: patch }),
    showTrackContextMenu: async () => unsupportedWebAction("showTrackContextMenu"),
    deleteFiles: (filePaths) => command("track:delete-files", { filePaths }),

    // Cover
    getCoverDataUrl: (albumPath, preferredTrackPath) =>
      command("cover:data-url", { albumPath, preferredTrackPath }),
    setCover: (albumPath) => command("cover:set", { albumPath }),
    removeCover: (albumPath) => command("cover:remove", { albumPath }),
    downloadCoverArt: (albumPath) => command("cover:download", { albumPath }),
    downloadArtistArt: (albumPath) =>
      command("cover:download-artist-art", { albumPath }),

    // Directory browser
    listDirectory: (dirPath) => command("directory:list", { dirPath }),
    readDirectory: (dirPath) => command("directory:read", { dirPath }),

    // Lyrics
    fetchLyrics: (trackName, artistName, albumName, duration) =>
      command("lyrics:fetch", { trackName, artistName, albumName, duration }),

    // Config
    getConfig: () => command("config:get"),
    setConfig: (key, value) => command("config:set", { key, value }),
    suggestTagNames: (query) => command("tags:suggest", { query }),

    // Auto-tag
    autoTagAlbum: (albumPath, fieldReview) =>
      command("album:auto-tag", fieldReview ? { albumPath, fieldReview } : { albumPath }),
    // Server-side automatic tagging exposes terminal outcomes through the
    // queue; desktop-only recovery journals remain unavailable in a browser.
    clearAutoTagReviews: async () => unsupportedWebAction("clearAutoTagReviews"),
    listAutoTagReviews: async () => unsupportedWebAction("listAutoTagReviews"),
    getAutoTagReview: async () => unsupportedWebAction("getAutoTagReview"),
    markAutoTagReviewed: async () => unsupportedWebAction("markAutoTagReviewed"),
    revertAutoTagReview: async () => unsupportedWebAction("revertAutoTagReview"),
    keepAutoTagRecoveryFile: async () => unsupportedWebAction("keepAutoTagRecoveryFile"),
    getAutoTagReviewArtwork: async () => unsupportedWebAction("getAutoTagReviewArtwork"),
    downloadAlbumLyrics: (albumPath) =>
      command("album:download-lyrics", { albumPath }),
    onAutoTagEvent: (callback) => eventBus.subscribe("auto-tag:event", callback),
    onTrackWriteEvent: (callback) =>
      eventBus.subscribe("tracks:write-event", callback),
    getTaskProgress: (taskId) => command("task:progress", { taskId }),
    cancelTask: (taskId) => command("task:cancel", { taskId }),
    getDatasetStatus: () => command("dataset:status"),

    // Audit
    runAudit: (libraryPath) => command("audit:run", { libraryPath }),
    runAuditOnTracks: (trackPaths) =>
      command("audit:run-specified", { trackPaths }),
    runAuditOnAlbums: (albumPaths) =>
      command("audit:run-specified", { albumPaths }),
    runAlbumAudit: (albumPath) => command("audit:run-album", { albumPath }),
    applyAuditFixes: (albumResults) =>
      command("audit:apply-fixes", { albumResults }),
    onAuditEvent: (callback) => eventBus.subscribe("audit:event", callback),
    cancelAudit: () => command("audit:cancel"),

    // Assistant
    assistantSend: (input) => command("assistant:send", { input }),
    assistantCancel: () => command("assistant:cancel"),
    assistantClear: () => command("assistant:clear"),
    assistantApplyActions: (actionBatchId) =>
      command("assistant:apply-actions", { actionBatchId }),
    assistantCompleteTaskActions: (actionBatchId, error) =>
      command("assistant:complete-task-actions", {
        actionBatchId,
        error: error ?? null,
      }),
    assistantRejectActions: (actionBatchId) =>
      command("assistant:reject-actions", { actionBatchId }),
    assistantGetBatches: () => command("assistant:get-batches"),
    assistantInitRuntime: () => command("assistant:init-runtime"),
    assistantInitServices: (config) => command("assistant:init-services", { config }),
    testLlmConnection: (apiKey, model, provider, baseUrl) =>
      command("test-llm-connection", { apiKey, model, provider, baseUrl }),
    onAssistantEvent: (callback) => eventBus.subscribe("assistant:event", callback),

    // Debug logs use the shared SSE connection; focus is a browser no-op.
    subscribeDebugLogs: async () => {
      if (debugDisposer) return;
      debugDisposer = eventBus.subscribe("debug:log", (entry) => {
        console.debug("[soundrobe]", entry);
      });
    },
    setDebugMode: (enabled) => command("debug:set-mode", { enabled }),
    onFocus: async () => {},

    // Manual search
    searchReleases: (request) => command("album:search-releases", { request }),
    releaseTrackCount: (provider, releaseId, kind) =>
      command("album:release-track-count", { request: { provider, releaseId, kind } }),
    resolveRelease: (provider, releaseId, kind) =>
      command("album:resolve-release", {
        request: { provider, releaseId, kind },
      }),
    previewReleaseMatch: (request) =>
      command("album:preview-release-match", { request }),
    searchApplyCandidate: (albumPath, candidate, selectedTrackIndices) =>
      command("album:search-apply-candidate", {
        request: { albumPath, candidate, selectedTrackIndices },
      }),

    // Organizer
    sortByAlbum: (sourceDir, options) =>
      command("files:sort-by-album", { sourceDir, options }),

    // Conversation logs
    listSessions: (limit) => command("assistant:list-sessions", { limit }),
    getConversation: (sessionUuidOrNumber) =>
      command("assistant:get-conversation", { sessionUuidOrNumber }),
    getSession: (sessionUuidOrNumber) =>
      command("assistant:get-session", { sessionUuidOrNumber }),
    getCurrentSession: () => command("assistant:current-session"),
  };
}

/* ---------------------------------------------------------------------------
 * Background tagging and monitoring
 *
 * These channels are served by the self-hosted server process, which owns the
 * schedule and the run history. The desktop composition runs its own
 * interactive auto-tag flow and has no scheduler, so these helpers live in the
 * web adapter rather than the shared `DesktopAPI` contract, and the views
 * receive them as injected functions.
 * ------------------------------------------------------------------------- */

/** What the operator can configure about background tagging. */
export interface BackgroundTaggingSettings {
  enabled: boolean;
  /** Crontab expression, `minute hour day month weekday`. */
  schedule: string;
  directories: string[];
  watchEnabled: boolean;
  skipUnchanged: boolean;
}

export type BackgroundRunTrigger = "schedule" | "manual" | "watch";
export type BackgroundRunStatus =
  | "running"
  | "completed"
  | "failed"
  | "cancelled"
  | "skipped";

/**
 * A release's outcome in one run, in the same vocabulary as the survey.
 *
 * The reference product keeps this per file in a database row; here it rides
 * the run history, which is what makes "which release failed, and why"
 * answerable after the run has finished.
 */
export interface AutoTagEvidence {
  completionBasis?: "verified_track_core";
  written?: number;
  providerAttempts?: { provider: string; status: string; diagnostic?: string; retryAfterSeconds?: number }[];
  diagnostics?: Record<string, unknown>[];
  retry?: { attempt?: number; nextAttemptAt?: number; exhausted?: boolean };
  acoustid?: Record<string, unknown>;
}

export interface BackgroundRunItem {
  evidence?: AutoTagEvidence;
  path: string;
  status: ReleaseHealthStatus;
  /** The reason code for a review, or the error for a failure. */
  reason?: string;
  /** Which source supplied the tags, when one did. */
  authority?: string;
}

export interface RunFileCoverage {
  filesConsidered: number;
  filesWritten: number;
  foldersWithWrites: number;
  providerVerifiedCoreTracks: number | null;
  albumVerifiedTracks: number | null;
  editionVerifiedTracks: number | null;
}

export interface BackgroundRun {
  fileCoverage?: RunFileCoverage;
  id: string;
  trigger: BackgroundRunTrigger;
  startedAt: string;
  finishedAt: string | null;
  status: BackgroundRunStatus;
  tagged: number;
  failed: number;
  message: string;
  taskId: string | null;
  /** Per-release outcomes, oldest first. */
  items: BackgroundRunItem[];
  /** Whether `items` is a subset of what the run actually covered. */
  itemsTruncated: boolean;
}

export interface MonitoringStatus extends BackgroundTaggingSettings {
  /** Local wall-clock time of the next scheduled run, or null when disabled. */
  nextRunAt: string | null;
  /** Configured directories that exist, or the mounted library roots. */
  effectiveDirectories: string[];
  running: WebTask[];
  /** Run ledgers without item evidence; see `loadMonitoringRunEvidence`. */
  recentRuns: BackgroundRun[];
}

export type ReleaseHealthStatus =
  | "healthy"
  | "needs_tagging"
  | "unverified"
  | "unlisted"
  | "unreadable"
  | "tagging"
  | "needs_review"
  | "failed"
  | "marked"
  | "existing";

/** The operator's verdict that an album has no catalogue release to match. */
export type ReleaseMark = "unofficial" | "stems";

/** Why an album is filed wrongly in the library; mirrors the Rust `LayoutFinding`. */
export type LayoutFinding =
  | { kind: "artistFolderMisspelt"; folder: string; providerArtist: string }
  | { kind: "compilationInArtistFolder"; folderArtist: string }
  | { kind: "albumArtistConflict"; expected: string; found: string[]; folderRename?: string }
  | { kind: "unplaceablePath" };

export interface FolderMove {
  from: string;
  to: string;
}

/** What a folder fix moves; mirrors the Rust `FolderPlan`. */
export interface FolderPlan {
  moves: FolderMove[];
  /** The album folders that end up somewhere else, by name. */
  albums: string[];
}

export interface MonitoredRelease {
  path: string;
  status: ReleaseHealthStatus;
  /** Why the album needs review, as a worker reason code; absent when unknown. */
  reason?: string;
  /** The specifics behind a layout reason; absent for every other reason. */
  finding?: LayoutFinding;
  /** Set exactly when `status` is `marked`. */
  mark?: ReleaseMark;
  /** An AI proposal the run held below its confidence threshold. */
  proposal?: HeldAiProposal;
}

/** What a held AI proposal would write; approval must name its `runId`. */
export interface HeldAiProposal {
  runId: string;
  confidence: number | null;
  tracks: { file: string | null; title: string | null; artist: string | null; artists: string[] }[];
}

export interface MonitoringReviewAcknowledgement extends MonitoredRelease {
  reviewed: true;
}

export interface MonitoringLog {
  path: string;
  totalLines: number;
  lines: string[];
}

/** Log sources this app actually writes, mirroring the reference's selector. */
export type MonitoringLogSource = "app" | "auto-tag";

export function getBackgroundSettings(
  options: WebRequestOptions = {},
): Promise<BackgroundTaggingSettings> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<BackgroundTaggingSettings>(
    fetchImpl,
    baseUrl,
    "background:get-settings",
  );
}

/**
 * Save a partial change. The service merges it into the stored settings, so an
 * omitted field keeps its current value, and an unparseable crontab is refused
 * with an error instead of leaving background tagging unable to ever run.
 */
export function setBackgroundSettings(
  patch: Partial<BackgroundTaggingSettings>,
  options: WebRequestOptions = {},
): Promise<BackgroundTaggingSettings> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<BackgroundTaggingSettings>(
    fetchImpl,
    baseUrl,
    "background:set-settings",
    patch as Record<string, unknown>,
  );
}

export function listBackgroundRuns(
  options: WebRequestOptions = {},
): Promise<BackgroundRun[]> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<BackgroundRun[]>(fetchImpl, baseUrl, "background:list-runs");
}

/**
 * Start a run now. Rejects with the service's reason when tagging is disabled,
 * already busy, or has no directory to cover.
 */
export function runBackgroundTagging(
  options: WebRequestOptions = {},
): Promise<{ taskId: string }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<{ taskId: string }>(fetchImpl, baseUrl, "background:run-now");
}

/**
 * Re-run the releases a finished run left needing action.
 *
 * Rejects when the named run is unknown, or when it has nothing left to retry -
 * a healthy release is deliberately not re-tagged.
 */
export function retryFailedBackgroundTagging(
  runId?: string,
  options: WebRequestOptions = {},
): Promise<{ taskId: string }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<{ taskId: string }>(
    fetchImpl,
    baseUrl,
    "background:retry-failed",
    runId ? { runId } : {},
  );
}

export function getMonitoringStatus(
  options: WebRequestOptions = {},
): Promise<MonitoringStatus> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<MonitoringStatus>(fetchImpl, baseUrl, "monitoring:status");
}

export async function listMonitoringReleases(
  options: WebRequestOptions = {},
): Promise<{ releases: MonitoredRelease[]; missingFolders: number }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  const result = await requestCommand<{ releases: MonitoredRelease[]; missingFolders?: number }>(
    fetchImpl,
    baseUrl,
    "monitoring:releases",
  );
  // An older server omits the count.
  return { releases: result.releases, missingFolders: result.missingFolders ?? 0 };
}

export function markMonitoringReleaseReviewed(
  albumPath: string,
  options: WebRequestOptions = {},
): Promise<MonitoringReviewAcknowledgement> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<MonitoringReviewAcknowledgement>(
    fetchImpl,
    baseUrl,
    "monitoring:mark-reviewed",
    { albumPath },
  );
}

/**
 * Write the album artist an album's open finding names to all of its tracks.
 * The server refuses any other value.
 */
export function setMonitoringAlbumArtist(
  albumPath: string,
  value: string,
  options: WebRequestOptions = {},
): Promise<{ path: string; tracksWritten: number }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "monitoring:set-album-artist", { albumPath, value });
}

/**
 * Write the AI proposal a run held for review. The server refuses it when the
 * album now waits on a different run's proposal.
 */
export function applyMonitoringAiProposal(
  albumPath: string,
  runId: string,
  options: WebRequestOptions = {},
): Promise<{ path: string; tracksWritten: number }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "monitoring:apply-ai-proposal", { albumPath, runId });
}

/**
 * Queue one album for the next background pass and close its open review.
 * The run raises the review again if the problem is still there.
 */
export function retryMonitoringRelease(
  albumPath: string,
  options: WebRequestOptions = {},
): Promise<{ path: string; status: ReleaseHealthStatus }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "monitoring:retry-release", { albumPath });
}

/** The evidence of an album's latest run; `evidence` is null when none was kept. */
export function loadMonitoringReleaseEvidence(
  albumPath: string,
  options: WebRequestOptions = {},
): Promise<{ path: string; runId: string | null; evidence: AutoTagEvidence | null }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "monitoring:release-evidence", { albumPath });
}

/**
 * The evidence one run kept for one release; `evidence` is null when none was
 * kept. Status leaves evidence out, so a run's ledger reads it on demand.
 */
export function loadMonitoringRunEvidence(
  runId: string,
  albumPath: string,
  options: WebRequestOptions = {},
): Promise<{ evidence: AutoTagEvidence | null }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "monitoring:run-evidence", { runId, albumPath });
}

/** The folders that fixing an album's layout finding would move. Moves nothing. */
export function planMonitoringFolders(
  albumPath: string,
  options: WebRequestOptions = {},
): Promise<FolderPlan> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "monitoring:folder-plan", { albumPath });
}

/** Carry out a plan; the server refuses it when the folders have changed since. */
export function moveMonitoringFolders(
  albumPath: string,
  plan: FolderPlan,
  options: WebRequestOptions = {},
): Promise<{ path: string }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "monitoring:move-folders", { albumPath, plan });
}

/** Mark an album as having no catalogue release, or take the mark off with `null`. */
export function markMonitoringRelease(
  albumPath: string,
  mark: ReleaseMark | null,
  options: WebRequestOptions = {},
): Promise<{ path: string; mark: ReleaseMark | null }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "monitoring:mark-release", { albumPath, mark });
}

/**
 * Move files or folders into the library's trash folder. They are removed for
 * good after the retention period in Settings.
 */
export function deleteToTrash(
  paths: string[],
  options: WebRequestOptions = {},
): Promise<{ trashed: { from: string; to: string }[] }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "library:delete", { paths });
}

/** Create an artist's folder in a library. Resolves to the folder made. */
export function createArtistFolder(
  libraryPath: string,
  name: string,
  options: WebRequestOptions = {},
): Promise<{ path: string }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "library:create-artist", { libraryPath, name });
}

/** Move an album's folder to another artist of its library. Tags are not changed. */
export function moveAlbumToArtist(
  albumPath: string,
  artistPath: string,
  options: WebRequestOptions = {},
): Promise<{ path: string }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand(fetchImpl, baseUrl, "library:move-album", { albumPath, artistPath });
}

export function readMonitoringLog(
  source: MonitoringLogSource,
  lines = 400,
  options: WebRequestOptions = {},
): Promise<MonitoringLog> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<MonitoringLog>(fetchImpl, baseUrl, "monitoring:logs", {
    source,
    lines,
  });
}

/* ---------------------------------------------------------------------------
 * Staging area
 *
 * Raw downloads dropped in the server's staging folder are prepared and
 * imported in the background; anything ambiguous waits for approval. Like the
 * background-tagging helpers above, this is a web-only surface with no
 * `DesktopAPI` counterpart.
 * ------------------------------------------------------------------------- */

export type StagingStatus =
  | "queued"
  | "preparing"
  | "review"
  | "failed"
  | "imported"
  | "duplicate";

/** Why a release waits for a person. */
export type StagingReason =
  | "duplicate-tracklists-differ"
  | "destination-exists"
  | "no-artist"
  | "unparseable-track-list"
  | "password-required"
  | "upgrades-library"
  | "unsupported-input"
  | "ready-to-import"
  | "damaged-audio"
  | "duplicate-tracks"
  | "duplicate-release"
  /** Found on disk after the server lost its list; it must be checked again. */
  | "recovered";

export interface StagingRelease {
  /** Names the release to `staging:approve`. */
  name: string;
  artist: string | null;
  folder: string;
  tracks: number;
  bits: number | null;
  sampleRate: number | null;
  status: StagingStatus;
  reason: StagingReason | null;
  detail: string | null;
  /** Library folder an imported release landed in. */
  destination: string | null;
  /**
   * Where the edition that won over a duplicate went, or, while a duplicate
   * waits, the copy that stays: a library album or another waiting release's
   * `path`.
   */
  kept: string | null;
  canApprove: boolean;
  /** Where the release waits in staging; null once it has left. */
  path: string | null;
}

export interface StagingItem {
  id: string;
  entry: string;
  status: StagingStatus;
  reason: StagingReason | null;
  detail: string | null;
  destination: string | null;
  kept: string | null;
  updatedAt: string;
  canRetry: boolean;
  releases: StagingRelease[];
}

export interface StagingList {
  items: StagingItem[];
  scanning: boolean;
}

export function listStaging(options: WebRequestOptions = {}): Promise<StagingList> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<StagingList>(fetchImpl, baseUrl, "staging:list");
}

/** Scan the staging folder now instead of at the next poll. */
export function prepareStagingNow(
  options: WebRequestOptions = {},
): Promise<{ started: boolean }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<{ started: boolean }>(fetchImpl, baseUrl, "staging:prepare-now");
}

/**
 * Import a release that waits for approval. `folder` names it when the item
 * holds several. Rejects when the destination already exists.
 */
export function approveStaging(
  id: string,
  folder?: string,
  options: WebRequestOptions = {},
): Promise<{ destination: string }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<{ destination: string }>(
    fetchImpl,
    baseUrl,
    "staging:approve",
    folder ? { id, folder } : { id },
  );
}

/** What `staging:remove-copies` did: the files moved aside and where the release stands now. */
export interface StagingCopiesRemoved {
  removed: string[];
  status: StagingStatus;
  reason: StagingReason | null;
  detail: string | null;
  destination: string | null;
  kept: string | null;
}

/**
 * Move the worse copy of each duplicated track of a waiting release aside,
 * then let the server decide the release again. `folder` names it when the
 * item holds several. Rejects when no copy is left to remove.
 */
export function removeStagingCopies(
  id: string,
  folder?: string,
  options: WebRequestOptions = {},
): Promise<StagingCopiesRemoved> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<StagingCopiesRemoved>(
    fetchImpl,
    baseUrl,
    "staging:remove-copies",
    folder ? { id, folder } : { id },
  );
}

/** Where `staging:remove-duplicate`, `keep-both` and `keep-this` left the release. */
export interface StagingResolved {
  status: StagingStatus;
  reason: StagingReason | null;
  detail: string | null;
  destination: string | null;
  kept: string | null;
}

function resolveDuplicate(
  command: "staging:remove-duplicate" | "staging:keep-both" | "staging:keep-this",
  id: string,
  folder: string | undefined,
  options: WebRequestOptions,
): Promise<StagingResolved> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<StagingResolved>(
    fetchImpl,
    baseUrl,
    command,
    folder ? { id, folder } : { id },
  );
}

/**
 * Move a release that waits as a duplicate to `.duplicates`, never deleting
 * it. Rejects when the copy that stays is no longer there.
 */
export function removeStagingDuplicate(
  id: string,
  folder?: string,
  options: WebRequestOptions = {},
): Promise<StagingResolved> {
  return resolveDuplicate("staging:remove-duplicate", id, folder, options);
}

/** The release is a different recording: make it ready to import and stop flagging it against that copy. */
export function keepStagingBoth(
  id: string,
  folder?: string,
  options: WebRequestOptions = {},
): Promise<StagingResolved> {
  return resolveDuplicate("staging:keep-both", id, folder, options);
}

/**
 * Make this release the copy that stays, when the one that stays is another
 * waiting release. Rejects when it is a library album.
 */
export function keepStagingThis(
  id: string,
  folder?: string,
  options: WebRequestOptions = {},
): Promise<StagingResolved> {
  return resolveDuplicate("staging:keep-this", id, folder, options);
}

/**
 * File a release that waits with no artist under the one typed, then let the
 * server decide it again. `folder` names the release when the item holds
 * several. Rejects when the name is empty or no release waits for an artist.
 */
export function setStagingArtist(
  id: string,
  artist: string,
  folder?: string,
  options: WebRequestOptions = {},
): Promise<StagingResolved> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<StagingResolved>(
    fetchImpl,
    baseUrl,
    "staging:set-artist",
    folder ? { id, folder, artist } : { id, artist },
  );
}

/** `password` is typed for one locked archive; the server tries it there only and keeps it nowhere. */
export function retryStaging(
  id: string,
  password?: string,
  options: WebRequestOptions = {},
): Promise<{ queued: boolean }> {
  const { fetchImpl, baseUrl } = webRequestOptions(options);
  return requestCommand<{ queued: boolean }>(
    fetchImpl,
    baseUrl,
    "staging:retry",
    password ? { id, password } : { id },
  );
}

export interface StagingEvent {
  item: StagingItem;
}

/**
 * Follow `staging:event`, pushed on every status change. Opens its own event
 * stream for this one channel and closes it when the returned function runs.
 */
export function subscribeStagingEvents(
  callback: (event: StagingEvent) => void,
  options: WebDesktopApiOptions = {},
): () => void {
  const baseUrl = (options.baseUrl ?? "").replace(/\/$/, "");
  const createSource =
    options.eventSource ??
    ((url: string) => {
      if (typeof globalThis.EventSource !== "function") {
        throw new Error("EventSource is unavailable in the web runtime");
      }
      return new globalThis.EventSource(url) as unknown as WebEventSource;
    });
  return new WebEventBus(baseUrl, createSource, ["staging:event"]).subscribe(
    "staging:event",
    callback,
  );
}
