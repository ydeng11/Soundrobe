/**
 * Pure helpers behind the Staging view: labels, the flat rows the table shows,
 * and the live-update merge. Kept apart from the component so each can be
 * tested without a render.
 */

import type {
  StagingCopiesRemoved,
  StagingItem,
  StagingReason,
  StagingResolved,
  StagingStatus,
} from "../shared/web-adapter";

export const STAGING_STATUS_LABEL: Record<StagingStatus, string> = {
  queued: "Queued",
  preparing: "Preparing",
  review: "Needs approval",
  failed: "Failed",
  imported: "Imported",
  duplicate: "Duplicate parked",
};

export const STAGING_STATUS_CLASS: Record<StagingStatus, string> = {
  queued: "sr-badge--muted",
  preparing: "sr-badge--info",
  review: "sr-badge--warning",
  failed: "sr-badge--danger",
  imported: "sr-badge--success",
  duplicate: "sr-badge--muted",
};

export const STAGING_REASON_LABEL: Record<StagingReason, string> = {
  "duplicate-tracklists-differ":
    "Two editions of this album have different track counts, so the server will not guess which to keep.",
  "destination-exists":
    "A library folder with this name already holds something else. Approving imports it only if the folder is free.",
  "no-artist":
    "No artist could be read from tags or folder names. Enter one to file it; nothing is guessed.",
  "unparseable-track-list":
    "The album image has a track list the server could not read, so it was not split.",
  "password-required":
    "This archive is password protected. Enter its password to open it.",
  "upgrades-library":
    "A better edition of an album the library already holds. Move or remove the library copy, then approve.",
  "unsupported-input": "The server does not know how to prepare this input.",
  "ready-to-import": "Ready to import. Approve it to move it into the library.",
  "damaged-audio":
    "Some tracks are damaged. Approve imports it anyway; otherwise replace the download.",
  "duplicate-tracks":
    "This release holds two copies of a track. Remove copies moves the worse one aside; Approve imports them all.",
  "duplicate-release":
    "Another copy of this album is already held. Choose which copy stays; nothing moves until you do.",
  recovered:
    "Found in the staging folder after the server lost its list, so it is not known whether this was ready. Check again looks at it as at a new download.",
};

/** A copy or a recovered release is not "Needs approval": approving is not what settles it. */
export function statusLabel(row: Pick<StagingRow, "status" | "reason">): string {
  if (row.status === "review" && row.reason === "duplicate-release") return "Duplicate copy";
  if (row.status === "review" && row.reason === "recovered") return "Needs a check";
  return STAGING_STATUS_LABEL[row.status];
}

/** The notice after Keep both or Keep this: where the release stands now. */
export function duplicateResolvedMessage(title: string, result: StagingResolved): string {
  if (result.status === "imported") {
    return `${title} imported to ${result.destination ?? "the library"}.`;
  }
  if (result.reason === "ready-to-import") {
    return `${title} is ready to import: approve it to move it into the library.`;
  }
  return `${title}: ${result.reason ? STAGING_REASON_LABEL[result.reason] : (result.detail ?? "done")}`;
}

/** The notice after Remove copies: what moved, then where the release stands. */
export function copiesRemovedMessage(result: StagingCopiesRemoved): string {
  const count = result.removed.length;
  const moved = `Moved ${count} ${count === 1 ? "copy" : "copies"} aside.`;
  if (result.status === "imported") {
    return `${moved} Imported to ${result.destination ?? "the library"}.`;
  }
  if (result.status === "duplicate") {
    return `${moved} The library already holds this release, so it was parked as a duplicate.`;
  }
  if (result.reason === "ready-to-import") {
    return `${moved} The release is ready to import: approve it to move it into the library.`;
  }
  return [moved, result.reason ? STAGING_REASON_LABEL[result.reason] : result.detail]
    .filter(Boolean)
    .join(" ");
}

/** One line of the table: a release, or an item that has no release yet. */
export interface StagingRow {
  key: string;
  itemId: string;
  entry: string;
  /** Names the release to approve; null for an item-level row. */
  releaseName: string | null;
  title: string;
  status: StagingStatus;
  reason: StagingReason | null;
  detail: string | null;
  destination: string | null;
  kept: string | null;
  /** Where the release waits in staging, which a duplicate's `kept` may name. */
  path: string | null;
  tracks: number;
  quality: string | null;
  canApprove: boolean;
  canRetry: boolean;
}

export function qualityLabel(bits: number | null, sampleRate: number | null): string | null {
  if (!bits && !sampleRate) return null;
  const parts: string[] = [];
  if (bits) parts.push(`${bits}-bit`);
  if (sampleRate) parts.push(`${Number((sampleRate / 1000).toFixed(1))} kHz`);
  return parts.join(" / ");
}

export function stagingRows(items: StagingItem[]): StagingRow[] {
  return items.flatMap((item): StagingRow[] => {
    if (item.releases.length === 0) {
      return [
        {
          key: item.id,
          itemId: item.id,
          entry: item.entry,
          releaseName: null,
          title: item.entry,
          status: item.status,
          reason: item.reason,
          detail: item.detail,
          destination: item.destination,
          kept: item.kept,
          path: null,
          tracks: 0,
          quality: null,
          canApprove: false,
          canRetry: item.canRetry,
        },
      ];
    }
    // The item's own failure (a retry that could not even start, say) is not
    // any release's, so it keeps its own row with the reason and a Retry. It is
    // left out only when a failed release row already says the same thing.
    const itemFailure: StagingRow[] =
      item.status === "failed" &&
      !item.releases.some((release) => release.status === "failed" && release.detail === item.detail)
        ? [
            {
              key: item.id,
              itemId: item.id,
              entry: item.entry,
              releaseName: null,
              title: item.entry,
              status: item.status,
              reason: item.reason,
              detail: item.detail,
              destination: null,
              kept: null,
              path: null,
              tracks: 0,
              quality: null,
              canApprove: false,
              canRetry: item.canRetry,
            },
          ]
        : [];
    const releaseRows = item.releases.map((release) => ({
      key: `${item.id}/${release.name}`,
      itemId: item.id,
      entry: item.entry,
      releaseName: release.name,
      title: release.artist ? `${release.artist} - ${release.folder}` : release.folder,
      status: release.status,
      reason: release.reason,
      detail: release.detail,
      destination: release.destination,
      kept: release.kept,
      path: release.path,
      tracks: release.tracks,
      quality: qualityLabel(release.bits, release.sampleRate),
      canApprove: release.canApprove,
      // Only the part that failed is run again; what was imported stays imported.
      canRetry: item.canRetry && (release.status === "failed" || release.status === "review"),
    }));
    return [...itemFailure, ...releaseRows];
  });
}

/** Replaces or adds one item, newest first, so a pushed event lands in place. */
export function upsertItem(items: StagingItem[], item: StagingItem): StagingItem[] {
  const next = items.filter((existing) => existing.id !== item.id);
  next.push(item);
  return next.sort(
    (a, b) => b.updatedAt.localeCompare(a.updatedAt) || a.entry.localeCompare(b.entry),
  );
}

/** The server answers every staging command this way until the folder is set. */
export function isNotConfigured(message: string): boolean {
  return message.includes("staging is not configured");
}

/** One album held more than once: the copy that stays and the copies flagged against it. */
export interface DuplicateGroup {
  /** The copy that stays. `null` when it is a library album, which is no row on this page. */
  kept: StagingRow | null;
  /** Where the copy that stays is, a library folder or a waiting release's `path`. */
  keptPath: string;
  copies: StagingRow[];
}

/**
 * A waiting release the server could not file under an artist: the operator
 * names one. A damaged release is approvable unless it has no artist.
 */
export function needsArtist(row: StagingRow): boolean {
  return (
    row.status === "review" &&
    row.releaseName !== null &&
    (row.reason === "no-artist" || (row.reason === "damaged-audio" && !row.canApprove))
  );
}

export function isDuplicateCopy(row: StagingRow): boolean {
  return row.status === "review" && row.reason === "duplicate-release" && row.releaseName !== null;
}

/** Copies that wait as duplicates, grouped under the copy they were flagged against. */
export function duplicateGroups(rows: StagingRow[]): Map<string, DuplicateGroup> {
  const groups = new Map<string, DuplicateGroup>();
  for (const row of rows) {
    if (!isDuplicateCopy(row) || !row.kept) continue;
    const group = groups.get(row.kept) ?? {
      kept: rows.find((other) => other.path === row.kept) ?? null,
      keptPath: row.kept,
      copies: [],
    };
    group.copies.push(row);
    groups.set(row.kept, group);
  }
  return groups;
}

export type StagingRowItem =
  | { kind: "row"; row: StagingRow }
  | { kind: "group"; group: DuplicateGroup };

/**
 * The rows to show, in order, with each duplicate group whole at the place of
 * its first shown member, so the copy that stays is in view with its copies.
 */
export function layoutRows(shown: StagingRow[], groups: Map<string, DuplicateGroup>): StagingRowItem[] {
  const groupOf = new Map<string, DuplicateGroup>();
  for (const group of groups.values()) {
    for (const member of [...(group.kept ? [group.kept] : []), ...group.copies]) {
      groupOf.set(member.key, group);
    }
  }
  const placed = new Set<DuplicateGroup>();
  const items: StagingRowItem[] = [];
  for (const row of shown) {
    const group = groupOf.get(row.key);
    if (!group) items.push({ kind: "row", row });
    else if (!placed.has(group)) {
      placed.add(group);
      items.push({ kind: "group", group });
    }
  }
  return items;
}
