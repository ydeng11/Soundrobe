/**
 * Artist tree for the browser workspace.
 *
 * A library's folders are artists and an artist's folders are albums, so the
 * tree has exactly those two levels and no row for the library itself. Folders
 * inside an album (`Covers`, `CD1`, `Artwork`) are never listed: they are not
 * albums. Selecting an artist lists all of that artist's tracks; selecting an
 * album lists the album's.
 */

import type { DirEntry } from "../shared/desktop-api";
import { isNeedsReview } from "./review";

export interface DirectoryTreeProps {
  /** The mounted library; its child folders are the artists. */
  rootPath: string;
  activePath: string | null;
  expanded: ReadonlySet<string>;
  childrenByPath: Readonly<Record<string, DirEntry[] | undefined>>;
  /** Albums background tagging left needing review, already normalized. */
  reviewPaths?: ReadonlySet<string>;
  visiblePaths?: ReadonlySet<string>;
  onToggle?: (path: string) => void;
  onNavigate: (path: string) => void;
  /** Asks for the row menu: right-click, Shift+F10 or ContextMenu on a row. */
  onOpenMenu?: (entry: DirEntry, kind: "artist" | "album", x: number, y: number) => void;
}

export function DirectoryTree({
  rootPath,
  activePath,
  expanded,
  childrenByPath,
  reviewPaths,
  visiblePaths,
  onToggle,
  onNavigate,
  onOpenMenu,
}: DirectoryTreeProps) {
  const shown = (entries: DirEntry[] | undefined) =>
    (entries ?? []).filter((entry) => !visiblePaths || visiblePaths.has(entry.path));

  const row = (entry: DirEntry, depth: 0 | 1, hasAlbums: boolean, isExpanded: boolean) => {
    const isActive = activePath === entry.path;
    const needsReview = reviewPaths ? isNeedsReview(reviewPaths, entry.path) : false;
    return (
      <div key={entry.path} style={{ paddingLeft: depth * 12 }}>
        <button
          type="button"
          className={`sr-tree__node ${isActive ? "is-active" : ""}`}
          aria-expanded={hasAlbums && onToggle ? isExpanded : undefined}
          aria-current={isActive ? "true" : undefined}
          aria-haspopup={onOpenMenu ? "menu" : undefined}
          data-tree-path={entry.path}
          onContextMenu={onOpenMenu ? (event) => {
            event.preventDefault();
            onOpenMenu(entry, depth === 0 ? "artist" : "album", event.clientX, event.clientY);
          } : undefined}
          onKeyDown={onOpenMenu ? (event) => {
            if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) {
              event.preventDefault();
              const box = event.currentTarget.getBoundingClientRect();
              onOpenMenu(entry, depth === 0 ? "artist" : "album", box.left + 24, box.bottom);
            }
          } : undefined}
          onClick={() => {
            onNavigate(entry.path);
            if (depth === 0) onToggle?.(entry.path);
          }}
        >
          <span aria-hidden="true" className="sr-tree__twisty">
            {hasAlbums ? (isExpanded ? "▾" : "▸") : "·"}
          </span>
          <span className="sr-tree__label">{entry.name}</span>
          {needsReview && (
            <span
              className="sr-badge sr-badge--warning"
              data-testid={`tree-review-${entry.path}`}
              title="Background tagging left this album needing review"
            >
              Review
            </span>
          )}
        </button>
      </div>
    );
  };

  return (
    <div className="sr-tree" data-testid="directory-tree">
      <h2 className="sr-tree__title">Artists</h2>
      {shown(childrenByPath[rootPath]).map((artist) => {
        const albums = shown(childrenByPath[artist.path]);
        const isExpanded = expanded.has(artist.path);
        return (
          <div key={artist.path}>
            {row(artist, 0, albums.length > 0, isExpanded)}
            {isExpanded && albums.map((album) => row(album, 1, false, false))}
          </div>
        );
      })}
    </div>
  );
}
