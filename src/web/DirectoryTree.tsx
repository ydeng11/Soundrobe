/**
 * Artist tree for the browser workspace.
 *
 * A library's folders are artists and an artist's folders are albums, so the
 * tree has exactly those two levels and no row for the library itself. Folders
 * inside an album (`Covers`, `CD1`, `Artwork`) are never listed: they are not
 * albums. Selecting an artist lists all of that artist's tracks; selecting an
 * album lists the album's. An album can be dragged onto another artist, and an
 * artist can be added from the title row.
 */

import React from "react";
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
  /** Creates an artist folder; a rejection is shown by the name field. */
  onAddArtist?: (name: string) => Promise<void>;
  /** Holds back adding while the workspace is loading. */
  addDisabled?: boolean;
  /** An album was dropped on another artist. Absent, rows cannot be dragged. */
  onMoveAlbum?: (album: DirEntry, artist: DirEntry) => void;
  /** Shown between the title and the rows. */
  children?: React.ReactNode;
}

/** Marks a drag as one of the tree's albums, so files and text are ignored. */
const ALBUM_DRAG = "application/x-soundrobe-album";

/** The "Artists" title row, with the inline form that adds one. */
function TreeTitle({ onAdd, disabled }: { onAdd?: (name: string) => Promise<void>; disabled?: boolean }) {
  const [open, setOpen] = React.useState(false);
  const [name, setName] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [failure, setFailure] = React.useState<string | null>(null);
  const button = React.useRef<HTMLButtonElement>(null);
  const field = React.useRef<HTMLInputElement>(null);
  const blocked = busy || disabled || !name.trim();

  const close = () => {
    setOpen(false);
    setName("");
    setFailure(null);
  };
  const cancel = () => {
    if (busy) return;
    close();
    button.current?.focus();
  };
  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!onAdd || blocked) return;
    setBusy(true);
    setFailure(null);
    try {
      await onAdd(name);
      close();
    } catch (reason) {
      setFailure(reason instanceof Error ? reason.message : String(reason));
      field.current?.focus();
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <div className="sr-tree__head">
        <h2 className="sr-tree__title">Artists</h2>
        {onAdd && (
          <button ref={button} type="button" className="sr-btn" aria-expanded={open} onClick={() => setOpen(true)}>
            Add artist
          </button>
        )}
      </div>
      {open && (
        <form
          className="sr-tree__add"
          onSubmit={(event) => void submit(event)}
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              cancel();
            }
          }}
        >
          <label className="sr-field sr-field--stacked">
            <span className="sr-field__label">Artist name</span>
            <input
              ref={field}
              autoFocus
              className="sr-input"
              value={name}
              readOnly={busy}
              onChange={(event) => setName(event.target.value)}
            />
          </label>
          {failure && <p className="sr-tree__add-error" role="alert">{failure}</p>}
          <div className="sr-tree__add-actions">
            <button type="submit" className="sr-btn sr-btn--primary" disabled={blocked}>Add</button>
            <button type="button" className="sr-btn" disabled={busy} onClick={cancel}>Cancel</button>
          </div>
        </form>
      )}
    </>
  );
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
  onAddArtist,
  addDisabled,
  onMoveAlbum,
  children,
}: DirectoryTreeProps) {
  const [dragged, setDragged] = React.useState<DirEntry | null>(null);
  const [dropPath, setDropPath] = React.useState<string | null>(null);
  const endDrag = () => {
    setDragged(null);
    setDropPath(null);
  };
  /** Whether this drag is an album that `artist` does not already hold. */
  const accepts = (event: React.DragEvent, artist: DirEntry) =>
    Boolean(
      onMoveAlbum && dragged && event.dataTransfer.types.includes(ALBUM_DRAG)
        && !childrenByPath[artist.path]?.some((album) => album.path === dragged.path),
    );

  /** Runs on enter as well as over: entering a row resets the browser's answer to "no drop". */
  const offerDrop = (event: React.DragEvent, artist: DirEntry) => {
    if (!accepts(event, artist)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
    setDropPath(artist.path);
  };

  const shown = (entries: DirEntry[] | undefined) =>
    (entries ?? []).filter((entry) => !visiblePaths || visiblePaths.has(entry.path));

  const row = (entry: DirEntry, depth: 0 | 1, hasAlbums: boolean, isExpanded: boolean) => {
    const isActive = activePath === entry.path;
    const needsReview = reviewPaths ? isNeedsReview(reviewPaths, entry.path) : false;
    return (
      <div
        key={entry.path}
        style={{ paddingLeft: depth * 12 }}
        draggable={depth === 1 && onMoveAlbum ? true : undefined}
        onDragStart={depth === 1 ? (event) => {
          event.dataTransfer.setData(ALBUM_DRAG, entry.path);
          event.dataTransfer.effectAllowed = "move";
          setDragged(entry);
        } : undefined}
        onDragEnd={depth === 1 ? endDrag : undefined}
      >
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
      <TreeTitle key={rootPath} onAdd={onAddArtist} disabled={addDisabled} />
      {children}
      {shown(childrenByPath[rootPath]).map((artist) => {
        const albums = shown(childrenByPath[artist.path]);
        const isExpanded = expanded.has(artist.path);
        return (
          <div
            key={artist.path}
            className={`sr-tree__group${dropPath === artist.path ? " is-drop-target" : ""}`}
            onDragEnter={(event) => offerDrop(event, artist)}
            onDragOver={(event) => offerDrop(event, artist)}
            onDragLeave={(event) => {
              if (event.currentTarget.contains(event.relatedTarget as Node | null)) return;
              setDropPath((current) => (current === artist.path ? null : current));
            }}
            onDrop={(event) => {
              if (!accepts(event, artist)) return;
              event.preventDefault();
              onMoveAlbum?.(dragged!, artist);
              endDrag();
            }}
          >
            {row(artist, 0, albums.length > 0, isExpanded)}
            {isExpanded && albums.map((album) => row(album, 1, false, false))}
          </div>
        );
      })}
    </div>
  );
}
