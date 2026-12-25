/**
 * The tag model decides which files a More tags edit touches, so these tests
 * pin the desktop rule it exists to keep: an existing value changes only where
 * it already is, a new value goes to every selected file, and anything the
 * user did not edit is never written.
 */

import { describe, expect, it } from "vitest";
import type { ExtraTag, TrackData } from "../../src/shared/desktop-api";
import {
  cellMark,
  fileTagsOf,
  invalidNumberField,
  keyFieldPatch,
  missingFields,
  newRow,
  parseEntry,
  planWrites,
  readKeyField,
  removedCount,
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

describe("multi-value key tags", () => {
  it("reads genres as separate values split on ';' only, so Discogs names with commas and slashes stay whole", () => {
    const t = track("/a.flac", { genre: "Folk, World, & Country; Funk / Soul;  ; Jazz " });
    expect(readKeyField(t, "genre")).toEqual(["Folk, World, & Country", "Funk / Soul", "Jazz"]);
    expect(readKeyField(track("/a.flac", { genre: null }), "genre")).toEqual([]);
  });

  it("reads every credited artist, lead first, falling back to the joined artist on older files", () => {
    expect(readKeyField(track("/a.flac", { artists: ["Lead", "Guest"] }), "artists")).toEqual(["Lead", "Guest"]);
    expect(readKeyField(track("/a.flac", { artists: [], artist: "Solo" }), "artists")).toEqual(["Solo"]);
  });

  it("never splits a typed artist name, so 'Earth, Wind & Fire' is one credit", () => {
    expect(parseEntry("artists", "  Earth, Wind & Fire ")).toEqual(["Earth, Wind & Fire"]);
    expect(parseEntry("artists", "Simon; Garfunkel")).toEqual(["Simon; Garfunkel"]);
    expect(parseEntry("genre", "Rock; Funk / Soul")).toEqual(["Rock", "Funk / Soul"]);
    expect(parseEntry("genre", " ; ")).toEqual([]);
  });

  it("reads every album artist, so a second name is not hidden behind the credit", () => {
    const t = track("/a.flac", {
      albumArtist: "Carlos Kleiber",
      albumArtists: ["Carlos Kleiber", "Wiener Philharmoniker"],
    });
    expect(readKeyField(t, "albumArtist")).toEqual(["Carlos Kleiber", "Wiener Philharmoniker"]);
    expect(readKeyField(track("/a.flac", { albumArtist: null, albumArtists: ["Band"] }), "albumArtist")).toEqual(["Band"]);
    expect(readKeyField(track("/a.flac", { albumArtist: " ", albumArtists: [] }), "albumArtist")).toEqual([]);
  });

  it("never splits an album artist, so a text-only credit stays one name", () => {
    const t = track("/a.flac", { albumArtist: "Zedd & Kesha", albumArtists: [] });
    expect(readKeyField(t, "albumArtist")).toEqual(["Zedd & Kesha"]);
    expect(parseEntry("albumArtist", " Earth, Wind & Fire ")).toEqual(["Earth, Wind & Fire"]);
    expect(parseEntry("albumArtist", "Simon; Garfunkel")).toEqual(["Simon; Garfunkel"]);
  });
});

describe("keyFieldPatch", () => {
  it("writes the whole artist list, lead first, so guest credits are kept or dropped exactly as shown", () => {
    const guest = track("/a.flac", { artists: ["Lead", "Guest"] });
    expect(keyFieldPatch({ artists: ["New Lead", "Guest"] }, guest)).toEqual({ artists: ["New Lead", "Guest"], artist: "New Lead & Guest" });
    expect(keyFieldPatch({ artists: ["Lead"] }, guest)).toEqual({ artists: ["Lead"], artist: "Lead" });
  });

  it("sends the artist credit players show with a changed list: the name, names joined with ' & ', or none", () => {
    // Navidrome and other players show ARTIST (TPE1), not the list; a list
    // saved on its own left that credit naming the old artist.
    const guest = track("/a.flac", { artist: "Lead feat. Guest", artists: ["Lead", "Guest"] });
    expect(keyFieldPatch({ artists: ["New Artist"] }, guest)).toEqual({
      artists: ["New Artist"],
      artist: "New Artist",
    });
    expect(keyFieldPatch({ artists: ["The Killers", "Toni Halliday"] }, guest)).toEqual({
      artists: ["The Killers", "Toni Halliday"],
      artist: "The Killers & Toni Halliday",
    });
    expect(keyFieldPatch({ artists: [] }, guest)).toEqual({ artists: [], artist: null });
    // Spacing alone does not change the list, so the credit stays as written.
    expect(keyFieldPatch({ artists: [" Lead", "Guest "] }, guest)).toEqual({ artists: ["Lead", "Guest"] });
  });

  it("joins genres with '; ' for the native writers to split, and clears the tag when none are left", () => {
    expect(keyFieldPatch({ genre: ["Folk, World, & Country", "Jazz"] }, track("/a.flac"))).toEqual({
      genre: "Folk, World, & Country; Jazz",
    });
    expect(keyFieldPatch({ genre: [] }, track("/a.flac"))).toEqual({ genre: null });
  });

  it("trims, drops blanks and drops repeats from artists and genres before writing", () => {
    const t = track("/a.flac");
    expect(keyFieldPatch({ artists: [" Lead ", "", "Guest", "Lead", "  "] }, t)).toEqual({ artists: ["Lead", "Guest"], artist: "Lead & Guest" });
    expect(keyFieldPatch({ genre: [" Jazz", "Jazz ", "", "Pop"] }, t)).toEqual({ genre: "Jazz; Pop" });
    expect(keyFieldPatch({ genre: ["  "] }, t)).toEqual({ genre: null });
  });

  it("writes the album artists shown and a credit naming the same people", () => {
    // Writing the edited credit over the first name alone left the second name
    // in the list, so ALBUMARTIST and ALBUMARTISTS named different people.
    const t = track("/a.flac", {
      albumArtist: "Carlos Kleiber & Wiener Philharmoniker",
      albumArtists: ["Carlos Kleiber", "Wiener Philharmoniker"],
    });
    expect(keyFieldPatch({ albumArtist: ["Carlos Kleiber", "Vienna Philharmonic"] }, t)).toEqual({
      albumArtists: ["Carlos Kleiber", "Vienna Philharmonic"],
      albumArtist: "Carlos Kleiber & Vienna Philharmonic",
    });
    expect(keyFieldPatch({ albumArtist: [" Band ", "Band", ""] }, t)).toEqual({ albumArtists: ["Band"], albumArtist: "Band" });
    expect(keyFieldPatch({ albumArtist: [] }, t)).toEqual({ albumArtists: [], albumArtist: null });
  });

  it("leaves the album artist out of the write when it was not edited", () => {
    const t = track("/a.flac", { albumArtist: "Lead feat. Guest", albumArtists: ["Lead", "Guest"] });
    expect(keyFieldPatch({ year: "2020" }, t)).toEqual({ year: "2020" });
  });

  it("writes only the fields the draft names and turns blanks into null", () => {
    expect(keyFieldPatch({ album: "Live", year: "" }, track("/a.flac"))).toEqual({
      album: "Live",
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

  it("never sends an other-tag list for a file whose other tags could not be read", () => {
    // That writer deletes every key its list leaves out: a list built from a
    // failed read would erase the file's MusicBrainz IDs, ReplayGain and comments.
    const file = fileTagsOf(track("/c.flac"), null);
    const rows = [...rowsOf([file]), { ...newRow("LABEL"), value: "ECM" }, { ...newRow("composer"), value: "New" }];
    expect(planWrites([file], rows)).toEqual([{ path: "/c.flac", fields: { composer: "New" }, extras: null }]);
  });

  it("writes every other tag back under the key spelling the file already uses", () => {
    // The ID3 writer uses the key as the TXXX description; taggers that match it
    // case-sensitively lose "MusicBrainz Album Type" if it comes back upper-cased.
    const file = fileTagsOf(track("/c.mp3"), [
      extra("MusicBrainz Album Type", "album"), extra("replaygain_track_gain", "-6.1 dB"), extra("Mood", "calm"),
    ]);
    const rows = rowsOf([file]).map((row) => (row.field === "MOOD" ? { ...row, value: "tense" } : row));
    const [write] = planWrites([file], rows);
    expect(write.extras).toEqual(expect.arrayContaining([
      { key: "MusicBrainz Album Type", value: "album" },
      { key: "replaygain_track_gain", value: "-6.1 dB" },
      { key: "Mood", value: "tense" },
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

  it("keeps the artist credit players show in step with an edited artist list", () => {
    const file = fileTagsOf(track("/k.flac", { artist: "The Killers", artists: ["The Killers"] }), []);
    const rows = [...rowsOf([file]), { ...newRow("artists"), value: "Toni Halliday" }];
    expect(planWrites([file], rows)).toEqual([{
      path: "/k.flac",
      fields: { artists: ["The Killers", "Toni Halliday"], artist: "The Killers & Toni Halliday" },
      extras: null,
    }]);
    const cleared = rowsOf([file]).map((row) => (row.field === "artists" ? { ...row, removed: true } : row));
    expect(planWrites([file], cleared)[0].fields).toEqual({ artists: [], artist: null });
  });

  it("credits every album artist in More tags, not only the first name", () => {
    const file = fileTagsOf(track("/k.flac", { albumArtist: "Carlos Kleiber", albumArtists: ["Carlos Kleiber"] }), []);
    const rows = [...rowsOf([file]), { ...newRow("albumArtists"), value: "Wiener Philharmoniker" }];
    expect(planWrites([file], rows)[0].fields).toEqual({
      albumArtists: ["Carlos Kleiber", "Wiener Philharmoniker"],
      albumArtist: "Carlos Kleiber & Wiener Philharmoniker",
    });
    const cleared = rowsOf([file]).map((row) => (row.field === "albumArtists" ? { ...row, removed: true } : row));
    expect(planWrites([file], cleared)[0].fields).toEqual({ albumArtists: [], albumArtist: null });
  });

  it("renaming a value touches only the files that carry it", () => {
    const writes = planWrites(files(), edit("artists", "Guest", { value: "Visitor" }));
    expect(writes).toEqual([{ path: "/a.flac", fields: { artists: ["Lead", "Visitor"], artist: "Lead & Visitor" }, extras: null }]);
  });

  it("removing a value clears it only on the files that carry it", () => {
    const writes = planWrites(files(), edit("artists", "Lead", { removed: true }));
    expect(writes.map((write) => write.path)).toEqual(["/a.flac", "/b.flac"]);
    expect(writes[0].fields).toEqual({ artists: ["Guest"], artist: "Guest" });
    expect(writes[1].fields).toEqual({ artists: ["Other"], artist: "Other" });

    const onlyA = planWrites(files(), edit("artists", "Guest", { removed: true }));
    expect(onlyA).toEqual([{ path: "/a.flac", fields: { artists: ["Lead"], artist: "Lead" }, extras: null }]);
  });

  it("a new value goes to every selected file and a list never gets it twice", () => {
    const rows = [...rowsOf(files()), { ...newRow("artists"), value: "Guest" }];
    const writes = planWrites(files(), rows);
    // /a.flac already credits Guest, so only /b.flac changes.
    expect(writes).toEqual([{ path: "/b.flac", fields: { artists: ["Lead", "Other", "Guest"], artist: "Lead & Other & Guest" }, extras: null }]);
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

describe("what a table cell shows", () => {
  const bare = track("/bare.flac", {
    title: null, artist: null, artists: [], albumArtist: null, albumArtists: [], album: "  ", year: null, genre: ";",
  });

  it("names every required tag the file leaves blank, and never album artist, which is optional", () => {
    // Cells, counts and the editor read this one list, so they cannot disagree about a gap.
    expect(missingFields(bare)).toEqual(["title", "artists", "album", "year", "genre"]);
    expect(missingFields(track("/a.flac"))).toEqual([]);
  });

  it("marks a required gap as missing and leaves an optional blank plain", () => {
    expect(cellMark(bare, "genre")).toEqual({ kind: "missing" });
    expect(cellMark(bare, "albumArtist")).toEqual({ kind: "value", text: "" });
    expect(cellMark(bare, "trackNumber")).toEqual({ kind: "value", text: "1" });
  });

  it("writes the file's own values as the table does", () => {
    const band = track("/b.flac", { artists: ["Lead", "Guest"], albumArtist: "Lead, Guest", genre: "Jazz;Funk" });
    expect(cellMark(band, "artists")).toEqual({ kind: "value", text: "Lead, Guest" });
    expect(cellMark(band, "albumArtist")).toEqual({ kind: "value", text: "Lead, Guest" });
    expect(cellMark(band, "genre")).toEqual({ kind: "value", text: "Jazz; Funk" });
  });

  it("shows what was typed over the file's value, joined as Save will write it", () => {
    const song = track("/a.flac");
    expect(cellMark(song, "title", { title: "New" })).toEqual({ kind: "unsaved", text: "New", fileText: "Song" });
    expect(cellMark(song, "albumArtist", { albumArtist: ["Lead", "Guest"] }))
      .toEqual({ kind: "unsaved", text: "Lead & Guest", fileText: "Lead" });
    // A filled gap is typing, not a gap: the two marks never share a cell.
    expect(cellMark(bare, "title", { title: "Named" })).toEqual({ kind: "unsaved", text: "Named", fileText: "" });
  });

  it("tells a typed blank that empties a tag from a gap the file already had", () => {
    expect(cellMark(track("/a.flac"), "year", { year: "" })).toEqual({ kind: "removal", fileText: "2019" });
    expect(cellMark(track("/a.flac"), "genre", { genre: [] })).toEqual({ kind: "removal", fileText: "Ambient" });
    expect(cellMark(bare, "year", { year: " " })).toEqual({ kind: "missing" });
  });
});

describe("how many files Save will strip", () => {
  it("counts the files that hold a value the edit leaves blank, not the ones already blank", () => {
    const files = [
      { track: track("/a.flac", { genre: "Rock" }), draft: { genre: "" } },
      { track: track("/b.flac", { genre: "Rock; Pop" }), draft: { genre: "Pop" } },
      { track: track("/c.flac", { genre: null }), draft: { genre: "" } },
      { track: track("/d.flac", { genre: "Jazz" }) },
    ];
    expect(removedCount(files, "genre")).toBe(1);
    expect(removedCount(files, "album")).toBe(0);
  });
});
