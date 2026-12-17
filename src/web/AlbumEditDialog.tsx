/**
 * Album-level tag editor opened from Monitoring.
 *
 * It reuses the workspace track table as its middle pane and the workspace tag
 * editor as its sidebar, so an operator fixes a release without leaving the
 * page that reported the problem. Every track starts selected, so album-level
 * fields edit at once; selecting fewer narrows the edit.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import { albumNameOf } from "./review";
import { fileNameOf } from "./columns";
import { ToolDrawer } from "./ToolDrawer";
import { TrackDetailEditor } from "./TrackDetailEditor";
import { TrackMetadataGrid } from "./TrackMetadataGrid";
import { TrackTable } from "./TrackTable";
import type { WebTableColumnKey } from "./columns";

export interface AlbumEditDialogProps {
  albumPath: string;
  /** Must be referentially stable: a new object re-reads the album. */
  api: Pick<
    Window["api"],
    "readDirectory" | "listDirectory" | "getCoverDataUrl" | "writeTracks" | "readExtraTags"
  >;
  onClose: () => void;
}

type AlbumLoad =
  | { kind: "loading" }
  | { kind: "failed"; reason: string }
  | { kind: "ready"; tracks: TrackData[]; names: ReadonlySet<string>; coverDataUrl: string | null };

type SaveState =
  | { kind: "idle" }
  | { kind: "saving" }
  | { kind: "saved" }
  | { kind: "failed"; reason: string };

const COLUMNS: readonly WebTableColumnKey[] = ["fileName", "title", "artists", "albums", "year", "genres"];

const errorText = (reason: unknown) => (reason instanceof Error ? reason.message : String(reason));

export function AlbumEditDialog({ albumPath, api, onClose }: AlbumEditDialogProps) {
  const [load, setLoad] = React.useState<AlbumLoad>({ kind: "loading" });
  const [selected, setSelected] = React.useState<string[]>([]);
  const [save, setSave] = React.useState<SaveState>({ kind: "idle" });
  const [metadataOpened, setMetadataOpened] = React.useState(false);
  const writeInFlight = React.useRef(false);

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

  const tracks = load.kind === "ready" ? load.tracks : [];
  const selectedTracks = tracks.filter((track) => selected.includes(track.path));

  const select = (paths: string[]) => {
    setSelected(paths);
    setSave({ kind: "idle" });
  };

  const apply = async (fields: Record<string, unknown>): Promise<boolean> => {
    if (writeInFlight.current || selectedTracks.length === 0) return false;
    writeInFlight.current = true;
    setSave({ kind: "saving" });
    try {
      const result = await api.writeTracks(selectedTracks.map((track) => ({ path: track.path, fields })));
      const written = new Map(result.tracks.map((track) => [track.path, track]));
      setLoad((current) =>
        current.kind === "ready"
          ? { ...current, tracks: current.tracks.map((track) => written.get(track.path) ?? track) }
          : current,
      );
      if (result.failures.length > 0) {
        setSave({
          kind: "failed",
          reason: result.failures.map((failure) => `${fileNameOf(failure.path)}: ${failure.error}`).join("; "),
        });
        return false;
      }
      setSave({ kind: "saved" });
      return true;
    } catch (reason) {
      setSave({ kind: "failed", reason: errorText(reason) });
      return false;
    } finally {
      writeInFlight.current = false;
    }
  };

  const hasLrc =
    load.kind === "ready" && selectedTracks.length === 1
      ? load.names.has(`${fileNameOf(selectedTracks[0].path).replace(/\.[^.]+$/, "")}.lrc`.toLowerCase())
      : false;

  return (
    <ToolDrawer
      title={`Edit tags — ${albumNameOf(albumPath)}`}
      busy={load.kind === "loading" || save.kind === "saving"}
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
              <button type="button" className="sr-btn" onClick={() => select(tracks.map((track) => track.path))}>
                Select all
              </button>
              <button type="button" className="sr-btn" onClick={() => select([])}>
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
                onSelectTrack={(path) => select([path])}
                onSelectionChange={select}
                visibleColumns={COLUMNS}
              />
            </div>
            <details
              className="sr-album-edit__metadata"
              onToggle={(event) => {
                if (event.currentTarget.open) setMetadataOpened(true);
              }}
            >
              <summary>All metadata</summary>
              {metadataOpened && (
                <TrackMetadataGrid
                  tracks={selectedTracks.length > 0 ? selectedTracks : tracks}
                  loadExtraTags={api.readExtraTags}
                />
              )}
            </details>
          </div>
          <aside className="sr-album-edit__editor" aria-label="Track editor">
            <TrackDetailEditor
              tracks={selectedTracks}
              coverDataUrl={load.coverDataUrl}
              hasLrc={hasLrc}
              inspector
              saving={save.kind === "saving"}
              saveResult={
                save.kind === "saved"
                  ? { state: "saved" }
                  : save.kind === "failed"
                    ? { state: "failed", reason: save.reason }
                    : undefined
              }
              onApply={apply}
            />
          </aside>
        </div>
      )}
    </ToolDrawer>
  );
}
