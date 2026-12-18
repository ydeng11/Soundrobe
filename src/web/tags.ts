/**
 * The tag model behind the workspace editor, free of React.
 *
 * Two layers. The key tags (title, lead artist, album artist, album, genre,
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

/** The editor's text for one key tag. "artists" is the lead artist only. */
export function readKeyField(track: TrackData, key: KeyField): string {
  switch (key) {
    case "trackNumber": return track.trackNumber != null ? String(track.trackNumber) : "";
    case "title": return track.title ?? "";
    case "artists": return track.artists[0] ?? track.artist ?? "";
    case "album": return track.album ?? "";
    case "albumArtist": return track.albumArtist ?? track.albumArtists[0] ?? "";
    case "year": return track.year ?? "";
    case "genre": return track.genre ?? "";
    case "disc": return track.discNumber != null ? String(track.discNumber) : "";
  }
}

/** Credited names after the lead; edited in More tags, never as comma text. */
export function otherArtists(track: TrackData): string[] {
  return track.artists.slice(1);
}

/**
 * The first number field in a draft that is neither blank nor a whole number.
 * Saving must stop on it: the writer takes whole numbers only, and dropping
 * the field while reporting success would lose the edit.
 */
export function invalidNumberField(draft: Partial<Record<KeyField, string>>): KeyField | null {
  for (const key of ["trackNumber", "disc"] as const) {
    const value = draft[key]?.trim();
    if (value && !/^\d+$/.test(value)) return key;
  }
  return null;
}

/**
 * The write payload for the fields a draft touched. The lead artist is
 * replaced in place, so guests and remixers keep their credits. Callers check
 * `invalidNumberField` first.
 */
export function keyFieldPatch(
  draft: Partial<Record<KeyField, string>>,
  track: TrackData,
): Record<string, unknown> {
  const patch: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(draft) as Array<[KeyField, string]>) {
    const trimmed = value.trim();
    if (key === "trackNumber" || key === "disc") {
      patch[key === "disc" ? "discNumber" : "trackNumber"] = trimmed ? Number(trimmed) : null;
    } else if (key === "artists") {
      patch.artists = trimmed ? [trimmed, ...otherArtists(track)] : otherArtists(track);
    } else if (key === "albumArtist") {
      patch.albumArtist = trimmed || null;
      patch.albumArtists = trimmed
        ? [trimmed, ...track.albumArtists.slice(1)]
        : track.albumArtists.slice(1);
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
  /** Shown even when no selected file has a value. */
  always: boolean;
  /** Edited in a textarea and compared byte for byte. */
  multiline?: boolean;
  /** Only offered when exactly one file is selected. */
  singleFileOnly?: boolean;
}

export const STANDARD_FIELDS: readonly FieldSpec[] = [
  { id: "artists", label: "Artists", section: "Credits", list: true, always: true },
  { id: "albumArtists", label: "Album artists", section: "Credits", list: true, always: true },
  { id: "remixers", label: "Remixers", section: "Credits", list: true, always: false },
  { id: "composer", label: "Composer", section: "Credits", list: false, always: true },
  { id: "comment", label: "Comment", section: "Notes", list: false, always: true },
  { id: "description", label: "Description", section: "Notes", list: false, always: true },
  { id: "lyrics", label: "Lyrics", section: "Notes", list: false, always: true, multiline: true, singleFileOnly: true },
  { id: "musicbrainzTrackId", label: "MusicBrainz track", section: "Identifiers and other tags", list: false, always: false },
  { id: "musicbrainzAlbumId", label: "MusicBrainz album", section: "Identifiers and other tags", list: false, always: false },
  { id: "musicbrainzArtistId", label: "MusicBrainz artist", section: "Identifiers and other tags", list: false, always: false },
  { id: "discogsReleaseId", label: "Discogs release", section: "Identifiers and other tags", list: false, always: false },
  { id: "discogsArtistId", label: "Discogs artist", section: "Identifiers and other tags", list: false, always: false },
];

/** Extra (non-standard) tags offered by "Add tag"; any other key can be typed. */
export const EXTRA_PRESETS = ["LYRICIST", "ARRANGER", "LABEL", "GROUPING", "ISRC"] as const;

const SPEC = new Map<string, FieldSpec>(STANDARD_FIELDS.map((spec) => [spec.id, spec]));

export function isStandard(field: string): field is StandardId {
  return SPEC.has(field);
}

const EXTRA_LABEL: Record<string, string> = {
  LYRICIST: "Lyricist", ARRANGER: "Arranger", LABEL: "Label", GROUPING: "Grouping", ISRC: "ISRC",
};

/** Unknown extra tags keep their key as written, so "MOOD" stays recognisable. */
export function labelOf(field: string): string {
  return SPEC.get(field)?.label ?? EXTRA_LABEL[field] ?? field;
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
  /** Carried through a lyrics edit so timed lyrics are not discarded with it. */
  syncedLyrics?: string | null;
}

export function fileTagsOf(track: TrackData, extras: ExtraTag[]): FileTags {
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
  for (const tag of extras) {
    const key = tag.key.toUpperCase();
    if (STANDARD_RAW_KEYS.has(key)) hidden.push({ key: tag.key, value: tag.value });
    else values.set(key, [...(values.get(key) ?? []), tag.value]);
  }
  return { path: track.path, values, hidden, syncedLyrics: track.lyrics?.syncedLyrics ?? null };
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
    if (carriers.size === 0 && spec?.always) rows.push(newRow(field));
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
        if (field === "albumArtists") fields.albumArtist = after[0] ?? null;
      } else {
        fields[field] = after[0] ?? null;
      }
    }
    const extras = extrasChanged
      ? [
          ...file.hidden,
          ...[...next]
            .filter(([field]) => !isStandard(field))
            .flatMap(([key, values]) => values.map((value) => ({ key, value }))),
        ]
      : null;
    if (Object.keys(fields).length > 0 || extras) {
      writes.push({ path: file.path, fields: Object.keys(fields).length > 0 ? fields : null, extras });
    }
  }
  return writes;
}
