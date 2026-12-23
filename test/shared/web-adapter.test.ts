// @vitest-environment jsdom
import { describe, it, expect, vi, beforeEach } from "vitest";

import {
  createWebDesktopApi,
  listWebTasks,
  loadMonitoringReleaseEvidence,
  markMonitoringReleaseReviewed,
  retryMonitoringRelease,
  uploadWebCover,
  type WebEventSource,
} from "../../src/shared/web-adapter";

describe("web-adapter command transport", () => {
  const fetchMock = vi.fn();
  const eventSourceMock = vi.fn<(url: string) => WebEventSource>();
  const eventHandlers = new Map<
    string,
    (event: { data: string; lastEventId?: string }) => void
  >();
  const eventSourceClose = vi.fn();
  let api: ReturnType<typeof createWebDesktopApi>;

  beforeEach(() => {
    fetchMock.mockReset();
    fetchMock.mockImplementation(() =>
      Promise.resolve(
        new Response(JSON.stringify({ ok: true }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
      ),
    );
    eventHandlers.clear();
    eventSourceClose.mockReset();
    eventSourceMock.mockReset();
    eventSourceMock.mockImplementation((url) => ({
      addEventListener: (type, listener) => {
        eventHandlers.set(type, listener);
      },
      close: eventSourceClose,
    }));
    api = createWebDesktopApi({
      fetch: fetchMock,
      eventSource: eventSourceMock,
    });
  });

  it("posts appInfo to the typed command endpoint", async () => {
    await api.appInfo();

    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/commands/app%3Ainfo",
      expect.objectContaining({
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: "{}",
      }),
    );
  });

  it("lists web tasks through the typed browser transport", async () => {
    const tasks = [{
      taskId: "auto-tag-1-100",
      status: "running" as const,
      progress: 2,
      total: 9,
      message: "Looking up",
      result: null,
    }];
    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify(tasks), { status: 200 }),
    );

    await expect(listWebTasks({
      fetch: fetchMock,
      baseUrl: "https://soundrobe.test",
    })).resolves.toEqual(tasks);

    expect(fetchMock).toHaveBeenCalledWith(
      "https://soundrobe.test/api/v1/tasks",
      expect.objectContaining({
        method: "GET",
        credentials: "same-origin",
      }),
    );
  });

  it("posts an explicit monitoring review acknowledgement for one album", async () => {
    fetchMock.mockResolvedValueOnce(
      new Response(JSON.stringify({
        path: "/album",
        status: "healthy",
        reviewed: true,
      }), { status: 200 }),
    );

    await expect(markMonitoringReleaseReviewed("/album", {
      fetch: fetchMock,
      baseUrl: "https://soundrobe.test",
    })).resolves.toEqual({ path: "/album", status: "healthy", reviewed: true });
    expect(fetchMock).toHaveBeenCalledWith(
      "https://soundrobe.test/api/v1/commands/monitoring%3Amark-reviewed",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ albumPath: "/album" }),
      }),
    );
  });

  it("sends a per-album retry and an evidence lookup to their own commands", async () => {
    const options = { fetch: fetchMock, baseUrl: "https://soundrobe.test" };
    fetchMock.mockImplementation(() =>
      Promise.resolve(new Response(JSON.stringify({ path: "/album", status: "needs_tagging" }), { status: 200 })),
    );
    await retryMonitoringRelease("/album", options);
    expect(fetchMock).toHaveBeenLastCalledWith(
      "https://soundrobe.test/api/v1/commands/monitoring%3Aretry-release",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ albumPath: "/album" }) }),
    );

    fetchMock.mockImplementation(() =>
      Promise.resolve(new Response(JSON.stringify({ path: "/album", runId: "run-1", evidence: { written: 2 } }), { status: 200 })),
    );
    await expect(loadMonitoringReleaseEvidence("/album", options)).resolves.toEqual({
      path: "/album",
      runId: "run-1",
      evidence: { written: 2 },
    });
    expect(fetchMock).toHaveBeenLastCalledWith(
      "https://soundrobe.test/api/v1/commands/monitoring%3Arelease-evidence",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ albumPath: "/album" }) }),
    );
  });

  it("preserves nested DesktopAPI payloads without changing their shape", async () => {
    const updates = [{ path: "/music/track.flac", fields: { title: "New title" } }];

    await api.writeTracks(updates);

    expect(fetchMock).toHaveBeenCalledWith(
      "/api/v1/commands/tracks%3Abatch-write",
      expect.objectContaining({
        body: JSON.stringify({ updates }),
      }),
    );
  });

  it("maps every request-capable method to its canonical web command", async () => {
    const cases: Array<[string, () => Promise<unknown>, string]> = [
      ["appInfo", () => api.appInfo(), "app:info"],
      ["getStateNotices", () => api.getStateNotices(), "state:notices"],
      ["listLibraryRoots", () => api.listLibraryRoots(), "library:list-roots"],
      ["scanLibrary", () => api.scanLibrary("/lib"), "library:scan"],
      ["refreshAlbum", () => api.refreshAlbum("/album"), "album:refresh"],
      ["readAlbum", () => api.readAlbum("/album"), "album:read"],
      ["writeTrack", () => api.writeTrack("/track", {}), "track:write"],
      ["writeTracks", () => api.writeTracks([]), "tracks:batch-write"],
      ["readExtraTags", () => api.readExtraTags("/track"), "track:extra-tags:read"],
      ["writeExtraTags", () => api.writeExtraTags("/track", []), "track:extra-tags:write"],
      ["writeExtraTagsBatch", () => api.writeExtraTagsBatch([]), "tracks:batch-write-extra-tags"],
      ["renameTrack", () => api.renameTrack("/old", "/new"), "track:rename"],
      ["checkFileExists", () => api.checkFileExists("/track"), "file:exists"],
      ["probeWriteVolume", () => api.probeWriteVolume("/track"), "volume:probe-write"],
      ["probeWriteVolumeReal", () => api.probeWriteVolumeReal("/track", {}), "volume:probe-write-real"],
      ["deleteFiles", () => api.deleteFiles(["/track"]), "track:delete-files"],
      ["getCoverDataUrl", () => api.getCoverDataUrl("/album"), "cover:data-url"],
      ["setCover", () => api.setCover("/album"), "cover:set"],
      ["removeCover", () => api.removeCover("/album"), "cover:remove"],
      ["downloadCoverArt", () => api.downloadCoverArt("/album"), "cover:download"],
      ["downloadArtistArt", () => api.downloadArtistArt("/album"), "cover:download-artist-art"],
      ["listDirectory", () => api.listDirectory("/dir"), "directory:list"],
      ["readDirectory", () => api.readDirectory("/dir"), "directory:read"],
      ["fetchLyrics", () => api.fetchLyrics("title", "artist"), "lyrics:fetch"],
      ["getConfig", () => api.getConfig(), "config:get"],
      ["setConfig", () => api.setConfig("key", "value"), "config:set"],
      ["suggestTagNames", () => api.suggestTagNames("desc"), "tags:suggest"],
      ["autoTagAlbum", () => api.autoTagAlbum("/album"), "album:auto-tag"],
      ["downloadAlbumLyrics", () => api.downloadAlbumLyrics("/album"), "album:download-lyrics"],
      ["getTaskProgress", () => api.getTaskProgress("task"), "task:progress"],
      ["cancelTask", () => api.cancelTask("task"), "task:cancel"],
      ["getDatasetStatus", () => api.getDatasetStatus(), "dataset:status"],
      ["runAudit", () => api.runAudit("/lib"), "audit:run"],
      ["runAuditOnTracks", () => api.runAuditOnTracks(["/track"]), "audit:run-specified"],
      ["runAuditOnAlbums", () => api.runAuditOnAlbums(["/album"]), "audit:run-specified"],
      ["runAlbumAudit", () => api.runAlbumAudit("/album"), "audit:run-album"],
      ["applyAuditFixes", () => api.applyAuditFixes([]), "audit:apply-fixes"],
      ["cancelAudit", () => api.cancelAudit(), "audit:cancel"],
      ["assistantSend", () => api.assistantSend({ message: "hi", apiKey: "key" }), "assistant:send"],
      ["assistantCancel", () => api.assistantCancel(), "assistant:cancel"],
      ["assistantClear", () => api.assistantClear(), "assistant:clear"],
      ["assistantApplyActions", () => api.assistantApplyActions("batch"), "assistant:apply-actions"],
      ["assistantCompleteTaskActions", () => api.assistantCompleteTaskActions("batch"), "assistant:complete-task-actions"],
      ["assistantRejectActions", () => api.assistantRejectActions("batch"), "assistant:reject-actions"],
      ["assistantGetBatches", () => api.assistantGetBatches(), "assistant:get-batches"],
      ["assistantInitRuntime", () => api.assistantInitRuntime(), "assistant:init-runtime"],
      ["assistantInitServices", () => api.assistantInitServices({ model: "model" }), "assistant:init-services"],
      ["testLlmConnection", () => api.testLlmConnection("key", "model"), "test-llm-connection"],
      ["setDebugMode", () => api.setDebugMode(true), "debug:set-mode"],
      ["searchReleases", () => api.searchReleases({ provider: "musicbrainz" }), "album:search-releases"],
      ["resolveRelease", () => api.resolveRelease("musicbrainz", "release"), "album:resolve-release"],
      ["previewReleaseMatch", () => api.previewReleaseMatch({
        albumPath: "/album",
        provider: "musicbrainz",
        release: { id: "release", title: "Album", artists: [], tracks: [] },
      }), "album:preview-release-match"],
      ["searchApplyCandidate", () => api.searchApplyCandidate(
        "/album",
        { artists: [], albumArtists: [], tracks: [] },
        [],
      ), "album:search-apply-candidate"],
      ["sortByAlbum", () => api.sortByAlbum("/dir"), "files:sort-by-album"],
      ["listSessions", () => api.listSessions(), "assistant:list-sessions"],
      ["getConversation", () => api.getConversation("session"), "assistant:get-conversation"],
      ["getSession", () => api.getSession("session"), "assistant:get-session"],
      ["getCurrentSession", () => api.getCurrentSession(), "assistant:current-session"],
    ];

    for (const [method, invoke, channel] of cases) {
      fetchMock.mockClear();
      await invoke();
      expect(fetchMock, method).toHaveBeenCalledWith(
        `/api/v1/commands/${encodeURIComponent(channel)}`,
        expect.any(Object),
      );
    }
  });

  it("multiplexes event channels over one SSE connection and disposes it", () => {
    const received: unknown[] = [];
    const dispose = api.onAutoTagEvent((event) => received.push(event));
    const secondDispose = api.onAssistantEvent(() => {});

    expect(eventSourceMock).toHaveBeenCalledTimes(1);
    expect(eventSourceMock.mock.calls[0][0]).toBe(
      "/api/v1/events?channels=auto-tag%3Aevent%2Ctracks%3Awrite-event%2Caudit%3Aevent%2Cassistant%3Aevent%2Cdebug%3Alog%2Csoundrobe%3Areplay-gap",
    );
    eventHandlers.get("auto-tag:event")?.({
      data: JSON.stringify({ taskId: "task", type: "progress" }),
    });
    expect(received).toEqual([{ taskId: "task", type: "progress" }]);

    dispose();
    expect(eventSourceClose).not.toHaveBeenCalled();
    secondDispose();
    expect(eventSourceClose).toHaveBeenCalledTimes(1);
  });

  it("forwards debug events through the web console subscription", async () => {
    const debugSpy = vi.spyOn(console, "debug").mockImplementation(() => {});
    await api.subscribeDebugLogs();

    eventHandlers.get("debug:log")?.({ data: JSON.stringify({ tag: "web" }) });
    expect(debugSpy).toHaveBeenCalledWith("[soundrobe]", { tag: "web" });
    debugSpy.mockRestore();
  });

  it("retains the last event cursor when a source is recreated", () => {
    const dispose = api.onAutoTagEvent(() => {});
    eventHandlers.get("auto-tag:event")?.({
      data: JSON.stringify({ taskId: "task" }),
      lastEventId: "test:4",
    });
    dispose();

    api.onAutoTagEvent(() => {});
    expect(eventSourceMock.mock.calls[1][0]).toContain("after=test%3A4");
  });

  it("closes the SSE source after a replay gap instead of reconnecting forever", () => {
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    api.onAutoTagEvent(() => {});

    eventHandlers.get("soundrobe:replay-gap")?.({
      data: JSON.stringify({ message: "resync required" }),
    });

    expect(eventSourceClose).toHaveBeenCalledTimes(1);
    errorSpy.mockRestore();
  });

  it("converts stable JSON HTTP errors into rejected Errors", async () => {
    fetchMock.mockResolvedValue(
      new Response(JSON.stringify({ error: "authentication required" }), {
        status: 401,
        headers: { "content-type": "application/json" },
      }),
    );

    await expect(api.listLibraryRoots()).rejects.toThrow("authentication required");
  });

  it("uploads a browser-selected cover through the dedicated cover endpoint", async () => {
    fetchMock.mockResolvedValue(
      new Response(JSON.stringify("data:image/jpeg;base64,encoded"), { status: 200 }),
    );
    const file = new File(["cover"], "cover.png", { type: "image/png" });

    await expect(
      uploadWebCover("/libraries/music/Album", file, {
        fetch: fetchMock,
        baseUrl: "https://soundrobe.test",
      }),
    ).resolves.toBe("data:image/jpeg;base64,encoded");

    expect(fetchMock).toHaveBeenCalledWith(
      "https://soundrobe.test/api/v1/covers?albumPath=%2Flibraries%2Fmusic%2FAlbum",
      expect.objectContaining({
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "image/png" },
        body: file,
      }),
    );
  });

  it("keeps the complete DesktopAPI method surface available", () => {
    expect(Object.keys(api).sort()).toEqual([
      "appInfo",
      "applyAuditFixes",
      "assistantApplyActions",
      "assistantCancel",
      "assistantClear",
      "assistantCompleteTaskActions",
      "assistantGetBatches",
      "assistantInitRuntime",
      "assistantInitServices",
      "assistantRejectActions",
      "assistantSend",
      "autoTagAlbum",
      "cancelAudit",
      "cancelTask",
      "checkFileExists",
      "checkForUpdate",
      "clearAutoTagReviews",
      "deleteFiles",
      "downloadAlbumLyrics",
      "downloadArtistArt",
      "downloadCoverArt",
      "fetchLyrics",
      "getConfig",
      "getConversation",
      "getCoverDataUrl",
      "getCurrentSession",
      "getDatasetStatus",
      "getAutoTagReview",
      "getAutoTagReviewArtwork",
      "getSession",
      "getStateNotices",
      "getTaskProgress",
      "installUpdate",
      "listDirectory",
      "listAutoTagReviews",
      "listLibraryRoots",
      "listSessions",
      "markAutoTagReviewed",
      "keepAutoTagRecoveryFile",
      "onAssistantEvent",
      "onAuditEvent",
      "onAutoTagEvent",
      "onFocus",
      "onTrackWriteEvent",
      "openFolderDialog",
      "previewReleaseMatch",
      "probeWriteVolume",
      "probeWriteVolumeReal",
      "readAlbum",
      "readDirectory",
      "readExtraTags",
      "releaseTrackCount",
      "refreshAlbum",
      "removeCover",
      "renameTrack",
      "resolveRelease",
      "runAlbumAudit",
      "runAudit",
      "runAuditOnAlbums",
      "runAuditOnTracks",
      "revertAutoTagReview",
      "scanLibrary",
      "searchApplyCandidate",
      "searchReleases",
      "setConfig",
      "setCover",
      "setDebugMode",
      "showTrackContextMenu",
      "suggestTagNames",
      "sortByAlbum",
      "subscribeDebugLogs",
      "testLlmConnection",
      "writeExtraTags",
      "writeExtraTagsBatch",
      "writeTrack",
      "writeTracks",
    ].sort());
  });
});
