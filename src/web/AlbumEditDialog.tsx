/**
 * Album-level tag editor opened from Monitoring.
 *
 * It shows the same track table and tag editor as the workspace (the shared
 * `TrackWorkbench`), so an operator fixes a release without leaving the page
 * that reported the problem and works the way they do in the workspace: click a
 * row to edit just that track, Cmd-click or Shift-click for several, right-click
 * for More tags or to select the whole disc. Every track starts selected, so
 * album-level fields edit at once.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import { albumNameOf } from "./review";
import { ToolDrawer } from "./ToolDrawer";
import { TrackWorkbench } from "./TrackWorkbench";
import { useTagDrafts } from "./useTagDrafts";
import { loadVisibleColumns } from "./workspacePrefs";

export interface AlbumEditDialogProps {
  albumPath: string;
  /** Must be referentially stable: a new object re-reads the album. */
  api: Pick<
    Window["api"],
    | "readDirectory"
    | "listDirectory"
    | "getCoverDataUrl"
    | "writeTracks"
    | "checkFileExists"
    | "readExtraTags"
    | "writeExtraTagsBatch"
  >;
  onClose: () => void;
}

type AlbumLoad =
  | { kind: "loading" }
  | { kind: "failed"; reason: string }
  | { kind: "ready"; tracks: TrackData[]; names: ReadonlySet<string>; coverDataUrl: string | null };

const errorText = (reason: unknown) => (reason instanceof Error ? reason.message : String(reason));

export function AlbumEditDialog({ albumPath, api, onClose }: AlbumEditDialogProps) {
  const [load, setLoad] = React.useState<AlbumLoad>({ kind: "loading" });
  const [selected, setSelected] = React.useState<string[]>([]);
  const [visibleColumns] = React.useState(loadVisibleColumns);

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

  const mergeWritten = React.useCallback((updated: TrackData[]) => {
    if (updated.length === 0) return;
    const written = new Map(updated.map((track) => [track.path, track]));
    setLoad((current) =>
      current.kind === "ready"
        ? { ...current, tracks: current.tracks.map((track) => written.get(track.path) ?? track) }
        : current,
    );
  }, []);
  const drafts = useTagDrafts({ api, tracks, viewKey: selected.join("\n"), onWritten: mergeWritten });
  // Escape and the close button both land here; the drafts die with the dialog.
  const requestClose = () => {
    const unsaved = Object.keys(drafts.drafts).length;
    if (unsaved > 0 && !window.confirm(`Discard unsaved changes to ${unsaved} file${unsaved === 1 ? "" : "s"}?`)) return;
    onClose();
  };

  return (
    <ToolDrawer
      title={`Edit tags — ${albumNameOf(albumPath)}`}
      busy={load.kind === "loading" || drafts.saving}
      error={load.kind === "failed" ? load.reason : null}
      onClose={requestClose}
      testId="album-edit-dialog"
      size="full"
    >
      {load.kind === "loading" && (
        <p className="sr-banner sr-banner--loading" role="status">Loading album…</p>
      )}
      {load.kind === "ready" && (
        <div className="sr-album-edit">
          <TrackWorkbench
            api={api}
            tracks={tracks}
            suggestionTracks={tracks}
            directoryNames={load.names}
            coverDataUrl={load.coverDataUrl}
            visibleColumns={visibleColumns}
            selectedPaths={selected}
            onSelectionChange={setSelected}
            drafts={drafts}
            onWritten={mergeWritten}
          />
        </div>
      )}
    </ToolDrawer>
  );
}
