/**
 * What the operator sees of one album waiting on review: a plain group title
 * and a details tooltip holding what they need to decide. The tooltip follows
 * the accessible pattern of the settings page: a focusable trigger, a
 * `role="tooltip"` described-by target, open on hover and focus, Escape closes.
 */

import React from "react";
import type { MonitoredRelease } from "../shared/web-adapter";
import {
  findingLabel,
  isLayoutReason,
  reasonLabel,
  reviewGroupOf,
  runEvidenceLines,
  type ReviewAction,
} from "./monitoring";

const PROPOSED_TRACKS_SHOWN = 5;
const EVIDENCE_LINES_SHOWN = 8;
/** 26rem, the body's width wherever the window allows it. */
const TIP_WIDTH = 416;
const TIP_MARGIN = 12;
const TIP_GAP = 6;
/** Below the trigger is preferred while at least this much room remains. */
const TIP_ROOM = 240;

export interface TooltipPlace {
  top?: number;
  bottom?: number;
  left: number;
  width: number;
  maxHeight: number;
}

/**
 * Where the details open, in window coordinates. The rows sit in a scrolling
 * table that clips anything positioned inside it, so the body is pinned to the
 * window: below the trigger, or above it when below has less room, and never
 * past either edge.
 */
export function placeTooltip(
  trigger: { top: number; bottom: number; left: number },
  viewport: { width: number; height: number },
  tipWidth = TIP_WIDTH,
): TooltipPlace {
  const width = Math.min(tipWidth, viewport.width - 2 * TIP_MARGIN);
  const left = Math.max(TIP_MARGIN, Math.min(trigger.left, viewport.width - TIP_MARGIN - width));
  const below = viewport.height - trigger.bottom - TIP_GAP - TIP_MARGIN;
  const above = trigger.top - TIP_GAP - TIP_MARGIN;
  return below >= TIP_ROOM || below >= above
    ? { top: trigger.bottom + TIP_GAP, left, width, maxHeight: below }
    : { bottom: viewport.height - trigger.top + TIP_GAP, left, width, maxHeight: above };
}

/** What each action does, in the words the operator will see on its button. */
function actionLine(action: ReviewAction, release: MonitoredRelease): string {
  switch (action) {
    case "accept":
      return release.proposal
        ? "Accept: write the AI's titles and artists to the files."
        : "Accept: open the fix and see what it would change before anything moves.";
    case "retry":
      return "Retry: tag this album again at the next background pass.";
    case "edit":
      return "Edit tags: open the album and fix the tags by hand.";
    case "done":
      return "Mark done: close this review. No files change.";
  }
}

export type EvidenceState = { lines: string[] } | { error: string } | null;

/**
 * A focusable trigger with a described-by body pinned to the window, open on
 * hover and focus. `onOpen` runs each time it opens, for content fetched on
 * first look.
 */
export function DetailsTip({
  label,
  srLabel,
  onOpen,
  children,
}: {
  label: string;
  /** Appended to the trigger's name for screen readers, so "Details" says what it is about. */
  srLabel: string;
  onOpen?: () => void;
  children: React.ReactNode;
}) {
  const [place, setPlace] = React.useState<TooltipPlace | null>(null);
  const open = place !== null;
  const trigger = React.useRef<HTMLButtonElement>(null);
  const body = React.useRef<HTMLSpanElement>(null);
  const tooltipId = React.useId();

  // A pinned body would stay put while its trigger scrolls away, so scrolling
  // closes it; scrolling the body's own overflow does not.
  React.useEffect(() => {
    if (!open) return;
    const close = (event: Event) => {
      if (event.target instanceof Node && body.current?.contains(event.target)) return;
      setPlace(null);
    };
    window.addEventListener("scroll", close, true);
    window.addEventListener("resize", close);
    return () => {
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("resize", close);
    };
  }, [open]);

  const show = () => {
    const rect = trigger.current?.getBoundingClientRect();
    if (!rect) return;
    setPlace(placeTooltip(rect, { width: window.innerWidth, height: window.innerHeight }));
    onOpen?.();
  };

  return (
    <span className="sr-release-tip" onMouseEnter={show} onMouseLeave={() => setPlace(null)}>
      <button
        ref={trigger}
        type="button"
        className="sr-release-tip__trigger"
        aria-describedby={open ? tooltipId : undefined}
        onFocus={show}
        onBlur={() => setPlace(null)}
        onKeyDown={(event) => {
          if (event.key === "Escape") setPlace(null);
        }}
      >
        {label}{" "}
        <span className="sr-sr-only">{srLabel}</span>
      </button>
      {place && (
        <span ref={body} id={tooltipId} role="tooltip" className="sr-release-tip__body" style={place}>
          {children}
        </span>
      )}
    </span>
  );
}

export function ReleaseReviewDetails({
  release,
  actions,
  loadLines,
}: {
  release: MonitoredRelease;
  actions: ReviewAction[];
  /** The last run's evidence as lines, fetched when the details first open. */
  loadLines: (path: string) => Promise<string[]>;
}) {
  const group = reviewGroupOf(release.reason);
  const [evidence, setEvidence] = React.useState<EvidenceState>(null);
  const requested = React.useRef(false);

  const loadEvidence = () => {
    if (requested.current) return;
    requested.current = true;
    loadLines(release.path).then(
      (lines) => setEvidence({ lines }),
      (reason) => {
        requested.current = false;
        setEvidence({ error: reason instanceof Error ? reason.message : String(reason) });
      },
    );
  };

  const showReason =
    Boolean(release.reason) && !(release.finding && isLayoutReason(release.reason ?? ""));
  const { proposal } = release;

  return (
    <>
      <span className="sr-release-group" data-testid="release-group">
        {group.title}
      </span>
      <DetailsTip label="Details" srLabel={`about ${group.title}`} onOpen={loadEvidence}>
        <strong className="sr-release-tip__title">{group.title}</strong>
        <span>{group.summary}</span>
        <span>{group.advice}</span>
        {showReason && release.reason && (
          <span data-testid="release-reason">{reasonLabel(release.reason)}</span>
        )}
        {release.finding && (
          <span data-testid="release-finding">{findingLabel(release.finding)}</span>
        )}
        {proposal && (
          <span className="sr-release-tip__section">
            <span>
              AI suggestion
              {proposal.confidence !== null &&
                ` (${Math.round(proposal.confidence * 100)}% confident)`}
              :
            </span>
            {proposal.tracks.slice(0, PROPOSED_TRACKS_SHOWN).map((track, index) => (
              <span key={index}>
                {track.title ?? "(title unchanged)"} — {track.artist ?? "(artist unchanged)"}
              </span>
            ))}
            {proposal.tracks.length > PROPOSED_TRACKS_SHOWN && (
              <span>…and {proposal.tracks.length - PROPOSED_TRACKS_SHOWN} more tracks</span>
            )}
          </span>
        )}
        <span className="sr-release-tip__section" data-testid="release-evidence">
          <span>Last run:</span>
          {evidence === null && <span>Loading…</span>}
          {evidence && "error" in evidence && (
            <span>Could not load the last run: {evidence.error}</span>
          )}
          {evidence &&
            "lines" in evidence &&
            evidence.lines.slice(0, EVIDENCE_LINES_SHOWN).map((line, index) => (
              <span key={index}>{line}</span>
            ))}
          {evidence && "lines" in evidence && evidence.lines.length > EVIDENCE_LINES_SHOWN && (
            <span>…and {evidence.lines.length - EVIDENCE_LINES_SHOWN} more lines in the run history</span>
          )}
        </span>
        {actions.length > 0 && (
          <span className="sr-release-tip__section">
            {actions.map((action) => (
              <span key={action}>{actionLine(action, release)}</span>
            ))}
          </span>
        )}
        {release.reason && (
          <span className="sr-release-tip__code" data-testid="release-code">
            {release.reason}
          </span>
        )}
      </DetailsTip>
    </>
  );
}

/** Evidence of a release's latest run, worded as the run history words it. */
export function evidenceLines(
  release: MonitoredRelease,
  evidence: Parameters<typeof runEvidenceLines>[0]["evidence"] | null,
): string[] {
  return runEvidenceLines({
    path: release.path,
    status: release.status,
    reason: release.reason,
    evidence: evidence ?? undefined,
  });
}
