import { describe, it, expect } from "vitest";
import {
  appReducer,
  buildAuditApplyAlbumResults,
  buildAuditByTrackPath,
  getVisibleAuditResult,
  initialAppState,
} from "../../src/state/AppState";
import type { TrackData } from "../../../src/shared/desktop-api";
import { UndoManager } from "../../src/state/UndoManager";

function makeTrack(path: string, overrides?: Partial<TrackData>): TrackData {
  return {
    path,
    title: null,
    artist: null,
    artists: [],
    album: null,
    albumArtist: null,
    albumArtists: [],
    trackNumber: null,
    trackTotal: null,
    discNumber: null,
    discTotal: null,
    year: null,
    genre: null,
    composer: null,
    lyrics: null,
    compilation: null,
    musicbrainzTrackId: null,
    musicbrainzAlbumId: null,
    musicbrainzArtistId: null,
    hasCover: false,
    sizeBytes: 0,
    bitrate: null,
    sampleRate: null,
    codec: "mp3",
    duration: 0,
    ...overrides,
  };
}

describe("appReducer", () => {
  describe("SET_LIBRARY", () => {
    it("sets libraryPath and clears selection", () => {
      const state = { ...initialAppState, selectedTrackPath: "/old/track.mp3" };
      const next = appReducer(state, {
        type: "SET_LIBRARY",
        path: "/music",
      });
      expect(next.libraryPath).toBe("/music");
      expect(next.selectedTrackPath).toBeNull();
      expect(next.selectedTrack).toBeNull();
      expect(next.coverDataUrl).toBeNull();
      expect(next.error).toBeNull();
    });
  });

  describe("SELECT_TRACK", () => {
    it("stores the selected track and path", () => {
      const track = makeTrack("/music/song.mp3", { title: "Song Title" });
      const next = appReducer(initialAppState, {
        type: "SELECT_TRACK",
        path: "/music/song.mp3",
        track,
      });
      expect(next.selectedTrackPath).toBe("/music/song.mp3");
      expect(next.selectedTrack?.title).toBe("Song Title");
    });
  });

  describe("SET_SELECTED_TRACKS", () => {
    it("moves the primary track when Ctrl-toggle removes the current primary", () => {
      const track1 = makeTrack("/music/song1.mp3", { title: "Song One" });
      const track2 = makeTrack("/music/song2.mp3", { title: "Song Two" });
      const state = {
        ...initialAppState,
        tracks: [track1, track2],
        selectedTrackPaths: [track1.path, track2.path],
        selectedTrackPath: track1.path,
        selectedTrack: track1,
        coverDataUrl: "data:image/jpeg;base64,old-cover",
      };

      const next = appReducer(state, {
        type: "SET_SELECTED_TRACKS",
        paths: [track2.path],
      });

      expect(next.selectedTrackPaths).toEqual([track2.path]);
      expect(next.selectedTrackPath).toBe(track2.path);
      expect(next.selectedTrack).toBe(track2);
      expect(next.coverDataUrl).toBeNull();
    });

    it("clears the primary track when Ctrl-toggle removes the final selection", () => {
      const track = makeTrack("/music/song.mp3");
      const state = {
        ...initialAppState,
        tracks: [track],
        selectedTrackPaths: [track.path],
        selectedTrackPath: track.path,
        selectedTrack: track,
        coverDataUrl: "data:image/jpeg;base64,cover",
      };

      const next = appReducer(state, {
        type: "SET_SELECTED_TRACKS",
        paths: [],
      });

      expect(next.selectedTrackPaths).toEqual([]);
      expect(next.selectedTrackPath).toBeNull();
      expect(next.selectedTrack).toBeNull();
      expect(next.coverDataUrl).toBeNull();
    });
  });

  describe("SET_TRACKS", () => {
    it("refreshes the selected track object when reloaded tracks include it", () => {
      const selectedPath = "/music/song.mp3";
      const state = {
        ...initialAppState,
        selectedTrackPath: selectedPath,
        selectedTrack: makeTrack(selectedPath, { title: "Old Title" }),
      };

      const next = appReducer(state, {
        type: "SET_TRACKS",
        tracks: [makeTrack(selectedPath, { title: "New Title" })],
      });

      expect(next.selectedTrack?.title).toBe("New Title");
    });
  });

  describe("CLEAR_SELECTION", () => {
    it("clears selection and cover", () => {
      const state = {
        ...initialAppState,
        selectedTrackPath: "/music/song.mp3",
        selectedTrack: makeTrack("/music/song.mp3"),
        coverDataUrl: "data:image/jpeg;base64,abc",
      };
      const next = appReducer(state, { type: "CLEAR_SELECTION" });
      expect(next.selectedTrackPath).toBeNull();
      expect(next.selectedTrack).toBeNull();
      expect(next.coverDataUrl).toBeNull();
    });
  });

  describe("UPDATE_TRACK", () => {
    it("replaces track data for the matching path", () => {
      const track1 = makeTrack("/music/s1.mp3", { title: "Song 1" });
      const track2 = makeTrack("/music/s2.mp3", { title: "Song 2" });
      const state = {
        ...initialAppState,
        tracks: [track1, track2],
        selectedTrack: track1,
        selectedTrackPath: "/music/s1.mp3",
      };

      const updated = makeTrack("/music/s1.mp3", { title: "Updated Title" });
      const next = appReducer(state, {
        type: "UPDATE_TRACK",
        path: "/music/s1.mp3",
        track: updated,
      });

      expect(next.tracks[0].title).toBe("Updated Title");
      // Other track unchanged
      expect(next.tracks[1].title).toBe("Song 2");
      // Selected track also updates
      expect(next.selectedTrack?.title).toBe("Updated Title");
    });

    it("does not update selectedTrack when a different track is updated", () => {
      const t1 = makeTrack("/music/s1.mp3");
      const t2 = makeTrack("/music/s2.mp3", { title: "Keep" });
      const state = {
        ...initialAppState,
        tracks: [t1, t2],
        selectedTrack: t2,
        selectedTrackPath: "/music/s2.mp3",
      };
      const next = appReducer(state, {
        type: "UPDATE_TRACK",
        path: "/music/s1.mp3",
        track: makeTrack("/music/s1.mp3", { title: "Changed" }),
      });
      expect(next.selectedTrack?.title).toBe("Keep");
    });
  });

  describe("PATCH_TRACKS", () => {
    it("updates every selected row immediately while preserving selection", () => {
      const first = makeTrack("/music/s1.mp3", { genre: "Rock" });
      const second = makeTrack("/music/s2.mp3", { genre: "Pop" });
      const untouched = makeTrack("/music/s3.mp3", { genre: "Classical" });
      const state = {
        ...initialAppState,
        tracks: [first, second, untouched],
        selectedTrackPaths: [first.path, second.path],
        selectedTrackPath: first.path,
        selectedTrack: first,
      };

      const next = appReducer(state, {
        type: "PATCH_TRACKS",
        paths: state.selectedTrackPaths,
        fields: { genre: "Jazz" },
      });

      expect(next.tracks.map((track) => track.genre)).toEqual([
        "Jazz",
        "Jazz",
        "Classical",
      ]);
      expect(next.selectedTrackPaths).toEqual([first.path, second.path]);
      expect(next.selectedTrack?.genre).toBe("Jazz");
    });
  });

  describe("modification history", () => {
    it("push adds to the undo stack", () => {
      const state = { ...initialAppState, undoManager: new UndoManager() };
      const afterPush = appReducer(state, {
        type: "PUSH_UNDO",
        description: "Edit title",
        snapshots: [{ path: "/music/s.mp3", fields: { title: "Old" } }],
      });
      expect(afterPush.undoManager.canUndo).toBe(true);
      expect(afterPush.undoManager.length).toBe(1);
    });

    it("preserves a command pushed while a revert was in progress", () => {
      const base = new UndoManager();
      base.push("Older", [{ path: "/older", fields: { title: "Old" } }]);
      const baseIds = base.history.map((operation) => operation.id);
      const current = base.cloneAndPush("Concurrent", [
        { path: "/concurrent", fields: { genre: "Rock" } },
      ]);
      const reverted = base.replaceHistory([]);

      const next = appReducer(
        { ...initialAppState, undoManager: current },
        {
          type: "APPLY_UNDO_RESULT",
          undoManager: reverted,
          baseOperationIds: baseIds,
        },
      );

      expect(next.undoManager.history.map((operation) => operation.description)).toEqual([
        "Concurrent",
      ]);
    });
  });

  describe("SET_SAVING", () => {
    it("sets the saving flag", () => {
      const next = appReducer(initialAppState, { type: "SET_SAVING", saving: true });
      expect(next.saving).toBe(true);
      const next2 = appReducer(next, { type: "SET_SAVING", saving: false });
      expect(next2.saving).toBe(false);
    });

    it("does not clear saveProgress when saving is set to false", () => {
      // The app clears saveProgress explicitly in the finally block;
      // SET_SAVING must not silently erase it, otherwise a race between
      // a late progress event and the saving toggle would lose progress.
      const state = {
        ...initialAppState,
        saving: true,
        saveProgress: { current: 42, total: 100 },
      };
      const next = appReducer(state, { type: "SET_SAVING", saving: false });
      expect(next.saving).toBe(false);
      expect(next.saveProgress).toEqual({ current: 42, total: 100 });
    });
  });

  describe("SET_SAVE_PROGRESS", () => {
    it("sets saveProgress with current/total", () => {
      const next = appReducer(initialAppState, {
        type: "SET_SAVE_PROGRESS",
        progress: { current: 10, total: 100 },
      });
      expect(next.saveProgress).toEqual({ current: 10, total: 100 });
    });

    it("clears saveProgress to null", () => {
      const state = {
        ...initialAppState,
        saveProgress: { current: 99, total: 100 },
      };
      const next = appReducer(state, {
        type: "SET_SAVE_PROGRESS",
        progress: null,
      });
      expect(next.saveProgress).toBeNull();
    });

    it("preserves intermediate progress through sequential updates", () => {
      // Simulates sequential progress events: 10% → 50% → 90%
      const state = { ...initialAppState, saveProgress: null };
      const a = appReducer(state, {
        type: "SET_SAVE_PROGRESS",
        progress: { current: 10, total: 100 },
      });
      expect(a.saveProgress).toEqual({ current: 10, total: 100 });
      const b = appReducer(a, {
        type: "SET_SAVE_PROGRESS",
        progress: { current: 50, total: 100 },
      });
      expect(b.saveProgress).toEqual({ current: 50, total: 100 });
      const c = appReducer(b, {
        type: "SET_SAVE_PROGRESS",
        progress: { current: 90, total: 100 },
      });
      expect(c.saveProgress).toEqual({ current: 90, total: 100 });
    });
  });

  describe("SET_FILTER", () => {
    it("updates the filter text", () => {
      const next = appReducer(initialAppState, { type: "SET_FILTER", filter: "test" });
      expect(next.filterText).toBe("test");
    });
  });

  describe("SET_COVER_URL", () => {
    it("sets the cover data URL", () => {
      const next = appReducer(initialAppState, {
        type: "SET_COVER_URL",
        url: "data:image/png;base64,abc123",
      });
      expect(next.coverDataUrl).toBe("data:image/png;base64,abc123");
    });

    it("sets to null", () => {
      const state = { ...initialAppState, coverDataUrl: "data:..." };
      const next = appReducer(state, { type: "SET_COVER_URL", url: null });
      expect(next.coverDataUrl).toBeNull();
    });
  });

  describe("ADD_AUDIT_RESULTS", () => {
    const auditResult = {
      trackIndex: 0,
      field: "title",
      status: "error" as const,
      message: "Title mismatch",
      suggestion: "Song",
      source: "deterministic" as const,
      confidence: 0.98,
      autoFixEligible: true,
      autoFixed: true,
      corrected: { title: "Song" },
    };

    it("stores enriched audit metadata without dropping legacy result fields", () => {
      const next = appReducer(initialAppState, {
        type: "ADD_AUDIT_RESULTS",
        albumPath: "/music/Artist/Album",
        results: [auditResult],
      });

      expect(next.auditResults["/music/Artist/Album"]).toEqual([
        expect.objectContaining({
          trackIndex: 0,
          field: "title",
          status: "error",
          message: "Title mismatch",
          suggestion: "Song",
          source: "deterministic",
          confidence: 0.98,
          autoFixEligible: true,
          autoFixed: true,
          corrected: { title: "Song" },
        }),
      ]);
    });

    it("shows a single audited album even when no active album is selected", () => {
      expect(getVisibleAuditResult({
        "/music/Artist/Album": [auditResult],
      }, null)).toEqual({
        albumPath: "/music/Artist/Album",
        results: [auditResult],
      });
    });

    it("does not choose an arbitrary audit panel for multi-album audits without an active album", () => {
      expect(getVisibleAuditResult({
        "/music/Artist/Album": [auditResult],
        "/music/Artist/Other": [{ ...auditResult, field: "genre" }],
      }, null)).toBeNull();
    });

    it("prefers the active album audit results when available", () => {
      const otherResult = { ...auditResult, field: "genre" };

      expect(getVisibleAuditResult({
        "/music/Artist/Album": [auditResult],
        "/music/Artist/Other": [otherResult],
      }, "/music/Artist/Other")).toEqual({
        albumPath: "/music/Artist/Other",
        results: [otherResult],
      });
    });

    it("maps audit results to track paths and keeps only unresolved findings attention-grabbing", () => {
      const byPath = buildAuditByTrackPath({
        auditResults: {
          "/music/Artist/Album": [
            { ...auditResult, trackIndex: 0, status: "error", autoFixed: true },
            { ...auditResult, trackIndex: 1, status: "warning", autoFixed: false },
            { ...auditResult, trackIndex: 99, status: "error", autoFixed: false },
          ],
        },
        tracks: [
          { path: "/music/Artist/Album/01.flac" },
          { path: "/music/Artist/Album/02.flac" },
        ],
      });

      expect(byPath["/music/Artist/Album/01.flac"]).toEqual(expect.objectContaining({
        count: 1,
        highestStatus: "correct",
        autoFixedCount: 1,
        hasManualReview: false,
      }));
      expect(byPath["/music/Artist/Album/02.flac"]).toEqual(expect.objectContaining({
        count: 1,
        highestStatus: "warning",
        autoFixedCount: 0,
        hasManualReview: true,
      }));
      expect(Object.keys(byPath)).not.toContain("/music/Artist/Album/99.flac");
    });

    it("maps multi-album audit results without mixing same-index tracks", () => {
      const byPath = buildAuditByTrackPath({
        auditResults: {
          "/music/Artist/Album": [{ ...auditResult, trackIndex: 0, field: "title" }],
          "/music/Artist/Other": [{ ...auditResult, trackIndex: 0, field: "genre" }],
        },
        tracks: [
          { path: "/music/Artist/Album/01.flac" },
          { path: "/music/Artist/Other/01.flac" },
        ],
      });

      expect(byPath["/music/Artist/Album/01.flac"].results[0].field).toBe("title");
      expect(byPath["/music/Artist/Other/01.flac"].results[0].field).toBe("genre");
    });

    it("builds apply payload only for the selected track's audit findings", () => {
      const payload = buildAuditApplyAlbumResults({
        auditResults: {
          "/music/Artist/Album": [
            { ...auditResult, trackIndex: 0, field: "title" },
            { ...auditResult, trackIndex: 1, field: "album" },
          ],
        },
        tracks: [
          { path: "/music/Artist/Album/01.flac" },
          { path: "/music/Artist/Album/02.flac" },
        ],
        trackPath: "/music/Artist/Album/02.flac",
      });

      expect(payload).toEqual([
        {
          albumPath: "/music/Artist/Album",
          results: [
            expect.objectContaining({
              index: 1,
              field: "album",
              corrected: { title: "Song" },
            }),
          ],
        },
      ]);
    });

    it("builds apply payload only for the visible album", () => {
      const payload = buildAuditApplyAlbumResults({
        auditResults: {
          "/music/Artist/Album": [{ ...auditResult, trackIndex: 0, field: "title" }],
          "/music/Artist/Other": [{ ...auditResult, trackIndex: 0, field: "genre" }],
        },
        tracks: [
          { path: "/music/Artist/Album/01.flac" },
          { path: "/music/Artist/Other/01.flac" },
        ],
        albumPath: "/music/Artist/Other",
      });

      expect(payload).toEqual([
        {
          albumPath: "/music/Artist/Other",
          results: [expect.objectContaining({ index: 0, field: "genre" })],
        },
      ]);
    });
  });

  describe("SET_SCANNING / SET_LOADED", () => {
    it("SET_SCANNING sets the scanning flag", () => {
      const next = appReducer(initialAppState, { type: "SET_SCANNING", scanning: true });
      expect(next.scanning).toBe(true);
    });

    it("SET_LOADED sets the loaded flag", () => {
      const next = appReducer(initialAppState, { type: "SET_LOADED", loaded: true });
      expect(next.loaded).toBe(true);
    });
  });

  describe("SET_ACTIVE_ALBUM", () => {
    it("sets activeAlbumPath and clears selection when track is outside scope", () => {
      const state = {
        ...initialAppState,
        selectedTrackPath: "/music/track.mp3",
        selectedTrack: {} as any,
        coverDataUrl: "data:,",
      };
      const next = appReducer(state, {
        type: "SET_ACTIVE_ALBUM",
        path: "/music/My Album",
      });
      expect(next.activeAlbumPath).toBe("/music/My Album");
      expect(next.selectedTrackPath).toBeNull();
      expect(next.selectedTrack).toBeNull();
      expect(next.coverDataUrl).toBeNull();
    });

    it("preserves selection when selected track is inside the new album scope", () => {
      const track = makeTrack("/music/Album A/song.mp3", { title: "Keep Me" });
      const state = {
        ...initialAppState,
        tracks: [track],
        selectedTrackPath: "/music/Album A/song.mp3",
        selectedTrack: track,
        coverDataUrl: "data:image/jpeg;base64,keep",
      };
      const next = appReducer(state, {
        type: "SET_ACTIVE_ALBUM",
        path: "/music/Album A",
      });
      expect(next.activeAlbumPath).toBe("/music/Album A");
      expect(next.selectedTrackPath).toBe("/music/Album A/song.mp3");
      expect(next.selectedTrack).toBe(track);
      expect(next.coverDataUrl).toBe("data:image/jpeg;base64,keep");
    });

    it("preserves selection for Windows paths inside the new album scope", () => {
      const track = makeTrack("C:\\Music\\Album A\\song.mp3", { title: "Keep Me" });
      const state = {
        ...initialAppState,
        selectedTrackPath: track.path,
        selectedTrack: track,
        coverDataUrl: "data:image/jpeg;base64,keep",
      };
      const next = appReducer(state, {
        type: "SET_ACTIVE_ALBUM",
        path: "C:\\Music\\Album A",
      });

      expect(next.selectedTrackPath).toBe(track.path);
      expect(next.selectedTrack).toBe(track);
      expect(next.coverDataUrl).toBe("data:image/jpeg;base64,keep");
    });

    it("preserves selection when navigating to null (show all)", () => {
      const track = makeTrack("/music/Album B/song.mp3");
      const state = {
        ...initialAppState,
        tracks: [track],
        selectedTrackPath: "/music/Album B/song.mp3",
        selectedTrack: track,
        coverDataUrl: "data:image/png;base64,keep",
      };
      const next = appReducer(state, {
        type: "SET_ACTIVE_ALBUM",
        path: null,
      });
      expect(next.activeAlbumPath).toBeNull();
      // null scope means show all — selection is always in scope
      expect(next.selectedTrackPath).toBe("/music/Album B/song.mp3");
      expect(next.coverDataUrl).toBe("data:image/png;base64,keep");
    });

    it("does not modify tracks array", () => {
      const tracks = [
        makeTrack("/music/Album A/s1.mp3"),
        makeTrack("/music/Album B/s2.mp3"),
      ];
      const state = { ...initialAppState, tracks };
      const next = appReducer(state, {
        type: "SET_ACTIVE_ALBUM",
        path: "/music/Album A",
      });
      expect(next.tracks).toBe(tracks);
      expect(next.tracks).toHaveLength(2);
    });
  });

  describe("SET_ERROR", () => {
    it("sets the error message", () => {
      const next = appReducer(initialAppState, {
        type: "SET_ERROR",
        error: "Something went wrong",
      });
      expect(next.error).toBe("Something went wrong");
    });

    it("clears the error with null", () => {
      const state = { ...initialAppState, error: "Old error" };
      const next = appReducer(state, { type: "SET_ERROR", error: null });
      expect(next.error).toBeNull();
    });
  });

  describe("TOGGLE_SETTINGS", () => {
    it("shows the settings modal", () => {
      const next = appReducer(initialAppState, {
        type: "TOGGLE_SETTINGS",
        show: true,
      });
      expect(next.showSettings).toBe(true);
    });

    it("hides the settings modal", () => {
      const state = { ...initialAppState, showSettings: true };
      const next = appReducer(state, {
        type: "TOGGLE_SETTINGS",
        show: false,
      });
      expect(next.showSettings).toBe(false);
    });
  });

  describe("CLEAR_ALL", () => {
    it("resets to initial state", () => {
      const state = {
        ...initialAppState,
        libraryPath: "/music",
        tracks: [makeTrack("/music/s.mp3")],
        error: "Some error",
      };
      const next = appReducer(state, { type: "CLEAR_ALL" });
      expect(next.libraryPath).toBeNull();
      expect(next.tracks).toHaveLength(0);
      expect(next.error).toBeNull();
    });
  });
});
