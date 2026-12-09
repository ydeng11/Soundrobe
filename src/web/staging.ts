/**
 * Pure helpers behind the Staging view: labels, the flat rows the table shows,
 * and the live-update merge. Kept apart from the component so each can be
 * tested without a render.
 */

import type {
  StagingItem,
  StagingReason,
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
  "no-artist": "No artist could be read from tags or folder names.",
  "unparseable-track-list":
    "The album image has a track list the server could not read, so it was not split.",
  "password-required":
    "The archive is password protected and no configured password opens it. Add the password to the server and retry.",
  "upgrades-library":
    "A better edition of an album the library already holds. Move or remove the library copy, then approve.",
  "unsupported-input": "The server does not know how to prepare this input.",
};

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
