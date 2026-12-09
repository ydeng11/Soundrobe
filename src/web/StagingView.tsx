/**
 * Staging for the browser runtime.
 *
 * Raw downloads dropped in the server's staging folder are prepared and
 * imported in the background. This view shows where each one stands and is
 * where a person settles what the server would not guess: approve a release
 * that waits, or retry one that failed.
 *
 * Everything shown is service state. Updates arrive on `staging:event`; a slow
 * poll covers a stream that dropped.
 */

import React from "react";
import {
  STAGING_REASON_LABEL,
  STAGING_STATUS_CLASS,
  STAGING_STATUS_LABEL,
  isNotConfigured,
  stagingRows,
  upsertItem,
  type StagingRow,
} from "./staging";
import { relativeTime } from "./monitoring";
import {
  approveStaging,
  listStaging,
  prepareStagingNow,
  retryStaging,
  subscribeStagingEvents,
  type StagingEvent,
  type StagingItem,
  type StagingList,
} from "../shared/web-adapter";

export interface StagingViewProps {
  /** Injected for tests. */
  load?: () => Promise<StagingList>;
  prepareNow?: () => Promise<{ started: boolean }>;
  approve?: (id: string, folder?: string) => Promise<unknown>;
  /** `password` is typed for one locked archive and tried on it only. */
  retry?: (id: string, password?: string) => Promise<unknown>;
  subscribe?: (callback: (event: StagingEvent) => void) => () => void;
  /** Poll interval; 0 disables polling (used by tests). */
  refreshMs?: number;
}

interface Notice {
  message: string;
  failed: boolean;
}

function messageOf(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}

function detailText(row: StagingRow): string {
  if (row.status === "review" && row.reason) {
    return [STAGING_REASON_LABEL[row.reason], row.detail].filter(Boolean).join(" ");
  }
  if (row.status === "imported" && row.destination) return `Imported to ${row.destination}`;
  if (row.status === "duplicate" && row.kept) return `Kept ${row.kept}`;
  return row.detail ?? "";
}

const SCANNING_POLL_MS = 2_000;

/** Imported and parked releases need nothing more, so they live under History. */
const SETTLED: ReadonlySet<StagingRow["status"]> = new Set(["imported", "duplicate"]);

// Module-level so their identity is stable: the load and subscribe effects depend on them.
const defaultLoad = () => listStaging();
const defaultPrepareNow = () => prepareStagingNow();
const defaultApprove = (id: string, folder?: string) => approveStaging(id, folder);
const defaultRetry = (id: string, password?: string) => retryStaging(id, password);
const defaultSubscribe = (callback: (event: StagingEvent) => void) =>
  subscribeStagingEvents(callback);

export function StagingView({
  load = defaultLoad,
  prepareNow = defaultPrepareNow,
  approve = defaultApprove,
  retry = defaultRetry,
  subscribe = defaultSubscribe,
  refreshMs = 15_000,
}: StagingViewProps) {
  const [items, setItems] = React.useState<StagingItem[] | null>(null);
  const [scanning, setScanning] = React.useState(false);
  const [notConfigured, setNotConfigured] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [notice, setNotice] = React.useState<Notice | null>(null);
  const [busyKey, setBusyKey] = React.useState<string | null>(null);
  const [lastUpdated, setLastUpdated] = React.useState<Date | null>(null);
  const [passwords, setPasswords] = React.useState<Record<string, string>>({});
  const [showHistory, setShowHistory] = React.useState(false);

  const refresh = React.useCallback(async () => {
    try {
      const list = await load();
      setItems(list.items);
      setScanning(list.scanning);
      setError(null);
      setNotConfigured(false);
      setLastUpdated(new Date());
    } catch (reason) {
      const message = messageOf(reason);
      if (isNotConfigured(message)) {
        setNotConfigured(true);
        setError(null);
      } else {
        setError(message);
      }
    }
  }, [load]);

  React.useEffect(() => {
    void refresh();
  }, [refresh]);

  React.useEffect(() => {
    if (notConfigured) return undefined;
    let unsubscribe: (() => void) | undefined;
    try {
      unsubscribe = subscribe((event) => {
        setItems((current) => upsertItem(current ?? [], event.item));
        setLastUpdated(new Date());
      });
    } catch {
      // No event stream: the poll below still keeps the list current.
    }
    return () => unsubscribe?.();
  }, [subscribe, notConfigured]);

  // Events carry item changes but not the scan flag, so poll briskly while a
  // scan runs to see it end.
  const pollMs = scanning ? SCANNING_POLL_MS : refreshMs;
  React.useEffect(() => {
    if (!pollMs || notConfigured) return undefined;
    const timer = window.setInterval(() => void refresh(), pollMs);
    return () => window.clearInterval(timer);
  }, [refresh, pollMs, notConfigured]);

  const rows = React.useMemo(() => stagingRows(items ?? []), [items]);
  const activeRows = rows.filter((row) => !SETTLED.has(row.status));
  const historyRows = rows.filter((row) => SETTLED.has(row.status));
  const shownRows = showHistory ? historyRows : activeRows;
  const waiting = rows.filter((row) => row.canApprove).length;

  const act = async (key: string, work: () => Promise<string>) => {
    setBusyKey(key);
    setNotice(null);
    try {
      setNotice({ message: await work(), failed: false });
    } catch (reason) {
      setNotice({ message: messageOf(reason), failed: true });
    } finally {
      setBusyKey(null);
      void refresh();
    }
  };

  const handlePrepareNow = () =>
    act("prepare", async () => {
      const { started } = await prepareNow();
      return started
        ? "Scanning the staging folder. New downloads appear here as they are found."
        : "A scan is already running.";
    });

  const handleApprove = (row: StagingRow) =>
    act(row.key, async () => {
      const result = await approve(row.itemId, row.releaseName ?? undefined);
      const destination = (result as { destination?: string } | undefined)?.destination;
      return destination ? `Imported to ${destination}.` : "Imported.";
    });

  const handleRetry = (row: StagingRow) =>
    act(row.key, async () => {
      await retry(row.itemId);
      return `Retrying ${row.entry}.`;
    });

  const handleUnlock = (row: StagingRow) => {
    const password = passwords[row.key] ?? "";
    if (!password) return;
    setPasswords((current) => ({ ...current, [row.key]: "" }));
    return act(row.key, async () => {
      await retry(row.itemId, password);
      return `Trying the password on ${row.entry}.`;
    });
  };

  return (
    <div className="sr-pane sr-staging" data-testid="staging">
      <div className="sr-toolbar sr-page-header">
        <div className="sr-page-heading">
          <h1 className="sr-section__title">Staging</h1>
          <p className="sr-page-subtitle">
            Downloads dropped in the staging folder are prepared and imported automatically.
            Anything the server would not guess waits here for approval.
          </p>
        </div>
        <div className="sr-page-actions">
          {lastUpdated && (
            <span className="sr-freshness" data-testid="staging-freshness">
              Updated {relativeTime(lastUpdated.toISOString())}
            </span>
          )}
          <button
            type="button"
            className="sr-btn sr-btn--primary"
            disabled={notConfigured || busyKey !== null || scanning}
            onClick={() => void handlePrepareNow()}
          >
            {scanning ? "Scanning…" : "Prepare now"}
          </button>
          <button type="button" className="sr-btn" disabled={busyKey !== null} onClick={() => void refresh()}>
            {error ? "Retry refresh" : "Refresh"}
          </button>
        </div>
      </div>

      <p className="sr-sr-only" role="status" aria-live="polite" data-testid="staging-live">
        {waiting > 0 ? `${waiting} releases wait for approval.` : "No release waits for approval."}
      </p>

      <div className="sr-page-feedback">
        {error && (
          <p className="sr-banner sr-banner--error" role="alert">
            Could not load Staging. {error}
          </p>
        )}
        {notice && (
          <p
            className={`sr-banner sr-banner--${notice.failed ? "error" : "notice"}`}
            role={notice.failed ? "alert" : "status"}
            data-testid="staging-notice"
          >
            {notice.message}
          </p>
        )}
      </div>

      {notConfigured ? (
        <div className="sr-empty" data-testid="staging-not-configured">
          <p className="sr-empty__title">Staging is not set up</p>
          <p className="sr-empty__body">
            Set SOUNDROBE_STAGING_DIR on the server to a folder outside the music library, then
            restart it.
          </p>
        </div>
      ) : items === null ? (
        <p className="sr-empty__body">Loading staging…</p>
      ) : rows.length === 0 ? (
        <div className="sr-empty" data-testid="staging-empty">
          <p className="sr-empty__title">Nothing in staging</p>
          <p className="sr-empty__body">
            Drop an album folder, archive, SACD ISO or single-file album image in the staging
            folder. It is picked up once it stops changing.
          </p>
        </div>
      ) : (
        <>
          <div className="sr-staging__filters" role="group" aria-label="Staging view">
            <button type="button" className="sr-btn" aria-pressed={!showHistory} onClick={() => setShowHistory(false)}>
              Active ({activeRows.length})
            </button>
            <button type="button" className="sr-btn" aria-pressed={showHistory} onClick={() => setShowHistory(true)}>
              History ({historyRows.length})
            </button>
          </div>
          {shownRows.length === 0 ? (
            <div className="sr-empty" data-testid={showHistory ? "staging-history-empty" : "staging-settled"}>
              <p className="sr-empty__title">
                {showHistory ? "Nothing imported yet" : "Nothing needs your attention"}
              </p>
              <p className="sr-empty__body">
                {showHistory
                  ? "Imported and parked releases are listed here once they settle."
                  : "Imported and parked releases are under History."}
              </p>
            </div>
          ) : (
            <div className="sr-table-wrap">
              <table className="sr-table sr-table--log sr-table--releases">
                <thead>
                  <tr>
                    <th scope="col">Release</th>
                    <th scope="col">Status</th>
                    <th scope="col">Details</th>
                    <th scope="col">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {shownRows.map((row) => (
                    <tr key={row.key} data-testid="staging-row">
                      <td className="sr-release-identity">
                        <span className="sr-release-name-wrap">
                          <span className="sr-cell--primary">{row.title}</span>
                          <span className="sr-cell--muted sr-release-path" title={row.entry}>
                            {[
                              row.entry,
                              row.tracks > 0 ? `${row.tracks} tracks` : null,
                              row.quality,
                            ]
                              .filter(Boolean)
                              .join(" · ")}
                          </span>
                        </span>
                      </td>
                      <td className="sr-release-state">
                        <span className={`sr-badge ${STAGING_STATUS_CLASS[row.status]}`}>
                          {STAGING_STATUS_LABEL[row.status]}
                        </span>
                      </td>
                      <td className="sr-cell--muted sr-run-summary" title={detailText(row)}>
                        {detailText(row) || "—"}
                      </td>
                      <td className="sr-release-actions">
                        <div>
                          {row.canApprove && (
                            <button
                              type="button"
                              className="sr-btn sr-btn--primary"
                              disabled={busyKey !== null}
                              aria-label={`Approve ${row.title}`}
                              data-testid={`staging-approve-${row.key}`}
                              onClick={() => void handleApprove(row)}
                            >
                              Approve
                            </button>
                          )}
                          {row.canRetry && row.reason === "password-required" ? (
                            <form
                              className="sr-staging-unlock"
                              onSubmit={(event) => {
                                event.preventDefault();
                                void handleUnlock(row);
                              }}
                            >
                              <input
                                className="sr-input"
                                type="password"
                                autoComplete="off"
                                aria-label={`Password for ${row.entry}`}
                                placeholder="Archive password"
                                value={passwords[row.key] ?? ""}
                                disabled={busyKey !== null}
                                onChange={(event) =>
                                  setPasswords((current) => ({ ...current, [row.key]: event.target.value }))
                                }
                              />
                              <button
                                type="submit"
                                className="sr-btn sr-btn--primary"
                                disabled={busyKey !== null || !passwords[row.key]}
                                aria-label={`Unlock ${row.entry}`}
                              >
                                Unlock
                              </button>
                            </form>
                          ) : row.canRetry && (
                            <button
                              type="button"
                              className="sr-btn"
                              disabled={busyKey !== null}
                              aria-label={`Retry ${row.entry}`}
                              data-testid={`staging-retry-${row.key}`}
                              onClick={() => void handleRetry(row)}
                            >
                              Retry
                            </button>
                          )}
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </>
      )}
    </div>
  );
}
