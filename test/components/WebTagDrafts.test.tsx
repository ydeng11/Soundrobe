// @vitest-environment jsdom
/**
 * Drafts exist so a person can edit across tracks and write once. These tests
 * pin what protects their files: only touched fields are written, a shared
 * field reaches every selected file in one call, a field the files disagree on
 * is never overwritten by being left alone, and a failed save keeps the work.
 */

import { describe, expect, it, vi } from "vitest";
import { act, renderHook, waitFor } from "@testing-library/react";
import type { TrackData } from "../../src/shared/desktop-api";
import { useTagDrafts } from "../../src/web/useTagDrafts";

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

function setup(writeTracks = vi.fn(async (updates: Array<{ path: string; fields: Record<string, unknown> }>) => ({
  tracks: updates.map((update) => track(update.path)),
  failures: [],
}))) {
  const onWritten = vi.fn();
  const view = renderHook(() => useTagDrafts({ api: { writeTracks }, tracks: TRACKS, onWritten }));
  return { ...view, writeTracks, onWritten };
}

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

  it("refuses to save a track number that is not a whole number, and keeps the draft", async () => {
    // Writing nothing while reporting "saved" would silently throw the person's edit away.
    const { result, writeTracks } = setup();
    act(() => result.current.setField("/a", "trackNumber", "3b"));
    await act(() => result.current.save());
    expect(writeTracks).not.toHaveBeenCalled();
    expect(result.current.outcome).toEqual({ state: "failed", count: 1, reason: "Track must be a whole number." });
    expect(result.current.drafts["/a"]).toEqual({ trackNumber: "3b" });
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
    expect(result.current.results["/a"]).toEqual({ state: "saved" });
  });

  it("a rejected write keeps the drafts, reports why, and a retry can succeed", async () => {
    const writeTracks = vi.fn()
      .mockRejectedValueOnce(new Error("disk is read-only"))
      .mockImplementation(async (updates: Array<{ path: string }>) => ({
        tracks: updates.map((update) => track(update.path)),
        failures: [],
      }));
    const { result } = setup(writeTracks);
    act(() => result.current.setField("/a", "genre", ["Jazz"]));
    await act(() => result.current.save());
    expect(result.current.outcome).toEqual({ state: "failed", count: 1, reason: "disk is read-only" });
    expect(result.current.drafts["/a"]).toEqual({ genre: ["Jazz"] });
    expect(result.current.results["/a"]).toEqual({ state: "failed", reason: "disk is read-only" });

    await act(() => result.current.save());
    await waitFor(() => expect(result.current.outcome).toEqual({ state: "saved", count: 1 }));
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
    // The reason names the file, since several files can fail in one save.
    expect(result.current.outcome).toEqual({ state: "failed", count: 1, reason: "b: locked" });
  });

  it("cancel discards every draft and the failure that came with it", async () => {
    const { result } = setup(vi.fn().mockRejectedValue(new Error("nope")));
    act(() => result.current.setField("/a", "year", "2001"));
    await act(() => result.current.save());
    act(() => result.current.cancel());
    expect(result.current.drafts).toEqual({});
    expect(result.current.results).toEqual({});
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
