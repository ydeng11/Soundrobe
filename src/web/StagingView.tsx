/**
 * Staging for the browser runtime.
 *
 * Raw downloads dropped in the `_inbox` folder of the server's staging folder
 * are prepared and imported in the background. This view shows where each one stands and is
 * where a person settles what the server would not guess: approve a release
 * that waits, or retry one that failed.
 *
 * Everything shown is service state. Updates arrive on `staging:event`; a slow
 * poll covers a stream that dropped.
 */

import React from "react";
import {
  STAGING_REASON_LABEL,
  copiesRemovedMessage,
  STAGING_STATUS_CLASS,
  duplicateGroups,
  duplicateResolvedMessage,
  isDuplicateCopy,
  isNotConfigured,
  layoutRows,
  needsArtist,
  stagingRows,
  statusLabel,
  upsertItem,
  type DuplicateGroup,
  type StagingRow,
} from "./staging";
import { relativeTime } from "./monitoring";
import { StateNotices } from "./StateNotices";
import {
  approveStaging,
  keepStagingBoth,
  keepStagingThis,
  listStaging,
  prepareStagingNow,
  removeStagingCopies,
  removeStagingDuplicate,
  retryStaging,
  setStagingArtist,
  subscribeStagingEvents,
  type StagingCopiesRemoved,
  type StagingEvent,
  type StagingItem,
  type StagingList,
  type StagingResolved,
} from "../shared/web-adapter";

export interface StagingViewProps {
  /** Injected for tests. */
  load?: () => Promise<StagingList>;
  prepareNow?: () => Promise<{ started: boolean }>;
  approve?: (id: string, folder?: string) => Promise<unknown>;
  /** Moves the worse copy of each duplicated track aside. */
  removeCopies?: (id: string, folder?: string) => Promise<StagingCopiesRemoved>;
  /** Moves a release that waits as a duplicate to `.duplicates`. */
  removeDuplicate?: (id: string, folder?: string) => Promise<StagingResolved>;
  /** The release is a different recording: it becomes ready to import. */
  keepBoth?: (id: string, folder?: string) => Promise<StagingResolved>;
  /** Makes the release the copy that stays, over a waiting release. */
  keepThis?: (id: string, folder?: string) => Promise<StagingResolved>;
  /** Files a release with no artist under the one typed, then decides it again. */
  setArtist?: (id: string, artist: string, folder?: string) => Promise<StagingResolved>;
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
const defaultRemoveCopies = (id: string, folder?: string) => removeStagingCopies(id, folder);
const defaultRemoveDuplicate = (id: string, folder?: string) => removeStagingDuplicate(id, folder);
const defaultKeepBoth = (id: string, folder?: string) => keepStagingBoth(id, folder);
const defaultKeepThis = (id: string, folder?: string) => keepStagingThis(id, folder);
const defaultSetArtist = (id: string, artist: string, folder?: string) =>
  setStagingArtist(id, artist, folder);
const defaultRetry = (id: string, password?: string) => retryStaging(id, password);
const defaultSubscribe = (callback: (event: StagingEvent) => void) =>
  subscribeStagingEvents(callback);

export function StagingView({
  load = defaultLoad,
  prepareNow = defaultPrepareNow,
  approve = defaultApprove,
  removeCopies = defaultRemoveCopies,
  removeDuplicate = defaultRemoveDuplicate,
  keepBoth = defaultKeepBoth,
  keepThis = defaultKeepThis,
  setArtist = defaultSetArtist,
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
  const [artists, setArtists] = React.useState<Record<string, string>>({});
  const [showHistory, setShowHistory] = React.useState(false);
  const [selected, setSelected] = React.useState<ReadonlySet<string>>(new Set());
  const [confirmingRemoveAll, setConfirmingRemoveAll] = React.useState(false);
  const confirmRemoveAllRef = React.useRef<HTMLButtonElement>(null);

  // Every reload and pushed event takes a number; a reload whose number is no
  // longer the latest answered after newer news and must not overwrite it.
  const refreshGeneration = React.useRef(0);
  const refresh = React.useCallback(async () => {
    const generation = ++refreshGeneration.current;
    try {
      const list = await load();
      setScanning(list.scanning);
      // Events carry no scan flag, so only the items wait for a newer reload.
      if (generation !== refreshGeneration.current) return;
      setItems(list.items);
      setError(null);
      setNotConfigured(false);
      setLastUpdated(new Date());
    } catch (reason) {
      if (generation !== refreshGeneration.current) return;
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
        refreshGeneration.current += 1;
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
  const groups = React.useMemo(() => duplicateGroups(activeRows), [activeRows]);
  const duplicateCopies = activeRows.filter(isDuplicateCopy);
  const toCheck = activeRows.filter((row) => row.canRetry && row.reason === "recovered");
  const approvable = rows.filter((row) => row.canApprove);
  const waiting = approvable.length;
  const chosen = approvable.filter((row) => selected.has(row.key));
  const toggle = (key: string) =>
    setSelected((current) => {
      const next = new Set(current);
      if (!next.delete(key)) next.add(key);
      return next;
    });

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

  // One at a time, so the write queue sees one import after another; a refusal
  // is reported and the rest still go.
  const handleApproveSelected = () =>
    act("approve-selected", async () => {
      const failures: string[] = [];
      for (const row of chosen) {
        try {
          await approve(row.itemId, row.releaseName ?? undefined);
        } catch (reason) {
          failures.push(`${row.title}: ${messageOf(reason)}`);
        }
      }
      setSelected(new Set());
      const summary = `Imported ${chosen.length - failures.length} of ${chosen.length}.`;
      if (failures.length) throw new Error([summary, ...failures].join(" "));
      return summary;
    });

  const handleRemoveCopies = (row: StagingRow) =>
    act(row.key, async () =>
      copiesRemovedMessage(await removeCopies(row.itemId, row.releaseName ?? undefined)),
    );

  const handleRemoveDuplicate = (row: StagingRow) =>
    act(row.key, async () => {
      await removeDuplicate(row.itemId, row.releaseName ?? undefined);
      return `Moved ${row.title} to .duplicates. Nothing was deleted.`;
    });

  const handleKeepBoth = (row: StagingRow) =>
    act(row.key, async () =>
      duplicateResolvedMessage(row.title, await keepBoth(row.itemId, row.releaseName ?? undefined)),
    );

  const handleKeepThis = (row: StagingRow) =>
    act(row.key, async () =>
      duplicateResolvedMessage(row.title, await keepThis(row.itemId, row.releaseName ?? undefined)),
    );

  // One at a time, so the write queue sees one move after another; a refusal
  // is reported and the rest still go.
  const removeAll = async (copies: StagingRow[]) => {
    const failures: string[] = [];
    for (const copy of copies) {
      try {
        await removeDuplicate(copy.itemId, copy.releaseName ?? undefined);
      } catch (reason) {
        failures.push(`${copy.title}: ${messageOf(reason)}`);
      }
    }
    const summary = `Moved ${copies.length - failures.length} of ${copies.length} duplicates to .duplicates.`;
    if (failures.length) throw new Error([summary, ...failures].join(" "));
    return summary;
  };

  const handleRemoveOthers = (group: DuplicateGroup) =>
    act(`group:${group.keptPath}`, () => removeAll(group.copies));

  const handleConfirmRemoveAll = () => {
    setConfirmingRemoveAll(false);
    return act("remove-all", () => removeAll(duplicateCopies));
  };

  React.useEffect(() => {
    if (confirmingRemoveAll) confirmRemoveAllRef.current?.focus();
  }, [confirmingRemoveAll]);

  // The confirm closes on its own once nothing waits as a duplicate.
  React.useEffect(() => {
    if (duplicateCopies.length === 0) setConfirmingRemoveAll(false);
  }, [duplicateCopies.length]);

  const handleRetry = (row: StagingRow) =>
    act(row.key, async () => {
      await retry(row.itemId);
      return row.reason === "recovered" ? `Checking ${row.entry}.` : `Retrying ${row.entry}.`;
    });

  const handleCheckAll = () =>
    act("check-all", async () => {
      const failures: string[] = [];
      for (const row of toCheck) {
        try {
          await retry(row.itemId);
        } catch (reason) {
          failures.push(`${row.entry}: ${messageOf(reason)}`);
        }
      }
      const summary = `Checking ${toCheck.length - failures.length} of ${toCheck.length}.`;
      if (failures.length) throw new Error([summary, ...failures].join(" "));
      return summary;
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

  const handleSetArtist = (row: StagingRow) => {
    const artist = (artists[row.key] ?? "").trim();
    if (!artist) return;
    setArtists((current) => ({ ...current, [row.key]: "" }));
    return act(row.key, async () =>
      duplicateResolvedMessage(
        row.title,
        await setArtist(row.itemId, artist, row.releaseName ?? undefined),
      ),
    );
  };

  const groupHeading = (group: DuplicateGroup) => (
    <tr
      key={`heading:${group.keptPath}`}
      className="sr-staging-dupgroup"
      data-testid="staging-duplicate-group"
      data-group={group.keptPath}
    >
      <th scope="rowgroup" colSpan={4}>
        <span className="sr-cell--primary">{group.copies.length + 1} copies of one album</span>
        <span className="sr-cell--muted"> · keep one, the others move aside</span>
        {!group.kept && (
          <span className="sr-cell--muted sr-staging-keptat" title={group.keptPath}>
            Kept: {group.keptPath}
          </span>
        )}
      </th>
      <td className="sr-release-actions">
        <div>
          <button
            type="button"
            className="sr-btn"
            disabled={busyKey !== null}
            title={`Move ${group.copies.length} other ${group.copies.length === 1 ? "copy" : "copies"} to .duplicates, keeping ${group.keptPath}`}
            onClick={() => void handleRemoveOthers(group)}
          >
            Remove the others
          </button>
        </div>
      </td>
    </tr>
  );

  const renderRow = (row: StagingRow, role?: "kept" | "copy", group?: DuplicateGroup) => (
    <tr
      key={row.key}
      data-testid="staging-row"
      className={role ? "sr-staging-row--grouped" : undefined}
    >
      <td className="sr-staging__select">
        {row.canApprove && (
          <input
            type="checkbox"
            aria-label={`Select ${row.title}`}
            checked={selected.has(row.key)}
            disabled={busyKey !== null}
            onChange={() => toggle(row.key)}
          />
        )}
      </td>
      <td className="sr-release-identity">
        <span className="sr-release-name-wrap">
          <span className="sr-cell--primary">
            {row.title}
            {role === "kept" && (
              <span className="sr-badge sr-badge--success sr-staging-kept">Kept</span>
            )}
          </span>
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
          {statusLabel(row)}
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
          {role === "copy" && group && (
            <>
              {group.kept && (
                <button
                  type="button"
                  className="sr-btn"
                  disabled={busyKey !== null}
                  aria-label={`Keep this ${row.title}`}
                  title="Keep this copy instead; the one that stays then waits as its duplicate"
                  data-testid={`staging-keep-this-${row.key}`}
                  onClick={() => void handleKeepThis(row)}
                >
                  Keep this
                </button>
              )}
              <button
                type="button"
                className="sr-btn"
                disabled={busyKey !== null}
                aria-label={`Keep both ${row.title}`}
                title="A different recording: keep every copy and stop flagging this pair"
                data-testid={`staging-keep-both-${row.key}`}
                onClick={() => void handleKeepBoth(row)}
              >
                Keep both
              </button>
              <button
                type="button"
                className="sr-btn"
                disabled={busyKey !== null}
                aria-label={`Remove duplicate ${row.title}`}
                title="Move this copy to .duplicates; nothing is deleted"
                data-testid={`staging-remove-duplicate-${row.key}`}
                onClick={() => void handleRemoveDuplicate(row)}
              >
                Remove duplicate
              </button>
            </>
          )}
          {row.reason === "duplicate-tracks" && row.releaseName !== null && (
            <button
              type="button"
              className="sr-btn"
              disabled={busyKey !== null}
              aria-label={`Remove copies from ${row.title}`}
              data-testid={`staging-remove-copies-${row.key}`}
              onClick={() => void handleRemoveCopies(row)}
            >
              Remove copies
            </button>
          )}
          {needsArtist(row) && (
            <form
              className="sr-staging-unlock"
              onSubmit={(event) => {
                event.preventDefault();
                void handleSetArtist(row);
              }}
            >
              <input
                className="sr-input"
                type="text"
                autoComplete="off"
                aria-label={`Artist for ${row.title}`}
                placeholder="Artist"
                value={artists[row.key] ?? ""}
                disabled={busyKey !== null}
                onChange={(event) =>
                  setArtists((current) => ({ ...current, [row.key]: event.target.value }))
                }
              />
              <button
                type="submit"
                className="sr-btn sr-btn--primary"
                disabled={busyKey !== null || !(artists[row.key] ?? "").trim()}
                aria-label={`Set artist for ${row.title}`}
                data-testid={`staging-set-artist-${row.key}`}
              >
                Set artist
              </button>
            </form>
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
              aria-label={
                row.reason === "recovered" ? `Check ${row.entry} again` : `Retry ${row.entry}`
              }
              data-testid={`staging-retry-${row.key}`}
              onClick={() => void handleRetry(row)}
            >
              {row.reason === "recovered" ? "Check again" : "Retry"}
            </button>
          )}
        </div>
      </td>
      </tr>
  );

  return (
    <div className="sr-pane sr-staging" data-testid="staging">
      <div className="sr-toolbar sr-page-header">
        <div className="sr-page-heading">
          <h1 className="sr-section__title">Staging</h1>
          <p className="sr-page-subtitle">
            Downloads dropped in the staging folder's _inbox are prepared here. Releases wait on
            this page, filed as Artist/Album like the library, until you approve them, unless
            the server imports clean ones automatically.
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
          {duplicateCopies.length > 0 && !showHistory && (
            <button
              type="button"
              className="sr-btn"
              data-testid="staging-remove-all"
              disabled={busyKey !== null || confirmingRemoveAll}
              onClick={() => setConfirmingRemoveAll(true)}
            >
              Remove all duplicates ({duplicateCopies.length})
            </button>
          )}
          {toCheck.length > 0 && !showHistory && (
            <button
              type="button"
              className="sr-btn"
              disabled={busyKey !== null}
              onClick={() => void handleCheckAll()}
            >
              Check all again ({toCheck.length})
            </button>
          )}
          {chosen.length > 0 && (
            <button
              type="button"
              className="sr-btn sr-btn--primary"
              disabled={busyKey !== null}
              onClick={() => void handleApproveSelected()}
            >
              Approve selected ({chosen.length})
            </button>
          )}
          <button type="button" className="sr-btn" disabled={busyKey !== null} onClick={() => void refresh()}>
            {error ? "Retry refresh" : "Refresh"}
          </button>
        </div>
      </div>

      <p className="sr-sr-only" role="status" aria-live="polite" data-testid="staging-live">
        {waiting > 0 ? `${waiting} releases wait for approval.` : "No release waits for approval."}
      </p>

      <div className="sr-page-feedback">
        <StateNotices files={["staging"]} />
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

      {confirmingRemoveAll && (
        <section
          className="sr-section sr-staging-confirm"
          role="dialog"
          aria-modal="false"
          aria-labelledby="staging-remove-all-title"
          data-testid="staging-remove-all-confirm"
        >
          <h2 className="sr-section__title" id="staging-remove-all-title">
            Move {duplicateCopies.length} {duplicateCopies.length === 1 ? "duplicate" : "duplicates"} aside?
          </h2>
          <p className="sr-field__static">
            Each one moves to .duplicates in the staging folder. The copy that stays in every
            group is not touched, and nothing is deleted.
          </p>
          <div className="sr-toolbar">
            <button
              ref={confirmRemoveAllRef}
              type="button"
              className="sr-btn sr-btn--primary"
              disabled={busyKey !== null}
              onClick={() => void handleConfirmRemoveAll()}
            >
              Confirm remove all
            </button>
            <button type="button" className="sr-btn" onClick={() => setConfirmingRemoveAll(false)}>
              Cancel
            </button>
          </div>
        </section>
      )}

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
            Drop an album folder, archive, SACD ISO or single-file album image in the _inbox
            folder inside the staging folder. It is picked up once it stops changing.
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
                    <th scope="col" className="sr-staging__select">
                      {!showHistory && waiting > 0 && (
                        <input
                          type="checkbox"
                          aria-label="Select all waiting releases"
                          checked={chosen.length === waiting}
                          disabled={busyKey !== null}
                          onChange={() =>
                            setSelected(
                              chosen.length === waiting ? new Set() : new Set(approvable.map((row) => row.key)),
                            )
                          }
                        />
                      )}
                    </th>
                    <th scope="col">Release</th>
                    <th scope="col">Status</th>
                    <th scope="col">Details</th>
                    <th scope="col">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {layoutRows(shownRows, groups).map((entry) =>
                    entry.kind === "row" ? (
                      renderRow(entry.row)
                    ) : (
                      <React.Fragment key={`group:${entry.group.keptPath}`}>
                        {groupHeading(entry.group)}
                        {entry.group.kept && renderRow(entry.group.kept, "kept", entry.group)}
                        {entry.group.copies.map((copy) => renderRow(copy, "copy", entry.group))}
                      </React.Fragment>
                    ),
                  )}
                </tbody>
              </table>
            </div>
          )}
        </>
      )}
    </div>
  );
}
