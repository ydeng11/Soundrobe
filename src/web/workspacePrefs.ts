/**
 * Browser-side presentation preferences for the track table and its editor.
 *
 * They are presentation only, so they live in this browser, not the service,
 * and the workspace and the album edit dialog read the same ones.
 */

import { WEB_TABLE_COLUMNS, type WebTableColumnKey } from "./columns";

export const DETAILS_KEY = "soundrobe.web.workspace.details";
/** v2: the default became the key tag columns, which a v1 choice would otherwise hide. */
export const COLUMNS_KEY = "soundrobe.web.workspace.columns.v2";
const DEFAULT_COLUMNS: WebTableColumnKey[] = ["fileName", "artists", "albums", "albumArtist", "year", "genres"];
const ALL_COLUMNS: WebTableColumnKey[] = WEB_TABLE_COLUMNS.map((column) => column.key);

export function loadVisibleColumns(): WebTableColumnKey[] {
  try {
    const raw = window.localStorage.getItem(COLUMNS_KEY);
    if (!raw) return DEFAULT_COLUMNS;
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return DEFAULT_COLUMNS;
    const known = parsed.filter(
      (key): key is WebTableColumnKey => ALL_COLUMNS.includes(key as WebTableColumnKey),
    );
    // The file name identifies the row, so it is never dropped.
    return known.includes("fileName") ? known : ["fileName", ...known];
  } catch {
    return DEFAULT_COLUMNS;
  }
}

export function loadDetailsVisible(): boolean {
  try {
    return window.localStorage.getItem(DETAILS_KEY) !== "false";
  } catch {
    return true;
  }
}
