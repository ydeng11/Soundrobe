/**
 * Per-file key-tag drafts that outlive the selection and the folder.
 *
 * A draft holds only the fields a person changed, so an untouched field is
 * never written, together with the file as last read, so it can be saved while
 * another folder is open. One `save` writes every draft through `writeTracks`,
 * whatever the current selection. A failure is kept on the draft it belongs to,
 * so it goes when the edits do, and a reload or closed tab is warned about
 * while any draft exists.
 */

import React from "react";
import type { LibraryRoot, TrackData } from "../shared/desktop-api";
import { albumNameOf } from "./review";
import {
  FIELD_LABEL,
  invalidNumberField,
  isListKey,
  keyFieldPatch,
  readKeyField,
  sameValue,
  type KeyField,
  type KeyValue,
  type ListKeyField,
  type ScalarKeyField,
  type TagDraft,
} from "./tags";

/** The unsaved edits of one file. Exists only while at least one field differs from `base`. */
export interface FileDraft {
  /** The file as last read. Edits are compared with it and the patch is built from it. */
  readonly base: TrackData;
  readonly fields: TagDraft;
  /** Why the last save of this file failed. Lives on the draft, so it cannot outlive the edits. */
  readonly failure: string | null;
}

type Drafts = Readonly<Record<string, FileDraft>>;

/** The failure of a file a save found missing. Its draft stays until the person discards it. */
export const FILE_GONE = "The file is no longer there.";

export const isGone = (draft: FileDraft) => draft.failure === FILE_GONE;

export interface TagDraftState {
  /** Keyed by file path. */
  drafts: Drafts;
  /** Files written by the last save; null once the view or a draft changes. */
  saved: readonly string[] | null;
  /** The draft value if there is one, else what the file holds. */
  value: <K extends KeyField>(path: string, key: K) => KeyValue<K>;
  setField: <K extends KeyField>(path: string, key: K, value: KeyValue<K>) => void;
  /**
   * Set one text field on several files. Clearing a field that was mixed on file
   * restores each file's own value, so an untouched mixed field is never written.
   */
  setShared: (paths: readonly string[], key: ScalarKeyField, value: string) => void;
  /** Change each file's own list, so a value only some files carry stays theirs. */
  updateList: (
    paths: readonly string[],
    key: ListKeyField,
    change: (list: readonly string[]) => readonly string[],
  ) => void;
  save: () => Promise<void>;
  /** Drops the drafts of these files. */
  discard: (paths: readonly string[]) => void;
  /** Re-keys drafts after a rename, old path to new path. */
  move: (renamed: ReadonlyMap<string, string>) => void;
  /** Record files written elsewhere (More tags) so their message updates. */
  noteSaved: (paths: readonly string[]) => void;
  saving: boolean;
}

export interface UseTagDraftsOptions {
  api: Pick<Window["api"], "writeTracks" | "checkFileExists">;
  /** The open folder, so its drafts can be compared with their files. */
  tracks: readonly TrackData[];
  /** Changes when the folder or the selection changes; clears `saved`. */
  viewKey: string;
  onWritten: (updated: TrackData[]) => void;
}

const reasonOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** The fields that differ from `base`, as a draft; null when none does. */
function draftOf(base: TrackData, fields: TagDraft, failure: string | null): FileDraft | null {
  const changed = (Object.entries(fields) as Array<[KeyField, KeyValue<KeyField>]>)
    .filter(([key, value]) => !sameValue(value, readKeyField(base, key)));
  return changed.length > 0 ? { base, fields: Object.fromEntries(changed), failure } : null;
}

function withDraft(current: Drafts, path: string, draft: FileDraft | null): Drafts {
  const copy = { ...current };
  if (draft) copy[path] = draft;
  else delete copy[path];
  return copy;
}

/** Unsaved files of one album outside the open folder. */
export interface DraftGroup {
  folder: string;
  label: string;
  paths: string[];
  /** A save found these missing, so opening the album would not show them. */
  gone: boolean;
}

export interface DraftGroups {
  /** Unsaved files in the selection. */
  here: string[];
  /** Unsaved files of the open folder that are not selected. */
  otherHere: string[];
  elsewhere: DraftGroup[];
}

/** Where the library's folders begin, which is what makes a folder an album. */
export interface LibraryPlaces {
  roots: readonly LibraryRoot[];
  openRoot: string | null;
}

const parentOf = (path: string) => path.slice(0, path.lastIndexOf("/"));

/**
 * The album the tree shows a file under, two folders below its library, so a
 * disc folder never names it. A file higher up belongs to the folder it is in.
 */
function albumOf(path: string, { roots, openRoot }: LibraryPlaces) {
  const root = roots.find((entry) => path.startsWith(`${entry.path.replace(/\/$/, "")}/`));
  if (!root) return { folder: parentOf(path), library: "" };
  const top = root.path.replace(/\/$/, "");
  const folders = path.slice(top.length + 1).split("/").slice(0, -1);
  return {
    folder: [top, ...folders.slice(0, 2)].join("/"),
    library: root.path === openRoot ? "" : ` (${root.name})`,
  };
}

/** Where the unsaved files are, seen from the open folder and its selection. */
export function draftGroups(
  drafts: Drafts,
  open: readonly string[],
  selected: readonly string[],
  library: LibraryPlaces = { roots: [], openRoot: null },
): DraftGroups {
  const groups: DraftGroups = { here: [], otherHere: [], elsewhere: [] };
  const byAlbum = new Map<string, DraftGroup>();
  for (const [path, draft] of Object.entries(drafts)) {
    if (selected.includes(path)) groups.here.push(path);
    else if (open.includes(path)) groups.otherHere.push(path);
    else {
      const album = albumOf(path, library);
      const gone = isGone(draft);
      const key = `${album.folder}\n${gone}`;
      const group = byAlbum.get(key)
        ?? { folder: album.folder, label: albumNameOf(album.folder) + album.library, paths: [], gone };
      group.paths.push(path);
      byAlbum.set(key, group);
    }
  }
  const all = [...byAlbum.values()];
  // Two albums with one name take their artist in front.
  groups.elsewhere = all.map((group) =>
    all.some((other) => other.label === group.label && other.folder !== group.folder)
      ? { ...group, label: `${albumNameOf(parentOf(group.folder))} / ${group.label}` }
      : group);
  return groups;
}

export function useTagDrafts({ api, tracks, viewKey, onWritten }: UseTagDraftsOptions): TagDraftState {
  const [drafts, setDrafts] = React.useState<Drafts>({});
  const [saved, setSaved] = React.useState<readonly string[] | null>(null);
  const [saving, setSaving] = React.useState(false);
  const savingRef = React.useRef(false);
  const byPath = React.useMemo(() => new Map(tracks.map((track) => [track.path, track])), [tracks]);

  // The newest read of a listed file is what its edits are compared with. A file
  // that is listed again is no longer missing.
  React.useEffect(() => {
    setDrafts((current) => {
      let next = current;
      for (const [path, draft] of Object.entries(current)) {
        const base = byPath.get(path);
        if (!base || base === draft.base) continue;
        next = withDraft(next, path, draftOf(base, draft.fields, isGone(draft) ? null : draft.failure));
      }
      return next;
    });
  }, [byPath]);

  React.useLayoutEffect(() => setSaved(null), [viewKey]);

  const unsaved = Object.keys(drafts).length > 0;
  React.useEffect(() => {
    if (!unsaved) return undefined;
    const warn = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [unsaved]);

  const value = <K extends KeyField>(path: string, key: K): KeyValue<K> => {
    const track = byPath.get(path) ?? drafts[path]?.base;
    const empty = (isListKey(key) ? [] : "") as KeyValue<K>;
    return (drafts[path]?.fields[key] as KeyValue<K> | undefined) ?? (track ? readKeyField(track, key) : empty);
  };

  const withField = <K extends KeyField>(
    current: Drafts,
    path: string,
    key: K,
    next: KeyValue<K>,
  ) => {
    const track = byPath.get(path) ?? current[path]?.base;
    if (!track) return current;
    const fields: TagDraft = { ...current[path]?.fields };
    (fields as Record<K, KeyValue<K>>)[key] = next;
    return withDraft(current, path, draftOf(track, fields, current[path]?.failure ?? null));
  };

  const setField = <K extends KeyField>(path: string, key: K, next: KeyValue<K>) => {
    setDrafts((current) => withField(current, path, key, next));
    setSaved(null);
  };

  const updateList = (
    paths: readonly string[],
    key: ListKeyField,
    change: (list: readonly string[]) => readonly string[],
  ) => {
    setDrafts((current) => {
      let copy = current;
      for (const path of paths) {
        const track = byPath.get(path);
        if (!track) continue;
        copy = withField(copy, path, key, change(copy[path]?.fields[key] ?? readKeyField(track, key)));
      }
      return copy;
    });
    setSaved(null);
  };

  const setShared = (paths: readonly string[], key: ScalarKeyField, next: string) => {
    const mixedOnFile =
      new Set(paths.map((path) => (byPath.get(path) ? readKeyField(byPath.get(path)!, key) : ""))).size > 1;
    setDrafts((current) => {
      let copy = current;
      for (const path of paths) {
        const track = byPath.get(path);
        if (!track) continue;
        copy = withField(copy, path, key, next === "" && mixedOnFile ? readKeyField(track, key) : next);
      }
      return copy;
    });
    setSaved(null);
  };

  const save = React.useCallback(async () => {
    if (savingRef.current) return;
    const entries = Object.entries(drafts);
    if (entries.length === 0) return;
    savingRef.current = true;
    setSaving(true);
    setSaved(null);
    const failures = new Map<string, string>();
    let written: string[] = [];
    try {
      // The server refuses a whole batch when one path does not resolve. The open
      // folder was just read, so only files outside it are checked.
      await Promise.all(entries.map(async ([path]) => {
        if (!byPath.has(path) && !(await api.checkFileExists(path))) failures.set(path, FILE_GONE);
      }));
      const updates: Array<{ path: string; fields: Record<string, unknown> }> = [];
      for (const [path, draft] of entries) {
        if (failures.has(path)) continue;
        const invalid = invalidNumberField(draft.fields);
        if (invalid) failures.set(path, `${FIELD_LABEL[invalid]} must be a whole number.`);
        else updates.push({ path, fields: keyFieldPatch(draft.fields, draft.base) });
      }
      if (updates.length > 0) {
        const response = await api.writeTracks(updates);
        for (const failure of response.failures) failures.set(failure.path, failure.error);
        written = updates.map((update) => update.path).filter((path) => !failures.has(path));
        onWritten(response.tracks);
      }
    } catch (error) {
      for (const [path] of entries) if (!failures.has(path)) failures.set(path, reasonOf(error));
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
    setDrafts((current) => {
      let next = current;
      for (const [path] of entries) {
        const draft = next[path];
        if (!draft) continue;
        const failure = failures.get(path);
        next = withDraft(next, path, failure === undefined ? null : { ...draft, failure });
      }
      return next;
    });
    setSaved(written.length > 0 ? written : null);
  }, [api, drafts, byPath, onWritten]);

  const discard = (paths: readonly string[]) => {
    setDrafts((current) => paths.reduce((next, path) => withDraft(next, path, null), current));
    setSaved(null);
  };

  const move = (renamed: ReadonlyMap<string, string>) => {
    setDrafts((current) => Object.fromEntries(Object.entries(current).map(([path, draft]) => {
      const to = renamed.get(path);
      return to ? [to, { ...draft, base: { ...draft.base, path: to } }] : [path, draft];
    })));
    setSaved(null);
  };

  const noteSaved = (paths: readonly string[]) => setSaved(paths.length > 0 ? paths : null);

  return { drafts, saved, value, setField, setShared, updateList, save, discard, move, noteSaved, saving };
}
