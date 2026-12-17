/**
 * Track detail editor for the browser workspace.
 *
 * Section order, section names and field set follow the Music Tag Web V2
 * detail editor: Basic Information, Media Information, Lyric Information,
 * Category Information, Metadata Information, Technical Information.
 *
 * Every control writes through the shared Rust pipeline; nothing here writes
 * to disk directly. Edits are staged in a draft and applied through
 * `onApply`, so Cancel always leaves files untouched.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import { parseDiscField } from "../shared/fields";
import { TechnicalRow } from "./TechnicalRow";
import { fileNameOf } from "./columns";

export interface TrackDetailEditorProps {
  /**
   * The selection: none shows the empty state, one edits that track, and
   * several edit the fields they have in common in one patch.
   */
  tracks: readonly TrackData[];
  coverDataUrl?: string | null;
  /** True when a lyrics sidecar exists next to the track. */
  hasLrc?: boolean;
  /** Applies the staged patch through the native writer. */
  onApply: (fields: Record<string, unknown>) => boolean | void | Promise<boolean | void>;
  onSetCover?: () => void;
  onRemoveCover?: () => void;
  saving?: boolean;
  anotherFileSaving?: boolean;
  inspector?: boolean;
  saveResult?: { state: "saved" } | { state: "failed"; reason: string };
  trackPosition?: number;
  albumTrackCount?: number;
}

interface Draft {
  title: string;
  artistsText: string;
  album: string;
  albumArtist: string;
  year: string;
  genre: string;
  composer: string;
  comment: string;
  description: string;
  lyrics: string;
  discNumber: string;
  discTotal: string;
  trackNumber: string;
  trackTotal: string;
}

/** Fields that identify one recording; disabled when more than one track is selected. */
const TRACK_SCOPED: ReadonlySet<keyof Draft> = new Set(["title", "trackNumber", "lyrics"]);

const MIXED_PLACEHOLDER = "Mixed values";

const EMPTY_DRAFT: Draft = {
  title: "",
  artistsText: "",
  album: "",
  albumArtist: "",
  year: "",
  genre: "",
  composer: "",
  comment: "",
  description: "",
  lyrics: "",
  discNumber: "",
  discTotal: "",
  trackNumber: "",
  trackTotal: "",
};

function draftFromTrack(track: TrackData): Draft {
  const artists =
    track.artists.length > 0 ? track.artists.join(", ") : track.artist ?? "";
  return {
    title: track.title ?? "",
    artistsText: artists,
    album: track.album ?? "",
    albumArtist:
      track.albumArtist ??
      (track.albumArtists.length > 0 ? track.albumArtists.join(", ") : ""),
    year: track.year ?? "",
    genre: track.genre ?? "",
    composer: track.composer ?? "",
    comment: track.comment ?? "",
    description: track.description ?? "",
    lyrics: track.lyrics?.plainLyrics ?? "",
    discNumber: track.discNumber != null ? String(track.discNumber) : "",
    discTotal: track.discTotal != null ? String(track.discTotal) : "",
    trackNumber: track.trackNumber != null ? String(track.trackNumber) : "",
    trackTotal: track.trackTotal != null ? String(track.trackTotal) : "",
  };
}

/** Common value per field, or "" plus membership in `mixed` when the selection disagrees. */
export function draftFromTracks(
  tracks: readonly TrackData[],
): { draft: Draft; mixed: ReadonlySet<keyof Draft> } {
  if (tracks.length === 0) return { draft: EMPTY_DRAFT, mixed: new Set() };
  const drafts = tracks.map(draftFromTrack);
  const draft = { ...drafts[0] };
  const mixed = new Set<keyof Draft>();
  for (const key of Object.keys(draft) as Array<keyof Draft>) {
    if (drafts.some((other) => other[key] !== drafts[0][key])) {
      draft[key] = "";
      mixed.add(key);
    }
  }
  return { draft, mixed };
}

/** Split the comma-separated artist text into individual credits. */
export function parseArtistList(value: string): string[] {
  return value
    .split(/[,;]/)
    .map((part) => part.trim())
    .filter(Boolean);
}

/** Build the `TrackPatch` payload for a staged draft. */
export function buildTrackPatch(draft: Draft): Record<string, unknown> {
  const disc = parseDiscField(
    draft.discNumber && draft.discTotal
      ? `${draft.discNumber}/${draft.discTotal}`
      : draft.discNumber,
  );
  const patch: Record<string, unknown> = {
    title: draft.title || null,
    artists: parseArtistList(draft.artistsText),
    album: draft.album || null,
    albumArtist:
      draft.albumArtist || null,
    year: draft.year || null,
    genre: draft.genre || null,
    composer: draft.composer || null,
    comment: draft.comment || null,
    description: draft.description || null,
    lyrics: draft.lyrics
      ? { plainLyrics: draft.lyrics, syncedLyrics: null }
      : null,
    trackNumber: draft.trackNumber ? Number(draft.trackNumber) : null,
    trackTotal: draft.trackTotal ? Number(draft.trackTotal) : null,
    ...disc,
  };
  if (!draft.discNumber) {
    patch.discNumber = null;
    patch.discTotal = draft.discTotal ? Number(draft.discTotal) : null;
  }
  return patch;
}

export function TrackDetailEditor({
  tracks,
  coverDataUrl,
  hasLrc = false,
  onApply,
  onSetCover,
  onRemoveCover,
  saving = false,
  anotherFileSaving = false,
  inspector = false,
  saveResult,
  trackPosition,
  albumTrackCount,
}: TrackDetailEditorProps) {
  const [drafts, setDrafts] = React.useState<Record<string, Partial<Draft>>>({});

  if (tracks.length === 0) {
    return (
      <div className="sr-empty" data-testid="editor-empty">
        <h3 className="sr-empty__title">Select a track to start organizing</h3>
        <p className="sr-empty__body">
          Choose a file in the table to edit its tags, artwork and lyrics.
        </p>
      </div>
    );
  }

  const batch = tracks.length > 1;
  const track = tracks[0];
  const selectionKey = tracks.map((item) => item.path).sort().join("\n");
  const { draft: baseline, mixed } = draftFromTracks(tracks);
  const draft = { ...baseline, ...drafts[selectionKey] };
  const resetDraft = () => setDrafts((current) => {
    const next = { ...current };
    delete next[selectionKey];
    return next;
  });
  const set = <K extends keyof Draft>(key: K, value: Draft[K]) =>
    setDrafts((current) => {
      const fields = { ...current[selectionKey] };
      if (value === baseline[key]) delete fields[key];
      else fields[key] = value;
      return { ...current, [selectionKey]: fields };
    });
  const mixedPlaceholder = (key: keyof Draft) => (mixed.has(key) ? MIXED_PLACEHOLDER : undefined);
  const scopedOff = (key: keyof Draft) => batch && TRACK_SCOPED.has(key);

  const originalPatch = buildTrackPatch(baseline);
  const patch = Object.fromEntries(Object.entries(buildTrackPatch(draft)).filter(
    ([key, value]) => JSON.stringify(value) !== JSON.stringify(originalPatch[key]),
  ));
  const dirty = Object.keys(patch).length > 0;
  const position = trackPosition ?? track.trackNumber;
  const total = albumTrackCount ?? track.trackTotal;
  const heading = inspector
    ? batch
      ? `Edit ${tracks.length} tracks`
      : position != null
      ? `Edit track ${position}${total ? ` of ${total}` : ""}`
      : "Edit track"
    : "File details";

  const releaseFields = (
    <>
      <Field label="Albums">
        <input
          className="sr-input"
          aria-label="Albums"
          placeholder={mixedPlaceholder("album")}
          value={draft.album}
          onChange={(event) => set("album", event.target.value)}
        />
      </Field>

      <Field label="Album Artist">
        <input
          className="sr-input"
          aria-label="Album Artist"
          placeholder={mixedPlaceholder("albumArtist")}
          value={draft.albumArtist}
          onChange={(event) => set("albumArtist", event.target.value)}
        />
      </Field>

      <Field label="Year">
        <input
          className="sr-input"
          aria-label="Year"
          placeholder={mixedPlaceholder("year")}
          value={draft.year}
          onChange={(event) => set("year", event.target.value)}
        />
      </Field>
    </>
  );
  const genreField = (
    <Field label="Genres">
      <input
        className="sr-input"
        aria-label="Genres"
        placeholder={mixedPlaceholder("genre")}
        value={draft.genre}
        onChange={(event) => set("genre", event.target.value)}
      />
    </Field>
  );

  return (
    <form
      className={`sr-editor${inspector ? " sr-editor--inspector" : ""}`}
      data-testid="track-editor"
      onSubmit={async (event) => {
        event.preventDefault();
        if (saving || anotherFileSaving || !dirty) return;
        if (await onApply(patch) !== false) resetDraft();
      }}
    >
      <div className="sr-editor__header">
        <h2 className="sr-editor__heading">{heading}</h2>
        {inspector && <p className="sr-inspector__file" title={batch ? undefined : track.path}>{batch ? `${tracks.length} tracks selected` : fileNameOf(track.path)}</p>}
      </div>

      {inspector && (
        <div className="sr-inspector__feedback" aria-live="polite">
          {saving && <p className="sr-banner sr-banner--loading" role="status">Saving tags…</p>}
          {!saving && saveResult?.state === "saved" && !dirty && (
            <p className="sr-banner sr-banner--success" role="status">Tags saved to file</p>
          )}
          {!saving && saveResult?.state === "failed" && (
            <p className="sr-banner sr-banner--error" role="alert">Could not save tags. {saveResult.reason}</p>
          )}
          {anotherFileSaving && <p className="sr-field__static">Saving another file…</p>}
          {!saving && dirty && <p className="sr-field__static">Unsaved changes</p>}
        </div>
      )}
      <fieldset className="sr-editor__fields" disabled={saving}>

        <section className="sr-section sr-editor__basic">
          <h3 className="sr-section__title">{inspector ? "Recording" : "Basic Information"}</h3>

          <Field label="Title">
            <input
              className="sr-input"
              aria-label="Title"
              placeholder={mixedPlaceholder("title")}
              disabled={scopedOff("title")}
              value={draft.title}
              onChange={(event) => set("title", event.target.value)}
            />
          </Field>

          <Field label="Artists">
            <input
              className="sr-input"
              aria-label="Artists"
              placeholder={mixed.has("artistsText") ? MIXED_PLACEHOLDER : "Comma separated"}
              value={draft.artistsText}
              onChange={(event) => set("artistsText", event.target.value)}
            />
          </Field>

          {!inspector && releaseFields}
        </section>

        {inspector && <section className="sr-section sr-editor__release">
          <h3 className="sr-section__title">Release</h3>
          {releaseFields}
          {genreField}
        </section>}

        <details className="sr-editor__advanced" open={!inspector}>
          <summary>More fields</summary>
          <section className="sr-section">
            <h3 className="sr-section__title">Media Information</h3>
            <div className="sr-field">
              <span className="sr-field__label">Cover</span>
              <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                {coverDataUrl ? (
                  <img className="sr-cover" src={coverDataUrl} alt="" />
                ) : (
                  <span aria-hidden="true" className="sr-cover" />
                )}
                {onSetCover && (
                  <button type="button" className="sr-btn" onClick={onSetCover}>
                    Set cover
                  </button>
                )}
                {onRemoveCover && (
                  <button
                    type="button"
                    className="sr-btn"
                    disabled={!tracks.some((item) => item.hasCover)}
                    onClick={onRemoveCover}
                  >
                    Remove cover
                  </button>
                )}
              </div>
            </div>
          </section>

          <section className="sr-section">
            <h3 className="sr-section__title">Lyric Information</h3>
            <div className="sr-field sr-field--stacked">
              <label className="sr-field__label" htmlFor="sr-lyrics">
                Lyrics
              </label>
              <textarea
                id="sr-lyrics"
                className="sr-textarea"
                placeholder={mixed.has("lyrics") ? MIXED_PLACEHOLDER : "One line per lyric. LRC timestamps are preserved."}
                disabled={scopedOff("lyrics")}
                value={draft.lyrics}
                onChange={(event) => set("lyrics", event.target.value)}
              />
            </div>
            <Field label="LRC sidecar">
              <span className="sr-field__static" data-testid="editor-lrc-status">
                {hasLrc ? "Present" : "None"}
              </span>
            </Field>
          </section>

          <section className="sr-section">
            <h3 className="sr-section__title">Category Information</h3>

            {!inspector && genreField}

            <Field label="Composer">
              <input
                className="sr-input"
                aria-label="Composer"
                placeholder={mixedPlaceholder("composer")}
                value={draft.composer}
                onChange={(event) => set("composer", event.target.value)}
              />
            </Field>
          </section>

          <section className="sr-section">
            <h3 className="sr-section__title">Metadata Information</h3>

            <div className="sr-field sr-field--stacked">
              <label className="sr-field__label" htmlFor="sr-comment">
                Summary
              </label>
              <textarea
                id="sr-comment"
                className="sr-textarea"
                placeholder={mixedPlaceholder("comment")}
                value={draft.comment}
                onChange={(event) => set("comment", event.target.value)}
              />
            </div>

            <div className="sr-field sr-field--stacked">
              <label className="sr-field__label" htmlFor="sr-description">
                Description
              </label>
              <textarea
                id="sr-description"
                className="sr-textarea"
                placeholder={mixedPlaceholder("description")}
                value={draft.description}
                onChange={(event) => set("description", event.target.value)}
              />
            </div>
          </section>

          <section className="sr-section">
            <h3 className="sr-section__title">Technical Information</h3>

            <Field label="Disc Number">
              <input
                className="sr-input"
                aria-label="Disc Number"
                placeholder={mixedPlaceholder("discNumber")}
                value={draft.discNumber}
                onChange={(event) => set("discNumber", event.target.value)}
              />
            </Field>

            <Field label="Track No.">
              <input
                className="sr-input"
                aria-label="Track No."
                placeholder={mixedPlaceholder("trackNumber")}
                disabled={scopedOff("trackNumber")}
                value={draft.trackNumber}
                onChange={(event) => set("trackNumber", event.target.value)}
              />
            </Field>

            <Field label="Total Tracks">
              <input
                className="sr-input"
                aria-label="Total Tracks"
                placeholder={mixedPlaceholder("trackTotal")}
                value={draft.trackTotal}
                onChange={(event) => set("trackTotal", event.target.value)}
              />
            </Field>

            <Field label="Total Discs">
              <input
                className="sr-input"
                aria-label="Total Discs"
                placeholder={mixedPlaceholder("discTotal")}
                value={draft.discTotal}
                onChange={(event) => set("discTotal", event.target.value)}
              />
            </Field>

            {!batch && <div className="sr-technical" data-testid="editor-technical">
              <TechnicalRow label="Duration" value={formatDuration(track.duration)} />
              <TechnicalRow label="Bitrate" value={formatBitrate(track.bitrate)} />
              <TechnicalRow label="Sample Rate" value={formatSampleRate(track.sampleRate)} />
              <TechnicalRow label="Format" value={track.codec.toUpperCase()} />
              <TechnicalRow label="File Size" value={formatBytes(track.sizeBytes)} />
            </div>}
          </section>
        </details>
      </fieldset>

      <div className="sr-editor__actions">
        <button type="submit" className="sr-btn sr-btn--primary" disabled={!dirty || saving || anotherFileSaving}>
          {inspector
            ? saving ? "Saving…" : saveResult?.state === "failed" ? "Retry save" : "Save tags"
            : saving ? "Applying…" : "Apply"}
        </button>
        <button
          type="button"
          className="sr-btn"
          disabled={!dirty || saving}
          onClick={resetDraft}
        >
          Cancel
        </button>
      </div>
    </form>
  );
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="sr-field">
      <span className="sr-field__label">{label}</span>
      {children}
    </div>
  );
}

export function formatDuration(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds)) return "—";
  const total = Math.round(seconds);
  const mins = Math.floor(total / 60);
  const secs = total % 60;
  return `${mins}:${String(secs).padStart(2, "0")}`;
}

export function formatSampleRate(hertz: number | null | undefined): string {
  if (hertz == null || !Number.isFinite(hertz) || hertz <= 0) return "—";
  return `${(hertz / 1000).toFixed(1)} kHz`;
}

export function formatBitrate(bitsPerSecond: number | null | undefined): string {
  if (bitsPerSecond == null || !Number.isFinite(bitsPerSecond) || bitsPerSecond <= 0) {
    return "—";
  }
  return `${Math.round(bitsPerSecond / 1000)} kbps`;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes <= 0) return "—";
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}
