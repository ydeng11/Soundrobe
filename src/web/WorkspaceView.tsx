/**
 * Browser tagging workspace.
 *
 * The library, track list, and track inspector form the browser workspace.
 */

import React from "react";
import type { DirEntry, DirectoryData, LibraryRoot, TrackData } from "../shared/desktop-api";
import {
  createArtistFolder,
  deleteToTrash,
  listMonitoringReleases,
  loadMonitoringReleaseEvidence,
  markMonitoringReleaseReviewed,
  moveAlbumToArtist,
  type AutoTagEvidence,
  type MonitoredRelease,
} from "../shared/web-adapter";
import { DirectoryTree } from "./DirectoryTree";
import { ReleaseReviewDetails, evidenceLines } from "./ReleaseReview";
import { RowMenu, type RowMenuItem } from "./RowMenu";
import { confirmTrash, hiddenNote, isWithin, trackSubject, unsavedNote } from "./trash";
import { TrackTools } from "./TrackTools";
import { TrackWorkbench } from "./TrackWorkbench";
import { WorkspaceSettingsDrawer } from "./WorkspaceSettingsDrawer";
import { fileNameOf, type WebTableColumnKey } from "./columns";
import {
  albumNameOf,
  normalizeAlbumPath,
  reviewDetailOf,
  reviewFieldsOf,
  reviewReleasesByPath,
  trackReviews,
} from "./review";
import { FIELD_LABEL, listWords, missingFields, REQUIRED_FIELDS, REQUIRED_NAME, type KeyField } from "./tags";
import { useTagDrafts } from "./useTagDrafts";
import { COLUMNS_KEY, DETAILS_KEY, loadDetailsVisible, loadVisibleColumns } from "./workspacePrefs";

const defaultMarkReviewed = (path: string) => markMonitoringReleaseReviewed(path);
const defaultLoadEvidence = (path: string) => loadMonitoringReleaseEvidence(path);
const defaultDeletePaths = (paths: string[]) => deleteToTrash(paths);
const defaultCreateArtist = (libraryPath: string, name: string) => createArtistFolder(libraryPath, name);
const defaultMoveAlbum = (albumPath: string, artistPath: string) => moveAlbumToArtist(albumPath, artistPath);

async function readDirectoryDescendants(
  api: Window["api"],
  entries: readonly DirEntry[],
): Promise<DirectoryData[]> {
  const groups = await Promise.all(
    entries.map(async (entry) => {
      try {
        const data = await api.readDirectory(entry.path);
        return [data, ...(await readDirectoryDescendants(api, data.subdirs ?? []))];
      } catch {
        return [];
      }
    }),
  );
  return groups.flat();
}

function commonTrackValue(
  tracks: TrackData[],
  read: (track: TrackData) => string | null,
): string | null {
  const values = new Set(
    tracks.map((track) => read(track)?.trim() ?? "").filter((value) => value.length > 0),
  );
  return values.size === 1 ? [...values][0] ?? null : null;
}

function folderBrowserStartsOpen(): boolean {
  return window.matchMedia?.("(min-width: 901px)").matches ?? true;
}

function folderPathPrefixes(path: string): string[] {
  const separator = path.includes("\\") ? "\\" : "/";
  const parts = path.split(separator).filter(Boolean);
  let current = path.startsWith(separator) ? separator : "";
  return parts.map((part) => {
    if (current && !current.endsWith(separator)) current += separator;
    current += part;
    return current;
  });
}

/** Whether a parent's listing no longer holds the next step of `path`; unknown listings do not count. */
function hasLeftTree(path: string, tree: Record<string, DirEntry[] | undefined>): boolean {
  const prefixes = folderPathPrefixes(path);
  return prefixes.some((prefix, index) => {
    const next = prefixes[index + 1];
    return Boolean(next && tree[prefix] && !tree[prefix].some((entry) => entry.path === next));
  });
}

export interface WorkspaceViewProps {
  /** Injected for tests; defaults to the installed `window.api` facade. */
  api?: Window["api"];
  /** The shell keeps this view mounted so its browsing context survives navigation. */
  active?: boolean;
  /** Albums background tagging classified; injected for tests. */
  loadReleases?: () => Promise<{ releases: MonitoredRelease[]; missingFolders?: number }>;
  /** Acknowledge one reviewed album; injected for tests. */
  markReviewed?: (path: string) => Promise<unknown>;
  /** The last run's evidence for an album under review; injected for tests. */
  loadEvidence?: (path: string) => Promise<{ evidence: AutoTagEvidence | null }>;
  /**
   * An album to open on arrival, set when Monitoring sends the reader to the
   * album it just reported a problem with.
   */
  openAlbumPath?: string | null;
  /** Called once `openAlbumPath` has been loaded, so the caller can clear it. */
  onAlbumOpened?: () => void;
  /** Poll interval for durable review changes made by background workers. */
  reviewRefreshMs?: number;
  /** Move files or folders to the library trash; injected for tests. */
  deletePaths?: (paths: string[]) => Promise<unknown>;
  /** Make an artist folder in a library; injected for tests. */
  createArtist?: (libraryPath: string, name: string) => Promise<{ path: string }>;
  /** Move an album folder to another artist; injected for tests. */
  moveAlbum?: (albumPath: string, artistPath: string) => Promise<{ path: string }>;
}

interface DirectoryView {
  path: string;
  tracks: TrackData[];
  subdirs: DirEntry[];
  /** Lowercased file names in this directory, used for LRC detection. */
  names: ReadonlySet<string>;
  coverDataUrl: string | null;
}

export function WorkspaceView({
  api = window.api,
  active = true,
  loadReleases = listMonitoringReleases,
  markReviewed = defaultMarkReviewed,
  loadEvidence = defaultLoadEvidence,
  openAlbumPath = null,
  onAlbumOpened,
  reviewRefreshMs = 5_000,
  deletePaths = defaultDeletePaths,
  createArtist = defaultCreateArtist,
  moveAlbum = defaultMoveAlbum,
}: WorkspaceViewProps) {
  const [roots, setRoots] = React.useState<LibraryRoot[]>([]);
  const [rootIndex, setRootIndex] = React.useState(0);
  const [directory, setDirectory] = React.useState<DirectoryView | null>(null);
  const [childrenByPath, setChildrenByPath] = React.useState<
    Record<string, DirEntry[] | undefined>
  >({});
  const [expanded, setExpanded] = React.useState<ReadonlySet<string>>(new Set());
  const [selectedPaths, setSelectedPaths] = React.useState<string[]>([]);
  const [filterText, setFilterText] = React.useState("");
  const [loading, setLoading] = React.useState(true);
  /** Bumped to ask TrackTools to open its release search. */
  const [searchRequest, setSearchRequest] = React.useState(0);
  const [attentionOnly, setAttentionOnly] = React.useState(false);
  const [folderFilter, setFolderFilter] = React.useState("");
  const [loadingPath, setLoadingPath] = React.useState<string | null>(null);
  const [libraryLoadAttempt, setLibraryLoadAttempt] = React.useState(0);
  const [error, setError] = React.useState<string | null>(null);
  const [notice, setNotice] = React.useState<string | null>(null);
  const [treeMenu, setTreeMenu] = React.useState<
    { path: string; name: string; kind: "artist" | "album"; x: number; y: number } | null
  >(null);
  const [settingsOpen, setSettingsOpen] = React.useState(false);
  const [folderBrowserOpen, setFolderBrowserOpen] = React.useState(folderBrowserStartsOpen);
  const folderSummaryRef = React.useRef<HTMLElement>(null);
  /** Bumped to ask the workbench to bring its first row into view. */
  const [firstRowRequest, setFirstRowRequest] = React.useState(0);
  const [detailsVisible, setDetailsVisible] = React.useState(loadDetailsVisible);
  const [visibleColumns, setVisibleColumns] =
    React.useState<WebTableColumnKey[]>(loadVisibleColumns);
  /** Albums the service's own classification left needing a person, with the reason. */
  const [reviews, setReviews] = React.useState<ReadonlyMap<string, MonitoredRelease>>(new Map());
  const reviewPaths = React.useMemo(() => new Set(reviews.keys()), [reviews]);
  const [acknowledgingPath, setAcknowledgingPath] = React.useState<string | null>(null);
  const [moving, setMoving] = React.useState(false);
  /** A tree row to focus once it is listed. */
  const [rowToFocus, setRowToFocus] = React.useState<string | null>(null);
  const reviewRefreshGeneration = React.useRef(0);
  const directoryGeneration = React.useRef(0);

  React.useEffect(() => {
    const mediaQuery = window.matchMedia?.("(min-width: 901px)");
    if (!mediaQuery) return undefined;
    const syncFolderDisclosure = () => setFolderBrowserOpen(mediaQuery.matches);
    syncFolderDisclosure();
    mediaQuery.addEventListener("change", syncFolderDisclosure);
    return () => mediaQuery.removeEventListener("change", syncFolderDisclosure);
  }, []);

  const root = roots[rootIndex] ?? null;

  /** Flagged albums under the mounted library, so the banner stays contextual. */
  const reviewInLibrary = React.useMemo(() => {
    if (!root) return [];
    // Compare against the separator too: a sibling library `/music-archive`
    // otherwise looks like a child of `/music` and would show the wrong
    // library's albums in this banner.
    const prefix = root.path.endsWith("/") ? root.path : `${root.path}/`;
    return [...reviewPaths].filter(
      (path) => path === root.path || path.startsWith(prefix),
    );
  }, [reviewPaths, root]);

  const refreshReviewPaths = React.useCallback(async () => {
    // Review state is the service's last classification, so it is re-read
    // rather than cached: a fix made in another app must clear the badge here.
    const generation = ++reviewRefreshGeneration.current;
    try {
      const { releases } = await loadReleases();
      if (generation === reviewRefreshGeneration.current) {
        setReviews(reviewReleasesByPath(releases));
      }
    } catch {
      // Keep the last durable classification visible through a transient
      // service error. Clearing it would falsely tell the operator that the
      // release no longer needs review.
    }
  }, [loadReleases]);

  React.useEffect(() => {
    if (!active) return undefined;
    void refreshReviewPaths();
    if (reviewRefreshMs <= 0) return;
    const timer = window.setInterval(() => void refreshReviewPaths(), reviewRefreshMs);
    return () => {
      reviewRefreshGeneration.current += 1;
      window.clearInterval(timer);
    };
  }, [active, refreshReviewPaths, reviewRefreshMs]);

  const acknowledgeReview = React.useCallback(
    async (path: string) => {
      setAcknowledgingPath(path);
      setError(null);
      try {
        await markReviewed(path);
        // A refresh that asked before this answer would list the album again.
        reviewRefreshGeneration.current += 1;
        setReviews((current) => {
          const next = new Map(current);
          next.delete(path);
          return next;
        });
      } catch (reason) {
        setError(reason instanceof Error ? reason.message : String(reason));
      } finally {
        setAcknowledgingPath(null);
      }
    },
    [markReviewed],
  );

  /**
   * Loads the artists of a library and each artist's albums. Reads no tags.
   * `keepOpen` leaves the open folder and expanded artists in place for a caller
   * that re-reads them, since closing them would lose the reader's place.
   * Resolves to the listings stored, or null when superseded or failed.
   */
  const loadTree = React.useCallback(
    async (rootPath: string, keepOpen = false) => {
      const generation = ++directoryGeneration.current;
      setLoading(true);
      setLoadingPath(null);
      setError(null);
      if (!keepOpen) {
        setDirectory(null);
        setSelectedPaths([]);
      }
      try {
        const artists = (await api.listDirectory(rootPath)).filter((entry) => entry.isDirectory);
        const albums = await Promise.all(
          artists.map(async (artist): Promise<[string, DirEntry[] | undefined]> => {
            try {
              return [artist.path, (await api.listDirectory(artist.path)).filter((entry) => entry.isDirectory)];
            } catch {
              return [artist.path, undefined];
            }
          }),
        );
        if (generation !== directoryGeneration.current) return null;
        const tree: Record<string, DirEntry[] | undefined> = {
          [rootPath]: artists,
          ...Object.fromEntries(albums),
        };
        setChildrenByPath(tree);
        if (!keepOpen) setExpanded(new Set());
        return tree;
      } catch (reason) {
        if (generation === directoryGeneration.current) {
          setError(reason instanceof Error ? reason.message : String(reason));
        }
        return null;
      } finally {
        if (generation === directoryGeneration.current) setLoading(false);
      }
    },
    [api],
  );

  /** `select` replaces the selection with those of the folder's files. */
  const loadDirectory = React.useCallback(
    async (path: string, select?: readonly string[]) => {
      const generation = ++directoryGeneration.current;
      setLoading(true);
      setLoadingPath(path);
      setError(null);
      try {
        const [data, entries]: [DirectoryData, DirEntry[]] = await Promise.all([
          api.readDirectory(path),
          api.listDirectory(path),
        ]);
        // An artist lists every album's tracks, including nested disc folders.
        const childDirectories = await readDirectoryDescendants(api, data.subdirs ?? []);
        const tracks = [
          ...(data.tracks ?? []),
          ...childDirectories.flatMap((child) => child.tracks ?? []),
        ];
        const cover = await api.getCoverDataUrl(path, undefined).catch(() => null);
        // The retained workspace may receive a newer navigation while this read is pending.
        if (generation !== directoryGeneration.current) return false;
        setDirectory({
          path,
          tracks,
          subdirs: data.subdirs ?? [],
          names: new Set(
            entries.filter((entry) => !entry.isDirectory).map((entry) => entry.name.toLowerCase()),
          ),
          coverDataUrl: cover,
        });
        setChildrenByPath((current) => ({
          ...current,
          [path]: data.subdirs ?? [],
          ...Object.fromEntries(childDirectories.map((child) => [child.path, child.subdirs ?? []])),
        }));
        setExpanded((current) => new Set([...current, ...folderPathPrefixes(path)]));
        setSelectedPaths((current) =>
          (select ?? current).filter((selected) => tracks.some((track) => track.path === selected)));
        setAttentionOnly(false);
      } catch (reason) {
        if (generation === directoryGeneration.current) {
          setError(reason instanceof Error ? reason.message : String(reason));
          setDirectory((current) => current?.path === path ? current : null);
        }
      } finally {
        if (generation === directoryGeneration.current) setLoading(false);
      }
      return generation === directoryGeneration.current;
    },
    [api],
  );

  React.useEffect(() => {
    let active = true;
    setLoading(true);
    setError(null);
    void (async () => {
      try {
        const list = await api.listLibraryRoots();
        if (!active) return;
        if (list.length > 0) await loadTree(list[0].path);
        else setLoading(false);
        // Finish the initial tree cache before a pending Monitoring request can supersede it.
        if (active) setRoots(list);
      } catch (reason) {
        if (!active) return;
        setError(reason instanceof Error ? reason.message : String(reason));
        setLoading(false);
      }
    })();
    return () => {
      active = false;
    };
  }, [api, loadTree, libraryLoadAttempt]);

  /**
   * Open the album Monitoring pointed at, once it is known where the album sits.
   *
   * The root list has to resolve first: a drilled-in path is absolute, and the
   * library selector and tree both read from `roots`. The callback clears the
   * request so a later re-render does not drag the reader back.
   */
  const drillInRef = React.useRef<string | null>(null);
  React.useEffect(() => {
    if (!openAlbumPath) {
      drillInRef.current = null;
      return;
    }
    if (roots.length === 0) return;
    if (drillInRef.current === openAlbumPath) return;
    drillInRef.current = openAlbumPath;
    const match = roots.findIndex((entry) => {
      const prefix = entry.path.endsWith("/") ? entry.path : `${entry.path}/`;
      return openAlbumPath === entry.path || openAlbumPath.startsWith(prefix);
    });
    void (async () => {
      if (match >= 0 && match !== rootIndex) {
        setRootIndex(match);
        await loadTree(roots[match].path);
      }
      if (await loadDirectory(openAlbumPath)) onAlbumOpened?.();
    })();
  }, [openAlbumPath, onAlbumOpened, roots, rootIndex, loadDirectory, loadTree]);

  const handleToggle = React.useCallback(
    (path: string) => {
      setExpanded((current) => {
        const next = new Set(current);
        if (next.has(path)) next.delete(path);
        else next.add(path);
        return next;
      });
    },
    [],
  );

  /**
   * A folder picked in the tree. On a phone the list covers the tracks, so it closes and the
   * first of them is brought into view; an artist with albums keeps it open to pick one.
   */
  const chooseFolder = async (path: string) => {
    setNotice(null);
    const hasAlbums = Boolean(
      root && childrenByPath[root.path]?.some((artist) => artist.path === path) && childrenByPath[path]?.length,
    );
    const closes = !folderBrowserStartsOpen() && !hasAlbums;
    if (closes) {
      setFolderBrowserOpen(false);
      folderSummaryRef.current?.focus();
    }
    if (path !== directory?.path && !(await loadDirectory(path))) return;
    if (closes) setFirstRowRequest((request) => request + 1);
  };

  /** Re-reads the artists and albums, then the open folder unless it has moved or gone. */
  const refresh = async (rootPath: string) => {
    // A folder that failed to open is retried. Read before loadTree clears it.
    const path = (error ? loadingPath : null) ?? directory?.path;
    setNotice(null);
    const tree = await loadTree(rootPath, true);
    if (!tree || !path) return;
    // The server answers a missing folder with an empty one, so ask the tree.
    if (hasLeftTree(path, tree)) {
      setDirectory(null);
      setSelectedPaths([]);
      setNotice(`“${albumNameOf(path)}” has been moved or removed.`);
      return;
    }
    await loadDirectory(path);
  };

  /** Opens the folder of unsaved files, in its own library, and selects them. */
  const openDrafts = async (folder: string, paths: string[]) => {
    const index = roots.findIndex((entry) => isWithin(folder, entry.path));
    if (index >= 0 && index !== rootIndex) {
      setRootIndex(index);
      setFolderFilter("");
      if (!(await loadTree(roots[index].path))) return;
    }
    await loadDirectory(folder, paths);
  };

  /**
   * Ask, move to the library trash, then re-read what is shown. The open folder
   * stays open unless it was deleted or sat inside what was deleted.
   */
  const trashItems = async (paths: string[], subject: string, removedFolder?: string, hidden = 0) => {
    if (!root) return;
    const unsaved = Object.keys(drafts.drafts).filter((path) => paths.some((target) => isWithin(path, target)));
    const notes = [hiddenNote(hidden), unsavedNote(unsaved.length, !removedFolder && paths.length === 1)];
    if (!confirmTrash(subject, notes.filter(Boolean).join(" "))) return;
    setError(null);
    setNotice(null);
    try {
      await deletePaths(paths);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
      return;
    }
    drafts.discard(unsaved);
    setNotice(`Moved ${subject} to the library trash.`);
    if (removedFolder) {
      const keep = directory && !isWithin(directory.path, removedFolder) ? directory.path : null;
      await loadTree(root.path, keep !== null);
      if (keep) await loadDirectory(keep);
    } else if (directory) {
      await loadDirectory(directory.path);
    }
    await refreshReviewPaths();
  };

  const treeRow = (path: string) =>
    [...document.querySelectorAll<HTMLElement>("[data-tree-path]")]
      .find((node) => node.dataset.treePath === path);

  React.useEffect(() => {
    const row = rowToFocus ? treeRow(rowToFocus) : undefined;
    if (!row) return;
    row.focus();
    setRowToFocus(null);
  }, [rowToFocus, childrenByPath, folderFilter]);

  const closeTreeMenu = (returnFocus: boolean) => {
    const path = treeMenu?.path;
    setTreeMenu(null);
    if (returnFocus && path) treeRow(path)?.focus();
  };

  // What is shown now, for work that finishes after the reader has moved on.
  const shownRef = React.useRef({ rootPath: root?.path, opening: null as string | null, path: null as string | null });
  shownRef.current = {
    rootPath: root?.path,
    opening: loading ? loadingPath : null,
    path: directory?.path ?? null,
  };

  const directoryTracks = directory?.tracks ?? [];
  const mergeWritten = React.useCallback((updated: TrackData[]) => {
    if (updated.length === 0) return;
    const written = new Map(updated.map((track) => [track.path, track]));
    setDirectory((current) =>
      current ? { ...current, tracks: current.tracks.map((track) => written.get(track.path) ?? track) } : current,
    );
  }, []);
  const drafts = useTagDrafts({
    api,
    tracks: directoryTracks,
    viewKey: `${directory?.path ?? ""}\n${selectedPaths.join("\n")}`,
    onWritten: mergeWritten,
  });
  const draftsRef = React.useRef(drafts.drafts);
  draftsRef.current = drafts.drafts;

  /** Adding and moving re-read the tree without closing what the reader has open. */
  const addArtist = async (name: string) => {
    if (!root) return;
    const { path } = await createArtist(root.path, name);
    setNotice(`Added the artist “${albumNameOf(path)}”.`);
    setFolderFilter("");
    const { rootPath, opening } = shownRef.current;
    if (rootPath !== root.path) return;
    if (!(await loadTree(rootPath, true))) return;
    // Reading the tree again drops a folder that was still opening.
    if (opening) await loadDirectory(opening);
    setRowToFocus(path);
  };

  const moveAlbumTo = async (album: DirEntry, artist: DirEntry) => {
    if (!root) return;
    setError(null);
    setNotice(null);
    setMoving(true);
    try {
      const { path: moved } = await moveAlbum(album.path, artist.path);
      const relocate = (path: string) =>
        isWithin(path, album.path) ? moved + path.slice(album.path.length) : path;
      drafts.move(new Map(Object.keys(draftsRef.current).map((path) => [path, relocate(path)])));
      setNotice(`Moved “${album.name}” to “${artist.name}”.`);
      const { rootPath, opening, path } = shownRef.current;
      const open = opening ?? path;
      if (rootPath === root.path && (await loadTree(rootPath, true))) {
        setExpanded((current) => new Set([...current, artist.path]));
        const from = album.path.slice(0, album.path.lastIndexOf("/"));
        if (open && isWithin(open, album.path)) {
          setSelectedPaths((current) => current.map(relocate));
          await loadDirectory(relocate(open));
        } else if (open && (opening || open === from || open === artist.path)) {
          await loadDirectory(open);
        }
      }
      await refreshReviewPaths();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setMoving(false);
    }
  };

  const albumArtist = commonTrackValue(
    directoryTracks,
    (track) =>
      track.albumArtist ||
      track.albumArtists.join(", ") ||
      track.artists.join(", ") ||
      track.artist,
  );
  const albumYear = commonTrackValue(directoryTracks, (track) => track.year);
  const isArtist = Boolean(
    root && directory && childrenByPath[root.path]?.some((artist) => artist.path === directory.path),
  );
  const isAlbumFolder = Boolean(directory && !isArtist);
  const identityKind = isArtist ? "artist" : "album";
  const identityTitle = directory ? albumNameOf(directory.path) : "";
  const trackCountLabel = `${directoryTracks.length} track${directoryTracks.length === 1 ? "" : "s"}`;

  const visibleTracks = React.useMemo(() => {
    const tracks = directory?.tracks ?? [];
    if (!filterText) return tracks;
    const needle = filterText.toLowerCase();
    return tracks.filter((track) =>
      [fileNameOf(track.path), track.title ?? "", track.artist ?? "", track.album ?? "", track.genre ?? ""]
        .join(" ")
        .toLowerCase()
        .includes(needle),
    );
  }, [directory, filterText]);

  const reviewsByTrack = React.useMemo(
    () => trackReviews(directory?.tracks ?? [], reviews),
    [directory, reviews],
  );
  const albumReviewPath = isAlbumFolder && directory ? normalizeAlbumPath(directory.path) : null;
  const albumReview = albumReviewPath ? reviews.get(albumReviewPath) : undefined;
  const albumReviewDetail = albumReview ? reviewDetailOf(albumReview) : null;
  const albumReviewFields = reviewFieldsOf(albumReview?.reason);

  // A track waits on a person when a tag is blank, its last save failed, or its
  // album is under review: the filter must agree with the album's Review badge.
  const attentionPaths = new Set<string>();
  const missingCounts = new Map<KeyField, number>();
  let failedCount = 0;
  for (const track of directoryTracks) {
    const missing = missingFields(track);
    for (const key of missing) missingCounts.set(key, (missingCounts.get(key) ?? 0) + 1);
    const failed = Boolean(drafts.drafts[track.path]?.failure);
    if (failed) failedCount += 1;
    if (failed || missing.length > 0 || reviewsByTrack.has(track.path)) {
      attentionPaths.add(track.path);
    }
  }
  // Why the files wait, most common first; ties keep the field order.
  const attentionReasons = [
    ...REQUIRED_FIELDS.filter((key) => missingCounts.has(key))
      .sort((a, b) => missingCounts.get(b)! - missingCounts.get(a)!)
      .map((key) => `${missingCounts.get(key)} missing ${REQUIRED_NAME[key]}`),
    ...(reviewsByTrack.size > 0 ? [`${reviewsByTrack.size} in an album under review`] : []),
    ...(failedCount > 0 ? [`${failedCount} failed to save`] : []),
  ];
  const unsavedInFolder = directoryTracks.some((track) => drafts.drafts[track.path]);
  const displayedTracks = attentionOnly ? visibleTracks.filter((track) => attentionPaths.has(track.path)) : visibleTracks;
  const folderQuery = folderFilter.trim().toLowerCase();
  const matchingFolders = folderQuery && root ? new Set<string>() : undefined;
  if (matchingFolders && root) {
    for (const artist of childrenByPath[root.path] ?? []) {
      const artistMatch = artist.name.toLowerCase().includes(folderQuery);
      let anyAlbum = false;
      for (const album of childrenByPath[artist.path] ?? []) {
        if (artistMatch || album.name.toLowerCase().includes(folderQuery)) {
          matchingFolders.add(album.path);
          anyAlbum = true;
        }
      }
      if (artistMatch || anyAlbum) matchingFolders.add(artist.path);
    }
  }

  if (loading && !root) {
    return (
      <div className="sr-empty" data-testid="workspace-loading">
        <p className="sr-empty__body">Loading library…</p>
      </div>
    );
  }

  if (!root) {
    return (
      <div className="sr-empty" data-testid="workspace-no-root">
        <h3 className="sr-empty__title">{error ? "Could not load libraries" : "No library mounted"}</h3>
        <p className="sr-empty__body">
          {error ?? "Mount a music directory into the service to browse and tag files."}
        </p>
        <button type="button" className="sr-btn" onClick={() => setLibraryLoadAttempt((attempt) => attempt + 1)}>
          {error ? "Retry loading libraries" : "Check for libraries"}
        </button>
      </div>
    );
  }

  const findAlbumMetadata: RowMenuItem[] = isAlbumFolder
    ? [{ label: "Find album metadata…", onSelect: () => setSearchRequest((request) => request + 1) }]
    : [];

  let emptyState: React.ReactNode = null;
  if (!loading && !directory) {
    emptyState = (
      <div className="sr-empty" data-testid="workspace-empty">
        {!error && (childrenByPath[root.path] ?? []).length === 0 ? (
          <>
            <h3 className="sr-empty__title">This library has no artist folders</h3>
            <p className="sr-empty__body">
              Select Add artist in the artist list, or add folders to the library and select Refresh.
            </p>
          </>
        ) : (
          <>
            <h3 className="sr-empty__title">Choose an artist</h3>
            <p className="sr-empty__body">Select an artist to see all of their tracks, or an album to see its tracks.</p>
          </>
        )}
      </div>
    );
  } else if (!loading && directory && displayedTracks.length === 0) {
    emptyState = (
      <div className="sr-empty" data-testid="workspace-empty">
        <h3 className="sr-empty__title">
          {directoryTracks.length === 0
            ? "This folder has no music"
            : filterText ? "No matching tracks" : "No files need attention"}
        </h3>
        {directoryTracks.length === 0 ? (
          <p className="sr-empty__body">Add audio files to this folder and select Refresh, or choose another folder.</p>
        ) : filterText ? (
          <button type="button" className="sr-btn" onClick={() => setFilterText("")}>Clear track filter</button>
        ) : (
          <button type="button" className="sr-btn" onClick={() => setAttentionOnly(false)}>Show all files</button>
        )}
      </div>
    );
  }

  return (
    <div className="sr-workspace" data-testid="workspace">
      <aside className="sr-side">
        <details
          className="sr-folder-disclosure"
          data-testid="folder-disclosure"
          open={folderBrowserOpen}
          onToggle={(event) => setFolderBrowserOpen(event.currentTarget.open)}
        >
          <summary className="sr-folder-disclosure__summary" ref={folderSummaryRef}>
            <span>Artists</span>
            <span className="sr-folder-disclosure__current">
              {directory ? albumNameOf(directory.path) : null}
            </span>
          </summary>
          <div className="sr-folder-disclosure__content">
            <h2 className="sr-library-title">Your library</h2>
            {roots.length > 1 && (
              <label className="sr-field sr-field--stacked">
                <span className="sr-field__label">Library</span>
                <select
                  className="sr-input"
                  aria-label="Library"
                  value={rootIndex}
                  onChange={(event) => {
                    const index = Number(event.target.value);
                    setRootIndex(index);
                    setFolderFilter("");
                    const nextRoot = roots[index];
                    if (nextRoot) void loadTree(nextRoot.path);
                  }}
                >
                  {roots.map((entry, index) => (
                    <option key={entry.id} value={index}>
                      {entry.name}
                    </option>
                  ))}
                </select>
              </label>
            )}

            <input
              type="search"
              className="sr-input"
              aria-label="Find artist or album"
              placeholder="Find artist or album"
              value={folderFilter}
              onChange={(event) => setFolderFilter(event.target.value)}
            />
            <DirectoryTree
              rootPath={root.path}
              activePath={directory?.path ?? null}
              reviewPaths={reviewPaths}
              expanded={matchingFolders ?? expanded}
              visiblePaths={matchingFolders}
              childrenByPath={childrenByPath}
              onToggle={matchingFolders ? undefined : handleToggle}
              onNavigate={(path) => void chooseFolder(path)}
              onOpenMenu={(entry, kind, x, y) => setTreeMenu({ path: entry.path, name: entry.name, kind, x, y })}
              onAddArtist={addArtist}
              addDisabled={loading}
              onMoveAlbum={loading || drafts.saving || moving
                ? undefined
                : (album, artist) => void moveAlbumTo(album, artist)}
            >
              {matchingFolders?.size === 0 && (
                <div className="sr-folder-empty">
                  <p>No matching artists or albums</p>
                  <button type="button" className="sr-btn" onClick={() => setFolderFilter("")}>Clear filter</button>
                </div>
              )}
            </DirectoryTree>
          </div>
        </details>
      </aside>

      <section className="sr-pane sr-pane--workspace">
        <div className="sr-toolbar">
          <div className="sr-header__spacer" />

          <label className="sr-sr-only" htmlFor="sr-filter">
            Filter tracks
          </label>
          <input
            id="sr-filter"
            className="sr-input"
            placeholder="Filter tracks in this folder"
            value={filterText}
            onChange={(event) => setFilterText(event.target.value)}
          />

          <button
            type="button"
            className="sr-btn"
            aria-label="Workspace settings"
            onClick={() => setSettingsOpen(true)}
          >
            Settings
          </button>

          <button
            type="button"
            className="sr-btn"
            disabled={loading || drafts.saving}
            onClick={() => void refresh(root.path)}
          >
            Refresh
          </button>
        </div>

        {loading && <p className="sr-banner sr-banner--loading" role="status">
          {loadingPath ? `Opening ${albumNameOf(loadingPath)}…` : "Loading artists…"}
        </p>}
        {error && (
          <p className="sr-banner sr-banner--error" role="alert">
            {error}
          </p>
        )}

        {notice && (
          <p className="sr-banner sr-banner--notice" role="status" data-testid="workspace-notice">
            {notice}
          </p>
        )}

        {reviewInLibrary.length > 0 && (
          <details className="sr-review-queue" data-testid="review-queue">
            <summary className="sr-review-queue__summary" data-testid="review-banner">
              <strong data-testid="review-queue-summary">
                {reviewInLibrary.length === 1
                  ? "1 album needs review"
                  : `${reviewInLibrary.length} albums need review`}
              </strong>
              <span>Background tagging left these tags for a person to verify.</span>
              <span className="sr-review-queue__hint">Review albums</span>
            </summary>
            <ul className="sr-review-queue__list">
              {reviewInLibrary.map((path) => (
                <li className="sr-review-queue__item" key={path}>
                  <span className="sr-review-queue__name">{albumNameOf(path)}</span>
                  <span className="sr-badge sr-badge--warning">Needs review</span>
                  <button
                    type="button"
                    className="sr-btn"
                    data-testid={`review-open-${path}`}
                    onClick={() => void loadDirectory(path)}
                  >
                    Open album
                  </button>
                  <button
                    type="button"
                    className="sr-btn"
                    disabled={acknowledgingPath === path}
                    data-testid={`review-acknowledge-${path}`}
                    onClick={() => void acknowledgeReview(path)}
                  >
                    {acknowledgingPath === path ? "Marking done…" : "Mark done"}
                  </button>
                </li>
              ))}
            </ul>
          </details>
        )}

        {directory && <section
          className="sr-album-hero"
          data-testid="workspace-identity"
          data-kind={identityKind}
          aria-labelledby="workspace-identity-title"
        >
          {isAlbumFolder && directory.coverDataUrl ? (
            <img className="sr-album-hero__art" src={directory.coverDataUrl} alt={`${identityTitle} cover`} />
          ) : (
            <div
              className={`sr-album-hero__art${isAlbumFolder ? " sr-album-hero__art--empty" : " sr-album-hero__art--folder"}`}
              role="img"
              aria-label={isAlbumFolder ? "No artwork" : "Artist"}
            >
              {isAlbumFolder ? "No artwork" : "Artist"}
            </div>
          )}
          <div className="sr-album-hero__details">
            <p className="sr-album-hero__eyebrow">
              {isAlbumFolder ? "Album" : "Artist"}
            </p>
            <h1 id="workspace-identity-title" className="sr-album-hero__title">{identityTitle}</h1>
            {isAlbumFolder && albumArtist && <p className="sr-album-hero__artist">{albumArtist}</p>}
            <div className="sr-album-hero__facts">
              {isAlbumFolder && albumYear && <span>{albumYear}</span>}
              <span>{trackCountLabel}</span>
            </div>
            {albumReview && (
              <div className="sr-album-review" role="note" data-testid="album-review">
                <div className="sr-album-review__head">
                  <span className="sr-badge sr-badge--warning">Needs review</span>
                  <ReleaseReviewDetails
                    release={albumReview}
                    actions={["done"]}
                    loadLines={(path) => loadEvidence(path).then(({ evidence }) => evidenceLines(albumReview, evidence))}
                  />
                </div>
                {albumReviewDetail && <p>{albumReviewDetail}.</p>}
                {albumReviewFields.length > 0 && (
                  <p>Check {listWords(albumReviewFields.map((field) => FIELD_LABEL[field]))}, highlighted below.</p>
                )}
                <button
                  type="button"
                  className="sr-btn"
                  disabled={acknowledgingPath === albumReviewPath}
                  onClick={() => albumReviewPath && void acknowledgeReview(albumReviewPath)}
                >
                  {acknowledgingPath === albumReviewPath ? "Marking done…" : "Mark done"}
                </button>
              </div>
            )}
            <div className="sr-album-hero__actions">
              <TrackTools
                albumPath={isAlbumFolder ? directory.path : null}
                disabled={loading || drafts.saving}
                tracks={directoryTracks}
                selectedPaths={selectedPaths}
                searchRequest={searchRequest}
                api={api}
                onApplied={async (renamed) => {
                  if (renamed) drafts.move(renamed);
                  if (directory) await loadDirectory(directory.path);
                  await refreshReviewPaths();
                }}
              />
            </div>
          </div>
        </section>}

        <div className="sr-workspace__trackbar">
          <h2>Tracks</h2>
          {directoryTracks.length > 0 && <div className="sr-workspace__filters" role="group" aria-label="File status">
            <button type="button" className="sr-btn" aria-pressed={!attentionOnly} onClick={() => setAttentionOnly(false)}>
              All files ({directoryTracks.length})
            </button>
            <button type="button" className="sr-btn" aria-pressed={attentionOnly} onClick={() => setAttentionOnly(true)}>
              Needs attention ({attentionPaths.size})
            </button>
          </div>}
        </div>
        {attentionOnly && attentionReasons.length > 0 && (
          <p className="sr-workspace__reasons" role="status" data-testid="attention-reasons">
            {attentionReasons.join(", ")}.{unsavedInFolder && " Unsaved changes are not counted."}
          </p>
        )}
        <TrackWorkbench
          api={api}
          tracks={displayedTracks}
          suggestionTracks={directoryTracks}
          directoryNames={directory?.names}
          coverDataUrl={directory?.coverDataUrl ?? null}
          visibleColumns={visibleColumns}
          selectedPaths={selectedPaths}
          onSelectionChange={setSelectedPaths}
          drafts={drafts}
          reviews={reviewsByTrack}
          onWritten={mergeWritten}
          library={{ roots, openRoot: root?.path ?? null }}
          onOpenDrafts={openDrafts}
          menuExtras={findAlbumMetadata}
          onDeleteTracks={(paths, hidden) => void trashItems(paths, trackSubject(paths, fileNameOf), undefined, hidden)}
          editorVisible={detailsVisible}
          firstRowRequest={firstRowRequest}
          empty={emptyState}
        />

      </section>

      {treeMenu && (
        <RowMenu
          x={treeMenu.x}
          y={treeMenu.y}
          label={`Actions for ${treeMenu.name}`}
          items={[{
            label: treeMenu.kind === "artist" ? "Delete artist…" : "Delete album…",
            onSelect: () => {
              const { path, name, kind } = treeMenu;
              setTreeMenu(null);
              void trashItems([path], `the ${kind} “${name}”`, path);
            },
          }]}
          onClose={closeTreeMenu}
        />
      )}

      {settingsOpen && (
        <WorkspaceSettingsDrawer
          detailsVisible={detailsVisible}
          visibleColumns={visibleColumns}
          onApply={(nextDetails, nextColumns) => {
            setDetailsVisible(nextDetails);
            setVisibleColumns([...nextColumns]);
            try {
              window.localStorage.setItem(DETAILS_KEY, String(nextDetails));
              window.localStorage.setItem(COLUMNS_KEY, JSON.stringify(nextColumns));
            } catch {
              /* preferences are a convenience; the session still applies them */
            }
            setSettingsOpen(false);
          }}
          onClose={() => setSettingsOpen(false)}
        />
      )}
    </div>
  );
}
