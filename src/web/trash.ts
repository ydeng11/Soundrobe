/**
 * The confirmation every "Delete…" action asks before moving something to the
 * library trash. Deleting is recoverable only until the retention period in
 * Settings runs out, so the prompt says what moves and when it is gone for good.
 */

export function confirmTrash(subject: string, note?: string): boolean {
  return window.confirm(
    `Move ${subject} to the library trash folder?\n\n` +
      (note ? `${note}\n\n` : "") +
      "It is removed for good after the number of days set under Settings → System → " +
      "Keep deleted items for (days).",
  );
}

/** What the prompt adds when `count` of the files are not on screen. */
export function hiddenNote(count: number): string | undefined {
  if (count === 0) return undefined;
  return `${count} of them ${count === 1 ? "is" : "are"} hidden by a filter.`;
}

/** What the prompt adds when deleting would also drop unsaved edits of `count` files. */
export function unsavedNote(count: number, oneFile: boolean): string | undefined {
  if (count === 0) return undefined;
  if (oneFile) return "This file has unsaved changes, which will be discarded.";
  return `${count} of these files ${count === 1 ? "has" : "have"} unsaved changes, which will be discarded.`;
}

export function trackSubject(paths: readonly string[], nameOf: (path: string) => string): string {
  return paths.length === 1 ? `“${nameOf(paths[0])}”` : `${paths.length} tracks`;
}

/** True when `path` is `folder` itself or sits inside it. */
export function isWithin(path: string, folder: string): boolean {
  return path === folder || path.startsWith(folder.endsWith("/") ? folder : `${folder}/`);
}
