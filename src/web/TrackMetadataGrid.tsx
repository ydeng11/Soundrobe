/**
 * Every metadata field a set of tracks has, one row per track.
 *
 * Columns are the standard fields of `TrackData` followed by the sorted union
 * of the extra tag keys found in the files. The standard registry is the one
 * place a new `TrackData` field needs adding to appear here; extra tags are
 * read once per path, only for the tracks being shown.
 */

import React from "react";
import type { ExtraTag, TrackData } from "../shared/desktop-api";
import { fileNameOf } from "./columns";
import { formatBitrate, formatBytes, formatDuration, formatSampleRate } from "./TrackDetailEditor";

export interface MetadataField {
  key: string;
  label: string;
  read: (track: TrackData) => string;
}

const text = (value: string | null | undefined) => value ?? "";
const num = (value: number | null | undefined) => (value == null ? "" : String(value));
const flag = (value: boolean | null | undefined) => (value == null ? "" : value ? "Yes" : "No");

/** One entry per `TrackData` field, in the order an operator reads a tag. */
export const STANDARD_FIELDS: readonly MetadataField[] = [
  { key: "path", label: "File", read: (t) => fileNameOf(t.path) },
  { key: "title", label: "Title", read: (t) => text(t.title) },
  { key: "artist", label: "Artist", read: (t) => text(t.artist) },
  { key: "artists", label: "Artists", read: (t) => t.artists.join(", ") },
  { key: "album", label: "Album", read: (t) => text(t.album) },
  { key: "albumArtist", label: "Album Artist", read: (t) => text(t.albumArtist) },
  { key: "albumArtists", label: "Album Artists", read: (t) => t.albumArtists.join(", ") },
  { key: "remixers", label: "Remixers", read: (t) => t.remixers.join(", ") },
  { key: "trackNumber", label: "Track No.", read: (t) => num(t.trackNumber) },
  { key: "trackTotal", label: "Total Tracks", read: (t) => num(t.trackTotal) },
  { key: "discNumber", label: "Disc Number", read: (t) => num(t.discNumber) },
  { key: "discTotal", label: "Total Discs", read: (t) => num(t.discTotal) },
  { key: "year", label: "Year", read: (t) => text(t.year) },
  { key: "genre", label: "Genre", read: (t) => text(t.genre) },
  { key: "composer", label: "Composer", read: (t) => text(t.composer) },
  { key: "comment", label: "Summary", read: (t) => text(t.comment) },
  { key: "description", label: "Description", read: (t) => text(t.description) },
  { key: "lyrics", label: "Lyrics", read: (t) => (t.lyrics?.plainLyrics ? "Yes" : "") },
  { key: "compilation", label: "Compilation", read: (t) => flag(t.compilation) },
  { key: "musicbrainzTrackId", label: "MusicBrainz Track ID", read: (t) => text(t.musicbrainzTrackId) },
  { key: "musicbrainzAlbumId", label: "MusicBrainz Album ID", read: (t) => text(t.musicbrainzAlbumId) },
  { key: "musicbrainzArtistId", label: "MusicBrainz Artist ID", read: (t) => text(t.musicbrainzArtistId) },
  { key: "discogsArtistId", label: "Discogs Artist ID", read: (t) => text(t.discogsArtistId) },
  { key: "discogsReleaseId", label: "Discogs Release ID", read: (t) => text(t.discogsReleaseId) },
  { key: "hasCover", label: "Cover", read: (t) => flag(t.hasCover) },
  { key: "duration", label: "Duration", read: (t) => formatDuration(t.duration) },
  { key: "bitrate", label: "Bitrate", read: (t) => formatBitrate(t.bitrate) },
  { key: "sampleRate", label: "Sample Rate", read: (t) => formatSampleRate(t.sampleRate) },
  { key: "codec", label: "Format", read: (t) => t.codec.toUpperCase() },
  { key: "sizeBytes", label: "File Size", read: (t) => formatBytes(t.sizeBytes) },
];

export interface TrackMetadataGridProps {
  tracks: readonly TrackData[];
  /** Reads a track's extra tags; called at most once per path while mounted. */
  loadExtraTags: (path: string) => Promise<ExtraTag[]>;
}

type ExtraTagLoad =
  | { kind: "loading" }
  | { kind: "failed"; reason: string }
  | { kind: "ready"; values: ReadonlyMap<string, string> };

export function TrackMetadataGrid({ tracks, loadExtraTags }: TrackMetadataGridProps) {
  const [loads, setLoads] = React.useState<ReadonlyMap<string, ExtraTagLoad>>(new Map());
  const requested = React.useRef(new Set<string>());

  React.useEffect(() => {
    for (const { path } of tracks) {
      if (requested.current.has(path)) continue;
      requested.current.add(path);
      const settle = (load: ExtraTagLoad) =>
        setLoads((current) => new Map(current).set(path, load));
      settle({ kind: "loading" });
      loadExtraTags(path).then(
        (tags) => settle({ kind: "ready", values: new Map(tags.map((tag) => [tag.key, tag.value])) }),
        (reason) => settle({ kind: "failed", reason: reason instanceof Error ? reason.message : String(reason) }),
      );
    }
  }, [tracks, loadExtraTags]);

  const extraKeys = [
    ...new Set(
      tracks.flatMap((track) => {
        const load = loads.get(track.path);
        return load?.kind === "ready" ? [...load.values.keys()] : [];
      }),
    ),
  ].sort();
  const loading = tracks.some((track) => loads.get(track.path)?.kind !== "ready" && loads.get(track.path)?.kind !== "failed");
  const failed = tracks.filter((track) => loads.get(track.path)?.kind === "failed");

  return (
    <div className="sr-metadata">
      {loading && <p className="sr-field__static" role="status">Reading extra tags…</p>}
      {failed.length > 0 && (
        <p className="sr-banner sr-banner--error" role="alert">
          Could not read extra tags for {failed.map((track) => fileNameOf(track.path)).join(", ")}.
        </p>
      )}
      <div className="sr-table-wrap">
        <table className="sr-table sr-metadata__table" data-testid="metadata-grid">
          <thead>
            <tr>
              {STANDARD_FIELDS.map((field) => (
                <th key={field.key} scope="col">{field.label}</th>
              ))}
              {extraKeys.map((key) => (
                <th key={`extra:${key}`} scope="col">{key}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {tracks.map((track) => {
              const load = loads.get(track.path);
              return (
                <tr key={track.path}>
                  {STANDARD_FIELDS.map((field) => (
                    <td key={field.key}>{field.read(track)}</td>
                  ))}
                  {extraKeys.map((key) => (
                    <td key={`extra:${key}`}>
                      {load?.kind === "ready" ? load.values.get(key) ?? "" : ""}
                    </td>
                  ))}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
