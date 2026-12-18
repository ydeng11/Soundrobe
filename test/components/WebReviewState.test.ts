/**
 * Review state shown in the workspace.
 *
 * The point of these cases is that a flagged album has to be findable and
 * fixable from the workspace, so a mis-keyed path would silently hide the album
 * a person was told to look at. That is why the trailing-separator cases are
 * here rather than left to the service.
 */

import { describe, expect, it } from "vitest";
import {
  albumNameOf,
  isNeedsReview,
  normalizeAlbumPath,
  reviewFieldsOf,
  reviewOfTrack,
  reviewReleasesByPath,
} from "../../src/web/review";
import type { MonitoredRelease } from "../../src/shared/web-adapter";

function release(path: string, status: MonitoredRelease["status"], reason?: string): MonitoredRelease {
  return { path, status, reason };
}

const reviewPaths = (releases: MonitoredRelease[]) => [...reviewReleasesByPath(releases).keys()];

describe("normalizeAlbumPath", () => {
  it("treats a directory with and without a trailing slash as the same album", () => {
    expect(normalizeAlbumPath("/music/Artist/Album/")).toBe("/music/Artist/Album");
    expect(normalizeAlbumPath("/music/Artist/Album")).toBe("/music/Artist/Album");
  });

  it("keeps a lone root separator instead of collapsing it to nothing", () => {
    // Stripping this would produce an empty string that matches no folder.
    expect(normalizeAlbumPath("/")).toBe("/");
  });
});

describe("reviewReleasesByPath", () => {
  it("keeps only the albums the service left needing review", () => {
    const paths = reviewPaths([
      release("/music/A/One", "needs_review"),
      release("/music/A/Two", "healthy"),
      release("/music/A/Three", "needs_tagging"),
      release("/music/A/Four", "failed"),
    ]);
    expect(paths).toEqual(["/music/A/One"]);
  });

  it("reports an album once even when the service classified it twice", () => {
    // The survey and the last run can both write the same album.
    const paths = reviewPaths([
      release("/music/A/One", "needs_review"),
      release("/music/A/One/", "needs_review"),
    ]);
    expect(paths).toEqual(["/music/A/One"]);
  });

  it("keeps the reason the service gave, so the album can say why it waits", () => {
    const reviews = reviewReleasesByPath([release("/music/A/One/", "needs_review", "ai_genre_fill")]);
    expect(reviews.get("/music/A/One")?.reason).toBe("ai_genre_fill");
  });

  it("does not report a failed album as needing review", () => {
    // A failure is the service's problem, not a tagging judgement to review.
    expect(reviewPaths([release("/music/A/One", "failed")])).toEqual([]);
  });
});

describe("isNeedsReview", () => {
  it("matches the folder tree's path to the service's path", () => {
    const flagged = new Set(reviewPaths([release("/music/A/One", "needs_review")]));
    expect(isNeedsReview(flagged, "/music/A/One")).toBe(true);
    expect(isNeedsReview(flagged, "/music/A/One/")).toBe(true);
    expect(isNeedsReview(flagged, "/music/A/Two")).toBe(false);
  });
});

describe("reviewFieldsOf", () => {
  it("points a genre fill at the genre only, not at tags no one guessed", () => {
    expect(reviewFieldsOf("ai_genre_fill")).toEqual(["genre"]);
  });

  it("points an AI guess at every tag the AI writes", () => {
    expect(reviewFieldsOf("ai_fallback")).toEqual(["title", "artists", "albumArtist", "album", "genre"]);
  });

  it("points a folder finding at the album artist, which decides the folder", () => {
    expect(reviewFieldsOf("album_artist_conflict")).toEqual(["albumArtist"]);
  });

  it("names no field for a reason about the lookup rather than the tags", () => {
    // An unfinished lookup verified nothing; highlighting a field would claim it found a problem there.
    expect(reviewFieldsOf("provider_retry_exhausted")).toEqual([]);
    expect(reviewFieldsOf("a_code_this_page_does_not_know")).toEqual([]);
    expect(reviewFieldsOf(undefined)).toEqual([]);
  });
});

describe("reviewOfTrack", () => {
  const reviews = reviewReleasesByPath([release("/music/A/One", "needs_review", "ai_fallback")]);

  it("finds the album under review that holds a track, disc folders included", () => {
    expect(reviewOfTrack("/music/A/One/01.flac", reviews)?.reason).toBe("ai_fallback");
    expect(reviewOfTrack("/music/A/One/CD2/01.flac", reviews)?.reason).toBe("ai_fallback");
  });

  it("does not hand a sibling album's review to a track whose folder only shares a prefix", () => {
    expect(reviewOfTrack("/music/A/One Two/01.flac", reviews)).toBeUndefined();
    expect(reviewOfTrack("/music/A/Two/01.flac", reviews)).toBeUndefined();
  });
});

describe("albumNameOf", () => {
  it("names an album without its parent path", () => {
    expect(albumNameOf("/music/Artist Alpha/Reference Album One")).toBe(
      "Reference Album One",
    );
    expect(albumNameOf("/music/Artist Alpha/Reference Album One/")).toBe(
      "Reference Album One",
    );
  });
});
