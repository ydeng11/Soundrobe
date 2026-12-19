/**
 * These tests pin decisions, not formatting.
 *
 * The point of the module is that a person can read a schedule and a run's age
 * without doing arithmetic, and that the page never states something it cannot
 * stand behind — so the assertions below are about meaning (does the wording
 * match what cron will actually do?) and about refusal (does it decline to guess?).
 */

import { describe, expect, it } from "vitest";
import { placeTooltip } from "../../src/web/ReleaseReview";
import type { BackgroundRun, MonitoredRelease } from "../../src/shared/web-adapter";
import {
  describeMove,
  describeCron,
  describeRunItemReason,
  runEvidenceLines,
  describeRunItems,
  itemsNeedingAction,
  facetCounts,
  filterLog,
  filterReleases,
  formatRunDuration,
  levelCounts,
  levelOf,
  parseLog,
  findingLabel,
  reasonLabel,
  relativeTime,
  REASON_LABEL,
  REVIEW_GROUPS,
  reviewActions,
  reviewGroupOf,
  reviewGroupCounts,
  actOnReleases,
  describeBulkOutcome,
} from "../../src/web/monitoring";

const release = (path: string, status: MonitoredRelease["status"]): MonitoredRelease => ({
  path,
  status,
});

describe("relativeTime", () => {
  it("counts down to a future run, because a countdown is the whole point of a schedule", () => {
    const now = new Date("2026-09-19T10:00:00.000Z");
    expect(relativeTime("2026-09-19T12:14:00.000Z", now)).toBe("in 2h 14m");
    expect(relativeTime("2026-09-19T10:00:30.000Z", now)).toBe("just now");
  });

  it("says how long ago a past run was, in the largest unit that fits", () => {
    const now = new Date("2026-09-19T10:00:00.000Z");
    expect(relativeTime("2026-09-19T09:48:00.000Z", now)).toBe("12m ago");
    expect(relativeTime("2026-09-17T07:00:00.000Z", now)).toBe("2d 3h ago");
  });

  it("returns the raw value rather than inventing a time it cannot parse", () => {
    // A wrong countdown would look authoritative and be silently wrong.
    expect(relativeTime("not-a-date")).toBe("not-a-date");
    expect(relativeTime(null)).toBe("—");
  });
});

describe("formatRunDuration", () => {
  it("measures a finished run from its own start and end", () => {
    expect(formatRunDuration("2026-09-19T10:00:00.000Z", "2026-09-19T10:01:20.000Z")).toBe("1m 20s");
  });

  it("measures a run that has not finished against now, so a stuck run is visible", () => {
    const now = new Date("2026-09-19T10:05:00.000Z");
    expect(formatRunDuration("2026-09-19T10:00:00.000Z", null, now)).toBe("5m");
  });

  it("does not print a negative duration when clocks disagree", () => {
    expect(formatRunDuration("2026-09-19T10:00:00.000Z", "2026-09-19T09:59:00.000Z")).toBe("—");
  });
});

describe("facetCounts", () => {
  it("counts each status and leads with the ones needing attention", () => {
    const facets = facetCounts([
      release("/m/a", "healthy"),
      release("/m/b", "needs_review"),
      release("/m/c", "needs_review"),
      release("/m/d", "failed"),
    ]);
    expect(facets.map((f) => [f.label, f.count])).toEqual([
      ["Needs review", 2],
      ["Failed", 1],
      ["Tagged", 1],
    ]);
  });

  it("omits statuses nothing is in, so the filter row is not mostly zeroes", () => {
    expect(facetCounts([release("/m/a", "healthy")]).map((f) => f.status)).toEqual(["healthy"]);
  });
});

describe("filterReleases", () => {
  const all = [
    release("/music/Radiohead/Kid A", "needs_review"),
    release("/music/Portishead/Dummy", "healthy"),
    release("/music/Radiohead/Amnesiac", "failed"),
  ];

  it("narrows to one status, which is how a count becomes a way in", () => {
    expect(filterReleases(all, "needs_review", "").map((r) => r.path)).toEqual([
      "/music/Radiohead/Kid A",
    ]);
  });

  it("matches the path case-insensitively and combines with the status", () => {
    expect(filterReleases(all, "all", "radiohead").map((r) => r.path)).toEqual([
      "/music/Radiohead/Kid A",
      "/music/Radiohead/Amnesiac",
    ]);
    expect(filterReleases(all, "failed", "radiohead")).toHaveLength(1);
    expect(filterReleases(all, "failed", "portishead")).toHaveLength(0);
  });

  it("treats whitespace as no query rather than matching nothing", () => {
    expect(filterReleases(all, "all", "   ")).toHaveLength(3);
  });

  it("narrows reviews to one reason group, so a bulk action only reaches albums waiting for that reason", () => {
    const reviews = [
      { ...release("/music/A", "needs_review"), reason: "provider_unavailable" },
      { ...release("/music/B", "needs_review"), reason: "no_release_match" },
      { ...release("/music/C", "needs_review"), reason: "ai_timeout" },
      release("/music/D", "failed"),
    ];
    expect(filterReleases(reviews, "needs_review", "", "unfinished").map((r) => r.path)).toEqual([
      "/music/A",
      "/music/C",
    ]);
    expect(filterReleases(reviews, "needs_review", "/music/c", "unfinished").map((r) => r.path)).toEqual([
      "/music/C",
    ]);
    // A group only describes reviews: an album in another state never joins one.
    expect(filterReleases(reviews, "all", "", "unfinished").map((r) => r.path)).toEqual(["/music/A", "/music/C"]);
    expect(filterReleases(reviews, "needs_review", "", "all")).toHaveLength(3);
  });
});

describe("reviewGroupCounts", () => {
  it("counts reviews per group in the page's group order and leaves empty groups out", () => {
    const counts = reviewGroupCounts([
      { ...release("/a", "needs_review"), reason: "ai_timeout" },
      { ...release("/b", "needs_review"), reason: "ai_fallback" },
      { ...release("/c", "needs_review"), reason: "provider_unavailable" },
      { ...release("/d", "needs_review") },
      { ...release("/e", "failed"), reason: "ai_timeout" },
    ]);
    expect(counts.map(({ group, count }) => [group.id, count])).toEqual([
      ["ai_guess", 1],
      ["unfinished", 2],
      ["other", 1],
    ]);
  });
});

describe("bulk review actions", () => {
  it("never offers a bulk action that writes tags or moves folders unseen", () => {
    // Accepting a held AI proposal or a folder fix needs its own preview, so a
    // button that reaches many albums at once may only requeue or close reviews.
    for (const group of REVIEW_GROUPS) {
      expect(["retry", "done", "unofficial"], group.id).toContain(group.bulk);
    }
  });

  it("retries the groups a second pass usually fixes", () => {
    expect(reviewGroupOf("ai_timeout").bulk).toBe("retry");
    expect(reviewGroupOf("ai_not_configured").bulk).toBe("retry");
  });

  it("acts on every album even when some fail, and keeps the failures in order", async () => {
    const seen: string[] = [];
    const outcome = await actOnReleases(["/a", "/b", "/c"], async (path) => {
      seen.push(path);
      if (path === "/b") throw new Error("this album is marked");
    });
    expect(seen).toEqual(["/a", "/b", "/c"]);
    expect(outcome.succeeded).toEqual(["/a", "/c"]);
    expect(outcome.failed).toEqual([{ path: "/b", message: "this album is marked" }]);
  });

  it("runs one album at a time, so the server's write queue is not flooded", async () => {
    let inFlight = 0;
    let most = 0;
    await actOnReleases(["/a", "/b", "/c"], async () => {
      inFlight += 1;
      most = Math.max(most, inFlight);
      await Promise.resolve();
      inFlight -= 1;
    });
    expect(most).toBe(1);
  });

  it("says how many albums it reached and names each one that failed", () => {
    expect(describeBulkOutcome("retry", { succeeded: ["/m/A", "/m/B"], failed: [] })).toBe(
      "Queued 2 albums for the next background pass.",
    );
    expect(
      describeBulkOutcome("done", { succeeded: ["/m/A"], failed: [{ path: "/m/Kid A", message: "boom" }] }),
    ).toBe("Marked 1 album done. 1 failed: Kid A (boom).");
    expect(describeBulkOutcome("unofficial", { succeeded: ["/m/A", "/m/B", "/m/C"], failed: [] })).toBe(
      "Marked 3 albums as unofficial; background tagging will leave them alone.",
    );
  });
});

describe("levelOf", () => {
  it("reads both shapes our own log lines use", () => {
    expect(levelOf("2026-09-19T10:00:00Z ERROR failed to write")).toBe("error");
    expect(levelOf("2026-09-19T10:00:00Z level=WARN skipped")).toBe("warn");
    expect(levelOf('2026-09-19T10:00:00Z level="INFO" started')).toBe("info");
  });

  it("does not assume an unrecognised line is info", () => {
    // Guessing "info" would let a real error be filtered out of sight.
    expect(levelOf("a bare continuation line")).toBe("unknown");
  });

  it("treats FATAL as an error, since that is strictly more severe", () => {
    expect(levelOf("FATAL could not bind")).toBe("error");
  });
});

describe("filterLog and levelCounts", () => {
  const lines = parseLog([
    "INFO started",
    "INFO scanning",
    "ERROR write failed",
    "WARN skipped",
    "orphan line",
  ]);

  it("counts every level so a filter can say what it would show before you click", () => {
    expect(levelCounts(lines)).toMatchObject({ info: 2, error: 1, warn: 1, unknown: 1 });
  });

  it("filters by level and by text together", () => {
    expect(filterLog(lines, "error", "").map((l) => l.text)).toEqual(["ERROR write failed"]);
    expect(filterLog(lines, "all", "scan").map((l) => l.text)).toEqual(["INFO scanning"]);
    expect(filterLog(lines, "info", "scan").map((l) => l.text)).toEqual(["INFO scanning"]);
  });

  it("includes unrecognised lines only when no level filter is applied", () => {
    expect(filterLog(lines, "unknown", "").map((l) => l.text)).toEqual(["orphan line"]);
    expect(filterLog(lines, "all", "").map((l) => l.text)).toHaveLength(5);
  });
});

describe("describeCron", () => {
  it("describes every preset the reference ships, in words a person can check", () => {
    // These are the presets the settings page offers; each one must read
    // unambiguously, because the raw expression is what people get wrong.
    expect(describeCron("*/1 * * * *")).toBe("Every minute");
    expect(describeCron("*/3 * * * *")).toBe("Every 3 minutes");
    expect(describeCron("*/10 * * * *")).toBe("Every 10 minutes");
    expect(describeCron("0 * * * *")).toBe("Hourly at minute 0");
    expect(describeCron("0 */2 * * *")).toBe("Every 2 hours at minute 0");
    expect(describeCron("0 0 * * *")).toBe("Every day at 00:00");
  });

  it("describes the common narrower schedules correctly", () => {
    expect(describeCron("30 3 * * *")).toBe("Every day at 03:30");
    expect(describeCron("0 9 * * 1")).toBe("Every Monday at 09:00");
    expect(describeCron("0 0 15 * *")).toBe("Day 15 of the month at 00:00");
  });

  it("refuses to describe an expression whose meaning it would get wrong", () => {
    // `* */2 * * *` fires every minute of every second hour. Wording it as
    // "every 2 hours" would understate it sixtyfold, so it must return null and
    // let the raw fields be shown instead.
    expect(describeCron("* */2 * * *")).toBeNull();
    expect(describeCron("0 0 * * 1,3,5")).toBeNull();
    expect(describeCron("0 0 1 1 *")).toBeNull();
  });

  it("rejects anything that is not five fields, rather than guessing a field's role", () => {
    expect(describeCron("0 0 * *")).toBeNull();
    expect(describeCron("0 0 * * * *")).toBeNull();
    expect(describeCron("")).toBeNull();
  });
});

const runWith = (items: BackgroundRun["items"], itemsTruncated = false): BackgroundRun => ({
  id: "bg-run-1-0",
  trigger: "manual",
  startedAt: "2026-09-19T10:00:00.000Z",
  finishedAt: "2026-09-19T10:01:00.000Z",
  status: "failed",
  tagged: 1,
  failed: 1,
  message: "Tagged 1, 1 failed",
  taskId: null,
  items,
  itemsTruncated,
});

describe("run ledger", () => {
  it("keeps only the releases a retry should cover, because retrying a healthy one re-tags the library", () => {
    const run = runWith([
      { path: "/music/A", status: "healthy", authority: "discogs" },
      { path: "/music/B", status: "failed", reason: "permission denied" },
      { path: "/music/C", status: "needs_review", reason: "no_authoritative_match" },
      { path: "/music/D", status: "tagging" },
    ]);

    expect(itemsNeedingAction(run).map((item) => item.path)).toEqual(["/music/B", "/music/C"]);
  });

  it("says what happened to a release from the reason, the source, or both", () => {
    // "Which source tagged this" and "why did it not" are different questions,
    // and a line that answers the wrong one is worse than a blank.
    expect(describeRunItemReason({ path: "/music/A", status: "healthy", authority: "discogs" }))
      .toBe("via discogs");
    expect(describeRunItemReason({ path: "/music/B", status: "failed", reason: "permission denied" }))
      .toBe("permission denied");
    expect(
      describeRunItemReason({
        path: "/music/C",
        status: "needs_review",
        reason: "no_authoritative_match",
        authority: "musicbrainz",
      }),
    ).toBe("no_authoritative_match · via musicbrainz");
    expect(describeRunItemReason({ path: "/music/D", status: "healthy" })).toBe("—");
  });

  it("admits when the ledger dropped releases instead of reading as a complete list", () => {
    // A capped ledger that reads as complete is how a failure gets missed.
    expect(describeRunItems(runWith([{ path: "/music/A", status: "healthy" }]))).toBe(
      "1 release recorded",
    );
    expect(
      describeRunItems(runWith([{ path: "/music/A", status: "healthy" }], true)),
    ).toContain("dropped");
  });
});


describe("durable auto-tag evidence", () => {
  it("separates written files from complete release coverage and explains provider outages", () => {
    const lines = runEvidenceLines({
      path: "/music/Partial", status: "needs_review",
      evidence: {
        written: 1,
        providerAttempts: [{provider: "musicbrainz", status: "unavailable", diagnostic: "HTTP 503", retryAfterSeconds: 90}],
        diagnostics: [{stage: "coverage", localFiles: 1, verifiedTracks: 1, writtenFiles: 1, releaseTracks: 12, completeAlbum: false}],
      },
    });
    expect(lines.join("\n")).toContain("musicbrainz: unavailable (HTTP 503)");
    expect(lines.join("\n")).toContain("1/1 files verified; 1 written; 12 release tracks; album incomplete");
    expect(runEvidenceLines({path: "/old", status: "needs_review"})).toEqual(["No diagnostic evidence was retained for this run."]);
  });
});

it("shows conflicting candidate identities instead of making a Halo collision look like a match", () => {
  const lines = runEvidenceLines({path:"/music/Halo",status:"needs_review",evidence:{diagnostics:[{stage:"acoustid",validationComplete:true,trackMatches:[{fileName:"Halo Radio Edit.mp3",reason:"AcoustID returned tied recording identities",candidateCount:3,omittedCandidates:0,candidates:[
    {recordingId:"beyonce-id",authoritativeTitle:"Halo",artistCredits:["Beyoncé"],score:0.968,disambiguation:"radio edit",disposition:"supported"},
    {recordingId:"luke-id",authoritativeTitle:"Even Though I'm Leaving",artistCredits:["Luke Combs"],score:0.968,disposition:"supported"},
  ]}]}]}});
  expect(lines.join("\n")).toContain("Beyoncé");
  expect(lines.join("\n")).toContain("Luke Combs");
  expect(lines.join("\n")).toContain("beyonce-id");
  expect(lines.join("\n")).toContain("luke-id");
  expect(lines.join("\n")).toContain("radio edit");
  expect(lines.join("\n")).toContain("tied recording identities");
});

it("bounds detailed evidence and discloses omitted candidates and unfinished validation", () => {
  const lines=runEvidenceLines({path:"/music/Many",status:"needs_review",evidence:{diagnostics:[{stage:"acoustid",validationComplete:false,trackMatches:Array.from({length:10},(_,i)=>({fileName:`${i}.mp3`,candidateCount:24,omittedCandidates:4,candidates:Array.from({length:20},(_,j)=>({recordingId:`${i}-${j}`,authoritativeTitle:"Song",artistCredits:["Singer"],score:0.95,disposition:"supported"}))}))}]}});
  expect(lines.filter(line=>line.startsWith("Candidate:")).length).toBeLessThanOrEqual(48);
  expect(lines.join("\n")).toContain("omitted");
  expect(lines.join("\n")).toContain("Validation unfinished");
});

describe("track-core completion scope", () => {
  it("explains verified physical files without requiring edition tags or writes", () => {
    const lines = runEvidenceLines({
      path: "/music/Personal Collection", status: "healthy",
      evidence: { completionBasis: "verified_track_core", diagnostics: [{
        stage: "coverage", localFiles: 2, verifiedTracks: 2, writtenFiles: 0,
        completeTrackCore: true, completeAlbum: false,
      }] },
    });
    expect(lines).toContain("All 2 physical files had verified titles and artists; edition unresolved.");
    expect(lines.join(" ")).not.toContain("album incomplete");
    expect(runEvidenceLines({ path: "/music/Single", status: "healthy",
      evidence: { completionBasis: "verified_track_core", diagnostics: [{
        stage: "coverage", localFiles: 1, completeTrackCore: true,
      }] },
    })).toContain("The physical file had a verified title and artists; edition unresolved.");
  });

  it("does not infer strict completion from old field counts", () => {
    const lines = runEvidenceLines({
      path: "/music/Legacy", status: "healthy",
      evidence: { diagnostics: [{ stage: "coverage", localFiles: 2,
        verifiedTracks: 2, writtenFiles: 2, completeAlbum: false }] },
    });
    expect(lines.join(" ")).not.toContain("had verified titles and artists");
  });
});

it("labels core-only completion with its actual scope", () => {
  expect(describeRunItemReason({path: "/music/Collection", status: "healthy",
    reason: "verified_track_core", authority: "musicbrainz"}))
    .toBe("Track titles/artists verified; edition unresolved · via musicbrainz");
});

it("explains a format readback conflict without promoting provider field counts", () => {
  const lines = runEvidenceLines({path: "/music/APE", status: "needs_review",
    evidence: {diagnostics: [{stage: "acoustid", coreReadbackMatched: false},
      {stage: "coverage", localFiles: 1, verifiedTracks: 1, completeTrackCore: false}]}});
  expect(lines).toContain("Written title or ordered artist credits did not match the verified fields.");
  expect(lines.join(" ")).not.toContain("had verified titles and artists");
});

describe("reasonLabel", () => {
  // An operator seeing "Needs review" must learn what to look at; a raw code
  // like provider_incomplete tells them nothing, so every code the tagger emits
  // reads as plain English.
  it("words a known code in plain English", () => {
    expect(reasonLabel("provider_incomplete")).not.toBe("provider_incomplete");
    expect(reasonLabel("recording_identity")).toMatch(/recording/i);
    // Every album a provider outage touches waits under this code.
    expect(reasonLabel("provider_retry_scheduled")).toMatch(/retry/i);
    expect(reasonLabel("provider_retry_scheduled")).not.toContain("_");
  });

  // A code added to the tagger later must still show something truthful
  // rather than blank out or throw.
  it("falls back to the raw code for one it does not know", () => {
    expect(reasonLabel("brand_new_code")).toBe("brand_new_code");
  });

  it("keeps the verified-track-core wording the run ledger already shows", () => {
    expect(reasonLabel("verified_track_core")).toBe(
      "Track titles/artists verified; edition unresolved",
    );
  });

  // The operator can only fix a misfiled album if the line names the folder
  // and what the catalogue expected, so each kind states its own specifics.
  it("names the specifics of a layout finding", () => {
    expect(
      findingLabel({
        kind: "artistFolderMisspelt",
        folder: "The killer",
        providerArtist: "The Killers",
      }),
    ).toBe('Artist folder "The killer" may be misspelt; the catalogue says "The Killers"');
    expect(
      findingLabel({
        kind: "compilationInArtistFolder",
        folderArtist: "Some Artist",
      }),
    ).toBe('Compilation filed under the artist folder "Some Artist"');
    expect(
      findingLabel({
        kind: "albumArtistConflict",
        expected: "Folder Artist",
        found: ["Adam", "Zed"],
      }),
    ).toBe('Album artist tags (Adam, Zed) disagree with the folder "Folder Artist"');
    expect(findingLabel({ kind: "unplaceablePath" })).toBe(
      "The folder's position in the library does not say who the album artist is",
    );
  });

  // Under Compilations the expected credit is not a folder name, so naming
  // "Various Artists" as the folder would send the operator to the wrong place.
  it("does not call Various Artists a folder", () => {
    expect(
      findingLabel({
        kind: "albumArtistConflict",
        expected: "Various Artists",
        found: ["Someone"],
      }),
    ).toBe("Album artist tags (Someone) disagree with the Compilations folder");
  });

  // A server older than the renderer sends the code alone; it must still
  // read as English rather than as a raw code.
  it("words a layout code that arrives without its finding", () => {
    for (const code of [
      "artist_folder_misspelt",
      "compilation_in_artist_folder",
      "album_artist_conflict",
      "unplaceable_path",
    ]) {
      expect(reasonLabel(code)).not.toBe(code);
    }
  });
});

// Forty reason codes are the tagger's vocabulary, not the operator's. Seven
// plain groups are what the operator sees, so a code that falls through to
// "other" is one nobody wrote a sentence for.
describe("review groups", () => {
  it("places every worded reason code in a group other than 'other'", () => {
    for (const code of Object.keys(REASON_LABEL)) {
      expect(reviewGroupOf(code).id, code).not.toBe("other");
    }
  });

  it("lists each code in exactly one group", () => {
    const all = REVIEW_GROUPS.flatMap((group) => group.codes);
    expect(new Set(all).size).toBe(all.length);
  });

  it("sends a code it does not know to 'other', and an absent code too", () => {
    expect(reviewGroupOf("brand_new_code").id).toBe("other");
    expect(reviewGroupOf(undefined).id).toBe("other");
  });

  it("gives each group a title, a summary and advice an operator can read", () => {
    for (const group of REVIEW_GROUPS) {
      expect(group.title).not.toMatch(/_/);
      expect(group.summary.length).toBeGreaterThan(10);
      expect(group.advice.length).toBeGreaterThan(10);
    }
    expect(REVIEW_GROUPS).toHaveLength(8);
  });

  it("words the codes the first label pass missed", () => {
    for (const code of [
      "ai_genre_fill",
      "acoustid_unavailable",
      "acoustid_incomplete",
      "recording_readback_conflict",
      "basic_tag_clear_conflict",
      "ai_cancelled",
      "ai_circuit_checkpoint_failed",
      "cancelled",
    ]) {
      expect(reasonLabel(code), code).not.toBe(code);
    }
  });
});

describe("reviewActions", () => {
  const review = (extra: Partial<MonitoredRelease> = {}): MonitoredRelease => ({
    path: "/library/A/B",
    status: "needs_review",
    reason: "provider_incomplete",
    ...extra,
  });
  const proposal = { runId: "r", confidence: 0.6, tracks: [] };

  // Accept means "write what is proposed". With nothing proposed there is
  // nothing to accept, and a button that does nothing misleads.
  it("offers Accept only when there is a proposal or a fixable finding", () => {
    expect(reviewActions(review())).toEqual(["retry", "edit", "done"]);
    expect(reviewActions(review({ proposal }))).toEqual(["accept", "retry", "edit", "done"]);
    const misspelt = { kind: "artistFolderMisspelt" as const, folder: "a", providerArtist: "b" };
    expect(reviewActions(review({ finding: misspelt }))).toContain("accept");
    expect(reviewActions(review({ finding: { kind: "unplaceablePath" } }))).not.toContain("accept");
  });

  // Edit tags opens the album dialog, which does not depend on navigating
  // anywhere, so it is offered for every review.
  it("always offers Edit tags for a review", () => {
    expect(reviewActions(review())).toContain("edit");
  });

  it("offers nothing for an album that is not waiting on review", () => {
    expect(reviewActions({ path: "/a", status: "healthy" })).toEqual([]);
  });
});

// A library path is long and both sides share most of it. Only the part that
// changes tells the operator what the move does.
describe("describeMove", () => {
  it("shows only where the two places differ", () => {
    expect(describeMove({ from: "/m/Lib/The killer", to: "/m/Lib/The Killers" })).toBe(
      "The killer → The Killers",
    );
    expect(describeMove({ from: "/m/Lib/Moby/Cafe Mix", to: "/m/Lib/Compilations/Cafe Mix" })).toBe(
      "Moby/Cafe Mix → Compilations/Cafe Mix",
    );
  });
});

// The details sit inside a scrolling table, which clips anything positioned
// inside it. The tooltip is pinned to the window instead, so where it opens
// must keep all of it on screen: that is what these assert.
describe("placeTooltip", () => {
  const viewport = { width: 1920, height: 1080 };

  it("opens below the trigger when there is room", () => {
    const place = placeTooltip({ top: 300, bottom: 316, left: 900 }, viewport);
    expect(place.top).toBeGreaterThan(316);
    expect(place.bottom).toBeUndefined();
    expect(place.maxHeight).toBeLessThanOrEqual(1080 - 316);
  });

  it("opens above a trigger near the bottom of the window", () => {
    const place = placeTooltip({ top: 1000, bottom: 1016, left: 900 }, viewport);
    expect(place.top).toBeUndefined();
    expect(place.bottom).toBeGreaterThan(1080 - 1000);
    expect(place.maxHeight).toBeLessThanOrEqual(1000);
  });

  it("never runs off the right edge or the left edge", () => {
    const right = placeTooltip({ top: 300, bottom: 316, left: 1880 }, viewport);
    expect(right.left + right.width).toBeLessThanOrEqual(1920);
    const phone = placeTooltip({ top: 300, bottom: 316, left: 200 }, { width: 390, height: 844 });
    expect(phone.left).toBeGreaterThanOrEqual(0);
    expect(phone.left + phone.width).toBeLessThanOrEqual(390);
  });

  it("keeps a narrower tooltip on screen at its own width", () => {
    const right = placeTooltip({ top: 300, bottom: 316, left: 1880 }, viewport, 240);
    expect(right.width).toBe(240);
    expect(right.left + right.width).toBeLessThanOrEqual(1920);
  });
});
