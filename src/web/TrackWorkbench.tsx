/**
 * The track table with its tag editor: what the workspace and the Monitoring
 * album dialog both show for a set of tracks.
 *
 * It owns what the two must do the same: the table with its header filters,
 * sort and widths, the editor beside or under it, the row menu and More tags,
 * focus moving between table and editor, and stepping with Alt+Up/Down. The
 * caller owns what differs: which tracks, the selection, the drafts (so Save
 * state outlives the workbench) and what to show when there is nothing to list.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import { MoreTagsDialog, type MoreTagsDialogProps } from "./MoreTagsDialog";
import { RowMenu, type RowMenuItem } from "./RowMenu";
import { TagEditor } from "./TagEditor";
import { TrackTable } from "./TrackTable";
import { fileNameOf, type WebTableColumnKey } from "./columns";
import { clearFooter, revealRow, useMediaQuery, useWidth } from "./layout";
import type { TrackReview } from "./review";
import { SHARED_FIELDS, type KeyField } from "./tags";
import { arrangeTracks, useTableView } from "./trackTableView";
import type { LibraryPlaces, TagDraftState } from "./useTagDrafts";

/** From this pane width the editor sits beside the table instead of under it. */
const SIDE_EDITOR_FROM = 1100;
/** In a short window it does so already from this width, narrower: stacked, it left the table a row or none. */
const COMPACT_SIDE_FROM = 940;

type FocusTarget = { kind: "row"; path: string } | { kind: "field"; field?: KeyField };

interface RowMenuState {
  x: number;
  y: number;
  /** The row the menu opened on; Escape returns focus there. */
  path: string;
  /** The tracks the menu acts on: the selection, or just this row. */
  paths: string[];
}

export interface TrackWorkbenchProps {
  api: MoreTagsDialogProps["api"];
  /** The tracks to list, after the caller's own filters; the header's filters and sort apply here. */
  tracks: TrackData[];
  /** Tracks whose values the editor offers as suggestions, usually the open album. */
  suggestionTracks: TrackData[];
  directoryNames: ReadonlySet<string> | undefined;
  coverDataUrl: string | null;
  visibleColumns: readonly WebTableColumnKey[];
  selectedPaths: string[];
  onSelectionChange: (paths: string[]) => void;
  drafts: TagDraftState;
  /** Tracks in an album under review, by path: their table cells and editor fields are highlighted. */
  reviews?: ReadonlyMap<string, TrackReview>;
  /** Tracks as written back by More tags, for the caller to merge into its own list. */
  onWritten: (updated: TrackData[]) => void;
  /** Items added to the row menu after More tags…; the menu closes first. */
  menuExtras?: readonly RowMenuItem[];
  /** Adds "Delete N tracks…" to the row menu; called with the tracks the menu acts on and how many a filter hides. */
  onDeleteTracks?: (paths: string[], hidden: number) => void;
  /** Shown in place of the table when there is nothing to list. */
  empty?: React.ReactNode;
  /** False hides the editor, leaving the table the whole width. */
  editorVisible?: boolean;
  /** Bumped to bring the first row into view, after the caller opened a folder on a phone. */
  firstRowRequest?: number;
  /** Where the library's folders begin, so the editor can name unsaved files by album. */
  library?: LibraryPlaces;
  /** Opens a folder with unsaved files and selects them. */
  onOpenDrafts?: (folder: string, paths: string[]) => Promise<void>;
}

export function TrackWorkbench({
  api,
  tracks,
  suggestionTracks,
  directoryNames,
  coverDataUrl,
  visibleColumns,
  selectedPaths,
  onSelectionChange,
  drafts,
  reviews,
  onWritten,
  menuExtras = [],
  onDeleteTracks,
  empty,
  editorVisible = true,
  firstRowRequest = 0,
  library,
  onOpenDrafts,
}: TrackWorkbenchProps) {
  const { view, setSort, setFilters, setWidths } = useTableView();
  const [menu, setMenu] = React.useState<RowMenuState | null>(null);
  const [moreTags, setMoreTags] = React.useState<{ paths: string[]; focusField?: string } | null>(null);
  const [workWidth, workRef] = useWidth();
  const workElement = React.useRef<HTMLDivElement | null>(null);
  const attachWork = React.useCallback((element: HTMLDivElement | null) => {
    workElement.current = element;
    workRef(element);
  }, [workRef]);
  const narrow = useMediaQuery("(max-width: 900px)");
  const shortWindow = useMediaQuery("(max-height: 820px)");
  const compact = shortWindow && workWidth >= COMPACT_SIDE_FROM && workWidth < SIDE_EDITOR_FROM;
  const side = editorVisible && (compact || workWidth >= SIDE_EDITOR_FROM);
  const inspectorRef = React.useRef<HTMLElement>(null);
  /** The row to bring into view once the next render has placed it. */
  const rowToReveal = React.useRef<string | null>(null);
  const pendingFocus = React.useRef<FocusTarget | null>(null);
  /** Re-renders so a queued focus target is applied even when nothing else changed. */
  const [, setFocusTick] = React.useState(0);
  const focusLater = (target: FocusTarget) => {
    pendingFocus.current = target;
    setFocusTick((tick) => tick + 1);
  };

  const displayedTracks = React.useMemo(
    () => arrangeTracks(tracks, view, directoryNames, { titleInFileName: !visibleColumns.includes("title") }),
    [tracks, view, directoryNames, visibleColumns],
  );
  const filtersActive = Object.values(view.filters).some((text) => text?.trim());
  const selectedTrackPath = selectedPaths.length > 0 ? selectedPaths[selectedPaths.length - 1] : null;
  const editorTracks = selectedPaths
    .map((path) => suggestionTracks.find((track) => track.path === path))
    .filter((track): track is TrackData => Boolean(track));
  // The folder filter, Needs attention and the column filters can each take a selected row off screen.
  const shownPaths = new Set(displayedTracks.map((track) => track.path));
  const hiddenAmong = (paths: readonly string[]) => paths.filter((path) => !shownPaths.has(path)).length;

  const rowElement = (path: string) =>
    [...(workElement.current?.querySelectorAll<HTMLElement>("tr[data-row-path]") ?? [])]
      .find((row) => row.dataset.rowPath === path);
  // Above 900px a click does not scroll, so the second click of a double-click lands on the same row.
  const clickTrack = (path: string) => {
    if (narrow) rowToReveal.current = path;
    onSelectionChange([path]);
  };

  React.useLayoutEffect(() => {
    const target = pendingFocus.current;
    if (!target) return;
    pendingFocus.current = null;
    if (target.kind === "row") {
      rowElement(target.path)?.focus();
      return;
    }
    const field = target.field ?? (editorTracks.length > 1 ? SHARED_FIELDS[0] : "title");
    const element = workElement.current?.querySelector<HTMLElement>(`.sr-tags [data-field="${field}"]`);
    // Focus first: it scrolls the field into view, and select() would take the focus without scrolling.
    element?.focus();
    if (element instanceof HTMLInputElement) element.select();
    const footer = inspectorRef.current?.querySelector(".sr-tags__foot");
    if (element && footer) clearFooter(element, footer);
  });

  React.useLayoutEffect(() => {
    if (firstRowRequest > 0) rowToReveal.current = displayedTracks[0]?.path ?? null;
  }, [firstRowRequest]);

  // After the focus above, whose own scrolling knows nothing of the editor over the table.
  React.useLayoutEffect(() => {
    const path = rowToReveal.current;
    if (!path) return;
    rowToReveal.current = null;
    const row = rowElement(path);
    if (row) revealRow(row, inspectorRef.current);
  });

  // The footer count that was pressed goes away, so focus follows the files to their first row.
  const showDrafts = async (paths: string[], folder: string | null) => {
    if (folder === null) onSelectionChange(paths);
    else await onOpenDrafts?.(folder, paths);
    rowToReveal.current = paths[0];
    focusLater({ kind: "row", path: paths[0] });
  };
  // The pressed button goes away with the hidden rows, so focus moves to a row that stayed.
  const deselectHidden = () => {
    const kept = editorTracks.map((track) => track.path).filter((path) => shownPaths.has(path));
    onSelectionChange(kept);
    const next = kept[0] ?? displayedTracks[0]?.path;
    if (!next) return;
    rowToReveal.current = next;
    focusLater({ kind: "row", path: next });
  };
  const openMenu = (path: string, x: number, y: number) => {
    const inSelection = selectedPaths.includes(path);
    if (!inSelection) onSelectionChange([path]);
    setMenu({ path, paths: inSelection ? selectedPaths : [path], x, y });
  };
  const closeMenu = (returnFocus: boolean) => {
    if (returnFocus && menu) focusLater({ kind: "row", path: menu.path });
    setMenu(null);
  };
  const openMoreTags = (paths: string[], focusField?: string) => {
    setMenu(null);
    setMoreTags({ paths, focusField });
  };
  const closeMoreTags = () => {
    setMoreTags(null);
    if (selectedTrackPath) focusLater({ kind: "row", path: selectedTrackPath });
  };
  const step = (delta: 1 | -1) => {
    const index = displayedTracks.findIndex((track) => track.path === selectedTrackPath);
    const next = displayedTracks[index + delta];
    if (index < 0 || !next) return;
    rowToReveal.current = next.path;
    onSelectionChange([next.path]);
  };
  const stepIndex = displayedTracks.findIndex((track) => track.path === selectedTrackPath);

  const menuTrack = menu ? suggestionTracks.find((track) => track.path === menu.path) : undefined;
  const menuItems: RowMenuItem[] = [];
  if (menu && menuTrack) {
    const count = menu.paths.length;
    const hidden = hiddenAmong(menu.paths);
    const reach = `${count} track${count === 1 ? "" : "s"}${hidden > 0 ? `, ${hidden} hidden` : ""}`;
    menuItems.push({
      label: "More tags…",
      hint: reach,
      onSelect: () => openMoreTags(menu.paths),
    });
    for (const extra of menuExtras) {
      menuItems.push({ ...extra, onSelect: () => { closeMenu(true); extra.onSelect(); } });
    }
    const disc = menuTrack.discNumber ?? 1;
    const albumTracks = displayedTracks.filter((track) => track.album === menuTrack.album);
    const discPaths = albumTracks
      .filter((track) => (track.discNumber ?? 1) === disc)
      .map((track) => track.path);
    // Count the discs on screen: many files leave the disc total blank.
    const discCount = new Set(albumTracks.map((track) => track.discNumber ?? 1)).size;
    menuItems.push({
      label: discCount > 1 ? `Select all of disc ${disc}` : "Select all tracks",
      hint: String(discPaths.length),
      onSelect: () => {
        onSelectionChange(discPaths);
        closeMenu(true);
      },
    });
    if (onDeleteTracks) {
      menuItems.push({
        label: `Delete ${reach}…`,
        onSelect: () => {
          setMenu(null);
          onDeleteTracks(menu.paths, hidden);
        },
      });
    }
  }

  const nothingMatches = tracks.length > 0 && displayedTracks.length === 0 && filtersActive;
  // On a phone an editor with nothing selected only covers rows, unless its footer has something to say.
  const idle = narrow && editorTracks.length === 0;
  const footerWaits = drafts.saved !== null || Object.keys(drafts.drafts).length > 0;

  return (
    <>
      <div className={`sr-work${side ? " sr-work--side" : ""}${side && compact ? " sr-work--compact" : ""}`} ref={attachWork}>
        <div className="sr-work__table">
          {empty ?? (
            <>
              <TrackTable
                tracks={displayedTracks}
                workspace
                selectedPaths={selectedPaths}
                directoryNames={directoryNames}
                coverDataUrl={coverDataUrl}
                sort={view.sort}
                onSortChange={setSort}
                filters={view.filters}
                onFiltersChange={setFilters}
                widths={view.widths}
                onWidthsChange={setWidths}
                onSelectTrack={clickTrack}
                onSelectionChange={onSelectionChange}
                visibleColumns={visibleColumns}
                reviews={reviews}
                drafts={drafts.drafts}
                onOpenMenu={openMenu}
                onEdit={(field) => focusLater({ kind: "field", field })}
              />
              {/* The header stays, so the filter that hid every row can still be edited. */}
              {nothingMatches && (
                <div className="sr-empty" data-testid="workspace-empty">
                  <h3 className="sr-empty__title">No tracks match the column filters</h3>
                  <button type="button" className="sr-btn" onClick={() => setFilters({})}>Clear filters</button>
                </div>
              )}
            </>
          )}
        </div>
        <aside
          className={`sr-pane sr-inspector${idle ? " is-idle" : ""}`}
          ref={inspectorRef}
          hidden={!editorVisible || (idle && !footerWaits)}
          aria-label="Track editor"
        >
          <h2 className="sr-sr-only">Track editor</h2>
          <TagEditor
            tracks={editorTracks}
            suggestionTracks={suggestionTracks}
            drafts={drafts}
            reviews={reviews}
            hasLrc={editorTracks.length === 1 ? directoryNames?.has(
              `${fileNameOf(editorTracks[0].path).replace(/\.[^.]+$/, "")}.lrc`.toLowerCase(),
            ) : undefined}
            onMoreTags={(focusField) => openMoreTags(editorTracks.map((track) => track.path), focusField)}
            onStep={step}
            canStep={{ prev: stepIndex > 0, next: stepIndex >= 0 && stepIndex < displayedTracks.length - 1 }}
            onReturnToTable={() => selectedTrackPath && focusLater({ kind: "row", path: selectedTrackPath })}
            library={library}
            onShowDrafts={(paths, folder) => void showDrafts(paths, folder)}
            hiddenCount={hiddenAmong(editorTracks.map((track) => track.path))}
            onDeselectHidden={deselectHidden}
          />
        </aside>
      </div>

      {menu && menuTrack && (
        <RowMenu
          x={menu.x}
          y={menu.y}
          label={`Actions for ${menu.paths.length} track${menu.paths.length === 1 ? "" : "s"}`}
          items={menuItems}
          onClose={closeMenu}
        />
      )}
      {moreTags && (
        <MoreTagsDialog
          api={api}
          tracks={moreTags.paths
            .map((path) => suggestionTracks.find((track) => track.path === path))
            .filter((track): track is TrackData => Boolean(track))}
          focusField={moreTags.focusField}
          hiddenCount={hiddenAmong(moreTags.paths)}
          onClose={closeMoreTags}
          onWritten={onWritten}
          onApplied={(updated) => {
            onWritten(updated);
            drafts.noteSaved([...new Set(updated.map((track) => track.path))]);
            closeMoreTags();
          }}
        />
      )}
    </>
  );
}
