/**
 * The tag model behind the workspace editor, free of React.
 *
 * Two layers. The key tags (title, artists, album artist, album, genres,
 * year, track, disc) are what the editor shows; `keyFieldPatch` turns a draft
 * of them into a write. Every other tag lives in More tags: each file's tags
 * are lists of strings, a row is one value of one tag plus the files that carry
 * it, and `planWrites` turns edited rows into per-file writes with the desktop
 * rule: an existing value changes only on the files that carry it, a new value
 * goes to every selected file.
 */

import type { ExtraTag, ExtraTagUpdate, TrackData } from "../shared/desktop-api";

// ── Key tags ─────────────────────────────────────────────────────────

export type KeyField =
  | "title" | "artists" | "albumArtist" | "album" | "genre" | "year" | "trackNumber" | "disc";

export const FIELD_LABEL: Record<KeyField, string> = {
  title: "Title",
  artists: "Artist",
  albumArtist: "Album artist",
  album: "Album",
  genre: "Genre",
  year: "Year",
  trackNumber: "Track",
  disc: "Disc",
};

/** Fields several tracks can share; title and track number stay per track. */
export const SHARED_FIELDS: readonly KeyField[] = [
  "artists", "albumArtist", "album", "genre", "year", "disc",
];

/** Blank values here put a file in "Needs attention". */
export const REQUIRED_FIELDS: readonly KeyField[] = ["title", "artists", "album", "year", "genre"];

/** How a sentence about missing tags names each required one. */
export const REQUIRED_NAME: Partial<Record<KeyField, string>> = {
  title: "title", artists: "artist", album: "album", year: "year", genre: "genre",
};

/** "A", "A and B", "A, B and C". */
export function listWords(words: readonly string[]): string {
  return words.length <= 1 ? words.join("") : `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}`;
}

export type ListKeyField = "artists" | "albumArtist" | "genre";
export type ScalarKeyField = Exclude<KeyField, ListKeyField>;
/** A list for the multi-value fields, text for the rest. */
export type KeyValue<K extends KeyField> = K extends ListKeyField ? readonly string[] : string;
/** The fields a person changed on one file. */
export type TagDraft = { [K in KeyField]?: KeyValue<K> };

export function isListKey(key: KeyField): key is ListKeyField {
  return key === "artists" || key === "albumArtist" || key === "genre";
}

/**
 * Genres as separate values. Only ";" separates them: Discogs names such as
 * "Folk, World, & Country" and "Funk / Soul" are one genre each.
 */
export function splitGenre(text: string | null): string[] {
  return (text ?? "").split(";").map((value) => value.trim()).filter(Boolean);
}

/** New values from what a person typed: one artist or album artist name as written, or ";"-separated genres. */
export function parseEntry(key: ListKeyField, text: string): string[] {
  if (key === "genre") return splitGenre(text);
  const name = text.trim();
  return name ? [name] : [];
}

function readAny(track: TrackData, key: KeyField): string | readonly string[] {
  switch (key) {
    case "trackNumber": return track.trackNumber != null ? String(track.trackNumber) : "";
    case "title": return track.title ?? "";
    case "artists":
      return (track.artists.length > 0 ? track.artists : track.artist ? [track.artist] : [])
        .filter((name) => name.trim());
    case "album": return track.album ?? "";
    case "albumArtist": {
      const names = track.albumArtists.filter((name) => name.trim());
      return names.length > 0 ? names : track.albumArtist?.trim() ? [track.albumArtist] : [];
    }
    case "year": return track.year ?? "";
    case "genre": return splitGenre(track.genre);
    case "disc": return track.discNumber != null ? String(track.discNumber) : "";
  }
}

/** What the file holds for one key tag; artists in credit order, lead first. */
export function readKeyField<K extends KeyField>(track: TrackData, key: K): KeyValue<K> {
  return readAny(track, key) as KeyValue<K>;
}

export function isBlank(value: string | readonly string[]): boolean {
  return typeof value === "string" ? !value.trim() : value.length === 0;
}

export function sameValue(a: string | readonly string[], b: string | readonly string[]): boolean {
  if (typeof a === "string" || typeof b === "string") return a === b;
  return a.length === b.length && a.every((value, index) => value === b[index]);
}

/** The required tags the file itself leaves blank. */
export function missingFields(track: TrackData): KeyField[] {
  return REQUIRED_FIELDS.filter((key) => isBlank(readKeyField(track, key)));
}

/** What one table cell shows. Missing and unsaved cannot share a cell by construction. */
export type CellMark =
  | { kind: "value"; text: string }
  | { kind: "missing" }
  | { kind: "unsaved"; text: string; fileText: string }
  | { kind: "removal"; fileText: string };

/** A value as its cell writes it; a typed album artist list reads as the credit Save will write. */
function cellText(field: KeyField, value: string | readonly string[]): string {
  if (typeof value === "string") return value;
  if (field === "albumArtist") return artistCredit(value) ?? "";
  return value.join(field === "genre" ? "; " : ", ");
}

/** What the file holds, as its cell writes it; the Album Artist cell keeps the file's own text. */
const fileText = (track: TrackData, field: KeyField): string =>
  field === "albumArtist"
    ? track.albumArtist ?? track.albumArtists.join(", ")
    : cellText(field, readKeyField(track, field));

/** The mark for one tag of a file, given the unsaved edits of that file. */
export function cellMark(track: TrackData, field: KeyField, draft?: TagDraft): CellMark {
  const onFile = readKeyField(track, field);
  const typed = draft?.[field];
  if (typed !== undefined) {
    if (!isBlank(typed)) return { kind: "unsaved", text: cellText(field, typed), fileText: fileText(track, field) };
    if (!isBlank(onFile)) return { kind: "removal", fileText: fileText(track, field) };
  }
  return REQUIRED_FIELDS.includes(field) && isBlank(onFile)
    ? { kind: "missing" }
    : { kind: "value", text: fileText(track, field) };
}

/** How many of these files hold a value that their unsaved edit would remove. */
export function removedCount(
  files: ReadonlyArray<{ track: TrackData; draft?: TagDraft }>,
  field: KeyField,
): number {
  return files.filter(({ track, draft }) => cellMark(track, field, draft).kind === "removal").length;
}

// Each edit to a multi-value field applies to one file's own list, so with
// several files the More tags rule holds: a new value goes to every file, a
// rename or removal only to the files that carry it, and each file keeps its order.

export interface ValueCount {
  value: string;
  /** How many of the lists carry it. */
  count: number;
}

/** Every value across the lists, in first-seen order. */
export function unionOf(lists: ReadonlyArray<readonly string[]>): ValueCount[] {
  const counts = new Map<string, number>();
  for (const list of lists) {
    for (const value of new Set(list)) counts.set(value, (counts.get(value) ?? 0) + 1);
  }
  return [...counts].map(([value, count]) => ({ value, count }));
}

export const addValues = (list: readonly string[], values: readonly string[]): readonly string[] =>
  [...new Set([...list, ...values])];

export const removeValue = (list: readonly string[], value: string): readonly string[] =>
  list.filter((item) => item !== value);

/** Replaces `from` in place; a genre renamed to "A; B" becomes two values there. */
export const renameValue = (list: readonly string[], from: string, to: readonly string[]): readonly string[] =>
  [...new Set(list.flatMap((item) => (item === from ? to : [item])))];

/**
 * The first number field in a draft that is neither blank nor a whole number.
 * Saving must stop on it: the writer takes whole numbers only, and dropping
 * the field while reporting success would lose the edit.
 */
export function invalidNumberField(draft: TagDraft): KeyField | null {
  for (const key of ["trackNumber", "disc"] as const) {
    const value = draft[key]?.trim();
    if (value && !/^\d+$/.test(value)) return key;
  }
  return null;
}

/** Trimmed, with blanks and repeats dropped, in order; the last guard before a list is written. */
const cleanList = (list: readonly string[]): string[] =>
  [...new Set(list.map((value) => value.trim()).filter(Boolean))];

/**
 * The credit players show (ARTIST, TPE1, ALBUMARTIST, TPE2), for a changed list of names:
 * one name as it is, several joined with " & " ("The Killers & Toni Halliday"
 * over the list The Killers, Toni Halliday), none as no credit.
 */
const artistCredit = (names: readonly string[]): string | null =>
  names.length > 0 ? names.join(" & ") : null;

/**
 * The write payload for the fields a draft touched. Artists go as the whole
 * list, lead first, with the credit players show when the list changed: the
 * writers set that credit only from it. Album artists go as the whole list with
 * the credit naming the same people. Genres go joined with "; ", which the
 * native writers split back into one entry per genre. Callers check
 * `invalidNumberField` first.
 */
export function keyFieldPatch(draft: TagDraft, track: TrackData): Record<string, unknown> {
  const patch: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(draft) as Array<[KeyField, string | readonly string[]]>) {
    if (typeof value !== "string") {
      const list = cleanList(value);
      if (key === "artists") {
        patch.artists = list;
        if (!sameValue(list, readKeyField(track, "artists"))) patch.artist = artistCredit(list);
      } else if (key === "albumArtist") {
        patch.albumArtists = list;
        patch.albumArtist = artistCredit(list);
      } else patch.genre = list.length > 0 ? list.join("; ") : null;
      continue;
    }
    const trimmed = value.trim();
    if (key === "trackNumber" || key === "disc") {
      patch[key === "disc" ? "discNumber" : "trackNumber"] = trimmed ? Number(trimmed) : null;
    } else {
      patch[key] = trimmed || null;
    }
  }
  return patch;
}

// ── More tags ────────────────────────────────────────────────────────

export type Section = "Credits" | "Notes" | "Identifiers and other tags";

type StandardId =
  | "artists" | "albumArtists" | "remixers" | "composer" | "comment" | "description" | "lyrics"
  | "musicbrainzTrackId" | "musicbrainzAlbumId" | "musicbrainzArtistId"
  | "discogsReleaseId" | "discogsArtistId";

interface FieldSpec {
  id: StandardId;
  label: string;
  section: Section;
  /** Several values per file (one credit per name). */
  list: boolean;
  /** Edited in a textarea and compared byte for byte. */
  multiline?: boolean;
  /** Only offered when exactly one file is selected. */
  singleFileOnly?: boolean;
}

export const STANDARD_FIELDS: readonly FieldSpec[] = [
  { id: "artists", label: "Artists", section: "Credits", list: true },
  { id: "albumArtists", label: "Album artists", section: "Credits", list: true },
  { id: "remixers", label: "Remixers", section: "Credits", list: true },
  { id: "composer", label: "Composer", section: "Credits", list: false },
  { id: "comment", label: "Comment", section: "Notes", list: false },
  { id: "description", label: "Description", section: "Notes", list: false },
  { id: "lyrics", label: "Lyrics", section: "Notes", list: false, multiline: true, singleFileOnly: true },
  { id: "musicbrainzTrackId", label: "MusicBrainz track", section: "Identifiers and other tags", list: false },
  { id: "musicbrainzAlbumId", label: "MusicBrainz album", section: "Identifiers and other tags", list: false },
  { id: "musicbrainzArtistId", label: "MusicBrainz artist", section: "Identifiers and other tags", list: false },
  { id: "discogsReleaseId", label: "Discogs release", section: "Identifiers and other tags", list: false },
  { id: "discogsArtistId", label: "Discogs artist", section: "Identifiers and other tags", list: false },
];

export type ExtraGroup =
  | "Credits" | "Release" | "Track" | "Sort order" | "MusicBrainz" | "Discogs" | "ReplayGain";

/** Which files can carry the key: ID3 frame IDs live in mp3/wav, the rest in Vorbis-style tags. */
export type ExtraFormats = "any" | "id3" | "vorbis";

export interface ExtraTagSpec {
  key: string;
  label: string;
  group: ExtraGroup;
  formats: ExtraFormats;
}

/**
 * Extra (non-standard) tags offered by "Add tag", mirroring the desktop editor's
 * suggestions. Keys the standard fields already cover (COMMENT, ARTISTS, TCOM,
 * MUSICBRAINZ_TRACKID, ...) and keys the native writer drops as reserved
 * (DISCTOTAL, TOTALTRACKS, ...) are deliberately absent; any other key can be typed.
 */
export const EXTRA_TAGS: readonly ExtraTagSpec[] = [
  { key: "LYRICIST", label: "Lyricist", group: "Credits", formats: "any" },
  { key: "ARRANGER", label: "Arranger", group: "Credits", formats: "any" },
  { key: "CONDUCTOR", label: "Conductor", group: "Credits", formats: "any" },
  { key: "TPE3", label: "Conductor (ID3)", group: "Credits", formats: "id3" },
  { key: "TOLY", label: "Original lyricist", group: "Credits", formats: "id3" },
  { key: "LABEL", label: "Label", group: "Release", formats: "any" },
  { key: "TPUB", label: "Publisher", group: "Release", formats: "id3" },
  { key: "CATALOGNUMBER", label: "Catalog number", group: "Release", formats: "any" },
  { key: "BARCODE", label: "Barcode", group: "Release", formats: "any" },
  { key: "ASIN", label: "ASIN", group: "Release", formats: "any" },
  { key: "RELEASETYPE", label: "Release type", group: "Release", formats: "any" },
  { key: "MEDIA", label: "Media", group: "Release", formats: "any" },
  { key: "LANGUAGE", label: "Language", group: "Release", formats: "any" },
  { key: "SCRIPT", label: "Script", group: "Release", formats: "any" },
  { key: "LICENSE", label: "License", group: "Release", formats: "any" },
  { key: "TCOP", label: "Copyright", group: "Release", formats: "id3" },
  { key: "DISCSUBTITLE", label: "Disc subtitle", group: "Release", formats: "any" },
  { key: "TSST", label: "Set subtitle", group: "Release", formats: "id3" },
  { key: "GROUPING", label: "Grouping", group: "Track", formats: "any" },
  { key: "ISRC", label: "ISRC", group: "Track", formats: "any" },
  { key: "TSRC", label: "ISRC (ID3)", group: "Track", formats: "id3" },
  { key: "SUBTITLE", label: "Subtitle", group: "Track", formats: "any" },
  { key: "TIT3", label: "Subtitle (ID3)", group: "Track", formats: "id3" },
  { key: "OPUS", label: "Opus", group: "Track", formats: "any" },
  { key: "RATING", label: "Rating", group: "Track", formats: "any" },
  { key: "TSOA", label: "Album sort order", group: "Sort order", formats: "id3" },
  { key: "TSOP", label: "Artist sort order", group: "Sort order", formats: "id3" },
  { key: "TSOT", label: "Title sort order", group: "Sort order", formats: "id3" },
  { key: "MUSICBRAINZ_RELEASEID", label: "MusicBrainz release", group: "MusicBrainz", formats: "vorbis" },
  { key: "MUSICBRAINZ_RELEASEGROUPID", label: "MusicBrainz release group", group: "MusicBrainz", formats: "vorbis" },
  { key: "MUSICBRAINZ_ORIGINALALBUMID", label: "MusicBrainz original album", group: "MusicBrainz", formats: "vorbis" },
  { key: "MUSICBRAINZ_WORKID", label: "MusicBrainz work", group: "MusicBrainz", formats: "vorbis" },
  { key: "MUSICBRAINZ_DISCID", label: "MusicBrainz disc", group: "MusicBrainz", formats: "vorbis" },
  { key: "DISCOGS_ALBUM_ARTISTS", label: "Discogs album artists", group: "Discogs", formats: "vorbis" },
  { key: "DISCOGS_CATALOG", label: "Discogs catalog", group: "Discogs", formats: "vorbis" },
  { key: "DISCOGS_COUNTRY", label: "Discogs country", group: "Discogs", formats: "vorbis" },
  { key: "DISCOGS_LABEL", label: "Discogs label", group: "Discogs", formats: "vorbis" },
  { key: "DISCOGS_RELEASED", label: "Discogs released", group: "Discogs", formats: "vorbis" },
  { key: "DISCOGS_STYLE", label: "Discogs style", group: "Discogs", formats: "vorbis" },
  { key: "DISCOGS_VOTES", label: "Discogs votes", group: "Discogs", formats: "vorbis" },
  { key: "REPLAYGAIN_TRACK_GAIN", label: "ReplayGain track gain", group: "ReplayGain", formats: "any" },
  { key: "REPLAYGAIN_TRACK_PEAK", label: "ReplayGain track peak", group: "ReplayGain", formats: "any" },
  { key: "REPLAYGAIN_ALBUM_GAIN", label: "ReplayGain album gain", group: "ReplayGain", formats: "any" },
  { key: "REPLAYGAIN_ALBUM_PEAK", label: "ReplayGain album peak", group: "ReplayGain", formats: "any" },
];

const EXTRA_BY_KEY = new Map(EXTRA_TAGS.map((spec) => [spec.key, spec]));

const ID3_EXTENSIONS: ReadonlySet<string> = new Set(["mp3", "wav"]);

/**
 * The extras a selection can all take: format-specific keys only when every file
 * is of that kind, so a mixed mp3 + flac selection gets the common keys alone.
 */
export function extraTagsFor(paths: readonly string[]): ExtraTagSpec[] {
  const kinds = paths.map((path) => (ID3_EXTENSIONS.has(path.split(".").pop()?.toLowerCase() ?? "") ? "id3" : "vorbis"));
  const only = kinds.length > 0 && kinds.every((kind) => kind === kinds[0]) ? kinds[0] : null;
  return EXTRA_TAGS.filter((spec) => spec.formats === "any" || spec.formats === only);
}

const SPEC = new Map<string, FieldSpec>(STANDARD_FIELDS.map((spec) => [spec.id, spec]));

export function isStandard(field: string): field is StandardId {
  return SPEC.has(field);
}

/** Unknown extra tags keep their key as written, so "MOOD" stays recognisable. */
export function labelOf(field: string): string {
  return SPEC.get(field)?.label ?? EXTRA_BY_KEY.get(field)?.label ?? field;
}

export function sectionOf(field: string): Section {
  return SPEC.get(field)?.section ?? "Identifiers and other tags";
}

export function isList(field: string): boolean {
  return SPEC.get(field)?.list ?? false;
}

export function isMultiline(field: string): boolean {
  return SPEC.get(field)?.multiline ?? false;
}

/**
 * Raw keys `readExtraTags` returns that are also standard fields. They are not
 * shown as other tags, but the extra-tag writer deletes any key its list leaves
 * out, so they still travel in that list unchanged.
 */
const STANDARD_RAW_KEYS: ReadonlySet<string> = new Set([
  "ARTISTS", "ALBUMARTISTS", "REMIXER", "MIXARTIST", "TPE4", "COMMENT", "DESCRIPTION",
  "MUSICBRAINZ_TRACKID", "MUSICBRAINZ_ALBUMID", "MUSICBRAINZ_ARTISTID",
  "DISCOGS_ARTIST_ID", "DISCOGS_RELEASE_ID",
]);

/** One file's tags: field id (standard) or raw key (extra) → its values. */
export interface FileTags {
  path: string;
  values: Map<string, string[]>;
  /** Raw tags that duplicate a standard field, written back as read. */
  hidden: ExtraTagUpdate[];
  /** False when reading the other tags failed; they are then unknown, not absent. */
  extrasRead: boolean;
  /** Upper-cased extra key → the spelling this file stores it under. */
  spelling: Map<string, string>;
  /** Carried through a lyrics edit so timed lyrics are not discarded with it. */
  syncedLyrics?: string | null;
}

export function fileTagsOf(track: TrackData, extras: ExtraTag[] | null): FileTags {
  const values = new Map<string, string[]>();
  for (const spec of STANDARD_FIELDS) {
    if (spec.id === "lyrics") {
      values.set("lyrics", track.lyrics?.plainLyrics ? [track.lyrics.plainLyrics] : []);
      continue;
    }
    const raw = track[spec.id];
    const list = Array.isArray(raw) ? [...raw] : raw ? [raw] : [];
    // Older files carry only the joined display string.
    if (spec.id === "artists" && list.length === 0 && track.artist) list.push(track.artist);
    if (spec.id === "albumArtists" && list.length === 0 && track.albumArtist) list.push(track.albumArtist);
    values.set(spec.id, list.filter((value) => value.trim()));
  }
  const hidden: ExtraTagUpdate[] = [];
  const spelling = new Map<string, string>();
  for (const tag of extras ?? []) {
    const key = tag.key.toUpperCase();
    if (STANDARD_RAW_KEYS.has(key)) {
      hidden.push({ key: tag.key, value: tag.value });
      continue;
    }
    values.set(key, [...(values.get(key) ?? []), tag.value]);
    if (!spelling.has(key)) spelling.set(key, tag.key);
  }
  return { path: track.path, values, hidden, extrasRead: extras !== null, spelling, syncedLyrics: track.lyrics?.syncedLyrics ?? null };
}

/** One value of one tag. `from` is null for a value the user is adding. */
export interface TagRow {
  id: string;
  field: string;
  from: string | null;
  value: string;
  /** Files that carry `from`; empty for a new value, which goes to all. */
  carriers: string[];
  removed: boolean;
}

let nextId = 0;
export function newRow(field: string): TagRow {
  return { id: `new-${nextId++}`, field, from: null, value: "", carriers: [], removed: false };
}

export function rowsOf(files: FileTags[]): TagRow[] {
  const extraKeys = [
    ...new Set(files.flatMap((file) => [...file.values.keys()].filter((key) => !isStandard(key)))),
  ].sort();
  const rows: TagRow[] = [];
  for (const field of [...STANDARD_FIELDS.map((spec) => spec.id), ...extraKeys]) {
    const spec = SPEC.get(field);
    if (spec?.singleFileOnly && files.length !== 1) continue;
    const carriers = new Map<string, string[]>();
    for (const file of files) {
      for (const value of file.values.get(field) ?? []) {
        carriers.set(value, [...(carriers.get(value) ?? []), file.path]);
      }
    }
    for (const [value, paths] of carriers) {
      rows.push({ id: `${field}\u0000${value}`, field, from: value, value, carriers: paths, removed: false });
    }
  }
  return rows;
}

/** What a row writes: lyrics keep their whitespace, every other tag is trimmed. */
function valueOf(row: TagRow): string {
  return isMultiline(row.field) ? row.value : row.value.trim();
}

/** A row that will write something. */
export function isEdit(row: TagRow): boolean {
  if (row.from === null) return !row.removed && valueOf(row) !== "";
  return row.removed || valueOf(row) !== row.from;
}

export interface FileWrite {
  path: string;
  /** Standard fields to patch through `writeTracks`, if any changed. */
  fields: Record<string, unknown> | null;
  /** The file's complete extra-tag list, if any extra tag changed. */
  extras: ExtraTagUpdate[] | null;
}

function same(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((value, index) => value === b[index]);
}

export function planWrites(files: FileTags[], rows: TagRow[]): FileWrite[] {
  const edits = rows.filter(isEdit);
  const writes: FileWrite[] = [];
  for (const file of files) {
    const next = new Map([...file.values].map(([field, values]) => [field, [...values]]));
    for (const row of edits) {
      const current = next.get(row.field) ?? [];
      const value = valueOf(row);
      if (row.from !== null) {
        if (!row.carriers.includes(file.path)) continue;
        const replaced = row.removed || !value
          ? current.filter((item) => item !== row.from)
          : current.map((item) => (item === row.from ? value : item));
        next.set(row.field, [...new Set(replaced)]);
      } else if (isList(row.field)) {
        if (!current.includes(value)) next.set(row.field, [...current, value]);
      } else {
        next.set(row.field, [value]);
      }
    }

    const fields: Record<string, unknown> = {};
    let extrasChanged = false;
    for (const field of new Set([...file.values.keys(), ...next.keys()])) {
      const before = file.values.get(field) ?? [];
      const after = next.get(field) ?? [];
      if (same(before, after)) continue;
      if (!isStandard(field)) {
        extrasChanged = true;
      } else if (field === "lyrics") {
        fields.lyrics = after[0]
          ? { plainLyrics: after[0], syncedLyrics: file.syncedLyrics ?? null }
          : null;
      } else if (isList(field)) {
        fields[field] = after;
        // Keep the joined display field in step with the list it summarises.
        if (field === "albumArtists") fields.albumArtist = artistCredit(after);
        if (field === "artists") fields.artist = artistCredit(after);
      } else {
        fields[field] = after[0] ?? null;
      }
    }
    // The extra-tag writer deletes every key its list leaves out, so a list
    // built without the file's other tags would erase them.
    const extras = extrasChanged && file.extrasRead
      ? [
          ...file.hidden,
          ...[...next]
            .filter(([field]) => !isStandard(field))
            .flatMap(([field, values]) => {
              const key = file.spelling.get(field) ?? field;
              return values.map((value) => ({ key, value }));
            }),
        ]
      : null;
    if (Object.keys(fields).length > 0 || extras) {
      writes.push({ path: file.path, fields: Object.keys(fields).length > 0 ? fields : null, extras });
    }
  }
  return writes;
}
