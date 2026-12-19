/**
 * Pure presentation logic for the Monitoring view.
 *
 * Kept out of the component so each rule can be tested on its own: time
 * arithmetic, facet counts, list filtering, cron wording and log level
 * detection are all decisions with a wrong answer, not formatting.
 *
 * Two rules this module will not break:
 *
 * - `describeCron` returns `null` when it cannot be *sure* of a wording. A
 *   confidently wrong description of a schedule is worse than no description,
 *   so an unusual expression falls back to being shown verbatim.
 * - Nothing here decides when a run fires. The service owns cron semantics; this
 *   only puts the stored expression into words.
 */

import type {
  FolderMove,
  BackgroundRun,
  BackgroundRunItem,
  BackgroundRunStatus,
  BackgroundRunTrigger,
  LayoutFinding,
  MonitoredRelease,
  ReleaseHealthStatus,
  ReleaseMark,
} from "../shared/web-adapter";

export const RELEASE_LABEL: Record<ReleaseHealthStatus, string> = {
  healthy: "Tagged",
  needs_tagging: "Needs tagging",
  unverified: "Not verified",
  unlisted: "Tagged, no catalogue",
  unreadable: "Unreadable",
  tagging: "Tagging",
  needs_review: "Needs review",
  failed: "Failed",
  marked: "Marked",
  existing: "Already in library",
};

export const MARK_LABEL: Record<ReleaseMark, string> = {
  unofficial: "Unofficial",
  stems: "Stems",
};

export const RELEASE_CLASS: Record<ReleaseHealthStatus, string> = {
  healthy: "sr-badge--success",
  needs_tagging: "sr-badge--warning",
  unverified: "sr-badge--info",
  unlisted: "sr-badge--success",
  unreadable: "sr-badge--danger",
  tagging: "sr-badge--info",
  needs_review: "sr-badge--warning",
  failed: "sr-badge--danger",
  marked: "sr-badge--muted",
  existing: "sr-badge--muted",
};

export const RUN_STATUS_LABEL: Record<BackgroundRunStatus, string> = {
  running: "Running",
  completed: "Completed",
  failed: "Failed",
  cancelled: "Cancelled",
  skipped: "Skipped",
};

export const RUN_STATUS_CLASS: Record<BackgroundRunStatus, string> = {
  running: "sr-badge--info",
  completed: "sr-badge--success",
  failed: "sr-badge--danger",
  cancelled: "sr-badge--muted",
  skipped: "sr-badge--muted",
};

export const TRIGGER_LABEL: Record<BackgroundRunTrigger, string> = {
  schedule: "Schedule",
  manual: "Manual",
  watch: "Watched folder",
};

/**
 * Plain-English wording for the reason codes the tagger records when an album
 * waits for review. Unknown codes fall back to the raw code in `reasonLabel`.
 */
export const REASON_LABEL: Record<string, string> = {
  ai_genre_fill: "The AI filled in a missing genre",
  acoustid_unavailable: "The audio-fingerprint service (AcoustID) was unavailable",
  acoustid_incomplete: "The audio-fingerprint lookup (AcoustID) did not finish",
  recording_readback_conflict: "A track read back differently from what was just written",
  basic_tag_clear_conflict: "Your cleanup settings would clear tags the tagger needs",
  ai_cancelled: "The AI request was cancelled before it finished",
  ai_circuit_checkpoint_failed: "AI lookups were paused, but the pause could not be saved",
  cancelled: "The run was cancelled before this album finished",
  verified_track_core: "Track titles/artists verified; edition unresolved",
  partial_collection: "Folder holds only part of the matched release",
  provider_incomplete: "Catalogue search did not finish; it can be resumed",
  provider_retryable: "Catalogue lookup failed; will retry",
  provider_retry_scheduled: "Catalogue did not answer; a retry is scheduled",
  provider_retry_exhausted: "Catalogue lookup kept failing; retries used up",
  provider_unavailable: "Catalogue service was unavailable",
  recording_conflict: "Recordings disagree with the catalogue match",
  recording_identity: "A recording could not be identified with confidence",
  duplicate_metadata_conflict: "Duplicate tracks carry conflicting metadata",
  provider_credit_conflict: "Catalogue credits conflict with the file tags",
  ambiguous_edition: "More than one edition matches",
  edition_unresolved: "Could not tell which edition this is",
  provider_left_gaps: "Catalogue match left some fields empty",
  missing_identity: "Tracks lack the identity needed to match them",
  no_release_match: "No catalogue release matches this album",
  ai_validation_failed: "AI suggestion failed validation",
  ai_circuit_open: "AI lookups paused after repeated failures",
  ai_not_configured: "No AI API key is configured",
  ai_malformed: "The AI answered with something unreadable",
  ai_failed: "The AI request failed",
  ai_timeout: "The AI request timed out",
  ai_truncated: "The AI answer was cut short",
  ai_payment_required: "AI billing unavailable; check credits",
  ai_version_conflict: "The AI suggestion conflicted with a version in the file names",
  discovery_budget_limited: "Research stopped at its time or request budget",
  ai_fallback: "AI-suggested values need review",
  interrupted_checkpoint: "A run was interrupted before this album finished",
  artist_folder_misspelt: "Artist folder may be misspelt",
  compilation_in_artist_folder: "Compilation filed under an artist folder",
  album_artist_conflict: "Album artist tags disagree with the folder",
  unplaceable_path: "The folder's position in the library does not say who the album artist is",
};

/** The sentence for a layout finding, naming the folder and names involved. */
export function findingLabel(finding: LayoutFinding): string {
  switch (finding.kind) {
    case "artistFolderMisspelt":
      return `Artist folder "${finding.folder}" may be misspelt; the catalogue says "${finding.providerArtist}"`;
    case "compilationInArtistFolder":
      return `Compilation filed under the artist folder "${finding.folderArtist}"`;
    case "albumArtistConflict": {
      // "Various Artists" is the Compilations credit, not a folder's name.
      const place =
        finding.expected === "Various Artists"
          ? "the Compilations folder"
          : `the folder "${finding.expected}"`;
      return `Album artist tags (${finding.found.join(", ")}) disagree with ${place}`;
    }
    case "unplaceablePath":
      return REASON_LABEL.unplaceable_path;
  }
}

/** A move without the part of the path both places share. */
export function describeMove({ from, to }: FolderMove): string {
  const source = from.split("/");
  const target = to.split("/");
  const shared = source.findIndex((part, index) => part !== target[index]);
  return `${source.slice(shared).join("/")} → ${target.slice(shared).join("/")}`;
}

const LAYOUT_REASONS = new Set([
  "artist_folder_misspelt",
  "compilation_in_artist_folder",
  "album_artist_conflict",
  "unplaceable_path",
]);

/** Whether a reason code only names a layout finding's kind. */
export function isLayoutReason(code: string): boolean {
  return LAYOUT_REASONS.has(code);
}

export type ReviewGroupId =
  | "ai_guess"
  | "folder"
  | "edition"
  | "mismatch"
  | "not_found"
  | "unfinished"
  | "ai_setup"
  | "other";

export type ReviewAction = "accept" | "retry" | "edit" | "done";

/**
 * What one button may do to every album in a group at once. Accept is left out
 * on purpose: a held AI proposal and a folder fix each need their own preview.
 */
export type BulkReviewAction = "retry" | "done" | "unofficial";

export const BULK_ACTION_LABEL: Record<BulkReviewAction, string> = {
  retry: "Retry all",
  done: "Mark all done",
  unofficial: "Mark all as unofficial",
};

export interface ReviewGroup {
  id: ReviewGroupId;
  /** The row label. */
  title: string;
  /** One plain sentence: what happened. */
  summary: string;
  /** One plain sentence: what usually fixes it. */
  advice: string;
  /** The one action the group's bulk button takes. */
  bulk: BulkReviewAction;
  codes: readonly string[];
}

/**
 * What the operator sees in place of the tagger's reason codes: seven plain
 * groups and a catch-all. The codes stay the tagger's vocabulary; this is the
 * only place that maps them, so a new code is one line here.
 */
export const REVIEW_GROUPS: readonly ReviewGroup[] = [
  {
    id: "ai_guess",
    title: "AI guessed the tags. Check them",
    summary: "The AI suggested values no catalogue confirmed: track titles and artists, or a missing genre.",
    advice: "Read the suggested titles and artists. Accept them if they are right, or edit the tags yourself.",
    bulk: "done",
    codes: ["ai_fallback", "ai_genre_fill"],
  },
  {
    id: "folder",
    title: "Folder may be in the wrong place",
    summary: "The album's folder does not match the artist named in its tags or in the catalogue.",
    advice: "Accept to see the fix, which moves the folder or sets the album artist only after you approve it.",
    bulk: "done",
    codes: ["artist_folder_misspelt", "compilation_in_artist_folder", "album_artist_conflict", "unplaceable_path"],
  },
  {
    id: "edition",
    title: "Not sure which version of the album this is",
    summary: "The album matches the catalogue, but more than one edition fits or the folder holds only part of it.",
    advice: "Open the album and check the track list against the edition you own, then mark it done.",
    bulk: "done",
    codes: ["ambiguous_edition", "edition_unresolved", "verified_track_core", "partial_collection", "provider_left_gaps"],
  },
  {
    id: "mismatch",
    title: "Track details don't agree",
    summary: "The tags in the files and the catalogue (or the AI) name different recordings or credits.",
    advice: "Compare the track titles and artists, then correct the tags by hand.",
    bulk: "done",
    codes: [
      "recording_conflict",
      "recording_identity",
      "duplicate_metadata_conflict",
      "provider_credit_conflict",
      "recording_readback_conflict",
      "basic_tag_clear_conflict",
      "ai_version_conflict",
    ],
  },
  {
    id: "not_found",
    title: "Couldn't find this album online",
    summary: "No catalogue release matched this album, or its tracks lack the details needed to look it up.",
    advice: "Edit the album and artist tags so the lookup can find it, or mark it as unofficial if no catalogue lists it.",
    bulk: "unofficial",
    codes: ["no_release_match", "missing_identity"],
  },
  {
    id: "unfinished",
    title: "Lookup didn't finish",
    summary: "A catalogue, the audio-fingerprint service or the AI did not answer in time, so the album was left half done.",
    advice: "Retry. It is queued for the next background pass and usually finishes once the service answers.",
    bulk: "retry",
    codes: [
      "provider_incomplete",
      "provider_retryable",
      "provider_retry_scheduled",
      "provider_retry_exhausted",
      "provider_unavailable",
      "interrupted_checkpoint",
      "discovery_budget_limited",
      "acoustid_unavailable",
      "acoustid_incomplete",
      "ai_failed",
      "ai_timeout",
      "ai_truncated",
      "ai_malformed",
      "ai_validation_failed",
      "ai_cancelled",
      "cancelled",
    ],
  },
  {
    id: "ai_setup",
    title: "AI isn't set up",
    summary: "The AI step could not run because no API key is set, its credit ran out, or it was paused after failures.",
    advice: "Fix the AI settings or credit, then retry the album.",
    bulk: "retry",
    codes: ["ai_not_configured", "ai_payment_required", "ai_circuit_open", "ai_circuit_checkpoint_failed"],
  },
  {
    id: "other",
    title: "Needs a look",
    summary: "The tagger left this album for you with a reason this page does not have a plain name for.",
    advice: "Open the album to see what is wrong. The reason code below is what to quote when asking for help.",
    bulk: "retry",
    codes: [],
  },
];

const GROUP_OF_CODE = new Map(REVIEW_GROUPS.flatMap((group) => group.codes.map((code) => [code, group] as const)));

/** The group a reason code belongs to; an unknown or absent code is "other". */
export function reviewGroupOf(code: string | undefined): ReviewGroup {
  return (code && GROUP_OF_CODE.get(code)) || REVIEW_GROUPS[REVIEW_GROUPS.length - 1];
}

/**
 * The actions an album waiting on review offers, in button order. Accept only
 * appears when there is something concrete to accept: a held AI proposal, or a
 * layout finding that has a fix to preview.
 */
export function reviewActions(release: MonitoredRelease): ReviewAction[] {
  if (release.status !== "needs_review") return [];
  const fixable =
    release.finding !== undefined && release.finding.kind !== "unplaceablePath";
  const actions: ReviewAction[] = [];
  if (release.proposal || fixable) actions.push("accept");
  actions.push("retry");
  actions.push("edit");
  actions.push("done");
  return actions;
}

/** The label for a worker reason code, or the code itself when it has none. */
export function reasonLabel(code: string): string {
  return REASON_LABEL[code] ?? code;
}

/**
 * The releases of a run an operator can still do something about.
 *
 * This is the complement of "it worked", and it is deliberately what the retry
 * action sends: re-tagging a release whose tags were already written would make
 * "retry the failures" mean "tag the library again".
 */
export function itemsNeedingAction(run: BackgroundRun): BackgroundRunItem[] {
  return run.items.filter(
    (item) => item.status !== "healthy" && item.status !== "tagging",
  );
}

/**
 * How a run's ledger reads in one line.
 *
 * `itemsTruncated` means the run covered more releases than the ledger stores,
 * which the reader has to know before treating the list as complete. The wording
 * claims an *order*, not a guarantee: when a run leaves more releases needing
 * action than the ledger holds, even some of those are dropped, and saying
 * "all failures kept" would be a promise the page cannot keep.
 */
export function describeRunItems(run: BackgroundRun): string {
  const kept = `${run.items.length} release${run.items.length === 1 ? "" : "s"} recorded`;
  return run.itemsTruncated
    ? `${kept} — failures and reviews first, later successes dropped`
    : kept;
}

/**
 * Why a release ended up the way it did: the reason code, the source that
 * supplied the tags, or both. Absent for a release that simply worked.
 */
export function describeRunItemReason(item: BackgroundRunItem): string {
  const reason =
    item.reason === "verified_track_core" ? REASON_LABEL.verified_track_core : item.reason;
  const parts = [reason, item.authority ? `via ${item.authority}` : null].filter(
    (part): part is string => Boolean(part),
  );
  return parts.length > 0 ? parts.join(" · ") : "—";
}

/**
 * The order facets are shown in: what needs attention first, then what is fine.
 * A facet list ordered by enum declaration would bury "Needs review".
 */
const RELEASE_FACET_ORDER: ReleaseHealthStatus[] = [
  "needs_review",
  "failed",
  "unreadable",
  "needs_tagging",
  "unverified",
  "tagging",
  "healthy",
  "unlisted",
  "existing",
  "marked",
];

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** Largest unit that fits, so "2d" never reads as "48h". */
function coarse(ms: number): string {
  const abs = Math.abs(ms);
  const pair = (major: number, majorUnit: string, minor: number, minorUnit: string): string =>
    minor === 0 ? `${major}${majorUnit}` : `${major}${majorUnit} ${minor}${minorUnit}`;
  if (abs >= DAY) return pair(Math.floor(abs / DAY), "d", Math.floor((abs % DAY) / HOUR), "h");
  if (abs >= HOUR) return pair(Math.floor(abs / HOUR), "h", Math.floor((abs % HOUR) / MINUTE), "m");
  if (abs >= MINUTE) return pair(Math.floor(abs / MINUTE), "m", Math.floor((abs % MINUTE) / 1000), "s");
  return `${Math.max(0, Math.round(abs / 1000))}s`;
}

/**
 * "in 2h 14m" / "12m ago" / "just now".
 *
 * A countdown is what makes a schedule legible; an absolute timestamp makes the
 * reader do the subtraction. Returns the raw value when it cannot be parsed,
 * rather than inventing a time.
 */
export function relativeTime(value: string | null, now: Date = new Date()): string {
  if (!value) return "—";
  const at = new Date(value);
  if (Number.isNaN(at.getTime())) return value;
  const delta = at.getTime() - now.getTime();
  if (Math.abs(delta) < 45_000) return "just now";
  return delta > 0 ? `in ${coarse(delta)}` : `${coarse(delta)} ago`;
}

/**
 * How long a run took, or how long it has been going.
 *
 * Named for the run rather than the duration, because `format.ts` also
 * exports a `formatDuration`, which formats an audio length in seconds as
 * `m:ss`. Two functions of one name with different meanings is a mistake waiting
 * to be made.
 *
 * `finishedAt` has been recorded since background tagging shipped and was never
 * shown; this is the metric that tells you whether a run is stuck.
 */
export function formatRunDuration(
  startedAt: string,
  finishedAt: string | null,
  now: Date = new Date(),
): string {
  const start = new Date(startedAt);
  if (Number.isNaN(start.getTime())) return "—";
  const end = finishedAt ? new Date(finishedAt) : now;
  if (Number.isNaN(end.getTime())) return "—";
  const ms = end.getTime() - start.getTime();
  if (ms < 0) return "—";
  if (ms < 1000) return "<1s";
  return coarse(ms);
}

export interface ReleaseFacet {
  status: ReleaseHealthStatus;
  label: string;
  count: number;
}

/**
 * Counts per status, in attention order, always including the answered statuses
 * so the list looks the same whether or not each one has members.
 */
export function facetCounts(releases: MonitoredRelease[]): ReleaseFacet[] {
  const counts = new Map<ReleaseHealthStatus, number>();
  for (const release of releases) {
    counts.set(release.status, (counts.get(release.status) ?? 0) + 1);
  }
  return RELEASE_FACET_ORDER.filter((status) => counts.has(status)).map((status) => ({
    status,
    label: RELEASE_LABEL[status],
    count: counts.get(status) ?? 0,
  }));
}

export interface ReviewGroupCount {
  group: ReviewGroup;
  count: number;
}

/** Albums waiting for review, counted per group in page order; empty groups are left out. */
export function reviewGroupCounts(releases: MonitoredRelease[]): ReviewGroupCount[] {
  const counts = new Map<ReviewGroupId, number>();
  for (const release of releases) {
    if (release.status !== "needs_review") continue;
    const id = reviewGroupOf(release.reason).id;
    counts.set(id, (counts.get(id) ?? 0) + 1);
  }
  return REVIEW_GROUPS.filter((group) => counts.has(group.id)).map((group) => ({
    group,
    count: counts.get(group.id) ?? 0,
  }));
}

export interface BulkOutcome {
  succeeded: string[];
  failed: { path: string; message: string }[];
}

/**
 * Act on each album in turn. One failure does not stop the rest: the operator
 * asked for all of them, and the outcome names the ones that did not go.
 */
export async function actOnReleases(
  paths: readonly string[],
  act: (path: string) => Promise<unknown>,
): Promise<BulkOutcome> {
  const outcome: BulkOutcome = { succeeded: [], failed: [] };
  for (const path of paths) {
    try {
      await act(path);
      outcome.succeeded.push(path);
    } catch (reason) {
      outcome.failed.push({ path, message: reason instanceof Error ? reason.message : String(reason) });
    }
  }
  return outcome;
}

function albums(count: number): string {
  return count === 1 ? "1 album" : `${count} albums`;
}

/** The notice a bulk action leaves: how many it reached, then each failure by album name. */
export function describeBulkOutcome(action: BulkReviewAction, { succeeded, failed }: BulkOutcome): string {
  const reached = albums(succeeded.length);
  const done =
    action === "retry"
      ? `Queued ${reached} for the next background pass.`
      : action === "done"
        ? `Marked ${reached} done.`
        : `Marked ${reached} as unofficial; background tagging will leave ${succeeded.length === 1 ? "it" : "them"} alone.`;
  if (failed.length === 0) return done;
  const names = failed
    .map(({ path, message }) => `${path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1)} (${message})`)
    .join(", ");
  return `${done} ${failed.length} failed: ${names}.`;
}

/**
 * Filter by status and by a case-insensitive substring of the album path.
 *
 * The path is the only identity a release has, so it is what a search has to
 * work on.
 */
export function filterReleases(
  releases: MonitoredRelease[],
  status: ReleaseHealthStatus | "all",
  query: string,
  group: ReviewGroupId | "all" = "all",
): MonitoredRelease[] {
  const needle = query.trim().toLowerCase();
  return releases.filter((release) => {
    if (status !== "all" && release.status !== status) return false;
    if (group !== "all") {
      if (release.status !== "needs_review" || reviewGroupOf(release.reason).id !== group) return false;
    }
    if (needle === "") return true;
    return release.path.toLowerCase().includes(needle);
  });
}

export type LogLevel = "error" | "warn" | "info" | "debug" | "unknown";

export const LOG_LEVEL_ORDER: LogLevel[] = ["error", "warn", "info", "debug", "unknown"];

export const LOG_LEVEL_LABEL: Record<LogLevel, string> = {
  error: "Error",
  warn: "Warning",
  info: "Info",
  debug: "Debug",
  unknown: "Other",
};

/**
 * Which of our own log levels a line carries.
 *
 * `tracing` writes `LEVEL` as a bare token and often as a `level=INFO`
 * field, so both shapes are matched. Anything unrecognised is `unknown` rather
 * than being assumed to be info: mislabelling an error as info is how a real
 * failure gets filtered out of view.
 */
export function levelOf(line: string): LogLevel {
  const qualified = line.match(/\blevel\s*[=:]\s*"?([A-Za-z]+)"?/);
  const token = qualified?.[1] ?? line.match(/\b(ERROR|FATAL|WARN|INFO|DEBUG|TRACE)\b/)?.[1];
  switch ((token ?? "").toUpperCase()) {
    case "ERROR":
    case "FATAL":
      return "error";
    case "WARN":
    case "WARNING":
      return "warn";
    case "INFO":
      return "info";
    case "DEBUG":
    case "TRACE":
      return "debug";
    default:
      return "unknown";
  }
}

export interface LogLine {
  level: LogLevel;
  text: string;
}

export function parseLog(lines: string[]): LogLine[] {
  return lines.map((text) => ({ level: levelOf(text), text }));
}

/** Filter parsed lines by level and by a case-insensitive substring. */
export function filterLog(
  lines: LogLine[],
  level: LogLevel | "all",
  query: string,
): LogLine[] {
  const needle = query.trim().toLowerCase();
  return lines.filter((line) => {
    if (level !== "all" && line.level !== level) return false;
    if (needle === "") return true;
    return line.text.toLowerCase().includes(needle);
  });
}

/** Counts per level, so a filter can say how much it would show before you click. */
export function levelCounts(lines: LogLine[]): Record<LogLevel, number> {
  const counts: Record<LogLevel, number> = {
    error: 0,
    warn: 0,
    info: 0,
    debug: 0,
    unknown: 0,
  };
  for (const line of lines) counts[line.level] += 1;
  return counts;
}

/**
 * The sentence a person would say instead of the expression.
 *
 * Returns `null` for anything it does not recognise exactly — a confidently
 * wrong schedule description is worse than showing the raw fields, because the
 * reader stops checking.
 */
export function describeCron(expression: string): string | null {
  const fields = expression.trim().split(/\s+/);
  if (fields.length !== 5) return null;
  const [minute, hour, dom, month, dow] = fields as [string, string, string, string, string];

  const fixed = (field: string): number | null =>
    /^\d{1,2}$/.test(field) ? Number(field) : null;
  const every = (field: string): number | null =>
    /^\*$/.test(field) ? 1 : /^\*\/(\d{1,2})$/.test(field) ? Number(field.slice(2)) : null;

  const minuteEvery = every(minute);
  const hourEvery = every(hour);
  const dayNames = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

  // A pure minute interval. `* */2 * * *` deliberately falls through to null:
  // it fires every minute of every second hour, and calling that "every 2 hours"
  // would understate it by a factor of sixty.
  if (minuteEvery !== null && hour === "*" && dom === "*" && month === "*" && dow === "*") {
    return minuteEvery === 1 ? "Every minute" : `Every ${minuteEvery} minutes`;
  }

  const minuteAt = fixed(minute);
  const hourAt = fixed(hour);

  // A fixed minute inside an hourly cadence.
  if (minuteAt !== null && hourEvery !== null && dom === "*" && month === "*" && dow === "*") {
    return hourEvery === 1
      ? `Hourly at minute ${minuteAt}`
      : `Every ${hourEvery} hours at minute ${minuteAt}`;
  }

  // A single time each day, plus the two common narrower cases.
  if (minuteAt !== null && hourAt !== null && month === "*") {
    const time = `${String(hourAt).padStart(2, "0")}:${String(minuteAt).padStart(2, "0")}`;
    if (dom === "*" && dow === "*") return `Every day at ${time}`;
    const weekday = fixed(dow);
    if (dom === "*" && weekday !== null && dayNames[weekday]) {
      return `Every ${dayNames[weekday]} at ${time}`;
    }
    const day = fixed(dom);
    if (day !== null && dow === "*") return `Day ${day} of the month at ${time}`;
  }

  return null;
}


/** Evidence is absent for historical runs; never infer it from today's tags. */
export function runEvidenceLines(item: BackgroundRunItem): string[] {
  const evidence = item.evidence;
  if (!evidence) return ["No diagnostic evidence was retained for this run."];
  const lines = (evidence.providerAttempts ?? []).map((attempt) =>
    `${attempt.provider}: ${attempt.status}${attempt.diagnostic ? ` (${attempt.diagnostic})` : ""}`,
  );
  const diagnostics = [...(evidence.diagnostics ?? [])];
  if (evidence.acoustid && !diagnostics.some((diagnostic) => Array.isArray(diagnostic.trackMatches))) diagnostics.push(evidence.acoustid);
  let candidateBudget = 48;
  for (const diagnostic of diagnostics) {
    if (diagnostic.stage === "coverage") {
      if (evidence.completionBasis === "verified_track_core" && item.status === "healthy"
          && diagnostic.completeTrackCore === true && typeof diagnostic.localFiles === "number"
          && Number.isInteger(diagnostic.localFiles) && diagnostic.localFiles > 0) {
        lines.push(diagnostic.localFiles === 1
          ? "The physical file had a verified title and artists; edition unresolved."
          : `All ${diagnostic.localFiles} physical files had verified titles and artists; edition unresolved.`);
      } else lines.push(`${diagnostic.verifiedTracks}/${diagnostic.localFiles} files verified; ${diagnostic.writtenFiles} written; ${diagnostic.releaseTracks ?? "unknown"} release tracks; album ${diagnostic.completeAlbum ? "complete" : "incomplete"}`);
    } else if (typeof diagnostic.reason === "string") {
      lines.push(diagnostic.reason);
    }
    if (diagnostic.coreReadbackMatched === false) lines.push("Written title or ordered artist credits did not match the verified fields.");
    if (typeof diagnostic.candidateCount === "number") lines.push(`${diagnostic.checkedCandidates ?? 0}/${diagnostic.candidateCount} candidate editions checked`);
    if (Array.isArray(diagnostic.rejections)) lines.push(...diagnostic.rejections.filter((reason): reason is string => typeof reason === "string"));
    if (diagnostic.validationComplete === false) lines.push("Validation unfinished; recording identity remains unresolved.");
    if (Array.isArray(diagnostic.trackMatches)) {
      for (const track of diagnostic.trackMatches) {
        const outcome = track.reason === "recording_fields_consensus" ? "Shared title/artist verified; recording ID unresolved" : track.reason;
        lines.push(`${track.fileName}: ${outcome ?? track.recordingId ?? "unresolved"}${typeof track.score === "number" ? ` (${Math.round(track.score * 100)}%)` : ""}`);
        const candidates: unknown[] = Array.isArray(track.candidates) ? track.candidates : [];
        let shown = 0;
        for (const value of candidates.slice(0, Math.min(16, candidateBudget))) {
          if (!value || typeof value !== "object" || Array.isArray(value)) continue;
          const candidate = value as Record<string, unknown>;
          const text = (value: unknown, fallback: string): string => typeof value === "string" && value.trim() ? (value.length > 240 ? `${value.slice(0, 240)}…` : value) : fallback;
          const title = text(candidate.authoritativeTitle, text(candidate.acousticTitle, "Title unknown"));
          const credits = candidate.artistCredits;
          const artist = Array.isArray(credits) && credits.length && credits.every((credit) => typeof credit === "string" && credit.trim())
            ? `${credits.slice(0, 8).map((credit) => text(credit, "")).join(" / ")}${credits.length > 8 ? ` +${credits.length - 8} credits` : ""}` : "Credits incomplete";
          const score = typeof candidate.score === "number" && Number.isFinite(candidate.score) && candidate.score >= 0 && candidate.score <= 1 ? `; ${Math.round(candidate.score * 100)}%` : "";
          const annotation = text(candidate.disambiguation, "");
          const failure = candidate.detailFailure && typeof candidate.detailFailure === "object" ? candidate.detailFailure as Record<string, unknown> : null;
          const status = failure && typeof failure.status === "number" ? `; HTTP ${failure.status}` : "";
          lines.push(`Candidate: ${title} — ${artist} [${text(candidate.canonicalRecordingId, text(candidate.recordingId, "recording ID unknown"))}]${score}; ${text(candidate.disposition, "unresolved")}${annotation ? `; ${annotation}` : ""}${status}`);
          shown += 1;
          candidateBudget -= 1;
        }
        const omitted = (typeof track.omittedCandidates === "number" && Number.isSafeInteger(track.omittedCandidates) && track.omittedCandidates > 0 ? track.omittedCandidates : 0) + candidates.length - shown;
        if (omitted > 0) lines.push(`Additional candidate details omitted: at least ${omitted}.`);
      }
    }
    if (diagnostic.stage === "configuration" && diagnostic.settings && typeof diagnostic.settings === "object") {
      const settings = diagnostic.settings as Record<string, unknown>;
      lines.push(`Model: ${settings.llmModel ?? "default"}; configuration: ${settings.fingerprint ?? "unavailable"}`);
    }
  }
  if (evidence.retry?.exhausted) lines.push("Automatic retries exhausted; check provider availability before an explicit retry.");
  else if (evidence.retry?.nextAttemptAt) lines.push(`Retry scheduled for ${new Date(evidence.retry.nextAttemptAt * 1000).toISOString()}`);
  return lines.length ? lines : ["No detailed provider evidence was retained."];
}
