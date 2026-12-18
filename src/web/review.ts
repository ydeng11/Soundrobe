/**
 * Which albums background tagging flagged for manual review.
 *
 * The service classifies release health for every path it has seen, and the
 * workspace only cares about the ones that need a person. That classification
 * is the service's, not the browser's: nothing here infers review state from
 * tag contents, because a folder can look complete and still have been left
 * alone deliberately.
 *
 * Pure helpers only, so the matching rule is testable without a server.
 */

import type { TrackData } from "../shared/desktop-api";
import type { MonitoredRelease } from "../shared/web-adapter";
import { findingLabel, reasonLabel, reviewGroupOf } from "./monitoring";
import type { KeyField } from "./tags";

/**
 * Trailing separators are stripped before comparison. The service reports
 * directory paths as it walked them and the folder tree asks by the path it
 * was handed, which can differ by a trailing slash.
 */
export function normalizeAlbumPath(path: string): string {
  const trimmed = path.replace(/[/\\]+$/, "");
  return trimmed === "" ? path : trimmed;
}

/**
 * Albums the last classification left needing review, by normalized path.
 * The release itself is kept, not just its path: its reason is what lets the
 * album say why it waits.
 */
export function reviewReleasesByPath(
  releases: MonitoredRelease[],
): Map<string, MonitoredRelease> {
  const reviews = new Map<string, MonitoredRelease>();
  for (const release of releases) {
    if (release.status === "needs_review") {
      reviews.set(normalizeAlbumPath(release.path), release);
    }
  }
  return reviews;
}

const AI_WRITTEN: readonly KeyField[] = ["title", "artists", "albumArtist", "album", "genre"];
const TRACK_IDENTITY: readonly KeyField[] = ["title", "artists"];
const EDITION: readonly KeyField[] = ["album", "year"];

/**
 * The key tags each reason code is about. A code that is about the lookup, not
 * the tags (an unfinished search, AI setup), names none: highlighting a tag
 * would claim the tagger found a problem in it.
 */
const REVIEW_FIELDS: Readonly<Record<string, readonly KeyField[]>> = {
  ai_fallback: AI_WRITTEN,
  ai_genre_fill: ["genre"],
  ai_version_conflict: ["title"],
  artist_folder_misspelt: ["albumArtist"],
  compilation_in_artist_folder: ["albumArtist"],
  album_artist_conflict: ["albumArtist"],
  unplaceable_path: ["albumArtist"],
  ambiguous_edition: EDITION,
  edition_unresolved: EDITION,
  verified_track_core: EDITION,
  partial_collection: ["album"],
  recording_conflict: TRACK_IDENTITY,
  recording_identity: TRACK_IDENTITY,
  duplicate_metadata_conflict: TRACK_IDENTITY,
  recording_readback_conflict: TRACK_IDENTITY,
  provider_credit_conflict: ["artists", "albumArtist"],
  no_release_match: ["album", "albumArtist"],
  missing_identity: ["title", "artists", "album"],
};

/** The key tags a review reason asks a person to check, in editor order. */
export function reviewFieldsOf(reason: string | undefined): readonly KeyField[] {
  return (reason && REVIEW_FIELDS[reason]) || [];
}

/** The album review that covers a track: the nearest enclosing folder under review. */
export function reviewOfTrack(
  trackPath: string,
  reviews: ReadonlyMap<string, MonitoredRelease>,
): MonitoredRelease | undefined {
  let folder = normalizeAlbumPath(trackPath);
  for (;;) {
    const cut = Math.max(folder.lastIndexOf("/"), folder.lastIndexOf("\\"));
    if (cut <= 0) return undefined;
    folder = folder.slice(0, cut);
    const review = reviews.get(folder);
    if (review) return review;
  }
}

/** What a track under review shows: which tags to check, and why. */
export interface TrackReview {
  /** Empty when the reason is about the album as a whole. */
  fields: readonly KeyField[];
  /** The reasoning a highlighted tag shows on hover and focus. */
  note: string;
}

/** The reason in one sentence: the layout finding when there is one, else the reason code's label. */
export function reviewDetailOf(release: MonitoredRelease): string | null {
  if (release.finding) return findingLabel(release.finding);
  return release.reason ? reasonLabel(release.reason) : null;
}

/** Each listed track that sits in an album under review, keyed by track path. */
export function trackReviews(
  tracks: readonly TrackData[],
  reviews: ReadonlyMap<string, MonitoredRelease>,
): Map<string, TrackReview> {
  const byTrack = new Map<string, TrackReview>();
  const byRelease = new Map<MonitoredRelease, TrackReview>();
  for (const track of tracks) {
    const release = reviewOfTrack(track.path, reviews);
    if (!release) continue;
    let review = byRelease.get(release);
    if (!review) {
      const group = reviewGroupOf(release.reason);
      const detail = reviewDetailOf(release);
      review = {
        fields: reviewFieldsOf(release.reason),
        note: [`${group.title}.`, detail && `${detail}.`, group.advice].filter(Boolean).join(" "),
      };
      byRelease.set(release, review);
    }
    byTrack.set(track.path, review);
  }
  return byTrack;
}

/** Membership test for the folder tree, which asks one path at a time. */
export function isNeedsReview(
  reviewPaths: ReadonlySet<string>,
  path: string,
): boolean {
  return reviewPaths.has(normalizeAlbumPath(path));
}

/** The trailing path segment, for showing an album by name rather than by path. */
export function albumNameOf(path: string): string {
  const segments = normalizeAlbumPath(path).split(/[/\\]/);
  return segments[segments.length - 1] ?? path;
}
