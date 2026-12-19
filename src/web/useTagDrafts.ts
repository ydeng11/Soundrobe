/**
 * Per-file key-tag drafts that survive selection changes.
 *
 * A draft holds only the fields a person changed, so an untouched field is
 * never written. One `save` writes every draft through `writeTracks`, whatever
 * the current selection, and a failed save keeps the drafts so it can be
 * retried.
 */

import React from "react";
import type { TrackData } from "../shared/desktop-api";
import { fileNameOf } from "./columns";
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

export type SaveResult = { state: "saved" } | { state: "failed"; reason: string };
export type SaveOutcome =
  | { state: "saved"; count: number }
  | { state: "failed"; count: number; reason: string };

export interface TagDraftState {
  drafts: Record<string, TagDraft>;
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
  cancel: () => void;
  /** Record files written elsewhere (More tags) so their status and message update. */
  noteSaved: (paths: readonly string[]) => void;
  saving: boolean;
  outcome: SaveOutcome | null;
  results: Record<string, SaveResult>;
}

export interface UseTagDraftsOptions {
  api: Pick<Window["api"], "writeTracks">;
  /** Every track a draft may name, so a draft can be compared with its file. */
  tracks: readonly TrackData[];
  onWritten: (updated: TrackData[]) => void;
}

const reasonOf = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function useTagDrafts({ api, tracks, onWritten }: UseTagDraftsOptions): TagDraftState {
  const [drafts, setDrafts] = React.useState<Record<string, TagDraft>>({});
  const [results, setResults] = React.useState<Record<string, SaveResult>>({});
  const [saving, setSaving] = React.useState(false);
  const [outcome, setOutcome] = React.useState<SaveOutcome | null>(null);
  const savingRef = React.useRef(false);
  const byPath = React.useMemo(() => new Map(tracks.map((track) => [track.path, track])), [tracks]);

  // A draft for a file that is no longer listed (another folder was opened)
  // could never be saved, so it must not keep Save enabled.
  React.useEffect(() => {
    setDrafts((current) => {
      const stale = Object.keys(current).filter((path) => !byPath.has(path));
      if (stale.length === 0) return current;
      const copy = { ...current };
      for (const path of stale) delete copy[path];
      return copy;
    });
  }, [byPath]);

  const value = <K extends KeyField>(path: string, key: K): KeyValue<K> => {
    const track = byPath.get(path);
    const empty = (isListKey(key) ? [] : "") as KeyValue<K>;
    return (drafts[path]?.[key] as KeyValue<K> | undefined) ?? (track ? readKeyField(track, key) : empty);
  };

  const withField = <K extends KeyField>(
    current: Record<string, TagDraft>,
    path: string,
    key: K,
    next: KeyValue<K>,
  ) => {
    const track = byPath.get(path);
    if (!track) return current;
    const fields: TagDraft = { ...current[path] };
    if (sameValue(next, readKeyField(track, key))) delete fields[key];
    else (fields as Record<K, KeyValue<K>>)[key] = next;
    const copy = { ...current };
    if (Object.keys(fields).length > 0) copy[path] = fields;
    else delete copy[path];
    return copy;
  };

  const setField = <K extends KeyField>(path: string, key: K, next: KeyValue<K>) => {
    setDrafts((current) => withField(current, path, key, next));
    setOutcome(null);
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
        copy = withField(copy, path, key, change(copy[path]?.[key] ?? readKeyField(track, key)));
      }
      return copy;
    });
    setOutcome(null);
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
    setOutcome(null);
  };

  const save = React.useCallback(async () => {
    if (savingRef.current) return;
    const invalid = Object.entries(drafts)
      .filter(([path]) => byPath.has(path))
      .map(([, draft]) => invalidNumberField(draft))
      .filter((key): key is KeyField => key !== null);
    if (invalid.length > 0) {
      setOutcome({ state: "failed", count: invalid.length, reason: `${FIELD_LABEL[invalid[0]]} must be a whole number.` });
      return;
    }
    const updates = Object.entries(drafts)
      .filter(([path]) => byPath.has(path))
      .map(([path, draft]) => ({ path, fields: keyFieldPatch(draft, byPath.get(path)!) }));
    if (updates.length === 0) return;
    savingRef.current = true;
    setSaving(true);
    setOutcome(null);
    try {
      const response = await api.writeTracks(updates);
      const failed = new Map(response.failures.map((failure) => [failure.path, failure.error]));
      const first = response.failures[0];
      onWritten(response.tracks);
      setDrafts((current) => {
        const copy = { ...current };
        for (const update of updates) if (!failed.has(update.path)) delete copy[update.path];
        return copy;
      });
      setResults((current) => ({
        ...current,
        ...Object.fromEntries(
          updates.map(({ path }) => [
            path,
            failed.has(path)
              ? { state: "failed", reason: failed.get(path) ?? "Unknown error" }
              : { state: "saved" },
          ]),
        ),
      }));
      setOutcome(
        failed.size > 0
          ? { state: "failed", count: failed.size, reason: `${fileNameOf(first.path)}: ${first.error}` }
          : { state: "saved", count: updates.length },
      );
    } catch (error) {
      const reason = reasonOf(error);
      setResults((current) => ({
        ...current,
        ...Object.fromEntries(updates.map(({ path }) => [path, { state: "failed", reason }])),
      }));
      setOutcome({ state: "failed", count: updates.length, reason });
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }, [api, drafts, byPath, onWritten]);

  const cancel = () => {
    setResults((current) =>
      Object.fromEntries(
        Object.entries(current).filter(([path, result]) => !(drafts[path] && result.state === "failed")),
      ),
    );
    setDrafts({});
    setOutcome(null);
  };

  const noteSaved = (paths: readonly string[]) => {
    setResults((current) => ({
      ...current,
      ...Object.fromEntries(paths.map((path) => [path, { state: "saved" } as const])),
    }));
    setOutcome({ state: "saved", count: paths.length });
  };

  return { drafts, value, setField, setShared, updateList, save, cancel, noteSaved, saving, outcome, results };
}
