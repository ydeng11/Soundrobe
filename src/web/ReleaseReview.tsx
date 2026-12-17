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
  const [open, setOpen] = React.useState(false);
  const [evidence, setEvidence] = React.useState<EvidenceState>(null);
  const requested = React.useRef(false);
  const tooltipId = React.useId();

  const show = () => {
    setOpen(true);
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
      <span
        className="sr-release-tip"
        onMouseEnter={show}
        onMouseLeave={() => setOpen(false)}
      >
        <button
          type="button"
          className="sr-release-tip__trigger"
          aria-describedby={open ? tooltipId : undefined}
          onFocus={show}
          onBlur={() => setOpen(false)}
          onKeyDown={(event) => {
            if (event.key === "Escape") setOpen(false);
          }}
        >
          Details
          <span className="sr-sr-only"> about {group.title}</span>
        </button>
        {open && (
          <span id={tooltipId} role="tooltip" className="sr-release-tip__body">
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
            <span className="sr-release-tip__section">
              {actions.map((action) => (
                <span key={action}>{actionLine(action, release)}</span>
              ))}
            </span>
            {release.reason && (
              <span className="sr-release-tip__code" data-testid="release-code">
                {release.reason}
              </span>
            )}
          </span>
        )}
      </span>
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
