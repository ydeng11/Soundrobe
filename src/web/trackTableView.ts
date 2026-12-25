/**
 * What the track table shows of its tracks: which rows pass the header
 * filters, in which order, and how wide each column is.
 *
 * Sort and filter read the same text (`columnText`), so a filter matches what a
 * person reads in a cell and sorting a column orders what the cell shows. Sort
 * and filters last for the session; column widths are a presentation
 * preference, so they persist in this browser and are shared by the workspace
 * and the album edit dialog.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import {
  WEB_TABLE_COLUMNS,
  fileNameOf,
  hasSidecarLrc,
  type WebTableColumnKey,
} from "./columns";

/** A column key, or the workspace's leading track-number column. */
export type WebTableSortKey = WebTableColumnKey | "trackNumber";

export interface WebTableSort {
  key: WebTableSortKey;
  ascending: boolean;
}

/** Text each column must contain; a column with no entry (or a blank one) is not filtered. */
export type ColumnFilters = Partial<Record<WebTableColumnKey, string>>;

/** A width in px that replaces a column's share of the reference; absent keeps the share. */
export type ResizableColumnKey = WebTableColumnKey | "trackNumber" | "time";
export type ColumnWidths = Partial<Record<ResizableColumnKey, number>>;

export interface TableView {
  sort: WebTableSort;
  filters: ColumnFilters;
  widths: ColumnWidths;
}

export const MIN_COLUMN_WIDTH = 48;
export const COLUMN_WIDTHS_KEY = "soundrobe.web.workspace.columnWidths";

const RESIZABLE: readonly string[] = [...WEB_TABLE_COLUMNS.map((column) => column.key), "trackNumber", "time"];

/** The text a column shows for a track, which sort orders and filters match. */
export function columnText(
  key: WebTableColumnKey,
  track: TrackData,
  names: ReadonlySet<string> | undefined,
): string {
  switch (key) {
    case "fileName":
      return fileNameOf(track.path);
    case "title":
      return track.title ?? "";
    case "artists":
      return track.artists.join(", ") || track.artist || "";
    case "albums":
      return track.album ?? "";
    case "albumArtist":
      return track.albumArtist ?? track.albumArtists.join(", ");
    case "lyrics":
      return track.lyrics ? "Yes" : "No";
    case "lrc":
      return names && hasSidecarLrc(track.path, names) ? "Yes" : "No";
    case "year":
      return track.year ?? "";
    case "genres":
      return track.genre ?? "";
    default:
      return "";
  }
}

const parentOf = (path: string) => path.replace(/[\\/][^\\/]*$/, "");

const byTrackNumber = (a: TrackData, b: TrackData) =>
  // Albums are year-prefixed folders, so the folder path keeps albums in order and discs grouped.
  parentOf(a.path).localeCompare(parentOf(b.path), undefined, { numeric: true }) ||
  (a.discNumber ?? 1) - (b.discNumber ?? 1) ||
  (a.trackNumber ?? 0) - (b.trackNumber ?? 0) ||
  fileNameOf(a.path).localeCompare(fileNameOf(b.path), undefined, { numeric: true });

/**
 * The rows that pass every column filter, in the view's order.
 *
 * `titleInFileName` is for a table whose file-name cell also shows the title
 * (the workspace without a Title column), so that filtering it matches both.
 */
export function arrangeTracks(
  tracks: readonly TrackData[],
  { sort, filters }: Pick<TableView, "sort" | "filters">,
  names: ReadonlySet<string> | undefined,
  { titleInFileName = false }: { titleInFileName?: boolean } = {},
): TrackData[] {
  const shownText = (key: WebTableColumnKey, track: TrackData) =>
    key === "fileName" && titleInFileName
      ? `${columnText(key, track, names)} ${track.title ?? ""}`
      : columnText(key, track, names);
  const active = Object.entries(filters)
    .map(([key, text]) => [key as WebTableColumnKey, (text ?? "").trim().toLowerCase()] as const)
    .filter(([, text]) => text.length > 0);
  const kept = active.length === 0
    ? [...tracks]
    : tracks.filter((track) =>
        active.every(([key, text]) => shownText(key, track).toLowerCase().includes(text)),
      );

  const direction = sort.ascending ? 1 : -1;
  const key = sort.key;
  if (key === "trackNumber") return kept.sort((a, b) => byTrackNumber(a, b) * direction);
  return kept.sort(
    (a, b) =>
      columnText(key, a, names).localeCompare(columnText(key, b, names), undefined, { numeric: true }) * direction,
  );
}

/**
 * One px width per column, in the order given. `#`, Time and dragged columns
 * keep their width; the rest share the pane in the reference's proportions, and
 * never fall below the reference widths (`available` 0 is a pane not yet measured).
 */
export function columnPixels(
  columns: readonly { key: ResizableColumnKey; width: number }[],
  widths: ColumnWidths,
  available: number,
): number[] {
  const fixedOf = ({ key, width }: (typeof columns)[number]) =>
    widths[key] ?? (key === "trackNumber" || key === "time" ? width : undefined);
  let fixed = 0;
  let shared = 0;
  for (const column of columns) {
    const own = fixedOf(column);
    if (own === undefined) shared += column.width;
    else fixed += own;
  }
  const spare = Math.max(available, fixed + shared) - fixed;
  return columns.map((column) => fixedOf(column) ?? (spare * column.width) / shared);
}

/** Saved widths that are still usable; anything else falls back to the reference share. */
export function parseColumnWidths(raw: string | null): ColumnWidths {
  if (!raw) return {};
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
    const widths: ColumnWidths = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (RESIZABLE.includes(key) && typeof value === "number" && Number.isFinite(value) && value >= MIN_COLUMN_WIDTH) {
        widths[key as ResizableColumnKey] = value;
      }
    }
    return widths;
  } catch {
    return {};
  }
}

function clampWidths(widths: ColumnWidths): ColumnWidths {
  return Object.fromEntries(
    Object.entries(widths).map(([key, value]) => [key, Math.max(MIN_COLUMN_WIDTH, Math.round(value ?? 0))]),
  );
}

function loadWidths(): ColumnWidths {
  try {
    return parseColumnWidths(window.localStorage.getItem(COLUMN_WIDTHS_KEY));
  } catch {
    return {};
  }
}

/** Sort, filters and widths for one table; widths are saved, the rest are not. */
export function useTableView() {
  const [sort, setSort] = React.useState<WebTableSort>({ key: "trackNumber", ascending: true });
  const [filters, setFilters] = React.useState<ColumnFilters>({});
  const [widths, setWidthsState] = React.useState<ColumnWidths>(loadWidths);

  const setWidths = React.useCallback((next: ColumnWidths) => {
    const clamped = clampWidths(next);
    setWidthsState(clamped);
    try {
      window.localStorage.setItem(COLUMN_WIDTHS_KEY, JSON.stringify(clamped));
    } catch {
      /* widths are a convenience; the session still applies them */
    }
  }, []);

  const view = React.useMemo<TableView>(() => ({ sort, filters, widths }), [sort, filters, widths]);
  return { view, setSort, setFilters, setWidths };
}
