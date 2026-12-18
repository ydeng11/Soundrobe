/**
 * Key-tag editor for the browser workspace and the album edit dialog.
 *
 * One track shows its key tags; several show only the tags they can share.
 * Every other tag lives in the More tags dialog, opened from the footer or the
 * artist chip. Edits are per-file drafts held by `useTagDrafts`, so Save is the
 * only thing that writes and Cancel always leaves the files alone.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import { fileNameOf } from "./columns";
import { DetailsTip } from "./ReleaseReview";
import type { TrackReview } from "./review";
import {
  FIELD_LABEL,
  REQUIRED_FIELDS,
  SHARED_FIELDS,
  listWords,
  otherArtists,
  readKeyField,
  type KeyField,
} from "./tags";
import type { TagDraftState } from "./useTagDrafts";

export interface TagEditorProps {
  /** The selection: none shows a prompt, one edits that track, several edit what they share. */
  tracks: readonly TrackData[];
  /** Tracks whose values are offered as suggestions, usually the open album. */
  suggestionTracks: readonly TrackData[];
  drafts: TagDraftState;
  /** Tracks in an album under review, by path: the tags their reason concerns are highlighted. */
  reviews?: ReadonlyMap<string, TrackReview>;
  /** True when a lyrics sidecar sits next to the track; omit when unknown. */
  hasLrc?: boolean;
  /** Opens More tags for the selection, optionally focused on one tag. */
  onMoreTags: (focusField?: string) => void;
  /** Moves the selection to the previous (-1) or next (1) track. */
  onStep?: (delta: 1 | -1) => void;
  /** Which of Prev and Next has a track to go to; both are offered when omitted. */
  canStep?: { prev: boolean; next: boolean };
  /** A second Escape in a field with nothing to undo hands focus back to the table. */
  onReturnToTable?: () => void;
}

const IS_MAC = typeof navigator !== "undefined" && /Mac|iP/.test(navigator.platform);
const SAVE_KEY = IS_MAC ? "⌘S" : "Ctrl+S";
const SUGGESTED: readonly KeyField[] = ["artists", "albumArtist", "album", "genre", "year"];
const REQUIRED_NAME: Partial<Record<KeyField, string>> = {
  title: "title", artists: "artist", album: "album", year: "year", genre: "genre",
};

const plural = (count: number, word: string) => `${count} ${word}${count === 1 ? "" : "s"}`;

export function TagEditor({
  tracks,
  suggestionTracks,
  drafts,
  reviews,
  hasLrc,
  onMoreTags,
  onStep,
  canStep,
  onReturnToTable,
}: TagEditorProps) {
  const uid = React.useId().replace(/:/g, "");
  const rootRef = React.useRef<HTMLDivElement>(null);
  const single = tracks.length === 1 ? tracks[0] : null;
  const multi = tracks.length > 1 ? tracks : [];
  const editing = tracks.map((track) => track.path);
  const { saving, outcome } = drafts;
  const draftPaths = Object.keys(drafts.drafts);
  const dirty = draftPaths.length > 0;
  const stepSelect = React.useRef<KeyField | null>(null);

  // Stepping to another track keeps the focused field and selects its text, so typing replaces it.
  React.useLayoutEffect(() => {
    const key = stepSelect.current;
    if (!key) return;
    stepSelect.current = null;
    rootRef.current?.querySelector<HTMLInputElement>(`[data-field="${key}"]`)?.select();
  }, [single?.path]);

  React.useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "s") return;
      // A modal over the editor has its own Apply; saving drafts behind it would surprise.
      if ((event.target as Element | null)?.closest?.("[data-modal-tags]")) return;
      event.preventDefault();
      void drafts.save();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [drafts]);

  const fillState = (key: KeyField) => {
    const onFile = new Set(multi.map((track) => readKeyField(track, key)));
    const current = new Set(multi.map((track) => drafts.value(track.path, key)));
    return {
      mixed: current.size > 1,
      mixedOnFile: onFile.size > 1,
      value: current.size === 1 ? [...current][0] : "",
    };
  };

  const onFieldKey = (event: React.KeyboardEvent<HTMLInputElement>, key: KeyField) => {
    if (event.altKey && (event.key === "ArrowDown" || event.key === "ArrowUp") && single && onStep) {
      event.preventDefault();
      stepSelect.current = key;
      onStep(event.key === "ArrowDown" ? 1 : -1);
    } else if (event.key === "Escape") {
      event.preventDefault();
      const touched = tracks.filter((track) => drafts.drafts[track.path]?.[key] !== undefined);
      // An enclosing drawer closes on Escape; undoing a field or leaving for the table is not that.
      if (touched.length > 0) {
        event.stopPropagation();
        for (const track of touched) drafts.setField(track.path, key, readKeyField(track, key));
      } else if (onReturnToTable) {
        event.stopPropagation();
        onReturnToTable();
      }
    }
  };

  /** Values these tracks already use, offered while typing. */
  const suggestions = (key: KeyField) =>
    [...new Set(suggestionTracks.map((track) => readKeyField(track, key).trim()).filter(Boolean))].sort().slice(0, 40);

  const field = (key: KeyField, extra?: React.ReactNode, className = "") => {
    const state = single ? null : fillState(key);
    const current = single ? drafts.value(single.path, key) : state!.value;
    const touched = tracks.some((track) => drafts.drafts[track.path]?.[key] !== undefined);
    const missing = Boolean(single) && REQUIRED_FIELDS.includes(key) && !current.trim();
    // One reasoning per album under review among the selection, for this tag.
    const reviewNotes = [...new Set(tracks.flatMap((track) => {
      const review = reviews?.get(track.path);
      return review?.fields.includes(key) ? [review.note] : [];
    }))];
    const id = `${uid}-${key}`;
    return (
      <div className={`sr-tags__field ${className}`}>
        <div className="sr-tags__label">
          <label htmlFor={id}>{FIELD_LABEL[key]}</label>
          {extra}
          {reviewNotes.length > 0 && (
            <DetailsTip label="Why?" srLabel={`${FIELD_LABEL[key]} needs review`}>
              {reviewNotes.map((note) => <span key={note}>{note}</span>)}
            </DetailsTip>
          )}
        </div>
        <div className="sr-tags__control">
          <input
            id={id}
            className={`sr-tags__input${touched ? " is-draft" : ""}${missing ? " is-missing" : ""}${reviewNotes.length > 0 ? " is-review" : ""}`}
            data-field={key}
            value={current}
            placeholder={state?.mixed ? "Mixed values" : missing ? "Missing" : undefined}
            list={SUGGESTED.includes(key) ? `${uid}-list-${key}` : undefined}
            readOnly={saving}
            inputMode={key === "trackNumber" || key === "year" || key === "disc" ? "numeric" : undefined}
            autoComplete="off"
            onChange={(event) =>
              single
                ? drafts.setField(single.path, key, event.target.value)
                : drafts.setShared(editing, key, event.target.value)
            }
            onKeyDown={(event) => onFieldKey(event, key)}
          />
        </div>
      </div>
    );
  };

  const othersCount = single ? otherArtists(single).length : 0;
  const multiCredits = multi.some((track) => otherArtists(track).length > 0);
  const artistChip = (othersCount > 0 || multiCredits) && (
    <button
      type="button"
      className="sr-tags__chip"
      aria-label={
        single
          ? `${plural(othersCount, "more artist")}. Edit every credit in More tags`
          : "Edit every artist credit in More tags"
      }
      onClick={() => onMoreTags("artists")}
    >
      {single ? `+${othersCount} more` : "All names…"}
    </button>
  );

  const numberField = (key: "trackNumber" | "disc", total: number | null) => {
    const id = `${uid}-${key}`;
    return (
      <div className="sr-tags__field">
        <label htmlFor={id}>{FIELD_LABEL[key]}</label>
        <div className="sr-tags__control">
          <input
            id={id}
            className={`sr-tags__input sr-tags__input--num${drafts.drafts[single!.path]?.[key] !== undefined ? " is-draft" : ""}`}
            data-field={key}
            value={drafts.value(single!.path, key)}
            inputMode="numeric"
            readOnly={saving}
            onChange={(event) => drafts.setField(single!.path, key, event.target.value)}
            onKeyDown={(event) => onFieldKey(event, key)}
          />
          {total != null && <span className="sr-tags__of">of {total}</span>}
        </div>
      </div>
    );
  };

  // ---------- Footer message ----------

  const draftsHere = editing.filter((path) => drafts.drafts[path]);
  const draftsElsewhere = draftPaths.filter((path) => !editing.includes(path));
  const changedHere = [...new Set(draftsHere.flatMap((path) => Object.keys(drafts.drafts[path]) as KeyField[]))];
  let message: React.ReactNode;
  let tone: "idle" | "dirty" | "saving" | "saved" | "failed" | "warning" = "idle";
  if (saving) {
    tone = "saving";
    message = `Saving ${plural(draftPaths.length, "file")}…`;
  } else if (outcome?.state === "failed") {
    tone = "failed";
    message = `Could not save ${plural(outcome.count, "file")}. ${outcome.reason} Your changes are kept.`;
  } else if (dirty) {
    tone = "dirty";
    const parts = [
      ...(changedHere.length > 0 ? [`Unsaved: ${listWords(changedHere.map((key) => FIELD_LABEL[key]))}`] : []),
      ...(draftsElsewhere.length > 0
        ? [`${changedHere.length > 0 ? "and " : "Unsaved changes in "}${plural(draftsElsewhere.length, "other file")}`]
        : []),
    ];
    message = <>{parts.join(" ")}. <kbd>{SAVE_KEY}</kbd> saves.</>;
  } else if (outcome?.state === "saved") {
    tone = "saved";
    message = outcome.count === 1 ? "Tags saved to file" : `Tags saved to ${outcome.count} files`;
  } else if (single) {
    const missing = REQUIRED_FIELDS.filter((key) => !drafts.value(single.path, key).trim()).map(
      (key) => REQUIRED_NAME[key] ?? key,
    );
    if (missing.length > 0) {
      tone = "warning";
      message = `Missing ${listWords(missing)}`;
    } else {
      message = "No changes";
    }
  } else {
    message = "No changes";
  }

  const saveLabel = saving ? "Saving…"
    : outcome?.state === "failed" && dirty ? "Retry save"
    : draftPaths.length > 1 ? `Save ${draftPaths.length} files`
    : multi.length > 0 && !dirty ? `Save to ${multi.length}`
    : "Save";

  const hasSelection = tracks.length > 0;
  const limits = canStep ?? { prev: true, next: true };

  return (
    <div className="sr-tags" ref={rootRef} data-testid="track-editor" data-tone={tone}>
      {hasSelection ? (
        <>
          <header className="sr-tags__head">
            <div className="sr-tags__id">
              <h2>{single ? drafts.value(single.path, "title") || fileNameOf(single.path) : `${tracks.length} tracks selected`}</h2>
              <p title={single?.path}>
                {single ? fileNameOf(single.path) : "Blank fields stay as they are"}
                {single && hasLrc !== undefined && (
                  <>
                    {" · LRC "}
                    <span data-testid="editor-lrc-status">{hasLrc ? "Present" : "None"}</span>
                  </>
                )}
              </p>
            </div>
            {single && onStep && (
              <div className="sr-tags__nav" role="group" aria-label="Step through tracks">
                <button type="button" className="sr-btn" aria-keyshortcuts="Alt+ArrowUp" disabled={!limits.prev} onClick={() => onStep(-1)}>
                  Prev
                </button>
                <button type="button" className="sr-btn" aria-keyshortcuts="Alt+ArrowDown" disabled={!limits.next} onClick={() => onStep(1)}>
                  Next
                </button>
              </div>
            )}
          </header>
          {single ? (
            <div className="sr-tags__fields">
              {field("title", null, "sr-tags__field--wide")}
              {field("artists", artistChip)}
              {field("albumArtist")}
              {field("album")}
              {field("genre")}
              {field("year")}
              <div className="sr-tags__field sr-tags__field--pair">
                {numberField("trackNumber", single.trackTotal)}
                {numberField("disc", single.discTotal)}
              </div>
            </div>
          ) : (
            <div className="sr-tags__fields">
              {SHARED_FIELDS.map((key) => (
                <React.Fragment key={key}>{field(key, key === "artists" ? artistChip : null)}</React.Fragment>
              ))}
              <p className="sr-tags__note">
                Title and track number stay per track. Suggestions list values these tracks already use.
              </p>
            </div>
          )}
          {SUGGESTED.map((key) => (
            <datalist key={key} id={`${uid}-list-${key}`}>
              {suggestions(key).map((option) => <option key={option} value={option} />)}
            </datalist>
          ))}
        </>
      ) : (
        <p className="sr-tags__empty" data-testid="editor-empty">
          Select a track to edit its tags. Shift-click or {IS_MAC ? "⌘" : "Ctrl"}-click to edit several at once.
        </p>
      )}
      <footer className="sr-tags__foot">
        {hasSelection && (
          <button type="button" className="sr-btn" onClick={() => onMoreTags()}>More tags…</button>
        )}
        <p className="sr-tags__msg" role={tone === "failed" ? "alert" : "status"} aria-live="polite">{message}</p>
        <div className="sr-tags__actions">
          <button type="button" className="sr-btn" disabled={!dirty || saving} onClick={drafts.cancel}>Cancel</button>
          <button
            type="button"
            className="sr-btn sr-btn--primary"
            disabled={!dirty || saving}
            aria-keyshortcuts={IS_MAC ? "Meta+S" : "Control+S"}
            onClick={() => void drafts.save()}
          >
            {saveLabel}
          </button>
        </div>
      </footer>
    </div>
  );
}
