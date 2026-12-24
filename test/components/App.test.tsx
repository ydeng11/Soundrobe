// @vitest-environment jsdom
import { describe, it, expect, vi, afterEach, beforeEach } from "vitest";
import React from "react";
import { render, screen, fireEvent, cleanup, waitFor, act } from "@testing-library/react";
import App from "../../src/App";
import type { TrackData, AlbumInfo, TaskProgress } from "../../src/shared/desktop-api";

afterEach(() => {
  cleanup();
  delete (window as unknown as Record<string, unknown>).api;
  delete window.__SOUNDROBE_RUNTIME__;
});

function makeTrack(path: string, overrides?: Partial<TrackData>): TrackData {
  return {
    path,
    title: `Song ${path.slice(-5)}`,
    artist: "Test Artist",
    artists: [],
    album: "Test Album",
    albumArtist: null,
    albumArtists: [],
    remixers: [],
    trackNumber: 1,
    trackTotal: 10,
    discNumber: null,
    discTotal: null,
    year: "2024",
    genre: "Pop",
    composer: null,
    comment: null,
    lyrics: null,
    compilation: null,
    musicbrainzTrackId: null,
    musicbrainzAlbumId: null,
    musicbrainzArtistId: null,
    hasCover: false,
    sizeBytes: 1000,
    bitrate: null,
    sampleRate: null,
    codec: "MP3",
    duration: 60,
    ...overrides,
  };
}

function makeAlbum(path: string, name: string, trackCount = 0): AlbumInfo {
  return {
    path,
    name,
    artistHint: "",
    albumHint: "",
    trackCount,
  };
}

beforeEach(() => {
  const disposer = vi.fn();
  window.api = {
    appInfo: vi.fn().mockResolvedValue({
      identifier: "com.soundrobe",
      version: "0.1.0",
      runtime: "tauri" as const,
      dev: false,
    }),
    openFolderDialog: vi.fn().mockResolvedValue("/music"),
    listLibraryRoots: vi.fn().mockResolvedValue([
      { id: "music", name: "music", path: "/libraries/music" },
    ]),
    scanLibrary: vi.fn().mockResolvedValue([
      {
        path: "/music/Test Album",
        name: "Test Album",
        artistHint: "",
        albumHint: "",
        trackCount: 2,
      } as AlbumInfo,
    ]),
    readAlbum: vi.fn().mockImplementation((albumPath: string) =>
      Promise.resolve({
        path: albumPath,
        name: "Test Album",
        artistHint: "",
        albumHint: "",
        status: "complete",
        tracks: [
          makeTrack(`${albumPath}/01.mp3`),
          makeTrack(`${albumPath}/02.mp3`),
        ],
        coverInfo: { path: null, source: "missing" as const, dataUrl: null },
      }),
    ),
    refreshAlbum: vi.fn().mockRejectedValue(new Error("no-op")),
    writeTrack: vi.fn().mockRejectedValue(new Error("no-op")),
    writeTracks: vi.fn().mockImplementation(
      (updates: Array<{ path: string; fields: Record<string, unknown> }>) =>
        Promise.resolve({
          tracks: updates.map((u) => makeTrack(u.path, { title: "Updated" })),
          failures: [],
        }),
    ),
    readExtraTags: vi.fn().mockRejectedValue(new Error("no-op")),
    writeExtraTags: vi.fn().mockRejectedValue(new Error("no-op")),
    writeExtraTagsBatch: vi.fn().mockRejectedValue(new Error("no-op")),
    renameTrack: vi.fn().mockRejectedValue(new Error("no-op")),
    checkFileExists: vi.fn().mockRejectedValue(new Error("no-op")),
    probeWriteVolume: vi.fn().mockRejectedValue(new Error("no-op")),
    probeWriteVolumeReal: vi.fn().mockRejectedValue(new Error("no-op")),
    showTrackContextMenu: vi.fn().mockRejectedValue(new Error("no-op")),
    deleteFiles: vi.fn().mockRejectedValue(new Error("no-op")),
    listDirectory: vi.fn().mockRejectedValue(new Error("no-op")),
    readDirectory: vi.fn().mockRejectedValue(new Error("no-op")),
    autoTagAlbum: vi.fn().mockRejectedValue(new Error("no-op")),
    clearAutoTagReviews: vi.fn().mockResolvedValue(undefined),
    downloadAlbumLyrics: vi.fn().mockRejectedValue(new Error("no-op")),
    onAutoTagEvent: vi.fn().mockReturnValue(vi.fn()),
    getTaskProgress: vi.fn().mockResolvedValue({
      status: "completed" as const,
      taskId: "noop",
      progress: 0,
      total: 1,
      message: "No-op",
      result: null,
    } as TaskProgress),
    cancelTask: vi.fn().mockRejectedValue(new Error("no-op")),
    getDatasetStatus: vi.fn().mockRejectedValue(new Error("no-op")),
    onTrackWriteEvent: vi.fn().mockReturnValue(disposer),
    runAudit: vi.fn().mockRejectedValue(new Error("no-op")),
    runAuditOnTracks: vi.fn().mockRejectedValue(new Error("no-op")),
    runAuditOnAlbums: vi.fn().mockRejectedValue(new Error("no-op")),
    runAlbumAudit: vi.fn().mockRejectedValue(new Error("no-op")),
    applyAuditFixes: vi.fn().mockRejectedValue(new Error("no-op")),
    onAuditEvent: vi.fn().mockReturnValue(vi.fn()),
    cancelAudit: vi.fn().mockRejectedValue(new Error("no-op")),
    getCoverDataUrl: vi.fn().mockResolvedValue(null),
    setCover: vi.fn().mockRejectedValue(new Error("no-op")),
    removeCover: vi.fn().mockRejectedValue(new Error("no-op")),
    downloadCoverArt: vi.fn().mockRejectedValue(new Error("no-op")),
    downloadArtistArt: vi.fn().mockRejectedValue(new Error("no-op")),
    fetchLyrics: vi.fn().mockRejectedValue(new Error("no-op")),
    getConfig: vi.fn().mockResolvedValue({}),
    setConfig: vi.fn().mockResolvedValue(undefined),
    subscribeDebugLogs: vi.fn().mockResolvedValue(undefined),
    setDebugMode: vi.fn().mockResolvedValue(undefined),
    onFocus: vi.fn().mockResolvedValue(undefined),
    sortByAlbum: vi.fn().mockRejectedValue(new Error("no-op")),
    searchReleases: vi.fn().mockRejectedValue(new Error("no-op")),
    resolveRelease: vi.fn().mockRejectedValue(new Error("no-op")),
    previewReleaseMatch: vi.fn().mockRejectedValue(new Error("no-op")),
    searchApplyCandidate: vi.fn().mockRejectedValue(new Error("no-op")),
    assistantSend: vi.fn().mockRejectedValue(new Error("no-op")),
    assistantCancel: vi.fn().mockRejectedValue(new Error("no-op")),
    assistantClear: vi.fn().mockRejectedValue(new Error("no-op")),
    assistantApplyActions: vi.fn().mockRejectedValue(new Error("no-op")),
    assistantRejectActions: vi.fn().mockRejectedValue(new Error("no-op")),
    assistantGetBatches: vi.fn().mockResolvedValue([]),
    assistantInitRuntime: vi.fn().mockResolvedValue(undefined),
    assistantInitServices: vi.fn().mockResolvedValue(undefined),
    onAssistantEvent: vi.fn().mockReturnValue(vi.fn()),
    listSessions: vi.fn().mockResolvedValue([]),
    getConversation: vi.fn().mockRejectedValue(new Error("no-op")),
    getSession: vi.fn().mockRejectedValue(new Error("no-op")),
    getCurrentSession: vi.fn().mockRejectedValue(new Error("no-op")),
  } as unknown as Window["api"];
});

/** Answers like Tauri, which replaces `window.confirm` with an async function. */
function deferredConfirm() {
  const answers: Array<(answer: boolean) => void> = [];
  const confirm = vi.spyOn(window, "confirm").mockImplementation(
    (() => new Promise<boolean>((resolve) => answers.push(resolve))) as unknown as typeof window.confirm,
  );
  return {
    confirm,
    answer: (value: boolean) => act(async () => answers.shift()!(value)),
  };
}

describe("App — questions are answered before anything happens", () => {
  afterEach(() => vi.restoreAllMocks());

  async function askToDeleteFirstTrack() {
    window.api.showTrackContextMenu = vi.fn().mockResolvedValue("delete-files");
    window.api.deleteFiles = vi.fn().mockImplementation((paths: string[]) =>
      Promise.resolve(paths.map((path) => ({ path, success: true }))),
    );
    const question = deferredConfirm();
    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    fireEvent.contextMenu((await screen.findAllByTestId(/^file-row-/))[0]);
    await waitFor(() => expect(question.confirm).toHaveBeenCalledOnce());
    return question;
  }

  it("deletes nothing while the question is open, or after Cancel", async () => {
    const question = await askToDeleteFirstTrack();
    expect(window.api.deleteFiles).not.toHaveBeenCalled();

    await question.answer(false);
    expect(window.api.deleteFiles).not.toHaveBeenCalled();
    expect(screen.getAllByTestId(/^file-row-/)).toHaveLength(2);
  });

  it("deletes the files after OK", async () => {
    const question = await askToDeleteFirstTrack();

    await question.answer(true);
    await waitFor(() =>
      expect(window.api.deleteFiles).toHaveBeenCalledWith(["/music/Test Album/01.mp3"]),
    );
    await waitFor(() => expect(screen.getAllByTestId(/^file-row-/)).toHaveLength(1));
  });

  // A second dialog would let one answer stand for a question it was not given for.
  it("does not ask again while a question is open", async () => {
    const question = await askToDeleteFirstTrack();
    fireEvent.contextMenu(screen.getAllByTestId(/^file-row-/)[1]);
    await waitFor(() => expect(window.api.showTrackContextMenu).toHaveBeenCalledTimes(2));
    await act(async () => {});

    expect(question.confirm).toHaveBeenCalledOnce();
    await question.answer(false);
    expect(window.api.deleteFiles).not.toHaveBeenCalled();
  });

  async function askToRevertTwoEdits() {
    const path = "/music/Test Album/01.mp3";
    const writeTrack = vi.fn().mockImplementation(
      (target: string, fields: Partial<TrackData>) =>
        Promise.resolve(makeTrack(target, fields)),
    );
    window.api.writeTrack = writeTrack;
    const question = deferredConfirm();
    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    fireEvent.click((await screen.findAllByTestId(/^file-row-/))[0]);
    const editTitle = async (title: string, writes: number) => {
      fireEvent.change(await screen.findByPlaceholderText("Track title"), {
        target: { value: title },
      });
      fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));
      await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(writes));
    };
    await editTitle("First edit", 1);
    await editTitle("Second edit", 2);
    fireEvent.click(screen.getByRole("button", { name: "Open modification history" }));
    fireEvent.click(screen.getAllByRole("menuitem")[1]);
    await waitFor(() => expect(question.confirm).toHaveBeenCalledOnce());
    return { question, writeTrack, editTitle, path };
  }

  it("reverts nothing while the question is open, or after Cancel", async () => {
    const { question, writeTrack } = await askToRevertTwoEdits();
    expect(writeTrack).toHaveBeenCalledTimes(2);

    await question.answer(false);
    expect(writeTrack).toHaveBeenCalledTimes(2);
  });

  // The question named two changes. A third made meanwhile was never agreed to.
  it("reverts nothing when the history changed while the question was open", async () => {
    const { question, writeTrack, editTitle } = await askToRevertTwoEdits();
    await editTitle("Third edit", 3);

    await question.answer(true);
    expect(writeTrack).toHaveBeenCalledTimes(3);
    expect(await screen.findByText(/changed while the question was open/)).toBeTruthy();
  });
});

describe("App — batch save progress", () => {
  it("renders the title bar and open-library button", async () => {
    render(<App />);
    expect(screen.getByText("Open Library")).toBeTruthy();
  });

  it("keeps the mounted-library picker visible until a web user chooses a root", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);

    expect(await screen.findByText("Choose a library")).toBeTruthy();
    expect(window.api.listLibraryRoots).toHaveBeenCalledTimes(1);
    expect(window.api.openFolderDialog).not.toHaveBeenCalled();
    expect(window.api.scanLibrary).not.toHaveBeenCalled();

    fetchMock.mockRestore();
  });

  it("keeps Library, Activity, and Settings navigable before a web library opens", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    await screen.findByText("Choose a library");

    fireEvent.click(screen.getByRole("button", { name: "Activity" }));
    expect(screen.getByTestId("web-activity-view")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Library" }).getAttribute("aria-current")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(await screen.findByRole("heading", { name: "Settings", level: 1 })).toBeTruthy();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("button", { name: "Library" }).getAttribute("aria-current")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Library" }));
    expect(screen.getByText("Choose a library")).toBeTruthy();

    fetchMock.mockRestore();
  });

  it("scans only the selected mounted root and refreshes that root", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    window.api.listLibraryRoots = vi.fn().mockResolvedValue([
      { id: "jazz", name: "jazz", path: "/libraries/jazz" },
      { id: "classical", name: "classical", path: "/libraries/classical" },
    ]);
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    await screen.findByText("Choose a library");
    fireEvent.click(await screen.findByRole("button", { name: /classical/ }));
    await waitFor(() => expect(window.api.scanLibrary).toHaveBeenCalledWith("/libraries/classical"));
    expect(window.api.scanLibrary).not.toHaveBeenCalledWith("/libraries/jazz");

    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => {
      const calls = (window.api.scanLibrary as ReturnType<typeof vi.fn>).mock.calls;
      expect(calls.filter(([path]) => path === "/libraries/classical")).toHaveLength(2);
    });

    fetchMock.mockRestore();
  });

  it("uses the browser-only workspace instead of the desktop title bar after selecting a mounted root", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    expect(screen.queryByRole("button", { name: "Workspace settings" })).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: /music/ }));

    const workspace = await screen.findByTestId("web-library-workspace");
    expect(screen.getByRole("button", { name: "Change library" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Workspace settings" }).textContent).toContain("Settings");
    expect(screen.getByRole("button", { name: "Refresh" })).toBeTruthy();
    const filter = screen.getByRole("searchbox", { name: "Filter workspace" });
    expect(filter).toBeTruthy();
    expect(screen.getByLabelText("Workspace location")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Open Library" })).toBeNull();
    expect(workspace.querySelector("aside")?.className).not.toMatch(/\bhidden\b/);
    fireEvent.change(filter, { target: { value: "no matching track" } });
    expect(workspace.querySelector('[data-testid^="file-row-"]')).toBeNull();
    fetchMock.mockRestore();
  });

  it("opens workspace settings from the mounted browser toolbar and closes it when the workspace changes", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /music/ }));
    fireEvent.click(screen.getByRole("button", { name: "Workspace settings" }));
    expect(await screen.findByRole("dialog", { name: "Workspace settings" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Library" }));
    expect(screen.queryByRole("dialog", { name: "Workspace settings" })).toBeNull();
    fetchMock.mockRestore();
  });

  it("ignores a late scan after switching roots while the selected root stays visible", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    window.api.listLibraryRoots = vi.fn().mockResolvedValue([
      { id: "first", name: "first", path: "/libraries/first" },
      { id: "second", name: "second", path: "/libraries/second" },
    ]);
    let resolveFirstScan!: (albums: AlbumInfo[]) => void;
    const firstScan = new Promise<AlbumInfo[]>((resolve) => { resolveFirstScan = resolve; });
    (window.api.scanLibrary as ReturnType<typeof vi.fn>)
      .mockImplementationOnce(() => firstScan)
      .mockResolvedValue([
        makeAlbum("/libraries/second/New Album", "New Album"),
      ] as AlbumInfo[]);
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    await screen.findByText("Choose a library");
    fireEvent.click(await screen.findByRole("button", { name: /first/ }));
    await waitFor(() => expect(window.api.scanLibrary).toHaveBeenCalledWith("/libraries/first"));
    fireEvent.click(await screen.findByRole("button", { name: "Change library" }));
    fireEvent.click(screen.getByRole("button", { name: /second/ }));
    await waitFor(() => expect(screen.getByText("New Album")).toBeTruthy());

    await act(async () => {
      resolveFirstScan([makeAlbum("/libraries/first/Stale Album", "Stale Album")]);
    });
    expect(screen.queryByText("Stale Album")).toBeNull();
    expect(screen.getByText("New Album")).toBeTruthy();

    fetchMock.mockRestore();
  });

  it("clears the loaded root while a replacement root is still scanning", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    window.api.listLibraryRoots = vi.fn().mockResolvedValue([
      { id: "first", name: "first", path: "/libraries/first" },
      { id: "second", name: "second", path: "/libraries/second" },
    ]);
    let resolveSecondScan!: (albums: AlbumInfo[]) => void;
    const secondScan = new Promise<AlbumInfo[]>((resolve) => { resolveSecondScan = resolve; });
    (window.api.scanLibrary as ReturnType<typeof vi.fn>)
      .mockResolvedValueOnce([makeAlbum("/libraries/first/Album A", "Album A", 2)])
      .mockImplementationOnce(() => secondScan);
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    await screen.findByText("Choose a library");
    fireEvent.click(await screen.findByRole("button", { name: /first/ }));
    await waitFor(() => {
      expect(screen.getByText("Album A")).toBeTruthy();
      expect(screen.getByTestId("file-row-/libraries/first/Album A/01.mp3")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: "Change library" }));
    fireEvent.click(screen.getByRole("button", { name: /second/ }));
    await waitFor(() => expect(window.api.scanLibrary).toHaveBeenCalledWith("/libraries/second"));
    expect(screen.queryByText("Album A")).toBeNull();
    expect(screen.queryByTestId("file-row-/libraries/first/Album A/01.mp3")).toBeNull();

    await act(async () => {
      resolveSecondScan([makeAlbum("/libraries/second/Album B", "Album B")]);
    });
    expect(await screen.findByText("Album B")).toBeTruthy();

    fetchMock.mockRestore();
  });

  it("keeps the replacement root empty and reports its scan failure", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    window.api.listLibraryRoots = vi.fn().mockResolvedValue([
      { id: "first", name: "first", path: "/libraries/first" },
      { id: "second", name: "second", path: "/libraries/second" },
    ]);
    (window.api.scanLibrary as ReturnType<typeof vi.fn>)
      .mockResolvedValueOnce([makeAlbum("/libraries/first/Album A", "Album A", 2)])
      .mockRejectedValueOnce(new Error("B unavailable"));
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    await screen.findByText("Choose a library");
    fireEvent.click(await screen.findByRole("button", { name: /first/ }));
    await waitFor(() => {
      expect(screen.getByText("Album A")).toBeTruthy();
      expect(screen.getByTestId("file-row-/libraries/first/Album A/01.mp3")).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: "Change library" }));
    fireEvent.click(screen.getByRole("button", { name: /second/ }));
    expect(await screen.findByText("B unavailable")).toBeTruthy();
    expect(screen.queryByText("Album A")).toBeNull();
    expect(screen.queryByTestId("file-row-/libraries/first/Album A/01.mp3")).toBeNull();
    expect(screen.getByText("Mounted library: /libraries/second")).toBeTruthy();

    fetchMock.mockRestore();
  });

  it("keeps the web workspace available without login or sign-out controls", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /music/ }));
    expect(await screen.findAllByTestId(/^file-row-/)).toHaveLength(2);
    expect(screen.queryByRole("button", { name: "Sign out" })).toBeNull();
    expect(fetchMock.mock.calls.some(([url]) => String(url).includes("/auth/"))).toBe(false);

    fetchMock.mockRestore();
  });

  it("preserves an editor draft while navigating web service tabs", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /music/ }));
    fireEvent.click((await screen.findAllByTestId(/^file-row-/))[0]);
    const titleInput = await screen.findByPlaceholderText("Track title");
    fireEvent.change(titleInput, { target: { value: "Draft title" } });

    fireEvent.click(screen.getByRole("button", { name: "Activity" }));
    fireEvent.click(screen.getByRole("button", { name: "Library" }));

    expect((screen.getByPlaceholderText("Track title") as HTMLInputElement).value).toBe("Draft title");
    fetchMock.mockRestore();
  });

  it("restores the loaded workspace and editor draft after Change library then Workspace", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response(JSON.stringify({ authenticated: true })));

    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /music/ }));
    fireEvent.click((await screen.findAllByTestId(/^file-row-/))[0]);
    const titleInput = await screen.findByPlaceholderText("Track title");
    fireEvent.change(titleInput, { target: { value: "Draft title" } });

    fireEvent.click(screen.getByRole("button", { name: "Change library" }));
    expect(await screen.findByText("Choose a library")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Workspace" }));
    const workspace = await screen.findByTestId("web-library-workspace");
    expect(workspace.className).not.toContain("hidden");
    expect(screen.queryByText("Choose a library")).toBeNull();
    expect(screen.getByRole("button", { name: "Change library" })).toBeTruthy();
    expect(workspace.parentElement?.getAttribute("aria-hidden")).toBe("false");
    expect(workspace.querySelector('[placeholder="Track title"]')).toBeTruthy();
    expect((screen.getByPlaceholderText("Track title") as HTMLInputElement).value).toBe(
      "Draft title",
    );

    fetchMock.mockRestore();
  });

  it("uploads a browser-selected cover without invoking the native picker", async () => {
    window.__SOUNDROBE_RUNTIME__ = "web";
    const fetchMock = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        new Response(JSON.stringify("data:image/jpeg;base64,uploaded")),
      );

    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: /music/ }));
    const row = (await screen.findAllByTestId(/^file-row-/))[0];
    fireEvent.click(row);
    fireEvent.click(await screen.findByRole("button", { name: "Change" }));
    fireEvent.change(screen.getByLabelText("Cover artwork"), {
      target: { files: [new File(["cover"], "cover.png", { type: "image/png" })] },
    });

    await waitFor(() => {
      expect(screen.getByAltText("Cover art").getAttribute("src")).toBe(
        "data:image/jpeg;base64,uploaded",
      );
    });
    expect(window.api.setCover).not.toHaveBeenCalled();
    expect(fetchMock.mock.calls[0][0]).toContain("/api/v1/covers?albumPath=");

    fetchMock.mockRestore();
  });

  it("summarizes structured lyrics embedding results", async () => {
    const downloadAlbumLyrics = vi.fn().mockResolvedValue({
      total: 5,
      written: 2,
      embeddedPreserved: 1,
      noLyrics: 0,
      unsupported: 1,
      failed: 1,
      results: [],
    });
    window.api.downloadAlbumLyrics = downloadAlbumLyrics;

    render(<App />);
    await act(async () => {
      fireEvent.click(screen.getByText("Open Library"));
    });
    await waitFor(() => expect(screen.getAllByTestId(/^file-row-/)).toHaveLength(2));

    await act(async () => {
      fireEvent.click(screen.getByText("Get Lyrics"));
    });

    await waitFor(() => {
      expect(downloadAlbumLyrics).toHaveBeenCalledWith("/music/Test Album");
      expect(
        screen.getByText(
          "Lyrics: 2 embedded, 1 preserved, 0 unavailable, 1 unsupported, 1 failed",
        ),
      ).toBeTruthy();
    });
  });

  it("subscribes to onTrackWriteEvent on batch save and dispatches progress", async () => {
    render(<App />);
    await act(async () => { await Promise.resolve(); });

    // Open a library to load tracks
    await act(async () => {
      fireEvent.click(screen.getByText("Open Library"));
    });

    // Wait for FileGrid to render track rows
    let trackRows: HTMLElement[];
    await waitFor(() => {
      trackRows = screen.getAllByTestId(/^file-row-/);
      expect(trackRows.length).toBe(2);
    });

    // Multi-select both tracks (cmd+click each)
    await act(async () => { fireEvent.click(trackRows![0], { metaKey: true }); });
    await act(async () => { fireEvent.click(trackRows![1], { metaKey: true }); });

    // BatchEditor panel should be visible
    await waitFor(() => expect(screen.getByText("Batch Edit")).toBeTruthy());

    // Modify a field to make the form dirty (enables "Apply changes")
    const artistInput = screen.getByPlaceholderText(/Common artist/);
    await act(async () => {
      fireEvent.change(artistInput, { target: { value: "New Artist" } });
    });

    // Clear the spy to only count the handleBatchSave subscription
    const trackWriteSpy = window.api.onTrackWriteEvent as ReturnType<typeof vi.fn>;
    trackWriteSpy.mockClear();

    // Click "Apply changes" — now enabled because dirty=true
    await act(async () => {
      fireEvent.click(screen.getByText("Apply changes"));
    });

    // handleBatchSave must have subscribed via onTrackWriteEvent
    expect(trackWriteSpy).toHaveBeenCalledTimes(1);
    const progressCallback = trackWriteSpy.mock.calls[0][0] as (e: {
      current: number;
      total: number;
      message: string;
    }) => void;

    // Simulate a progress event as the Rust batch writer would emit
    await act(async () => {
      progressCallback({ current: 1, total: 2, message: "Writing 1/2" });
    });

    // writeTracks must have been called with both paths
    expect(window.api.writeTracks).toHaveBeenCalled();
    const writes = (window.api.writeTracks as ReturnType<typeof vi.fn>).mock
      .calls[0][0] as Array<{ path: string }>;
    expect(writes).toHaveLength(2);
    expect(writes[0].path).toContain("01.mp3");
    expect(writes[1].path).toContain("02.mp3");
  });

  it("batch disc field is split into discNumber/discTotal", async () => {
    render(<App />);
    await act(async () => {
      await Promise.resolve();
    });

    // Open library
    await act(async () => {
      fireEvent.click(screen.getByText("Open Library"));
    });

    let trackRows: HTMLElement[];
    await waitFor(() => {
      trackRows = screen.getAllByTestId(/^file-row-/);
      expect(trackRows.length).toBe(2);
    });

    // Multi-select both tracks
    await act(async () => {
      fireEvent.click(trackRows![0], { metaKey: true });
    });
    await act(async () => {
      fireEvent.click(trackRows![1], { metaKey: true });
    });
    await waitFor(() => expect(screen.getByText("Batch Edit")).toBeTruthy());

    // Set Disc to "1"
    const discInput = screen.getByPlaceholderText(/Disc number/);
    await act(async () => {
      fireEvent.change(discInput, { target: { value: "1" } });
    });

    // Click "Apply changes"
    await act(async () => {
      fireEvent.click(screen.getByText("Apply changes"));
    });

    await waitFor(() => {
      expect(window.api.writeTracks).toHaveBeenCalled();
      const writes = (window.api.writeTracks as ReturnType<typeof vi.fn>).mock
        .calls[0][0] as Array<{ path: string; fields: Record<string, unknown> }>;
      expect(writes).toHaveLength(2);
      // Each update must have discNumber, NOT a raw "disc" key
      for (const w of writes) {
        expect(w.fields).not.toHaveProperty("disc");
        expect(w.fields).toHaveProperty("discNumber", 1);
        expect(w.fields).not.toHaveProperty("discTotal");
      }
    });
  });

  it("batch disc field with total splits into discNumber and discTotal", async () => {
    render(<App />);
    await act(async () => {
      await Promise.resolve();
    });

    // Open library
    await act(async () => {
      fireEvent.click(screen.getByText("Open Library"));
    });

    let trackRows: HTMLElement[];
    await waitFor(() => {
      trackRows = screen.getAllByTestId(/^file-row-/);
      expect(trackRows.length).toBe(2);
    });

    // Multi-select both tracks
    await act(async () => {
      fireEvent.click(trackRows![0], { metaKey: true });
    });
    await act(async () => {
      fireEvent.click(trackRows![1], { metaKey: true });
    });
    await waitFor(() => expect(screen.getByText("Batch Edit")).toBeTruthy());

    // Set Disc to "1/2"
    const discInput = screen.getByPlaceholderText(/Disc number/);
    await act(async () => {
      fireEvent.change(discInput, { target: { value: "1/2" } });
    });

    // Click "Apply changes"
    await act(async () => {
      fireEvent.click(screen.getByText("Apply changes"));
    });

    await waitFor(() => {
      expect(window.api.writeTracks).toHaveBeenCalled();
      const writes = (window.api.writeTracks as ReturnType<typeof vi.fn>).mock
        .calls[0][0] as Array<{ path: string; fields: Record<string, unknown> }>;
      expect(writes).toHaveLength(2);
      for (const w of writes) {
        expect(w.fields).not.toHaveProperty("disc");
        expect(w.fields).toHaveProperty("discNumber", 1);
        expect(w.fields).toHaveProperty("discTotal", 2);
      }
    });
  });

  it("cleans up progress listener after batch save completes", async () => {
    const disposerSpy = vi.fn();
    (window.api.onTrackWriteEvent as ReturnType<typeof vi.fn>).mockReturnValue(disposerSpy);

    render(<App />);
    await act(async () => { await Promise.resolve(); });

    // Open library
    await act(async () => { fireEvent.click(screen.getByText("Open Library")); });

    let trackRows: HTMLElement[];
    await waitFor(() => {
      trackRows = screen.getAllByTestId(/^file-row-/);
      expect(trackRows.length).toBe(2);
    });

    // Multi-select both tracks
    await act(async () => { fireEvent.click(trackRows![0], { metaKey: true }); });
    await act(async () => { fireEvent.click(trackRows![1], { metaKey: true }); });
    await waitFor(() => expect(screen.getByText("Batch Edit")).toBeTruthy());

    // Modify a field to enable "Apply changes"
    const artistInput = screen.getByPlaceholderText(/Common artist/);
    await act(async () => {
      fireEvent.change(artistInput, { target: { value: "New Artist" } });
    });

    // Click "Apply changes"
    await act(async () => {
      fireEvent.click(screen.getByText("Apply changes"));
    });

    // After the save resolves, the disposer must have been called
    await waitFor(() => {
      expect(disposerSpy).toHaveBeenCalled();
    });
  });
});

describe("App — modification history", () => {
  it("does not bind Cmd/Ctrl+Z and restores only right-panel-owned fields", async () => {
    const path = "/music/Test Album/01.mp3";
    const writeTrack = window.api.writeTrack as ReturnType<typeof vi.fn>;
    writeTrack
      .mockResolvedValueOnce(makeTrack(path, { title: "New title" }))
      .mockResolvedValueOnce(makeTrack(path, { title: "Old title" }));

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    const row = (await screen.findAllByTestId(/^file-row-/))[0];
    fireEvent.click(row);
    const titleInput = await screen.findByPlaceholderText("Track title");
    fireEvent.change(titleInput, { target: { value: "New title" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));

    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(1));
    fireEvent.keyDown(window, { key: "z", metaKey: true });
    expect(writeTrack).toHaveBeenCalledTimes(1);

    fireEvent.click(
      screen.getByRole("button", { name: "Undo latest modification" }),
    );
    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(2));
    expect(writeTrack.mock.calls[1]).toEqual([path, { title: expect.any(String) }]);
    expect(writeTrack.mock.calls[1][1]).not.toHaveProperty("artists");
  });

  it("captures and restores complete Extra Tags through the native API", async () => {
    const path = "/music/Test Album/01.mp3";
    (window.api.showTrackContextMenu as ReturnType<typeof vi.fn>).mockResolvedValue(
      "extra-tags",
    );
    (window.api.readExtraTags as ReturnType<typeof vi.fn>)
      .mockResolvedValueOnce([
        { key: "MOOD", value: "Calm", source: "Vorbis" },
      ])
      .mockResolvedValueOnce([
        { key: "MOOD", value: "Calm", source: "Vorbis" },
      ])
      .mockResolvedValueOnce([
        { key: "MOOD", value: "Bright", source: "Vorbis" },
      ])
      .mockResolvedValueOnce([
        { key: "MOOD", value: "Calm", source: "Vorbis" },
      ]);
    const writeExtraTags = window.api.writeExtraTags as ReturnType<typeof vi.fn>;
    writeExtraTags.mockResolvedValue(makeTrack(path));

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    const row = (await screen.findAllByTestId(/^file-row-/))[0];
    fireEvent.contextMenu(row);

    const valueInput = await screen.findByDisplayValue("Calm");
    fireEvent.change(valueInput, { target: { value: "Bright" } });
    fireEvent.click(screen.getByRole("button", { name: "Save Changes" }));
    await waitFor(() => expect(writeExtraTags).toHaveBeenCalledTimes(1));

    fireEvent.click(
      screen.getByRole("button", { name: "Undo latest modification" }),
    );
    await waitFor(() => expect(writeExtraTags).toHaveBeenCalledTimes(2));
    expect(writeExtraTags.mock.calls[1]).toEqual([
      path,
      [{ key: "MOOD", value: "Calm" }],
    ]);
  });

  it("records and reverts successful files from a partially failed Batch Extra Tags save", async () => {
    const paths = [
      "/music/Test Album/01.mp3",
      "/music/Test Album/02.mp3",
    ];
    const tagState = new Map(
      paths.map((path) => [path, [{ key: "MOOD", value: "Calm" }]]),
    );
    (window.api.showTrackContextMenu as ReturnType<typeof vi.fn>).mockResolvedValue(
      "extra-tags",
    );
    (window.api.readExtraTags as ReturnType<typeof vi.fn>).mockImplementation(
      async (path: string) =>
        (tagState.get(path) ?? []).map((tag) => ({ ...tag, source: "Vorbis" })),
    );
    (window.api.writeExtraTagsBatch as ReturnType<typeof vi.fn>).mockImplementation(
      async (updates: Array<{ path: string; tags: Array<{ key: string; value: string }> }>) => {
        tagState.set(updates[0].path, updates[0].tags);
        throw new Error("second file failed");
      },
    );
    const writeExtraTags = window.api.writeExtraTags as ReturnType<typeof vi.fn>;
    writeExtraTags.mockImplementation(
      async (path: string, tags: Array<{ key: string; value: string }>) => {
        tagState.set(path, tags);
        return makeTrack(path);
      },
    );

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    const rows = await screen.findAllByTestId(/^file-row-/);
    fireEvent.click(rows[0], { metaKey: true });
    fireEvent.click(rows[1], { metaKey: true });
    fireEvent.contextMenu(rows[0]);

    const valueInput = await screen.findByDisplayValue("Calm");
    fireEvent.change(valueInput, { target: { value: "Bright" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply to 2 files" }));
    await screen.findByText("second file failed");

    fireEvent.click(
      screen.getByRole("button", { name: "Undo latest modification" }),
    );
    await waitFor(() => expect(writeExtraTags).toHaveBeenCalledOnce());
    expect(writeExtraTags).toHaveBeenCalledWith(paths[0], [
      { key: "MOOD", value: "Calm" },
    ]);
  });

  it("keeps completed albums revertible when a later auto-tag start fails", async () => {
    const albums = ["/music/Album One", "/music/Album Two"];
    const modifiedAlbums = new Set<string>();
    (window.api.scanLibrary as ReturnType<typeof vi.fn>).mockResolvedValue(
      albums.map((path) => ({
        path,
        name: path.split("/").at(-1)!,
        artistHint: "",
        albumHint: "",
        trackCount: 2,
      })),
    );
    (window.api.readAlbum as ReturnType<typeof vi.fn>).mockImplementation(
      async (albumPath: string) => ({
        path: albumPath,
        name: albumPath.split("/").at(-1)!,
        artistHint: "",
        albumHint: "",
        status: "complete",
        tracks: [1, 2].map((number) =>
          makeTrack(`${albumPath}/0${number}.mp3`, {
            title: modifiedAlbums.has(albumPath)
              ? `Tagged ${number}`
              : `Original ${number}`,
          }),
        ),
        coverInfo: { path: null, source: "missing", dataUrl: null },
      }),
    );
    (window.api.autoTagAlbum as ReturnType<typeof vi.fn>).mockImplementation(
      async (albumPath: string) => {
        if (albumPath === albums[1]) throw new Error("could not start second album");
        modifiedAlbums.add(albumPath);
        return "task-one";
      },
    );
    (window.api.getTaskProgress as ReturnType<typeof vi.fn>).mockResolvedValue({
      status: "completed",
      taskId: "task-one",
      progress: 1,
      total: 1,
      message: "Done",
      result: null,
    });
    const writeTrack = window.api.writeTrack as ReturnType<typeof vi.fn>;
    writeTrack.mockImplementation(async (path: string, fields: Record<string, unknown>) =>
      makeTrack(path, fields as Partial<TrackData>),
    );

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    await waitFor(() => expect(screen.getAllByTestId(/^file-row-/)).toHaveLength(4));
    fireEvent.click(screen.getByText("Auto-Tag"));
    await screen.findByText("could not start second album");

    fireEvent.click(
      screen.getByRole("button", { name: "Undo latest modification" }),
    );
    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(2));
    expect(writeTrack.mock.calls.map((call) => call[0])).toEqual([
      `${albums[0]}/01.mp3`,
      `${albums[0]}/02.mp3`,
    ]);
  });

  it("records readable auto-tag changes when another album readback fails", async () => {
    const albums = ["/music/Unreadable", "/music/Readable"];
    const modifiedAlbums = new Set<string>();
    const readCounts = new Map<string, number>();
    (window.api.scanLibrary as ReturnType<typeof vi.fn>).mockResolvedValue(
      albums.map((path) => ({
        path,
        name: path.split("/").at(-1)!,
        artistHint: "",
        albumHint: "",
        trackCount: 2,
      })),
    );
    (window.api.readAlbum as ReturnType<typeof vi.fn>).mockImplementation(
      async (albumPath: string) => {
        const count = (readCounts.get(albumPath) ?? 0) + 1;
        readCounts.set(albumPath, count);
        if (albumPath === albums[0] && count > 1) {
          throw new Error("readback unavailable");
        }
        return {
          path: albumPath,
          name: albumPath.split("/").at(-1)!,
          artistHint: "",
          albumHint: "",
          status: "complete",
          tracks: [1, 2].map((number) =>
            makeTrack(`${albumPath}/0${number}.mp3`, {
              title: modifiedAlbums.has(albumPath)
                ? `Tagged ${number}`
                : `Original ${number}`,
            }),
          ),
          coverInfo: { path: null, source: "missing", dataUrl: null },
        };
      },
    );
    (window.api.autoTagAlbum as ReturnType<typeof vi.fn>).mockImplementation(
      async (albumPath: string) => {
        modifiedAlbums.add(albumPath);
        return `task-${albumPath}`;
      },
    );
    (window.api.getTaskProgress as ReturnType<typeof vi.fn>).mockResolvedValue({
      status: "completed",
      taskId: "task",
      progress: 1,
      total: 1,
      message: "Done",
      result: null,
    });
    const writeTrack = window.api.writeTrack as ReturnType<typeof vi.fn>;
    writeTrack.mockImplementation(async (path: string, fields: Record<string, unknown>) =>
      makeTrack(path, fields as Partial<TrackData>),
    );

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    await waitFor(() => expect(screen.getAllByTestId(/^file-row-/)).toHaveLength(4));
    fireEvent.click(screen.getByText("Auto-Tag"));
    await screen.findByText(/Auto-tag readback failed.*readback unavailable/);

    fireEvent.click(
      screen.getByRole("button", { name: "Undo latest modification" }),
    );
    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(2));
    expect(writeTrack.mock.calls.map((call) => call[0])).toEqual([
      `${albums[1]}/01.mp3`,
      `${albums[1]}/02.mp3`,
    ]);
  });

  it.each(["global undo", "album review"])("uses the native full-recovery record from %s", async (action) => {
    const review = { id: "native-review", albumPath: "/music/Test Album", outcome: "applied" as const, decision: "pending" as const, result: {}, before: { tracks: [], artworks: [], errors: [] }, after: { tracks: [], artworks: [], errors: [] }, canRevert: true, errors: [] };
    window.api.getAutoTagReview = vi.fn().mockResolvedValue(review);
    window.api.revertAutoTagReview = vi.fn().mockResolvedValue({ ...review, decision: "reverted", canRevert: false });
    window.api.listAutoTagReviews = vi.fn().mockResolvedValue([review]);
    vi.mocked(window.api.autoTagAlbum).mockResolvedValue("native-task");
    vi.mocked(window.api.getTaskProgress).mockResolvedValue({ taskId: "native-task", status: "completed", progress: 9, total: 9, message: "Applied", result: { reviewId: "native-review" } });
    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    await waitFor(() => expect(screen.getAllByTestId(/^file-row-/)).toHaveLength(2));
    fireEvent.click(screen.getByText("Auto-Tag"));
    await screen.findByRole("button", { name: "Review album" });
    await waitFor(() => expect(vi.mocked(window.api.getAutoTagReview)).toHaveBeenCalledWith("native-review"));
    const undo = screen.getByRole("button", { name: "Undo latest modification" });
    await waitFor(() => expect((undo as HTMLButtonElement).disabled).toBe(false));
    if (action === "global undo") {
      fireEvent.click(screen.getByRole("button", { name: "Done" }));
      fireEvent.click(undo);
    } else {
      vi.spyOn(window, "confirm").mockReturnValue(true);
      fireEvent.click(screen.getByRole("button", { name: "Review album" }));
      fireEvent.click(await screen.findByRole("button", { name: "Revert album" }));
    }
    await waitFor(() => expect(window.api.revertAutoTagReview).toHaveBeenCalledWith("native-review"));
    expect(window.api.writeTrack).not.toHaveBeenCalled();
    await waitFor(() => expect((undo as HTMLButtonElement).disabled).toBe(true));
    vi.restoreAllMocks();
  });

  it("shows needs-review as a warning without readback or undo creation", async () => {
    (window.api.autoTagAlbum as ReturnType<typeof vi.fn>).mockResolvedValue(
      "task-review",
    );
    (window.api.getTaskProgress as ReturnType<typeof vi.fn>).mockResolvedValue({
      status: "needs_review",
      taskId: "task-review",
      progress: 9,
      total: 9,
      message: "Needs review — AI validation failed",
      result: {
        outcome: "needs_review",
        written: 0,
        reasonCode: "ai_validation_failed",
      },
    } as TaskProgress);

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    await waitFor(() => expect(screen.getAllByTestId(/^file-row-/)).toHaveLength(2));
    const readsBeforeTag = (window.api.readAlbum as ReturnType<typeof vi.fn>).mock.calls.length;

    fireEvent.click(screen.getByText("Auto-Tag"));

    await screen.findByText(
      "Needs review (1): Test Album: ai_validation_failed",
      {},
      { timeout: 3_000 },
    );
    // One pre-write snapshot read is required before authority is known; the
    // needs-review album must not trigger the post-task readback used for undo.
    expect(window.api.readAlbum).toHaveBeenCalledTimes(readsBeforeTag + 1);
    expect(
      (screen.getByRole("button", {
        name: "Undo latest modification",
      }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });

  it("reopens native auto-tag evidence from the title bar", async () => {
    const review = {
      id: "offline-review",
      albumPath: "/music/Offline Album",
      outcome: "needs_review" as const,
      decision: "pending" as const,
      result: { reasonCode: "provider_unavailable" },
      before: { tracks: [], artworks: [], errors: [] },
      after: { tracks: [], artworks: [], errors: [] },
      canRevert: false,
      errors: [],
    };
    window.api.listAutoTagReviews = vi.fn().mockResolvedValue([review]);

    render(<App />);
    fireEvent.click(screen.getByRole("button", { name: "Results" }));

    expect(await screen.findByText("Awaiting review")).toBeTruthy();
    expect(window.api.listAutoTagReviews).toHaveBeenCalledOnce();
  });

  it("clears previous auto-tag results when opening another library", async () => {
    const openFolderDialog = window.api.openFolderDialog as ReturnType<typeof vi.fn>;
    const clearAutoTagReviews = window.api.clearAutoTagReviews as ReturnType<typeof vi.fn>;
    openFolderDialog
      .mockResolvedValueOnce("/music")
      .mockResolvedValueOnce("/other-artist");
    vi.mocked(window.api.autoTagAlbum).mockResolvedValue("auto-tag-task");
    vi.mocked(window.api.getTaskProgress).mockResolvedValue({
      status: "completed",
      taskId: "auto-tag-task",
      progress: 1,
      total: 1,
      message: "Applied",
      result: null,
    });

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    await waitFor(() => expect(screen.getAllByTestId(/^file-row-/)).toHaveLength(2));

    fireEvent.click(screen.getByText("Auto-Tag"));
    await screen.findByRole("dialog", { name: "Auto-tag summary" });
    expect(screen.getByText("/music/Test Album")).toBeTruthy();
    expect(clearAutoTagReviews).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByText("Open Library"));

    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Auto-tag summary" })).toBeNull();
    });
    expect(openFolderDialog).toHaveBeenCalledTimes(2);
    expect(clearAutoTagReviews).toHaveBeenCalledTimes(3);
  });

  it("removes reset auto-tag reviews from Undo history", async () => {
    const review = {
      id: "reset-review",
      albumPath: "/music/Test Album",
      outcome: "applied" as const,
      decision: "pending" as const,
      result: {},
      before: { tracks: [], artworks: [], errors: [] },
      after: { tracks: [], artworks: [], errors: [] },
      canRevert: true,
      errors: [],
    };
    window.api.getAutoTagReview = vi.fn().mockResolvedValue(review);
    vi.mocked(window.api.autoTagAlbum).mockResolvedValue("reset-task");
    vi.mocked(window.api.getTaskProgress).mockResolvedValue({
      taskId: "reset-task",
      status: "completed",
      progress: 1,
      total: 1,
      message: "Applied",
      result: { reviewId: review.id },
    });

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    await screen.findAllByTestId(/^file-row-/);
    fireEvent.click(screen.getByText("Auto-Tag"));
    await screen.findByRole("dialog", { name: "Auto-tag summary" });
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    const undo = screen.getByRole("button", { name: "Undo latest modification" });
    await waitFor(() => expect((undo as HTMLButtonElement).disabled).toBe(false));

    fireEvent.click(screen.getByText("Open Library"));

    await waitFor(() => expect((undo as HTMLButtonElement).disabled).toBe(true));
  });

  it("starts only one auto-tag batch while reset is pending", async () => {
    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    await screen.findAllByTestId(/^file-row-/);

    let resolveClear: (() => void) | undefined;
    window.api.clearAutoTagReviews = vi.fn(
      () => new Promise<void>((resolve) => { resolveClear = resolve; }),
    );

    fireEvent.click(screen.getByText("Auto-Tag"));
    fireEvent.click(screen.getByText("Auto-Tag"));
    expect(window.api.clearAutoTagReviews).toHaveBeenCalledOnce();

    resolveClear?.();
    await waitFor(() => expect(window.api.autoTagAlbum).toHaveBeenCalledOnce());
  });

  it("reverts an older history point newest-first after confirmation", async () => {
    const path = "/music/Test Album/01.mp3";
    const originalTitle = makeTrack(path).title;
    const writeTrack = window.api.writeTrack as ReturnType<typeof vi.fn>;
    writeTrack
      .mockResolvedValueOnce(makeTrack(path, { title: "First edit" }))
      .mockResolvedValueOnce(makeTrack(path, { title: "Second edit" }))
      .mockResolvedValueOnce(makeTrack(path, { title: "First edit" }))
      .mockResolvedValueOnce(makeTrack(path, { title: originalTitle }));
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    fireEvent.click((await screen.findAllByTestId(/^file-row-/))[0]);

    let titleInput = await screen.findByPlaceholderText("Track title");
    fireEvent.change(titleInput, { target: { value: "First edit" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));
    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(1));

    titleInput = await screen.findByPlaceholderText("Track title");
    fireEvent.change(titleInput, { target: { value: "Second edit" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));
    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(2));

    fireEvent.click(
      screen.getByRole("button", { name: "Open modification history" }),
    );
    fireEvent.click(screen.getAllByRole("menuitem")[1]);

    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(4));
    expect(confirm).toHaveBeenCalledOnce();
    expect(writeTrack.mock.calls[2]).toEqual([path, { title: "First edit" }]);
    expect(writeTrack.mock.calls[3]).toEqual([path, { title: originalTitle }]);
    confirm.mockRestore();
  });

  it("keeps a failed revert retryable and removes it after a successful retry", async () => {
    const path = "/music/Test Album/01.mp3";
    const writeTrack = window.api.writeTrack as ReturnType<typeof vi.fn>;
    writeTrack
      .mockResolvedValueOnce(makeTrack(path, { title: "New title" }))
      .mockRejectedValueOnce(new Error("disk full"))
      .mockResolvedValueOnce(makeTrack(path));

    render(<App />);
    fireEvent.click(screen.getByText("Open Library"));
    fireEvent.click((await screen.findAllByTestId(/^file-row-/))[0]);
    const titleInput = await screen.findByPlaceholderText("Track title");
    fireEvent.change(titleInput, { target: { value: "New title" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply Changes" }));
    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(1));

    const undo = screen.getByRole("button", { name: "Undo latest modification" });
    fireEvent.click(undo);
    await screen.findByText(/Revert stopped after 1 file\(s\) failed/);
    expect(undo.getAttribute("disabled")).toBeNull();

    fireEvent.click(undo);
    await waitFor(() => expect(writeTrack).toHaveBeenCalledTimes(3));
    await waitFor(() => expect(undo.getAttribute("disabled")).not.toBeNull());
  });
});

describe("App — cover removal", () => {
  beforeEach(() => {
    // Override cover-related mocks for this block: show a cover so the
    // Remove button renders, and make the remove API succeed by default.
    (window.api.getCoverDataUrl as ReturnType<typeof vi.fn>).mockResolvedValue(
      "data:image/jpeg;base64,cover123",
    );
    (window.api.removeCover as ReturnType<typeof vi.fn>).mockResolvedValue(true);
  });

  it("removes cover and updates UI when Remove is clicked", async () => {
    render(<App />);
    await act(async () => {
      await Promise.resolve();
    });

    // Open library
    await act(async () => {
      fireEvent.click(screen.getByText("Open Library"));
    });

    // Wait for tracks to appear
    let trackRows: HTMLElement[];
    await waitFor(() => {
      trackRows = screen.getAllByTestId(/^file-row-/);
      expect(trackRows.length).toBe(2);
    });

    // Click a single track (no modifier key) to open MetadataEditor
    await act(async () => {
      fireEvent.click(trackRows![0]);
    });

    // Wait for cover fetch to resolve and cover image to appear
    await waitFor(
      () => {
        expect(screen.getByAltText("Cover art")).toBeTruthy();
      },
      { timeout: 2000 },
    );

    // Remove button must be visible while cover is present
    const removeButton = screen.getByText(/Remove/);
    expect(removeButton).toBeTruthy();

    // Click Remove
    await act(async () => {
      fireEvent.click(removeButton);
    });

    // After removal: IPC called, cover placeholder shows, Remove button gone
    await waitFor(() => {
      expect(window.api.removeCover).toHaveBeenCalledWith("/music/Test Album");
      expect(screen.getByText(/No cover/)).toBeTruthy();
      expect(screen.queryByText(/Remove/)).toBeNull();
    });
  });

  it("shows error when remove cover returns false", async () => {
    (window.api.removeCover as ReturnType<typeof vi.fn>).mockResolvedValue(false);

    render(<App />);
    await act(async () => {
      await Promise.resolve();
    });

    // Open library
    await act(async () => {
      fireEvent.click(screen.getByText("Open Library"));
    });

    let trackRows: HTMLElement[];
    await waitFor(() => {
      trackRows = screen.getAllByTestId(/^file-row-/);
      expect(trackRows.length).toBe(2);
    });

    // Click a single track
    await act(async () => {
      fireEvent.click(trackRows![0]);
    });

    // Wait for cover to appear
    await waitFor(
      () => {
        expect(screen.getByAltText("Cover art")).toBeTruthy();
      },
      { timeout: 2000 },
    );

    // Click Remove
    await act(async () => {
      fireEvent.click(screen.getByText(/Remove/));
    });

    // Error message must appear from the return-value check (not the catch)
    await waitFor(() => {
      expect(screen.getByText("Failed to remove cover art")).toBeTruthy();
    });
  });

  it("shows error when remove cover throws", async () => {
    (window.api.removeCover as ReturnType<typeof vi.fn>).mockRejectedValue(
      new Error("remove failed"),
    );

    render(<App />);
    await act(async () => {
      await Promise.resolve();
    });

    // Open library
    await act(async () => {
      fireEvent.click(screen.getByText("Open Library"));
    });

    let trackRows: HTMLElement[];
    await waitFor(() => {
      trackRows = screen.getAllByTestId(/^file-row-/);
      expect(trackRows.length).toBe(2);
    });

    // Click a single track
    await act(async () => {
      fireEvent.click(trackRows![0]);
    });

    // Wait for cover to appear
    await waitFor(
      () => {
        expect(screen.getByAltText("Cover art")).toBeTruthy();
      },
      { timeout: 2000 },
    );

    // Click Remove
    await act(async () => {
      fireEvent.click(screen.getByText(/Remove/));
    });

    // Error message must appear from the catch branch
    await waitFor(() => {
      expect(screen.getByText("Failed to remove cover art")).toBeTruthy();
    });
  });
});

describe("App — auto-tag artwork refresh", () => {
  it("evicts a cached missing cover and refetches the active album after auto-tag", async () => {
    const getCoverDataUrl = window.api
      .getCoverDataUrl as ReturnType<typeof vi.fn>;
    getCoverDataUrl.mockResolvedValue(null);
    (window.api.autoTagAlbum as ReturnType<typeof vi.fn>).mockResolvedValue(
      "auto-tag-1",
    );

    render(<App />);
    await act(async () => {
      fireEvent.click(screen.getByText("Open Library"));
    });

    let trackRows: HTMLElement[];
    await waitFor(() => {
      trackRows = screen.getAllByTestId(/^file-row-/);
      expect(trackRows.length).toBe(2);
    });

    await act(async () => {
      fireEvent.click(trackRows![0]);
    });
    await waitFor(() => {
      expect(getCoverDataUrl).toHaveBeenCalled();
      expect(screen.getByText(/No cover/)).toBeTruthy();
    });

    getCoverDataUrl.mockClear();
    getCoverDataUrl.mockResolvedValue(
      "data:image/jpeg;base64,auto-tag-cover",
    );

    await act(async () => {
      fireEvent.click(screen.getByText("Auto-Tag"));
    });

    await waitFor(() => {
      expect(getCoverDataUrl).toHaveBeenCalledWith(
        "/music/Test Album",
        "/music/Test Album/01.mp3",
      );
      expect(screen.getByAltText("Cover art")).toBeTruthy();
    });
  });
});
