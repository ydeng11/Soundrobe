/**
 * Monitoring for the browser runtime.
 *
 * The reference product's monitoring surfaces are a service-log viewer with
 * selectable sources plus background task state. Soundrobe has no Celery or
 * Redis, so this view maps those sources onto the things this app genuinely
 * writes: its own application log, its verbose auto-tag trace, the scheduler
 * state, and the task registry.
 *
 * Everything rendered here is real backend state — the schedule that will
 * actually fire, the runs that actually happened, and the releases the last
 * survey actually classified. Nothing is inferred in the browser.
 *
 * The navigation and linked counts stay next to the active view on desktop.
 * On narrow screens, the counts are part of Overview.
 */

import React from "react";
import { StateNotices } from "./StateNotices";
import { TechnicalRow } from "./TechnicalRow";
import { albumNameOf } from "./review";
import { RowMenu } from "./RowMenu";
import { confirmTrash } from "./trash";
import { ReleaseReviewDetails, evidenceLines } from "./ReleaseReview";
import { AlbumEditDialog, type AlbumEditDialogProps } from "./AlbumEditDialog";
import {
  BULK_ACTION_LABEL,
  LOG_LEVEL_LABEL,
  LOG_LEVEL_ORDER,
  MARK_LABEL,
  RELEASE_CLASS,
  RELEASE_LABEL,
  RUN_STATUS_CLASS,
  RUN_STATUS_LABEL,
  TRIGGER_LABEL,
  actOnReleases,
  describeBulkOutcome,
  describeCron,
  describeMove,
  describeRunItemReason,
  runEvidenceLines,
  describeRunItems,
  facetCounts,
  filterLog,
  filterReleases,
  formatRunDuration,
  itemsNeedingAction,
  levelCounts,
  parseLog,
  reviewActions,
  reviewGroupCounts,
  relativeTime,
  type BulkReviewAction,
  type LogLevel,
  type ReviewAction,
  type ReviewGroupId,
} from "./monitoring";
import {
  deleteToTrash,
  getMonitoringStatus,
  listMonitoringReleases,
  markMonitoringRelease,
  markMonitoringReleaseReviewed,
  moveMonitoringFolders,
  loadMonitoringReleaseEvidence,
  loadMonitoringRunEvidence,
  planMonitoringFolders,
  readMonitoringLog,
  retryFailedBackgroundTagging,
  retryMonitoringRelease,
  runBackgroundTagging,
  setMonitoringAlbumArtist,
  applyMonitoringAiProposal,
  type AutoTagEvidence,
  type BackgroundRun,
  type FolderPlan,
  type BackgroundRunTrigger,
  type MonitoredRelease,
  type MonitoringLogSource,
  type MonitoringStatus,
  type ReleaseHealthStatus,
  type ReleaseMark,
  type WebTask,
} from "../shared/web-adapter";
import type { MonitoringLog } from "../shared/web-adapter";

function RunSummary({ run }: { run: BackgroundRun }) {
  const coverage = run.fileCoverage;
  return (
    <>
      {run.message || "—"}
      {coverage && (
        <p>
          {coverage.filesWritten}/{coverage.filesConsidered} files written; folders with writes: {coverage.foldersWithWrites}.
          {" "}Files verified by providers — title/artist: {coverage.providerVerifiedCoreTracks ?? "unknown"};
          {" "}album: {coverage.albumVerifiedTracks ?? "unknown"}; edition: {coverage.editionVerifiedTracks ?? "unknown"}.
        </p>
      )}
    </>
  );
}

export interface MonitoringViewProps {
  /** Injected for tests. */
  loadStatus?: () => Promise<MonitoringStatus>;
  loadReleases?: () => Promise<{ releases: MonitoredRelease[]; missingFolders?: number }>;
  readLog?: (source: MonitoringLogSource, lines?: number) => Promise<MonitoringLog>;
  runNow?: () => Promise<{ taskId: string }>;
  /**
   * Re-run the releases a finished run left needing action. Monitoring is where
   * the failures are visible, so it is where they can be acted on.
   */
  retryFailed?: (runId: string) => Promise<{ taskId: string }>;
  /** Acknowledge an AI-written release after the operator has reviewed it. */
  markReviewed?: (path: string) => Promise<unknown>;
  /** Write the album artist a finding names to every track of the album. */
  setAlbumArtist?: (path: string, value: string) => Promise<{ tracksWritten: number }>;
  /** Write the AI proposal a run held for review, as the operator was shown it. */
  applyAiProposal?: (path: string, runId: string) => Promise<{ tracksWritten: number }>;
  /** Queue one album for the next background pass. */
  retryRelease?: (path: string) => Promise<unknown>;
  /** The evidence of an album's latest run, shown in the review details. */
  loadEvidence?: (path: string) => Promise<{ evidence: AutoTagEvidence | null }>;
  /** What fixing an album's folder would move; moves nothing. */
  planFolders?: (path: string) => Promise<FolderPlan>;
  /** Carry out the plan the operator was shown. */
  moveFolders?: (path: string, plan: FolderPlan) => Promise<unknown>;
  /** Mark an album as having no catalogue release; `null` takes the mark off. */
  markRelease?: (path: string, mark: ReleaseMark | null) => Promise<unknown>;
  /** The evidence one run kept for one release, read when it is opened. */
  loadRunEvidence?: (runId: string, path: string) => Promise<{ evidence: AutoTagEvidence | null }>;
  /** Stops a run in progress. */
  cancelTask?: (taskId: string) => Promise<unknown>;
  /** Move an album folder to the library trash. */
  deleteRelease?: (path: string) => Promise<unknown>;
  /**
   * Opens an album in the Workspace. Monitoring's job is to say what needs
   * attention; without this it could only describe the problem.
   */
  onOpenAlbum?: (path: string) => void;
  /** Reads and writes the album the Edit tags dialog opens. Defaults to `window.api`. */
  api?: AlbumEditDialogProps["api"];
  /** Opens the schedule editor. */
  onEditSchedule?: () => void;
  /**
   * Auto refresh interval in place of the operator's stored choice; 0 turns it
   * off. Tests pass it so a render never starts a timer they did not ask for.
   */
  refreshMs?: number;
  /** Countdown tick; 0 disables it (used by tests). */
  tickMs?: number;
}

const REVIEW_ACTION_LABEL: Record<ReviewAction, string> = {
  accept: "Accept",
  retry: "Retry",
  edit: "Edit tags",
  done: "Mark done",
};

/** Edit tags keeps the id the plain Open button had; Mark done keeps the old review id. */
const REVIEW_ACTION_TESTID: Record<ReviewAction, string> = {
  accept: "accept",
  retry: "retry",
  edit: "open",
  done: "review",
};

function albumCount(count: number): string {
  return count === 1 ? "1 album" : `${count} albums`;
}

/** The bulk action as a question's subject and as its confirm button. */
const BULK_PHRASE: Record<BulkReviewAction, (albums: string) => string> = {
  retry: (albums) => `Retry ${albums}`,
  done: (albums) => `Mark ${albums} done`,
  unofficial: (albums) => `Mark ${albums} as unofficial`,
};

/** What the confirm promises; each sentence is what the action's handler really does. */
const BULK_EFFECT: Record<BulkReviewAction, string> = {
  retry:
    "Each album is queued and tagged again at the next background pass. Nothing is written now. Tags may change when it runs.",
  done: "Each review closes and the album leaves this list. No AI suggestion is accepted, no folder is moved and no files change.",
  unofficial:
    "Background tagging leaves each album alone from now on. No files change, and Remove mark takes it off one album later.",
};

type MonitoringTab = "overview" | "releases" | "logs";

const TABS: Array<{ id: MonitoringTab; label: string }> = [
  { id: "overview", label: "Overview" },
  { id: "releases", label: "Releases" },
  { id: "logs", label: "Logs" },
];

/** The operator's auto refresh choice, kept in this browser. */
const AUTO_REFRESH_KEY = "soundrobe.web.monitoring.autoRefreshMs";
const AUTO_REFRESH_OPTIONS: Array<{ value: number; label: string }> = [
  { value: 0, label: "Off" },
  { value: 15_000, label: "Every 15 seconds" },
  { value: 30_000, label: "Every 30 seconds" },
  { value: 60_000, label: "Every minute" },
  { value: 300_000, label: "Every 5 minutes" },
];
const DEFAULT_AUTO_REFRESH_MS = 30_000;

function loadAutoRefreshMs(): number {
  try {
    const stored = window.localStorage.getItem(AUTO_REFRESH_KEY);
    const value = Number(stored);
    return stored !== null && AUTO_REFRESH_OPTIONS.some((option) => option.value === value)
      ? value
      : DEFAULT_AUTO_REFRESH_MS;
  } catch {
    return DEFAULT_AUTO_REFRESH_MS;
  }
}

/** How many release rows are rendered before "Show more". */
const RELEASE_PAGE = 50;
/** Log lines fetched at once. */
const LOG_PAGE = 500;

const LOG_SOURCES: Array<{ value: MonitoringLogSource; label: string }> = [
  { value: "app", label: "Application log" },
  { value: "auto-tag", label: "Auto-tag trace" },
];

/** Local wall-clock rendering of an RFC3339 timestamp from the service. */
function formatStamp(value: string | null): string {
  if (!value) return "—";
  const parsed = new Date(value);
  return Number.isNaN(parsed.getTime()) ? value : parsed.toLocaleString();
}

/** The zone this browser is rendering in, so a schedule's clock is never a guess. */
function browserZone(): string {
  try {
    const parts = new Intl.DateTimeFormat(undefined, { timeZoneName: "short" }).formatToParts(
      new Date(),
    );
    return parts.find((part) => part.type === "timeZoneName")?.value ?? "";
  } catch {
    return "";
  }
}

/**
 * Defaults are module-level constants, never inline expressions here.
 *
 * A default written inline is a *new* function on every render, so any effect
 * that depends on it re-runs forever. Injected props are stable; defaults have
 * to be made stable.
 */
const defaultLoadStatus = () => getMonitoringStatus();
const defaultLoadReleases = () => listMonitoringReleases();
const defaultReadLog = (source: MonitoringLogSource, lines?: number) => readMonitoringLog(source, lines);
const defaultRunNow = () => runBackgroundTagging();
const defaultRetryFailed = (runId: string) => retryFailedBackgroundTagging(runId);
const defaultMarkReviewed = (path: string) => markMonitoringReleaseReviewed(path);
const defaultSetAlbumArtist = (path: string, value: string) => setMonitoringAlbumArtist(path, value);
const defaultApplyAiProposal = (path: string, runId: string) => applyMonitoringAiProposal(path, runId);
const defaultRetryRelease = (path: string) => retryMonitoringRelease(path);
const defaultLoadEvidence = (path: string) => loadMonitoringReleaseEvidence(path);
const defaultPlanFolders = (path: string) => planMonitoringFolders(path);
const defaultMoveFolders = (path: string, plan: FolderPlan) => moveMonitoringFolders(path, plan);
const defaultMarkRelease = (path: string, mark: ReleaseMark | null) =>
  markMonitoringRelease(path, mark);
const defaultLoadRunEvidence = (runId: string, path: string) => loadMonitoringRunEvidence(runId, path);
const defaultCancelTask = (taskId: string) => window.api.cancelTask(taskId);
const defaultDeleteRelease = (path: string) => deleteToTrash([path]);

/** The folders a fix would move, read when the fix is opened. */
function FolderFix({
  path,
  busy,
  planFolders,
  onMove,
}: {
  path: string;
  busy: boolean;
  planFolders: (path: string) => Promise<FolderPlan>;
  onMove: (plan: FolderPlan) => Promise<void>;
}) {
  const [plan, setPlan] = React.useState<FolderPlan | null>(null);
  const [problem, setProblem] = React.useState<string | null>(null);
  // A finished move closes this panel, so a second look only follows a refusal.
  const [refusals, setRefusals] = React.useState(0);
  React.useEffect(() => {
    let current = true;
    planFolders(path).then(
      (loaded) => current && setPlan(loaded),
      (reason) => current && setProblem(reason instanceof Error ? reason.message : String(reason)),
    );
    return () => {
      current = false;
    };
  }, [path, planFolders, refusals]);
  if (problem) {
    return <p className="sr-field__static">The folder cannot be moved: {problem}.</p>;
  }
  if (!plan) return <p className="sr-field__static">Checking which folders would move…</p>;
  const albums = plan.albums.length === 1 ? "1 album" : `${plan.albums.length} albums`;
  return (
    <div>
      <p className="sr-field__static">
        If the folder is wrong, move it. {albums} will move: {plan.albums.join(", ")}. The albums
        waiting because of this folder are then tagged again.
      </p>
      <ul className="sr-release-fixes__moves" data-testid="release-folder-moves">
        {plan.moves.map((move) => (
          <li key={move.from} title={`${move.from} → ${move.to}`}>
            {describeMove(move)}
          </li>
        ))}
      </ul>
      <button
        type="button"
        className="sr-btn sr-btn--primary"
        disabled={busy}
        data-testid="release-move-folders"
        onClick={() => void onMove(plan).then(() => setRefusals((count) => count + 1))}
      >
        Move {albums}
      </button>
    </div>
  );
}

/** The fixes an operator can approve for one album waiting for review. */
function ReleaseFixes({
  release,
  busy,
  planFolders,
  onMoveFolders,
  onSetAlbumArtist,
  onApplyAiProposal,
  onMark,
}: {
  release: MonitoredRelease;
  busy: boolean;
  planFolders: (path: string) => Promise<FolderPlan>;
  onMoveFolders: (plan: FolderPlan) => Promise<void>;
  onSetAlbumArtist: (value: string) => void;
  onApplyAiProposal: (runId: string) => void;
  onMark: (mark: ReleaseMark) => void;
}) {
  const { finding, proposal } = release;
  const movable =
    finding?.kind === "artistFolderMisspelt" ||
    finding?.kind === "compilationInArtistFolder" ||
    (finding?.kind === "albumArtistConflict" && Boolean(finding.folderRename));
  return (
    <div className="sr-release-fixes" data-testid="release-resolve-panel">
      {movable && (
        <FolderFix path={release.path} busy={busy} planFolders={planFolders} onMove={onMoveFolders} />
      )}
      {proposal && (
        <div>
          <p className="sr-field__static">
            No catalogue lists this album. The AI suggested these titles and artists
            {proposal.confidence !== null && <> with {Math.round(proposal.confidence * 100)}% confidence</>},
            too low to write without you. Album, year and IDs stay as they are; the album artist
            follows the lead artist.
          </p>
          <ul className="sr-field__static" data-testid="release-ai-proposal">
            {proposal.tracks.map((track, index) => (
              <li key={index}>
                {track.file ?? `Track ${index + 1}`}: {track.title ?? "(title unchanged)"} —{" "}
                {track.artist ?? "(artist unchanged)"}
              </li>
            ))}
          </ul>
          <button
            type="button"
            className="sr-btn sr-btn--primary"
            disabled={busy}
            data-testid="release-apply-ai-proposal"
            onClick={() => onApplyAiProposal(proposal.runId)}
          >
            Apply AI suggestion
          </button>
        </div>
      )}
      {finding?.kind === "albumArtistConflict" && (
        <div>
          <p className="sr-field__static">
            If the folder is right, replace the album artist “{finding.found.join("”, “")}” with “
            {finding.expected}” on every track in it. The album is then tagged again.
          </p>
          <button
            type="button"
            className="sr-btn sr-btn--primary"
            disabled={busy}
            data-testid="release-set-album-artist"
            onClick={() => onSetAlbumArtist(finding.expected)}
          >
            Set album artist to “{finding.expected}”
          </button>
        </div>
      )}
      <div>
        <p className="sr-field__static">
          If no catalogue lists this album, mark it. Background tagging then leaves it alone until
          the mark is removed. Its files are not changed.
        </p>
        <div className="sr-release-fixes__marks">
          <button
            type="button"
            className="sr-btn"
            disabled={busy}
            data-testid="release-mark-unofficial"
            onClick={() => onMark("unofficial")}
          >
            Mark as unofficial
          </button>
          <button
            type="button"
            className="sr-btn"
            disabled={busy}
            data-testid="release-mark-stems"
            onClick={() => onMark("stems")}
          >
            Mark as stems
          </button>
        </div>
      </div>
    </div>
  );
}

export function MonitoringView({
  loadStatus = defaultLoadStatus,
  loadReleases = defaultLoadReleases,
  readLog = defaultReadLog,
  runNow = defaultRunNow,
  retryFailed = defaultRetryFailed,
  markReviewed = defaultMarkReviewed,
  setAlbumArtist = defaultSetAlbumArtist,
  applyAiProposal = defaultApplyAiProposal,
  retryRelease = defaultRetryRelease,
  loadEvidence = defaultLoadEvidence,
  planFolders = defaultPlanFolders,
  moveFolders = defaultMoveFolders,
  markRelease = defaultMarkRelease,
  loadRunEvidence = defaultLoadRunEvidence,
  cancelTask = defaultCancelTask,
  deleteRelease = defaultDeleteRelease,
  onOpenAlbum,
  api = window.api,
  onEditSchedule,
  refreshMs: refreshMsOverride,
  tickMs = 1000,
}: MonitoringViewProps) {
  const [refreshMs, setRefreshMs] = React.useState(() => refreshMsOverride ?? loadAutoRefreshMs());
  const [editingPath, setEditingPath] = React.useState<string | null>(null);
  const [releaseMenu, setReleaseMenu] = React.useState<{ path: string; x: number; y: number } | null>(null);
  const [status, setStatus] = React.useState<MonitoringStatus | null>(null);
  const [releases, setReleases] = React.useState<MonitoredRelease[]>([]);
  const [missingFolders, setMissingFolders] = React.useState(0);
  const [log, setLog] = React.useState<MonitoringLog | null>(null);
  const [source, setSource] = React.useState<MonitoringLogSource>("app");
  const [error, setError] = React.useState<string | null>(null);
  /** The release whose fixes are open; one at a time, so an approval is never ambiguous. */
  const [resolvingPath, setResolvingPath] = React.useState<string | null>(null);
  const [notice, setNotice] = React.useState<{ message: string; failed?: boolean } | null>(null);
  /** Shown only for the first load and a refresh the operator asked for. */
  const [refreshing, setRefreshing] = React.useState(true);
  const refreshRequest = React.useRef(0);
  const refreshInFlight = React.useRef(false);
  const [logError, setLogError] = React.useState<string | null>(null);
  const [logLoading, setLogLoading] = React.useState(false);
  const logRequest = React.useRef(0);
  const [busy, setBusy] = React.useState(false);
  const [tab, setTab] = React.useState<MonitoringTab>("overview");
  const [verticalTabs, setVerticalTabs] = React.useState(
    () => window.matchMedia?.("(min-width: 901px)").matches ?? false,
  );
  const [releaseFilter, setReleaseFilter] = React.useState<ReleaseHealthStatus | "all">("all");
  const [releaseQuery, setReleaseQuery] = React.useState("");
  const [releaseLimit, setReleaseLimit] = React.useState(RELEASE_PAGE);
  /** Narrows Needs review only; `showReleases` resets it whenever the status changes. */
  const [reviewGroup, setReviewGroup] = React.useState<ReviewGroupId | "all">("all");
  /** The bulk confirm reads the filters live, so it always counts what it would act on. */
  const [confirmingBulk, setConfirmingBulk] = React.useState(false);
  const [bulkProgress, setBulkProgress] = React.useState<{ done: number; total: number } | null>(null);
  const bulkOpener = React.useRef<HTMLButtonElement>(null);
  const bulkConfirm = React.useRef<HTMLButtonElement>(null);
  const allReasons = React.useRef<HTMLButtonElement>(null);
  /**
   * Set when the confirm closes; the opener takes focus back once it is enabled
   * again, or All reasons does when the run emptied the group and the opener went with it.
   */
  const refocusOpener = React.useRef(false);
  const [expandedRun, setExpandedRun] = React.useState<string | null>(null);
  const [logLevel, setLogLevel] = React.useState<LogLevel | "all">("all");
  const [logQuery, setLogQuery] = React.useState("");
  const [lastUpdated, setLastUpdated] = React.useState<Date | null>(null);
  const [clock, setClock] = React.useState(() => new Date());

  React.useEffect(() => {
    const media = window.matchMedia?.("(min-width: 901px)");
    if (!media) return;
    const update = () => setVerticalTabs(media.matches);
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  }, []);

  /** A quiet refresh is an automatic one: it updates the data and nothing else. */
  const refresh = React.useCallback(async ({ quiet = false }: { quiet?: boolean } = {}) => {
    const request = ++refreshRequest.current;
    refreshInFlight.current = true;
    if (!quiet) setRefreshing(true);
    try {
      const [next, monitored] = await Promise.all([loadStatus(), loadReleases()]);
      if (request !== refreshRequest.current) return;
      setStatus(next);
      setReleases(monitored.releases);
      setMissingFolders(monitored.missingFolders ?? 0);
      setError(null);
      setLastUpdated(new Date());
    } catch (reason) {
      if (request === refreshRequest.current) {
        setError(reason instanceof Error ? reason.message : String(reason));
      }
    } finally {
      if (request === refreshRequest.current) {
        refreshInFlight.current = false;
        setRefreshing(false);
      }
    }
  }, [loadStatus, loadReleases]);

  React.useEffect(() => {
    void refresh();
  }, [refresh]);

  /** Poll only while the tab is actually being looked at. */
  const tabIsHidden = React.useCallback(
    () => typeof document !== "undefined" && document.visibilityState === "hidden",
    [],
  );

  React.useEffect(() => {
    if (refreshMs <= 0) return undefined;
    const timer = window.setInterval(() => {
      if (tabIsHidden() || refreshInFlight.current) return;
      void refresh({ quiet: true });
    }, refreshMs);
    return () => window.clearInterval(timer);
  }, [refresh, refreshMs, tabIsHidden]);

  /** Drives the countdown words; without it "in 45s" would sit frozen. */
  React.useEffect(() => {
    if (tickMs <= 0) return undefined;
    const timer = window.setInterval(() => setClock(new Date()), tickMs);
    return () => window.clearInterval(timer);
  }, [tickMs]);

  const loadLog = React.useCallback(
    async (nextSource: MonitoringLogSource, lines: number, quiet = false) => {
      const request = ++logRequest.current;
      if (!quiet) {
        setLogLoading(true);
        setLogError(null);
      }
      try {
        const next = await readLog(nextSource, lines);
        if (request === logRequest.current) setLog(next);
      } catch (reason) {
        if (request === logRequest.current) {
          const message = reason instanceof Error ? reason.message : String(reason);
          // This is the service's 404 for a trace that has never been created.
          if (message === "no auto-tag log yet") setLog(null);
          else setLogError(message);
        }
      } finally {
        if (request === logRequest.current) setLogLoading(false);
      }
    },
    [readLog],
  );

  React.useEffect(() => {
    setLog(null);
    void loadLog(source, LOG_PAGE);
  }, [loadLog, source]);

  /**
   * Keep the log live. It used to be read once per source change, so a run in
   * progress never updated the very output you opened the page to watch.
   */
  const logLive = tab === "logs" && refreshMs > 0 && logLevel === "all" && logQuery === "";
  React.useEffect(() => {
    if (!logLive) return undefined;
    const timer = window.setInterval(() => {
      if (tabIsHidden()) return;
      void loadLog(source, LOG_PAGE, true);
    }, refreshMs);
    return () => window.clearInterval(timer);
  }, [loadLog, source, logLive, refreshMs, tabIsHidden]);

  const handleRunNow = React.useCallback(async () => {
    setBusy(true);
    setNotice(null);
    try {
      const { taskId } = await runNow();
      setNotice({ message: `Background tagging started (${taskId}).` });
      await refresh();
    } catch (reason) {
      // A refused start (disabled, busy, nothing to cover) is reported verbatim.
      setNotice({ message: reason instanceof Error ? reason.message : String(reason), failed: true });
    } finally {
      setBusy(false);
    }
  }, [refresh, runNow]);

  const handleCancel = React.useCallback(
    async (taskId: string) => {
      setBusy(true);
      setNotice(null);
      try {
        await cancelTask(taskId);
        setNotice({ message: "Tagging cancelled. Albums already written keep their tags." });
        await refresh();
      } catch (reason) {
        setNotice({ message: reason instanceof Error ? reason.message : String(reason), failed: true });
      } finally {
        setBusy(false);
      }
    },
    [cancelTask, refresh],
  );

  const handleAutoRefresh = (value: number) => {
    setRefreshMs(value);
    try {
      window.localStorage.setItem(AUTO_REFRESH_KEY, String(value));
    } catch {
      // A browser that refuses storage still honours the choice for this visit.
    }
  };

  const handleRetryFailed = React.useCallback(
    async (runId: string) => {
      setBusy(true);
      setNotice(null);
      try {
        const { taskId } = await retryFailed(runId);
        setNotice({ message: `Retrying the releases that failed (${taskId}).` });
        await refresh();
      } catch (reason) {
        setNotice({ message: reason instanceof Error ? reason.message : String(reason), failed: true });
      } finally {
        setBusy(false);
      }
    },
    [refresh, retryFailed],
  );

  const handleMarkReviewed = React.useCallback(
    async (path: string) => {
      setBusy(true);
      setNotice(null);
      try {
        await markReviewed(path);
        setNotice({ message: `Review acknowledged for ${albumNameOf(path)}.` });
        await refresh();
      } catch (reason) {
        setNotice({ message: reason instanceof Error ? reason.message : String(reason), failed: true });
      } finally {
        setBusy(false);
      }
    },
    [markReviewed, refresh],
  );

  const handleDeleteRelease = React.useCallback(
    async (path: string) => {
      if (!confirmTrash(`the album “${albumNameOf(path)}”`)) return;
      setBusy(true);
      setNotice(null);
      try {
        await deleteRelease(path);
        setResolvingPath((open) => (open === path ? null : open));
        setNotice({ message: `Moved ${albumNameOf(path)} to the library trash.` });
        await refresh();
      } catch (reason) {
        setNotice({ message: reason instanceof Error ? reason.message : String(reason), failed: true });
      } finally {
        setBusy(false);
      }
    },
    [deleteRelease, refresh],
  );

  const closeReleaseMenu = (returnFocus: boolean) => {
    const path = releaseMenu?.path;
    setReleaseMenu(null);
    if (returnFocus && path) {
      [...document.querySelectorAll<HTMLElement>("tr[data-release-path]")]
        .find((row) => row.dataset.releasePath === path)
        ?.focus();
    }
  };

  const resolveRelease = React.useCallback(
    async (action: () => Promise<string>) => {
      setBusy(true);
      setNotice(null);
      try {
        const message = await action();
        setResolvingPath(null);
        setNotice({ message });
        await refresh();
      } catch (reason) {
        setNotice({ message: reason instanceof Error ? reason.message : String(reason), failed: true });
      } finally {
        setBusy(false);
      }
    },
    [refresh],
  );

  const handleSetAlbumArtist = (path: string, value: string) =>
    resolveRelease(async () => {
      const { tracksWritten } = await setAlbumArtist(path, value);
      const tracks = tracksWritten === 1 ? "1 track" : `${tracksWritten} tracks`;
      return `Album artist set to “${value}” on ${tracks} of ${albumNameOf(path)}; it will be tagged again.`;
    });

  const handleApplyAiProposal = (path: string, runId: string) =>
    resolveRelease(async () => {
      const { tracksWritten } = await applyAiProposal(path, runId);
      const tracks = tracksWritten === 1 ? "1 track" : `${tracksWritten} tracks`;
      return `AI suggestion written to ${tracks} of ${albumNameOf(path)}; its review is closed.`;
    });

  const handleRetryRelease = (path: string) =>
    resolveRelease(async () => {
      await retryRelease(path);
      evidenceCache.current.delete(path);
      return `${albumNameOf(path)} is queued and will be tagged again at the next background pass.`;
    });

  /** The last run's evidence, fetched once per album and kept until it is retried. */
  const evidenceCache = React.useRef(new Map<string, Promise<string[]>>());
  const loadEvidenceLines = React.useCallback(
    (release: MonitoredRelease) => {
      const cached = evidenceCache.current.get(release.path);
      if (cached) return cached;
      const lines = loadEvidence(release.path).then(({ evidence }) => evidenceLines(release, evidence));
      lines.catch(() => evidenceCache.current.delete(release.path));
      evidenceCache.current.set(release.path, lines);
      return lines;
    },
    [loadEvidence],
  );

  const handleAccept = (release: MonitoredRelease) => {
    if (release.proposal) void handleApplyAiProposal(release.path, release.proposal.runId);
    else setResolvingPath(release.path);
  };

  const handleMoveFolders = (path: string, plan: FolderPlan) =>
    resolveRelease(async () => {
      await moveFolders(path, plan);
      const [first, ...others] = plan.moves;
      const moved = others.length
        ? `${plan.moves.length} albums to ${albumNameOf(first.to.slice(0, first.to.lastIndexOf("/")))}`
        : describeMove(first);
      return `Moved ${moved}; albums waiting because of the old folder will be tagged again.`;
    });

  const handleMarkRelease = (path: string, mark: ReleaseMark | null) =>
    resolveRelease(async () => {
      await markRelease(path, mark);
      return mark
        ? `${albumNameOf(path)} marked as ${MARK_LABEL[mark].toLowerCase()}; background tagging will leave it alone.`
        : `Mark removed from ${albumNameOf(path)}.`;
    });

  /** One group's bulk action on every album the filters match, paged out or not. */
  const handleBulk = async (action: BulkReviewAction, paths: string[]) => {
    refocusOpener.current = true;
    setConfirmingBulk(false);
    setBusy(true);
    setNotice(null);
    setBulkProgress({ done: 0, total: paths.length });
    const act = {
      retry: retryRelease,
      done: markReviewed,
      unofficial: (path: string) => markRelease(path, "unofficial"),
    }[action];
    try {
      const outcome = await actOnReleases(paths, async (path) => {
        try {
          await act(path);
        } finally {
          setBulkProgress((progress) => progress && { ...progress, done: progress.done + 1 });
        }
      });
      if (action === "retry") outcome.succeeded.forEach((path) => evidenceCache.current.delete(path));
      setNotice({ message: describeBulkOutcome(action, outcome), failed: outcome.failed.length > 0 });
      await refresh();
    } finally {
      setBulkProgress(null);
      setBusy(false);
    }
  };

  const runs = status?.recentRuns ?? [];
  const running = status?.running ?? [];
  const facets = React.useMemo(() => facetCounts(releases), [releases]);
  const facetTotal = releases.length;

  const groupCounts = React.useMemo(() => reviewGroupCounts(releases), [releases]);
  const chosenGroup = groupCounts.find(({ group }) => group.id === reviewGroup)?.group ?? null;
  const shownReleases = React.useMemo(
    () => filterReleases(releases, releaseFilter, releaseQuery, reviewGroup),
    [releases, releaseFilter, releaseQuery, reviewGroup],
  );
  const visibleReleases = shownReleases.slice(0, releaseLimit);
  const releaseActions = Boolean(
    onOpenAlbum ||
      visibleReleases.some(
        (release) => release.status === "needs_review" || release.status === "marked",
      ),
  );

  const parsedLog = React.useMemo(() => parseLog(log?.lines ?? []), [log]);
  const counts = React.useMemo(() => levelCounts(parsedLog), [parsedLog]);
  const shownLog = React.useMemo(
    () => filterLog(parsedLog, logLevel, logQuery),
    [parsedLog, logLevel, logQuery],
  );
  const filtersActive = releaseFilter !== "all" || releaseQuery.trim() !== "";
  const zone = React.useMemo(browserZone, []);

  /**
   * The one way the list changes what it is narrowed to. A reason group only
   * exists inside Needs review, so any other status starts at all reasons.
   */
  const showReleases = (next: ReleaseHealthStatus | "all", group: ReviewGroupId | "all" = "all") => {
    setReleaseFilter(next);
    setReviewGroup(group);
    setReleaseLimit(RELEASE_PAGE);
    setConfirmingBulk(false);
  };

  // A refresh that empties the chosen group drops it, rather than leaving an
  // invisible filter that would narrow the list again if the group came back.
  // A question about zero albums has nothing behind it, so a search that
  // empties the list withdraws it.
  if (confirmingBulk && shownReleases.length === 0) setConfirmingBulk(false);

  React.useEffect(() => {
    if (reviewGroup !== "all" && !chosenGroup) {
      setReviewGroup("all");
      setConfirmingBulk(false);
    }
  }, [reviewGroup, chosenGroup]);

  React.useEffect(() => {
    if (confirmingBulk) bulkConfirm.current?.focus();
    else if (refocusOpener.current && !busy) {
      refocusOpener.current = false;
      (bulkOpener.current ?? allReasons.current)?.focus();
    }
  }, [confirmingBulk, busy]);

  const cancelBulk = () => {
    refocusOpener.current = true;
    setConfirmingBulk(false);
  };

  const hiddenMatches = shownReleases.length - visibleReleases.length;
  const bulkPhrase = chosenGroup && BULK_PHRASE[chosenGroup.bulk](albumCount(shownReleases.length));

  /** A tile that opens the list it counts. */
  const openFacet = (status: ReleaseHealthStatus) => {
    showReleases(status);
    setReleaseQuery("");
    setTab("releases");
  };

  const scheduleWords = status ? describeCron(status.schedule) : null;

  return (
    <div className="sr-pane sr-monitoring" data-testid="monitoring" data-view={tab}>
      <div className="sr-toolbar sr-page-header">
        <div className="sr-page-heading">
          <h1 className="sr-section__title">Monitoring</h1>
          <p className="sr-page-subtitle">
            Track background tagging and review albums that need attention.
          </p>
        </div>
        <div className="sr-page-actions">
          {lastUpdated && (
            <span className="sr-freshness" data-testid="monitoring-freshness">
              Updated {relativeTime(lastUpdated.toISOString(), clock)}
            </span>
          )}
          <label className="sr-auto-refresh" htmlFor="monitoring-auto-refresh">
            <span className="sr-freshness">Auto refresh</span>
            <select
              id="monitoring-auto-refresh"
              className="sr-input"
              value={refreshMs}
              data-testid="monitoring-auto-refresh"
              onChange={(event) => handleAutoRefresh(Number(event.target.value))}
            >
              {AUTO_REFRESH_OPTIONS.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
          <button
            type="button"
            className="sr-btn sr-btn--primary"
            disabled={busy || !status?.enabled}
            onClick={() => void handleRunNow()}
          >
            Tag now
          </button>
          <button type="button" className="sr-btn" disabled={refreshing} onClick={() => void refresh()}>
            {refreshing ? "Refreshing…" : error ? "Retry refresh" : "Refresh"}
          </button>
        </div>
      </div>

      {/* Announce completion for anyone not watching the numbers. */}
      <p className="sr-sr-only" role="status" aria-live="polite" data-testid="monitoring-live">
        {running.length > 0
          ? `${running.length} background run in progress.`
          : "No background run in progress."}
      </p>

      <div className="sr-page-feedback">
        <StateNotices files={["config", "background-tagging", "artist-aliases"]} />
        {error && <p className="sr-banner sr-banner--error" role="alert">Could not refresh Monitoring. {error}</p>}
        {notice && (
          <p className={`sr-banner sr-banner--${notice.failed ? "error" : "notice"}`}
            role={notice.failed ? "alert" : "status"} data-testid="monitoring-notice">
            {notice.message}
          </p>
        )}
      </div>

      <aside className="sr-monitoring__rail" aria-label="Monitoring navigation and counts">
        <div className="sr-tabs sr-monitoring__tabs" role="tablist" aria-label="Monitoring views" aria-orientation={verticalTabs ? "vertical" : "horizontal"}
          onKeyDown={(event) => {
            const current = TABS.findIndex((entry) => entry.id === tab);
            let next: number;
            if (event.key === "Home") next = 0;
            else if (event.key === "End") next = TABS.length - 1;
            else if (event.key === (verticalTabs ? "ArrowDown" : "ArrowRight")) next = (current + 1) % TABS.length;
            else if (event.key === (verticalTabs ? "ArrowUp" : "ArrowLeft")) next = (current + TABS.length - 1) % TABS.length;
            else return;
            event.preventDefault();
            setTab(TABS[next].id);
            event.currentTarget.querySelectorAll("button")[next]?.focus();
          }}>
          {TABS.map((entry) => (
            <button
              key={entry.id}
              type="button"
              role="tab"
              id={`monitoring-tab-${entry.id}`}
              aria-selected={tab === entry.id}
              tabIndex={tab === entry.id ? 0 : -1}
              aria-controls={`monitoring-panel-${entry.id}`}
              className={`sr-tab${tab === entry.id ? " is-active" : ""}`}
              data-testid={`monitoring-tab-${entry.id}`}
              onClick={() => setTab(entry.id)}
            >
              {entry.label}
              {entry.id === "releases" && filtersActive && (
                <span className="sr-tab__count">{shownReleases.length}</span>
              )}
            </button>
          ))}
        </div>

        {/*
          The overview strip. Every count that has a list behind it is a button, so
          "Needs review 5" is the way to those five rather than a number to note.
        */}
        <div className="sr-summary" data-testid="monitoring-summary">
          <Tile
            testId="monitoring-tile-enabled"
            label="Background tagging"
            value={status ? status.enabled ? "On" : "Off" : refreshing ? "Loading…" : "Unknown"}
          />
          <Tile
            testId="monitoring-tile-next-run"
            label="Next run"
            value={status?.nextRunAt ? relativeTime(status.nextRunAt, clock) : "—"}
            hint={status?.nextRunAt ? formatStamp(status.nextRunAt) : undefined}
          />
          {running.length > 0 && (
            <Tile
              testId="monitoring-tile-running"
              label="Running now"
              value={running.length}
              onClick={() => setTab("overview")}
            />
          )}
          {facets.map((facet) => (
            <Tile
              key={facet.status}
              testId={`monitoring-tile-${facet.status}`}
              label={facet.label}
              value={facet.count}
              onClick={() => openFacet(facet.status)}
              active={tab === "releases" && releaseFilter === facet.status}
            />
          ))}
          {status && facetTotal === 0 && (
            <Tile testId="monitoring-tile-total" label="Releases surveyed" value={0} />
          )}
        </div>
        <p className="sr-freshness">
          Release status includes tag scans. Run details show what was verified during each recorded run.
        </p>
      </aside>

      {tab === "overview" && (
        <div role="tabpanel" id="monitoring-panel-overview" aria-labelledby="monitoring-tab-overview">
          <section className="sr-section" data-testid="monitoring-schedule">
            <div className="sr-toolbar">
              <h3 className="sr-section__title">Schedule</h3>
              <div className="sr-header__spacer" />
              {onEditSchedule && (
                <button type="button" className="sr-btn" onClick={onEditSchedule}>
                  Edit schedule
                </button>
              )}
            </div>
            {status ? (
              <>
                <div className="sr-technical sr-technical--monitoring">
                  <TechnicalRow label="State" value={status.enabled ? "Enabled" : "Disabled"} />
                  <TechnicalRow label="Crontab" value={status.schedule} mono />
                  <TechnicalRow
                    label="Means"
                    value={scheduleWords ?? "Not a pattern this page can put into words"}
                  />
                  <TechnicalRow
                    label="Next run"
                    value={
                      status.nextRunAt
                        ? `${relativeTime(status.nextRunAt, clock)} — ${formatStamp(status.nextRunAt)}`
                        : "—"
                    }
                  />
                  <TechnicalRow label="Watch new files" value={status.watchEnabled ? "Yes" : "No"} />
                  <TechnicalRow label="Skip fully tagged" value={status.skipUnchanged ? "Yes" : "No"} />
                  <TechnicalRow
                    label="Coverage"
                    value={
                      status.effectiveDirectories.length > 0
                        ? status.effectiveDirectories.join(", ")
                        : "No directory is available"
                    }
                  />
                </div>
                <p className="sr-field__static" data-testid="monitoring-timezone">
                  Times are shown in this browser’s timezone{zone ? ` (${zone})` : ""}. The
                  schedule runs in the service’s local time.
                </p>
              </>
            ) : (
              <p className="sr-empty__body">Loading schedule…</p>
            )}
          </section>

          <section className="sr-section" data-testid="monitoring-running">
            <h3 className="sr-section__title">Running now</h3>
            {running.length === 0 ? (
              <p className="sr-empty__body">No background run is in progress.</p>
            ) : (
              <div className="sr-table-wrap">
                <table className="sr-table sr-table--log">
                  <thead>
                    <tr>
                      <th scope="col">Trigger</th>
                      <th scope="col">Progress</th>
                      <th scope="col">Step</th>
                      <th scope="col">Actions</th>
                    </tr>
                  </thead>
                  <tbody>
                    {running.map((task) => (
                      <tr key={task.taskId}>
                        <td>{triggerOf(task, runs)}</td>
                        <td>
                          <Progress task={task} />
                        </td>
                        <td className="sr-cell--muted">{task.message || "—"}</td>
                        <td>
                          <button
                            type="button"
                            className="sr-btn"
                            disabled={busy}
                            data-testid={`monitoring-cancel-${task.taskId}`}
                            onClick={() => void handleCancel(task.taskId)}
                          >
                            Cancel
                          </button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>

          <section className="sr-section" data-testid="monitoring-runs">
            <div className="sr-toolbar">
              <h3 className="sr-section__title">Recent runs</h3>
              <div className="sr-header__spacer" />
              <span className="sr-freshness">last {runs.length} kept</span>
            </div>
            {runs.length === 0 ? (
              <p className="sr-empty__body" data-testid="monitoring-runs-empty">
                No background run has been recorded yet.
              </p>
            ) : (
              <div className="sr-table-wrap">
                <table className="sr-table sr-table--log" data-testid="monitoring-runs-table">
                  <thead>
                    <tr>
                      <th scope="col">Started</th>
                      <th scope="col">Trigger</th>
                      <th scope="col">Status</th>
                      <th scope="col">Took</th>
                      <th scope="col">Complete folders</th>
                      <th scope="col">Failed</th>
                      <th scope="col">Releases</th>
                      <th scope="col">Summary</th>
                    </tr>
                  </thead>
                  <tbody>
                    {runs.map((run) => (
                      <React.Fragment key={run.id}>
                        <tr>
                          <td title={formatStamp(run.startedAt)}>
                            {relativeTime(run.startedAt, clock)}
                          </td>
                          <td>{TRIGGER_LABEL[run.trigger] ?? run.trigger}</td>
                          <td>
                            <span className={`sr-badge ${RUN_STATUS_CLASS[run.status]}`}>
                              {RUN_STATUS_LABEL[run.status] ?? run.status}
                            </span>
                          </td>
                          <td>{formatRunDuration(run.startedAt, run.finishedAt, clock)}</td>
                          <td>{run.tagged}</td>
                          <td>{run.failed}</td>
                          <td>
                            {run.items.length === 0 ? (
                              <span className="sr-cell--muted">—</span>
                            ) : (
                              <button
                                type="button"
                                className="sr-btn"
                                aria-expanded={expandedRun === run.id}
                                aria-label={`Show the ${run.items.length} releases this run recorded`}
                                data-testid={`monitoring-run-items-${run.id}`}
                                onClick={() =>
                                  setExpandedRun(expandedRun === run.id ? null : run.id)
                                }
                              >
                                {run.items.length}
                              </button>
                            )}
                          </td>
                          <td className="sr-cell--muted sr-run-summary">
                            <RunSummary run={run} />
                          </td>
                        </tr>
                        {expandedRun === run.id && (
                          <tr data-testid={`monitoring-run-detail-${run.id}`}>
                            <td colSpan={8}>
                              <RunLedger
                                run={run}
                                busy={busy}
                                loadRunEvidence={loadRunEvidence}
                                onRetry={handleRetryFailed}
                                onOpenAlbum={onOpenAlbum}
                              />
                            </td>
                          </tr>
                        )}
                      </React.Fragment>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>
        </div>
      )}

      {tab === "releases" && (
        <div role="tabpanel" id="monitoring-panel-releases" aria-labelledby="monitoring-tab-releases">
          <section className="sr-section" data-testid="monitoring-releases">
            <div className="sr-filterbar">
              <div className="sr-facets" role="group" aria-label="Filter by tagging state">
                <button
                  type="button"
                  className={`sr-facet${releaseFilter === "all" ? " is-active" : ""}`}
                  aria-pressed={releaseFilter === "all"}
                  data-testid="release-filter-all"
                  onClick={() => showReleases("all")}
                >
                  All <span className="sr-facet__count">{facetTotal}</span>
                </button>
                {facets.map((facet) => (
                  <button
                    key={facet.status}
                    type="button"
                    className={`sr-facet${releaseFilter === facet.status ? " is-active" : ""}`}
                    aria-pressed={releaseFilter === facet.status}
                    data-testid={`release-filter-${facet.status}`}
                    onClick={() => showReleases(facet.status)}
                  >
                    {facet.label} <span className="sr-facet__count">{facet.count}</span>
                  </button>
                ))}
              </div>
              <label className="sr-sr-only" htmlFor="release-search">
                Search albums or paths
              </label>
              <input
                id="release-search"
                className="sr-input"
                type="search"
                placeholder="Search album or path…"
                value={releaseQuery}
                data-testid="release-search"
                onChange={(event) => {
                  setReleaseQuery(event.target.value);
                  setReleaseLimit(RELEASE_PAGE);
                }}
              />
              {filtersActive && (
                <button
                  type="button"
                  className="sr-btn"
                  data-testid="release-clear"
                  onClick={() => {
                    showReleases("all");
                    setReleaseQuery("");
                  }}
                >
                  Clear filters
                </button>
              )}
            </div>

            {releaseFilter === "needs_review" && groupCounts.length > 0 && (
              <div className="sr-review-scope" data-testid="review-scope" aria-busy={bulkProgress !== null}>
                <span className="sr-field__label" id="review-groups-label">
                  Needs review because
                </span>
                <div className="sr-facets" role="group" aria-labelledby="review-groups-label">
                  <button
                    ref={allReasons}
                    type="button"
                    className={`sr-facet${reviewGroup === "all" ? " is-active" : ""}`}
                    aria-pressed={reviewGroup === "all"}
                    data-testid="review-group-all"
                    onClick={() => showReleases("needs_review")}
                  >
                    All reasons{" "}
                    <span className="sr-facet__count">
                      {groupCounts.reduce((total, { count }) => total + count, 0)}
                    </span>
                  </button>
                  {groupCounts.map(({ group, count }) => (
                    <button
                      key={group.id}
                      type="button"
                      className={`sr-facet${reviewGroup === group.id ? " is-active" : ""}`}
                      aria-pressed={reviewGroup === group.id}
                      data-testid={`review-group-${group.id}`}
                      onClick={() => showReleases("needs_review", group.id)}
                    >
                      {group.title} <span className="sr-facet__count">{count}</span>
                    </button>
                  ))}
                </div>

                {!chosenGroup && (
                  <p className="sr-field__static sr-review-scope__hint">
                    Pick a reason to see what it means and act on all of its albums at once.
                  </p>
                )}
                {chosenGroup && (
                  <div className="sr-review-brief" data-testid="review-group-brief">
                    <div className="sr-review-brief__text">
                      <p>{chosenGroup.summary}</p>
                      <p className="sr-review-brief__advice">{chosenGroup.advice}</p>
                    </div>
                    <button
                      ref={bulkOpener}
                      type="button"
                      className="sr-btn"
                      data-testid="review-bulk"
                      aria-expanded={confirmingBulk}
                      disabled={busy || confirmingBulk || shownReleases.length === 0}
                      onClick={() => setConfirmingBulk(true)}
                    >
                      {bulkProgress
                        ? `Working… ${bulkProgress.done} of ${bulkProgress.total}`
                        : `${BULK_ACTION_LABEL[chosenGroup.bulk]} (${albumCount(shownReleases.length)})`}
                    </button>
                    {confirmingBulk && (
                      <div
                        className="sr-review-confirm"
                        role="dialog"
                        aria-modal="false"
                        aria-labelledby="review-bulk-title"
                        data-testid="review-bulk-confirm"
                        onKeyDown={(event) => {
                          if (event.key === "Escape") cancelBulk();
                        }}
                      >
                        <p className="sr-review-confirm__title" id="review-bulk-title">
                          {bulkPhrase}?
                        </p>
                        <p>
                          {BULK_EFFECT[chosenGroup.bulk]}
                          {releaseQuery.trim() !== "" &&
                            ` Only albums whose path contains “${releaseQuery.trim()}” are included.`}
                          {hiddenMatches > 0 &&
                            ` ${hiddenMatches} not shown on this page ${hiddenMatches === 1 ? "is" : "are"} included too.`}
                        </p>
                        <div className="sr-review-confirm__actions">
                          <button
                            ref={bulkConfirm}
                            type="button"
                            className="sr-btn sr-btn--primary"
                            disabled={busy}
                            onClick={() =>
                              void handleBulk(chosenGroup.bulk, shownReleases.map((release) => release.path))
                            }
                          >
                            {bulkPhrase}
                          </button>
                          <button type="button" className="sr-btn" onClick={cancelBulk}>
                            Cancel
                          </button>
                        </div>
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}

            <p className="sr-field__static" data-testid="release-count">
              Showing {visibleReleases.length} of {shownReleases.length}
              {filtersActive ? ` matching (${facetTotal} surveyed)` : " releases"}
            </p>

            {missingFolders > 0 && (
              <p className="sr-field__static sr-cell--muted" data-testid="release-missing-folders">
                {missingFolders === 1
                  ? "1 album folder no longer exists and is hidden."
                  : `${missingFolders} album folders no longer exist and are hidden.`}
              </p>
            )}

            {facetTotal === 0 ? (
              <p className="sr-empty__body">
                No release has been surveyed yet. The first background run or startup survey
                will fill this list.
              </p>
            ) : shownReleases.length === 0 ? (
              <p className="sr-empty__body" data-testid="release-empty-filtered">
                No release matches these filters.
              </p>
            ) : (
              <>
                <div className="sr-table-wrap">
                  <table className="sr-table sr-table--log sr-table--releases">
                    <thead>
                      <tr>
                        <th scope="col">Release</th>
                        <th scope="col">Tagging state</th>
                        {releaseActions && <th scope="col">Actions</th>}
                      </tr>
                    </thead>
                    <tbody>
                      {visibleReleases.map((release) => (
                        <React.Fragment key={release.path}>
                          <tr
                            data-testid="release-row"
                            data-release-path={release.path}
                            tabIndex={-1}
                            aria-haspopup="menu"
                            onContextMenu={(event) => {
                              event.preventDefault();
                              setReleaseMenu({ path: release.path, x: event.clientX, y: event.clientY });
                            }}
                            onKeyDown={(event) => {
                              if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) {
                                event.preventDefault();
                                const box = event.currentTarget.getBoundingClientRect();
                                setReleaseMenu({ path: release.path, x: box.left + 48, y: box.bottom });
                              }
                            }}
                          >
                            <td className="sr-release-identity">
                              <span className="sr-release-name-wrap">
                                <span
                                  role={onOpenAlbum ? "button" : undefined}
                                  tabIndex={onOpenAlbum ? 0 : undefined}
                                  className="sr-cell--primary"
                                  onClick={() => onOpenAlbum?.(release.path)}
                                  onKeyDown={(event) => {
                                    if (!onOpenAlbum) return;
                                    if (event.key === "Enter" || event.key === " ") {
                                      event.preventDefault();
                                      onOpenAlbum(release.path);
                                    }
                                  }}
                                >
                                  {albumNameOf(release.path)}
                                </span>
                                <span className="sr-cell--muted sr-release-path" title={release.path}>
                                  {release.path}
                                </span>
                              </span>
                            </td>
                            <td className="sr-release-state">
                              <span className={`sr-badge ${RELEASE_CLASS[release.status]}`}>
                                {release.mark
                                  ? MARK_LABEL[release.mark]
                                  : (RELEASE_LABEL[release.status] ?? release.status)}
                              </span>
                              {release.status === "needs_review" && (
                                <ReleaseReviewDetails
                                  release={release}
                                  actions={reviewActions(release)}
                                  loadLines={() => loadEvidenceLines(release)}
                                />
                              )}
                            </td>
                            {releaseActions && (
                              <td className="sr-release-actions">
                                <div>
                                  {release.status === "needs_review" &&
                                    reviewActions(release).map((action) => (
                                      <button
                                        key={action}
                                        type="button"
                                        className={`sr-btn${action === "accept" ? " sr-btn--primary" : ""}`}
                                        disabled={busy}
                                        data-testid={`release-${REVIEW_ACTION_TESTID[action]}-${release.path}`}
                                        onClick={() => {
                                          if (action === "accept") handleAccept(release);
                                          else if (action === "retry") void handleRetryRelease(release.path);
                                          else if (action === "edit") setEditingPath(release.path);
                                          else void handleMarkReviewed(release.path);
                                        }}
                                      >
                                        {REVIEW_ACTION_LABEL[action]}
                                      </button>
                                    ))}
                                  {release.status === "needs_review" && (
                                    <button
                                      type="button"
                                      className="sr-btn"
                                      aria-expanded={resolvingPath === release.path}
                                      data-testid={`release-resolve-${release.path}`}
                                      onClick={() =>
                                        setResolvingPath((open) =>
                                          open === release.path ? null : release.path,
                                        )
                                      }
                                    >
                                      More…
                                    </button>
                                  )}
                                  {release.status === "marked" && (
                                    <button
                                      type="button"
                                      className="sr-btn"
                                      disabled={busy}
                                      data-testid={`release-unmark-${release.path}`}
                                      onClick={() => void handleMarkRelease(release.path, null)}
                                    >
                                      Remove mark
                                    </button>
                                  )}
                                  {onOpenAlbum && release.status !== "needs_review" && (
                                    <button
                                      type="button"
                                      className="sr-btn"
                                      data-testid={`release-open-${release.path}`}
                                      onClick={() => onOpenAlbum(release.path)}
                                    >
                                      Open
                                    </button>
                                  )}
                                </div>
                              </td>
                            )}
                          </tr>
                          {resolvingPath === release.path && release.status === "needs_review" && (
                            <tr>
                              <td colSpan={3}>
                                <ReleaseFixes
                                  release={release}
                                  busy={busy}
                                  planFolders={planFolders}
                                  onMoveFolders={(plan) => handleMoveFolders(release.path, plan)}
                                  onSetAlbumArtist={(value) =>
                                    void handleSetAlbumArtist(release.path, value)
                                  }
                                  onApplyAiProposal={(runId) =>
                                    void handleApplyAiProposal(release.path, runId)
                                  }
                                  onMark={(mark) => void handleMarkRelease(release.path, mark)}
                                />
                              </td>
                            </tr>
                          )}
                        </React.Fragment>
                      ))}
                    </tbody>
                  </table>
                </div>
                {shownReleases.length > visibleReleases.length && (
                  <button
                    type="button"
                    className="sr-btn"
                    data-testid="release-show-more"
                    onClick={() => setReleaseLimit((current) => current + RELEASE_PAGE)}
                  >
                    Show {Math.min(RELEASE_PAGE, shownReleases.length - visibleReleases.length)}{" "}
                    more
                  </button>
                )}
              </>
            )}
          </section>
        </div>
      )}

      {tab === "logs" && (
        <div role="tabpanel" id="monitoring-panel-logs" aria-labelledby="monitoring-tab-logs">
          <section className="sr-section" data-testid="monitoring-logs">
            <div className="sr-toolbar">
              <h3 className="sr-section__title">Service logs</h3>
              <div className="sr-header__spacer" />
              <div className="sr-log-controls">
                <label className="sr-log-source" htmlFor="monitoring-log-source">
                  <span className="sr-field__label">Source</span>
                  <select
                    id="monitoring-log-source"
                    className="sr-input"
                    value={source}
                    onChange={(event) => setSource(event.target.value as MonitoringLogSource)}
                  >
                    {LOG_SOURCES.map((option) => (
                      <option key={option.value} value={option.value}>
                        {option.label}
                      </option>
                    ))}
                  </select>
                </label>
                <button
                  type="button"
                  className="sr-btn"
                  data-testid="log-reload"
                  disabled={logLoading}
                  onClick={() => void loadLog(source, LOG_PAGE)}
                >
                  {logLoading ? "Loading…" : logError ? "Retry loading log" : "Reload"}
                </button>
              </div>
            </div>

            {logError && <p className="sr-banner sr-banner--error" role="alert">Could not load this log. {logError}</p>}
            {log ? (
              <>
                <div className="sr-filterbar">
                  <div className="sr-facets" role="group" aria-label="Filter by level">
                    <button
                      type="button"
                      className={`sr-facet${logLevel === "all" ? " is-active" : ""}`}
                      aria-pressed={logLevel === "all"}
                      data-testid="log-level-all"
                      onClick={() => setLogLevel("all")}
                    >
                      All <span className="sr-facet__count">{parsedLog.length}</span>
                    </button>
                    {LOG_LEVEL_ORDER.filter((level) => counts[level] > 0).map((level) => (
                      <button
                        key={level}
                        type="button"
                        className={`sr-facet${logLevel === level ? " is-active" : ""}`}
                        aria-pressed={logLevel === level}
                        data-testid={`log-level-${level}`}
                        onClick={() => setLogLevel(level)}
                      >
                        {LOG_LEVEL_LABEL[level]}{" "}
                        <span className="sr-facet__count">{counts[level]}</span>
                      </button>
                    ))}
                  </div>
                  <label className="sr-sr-only" htmlFor="log-search">
                    Search log lines
                  </label>
                  <input
                    id="log-search"
                    className="sr-input"
                    type="search"
                    placeholder="Search lines…"
                    value={logQuery}
                    data-testid="log-search"
                    onChange={(event) => setLogQuery(event.target.value)}
                  />
                  {(logLevel !== "all" || logQuery !== "") && (
                    <button
                      type="button"
                      className="sr-btn"
                      data-testid="log-clear"
                      onClick={() => {
                        setLogLevel("all");
                        setLogQuery("");
                      }}
                    >
                      Clear filters
                    </button>
                  )}
                </div>

                <p className="sr-cell--muted" data-testid="monitoring-log-path">
                  {log.path} — showing {shownLog.length} of {log.lines.length} lines
                  {log.totalLines > log.lines.length ? ` (${log.totalLines} on disk)` : ""}
                  {logLive ? " · live" : ""}
                </p>
                <pre className="sr-log" data-testid="monitoring-log-body">
                  {shownLog.length > 0 ? shownLog.map((line) => line.text).join("\n") : "No line matches these filters."}
                </pre>
                {log.totalLines > log.lines.length && (
                  <button
                    type="button"
                    className="sr-btn"
                    data-testid="log-more"
                    disabled={logLoading}
                    onClick={() =>
                      void loadLog(source, Math.min(log.lines.length + LOG_PAGE, log.totalLines))
                    }
                  >
                    Load more lines
                  </button>
                )}
              </>
            ) : logLoading ? (
              <p className="sr-empty__body" role="status">Loading log…</p>
            ) : !logError && (
              <p className="sr-empty__body" data-testid="monitoring-log-empty">
                No log has been written for this source yet.
              </p>
            )}
          </section>
        </div>
      )}
      {editingPath && (
        <AlbumEditDialog albumPath={editingPath} api={api} onClose={() => setEditingPath(null)} />
      )}
      {releaseMenu && (
        <RowMenu
          x={releaseMenu.x}
          y={releaseMenu.y}
          label={`Actions for ${albumNameOf(releaseMenu.path)}`}
          items={[{
            label: "Delete album…",
            onSelect: () => {
              const { path } = releaseMenu;
              setReleaseMenu(null);
              void handleDeleteRelease(path);
            },
          }]}
          onClose={closeReleaseMenu}
        />
      )}
    </div>
  );
}

/** A count that opens the list it counts. */
function Tile({
  label,
  value,
  hint,
  onClick,
  active,
  testId,
}: {
  label: string;
  value: React.ReactNode;
  hint?: string;
  onClick?: () => void;
  active?: boolean;
  testId?: string;
}) {
  const body = (
    <>
      <span className={`sr-summary__value${typeof value === "number" ? "" : " sr-summary__value--text"}`}>
        {value}
      </span>
      <span className="sr-summary__label">{label}</span>
    </>
  );
  if (!onClick) {
    return (
      <span className="sr-summary__card" title={hint} data-testid={testId}>
        {body}
      </span>
    );
  }
  return (
    <button
      type="button"
      className={`sr-summary__card sr-summary__card--action${active ? " is-active" : ""}`}
      title={hint}
      aria-pressed={active}
      data-testid={testId}
      onClick={onClick}
    >
      {body}
    </button>
  );
}

/**
 * What one run did, release by release.
 *
 * The counts above say a run failed; this says which releases it failed on and
 * why, and offers the one action that follows from knowing: run those again.
 */
function RunEvidence({
  runId,
  item,
  loadRunEvidence,
}: {
  runId: string;
  item: BackgroundRun["items"][number];
  loadRunEvidence: NonNullable<MonitoringViewProps["loadRunEvidence"]>;
}) {
  const [expanded, setExpanded] = React.useState(false);
  const [lines, setLines] = React.useState<string[] | { error: string } | null>(null);
  const toggle = () => {
    setExpanded(!expanded);
    if (expanded || (lines && !("error" in lines))) return;
    setLines(null);
    loadRunEvidence(runId, item.path).then(
      ({ evidence }) => setLines(runEvidenceLines({ ...item, evidence: evidence ?? undefined })),
      (reason) => setLines({ error: reason instanceof Error ? reason.message : String(reason) }),
    );
  };
  return (
    <div className="sr-run-evidence">
      <button type="button" className="sr-btn" aria-expanded={expanded} onClick={toggle}>
        {expanded ? "Hide evidence" : "Show evidence"}
      </button>
      {expanded &&
        (lines === null ? (
          <p>Loading evidence…</p>
        ) : "error" in lines ? (
          <p>Could not load the evidence: {lines.error}</p>
        ) : (
          <ul>{lines.map((line, index) => <li key={index}>{line}</li>)}</ul>
        ))}
    </div>
  );
}

function RunLedger({
  run,
  busy,
  loadRunEvidence,
  onRetry,
  onOpenAlbum,
}: {
  run: BackgroundRun;
  busy: boolean;
  loadRunEvidence: NonNullable<MonitoringViewProps["loadRunEvidence"]>;
  onRetry: (runId: string) => void;
  onOpenAlbum?: (path: string) => void;
}) {
  const actionable = itemsNeedingAction(run);
  return (
    <div className="sr-section">
      <div className="sr-toolbar">
        <span className="sr-freshness" data-testid="monitoring-run-items-summary">
          {describeRunItems(run)}
        </span>
        <div className="sr-header__spacer" />
        {actionable.length > 0 && (
          <button
            type="button"
            className="sr-btn"
            disabled={busy}
            // The healthy releases of the run are deliberately not included, so
            // the label says how many releases this will actually tag.
            title="Tags the releases this run left needing action, and skips the rest"
            data-testid={`monitoring-run-retry-${run.id}`}
            onClick={() => onRetry(run.id)}
          >
            Retry {actionable.length} release{actionable.length === 1 ? "" : "s"}
          </button>
        )}
      </div>
      <table className="sr-table sr-table--log">
        <thead>
          <tr>
            <th scope="col">Release</th>
            <th scope="col">Outcome</th>
            <th scope="col">Reason</th>
            {onOpenAlbum && <th scope="col">Actions</th>}
          </tr>
        </thead>
        <tbody>
          {run.items.map((item) => (
            <tr key={item.path}>
              <td className="sr-cell--muted" title={item.path}>
                {albumNameOf(item.path)}
              </td>
              <td>
                <span className={`sr-badge ${RELEASE_CLASS[item.status]}`}>
                  {RELEASE_LABEL[item.status] ?? item.status}
                </span>
              </td>
              <td className="sr-cell--muted">
                {describeRunItemReason(item)}
                <RunEvidence runId={run.id} item={item} loadRunEvidence={loadRunEvidence} />
              </td>
              {onOpenAlbum && (
                <td>
                  <button
                    type="button"
                    className="sr-btn"
                    onClick={() => onOpenAlbum(item.path)}
                  >
                    Open
                  </button>
                </td>
              )}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Which trigger started the task a run is currently executing. */
function triggerOf(task: WebTask, runs: MonitoringStatus["recentRuns"]): string {
  const match = runs.find((run) => run.taskId === task.taskId);
  return match ? TRIGGER_LABEL[match.trigger as BackgroundRunTrigger] ?? match.trigger : "Background";
}

/** A live run's progress as a proportion, not just two numbers to divide. */
function Progress({ task }: { task: WebTask }) {
  if (task.total <= 0) return <span className="sr-cell--muted">—</span>;
  const percent = Math.min(100, Math.round((task.progress / task.total) * 100));
  return (
    <span className="sr-progress">
      <span
        className="sr-progress__track"
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={task.total}
        aria-valuenow={task.progress}
        aria-label="Tagging progress"
      >
        <span className="sr-progress__fill" style={{ width: `${percent}%` }} />
      </span>
      <span className="sr-progress__value">
        {task.progress} / {task.total}
      </span>
    </span>
  );
}
