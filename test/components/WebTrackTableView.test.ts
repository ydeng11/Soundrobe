// @vitest-environment jsdom
/**
 * The header's filter and sort act on what the table shows, so one accessor
 * (`columnText`) feeds both. These tests pin that a filter matches what a
 * person reads in a cell, that sort keeps the album-then-disc-then-track order
 * the workspace has always had, and that saved column widths cannot break the
 * table when storage holds something unexpected.
 */

import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, cleanup, renderHook } from "@testing-library/react";
import type { TrackData } from "../../src/shared/desktop-api";
import { installMemoryStorage } from "../helpers/storage";
import {
  COLUMN_WIDTHS_KEY,
  MIN_COLUMN_WIDTH,
  arrangeTracks,
  columnPixels,
  columnText,
  parseColumnWidths,
  useTableView,
  type TableView,
} from "../../src/web/trackTableView";

let restoreStorage: () => void;
beforeEach(() => {
  restoreStorage = installMemoryStorage();
});
afterEach(() => {
  cleanup();
  restoreStorage();
});

function track(path: string, overrides: Partial<TrackData> = {}): TrackData {
  return {
    path, title: path, artist: "Lead", artists: ["Lead"], album: "Album",
    albumArtist: "Lead", albumArtists: ["Lead"], remixers: [], trackNumber: 1, trackTotal: 2,
    discNumber: 1, discTotal: 1, year: "2019", genre: "Ambient", composer: null,
    comment: null, description: null, lyrics: null, compilation: null,
    musicbrainzTrackId: null, musicbrainzAlbumId: null, musicbrainzArtistId: null,
    discogsArtistId: null, discogsReleaseId: null, hasCover: false, sizeBytes: 1,
    bitrate: null, sampleRate: null, codec: "flac", duration: 1, ...overrides,
  };
}

const view = (overrides: Partial<TableView> = {}): TableView => ({
  sort: { key: "trackNumber", ascending: true },
  filters: {},
  widths: {},
  ...overrides,
});

describe("columnText", () => {
  it("reads the text a person sees in each column", () => {
    const t = track("/m/Album/01 One.flac", { artists: ["Lead", "Guest"], lyrics: "la" });
    const names = new Set(["01 one.lrc"]);
    expect(columnText("fileName", t, names)).toBe("01 One.flac");
    expect(columnText("artists", t, names)).toBe("Lead, Guest");
    expect(columnText("lyrics", t, names)).toBe("Yes");
    expect(columnText("lrc", t, names)).toBe("Yes");
    expect(columnText("lrc", t, new Set())).toBe("No");
    expect(columnText("year", t, names)).toBe("2019");
    expect(columnText("cover", t, names)).toBe("");
  });
});

describe("arrangeTracks", () => {
  const a = track("/m/Album/a.flac", { title: "Alpha", artists: ["Lead", "Guest"], trackNumber: 2 });
  const b = track("/m/Album/b.flac", { title: "Beta", artists: ["Other"], trackNumber: 1, genre: "Jazz" });

  it("filters by contains, ignoring case, and matches every credited artist", () => {
    expect(arrangeTracks([a, b], view({ filters: { title: "ALP" } }), undefined)).toEqual([a]);
    expect(arrangeTracks([a, b], view({ filters: { artists: "guest" } }), undefined)).toEqual([a]);
  });

  it("requires every column filter to match", () => {
    expect(arrangeTracks([a, b], view({ filters: { title: "a", genres: "jazz" } }), undefined)).toEqual([b]);
  });

  it("lets the Track filter match the title the cell shows when the Title column is hidden", () => {
    expect(arrangeTracks([a, b], view({ filters: { fileName: "alpha" } }), undefined)).toEqual([]);
    expect(arrangeTracks([a, b], view({ filters: { fileName: "alpha" } }), undefined, { titleInFileName: true })).toEqual([a]);
  });

  it("ignores a blank filter", () => {
    expect(arrangeTracks([a, b], view({ filters: { title: "  " } }), undefined)).toHaveLength(2);
  });

  it("sorts by track number within the album and reverses on descending", () => {
    expect(arrangeTracks([a, b], view(), undefined)).toEqual([b, a]);
    expect(arrangeTracks([a, b], view({ sort: { key: "trackNumber", ascending: false } }), undefined)).toEqual([a, b]);
  });

  it("sorts a column by its text, naturally, so 2 comes before 10", () => {
    const ten = track("/m/Album/ten.flac", { title: "Track 10" });
    const two = track("/m/Album/two.flac", { title: "Track 2" });
    expect(arrangeTracks([ten, two], view({ sort: { key: "title", ascending: true } }), undefined)).toEqual([two, ten]);
  });

  it("keeps albums in folder order and discs grouped when sorting by track number", () => {
    const first = track("/m/2001 First/01.flac", { trackNumber: 1 });
    const secondDisc2 = track("/m/2002 Second/09.flac", { trackNumber: 1, discNumber: 2 });
    const secondDisc1 = track("/m/2002 Second/10.flac", { trackNumber: 9, discNumber: 1 });
    expect(arrangeTracks([secondDisc2, secondDisc1, first], view(), undefined)).toEqual([first, secondDisc1, secondDisc2]);
  });

  it("does not mutate its input", () => {
    const input = [a, b];
    arrangeTracks(input, view(), undefined);
    expect(input).toEqual([a, b]);
  });
});

describe("columnPixels", () => {
  // The workspace's default columns with their reference widths, `#` first and Time last.
  const workspace = [
    { key: "trackNumber", width: 44 },
    { key: "fileName", width: 174 },
    { key: "artists", width: 92 },
    { key: "albums", width: 148 },
    { key: "albumArtist", width: 100 },
    { key: "year", width: 56 },
    { key: "genres", width: 78 },
    { key: "time", width: 58 },
  ] as const;
  const sum = (values: number[]) => values.reduce((total, value) => total + value, 0);
  const near = (actual: number[], expected: number[]) => {
    expect(actual).toHaveLength(expected.length);
    expected.forEach((width, index) => expect(Math.abs(actual[index] - width)).toBeLessThanOrEqual(2));
  };

  it("gives each tag column the reference's share of the pane, so Track is wide and Year narrow", () => {
    const pixels = columnPixels(workspace, {}, 1230);
    near(pixels, [44, 303, 160, 258, 174, 97, 136, 58]);
    expect(sum(pixels)).toBeCloseTo(1230, 6);
  });

  it("holds the reference widths in a pane narrower than them, and before the pane is measured", () => {
    const reference = workspace.map((column) => column.width);
    expect(columnPixels(workspace, {}, 390)).toEqual(reference);
    expect(columnPixels(workspace, {}, 0)).toEqual(reference);
  });

  it("keeps a dragged width and shares what is left, still filling the pane", () => {
    const pixels = columnPixels(workspace, { albums: 100, time: 80 }, 1230);
    expect(pixels[3]).toBe(100);
    expect(pixels[7]).toBe(80);
    expect(pixels[0]).toBe(44);
    expect(sum(pixels)).toBeCloseTo(1230, 6);
    expect(pixels[1] / pixels[2]).toBeCloseTo(174 / 92, 6);
  });

  it("hands a hidden column's share to the ones that remain", () => {
    const pixels = columnPixels(workspace.filter((column) => column.key !== "albums"), {}, 1230);
    expect(sum(pixels)).toBeCloseTo(1230, 6);
    expect(pixels[1]).toBeGreaterThan(columnPixels(workspace, {}, 1230)[1]);
  });

  it("keeps every width the person set when no column is left to share", () => {
    expect(columnPixels([{ key: "title", width: 118 }], { title: 200 }, 1230)).toEqual([200]);
  });
});

describe("parseColumnWidths", () => {
  it("keeps sane widths and drops everything else", () => {
    const parsed = parseColumnWidths(JSON.stringify({ title: 200, artists: "wide", bogus: 90, year: 1, albums: -4, time: 80 }));
    expect(parsed).toEqual({ title: 200, time: 80 });
  });

  it("returns no overrides for missing or corrupt storage", () => {
    expect(parseColumnWidths(null)).toEqual({});
    expect(parseColumnWidths("{nope")).toEqual({});
    expect(parseColumnWidths("[1,2]")).toEqual({});
  });
});

describe("useTableView", () => {
  it("starts on track-number order with no filters and saved widths", () => {
    window.localStorage.setItem(COLUMN_WIDTHS_KEY, JSON.stringify({ title: 220 }));
    const { result } = renderHook(() => useTableView());
    expect(result.current.view.sort).toEqual({ key: "trackNumber", ascending: true });
    expect(result.current.view.filters).toEqual({});
    expect(result.current.view.widths).toEqual({ title: 220 });
  });

  it("persists a resize, never below the minimum, and shares it through storage", () => {
    const { result } = renderHook(() => useTableView());
    act(() => result.current.setWidths({ title: 5 }));
    expect(result.current.view.widths).toEqual({ title: MIN_COLUMN_WIDTH });
    expect(JSON.parse(window.localStorage.getItem(COLUMN_WIDTHS_KEY) ?? "{}")).toEqual({ title: MIN_COLUMN_WIDTH });

    const second = renderHook(() => useTableView());
    expect(second.result.current.view.widths).toEqual({ title: MIN_COLUMN_WIDTH });
  });

  it("keeps filters and sort out of storage", () => {
    const { result } = renderHook(() => useTableView());
    act(() => result.current.setFilters({ title: "x" }));
    act(() => result.current.setSort({ key: "title", ascending: false }));
    expect(window.localStorage.getItem(COLUMN_WIDTHS_KEY)).toBeNull();
    expect(result.current.view.filters).toEqual({ title: "x" });
    expect(result.current.view.sort).toEqual({ key: "title", ascending: false });
  });
});
