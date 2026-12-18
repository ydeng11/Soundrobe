/**
 * Album-level tag editor opened from Monitoring.
 *
 * It reuses the workspace track table as its middle pane and the workspace tag
 * editor as its sidebar, so an operator fixes a release without leaving the
 * page that reported the problem. Every track starts selected, so album-level
 * fields edit at once; selecting fewer narrows the edit. Every other tag is in
 * the More tags dialog, opened from the editor.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import { albumNameOf } from "./review";
import { fileNameOf } from "./columns";
import { MoreTagsDialog } from "./MoreTagsDialog";
import { TagEditor } from "./TagEditor";
import { ToolDrawer } from "./ToolDrawer";
import { TrackTable } from "./TrackTable";
import { useTagDrafts } from "./useTagDrafts";
import type { WebTableColumnKey } from "./columns";

export interface AlbumEditDialogProps {
  albumPath: string;
  /** Must be referentially stable: a new object re-reads the album. */
  api: Pick<
    Window["api"],
    | "readDirectory"
    | "listDirectory"
    | "getCoverDataUrl"
    | "writeTracks"
    | "readExtraTags"
    | "writeExtraTagsBatch"
  >;
  onClose: () => void;
}

type AlbumLoad =
  | { kind: "loading" }
  | { kind: "failed"; reason: string }
  | { kind: "ready"; tracks: TrackData[]; names: ReadonlySet<string>; coverDataUrl: string | null };

const COLUMNS: readonly WebTableColumnKey[] = ["fileName", "title", "artists", "albums", "year", "genres"];

const errorText = (reason: unknown) => (reason instanceof Error ? reason.message : String(reason));

export function AlbumEditDialog({ albumPath, api, onClose }: AlbumEditDialogProps) {
  const [load, setLoad] = React.useState<AlbumLoad>({ kind: "loading" });
  const [selected, setSelected] = React.useState<string[]>([]);
  const [moreTags, setMoreTags] = React.useState<{ paths: string[]; focusField?: string } | null>(null);

  React.useEffect(() => {
    let active = true;
    setLoad({ kind: "loading" });
    void (async () => {
      try {
        const [data, entries] = await Promise.all([
          api.readDirectory(albumPath),
          api.listDirectory(albumPath),
        ]);
        const coverDataUrl = await api.getCoverDataUrl(albumPath, undefined).catch(() => null);
        if (!active) return;
        const tracks = data.tracks ?? [];
        setSelected(tracks.map((track) => track.path));
        setLoad({
          kind: "ready",
          tracks,
          names: new Set(entries.filter((entry) => !entry.isDirectory).map((entry) => entry.name.toLowerCase())),
          coverDataUrl,
        });
      } catch (reason) {
        if (active) setLoad({ kind: "failed", reason: errorText(reason) });
      }
    })();
    return () => {
      active = false;
    };
  }, [albumPath, api]);

  const tracks = React.useMemo(() => (load.kind === "ready" ? load.tracks : []), [load]);
  const selectedTracks = tracks.filter((track) => selected.includes(track.path));

  const mergeWritten = React.useCallback((updated: TrackData[]) => {
    if (updated.length === 0) return;
    const written = new Map(updated.map((track) => [track.path, track]));
    setLoad((current) =>
      current.kind === "ready"
        ? { ...current, tracks: current.tracks.map((track) => written.get(track.path) ?? track) }
        : current,
    );
  }, []);
  const drafts = useTagDrafts({ api, tracks, onWritten: mergeWritten });

  const hasLrc =
    load.kind === "ready" && selectedTracks.length === 1
      ? load.names.has(`${fileNameOf(selectedTracks[0].path).replace(/\.[^.]+$/, "")}.lrc`.toLowerCase())
      : undefined;

  return (
    <ToolDrawer
      title={`Edit tags — ${albumNameOf(albumPath)}`}
      busy={load.kind === "loading" || drafts.saving}
      error={load.kind === "failed" ? load.reason : null}
      onClose={onClose}
      testId="album-edit-dialog"
      size="full"
    >
      {load.kind === "loading" && (
        <p className="sr-banner sr-banner--loading" role="status">Loading album…</p>
      )}
      {load.kind === "ready" && (
        <div className="sr-album-edit">
          <div className="sr-album-edit__main">
            <div className="sr-toolbar">
              <button type="button" className="sr-btn" onClick={() => setSelected(tracks.map((track) => track.path))}>
                Select all
              </button>
              <button type="button" className="sr-btn" onClick={() => setSelected([])}>
                Select none
              </button>
              <span className="sr-field__static">
                {selectedTracks.length} of {tracks.length} selected
              </span>
            </div>
            <div className="sr-album-edit__table">
              <TrackTable
                tracks={tracks}
                selectedPaths={selected}
                directoryNames={load.names}
                coverDataUrl={load.coverDataUrl}
                onSelectTrack={(path) => setSelected([path])}
                onSelectionChange={setSelected}
                visibleColumns={COLUMNS}
              />
            </div>
          </div>
          <aside className="sr-album-edit__editor" aria-label="Track editor">
            <TagEditor
              tracks={selectedTracks}
              suggestionTracks={tracks}
              drafts={drafts}
              hasLrc={hasLrc}
              onMoreTags={(focusField) => setMoreTags({ paths: selectedTracks.map((track) => track.path), focusField })}
            />
          </aside>
        </div>
      )}
      {moreTags && (
        <MoreTagsDialog
          api={api}
          tracks={moreTags.paths
            .map((path) => tracks.find((track) => track.path === path))
            .filter((track): track is TrackData => Boolean(track))}
          focusField={moreTags.focusField}
          onClose={() => setMoreTags(null)}
          onWritten={mergeWritten}
          onApplied={(updated) => {
            mergeWritten(updated);
            drafts.noteSaved([...new Set(updated.map((track) => track.path))]);
            setMoreTags(null);
          }}
        />
      )}
    </ToolDrawer>
  );
}
