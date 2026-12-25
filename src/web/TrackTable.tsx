/**
 * Workspace file table.
 *
 * Renders the reference's exact ten columns in the reference's order with the
 * reference's measured widths, unless the person has set a column's width.
 * A click on any cell selects its row; the reference offers no checkbox
 * column, so additive selection uses Ctrl/Cmd-click and Shift-click (range).
 * The header sorts, filters and resizes columns; the parent owns that state.
 * A cell with an unsaved edit shows what was typed and its row says Unsaved;
 * the order of the rows stays the parent's, which reads the files.
 */

import React from "react";
import { formatDuration } from "./format";
import type { TrackData } from "../shared/desktop-api";
import type { TrackReview } from "./review";
import { FIELD_LABEL, cellMark, listWords, type CellMark, type KeyField, type TagDraft } from "./tags";
import type { FileDraft } from "./useTagDrafts";
import { FitList, genreValues } from "./FitList";
import { ColumnHeaderCell } from "./ColumnHeader";
import { useWidth } from "./layout";
import {
  columnPixels,
  type ColumnFilters,
  type ColumnWidths,
  type ResizableColumnKey,
  type WebTableSort,
  type WebTableSortKey,
} from "./trackTableView";
import {
  WEB_TABLE_COLUMNS,
  WORKSPACE_TRACK_NUMBER_COLUMN,
  WORKSPACE_TRACK_TIME_COLUMN,
  fileNameOf,
  hasSidecarLrc,
  type WebTableColumnKey,
} from "./columns";

export interface TrackTableProps {
  tracks: TrackData[];
  selectedPaths: string[];
  /** Lowercased names in the current directory, used for LRC sidecar detection. */
  directoryNames?: ReadonlySet<string>;
  /** Cover artwork for the current directory, when one is available. */
  coverDataUrl?: string | null;
  sort?: WebTableSort;
  onSortChange?: (sort: WebTableSort) => void;
  /** Text each column must contain. Omit the handler to hide the header's filter buttons. */
  filters?: ColumnFilters;
  onFiltersChange?: (filters: ColumnFilters) => void;
  /** Pixel widths that replace a column's reference share. Omit the handler to fix the widths. */
  widths?: ColumnWidths;
  onWidthsChange?: (widths: ColumnWidths) => void;
  onSelectTrack: (path: string) => void;
  onSelectionChange?: (paths: string[]) => void;
  /**
   * Columns to render, in reference order. Omitted means every column.
   *
   * The rendered columns share the pane's width in the reference's proportions.
   * Hiding columns recomputes those proportions across the columns that remain,
   * so the table keeps filling the pane instead of leaving a gap.
   */
  visibleColumns?: readonly WebTableColumnKey[];
  /** Tracks in an album under review: the cells of the tags it concerns are highlighted and carry the reasoning. */
  reviews?: ReadonlyMap<string, TrackReview>;
  /** Unsaved edits by file path, shown in place of the file's values until they are saved. */
  drafts?: Readonly<Record<string, FileDraft>>;
  /** Adds the leading `#` and trailing Time columns the workspace table carries. */
  workspace?: boolean;
  /**
   * Asks for the row menu: right-click, Shift+F10 or ContextMenu on a focused
   * row (positioned from the row), or a long press on touch.
   */
  onOpenMenu?: (path: string, x: number, y: number) => void;
  /**
   * Asks to edit the selection: Enter or F2 on a row, or a double-click on a
   * cell, whose column names the field. The row is selected first unless it is
   * already part of the selection, which stays as it is.
   */
  onEdit?: (field?: KeyField) => void;
}

const LONG_PRESS_MS = 500;
/** Finger drift, in px, that turns a press into a scroll. */
const LONG_PRESS_SLOP = 10;

/** The key tag each editable column shows, for opening the editor on it. */
const COLUMN_FIELD: Partial<Record<WebTableColumnKey, KeyField>> = {
  title: "title",
  artists: "artists",
  albums: "album",
  albumArtist: "albumArtist",
  year: "year",
  genres: "genre",
};

export function TrackTable({
  tracks,
  selectedPaths,
  directoryNames,
  coverDataUrl,
  sort,
  onSortChange,
  filters = {},
  onFiltersChange,
  widths = {},
  onWidthsChange,
  onSelectTrack,
  onSelectionChange,
  visibleColumns,
  reviews,
  drafts,
  workspace,
  onOpenMenu,
  onEdit,
}: TrackTableProps) {
  const selected = React.useMemo(() => new Set(selectedPaths), [selectedPaths]);
  const anchorRef = React.useRef<string | null>(null);
  /**
   * The multi-selection a plain click on one of its rows replaced. A
   * double-click is click, click, dblclick, so the editor-opening double-click
   * gives it back instead of leaving only the row that was clicked.
   */
  const replacedSelection = React.useRef<{ path: string; paths: string[] } | null>(null);
  const press = React.useRef<{ timer: number; x: number; y: number; fired: boolean } | null>(null);

  const columns = React.useMemo(
    () =>
      visibleColumns && visibleColumns.length > 0
        ? WEB_TABLE_COLUMNS.filter((column) => visibleColumns.includes(column.key))
        : WEB_TABLE_COLUMNS,
    [visibleColumns],
  );

  const [paneWidth, paneRef] = useWidth();
  const sized: { key: ResizableColumnKey; width: number }[] = workspace
    ? [
        { key: "trackNumber", width: WORKSPACE_TRACK_NUMBER_COLUMN.width },
        ...columns,
        { key: "time", width: WORKSPACE_TRACK_TIME_COLUMN.width },
      ]
    : [...columns];
  const minWidth = sized.reduce((total, column) => total + (widths[column.key] ?? column.width), 0);
  const pixels = columnPixels(sized, widths, paneWidth);

  const resizeColumn = (key: ResizableColumnKey) => (width: number | null) => {
    const { [key]: _dropped, ...rest } = widths;
    onWidthsChange?.(width === null ? rest : { ...rest, [key]: width });
  };

  const stackTitle = Boolean(workspace) && !columns.some(({ key }) => key === "title");

  const startLongPress = (event: React.PointerEvent, path: string) => {
    if (!onOpenMenu || event.pointerType !== "touch") return;
    const { clientX: x, clientY: y } = event;
    const timer = window.setTimeout(() => {
      if (press.current) press.current.fired = true;
      onOpenMenu(path, x, y);
    }, LONG_PRESS_MS);
    press.current = { timer, x, y, fired: false };
  };

  const cancelLongPress = (event?: React.PointerEvent) => {
    const current = press.current;
    if (!current) return;
    // A small drift is still a press; a scroll is not.
    if (event?.type === "pointermove" && Math.hypot(event.clientX - current.x, event.clientY - current.y) < LONG_PRESS_SLOP) return;
    window.clearTimeout(current.timer);
    // A fired press stays recorded until the click that ends it has been swallowed.
    if (!current.fired) press.current = null;
  };

  const handleRowKey = (event: React.KeyboardEvent, path: string) => {
    if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) {
      if (!onOpenMenu) return;
      event.preventDefault();
      const box = event.currentTarget.getBoundingClientRect();
      onOpenMenu(path, box.left + 48, box.bottom);
    } else if ((event.key === "Enter" || event.key === "F2") && onEdit) {
      event.preventDefault();
      if (!(selected.size > 1 && selected.has(path))) {
        anchorRef.current = path;
        onSelectTrack(path);
      }
      onEdit();
    }
  };

  const handleActivate = (event: React.MouseEvent, path: string) => {
    // The click that ends a long press must not replace the selection the menu opened on.
    if (press.current?.fired) {
      press.current = null;
      return;
    }
    const additive = event.metaKey || event.ctrlKey;
    const range = event.shiftKey;
    // The second click of a double-click must not forget what the first one replaced.
    if (event.detail < 2) {
      replacedSelection.current =
        !additive && !range && selected.size > 1 && selected.has(path)
          ? { path, paths: [...selectedPaths] }
          : null;
    }

    if (additive) {
      const next = new Set(selected);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      anchorRef.current = path;
      onSelectionChange?.([...next]);
      return;
    }

    if (range && anchorRef.current) {
      const from = tracks.findIndex((t) => t.path === anchorRef.current);
      const to = tracks.findIndex((t) => t.path === path);
      if (from >= 0 && to >= 0) {
        const [lo, hi] = from <= to ? [from, to] : [to, from];
        onSelectionChange?.(tracks.slice(lo, hi + 1).map((t) => t.path));
        return;
      }
    }

    anchorRef.current = path;
    onSelectTrack(path);
  };

  const sortOf = (key: WebTableSortKey) => ({
    active: sort?.key === key,
    ascending: sort?.ascending ?? true,
    onToggle: () => onSortChange?.({ key, ascending: sort?.key === key ? !sort.ascending : true }),
  });

  return (
    <div className="sr-table-wrap" ref={paneRef}>
      {/* The table fills its pane (width: 100%) but never drops below the
          reference column widths, where text would start to clip; the wrap
          scrolls instead. Each column keeps its share of the reference total,
          so the columns stay in proportion however wide the pane is. */}
      <table
        className={workspace ? "sr-table sr-table--workspace" : "sr-table"}
        data-testid="workspace-table"
        style={{ minWidth }}
      >
        <colgroup>
          {sized.map((column, index) => (
            <col key={column.key} data-testid={`workspace-col-${column.key}`} style={{ width: pixels[index] }} />
          ))}
        </colgroup>
        <thead>
          <tr>
            {workspace && (
              <ColumnHeaderCell
                label={WORKSPACE_TRACK_NUMBER_COLUMN.label}
                sortName="Track number"
                sort={onSortChange ? sortOf("trackNumber") : undefined}
                width={widths.trackNumber}
                onResize={onWidthsChange && resizeColumn("trackNumber")}
              />
            )}
            {columns.map((column) => {
              const label = workspace && column.key === "fileName" ? "Track" : column.label;
              const filterable = column.key !== "cover" && Boolean(onFiltersChange);
              return (
                <ColumnHeaderCell
                  key={column.key}
                  label={label}
                  sort={column.key !== "cover" && onSortChange ? sortOf(column.key) : undefined}
                  filter={filterable ? {
                    value: filters[column.key] ?? "",
                    onChange: (value) => {
                      const { [column.key]: _dropped, ...rest } = filters;
                      onFiltersChange?.(value ? { ...rest, [column.key]: value } : rest);
                    },
                  } : undefined}
                  width={widths[column.key]}
                  onResize={onWidthsChange && resizeColumn(column.key)}
                />
              );
            })}
            {workspace && (
              <ColumnHeaderCell
                label={WORKSPACE_TRACK_TIME_COLUMN.label}
                width={widths.time}
                onResize={onWidthsChange && resizeColumn("time")}
              />
            )}
          </tr>
        </thead>
        <tbody>
          {tracks.map((track) => {
            const isSelected = selected.has(track.path);
            const albumArtist =
              track.albumArtist ??
              (track.albumArtists.length > 0 ? track.albumArtists.join(", ") : "");
            const lrc = directoryNames ? hasSidecarLrc(track.path, directoryNames) : false;
            const review = reviews?.get(track.path);
            const draft = drafts?.[track.path];
            const markOf = (field: KeyField) => cellMark(track, field, draft?.fields);
            // The file-name cell shows the title when the Title column is hidden.
            const fieldOf = (key: WebTableColumnKey) =>
              key === "fileName" && stackTitle ? "title" : COLUMN_FIELD[key];
            // What was typed is no longer what the review asked about, as in the editor.
            const flagged = (key: WebTableColumnKey) => {
              const field = fieldOf(key);
              return Boolean(review && field && review.fields.includes(field) && !isPending(markOf(field)));
            };

            const fileName = fileNameOf(track.path);
            const titleMark = markOf("title");
            const shownTitle = titleMark.kind === "missing" ? "Missing title"
              : titleMark.kind === "removal" ? removalWords("title", titleMark.fileText)
              : titleMark.text;
            const nameTip = [
              shownTitle,
              fileName,
              stackTitle && isPending(titleMark) && pendingTip("title", titleMark.fileText),
              flagged("fileName") && review?.note,
            ].filter(Boolean).join("\n");
            const trackNumber = markOf("trackNumber");

            return (
              <tr
                key={track.path}
                data-testid="workspace-row"
                data-row-path={track.path}
                aria-selected={isSelected}
                aria-haspopup={onOpenMenu ? "menu" : undefined}
                className={isSelected ? "is-selected" : undefined}
                tabIndex={onOpenMenu || onEdit ? -1 : undefined}
                onKeyDown={(event) => handleRowKey(event, track.path)}
                onContextMenu={onOpenMenu ? (event) => {
                  event.preventDefault();
                  onOpenMenu(track.path, event.clientX, event.clientY);
                } : undefined}
                onMouseDown={(event) => {
                  // Shift-click selects a range of rows, not the text between them.
                  if (event.shiftKey) event.preventDefault();
                }}
                onClick={(event) => handleActivate(event, track.path)}
                onDoubleClick={onEdit ? (event) => {
                  const cell = (event.target as HTMLElement).closest<HTMLElement>("td[data-column]");
                  // The two clicks of a double-click already selected the row; a
                  // selection that holds it, one row or several, must stay as it is.
                  const replaced = replacedSelection.current;
                  replacedSelection.current = null;
                  if (replaced?.path === track.path) onSelectionChange?.(replaced.paths);
                  else if (!selected.has(track.path)) {
                    anchorRef.current = track.path;
                    onSelectTrack(track.path);
                  }
                  onEdit(COLUMN_FIELD[cell?.dataset.column as WebTableColumnKey]);
                } : undefined}
                onPointerDown={(event) => startLongPress(event, track.path)}
                onPointerUp={() => cancelLongPress()}
                onPointerCancel={() => cancelLongPress()}
                onPointerMove={(event) => cancelLongPress(event)}
              >
                {workspace && (
                  <td
                    className={isPending(trackNumber) ? "sr-track-number sr-cell--marked" : "sr-track-number"}
                    title={isPending(trackNumber) ? pendingTip("trackNumber", trackNumber.fileText) : undefined}
                  >
                    {isPending(trackNumber)
                      ? <PendingValue field="trackNumber" mark={trackNumber} fields={draft!.fields} />
                      : track.trackNumber ?? ""}
                  </td>
                )}
                {columns.map((column) => {
                  const field = column.key === "fileName" ? undefined : COLUMN_FIELD[column.key];
                  const mark = field && markOf(field);
                  return (
                    <td
                      key={column.key}
                      data-column={column.key}
                      className={[
                        column.key === "fileName" && "sr-cell--name",
                        (column.key === "lyrics" || column.key === "lrc" || column.key === "year") && "sr-cell--muted",
                        flagged(column.key) && "sr-cell--review",
                        mark && mark.kind !== "value" && "sr-cell--marked",
                      ].filter(Boolean).join(" ") || undefined}
                      title={column.key === "fileName" ? nameTip
                        : mark && isPending(mark) ? pendingTip(field!, mark.fileText)
                        : flagged(column.key) ? review?.note : undefined}
                    >
                      {mark?.kind === "missing" ? <span className="sr-mark-missing">Missing</span>
                        : mark && isPending(mark) ? <PendingValue field={field!} mark={mark} fields={draft!.fields} />
                        : renderCell(column.key, {
                          track,
                          stackTitle,
                          titleMark,
                          draft,
                          rowName: [shownTitle, fileName, draft && "unsaved changes"].filter(Boolean).join(", "),
                          coverDataUrl,
                          lrc,
                          albumArtist,
                          onSelect: () => onSelectTrack(track.path),
                          editable: Boolean(onEdit),
                        })}
                    </td>
                  );
                })}
                {workspace && <td className="sr-track-time">{formatDuration(track.duration)}</td>}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

type PendingMark = Extract<CellMark, { kind: "unsaved" | "removal" }>;

const isPending = (mark: CellMark): mark is PendingMark => mark.kind === "unsaved" || mark.kind === "removal";

const removalWords = (field: KeyField, fileText: string) => `${FIELD_LABEL[field]} ${fileText} will be removed`;

const pendingTip = (field: KeyField, fileText: string) =>
  `Unsaved. The file has ${fileText ? `“${fileText}”` : `no ${FIELD_LABEL[field].toLowerCase()}`}.`;

/** A typed value in italic behind a pencil, or the value Save would remove, struck through. */
function PendingValue({ field, mark, fields }: { field: KeyField; mark: PendingMark; fields: TagDraft }) {
  if (mark.kind === "removal") {
    return (
      <span className="sr-removal">
        <del className="sr-pending" aria-hidden="true">{mark.fileText}</del>
        <span className="sr-sr-only">{removalWords(field, mark.fileText)}</span>
      </span>
    );
  }
  return (
    <span className="sr-pending">
      {field === "artists" || field === "genre"
        ? <FitList values={fields[field]!} separator={field === "genre" ? "; " : ", "} />
        : mark.text}
    </span>
  );
}

interface CellContext {
  stackTitle: boolean;
  titleMark: CellMark;
  draft: FileDraft | undefined;
  /** The row button's accessible name: its title, its file and whether it has unsaved edits. */
  rowName: string;
  track: TrackData;
  coverDataUrl: string | null | undefined;
  lrc: boolean;
  albumArtist: string;
  onSelect: () => void;
  /** The row turns Enter into "edit this track", so the cell leaves Enter alone. */
  editable: boolean;
}

/** One cell per column, so hiding a column hides its header and cell together. */
function renderCell(key: WebTableColumnKey, context: CellContext): React.ReactNode {
  const { stackTitle, titleMark, draft, rowName, track, coverDataUrl, lrc, albumArtist, onSelect, editable } = context;
  switch (key) {
    case "cover":
      return coverDataUrl && track.hasCover ? (
        <img className="sr-cover" src={coverDataUrl} alt="" />
      ) : (
        <span aria-hidden="true" className="sr-cover" />
      );
    case "fileName": {
      const unsaved = draft && (
        <>
          <span
            className="sr-unsaved"
            title={draft.failure
              ? `Not saved: ${draft.failure}`
              : `Unsaved: ${listWords(Object.keys(draft.fields).map((field) => FIELD_LABEL[field as KeyField]))}`}
          >
            Unsaved
          </span>{" "}
        </>
      );
      return (
        <span
          role="button"
          tabIndex={0}
          aria-label={rowName}
          // A long title may take the file name's line, so the word Unsaved leads the title instead.
          className={stackTitle ? "sr-name--wrap" : undefined}
          onKeyDown={(event) => {
            // Enter and F2 belong to the row, which selects and then edits.
            if (event.key === " " || (event.key === "Enter" && !editable)) {
              event.preventDefault();
              onSelect();
            }
          }}
        >
          {stackTitle ? (
            <>
              <strong>
                {unsaved}
                {titleMark.kind === "missing" ? <span className="sr-mark-missing">Missing title</span>
                  : isPending(titleMark) ? <PendingValue field="title" mark={titleMark} fields={draft!.fields} />
                  : titleMark.text}
              </strong>
              <small>{fileNameOf(track.path)}</small>
            </>
          ) : <>{unsaved}{fileNameOf(track.path)}</>}
        </span>
      );
    }
    case "title":
      return track.title ?? "";
    case "artists":
      return <FitList values={track.artists.length > 0 ? track.artists : track.artist ? [track.artist] : []} separator=", " />;
    case "albums":
      return track.album ?? "";
    case "albumArtist":
      return albumArtist;
    case "lyrics":
      return track.lyrics ? "Yes" : "No";
    case "lrc":
      return lrc ? "Yes" : "No";
    case "year":
      return track.year ?? "";
    case "genres":
      return <FitList values={genreValues(track.genre)} separator="; " />;
    default:
      return null;
  }
}
