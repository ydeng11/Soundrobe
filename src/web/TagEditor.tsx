/**
 * Key-tag editor for the browser workspace and the album edit dialog.
 *
 * One track shows its key tags; several show only the tags they can share.
 * Artists, album artists and genres are lists, so each value is its own chip
 * that can be renamed in place or removed, with a box after them to add more. Every other
 * tag lives in the More tags dialog, opened from the footer. Edits are per-file
 * drafts held by `useTagDrafts`, so Save is the only thing that writes and
 * Cancel and Discard always leave the files alone. The footer's first line is
 * about the selection, its second about unsaved files outside it.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import { fileNameOf } from "./columns";
import { clearFooter } from "./layout";
import { DetailsTip } from "./ReleaseReview";
import type { TrackReview } from "./review";
import {
  FIELD_LABEL,
  REQUIRED_FIELDS,
  REQUIRED_NAME,
  SHARED_FIELDS,
  addValues,
  cellMark,
  isBlank,
  isListKey,
  listWords,
  missingFields,
  parseEntry,
  readKeyField,
  removeValue,
  removedCount,
  renameValue,
  unionOf,
  type KeyField,
  type ListKeyField,
  type ScalarKeyField,
  type ValueCount,
} from "./tags";
import { draftGroups, isGone, type DraftGroups, type LibraryPlaces, type TagDraftState } from "./useTagDrafts";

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
  /** Where the library's folders begin, so unsaved files elsewhere are named by album. */
  library?: LibraryPlaces;
  /** Selects unsaved files outside the selection; `folder` is the one to open first, null for the open one. */
  onShowDrafts?: (paths: string[], folder: string | null) => void;
  /** How many of the selected tracks a filter has taken off screen; edits still reach them. */
  hiddenCount?: number;
  onDeselectHidden?: () => void;
}

const IS_MAC = typeof navigator !== "undefined" && /Mac|iP/.test(navigator.platform);
const SAVE_KEY = IS_MAC ? "⌘S" : "Ctrl+S";
const SUGGESTED: readonly KeyField[] = ["artists", "albumArtist", "album", "genre", "year"];

const plural = (count: number, word: string) => `${count} ${word}${count === 1 ? "" : "s"}`;
const sentence = (text: string) => (/[.!?…]$/.test(text) ? text : `${text}.`);
const isSaveKey = (event: React.KeyboardEvent) => (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s";
const isStepKey = (event: React.KeyboardEvent) => event.altKey && (event.key === "ArrowDown" || event.key === "ArrowUp");

interface ValueFieldProps {
  /** The add box's id, which the field label names. */
  id: string;
  field: ListKeyField;
  /** Every value across the selection; `count` below `total` marks a value only some tracks carry. */
  values: readonly ValueCount[];
  total: number;
  /** Values the files already hold, so a value being added stands out. */
  onFile: ReadonlySet<string>;
  listId?: string;
  readOnly: boolean;
  className: string;
  placeholder: string;
  onAdd: (values: string[]) => void;
  onRemove: (value: string) => void;
  onRename: (from: string, to: string[]) => void;
  /** Field-wide keys (Escape undo, Alt+Arrow), after anything typed here is committed. */
  onFieldKey: (event: React.KeyboardEvent<HTMLInputElement>) => void;
}

/**
 * One multi-value tag as chips. Typing in a chip renames that value and typing
 * in the add box adds new ones; both take effect on Enter or on leaving the
 * box, so a half-typed name never merges into or erases another value.
 */
function ValueField({
  id, field, values, total, onFile, listId, readOnly, className, placeholder,
  onAdd, onRemove, onRename, onFieldKey,
}: ValueFieldProps) {
  const [text, setText] = React.useState("");
  const [edit, setEdit] = React.useState<{ from: string; text: string } | null>(null);
  const [notice, setNotice] = React.useState<string | null>(null);
  const boxRef = React.useRef<HTMLDivElement>(null);
  const noun = FIELD_LABEL[field];
  const everywhere = (value: string) => values.some((item) => item.value === value && item.count === total);

  const commitAdd = () => {
    const parsed = parseEntry(field, text);
    if (parsed.length === 0) {
      setText("");
      return;
    }
    const fresh = parsed.filter((value) => !everywhere(value));
    if (fresh.length === 0) {
      setNotice(`“${parsed[0]}” is already listed.`);
      return;
    }
    setText("");
    setNotice(null);
    onAdd(fresh);
  };

  const commitEdit = () => {
    if (!edit) return;
    setEdit(null);
    const parsed = parseEntry(field, edit.text);
    if (parsed.length === 1 && parsed[0] === edit.from) return;
    if (parsed.length === 0) {
      onRemove(edit.from);
      return;
    }
    const taken = parsed.find((value) => value !== edit.from && values.some((item) => item.value === value));
    if (taken) {
      setNotice(`“${taken}” is already listed.`);
      return;
    }
    setNotice(null);
    onRename(edit.from, parsed);
  };

  const onAddKey = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") {
      event.preventDefault();
      commitAdd();
    } else if (event.key === "Escape" && text) {
      event.preventDefault();
      event.stopPropagation();
      setText("");
      setNotice(null);
    } else if (event.key === "Backspace" && !text && values.length > 0) {
      // Step back into the last value rather than deleting it unseen.
      event.preventDefault();
      boxRef.current?.querySelector<HTMLInputElement>(".sr-value:last-of-type input")?.focus();
    } else {
      if (isSaveKey(event) || isStepKey(event)) commitAdd();
      onFieldKey(event);
    }
  };

  const onValueKey = (event: React.KeyboardEvent<HTMLInputElement>, value: string) => {
    if (event.key === "Enter") {
      event.preventDefault();
      commitEdit();
    } else if (event.key === "Escape" && edit?.from === value && edit.text !== value) {
      event.preventDefault();
      event.stopPropagation();
      setEdit(null);
    } else {
      if (isSaveKey(event) || isStepKey(event)) commitEdit();
      onFieldKey(event);
    }
  };

  return (
    <>
      <div
        ref={boxRef}
        className={`sr-values ${className}`}
        // A click on the box between chips lands in the add box, as it would in one text field.
        onMouseDown={(event) => {
          if (event.target !== boxRef.current) return;
          event.preventDefault();
          boxRef.current?.querySelector<HTMLInputElement>(".sr-values__add")?.focus();
        }}
      >
        {values.map(({ value, count }, index) => {
          const partial = count < total;
          const shown = edit?.from === value ? edit.text : value;
          const lead = field === "artists" && total === 1 && values.length > 1 && index === 0;
          // The same name is often both artist and album artist; its buttons must say which.
          const subject = field === "albumArtist" ? `album artist ${value}` : value;
          return (
            <span
              // Position, not value: a rename keeps its chip, so a click on its x
              // that blurred (and so renamed) the chip still lands on the same button.
              key={index}
              className={`sr-value${partial ? " is-partial" : ""}${onFile.has(value) ? "" : " is-new"}`}
              title={partial ? `${value}: on ${count} of ${total} tracks` : value}
            >
              <span className="sr-value__sizer" data-value={shown}>
                <input
                  className="sr-value__text"
                  // One character of intrinsic width, so the sizer's copy of the text sets it.
                  size={1}
                  value={shown}
                  aria-label={`${noun}: ${value}${lead ? ", lead artist" : ""}${partial ? `, on ${count} of ${total} tracks` : ""}`}
                  readOnly={readOnly}
                  autoComplete="off"
                  spellCheck={false}
                  onChange={(event) => {
                    setEdit({ from: value, text: event.target.value });
                    setNotice(null);
                  }}
                  onBlur={commitEdit}
                  onKeyDown={(event) => onValueKey(event, value)}
                />
              </span>
              {lead && <span className="sr-value__lead" aria-hidden="true">lead</span>}
              {partial && (
                <button
                  type="button"
                  className="sr-value__give"
                  aria-label={`Give ${subject} to the other ${plural(total - count, "track")}`}
                  title={`Give ${subject} to the other ${plural(total - count, "track")}`}
                  disabled={readOnly}
                  onClick={() => {
                    setNotice(null);
                    onAdd([value]);
                  }}
                >
                  {count}/{total}
                </button>
              )}
              <button
                type="button"
                className="sr-value__remove"
                aria-label={`Remove ${subject}${partial ? ` from ${plural(count, "track")}` : ""}`}
                disabled={readOnly}
                onClick={() => {
                  setNotice(null);
                  onRemove(value);
                }}
              >
                ×
              </button>
            </span>
          );
        })}
        <input
          id={id}
          className="sr-values__add"
          data-field={field}
          value={text}
          placeholder={placeholder}
          list={listId}
          readOnly={readOnly}
          autoComplete="off"
          aria-invalid={notice ? true : undefined}
          onChange={(event) => {
            setText(event.target.value);
            setNotice(null);
          }}
          onBlur={commitAdd}
          onKeyDown={onAddKey}
        />
      </div>
      {notice && <p className="sr-values__notice" role="status">{notice}</p>}
    </>
  );
}

interface OtherDraftsProps {
  drafts: TagDraftState;
  groups: DraftGroups;
  nothingSelected: boolean;
  onShow?: (paths: string[], folder: string | null) => void;
}

/** The footer's second line: every unsaved file outside the selection, and the ways to reach or drop it. */
function OtherDrafts({ drafts, groups, nothingSelected, onShow }: OtherDraftsProps) {
  const { otherHere, elsewhere } = groups;
  const unsaved = Object.keys(drafts.drafts);
  const failedOf = (paths: readonly string[]) => paths.filter((path) => drafts.drafts[path].failure).length;
  const failures = (paths: readonly string[]) => {
    const failed = failedOf(paths);
    if (failed === 0) return "";
    return paths.length === 1 ? ", which failed to save" : `, ${failed} of them failed to save`;
  };

  const discardAll = () => {
    if (window.confirm(
      `Discard unsaved changes to ${plural(unsaved.length, "file")}?\n\n` +
        "This includes files that are not selected. The files themselves are not changed.",
    )) drafts.discard(unsaved);
  };
  const discardGone = (paths: string[]) => {
    const what = paths.length === 1 ? fileNameOf(paths[0]) : plural(paths.length, "file");
    if (window.confirm(`Discard unsaved changes to ${what}?`)) drafts.discard(paths);
  };

  const count = (paths: string[], folder: string | null, words: string, tip: string) => (
    <>
      <button type="button" className="sr-textbtn" title={tip} onClick={() => onShow?.(paths, folder)}>{words}</button>
      {failures(paths)}
    </>
  );
  // Keyed by album, so a focused button never turns into another album's.
  const items: Array<readonly [string, React.ReactNode]> = [];
  if (otherHere.length > 0) {
    const other = nothingSelected ? "file" : "other file";
    items.push(["", count(otherHere, null, `${plural(otherHere.length, other)} in this folder`, "Select these files")]);
  }
  for (const { folder, label, paths, gone } of elsewhere) {
    items.push([`${folder}\n${gone}`, gone ? (
      <>
        {plural(paths.length, "file")} in {label} {paths.length === 1 ? "is" : "are"} no longer there{" "}
        <button type="button" className="sr-textbtn" disabled={drafts.saving} onClick={() => discardGone(paths)}>
          Discard {paths.length === 1 ? "its" : "their"} changes…
        </button>
      </>
    ) : (
      count(paths, folder, `${plural(paths.length, "file")} in ${label}`, `Open ${label} and select these files`)
    )]);
  }
  const endsWithButton = elsewhere.at(-1)?.gone ?? false;
  const namesFailure = failedOf([...otherHere, ...elsewhere.flatMap((group) => group.paths)]) > 0;

  return (
    <p className="sr-tags__others" data-testid="editor-other-drafts" role={namesFailure ? "alert" : undefined}>
      {groups.here.length > 0 ? "Also unsaved:" : "Unsaved:"}{" "}
      {items.map(([key, item], index) => <React.Fragment key={key}>{index > 0 && ", "}{item}</React.Fragment>)}
      {endsWithButton ? "" : "."}{" "}
      <button type="button" className="sr-textbtn" disabled={drafts.saving} onClick={discardAll}>
        Discard all unsaved ({unsaved.length})…
      </button>
    </p>
  );
}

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
  library,
  onShowDrafts,
  hiddenCount = 0,
  onDeselectHidden,
}: TagEditorProps) {
  const uid = React.useId().replace(/:/g, "");
  const rootRef = React.useRef<HTMLDivElement>(null);
  const footRef = React.useRef<HTMLElement>(null);
  const single = tracks.length === 1 ? tracks[0] : null;
  const multi = tracks.length > 1 ? tracks : [];
  const editing = tracks.map((track) => track.path);
  const { saving, saved } = drafts;
  const draftPaths = Object.keys(drafts.drafts);
  const dirty = draftPaths.length > 0;
  // A file a save found missing cannot be written, so Save does not count it.
  const writable = draftPaths.filter((path) => !isGone(drafts.drafts[path]));
  const stepSelect = React.useRef<KeyField | null>(null);
  // Cmd/Ctrl+S saves after the render that commits a value still being typed.
  const [saveRequested, setSaveRequested] = React.useState(false);

  // Stepping to another track keeps the focused field and selects its text, so typing replaces it.
  React.useLayoutEffect(() => {
    const key = stepSelect.current;
    if (!key) return;
    stepSelect.current = null;
    const input = rootRef.current?.querySelector<HTMLInputElement>(`[data-field="${key}"]`);
    input?.focus();
    input?.select();
  }, [single?.path]);

  React.useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "s") return;
      // A modal over the editor has its own Apply; saving drafts behind it would surprise.
      if ((event.target as Element | null)?.closest?.("[data-modal-tags]")) return;
      // The workspace stays mounted, hidden and inert, under the other views.
      if (rootRef.current?.closest("[hidden], [inert]")) return;
      event.preventDefault();
      setSaveRequested(true);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const { save } = drafts;
  React.useEffect(() => {
    if (!saveRequested) return;
    setSaveRequested(false);
    void save();
  }, [saveRequested, save]);

  const fillState = (key: ScalarKeyField) => {
    const onFile = new Set(multi.map((track) => readKeyField(track, key)));
    const current = new Set(multi.map((track) => drafts.value(track.path, key)));
    return {
      mixed: current.size > 1,
      mixedOnFile: onFile.size > 1,
      value: current.size === 1 ? [...current][0] : "",
    };
  };

  const onFieldKey = (event: React.KeyboardEvent<HTMLInputElement>, key: KeyField) => {
    if (isStepKey(event) && single && onStep) {
      event.preventDefault();
      stepSelect.current = key;
      onStep(event.key === "ArrowDown" ? 1 : -1);
    } else if (event.key === "Escape") {
      event.preventDefault();
      const touched = tracks.filter((track) => drafts.drafts[track.path]?.fields[key] !== undefined);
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

  /**
   * Values these tracks already use, offered while typing. Lists offer single
   * values, leaving out any every selected track already carries.
   */
  const suggestions = (key: KeyField) => {
    const everywhere = isListKey(key)
      ? new Set(unionOf(tracks.map((track) => drafts.value(track.path, key)))
        .filter((item) => item.count === tracks.length).map((item) => item.value))
      : new Set<string>();
    return [...new Set(suggestionTracks.flatMap((track) => {
      const value = readKeyField(track, key);
      return typeof value === "string" ? [value.trim()] : value;
    }).filter((value) => value && !everywhere.has(value)))].sort().slice(0, 40);
  };

  const isTouched = (key: KeyField) => tracks.some((track) => drafts.drafts[track.path]?.fields[key] !== undefined);

  /** One reasoning per album under review among the selection, for this tag. */
  const reviewNotesOf = (key: KeyField) => [...new Set(tracks.flatMap((track) => {
    const review = reviews?.get(track.path);
    return review?.fields.includes(key) ? [review.note] : [];
  }))];

  const labelRow = (key: KeyField, id: string, reviewNotes: string[]) => (
    <div className="sr-tags__label">
      <label htmlFor={id}>{FIELD_LABEL[key]}</label>
      {reviewNotes.length > 0 && (
        <DetailsTip label="Why?" srLabel={`${FIELD_LABEL[key]} needs review`}>
          {reviewNotes.map((note) => <span key={note}>{note}</span>)}
        </DetailsTip>
      )}
    </div>
  );

  /** How many of the tracks Save would take this tag from. */
  const removing = (key: KeyField) => removedCount(
    tracks.map((track) => ({ track, draft: drafts.drafts[track.path]?.fields })),
    key,
  );
  /** How many of the tracks had no value for a required tag and still have none. */
  const blank = (key: KeyField) => tracks.filter(
    (track) => cellMark(track, key, drafts.drafts[track.path]?.fields).kind === "missing",
  ).length;
  /** How many of the tracks still lack a required tag, counting what has been typed. */
  const lacking = (key: KeyField) => blank(key) + (REQUIRED_FIELDS.includes(key) ? removing(key) : 0);

  /** Under a field: what Save would remove, or else how many of several tracks lack it. */
  const fieldNote = (key: KeyField) => {
    const removed = removing(key);
    const without = multi.length > 0 ? blank(key) : 0;
    if (removed > 0) {
      return (
        <p className="sr-tags__field-note" role="status">
          Save will remove {FIELD_LABEL[key]} from {single ? "this file" : plural(removed, "file")}.
          {without > 0 && ` Already missing on ${without}.`}
        </p>
      );
    }
    return without > 0 && (
      <p className="sr-tags__field-note">
        Missing on {without === multi.length ? `all ${without}` : `${without} of ${multi.length}`}
      </p>
    );
  };

  const field = (key: ScalarKeyField, className = "") => {
    const state = single ? null : fillState(key);
    const current = single ? drafts.value(single.path, key) : state!.value;
    const missing = lacking(key) > 0;
    const reviewNotes = reviewNotesOf(key);
    const id = `${uid}-${key}`;
    return (
      <div className={`sr-tags__field ${className}`}>
        {labelRow(key, id, reviewNotes)}
        <div className="sr-tags__control">
          <input
            id={id}
            className={`sr-tags__input${isTouched(key) ? " is-draft" : ""}${missing ? " is-missing" : ""}${reviewNotes.length > 0 ? " is-review" : ""}`}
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
        {fieldNote(key)}
      </div>
    );
  };

  const valueField = (key: ListKeyField) => {
    const values = unionOf(tracks.map((track) => drafts.value(track.path, key)));
    const missing = lacking(key) > 0;
    const reviewNotes = reviewNotesOf(key);
    const id = `${uid}-${key}`;
    const noun = FIELD_LABEL[key].toLowerCase();
    return (
      <div className="sr-tags__field sr-tags__field--wide">
        {labelRow(key, id, reviewNotes)}
        <ValueField
          // Typed text belongs to the tracks it was typed for.
          key={editing.join("\n")}
          id={id}
          field={key}
          values={values}
          total={tracks.length}
          onFile={new Set(tracks.flatMap((track) => readKeyField(track, key)))}
          listId={`${uid}-list-${key}`}
          readOnly={saving}
          className={`${isTouched(key) ? " is-draft" : ""}${missing ? " is-missing" : ""}${reviewNotes.length > 0 ? " is-review" : ""}`}
          placeholder={values.length > 0 ? `Add another ${noun}` : missing ? "Missing" : `Add ${noun}`}
          onAdd={(added) => drafts.updateList(editing, key, (list) => addValues(list, added))}
          onRemove={(value) => drafts.updateList(editing, key, (list) => removeValue(list, value))}
          onRename={(from, to) => drafts.updateList(editing, key, (list) => renameValue(list, from, to))}
          onFieldKey={(event) => onFieldKey(event, key)}
        />
        {fieldNote(key)}
      </div>
    );
  };

  const anyField = (key: KeyField) =>
    isListKey(key) ? valueField(key) : field(key, key === "album" ? "sr-tags__field--wide" : "");

  const numberField = (key: "trackNumber" | "disc", total: number | null) => {
    const id = `${uid}-${key}`;
    return (
      <div className="sr-tags__field">
        <label htmlFor={id}>{FIELD_LABEL[key]}</label>
        <div className="sr-tags__control">
          <input
            id={id}
            className={`sr-tags__input sr-tags__input--num${drafts.drafts[single!.path]?.fields[key] !== undefined ? " is-draft" : ""}`}
            data-field={key}
            value={drafts.value(single!.path, key)}
            inputMode="numeric"
            readOnly={saving}
            onChange={(event) => drafts.setField(single!.path, key, event.target.value)}
            onKeyDown={(event) => onFieldKey(event, key)}
          />
          {total != null && <span className="sr-tags__of">of {total}</span>}
        </div>
        {fieldNote(key)}
      </div>
    );
  };

  // ---------- Footer message ----------

  const hasSelection = tracks.length > 0;
  // "No changes" alone would be false while another file waits to be saved.
  const idle = !dirty ? "No changes"
    : !hasSelection ? ""
    : tracks.length === 1 ? "No changes to this track" : "No changes to these tracks";
  const groups = draftGroups(drafts.drafts, suggestionTracks.map((track) => track.path), editing, library);
  const draftsHere = editing.filter((path) => drafts.drafts[path]);
  const failedHere = draftsHere.filter((path) => drafts.drafts[path].failure);
  const changedHere = [...new Set(draftsHere.flatMap((path) => Object.keys(drafts.drafts[path].fields) as KeyField[]))];
  let message: React.ReactNode;
  let kind: "idle" | "dirty" | "saving" | "saved" | "failed" | "warning" = "idle";
  if (saving) {
    kind = "saving";
    message = `Saving ${plural(writable.length || draftPaths.length, "file")}…`;
  } else if (failedHere.length > 0) {
    kind = "failed";
    const reasons = failedHere.map((path) => drafts.drafts[path].failure!);
    const reason = new Set(reasons).size === 1 ? reasons[0] : `${fileNameOf(failedHere[0])}: ${reasons[0]}`;
    const notSaved = tracks.length === 1
      ? "Not saved."
      : `${failedHere.length} of ${tracks.length} selected files ${failedHere.length === 1 ? "was" : "were"} not saved.`;
    message = `${notSaved} ${sentence(reason)} Your changes are kept.`;
  } else if (draftsHere.length > 0) {
    kind = "dirty";
    message = (
      <>
        Unsaved: {listWords(changedHere.map((key) => FIELD_LABEL[key]))}.
        <span className="sr-keys"> <kbd>{SAVE_KEY}</kbd> saves.</span>
      </>
    );
  } else if (saved) {
    kind = "saved";
    const unselected = saved.filter((path) => !editing.includes(path)).length;
    const files = plural(saved.length, "file");
    if (unselected === 0) message = saved.length === 1 ? "Tags saved to file" : `Tags saved to ${files}`;
    else if (unselected < saved.length) message = `Tags saved to ${files}, ${unselected} of them not selected`;
    else if (saved.length === 1) message = `Tags saved to ${fileNameOf(saved[0])}, which is not selected`;
    else message = `Tags saved to ${files} that are not selected`;
  } else if (single) {
    const missing = REQUIRED_FIELDS.filter((key) => isBlank(drafts.value(single.path, key))).map(
      (key) => REQUIRED_NAME[key] ?? key,
    );
    if (missing.length > 0) {
      kind = "warning";
      message = `Missing ${listWords(missing)}`;
    } else {
      message = idle;
    }
  } else {
    // Title has no shared field, so this sentence is where several untitled tracks are named.
    const counts = REQUIRED_FIELDS
      .map((key) => [key, tracks.filter((track) => missingFields(track).includes(key)).length] as const)
      .filter(([, count]) => count > 0);
    if (counts.length > 0) {
      kind = "warning";
      message = `Missing ${listWords(counts.map(([key, count], index) =>
        `${REQUIRED_NAME[key]} on ${index === 0 ? plural(count, "track") : count}`))}`;
    } else {
      message = idle;
    }
  }

  // The footer's surface says what waits anywhere; the first line's colour says what it reports.
  const tone = saving ? "saving"
    : draftPaths.some((path) => drafts.drafts[path].failure) ? "failed"
    : dirty ? "dirty"
    : kind;

  const saveLabel = saving ? "Saving…"
    : writable.some((path) => drafts.drafts[path].failure) ? "Retry save"
    : writable.length > 1 ? `Save ${writable.length} files`
    : multi.length > 0 && writable.length === 0 ? `Save to ${multi.length}`
    : "Save";

  // The file name sits on the line below and never stands in for a title.
  const title = single ? drafts.value(single.path, "title").trim() : "";
  const limits = canStep ?? { prev: true, next: true };
  const allHidden = hiddenCount === tracks.length;
  const hiddenWords = !allHidden
    ? `${hiddenCount} of them ${hiddenCount === 1 ? "is" : "are"} hidden by the filters.`
    : single ? "This track is hidden by the filters." : `All ${hiddenCount} are hidden by the filters.`;
  const deselectWords = allHidden ? "Clear selection"
    : hiddenCount === 1 ? "Deselect the hidden track" : `Deselect the ${hiddenCount} hidden tracks`;

  return (
    <div
      className="sr-tags"
      ref={rootRef}
      data-testid="track-editor"
      data-tone={tone}
      // By key only: moving a field on the press of a mouse would lose the click.
      onKeyUp={(event) => footRef.current && clearFooter(event.target as Element, footRef.current)}
    >
      {hasSelection ? (
        <>
          <header className="sr-tags__head">
            <div className="sr-tags__id">
              <h2 title={title || undefined}>
                {!single ? `${tracks.length} tracks selected`
                  : title || <span className="sr-mark-missing">Missing title</span>}
              </h2>
              {hiddenCount > 0 && (
                <>
                  <p>{hiddenWords}</p>
                  <p><button type="button" className="sr-textbtn" onClick={onDeselectHidden}>{deselectWords}</button></p>
                </>
              )}
              <p title={single?.path}>
                {single ? fileNameOf(single.path) : "Only the fields you change are written."}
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
              {field("title", "sr-tags__field--wide")}
              {valueField("artists")}
              {valueField("albumArtist")}
              {field("album", "sr-tags__field--wide")}
              {valueField("genre")}
              {field("year")}
              <div className="sr-tags__field sr-tags__field--pair">
                {numberField("trackNumber", single.trackTotal)}
                {numberField("disc", single.discTotal)}
              </div>
            </div>
          ) : (
            <div className="sr-tags__fields">
              {SHARED_FIELDS.map((key) => <React.Fragment key={key}>{anyField(key)}</React.Fragment>)}
              <p className="sr-tags__note">
                Title and track number stay per track. A dashed value with a count is on only some
                tracks; add it again to give it to all. Suggestions list values these tracks already use.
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
          Select a track to edit its tags.
          <span className="sr-keys"> Shift-click or {IS_MAC ? "⌘" : "Ctrl"}-click to edit several at once.</span>
        </p>
      )}
      <footer className="sr-tags__foot" ref={footRef}>
        <div className="sr-tags__lines">
          <p
            className="sr-tags__msg"
            data-testid="editor-message"
            data-kind={kind}
            role={kind === "failed" ? "alert" : "status"}
            aria-live="polite"
          >
            {message}
          </p>
          {(groups.otherHere.length > 0 || groups.elsewhere.length > 0) && (
            <OtherDrafts drafts={drafts} groups={groups} nothingSelected={!hasSelection} onShow={onShowDrafts} />
          )}
        </div>
        {hasSelection && (
          <button type="button" className="sr-btn" onClick={() => onMoreTags()}>More tags…</button>
        )}
        <div className="sr-tags__actions">
          <button
            type="button"
            className="sr-btn"
            title={draftsHere.length === 0 ? undefined
              : editing.length === 1 ? "Discard the unsaved changes to this file"
              : `Discard the unsaved changes to ${plural(draftsHere.length, "selected file")}`}
            disabled={draftsHere.length === 0 || saving}
            onClick={() => drafts.discard(editing)}
          >
            Cancel
          </button>
          <button
            type="button"
            className="sr-btn sr-btn--primary"
            disabled={writable.length === 0 || saving}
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
