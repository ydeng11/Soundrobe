/**
 * More tags: every tag that is not a key tag, for one or many files. Only
 * tags some selected file carries are listed; any other is added with Add tag.
 *
 * Each value shows how many selected files carry it. Editing or removing it
 * touches only those files, and a new value goes to all of them. Applying
 * writes other tags through `writeExtraTagsBatch`, then standard fields through
 * `writeTracks`; if either reports a failure the dialog stays open with the
 * edits intact.
 */

import React from "react";
import type { ExtraTag, TrackData } from "../shared/desktop-api";
import { fileNameOf } from "./columns";
import {
  STANDARD_FIELDS, extraTagsFor, fileTagsOf, isEdit, isList, isMultiline, labelOf, newRow,
  planWrites, rowsOf, sectionOf, type FileTags, type Section, type TagRow,
} from "./tags";

const SECTIONS: Section[] = ["Credits", "Notes", "Identifiers and other tags"];
/** A single-value tag with more distinct values than this collapses to one "Mixed" row. */
const COLLAPSE_OVER = 3;

export interface MoreTagsDialogProps {
  api: Pick<Window["api"], "readExtraTags" | "writeTracks" | "writeExtraTagsBatch">;
  tracks: readonly TrackData[];
  /** Field to focus on open, e.g. "artists" from the editor's "+2 more" chip. */
  focusField?: string;
  /** How many of the tracks a filter has taken off screen. */
  hiddenCount?: number;
  onClose: () => void;
  /** Called with the tracks as written, including when only some files were written. */
  onWritten?: (updated: TrackData[]) => void;
  /** Called once every planned write succeeded. */
  onApplied: (updated: TrackData[], fileCount: number) => void;
}

export function MoreTagsDialog({ api, tracks: openedWith, focusField, hiddenCount = 0, onClose, onWritten, onApplied }: MoreTagsDialogProps) {
  // The dialog edits the tracks as they were when it opened; a parent re-render must not reset rows.
  const [tracks] = React.useState(openedWith);
  const dialogRef = React.useRef<HTMLDialogElement>(null);
  const [files, setFiles] = React.useState<FileTags[] | null>(null);
  const [rows, setRows] = React.useState<TagRow[]>([]);
  const [extrasError, setExtrasError] = React.useState<string | null>(null);
  const [applying, setApplying] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [adding, setAdding] = React.useState(false);
  const [customKey, setCustomKey] = React.useState("");
  const focusRow = React.useRef<string | null>(null);
  const count = tracks.length;

  React.useEffect(() => {
    dialogRef.current?.showModal();
    let live = true;
    void (async () => {
      let extras: (ExtraTag[] | null)[];
      try {
        extras = await Promise.all(tracks.map((track) => api.readExtraTags(track.path)));
      } catch (reason) {
        extras = tracks.map(() => null);
        if (live) {
          setExtrasError(`Other tags could not be read, so they are hidden and cannot be changed. ${reason instanceof Error ? reason.message : String(reason)}`);
        }
      }
      if (!live) return;
      const loaded = tracks.map((track, index) => fileTagsOf(track, extras[index]));
      const initial = rowsOf(loaded);
      setFiles(loaded);
      setRows(initial);
      focusRow.current = initial.find((row) => row.field === focusField)?.id ?? null;
    })();
    return () => {
      live = false;
    };
  }, [api, tracks, focusField]);

  React.useLayoutEffect(() => {
    const id = focusRow.current;
    if (!id) return;
    focusRow.current = null;
    [...(dialogRef.current?.querySelectorAll<HTMLElement>("[data-row]") ?? [])]
      .find((element) => element.dataset.row === id)
      ?.focus();
  });

  const plan = files ? planWrites(files, rows) : [];
  const dirty = rows.some(isEdit);

  const requestClose = () => {
    if (applying) return;
    if (dirty && !window.confirm("Discard your changes to these tags?")) return;
    onClose();
  };

  const update = (id: string, patch: Partial<TagRow>) =>
    setRows((current) => current.map((row) => (row.id === id ? { ...row, ...patch } : row)));

  const addField = (field: string) => {
    const row = newRow(field);
    setRows((current) => {
      // Insert after the field's last row so new values sit with their tag.
      const last = current.map((item) => item.field).lastIndexOf(field);
      return last < 0 ? [...current, row] : [...current.slice(0, last + 1), row, ...current.slice(last + 1)];
    });
    focusRow.current = row.id;
    setAdding(false);
    setCustomKey("");
  };

  const apply = async () => {
    if (!files || plan.length === 0) return;
    setApplying(true);
    setError(null);
    const updated: TrackData[] = [];
    try {
      const standard = plan.filter((write) => write.fields).map((write) => ({ path: write.path, fields: write.fields! }));
      const extra = plan.filter((write) => write.extras).map((write) => ({ path: write.path, tags: write.extras! }));
      // Other tags first: that writer rewrites COMMENT, ARTISTS and the IDs from
      // the list as read, so the standard write must come after it to stand.
      if (extra.length > 0) updated.push(...await api.writeExtraTagsBatch(extra));
      if (standard.length > 0) {
        const result = await api.writeTracks(standard);
        updated.push(...result.tracks);
        if (result.failures.length > 0) {
          throw new Error(`${result.failures.length} of ${standard.length} files were not written. ${result.failures[0].error}`);
        }
      }
      onApplied(updated, plan.length);
    } catch (reason) {
      if (updated.length > 0) onWritten?.(updated);
      setError(`${reason instanceof Error ? reason.message : String(reason)} Your changes are still here; try again.`);
      setApplying(false);
    }
  };

  const countLabel = (row: TagRow) => {
    if (count === 1) return null;
    if (row.from === null) return `new, all ${count}`;
    return `${row.carriers.length}/${count}`;
  };

  const renderRow = (row: TagRow, first: boolean) => {
    const label = labelOf(row.field);
    const multiline = isMultiline(row.field);
    const Control = multiline ? "textarea" : "input";
    return (
      <div key={row.id} className={`sr-more__kv${row.removed ? " is-removed" : ""}${isEdit(row) ? " is-edited" : ""}`}>
        <span className="sr-more__label" aria-hidden={!first}>{first ? label : ""}</span>
        <Control
          className={multiline ? "sr-textarea" : "sr-input"}
          data-row={row.id}
          aria-label={row.from === null ? `New ${label.toLowerCase()} value` : `${label}: ${multiline ? "current text" : row.from}`}
          value={row.value}
          placeholder={row.from === null ? `Add ${isList(row.field) ? "a name" : label.toLowerCase()}` : "Empty removes it"}
          disabled={row.removed || applying}
          onChange={(event: React.ChangeEvent<HTMLInputElement & HTMLTextAreaElement>) => update(row.id, { value: event.target.value })}
        />
        <span className="sr-more__count">{countLabel(row)}</span>
        {row.from === null ? (
          <button
            type="button"
            className="sr-btn sr-more__action"
            aria-label={`Discard new ${label.toLowerCase()}`}
            disabled={applying}
            onClick={() => setRows((current) => current.filter((item) => item.id !== row.id))}
          >
            Discard
          </button>
        ) : (
          <button
            type="button"
            className="sr-btn sr-more__action"
            aria-pressed={row.removed}
            aria-label={row.removed ? `Keep ${multiline ? label.toLowerCase() : row.from}` : `Remove ${multiline ? label.toLowerCase() : row.from} from ${label.toLowerCase()}`}
            disabled={applying}
            onClick={() => update(row.id, { removed: !row.removed, value: row.from! })}
          >
            {row.removed ? "Keep" : "Remove"}
          </button>
        )}
      </div>
    );
  };

  /** Many distinct values of a single-value tag (an ISRC per track) read as one row. */
  const renderMixed = (field: string, group: TagRow[]) => {
    const carriers = new Set(group.flatMap((row) => row.carriers)).size;
    const removed = group.every((row) => row.removed);
    const label = labelOf(field);
    return (
      <div key={`${field}:mixed`} className={`sr-more__kv${removed ? " is-removed is-edited" : ""}`}>
        <span className="sr-more__label">{label}</span>
        <span className="sr-more__mixed">{group.length} different values, one per file</span>
        <span className="sr-more__count">{carriers}/{count}</span>
        <button
          type="button"
          className="sr-btn sr-more__action"
          aria-pressed={removed}
          aria-label={removed ? `Keep ${label.toLowerCase()}` : `Remove ${label.toLowerCase()} from all ${carriers} files`}
          disabled={applying}
          onClick={() => setRows((current) => current.map((row) => (row.field === field && row.from !== null ? { ...row, removed: !removed } : row)))}
        >
          {removed ? "Keep" : "Remove"}
        </button>
      </div>
    );
  };

  const present = new Set(rows.map((row) => row.field));
  const addableStandard = STANDARD_FIELDS
    .filter((spec) => !(spec.singleFileOnly && count !== 1))
    .filter((spec) => spec.list || !present.has(spec.id))
    .map((spec) => ({ field: spec.id as string, label: spec.label }));
  const addableExtras = extrasError ? [] : extraTagsFor(tracks.map((track) => track.path)).filter((spec) => !present.has(spec.key));
  const extraGroups = [...new Set(addableExtras.map((spec) => spec.group))];

  return (
    <dialog
      ref={dialogRef}
      className="sr-more"
      data-modal-tags=""
      aria-labelledby="sr-more-title"
      // Keys here belong to this dialog; an enclosing drawer must not close on its Escape.
      onKeyDown={(event) => event.stopPropagation()}
      onCancel={(event) => {
        event.preventDefault();
        requestClose();
      }}
    >
      <form
        className="sr-more__form"
        onSubmit={(event) => {
          event.preventDefault();
          void apply();
        }}
      >
        <header className="sr-more__head">
          <h2 id="sr-more-title">More tags</h2>
          <span className="sr-more__sub">
            {count === 1 ? tracks[0].title || fileNameOf(tracks[0].path)
              : `${count} files selected${hiddenCount > 0 ? `, ${hiddenCount} hidden by a filter` : ""}`}
          </span>
        </header>

        <div className="sr-more__body">
          {!files && <p className="sr-more__note" role="status">Reading tags…</p>}
          {extrasError && <p className="sr-more__note is-warning">{extrasError}</p>}
          {files && rows.length === 0 && (
            <p className="sr-more__note">{count === 1 ? "This file has" : "These files have"} no other tags. Use Add tag to add one.</p>
          )}
          {files && SECTIONS.map((section) => {
            const fields = [...new Set(rows.filter((row) => sectionOf(row.field) === section).map((row) => row.field))];
            if (fields.length === 0) return null;
            return (
              <section key={section} className="sr-more__section" aria-label={section}>
                <h3>{section}</h3>
                {fields.map((field) => {
                  const group = rows.filter((row) => row.field === field);
                  const existing = group.filter((row) => row.from !== null);
                  if (!isList(field) && existing.length > COLLAPSE_OVER) {
                    return [renderMixed(field, existing), ...group.filter((row) => row.from === null).map((row) => renderRow(row, false))];
                  }
                  return group.map((row, index) => renderRow(row, index === 0));
                })}
              </section>
            );
          })}

          {files && (
            <div className="sr-more__add">
              {adding ? (
                <>
                  <label className="sr-more__addfield">
                    <span>Tag</span>
                    <select
                      className="sr-input"
                      autoFocus
                      defaultValue=""
                      onChange={(event) => { if (event.target.value) addField(event.target.value); }}
                    >
                      <option value="" disabled>Choose a tag</option>
                      <optgroup label="Standard">
                        {addableStandard.map((item) => <option key={item.field} value={item.field}>{item.label}</option>)}
                      </optgroup>
                      {extraGroups.map((group) => (
                        <optgroup key={group} label={group}>
                          {addableExtras.filter((spec) => spec.group === group).map((spec) => (
                            <option key={spec.key} value={spec.key}>{spec.label}</option>
                          ))}
                        </optgroup>
                      ))}
                    </select>
                  </label>
                  {!extrasError && <label className="sr-more__addfield">
                    <span>Or another tag name</span>
                    <input
                      className="sr-input"
                      value={customKey}
                      placeholder="e.g. MOOD"
                      onChange={(event) => setCustomKey(event.target.value.toUpperCase().replace(/[^A-Z0-9_ ]/g, ""))}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" && customKey.trim()) {
                          event.preventDefault();
                          addField(customKey.trim());
                        }
                      }}
                    />
                  </label>}
                  <button type="button" className="sr-btn" onClick={() => setAdding(false)}>Done</button>
                </>
              ) : (
                <button type="button" className="sr-btn" disabled={applying} onClick={() => setAdding(true)}>
                  Add tag
                </button>
              )}
            </div>
          )}
        </div>

        <footer className="sr-more__foot">
          <p className={`sr-more__rule${error ? " is-error" : ""}`} role={error ? "alert" : undefined}>
            {error ?? (count === 1
              ? "Changes apply to this file."
              : `Existing tags change only on the files that have them. New tags go to all ${count}.`)}
          </p>
          <button type="button" className="sr-btn" disabled={applying} onClick={requestClose}>Cancel</button>
          <button type="submit" className="sr-btn sr-btn--primary" disabled={plan.length === 0 || applying}>
            {applying ? "Applying…" : plan.length === 0 ? "Apply" : plan.length === 1 ? "Apply to 1 file" : `Apply to ${plan.length} files`}
          </button>
        </footer>
      </form>
    </dialog>
  );
}
