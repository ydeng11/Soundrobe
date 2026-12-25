// @vitest-environment jsdom
/**
 * Drafts exist so a person can edit across tracks and write once. These tests
 * pin what protects their files and their typing: only touched fields are
 * written, a shared field reaches every selected file in one call, a field the
 * files disagree on is never overwritten by being left alone, a failed save
 * keeps the work, opening another folder or reloading the page never drops it
 * unsaid, and a message about a save never outlives the files it is about.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import type { TrackData } from "../../src/shared/desktop-api";
import { FILE_GONE, draftGroups, useTagDrafts, type FileDraft } from "../../src/web/useTagDrafts";

function track(path: string, overrides: Partial<TrackData> = {}): TrackData {
  return {
    path, title: path, artist: "Lead", artists: ["Lead", "Guest"], album: "Album",
    albumArtist: "Lead", albumArtists: ["Lead"], trackNumber: 1, trackTotal: 2,
    discNumber: 1, discTotal: 1, year: "2019", genre: "Ambient", composer: null,
    comment: null, description: null, lyrics: null, compilation: null,
    musicbrainzTrackId: null, musicbrainzAlbumId: null, musicbrainzArtistId: null,
    discogsArtistId: null, discogsReleaseId: null, hasCover: false, sizeBytes: 1,
    bitrate: null, sampleRate: null, codec: "flac", duration: 1, ...overrides,
  };
}

const TRACKS = [track("/a", { album: "One" }), track("/b", { album: "Two" })];

type Updates = Array<{ path: string; fields: Record<string, unknown> }>;

const written = (updates: Updates) => ({
  tracks: updates.map((update) => track(update.path)),
  failures: [] as Array<{ path: string; error: string }>,
});

// A hook left mounted would still be listening for the next test's page reload.
afterEach(cleanup);

function setup(
  writeTracks = vi.fn(async (updates: Updates) => written(updates)),
  checkFileExists = vi.fn(async (_path: string) => true),
) {
  const onWritten = vi.fn();
  const view = renderHook(
    (props: { tracks: TrackData[]; viewKey: string }) =>
      useTagDrafts({ api: { writeTracks, checkFileExists }, onWritten, ...props }),
    { initialProps: { tracks: TRACKS, viewKey: "open folder" } },
  );
  /** The reader moves on: another folder, or another selection. */
  const show = (tracks: TrackData[], viewKey = "another folder") => view.rerender({ tracks, viewKey });
  return { ...view, show, writeTracks, checkFileExists, onWritten };
}

/** A reload or closed tab, and whether the page asked the browser to warn first. */
const leaveWarned = () => !window.dispatchEvent(new Event("beforeunload", { cancelable: true }));

describe("useTagDrafts", () => {
  it("writes a shared field to every selected file in one call", async () => {
    const { result, writeTracks } = setup();
    act(() => result.current.setShared(["/a", "/b"], "year", "2001"));
    await act(() => result.current.save());
    expect(writeTracks).toHaveBeenCalledTimes(1);
    expect(writeTracks).toHaveBeenCalledWith([
      { path: "/a", fields: { year: "2001" } },
      { path: "/b", fields: { year: "2001" } },
    ]);
  });

  it("never writes a field the files disagree on unless it was edited", async () => {
    const { result, writeTracks } = setup();
    act(() => result.current.setShared(["/a", "/b"], "year", "2001"));
    // Typing into the mixed Album field and clearing it again must restore each file's own value.
    act(() => result.current.setShared(["/a", "/b"], "album", "Typed"));
    act(() => result.current.setShared(["/a", "/b"], "album", ""));
    await act(() => result.current.save());
    expect(writeTracks.mock.calls[0][0].map((update) => Object.keys(update.fields))).toEqual([["year"], ["year"]]);
    expect(result.current.value("/a", "album")).toBe("One");
  });

  it("changes each file's own list, and a list edited back to the file's is not a draft", async () => {
    const { result, writeTracks } = setup();
    // Credit an extra name on /b alone, then remove it across both files.
    act(() => result.current.updateList(["/b"], "artists", (list) => [...list, "Only B"]));
    act(() => result.current.updateList(["/a", "/b"], "artists", (list) => list.filter((name) => name !== "Only B")));
    // /b is back to what its file holds and /a was never changed, so neither is a draft.
    expect(result.current.drafts).toEqual({});

    act(() => result.current.updateList(["/a", "/b"], "genre", (list) => [...list, "Jazz"]));
    await act(() => result.current.save());
    expect(writeTracks).toHaveBeenCalledWith([
      { path: "/a", fields: { genre: "Ambient; Jazz" } },
      { path: "/b", fields: { genre: "Ambient; Jazz" } },
    ]);
  });

  it("leaves a file with a track number that is not a whole number unwritten, and says so on that file only", async () => {
    // Writing nothing for it while reporting "saved" would silently throw the person's edit away.
    const { result, writeTracks } = setup();
    act(() => result.current.setField("/a", "trackNumber", "3b"));
    act(() => result.current.setField("/b", "year", "2001"));
    await act(() => result.current.save());
    expect(writeTracks.mock.calls).toEqual([[[{ path: "/b", fields: { year: "2001" } }]]]);
    expect(result.current.drafts["/a"].fields).toEqual({ trackNumber: "3b" });
    expect(result.current.drafts["/a"].failure).toBe("Track must be a whole number.");
    expect(result.current.saved).toEqual(["/b"]);
  });

  it("writes the artist list as edited, so guest credits survive a new lead", async () => {
    const { result, writeTracks } = setup();
    act(() => result.current.setField("/a", "artists", ["New Lead", "Guest"]));
    await act(() => result.current.save());
    expect(writeTracks.mock.calls[0][0]).toEqual([{ path: "/a", fields: { artists: ["New Lead", "Guest"], artist: "New Lead & Guest" } }]);
  });

  it("holds each file's draft while another is edited, then saves both", async () => {
    const { result, writeTracks } = setup();
    act(() => result.current.setField("/a", "genre", ["Jazz"]));
    act(() => result.current.setField("/b", "year", "2001"));
    expect(Object.keys(result.current.drafts)).toEqual(["/a", "/b"]);
    await act(() => result.current.save());
    expect(writeTracks.mock.calls[0][0]).toHaveLength(2);
    expect(result.current.drafts).toEqual({});
    expect(result.current.saved).toEqual(["/a", "/b"]);
  });

  it("a rejected write keeps the drafts, says why on each, and a retry can succeed", async () => {
    const writeTracks = vi.fn()
      .mockRejectedValueOnce(new Error("disk is read-only"))
      .mockImplementation(async (updates: Updates) => written(updates));
    const { result } = setup(writeTracks);
    act(() => result.current.setField("/a", "genre", ["Jazz"]));
    await act(() => result.current.save());
    expect(result.current.drafts["/a"].fields).toEqual({ genre: ["Jazz"] });
    expect(result.current.drafts["/a"].failure).toBe("disk is read-only");
    expect(result.current.saved).toBeNull();

    // Correcting the value is not saving it, so the file still counts as failed.
    act(() => result.current.setField("/a", "genre", ["Blues"]));
    expect(result.current.drafts["/a"].failure).toBe("disk is read-only");

    await act(() => result.current.save());
    await waitFor(() => expect(result.current.saved).toEqual(["/a"]));
    expect(result.current.drafts).toEqual({});
  });

  it("keeps only the drafts of files that failed in a partial write", async () => {
    const writeTracks = vi.fn(async () => ({
      tracks: [track("/a")],
      failures: [{ path: "/b", error: "locked" }],
    }));
    const { result } = setup(writeTracks);
    act(() => result.current.setShared(["/a", "/b"], "year", "2001"));
    await act(() => result.current.save());
    expect(Object.keys(result.current.drafts)).toEqual(["/b"]);
    expect(result.current.drafts["/b"].failure).toBe("locked");
    expect(result.current.saved).toEqual(["/a"]);
  });

  it("discards only the files asked for, and takes their failures with them", async () => {
    // A failure that outlived its edits would go on claiming they were kept.
    const C = track("/c");
    const { result, show } = setup(vi.fn().mockRejectedValue(new Error("nope")));
    show([...TRACKS, C]);
    for (const path of ["/a", "/b", "/c"]) act(() => result.current.setField(path, "year", "2001"));
    await act(() => result.current.save());
    act(() => result.current.discard(["/b"]));
    expect(Object.keys(result.current.drafts)).toEqual(["/a", "/c"]);
    act(() => result.current.discard(["/a", "/c"]));
    expect(result.current.drafts).toEqual({});
  });

  it("keeps a draft after its folder closes, and saves it with the right patch", async () => {
    // Opening another album used to delete the typing, with no prompt.
    const { result, show, writeTracks, checkFileExists } = setup();
    act(() => result.current.setField("/a", "artists", ["New Lead", "Guest"]));
    show([]);
    expect(result.current.value("/a", "artists")).toEqual(["New Lead", "Guest"]);
    expect(result.current.value("/a", "album")).toBe("One");
    await act(() => result.current.save());
    // The server refuses a whole batch for one path that does not resolve, so a file outside the open folder is checked.
    expect(checkFileExists.mock.calls).toEqual([["/a"]]);
    expect(writeTracks.mock.calls[0][0]).toEqual([
      { path: "/a", fields: { artists: ["New Lead", "Guest"], artist: "New Lead & Guest" } },
    ]);
    expect(result.current.drafts).toEqual({});
  });

  it("names a file that has left the disk, keeps its draft and still writes the others", async () => {
    const { result, show, writeTracks } = setup(undefined, vi.fn(async (path: string) => path !== "/a"));
    act(() => result.current.setField("/a", "year", "2001"));
    act(() => result.current.setField("/b", "year", "2002"));
    show([]);
    await act(() => result.current.save());
    expect(writeTracks.mock.calls[0][0]).toEqual([{ path: "/b", fields: { year: "2002" } }]);
    expect(result.current.drafts["/a"].fields).toEqual({ year: "2001" });
    expect(result.current.drafts["/a"].failure).toBe(FILE_GONE);
    expect(result.current.saved).toEqual(["/b"]);

    // The file is back: saying it is not there would now be false.
    show([track("/a", { album: "One" })], "its folder");
    expect(result.current.drafts["/a"].failure).toBeNull();
    expect(result.current.drafts["/a"].fields).toEqual({ year: "2001" });
  });

  it("writes nothing when the only drafted file has left the disk", async () => {
    const { result, show, writeTracks } = setup(undefined, vi.fn(async () => false));
    act(() => result.current.setField("/a", "year", "2001"));
    show([]);
    await act(() => result.current.save());
    expect(writeTracks).not.toHaveBeenCalled();
    expect(result.current.saved).toBeNull();
  });

  it("keeps every draft and says why when the files cannot be checked", async () => {
    const { result, show, writeTracks } = setup(undefined, vi.fn().mockRejectedValue(new Error("service is unreachable")));
    act(() => result.current.setField("/a", "year", "2001"));
    show([]);
    await act(() => result.current.save());
    expect(writeTracks).not.toHaveBeenCalled();
    expect(result.current.drafts["/a"].failure).toBe("service is unreachable");
  });

  it("compares drafts with the file as last read, dropping what the file now holds", () => {
    // Another tool may have written the same value; calling that unsaved would be false.
    const { result, show } = setup();
    act(() => result.current.setField("/a", "genre", ["Jazz"]));
    act(() => result.current.setField("/a", "year", "2001"));
    act(() => result.current.setField("/b", "year", "2001"));
    show([track("/a", { album: "One", genre: "Jazz" }), track("/b", { album: "Two", year: "2001" })]);
    expect(Object.keys(result.current.drafts)).toEqual(["/a"]);
    expect(result.current.drafts["/a"].fields).toEqual({ year: "2001" });
  });

  it("warns before a reload or closed tab only while something is unsaved", () => {
    const { result, show, unmount } = setup();
    expect(leaveWarned()).toBe(false);
    act(() => result.current.setField("/a", "year", "2001"));
    expect(leaveWarned()).toBe(true);
    // The warning covers files whose folder is no longer open.
    show([]);
    expect(leaveWarned()).toBe(true);
    act(() => result.current.discard(["/a"]));
    expect(leaveWarned()).toBe(false);
    act(() => result.current.setField("/a", "year", "2001"));
    unmount();
    expect(leaveWarned()).toBe(false);
  });

  it("keeps a renamed file's draft under its new path", async () => {
    const { result, show, writeTracks } = setup();
    act(() => result.current.setField("/a", "year", "2001"));
    act(() => result.current.move(new Map([["/a", "/a-renamed"]])));
    show([track("/a-renamed", { album: "One" }), TRACKS[1]]);
    expect(Object.keys(result.current.drafts)).toEqual(["/a-renamed"]);
    await act(() => result.current.save());
    expect(writeTracks.mock.calls[0][0]).toEqual([{ path: "/a-renamed", fields: { year: "2001" } }]);
  });

  it("forgets the confirmation once the view or an edit changes, and not before", async () => {
    const { result, show } = setup();
    act(() => result.current.setField("/a", "year", "2001"));
    await act(() => result.current.save());
    show([...TRACKS], "open folder");
    expect(result.current.saved).toEqual(["/a"]);
    show(TRACKS, "another selection");
    expect(result.current.saved).toBeNull();

    act(() => result.current.noteSaved(["/b"]));
    expect(result.current.saved).toEqual(["/b"]);
    act(() => result.current.setField("/a", "year", "2002"));
    expect(result.current.saved).toBeNull();
  });

  it("keeps the confirmation of a save during which the selection changed", async () => {
    let finish!: () => void;
    const writeTracks = vi.fn((updates: Updates) =>
      new Promise<ReturnType<typeof written>>((resolve) => { finish = () => resolve(written(updates)); }));
    const { result, show } = setup(writeTracks);
    act(() => result.current.setField("/a", "year", "2001"));
    let done!: Promise<void>;
    await act(async () => { done = result.current.save(); });
    show(TRACKS, "another selection");
    await act(async () => { finish(); await done; });
    expect(result.current.saved).toEqual(["/a"]);
  });

  it("records files written by More tags without touching the drafts", () => {
    const { result } = setup();
    act(() => result.current.setField("/a", "year", "2001"));
    act(() => result.current.noteSaved(["/b"]));
    expect(result.current.saved).toEqual(["/b"]);
    expect(Object.keys(result.current.drafts)).toEqual(["/a"]);
  });

  it("does not write when a field is edited back to what the file holds", async () => {
    const { result, writeTracks } = setup();
    act(() => result.current.setField("/a", "genre", ["Jazz"]));
    act(() => result.current.setField("/a", "genre", ["Ambient"]));
    act(() => result.current.setField("/a", "year", "2001"));
    act(() => result.current.setField("/a", "year", "2019"));
    await act(() => result.current.save());
    expect(writeTracks).not.toHaveBeenCalled();
  });
});

describe("draftGroups", () => {
  const ROOTS = [{ id: "m", name: "Music", path: "/music" }, { id: "a", name: "Archive", path: "/archive" }];
  const library = { roots: ROOTS, openRoot: "/music" };
  const drafted = (paths: string[], failure: (path: string) => string | null = () => null) =>
    Object.fromEntries(paths.map((path): [string, FileDraft] =>
      [path, { base: track(path), fields: { year: "2001" }, failure: failure(path) }]));
  const OK1 = "/music/Radiohead/OK Computer/01.flac";
  const OK2 = "/music/Radiohead/OK Computer/02.flac";

  it("splits the selection from the rest of the folder, and names other albums as the tree does", () => {
    // The person has to know which albums Save is about to write. "CD1" names none of them.
    const rainbows = ["/music/Radiohead/In Rainbows/CD1/01.flac", "/music/Radiohead/In Rainbows/CD2/01.flac"];
    const loose = "/music/Solo Artist/loose.flac";
    const archived = "/archive/Unknown Artist/New Folder/x.flac";
    const groups = draftGroups(drafted([OK1, OK2, ...rainbows, loose, archived]), [OK1, OK2], [OK1], library);
    expect(groups.here).toEqual([OK1]);
    expect(groups.otherHere).toEqual([OK2]);
    expect(groups.elsewhere).toEqual([
      { folder: "/music/Radiohead/In Rainbows", label: "In Rainbows", paths: rainbows, gone: false },
      { folder: "/music/Solo Artist", label: "Solo Artist", paths: [loose], gone: false },
      { folder: "/archive/Unknown Artist/New Folder", label: "New Folder (Archive)", paths: [archived], gone: false },
    ]);
  });

  it("puts the artist in front of two albums with one name", () => {
    const paths = ["/music/Queen/Greatest Hits/01.flac", "/music/ABBA/Greatest Hits/01.flac"];
    expect(draftGroups(drafted(paths), [], [], library).elsewhere.map((group) => group.label))
      .toEqual(["Queen / Greatest Hits", "ABBA / Greatest Hits"]);
  });

  it("lists files that left the disk apart from the rest of their album", () => {
    // Opening the album would not show them, so they need their own way out.
    const groups = draftGroups(drafted([OK1, OK2], (path) => (path === OK2 ? FILE_GONE : null)), [], [], library);
    expect(groups.elsewhere.map(({ label, paths, gone }) => [label, paths, gone])).toEqual([
      ["OK Computer", [OK1], false],
      ["OK Computer", [OK2], true],
    ]);
  });
});
