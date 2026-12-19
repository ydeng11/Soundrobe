/**
 * The confirmation every "Delete…" action asks before moving something to the
 * library trash. Deleting is recoverable only until the retention period in
 * Settings runs out, so the prompt says what moves and when it is gone for good.
 */

export function confirmTrash(subject: string): boolean {
  return window.confirm(
    `Move ${subject} to the library trash folder?\n\n` +
      "It is removed for good after the number of days set under Settings → System → " +
      "Keep deleted items for (days).",
  );
}

export function trackSubject(paths: readonly string[], nameOf: (path: string) => string): string {
  return paths.length === 1 ? `“${nameOf(paths[0])}”` : `${paths.length} tracks`;
}

/** True when `path` is `folder` itself or sits inside it. */
export function isWithin(path: string, folder: string): boolean {
  return path === folder || path.startsWith(folder.endsWith("/") ? folder : `${folder}/`);
}
