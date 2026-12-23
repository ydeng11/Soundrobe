/** Banners for Soundrobe's own state files that were reset or cannot be used. */

import React from "react";
import type { StateFile, StateNotice } from "../shared/desktop-api";
import { describeStateNotice, useStateNotices } from "../state/useStateNotices";

/** Resets the user has dismissed in this browser, by where the old file went. */
const DISMISSED_KEY = "soundrobe.web.dismissedResets";

function loadDismissed(): string[] {
  try {
    const parsed: unknown = JSON.parse(window.localStorage.getItem(DISMISSED_KEY) ?? "[]");
    return Array.isArray(parsed) ? parsed.filter((path) => typeof path === "string") : [];
  } catch {
    return [];
  }
}

export interface StateNoticesProps {
  /** The files that affect the page the banners are on. */
  files: StateFile[];
  /** Injected for tests. */
  load?: () => Promise<StateNotice[]>;
}

export function StateNotices({ files, load }: StateNoticesProps) {
  const notices = useStateNotices(load);
  const [dismissed, setDismissed] = React.useState(loadDismissed);

  const dismiss = (movedTo: string) => {
    const next = [...dismissed, movedTo];
    setDismissed(next);
    try {
      window.localStorage.setItem(DISMISSED_KEY, JSON.stringify(next));
    } catch {
      // Storage is blocked: it stays dismissed until the page is reloaded.
    }
  };

  return (
    <>
      {notices
        .filter((notice) => files.includes(notice.file))
        .filter((notice) => notice.problem === "held" || !dismissed.includes(notice.movedTo))
        .map((notice) => {
          const { title, body } = describeStateNotice(notice);
          return (
            <div
              key={notice.file}
              className="sr-banner sr-banner--error"
              role="status"
              data-testid="state-notice"
            >
              <span className="sr-banner__text">
                <strong>{title}</strong> {body}
              </span>
              {notice.problem === "set-aside" && (
                <button
                  type="button"
                  className="sr-btn"
                  aria-label={`Dismiss: ${title}`}
                  onClick={() => dismiss(notice.movedTo)}
                >
                  Dismiss
                </button>
              )}
            </div>
          );
        })}
    </>
  );
}
