/**
 * The tag model decides which files a More tags edit touches, so these tests
 * pin the desktop rule it exists to keep: an existing value changes only where
 * it already is, a new value goes to every selected file, and anything the
 * user did not edit is never written.
 */

import { describe, expect, it } from "vitest";
import type { ExtraTag, TrackData } from "../../src/shared/desktop-api";
import {
  fileTagsOf,
  invalidNumberField,
  keyFieldPatch,
  newRow,
  planWrites,
  readKeyField,
  rowsOf,
} from "../../src/web/tags";

function track(path: string, overrides: Partial<TrackData> = {}): TrackData {
  return {
    path,
    title: "Song",
    artist: "Lead",
    artists: ["Lead"],
    album: "Album",
    albumArtist: "Lead",
    albumArtists: ["Lead"],
    trackNumber: 1,
    trackTotal: 2,
    discNumber: 1,
    discTotal: 1,
    year: "2019",
    genre: "Ambient",
    composer: null,
    remixers: [],
    comment: null,
    description: null,
    lyrics: null,
    compilation: null,
    musicbrainzTrackId: null,
    musicbrainzAlbumId: null,
    musicbrainzArtistId: null,
    discogsArtistId: null,
    discogsReleaseId: null,
    hasCover: false,
    sizeBytes: 1,
    bitrate: null,
    sampleRate: null,
    codec: "flac",
    duration: 1,
    ...overrides,
  };
}

const extra = (key: string, value: string): ExtraTag => ({ key, value, source: "vorbis" });

describe("keyFieldPatch", () => {
  it("replaces the lead artist in place so guest credits survive", () => {
    const guest = track("/a.flac", { artists: ["Lead", "Guest"] });
    expect(keyFieldPatch({ artists: "New Lead" }, guest)).toEqual({ artists: ["New Lead", "Guest"] });
  });

  it("clearing the lead artist keeps the guests rather than erasing every credit", () => {
    const guest = track("/a.flac", { artists: ["Lead", "Guest"] });
    expect(keyFieldPatch({ artists: " " }, guest)).toEqual({ artists: ["Guest"] });
  });

  it("keeps the joined album artist and its first list entry in step", () => {
    const t = track("/a.flac", { albumArtists: ["Lead", "Other"] });
    expect(keyFieldPatch({ albumArtist: "Band" }, t)).toEqual({
      albumArtist: "Band",
      albumArtists: ["Band", "Other"],
    });
  });

  it("writes only the fields the draft names and turns blanks into null", () => {
    expect(keyFieldPatch({ genre: "Jazz", year: "" }, track("/a.flac"))).toEqual({
      genre: "Jazz",
      year: null,
    });
  });

  it("parses whole numbers, and flags any other value so save can stop on it", () => {
    const t = track("/a.flac");
    expect(keyFieldPatch({ trackNumber: "7", disc: "2" }, t)).toEqual({ trackNumber: 7, discNumber: 2 });
    expect(keyFieldPatch({ trackNumber: "" }, t)).toEqual({ trackNumber: null });
    expect(invalidNumberField({ trackNumber: "seven" })).toBe("trackNumber");
    expect(invalidNumberField({ disc: "1.5" })).toBe("disc");
    expect(invalidNumberField({ trackNumber: " 7 ", disc: "" })).toBeNull();
  });

  it("reads the lead artist and the album artist fallbacks the table shows", () => {
    expect(readKeyField(track("/a.flac", { artists: [], artist: "Solo" }), "artists")).toBe("Solo");
    expect(readKeyField(track("/a.flac", { albumArtist: null, albumArtists: ["Band"] }), "albumArtist")).toBe("Band");
  });
});

describe("planWrites", () => {
  const a = track("/a.flac", { artists: ["Lead", "Guest"] });
  const b = track("/b.flac", { artists: ["Lead", "Other"] });
  const files = () => [fileTagsOf(a, [extra("MOOD", "calm")]), fileTagsOf(b, [extra("MOOD", "tense")])];
  const edit = (field: string, from: string, patch: object) => {
    const rows = rowsOf(files());
    const row = rows.find((item) => item.field === field && item.from === from)!;
    return rows.map((item) => (item === row ? { ...item, ...patch } : item));
  };

  it("does not list a raw tag twice when it is also a standard field", () => {
    // readExtraTags returns ARTISTS, COMMENT and the provider IDs too; showing them twice
    // invites two edits of one tag through two writers.
    const file = fileTagsOf(track("/c.flac", { artists: ["Lead", "Guest"], comment: "note" }), [
      extra("ARTISTS", "Lead"), extra("ARTISTS", "Guest"), extra("COMMENT", "note"),
      extra("MUSICBRAINZ_TRACKID", "id-1"), extra("MOOD", "calm"),
    ]);
    const fields = rowsOf([file]).map((row) => row.field);
    expect(fields).not.toContain("ARTISTS");
    expect(fields).not.toContain("COMMENT");
    expect(fields).not.toContain("MUSICBRAINZ_TRACKID");
    expect(fields).toContain("MOOD");
  });

  it("keeps hidden raw tags in the extra-tag list, because that writer deletes any key it is not given", () => {
    const file = fileTagsOf(track("/c.flac", { artists: ["Lead", "Guest"] }), [
      extra("ARTISTS", "Lead"), extra("ARTISTS", "Guest"), extra("MOOD", "calm"),
    ]);
    const rows = rowsOf([file]).map((row) => (row.field === "MOOD" ? { ...row, value: "tense" } : row));
    const [write] = planWrites([file], rows);
    expect(write.extras).toEqual(expect.arrayContaining([
      { key: "ARTISTS", value: "Lead" }, { key: "ARTISTS", value: "Guest" }, { key: "MOOD", value: "tense" },
    ]));
    expect(write.extras).toHaveLength(3);
  });

  it("credits remixers as their own list, apart from artists, without listing the raw REMIXER tag", () => {
    // Navidrome reads the remixer role from REMIXER; folding remixers into Artists credits them as performers.
    const a = fileTagsOf(track("/r1.flac", { remixers: ["Kova", "Mira"] }), [extra("REMIXER", "Kova"), extra("REMIXER", "Mira")]);
    const b = fileTagsOf(track("/r2.flac", { remixers: ["Kova"] }), [extra("REMIXER", "Kova"), extra("TPE4", "Kova")]);
    const rows = rowsOf([a, b]);
    expect(rows.filter((row) => row.field === "remixers").map((row) => [row.from, row.carriers.length])).toEqual([["Kova", 2], ["Mira", 1]]);
    expect(rows.some((row) => ["REMIXER", "TPE4", "MIXARTIST"].includes(row.field))).toBe(false);

    const renamed = rows.map((row) => (row.field === "remixers" && row.from === "Mira" ? { ...row, value: "Mira Vale" } : row));
    expect(planWrites([a, b], renamed)).toEqual([{ path: "/r1.flac", fields: { remixers: ["Kova", "Mira Vale"] }, extras: null }]);
  });

  it("offers no empty remixers row on a track that has none", () => {
    const rows = rowsOf([fileTagsOf(track("/plain.flac"), [])]);
    expect(rows.some((row) => row.field === "remixers")).toBe(false);
  });

  it("renaming a value touches only the files that carry it", () => {
    const writes = planWrites(files(), edit("artists", "Guest", { value: "Visitor" }));
    expect(writes).toEqual([{ path: "/a.flac", fields: { artists: ["Lead", "Visitor"] }, extras: null }]);
  });

  it("removing a value clears it only on the files that carry it", () => {
    const writes = planWrites(files(), edit("artists", "Lead", { removed: true }));
    expect(writes.map((write) => write.path)).toEqual(["/a.flac", "/b.flac"]);
    expect(writes[0].fields).toEqual({ artists: ["Guest"] });
    expect(writes[1].fields).toEqual({ artists: ["Other"] });

    const onlyA = planWrites(files(), edit("artists", "Guest", { removed: true }));
    expect(onlyA).toEqual([{ path: "/a.flac", fields: { artists: ["Lead"] }, extras: null }]);
  });

  it("a new value goes to every selected file and a list never gets it twice", () => {
    const rows = [...rowsOf(files()), { ...newRow("artists"), value: "Guest" }];
    const writes = planWrites(files(), rows);
    // /a.flac already credits Guest, so only /b.flac changes.
    expect(writes).toEqual([{ path: "/b.flac", fields: { artists: ["Lead", "Other", "Guest"] }, extras: null }]);
  });

  it("lists only the tags the files carry, however many there are, with no empty rows", () => {
    // An empty row per known tag made the dialog read as a fixed form; any tag is added through Add tag instead.
    const file = fileTagsOf(track("/e.flac"), [
      extra("ENCODER", "EAC"), extra("REPLAYGAIN_TRACK_GAIN", "-6.1 dB"), extra("CATALOGNUMBER", "B0001"),
    ]);
    const rows = rowsOf([file]);
    expect(rows.map((row) => row.field)).toEqual([
      "artists", "albumArtists", "CATALOGNUMBER", "ENCODER", "REPLAYGAIN_TRACK_GAIN",
    ]);
    expect(rows.every((row) => row.from !== null)).toBe(true);
  });

  it("a new single-value tag is written to all selected files", () => {
    const rows = [...rowsOf(files()), { ...newRow("composer"), value: "Ravel" }];
    const writes = planWrites(files(), rows);
    expect(writes.map((write) => write.fields)).toEqual([{ composer: "Ravel" }, { composer: "Ravel" }]);
  });

  it("a new extra tag writes each file's complete extra-tag list", () => {
    const rows = [...rowsOf(files()), { ...newRow("LABEL"), value: "ECM" }];
    const writes = planWrites(files(), rows);
    expect(writes).toEqual([
      { path: "/a.flac", fields: null, extras: [{ key: "MOOD", value: "calm" }, { key: "LABEL", value: "ECM" }] },
      { path: "/b.flac", fields: null, extras: [{ key: "MOOD", value: "tense" }, { key: "LABEL", value: "ECM" }] },
    ]);
  });

  it("untouched rows write nothing", () => {
    expect(planWrites(files(), rowsOf(files()))).toEqual([]);
  });

  it("keeps timed lyrics when the plain text is edited", () => {
    const synced = track("/a.flac", { lyrics: { plainLyrics: "la", syncedLyrics: "[00:01.00]la", language: "en" } });
    const one = [fileTagsOf(synced, [])];
    const rows = rowsOf(one).map((row) => (row.field === "lyrics" ? { ...row, value: "la la\n" } : row));
    expect(planWrites(one, rows)[0].fields).toEqual({
      lyrics: { plainLyrics: "la la\n", syncedLyrics: "[00:01.00]la" },
    });
  });

  it("offers lyrics for one file only, since lyrics belong to one recording", () => {
    const lyrics = { plainLyrics: "la", syncedLyrics: null, language: "en" };
    const sung = [track("/a.flac", { lyrics }), track("/b.flac", { lyrics })].map((item) => fileTagsOf(item, []));
    expect(rowsOf(sung).some((row) => row.field === "lyrics")).toBe(false);
    expect(rowsOf(sung.slice(0, 1)).some((row) => row.field === "lyrics")).toBe(true);
  });
});
