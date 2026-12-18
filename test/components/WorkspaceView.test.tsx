// @vitest-environment jsdom
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { WorkspaceView } from "../../src/web/WorkspaceView";
import type { DirectoryData, TrackData } from "../../src/shared/desktop-api";
import { installDialogPolyfill } from "../helpers/dialog";

beforeAll(installDialogPolyfill);

afterEach(cleanup);

function makeTrack(path: string, title: string): TrackData {
  return {
    path,
    title,
    artist: "Artist",
    artists: ["Artist"],
    album: "Album",
    albumArtist: "Artist",
    albumArtists: ["Artist"],
    trackNumber: 1,
    trackTotal: 1,
    discNumber: null,
    discTotal: null,
    year: "2024",
    genre: "Rock",
    composer: null,
    comment: null,
    description: null,
    lyrics: null,
    compilation: null,
    musicbrainzTrackId: null,
    musicbrainzAlbumId: null,
    musicbrainzArtistId: null,
    discogsArtistId: null,
    discogsReleaseId: null,
    hasCover: false,
    sizeBytes: 1,
    bitrate: 128000,
    sampleRate: 44100,
    codec: "mp3",
    duration: 180,
  };
}

function directory(path: string, subdirs: DirectoryData["subdirs"], tracks: TrackData[] = []): DirectoryData {
  return {
    path,
    name: path.split("/").pop() ?? "",
    subdirs,
    tracks,
    audioCount: tracks.length,
  };
}

describe("WorkspaceView", () => {
  it("keeps the folder tree populated when arriving directly at an album during startup", async () => {
    const rootPath = "/music/Artist";
    const albumPath = `${rootPath}/Album`;
    const album = directory(albumPath, [], [makeTrack(`${albumPath}/01.mp3`, "Requested track")]);
    let resolveInitialAlbum!: (value: DirectoryData) => void;
    const initialAlbumRead = new Promise<DirectoryData>((resolve) => { resolveInitialAlbum = resolve; });
    let albumReads = 0;
    const readDirectory = vi.fn(async (path: string) => {
      if (path === rootPath) return directory(rootPath, [{ name: "Album", path: albumPath, isDirectory: true }]);
      albumReads += 1;
      return albumReads === 1 ? initialAlbumRead : album;
    });
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory,
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];
    render(<WorkspaceView api={api} openAlbumPath={albumPath} loadReleases={() => Promise.resolve({ releases: [] })} />);
    await waitFor(() => expect(readDirectory).toHaveBeenCalledWith(albumPath));
    await act(async () => { resolveInitialAlbum(album); });

    await screen.findByRole("heading", { name: "Album", exact: true });
    expect(within(screen.getByTestId("directory-tree"))
      .getByRole("button", { name: "Album", exact: true })).toBeTruthy();
  });

  it("returns the retained library selector to the first library on Monitoring drill-in", async () => {
    const firstRoot = "/music/First";
    const secondRoot = "/music/Second";
    const albumPath = `${firstRoot}/Requested Album`;
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([
        { id: "first", name: "First", path: firstRoot },
        { id: "second", name: "Second", path: secondRoot },
      ]),
      readDirectory: vi.fn(async (path: string) => directory(path, [],
        path === albumPath ? [makeTrack(`${path}/01.mp3`, "Requested track")] : [],
      )),
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];
    const props = { api, loadReleases: () => Promise.resolve({ releases: [] }) };
    const view = render(<WorkspaceView {...props} />);
    const picker = await screen.findByLabelText("Library");
    fireEvent.change(picker, { target: { value: "1" } });
    await screen.findByRole("heading", { name: "Second", exact: true });

    view.rerender(<WorkspaceView {...props} openAlbumPath={albumPath} />);

    await screen.findByText("Requested track");
    expect(picker).toHaveProperty("value", "0");
    expect(within(screen.getByRole("navigation", { name: "Current folder" }))
      .getByRole("button", { name: "First", exact: true })).toBeTruthy();
  });

  it.each(["success", "failure"] as const)("ignores a stale directory %s after a newer Monitoring request", async (outcome) => {
    const rootPath = "/music/Artist";
    const oldPath = `${rootPath}/Old Album`;
    const newPath = `${rootPath}/Requested Album`;
    let resolveOld!: (value: DirectoryData) => void;
    let rejectOld!: (reason: Error) => void;
    const oldRead = new Promise<DirectoryData>((resolve, reject) => {
      resolveOld = resolve;
      rejectOld = reject;
    });
    const readDirectory = vi.fn(async (path: string) => {
      if (path === oldPath) return oldRead;
      return directory(path, [], path === newPath
        ? [makeTrack(`${path}/01.mp3`, "Requested track")] : []);
    });
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory,
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];
    const props = { api, loadReleases: () => Promise.resolve({ releases: [] }) };
    const view = render(<WorkspaceView {...props} />);
    await screen.findByTestId("workspace");
    view.rerender(<WorkspaceView {...props} openAlbumPath={oldPath} />);
    await waitFor(() => expect(readDirectory).toHaveBeenCalledWith(oldPath));
    view.rerender(<WorkspaceView {...props} openAlbumPath={newPath} />);
    await screen.findByText("Requested track");

    await act(async () => {
      if (outcome === "success") resolveOld(directory(oldPath, [], [makeTrack(`${oldPath}/01.mp3`, "Old track")]));
      else rejectOld(new Error("Stale read failed"));
    });

    expect(screen.getByRole("heading", { name: "Requested Album", exact: true })).toBeTruthy();
    expect(screen.getByText("Requested track")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("keeps an aggregated root identified as a folder instead of naming one mixed album", async () => {
    const rootPath = "/music/Artist";
    const albumEntries = ["Album A", "Album B"].map((name) => ({
      name,
      path: `${rootPath}/${name}`,
      isDirectory: true,
    }));
    const root = directory(rootPath, albumEntries);
    const albumTracks = albumEntries.map((entry, index) =>
      makeTrack(`${entry.path}/0${index + 1}.mp3`, `Track ${index + 1}`),
    );
    albumTracks[0].album = "Album A";
    albumTracks[1].album = "Album B";
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory: vi.fn(async (path: string) => {
        if (path === rootPath) return root;
        const index = albumEntries.findIndex((entry) => entry.path === path);
        return directory(path, [], [albumTracks[index]]);
      }),
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];

    render(<WorkspaceView api={api} loadReleases={() => Promise.resolve({ releases: [] })} />);

    const identity = await screen.findByTestId("workspace-identity");
    expect(identity.getAttribute("data-kind")).toBe("library");
    expect(identity.textContent).toContain("Artist");
    expect(identity.textContent).toContain("2 tracks");
    expect(identity.textContent).not.toContain("Album A");
    expect(identity.textContent).not.toContain("Album B");
    expect((screen.getByTestId("tools-search") as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getAllByTestId("workspace-row")).toHaveLength(2);
  });

  it("keeps track tools available for a non-root folder with its own tracks and artwork folder", async () => {
    const rootPath = "/music/Artist";
    const albumPath = `${rootPath}/Album`;
    const artworkPath = `${albumPath}/Artwork`;
    const root = directory(rootPath, [{ name: "Album", path: albumPath, isDirectory: true }]);
    const album = directory(
      albumPath,
      [{ name: "Artwork", path: artworkPath, isDirectory: true }],
      [makeTrack(`${albumPath}/01.mp3`, "Track")],
    );
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory: vi.fn(async (path: string) =>
        path === rootPath ? root : path === albumPath ? album : directory(artworkPath, []),
      ),
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];

    render(<WorkspaceView api={api} loadReleases={() => Promise.resolve({ releases: [] })} />);
    const tree = await screen.findByTestId("directory-tree");
    fireEvent.click(within(tree).getByRole("button", { name: "Album" }));

    expect((await screen.findByTestId("workspace-identity")).getAttribute("data-kind")).toBe("folder");
    expect((screen.getByTestId("tools-search") as HTMLButtonElement).disabled).toBe(false);
    expect((screen.getByTestId("tools-number") as HTMLButtonElement).disabled).toBe(false);
    expect((screen.getByTestId("tools-convert") as HTMLButtonElement).disabled).toBe(false);
  });

  it("reopens an album when Monitoring requests it again after another folder", async () => {
    const rootPath = "/music/Artist";
    const albumPath = `${rootPath}/A Gift From A Virgo`;
    const otherPath = `${rootPath}/Other Album`;
    const root = directory(rootPath, [
      { name: "A Gift From A Virgo", path: albumPath, isDirectory: true },
      { name: "Other Album", path: otherPath, isDirectory: true },
    ]);
    const readDirectory = vi.fn(async (path: string) =>
      path === rootPath
        ? root
        : directory(path, [], [makeTrack(`${path}/01.mp3`, "Track")]),
    );
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory,
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];
    const props = { api, loadReleases: () => Promise.resolve({ releases: [] }) };
    const view = render(<WorkspaceView {...props} openAlbumPath={albumPath} />);

    await waitFor(() => {
      expect(readDirectory.mock.calls.filter(([path]) => path === albumPath)).toHaveLength(2);
    });
    view.rerender(<WorkspaceView {...props} openAlbumPath={null} />);
    const tree = await screen.findByTestId("directory-tree");
    fireEvent.click(within(tree).getByRole("button", { name: "Other Album" }));
    await waitFor(() => {
      expect(readDirectory.mock.calls.filter(([path]) => path === otherPath)).toHaveLength(2);
    });

    view.rerender(<WorkspaceView {...props} openAlbumPath={albumPath} />);

    await waitFor(() => {
      expect(readDirectory.mock.calls.filter(([path]) => path === albumPath)).toHaveLength(3);
    });
  });

  it("collapses the folder browser when the viewport becomes mobile", async () => {
    const rootPath = "/music/Artist";
    const root = directory(rootPath, []);
    let matches = true;
    const listeners: EventListener[] = [];
    const mediaQuery = {
      get matches() { return matches; },
      media: "(min-width: 901px)",
      addEventListener: vi.fn((_type: string, listener: EventListenerOrEventListenerObject) => {
        listeners.push(listener as EventListener);
      }),
      removeEventListener: vi.fn(),
    } as unknown as MediaQueryList;
    const originalDescriptor = Object.getOwnPropertyDescriptor(window, "matchMedia");
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      value: vi.fn(() => mediaQuery),
    });
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory: vi.fn().mockResolvedValue(root),
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];

    try {
      render(<WorkspaceView api={api} loadReleases={() => Promise.resolve({ releases: [] })} />);
      const disclosure = await screen.findByTestId("folder-disclosure") as HTMLDetailsElement;
      expect(disclosure.open).toBe(true);

      matches = false;
      act(() => {
        for (const listener of listeners) listener(new Event("change"));
      });

      expect(disclosure.open).toBe(false);
    } finally {
      if (originalDescriptor) Object.defineProperty(window, "matchMedia", originalDescriptor);
      else Reflect.deleteProperty(window, "matchMedia");
    }
  });

  it("shows loaded album details and keeps every selected-track field in the adjacent inspector", async () => {
    const rootPath = "/music/Artist";
    const albumPath = `${rootPath}/4 (Deluxe Edition)`;
    const albumEntry = { name: "4 (Deluxe Edition)", path: albumPath, isDirectory: true };
    const root = directory(rootPath, [albumEntry]);
    const albumTrack = makeTrack(`${albumPath}/01.mp3`, "Track title");
    albumTrack.album = "4";
    albumTrack.year = "2024";
    albumTrack.trackNumber = 17;
    const coverDataUrl = "data:image/png;base64,loaded-cover";
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory: vi.fn(async (path: string) =>
        path === rootPath ? root : directory(albumPath, [], [albumTrack]),
      ),
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(coverDataUrl),
    } as unknown as Window["api"];

    render(<WorkspaceView api={api} loadReleases={() => Promise.resolve({ releases: [] })} />);

    const tree = await screen.findByTestId("directory-tree");
    const rootFolder = within(tree).getByRole("button", { name: "Artist" });
    if (rootFolder.getAttribute("aria-expanded") !== "true") fireEvent.click(rootFolder);
    fireEvent.click(await within(tree).findByRole("button", { name: "4 (Deluxe Edition)" }));
    fireEvent.click(await screen.findByRole("button", { name: "01.mp3" }));

    const identity = await screen.findByTestId("workspace-identity");
    expect(identity.getAttribute("data-kind")).toBe("album");
    expect(identity.textContent).toContain("4 (Deluxe Edition)");
    expect(identity.textContent).toContain("Artist");
    expect(identity.textContent).toContain("2024");
    expect(identity.textContent).toContain("1 track");
    // The editor names the selected track and its position in the album's own numbering.
    expect(within(screen.getByTestId("track-editor")).getByRole("heading", { name: "Track title" })).toBeTruthy();
    expect((screen.getByLabelText("Track") as HTMLInputElement).value).toBe("17");
    // Filtering must not turn a display position back into an invalid stored tag number.
    fireEvent.change(screen.getByLabelText("Filter tracks"), { target: { value: "no matching track" } });
    expect(within(screen.getByTestId("track-editor")).getByRole("heading", { name: "Track title" })).toBeTruthy();
    expect((screen.getByLabelText("Track") as HTMLInputElement).value).toBe("17");
    expect(screen.getByRole("heading", { name: "No matching tracks" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Clear track filter" }));
    expect(identity.querySelector("img")?.getAttribute("src")).toBe(coverDataUrl);
    expect(within(screen.getByTestId("workspace-row")).getByRole("button", { name: "01.mp3" }).textContent).toContain("Track title");

    const table = screen.getByTestId("workspace-table");
    const editor = screen.getByTestId("track-editor");
    const inspector = screen.getByRole("complementary", { name: "Track editor" });
    expect(inspector.contains(editor)).toBe(true);
    // Table and editor share one work area, so the editor can sit beside or under the table.
    expect(inspector.parentElement).toBe(table.closest(".sr-work"));
    // The editor shows the key tags only; everything else is in More tags.
    for (const label of ["Title", "Artist", "Album artist", "Album", "Genre", "Year", "Track", "Disc"]) {
      expect(screen.getByLabelText(label)).toBeTruthy();
    }
    expect(screen.queryByLabelText("Composer")).toBeNull();
    expect(within(inspector).getByRole("button", { name: "More tags…" })).toBeTruthy();
  });

  it("keeps the inspector visible by default and honors the saved preference to hide it", async () => {
    const detailsKey = "soundrobe.web.workspace.details";
    const storage = new Map<string, string>();
    const localStorage = {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
      removeItem: (key: string) => storage.delete(key),
    };
    const localStorageDescriptor = Object.getOwnPropertyDescriptor(window, "localStorage");
    Object.defineProperty(window, "localStorage", { configurable: true, value: localStorage });
    localStorage.setItem(detailsKey, "true");
    const rootPath = "/music/Artist";
    const albumPath = `${rootPath}/Album`;
    const root = directory(rootPath, [{ name: "Album", path: albumPath, isDirectory: true }]);
    const tracks = [
      makeTrack(`${albumPath}/01.mp3`, "First track"),
      makeTrack(`${albumPath}/02.mp3`, "Second track"),
    ];
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory: vi.fn(async (path: string) =>
        path === rootPath ? root : directory(albumPath, [], tracks),
      ),
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];

    try {
      render(<WorkspaceView api={api} loadReleases={() => Promise.resolve({ releases: [] })} />);
      const tree = await screen.findByTestId("directory-tree");
      fireEvent.click(within(tree).getByRole("button", { name: "Album" }));
      fireEvent.click(await screen.findByRole("button", { name: "01.mp3" }));
      expect(screen.getByTestId("track-editor")).toBeTruthy();

      expect(screen.queryByLabelText("Close track editor")).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Workspace settings" }));
      fireEvent.click(screen.getByRole("checkbox", { name: "Show file details" }));
      fireEvent.click(screen.getByRole("button", { name: "Apply" }));
      expect(screen.queryByRole("complementary", { name: "Track editor" })).toBeNull();
      expect(screen.getAllByTestId("workspace-row")[0].getAttribute("aria-selected")).toBe("true");
      expect(localStorage.getItem(detailsKey)).toBe("false");
    } finally {
      if (localStorageDescriptor) Object.defineProperty(window, "localStorage", localStorageDescriptor);
      else Reflect.deleteProperty(window, "localStorage");
    }
  });

  it("retains a failed file's draft and selection, then reports a confirmed write on retry", async () => {
    const rootPath = "/music/Artist";
    const first = { ...makeTrack(rootPath + "/01.mp3", "First track"), genre: "Rock", year: "2024" };
    const second = { ...makeTrack(rootPath + "/02.mp3", "Second track"), genre: null, year: "2024" };
    const writeTracks = vi.fn()
      .mockRejectedValueOnce(new Error("File is busy"))
      .mockResolvedValueOnce({ tracks: [{ ...first, genre: "Jazz" }], failures: [] });
    const readDirectory = vi.fn().mockResolvedValue(directory(rootPath, [], [first, second]));
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory,
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
      writeTracks,
    } as unknown as Window["api"];

    render(<WorkspaceView api={api} loadReleases={() => Promise.resolve({ releases: [] })} />);
    fireEvent.click(await screen.findByRole("button", { name: "01.mp3" }));
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    expect(screen.getAllByTestId("workspace-row")[0].textContent).toContain("Edited, not saved");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    const inspector = screen.getByRole("complementary", { name: "Track editor" });
    expect((await within(inspector).findByRole("alert")).textContent).toContain("File is busy");
    expect(screen.getAllByTestId("workspace-row")[0].getAttribute("aria-selected")).toBe("true");
    expect(screen.getAllByTestId("workspace-row")[0].textContent).toContain("Save failed");
    fireEvent.click(screen.getByRole("button", { name: "02.mp3" }));
    fireEvent.click(screen.getByRole("button", { name: "01.mp3" }));
    expect(screen.getByLabelText("Genre")).toHaveProperty("value", "Jazz");
    fireEvent.click(within(inspector).getByRole("button", { name: "Retry save" }));

    expect(await within(inspector).findByText("Tags saved to file")).toBeTruthy();
    expect(writeTracks.mock.calls).toEqual([
      [[{ path: first.path, fields: { genre: "Jazz" } }]],
      [[{ path: first.path, fields: { genre: "Jazz" } }]],
    ]);
    expect(readDirectory).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("Genre")).toHaveProperty("value", "Jazz");
    expect(screen.getAllByTestId("workspace-row")[0].textContent).toContain("Saved");
    fireEvent.click(screen.getByRole("button", { name: "Needs attention (1)" }));
    expect(screen.getAllByTestId("workspace-row")).toHaveLength(1);
    expect(screen.getByText("Missing genre")).toBeTruthy();
  });

  it("keeps tracks visible while sixty review albums stay in a closed queue", async () => {
    const rootPath = "/music/Artist";
    const entries = Array.from({ length: 60 }, (_, index) => ({
      name: `Album ${String(index + 1).padStart(2, "0")}`,
      path: `${rootPath}/Album ${String(index + 1).padStart(2, "0")}`,
      isDirectory: true,
    }));
    const root = directory(rootPath, entries);
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory: vi.fn(async (path: string) => {
        if (path === rootPath) return root;
        const name = path.split("/").pop() ?? "Album";
        return directory(path, [], [makeTrack(`${path}/01.mp3`, `Track ${name}`)]);
      }),
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];
    const releases = entries.map(({ path }) => ({ path, status: "needs_review" as const }));

    render(<WorkspaceView api={api} loadReleases={() => Promise.resolve({ releases })} />);

    const queue = await screen.findByTestId("review-queue");
    expect((queue as HTMLDetailsElement).open).toBe(false);
    expect(screen.getAllByTestId("workspace-row")).toHaveLength(60);
    expect(screen.getByTestId("review-queue-summary").textContent).toContain("60 albums need review");
    expect(queue.querySelectorAll('[data-testid^="review-acknowledge-"]')).toHaveLength(60);
  });

  it("retries the selected library when its initial load fails", async () => {
    const rootPath = "/music/Artist";
    const root = directory(rootPath, [], [makeTrack(`${rootPath}/01.mp3`, "Recovered")]);
    const readDirectory = vi
      .fn()
      .mockRejectedValueOnce(new Error("temporary read failure"))
      .mockResolvedValue(root);
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory,
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];

    render(
      <WorkspaceView
        api={api}
        loadReleases={() => Promise.resolve({ releases: [] })}
      />,
    );

    expect((await screen.findByRole("alert")).textContent).toContain("temporary read failure");
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));

    expect(await screen.findByText("Recovered")).toBeTruthy();
    expect(readDirectory).toHaveBeenCalledTimes(2);
    expect(readDirectory).toHaveBeenLastCalledWith(rootPath);
  });

  it("shows every loaded album track for an artist root when no album is selected", async () => {
    const rootPath = "/music/Artist";
    const groupingPath = `${rootPath}/keep`;
    const albumAPath = `${groupingPath}/Album A`;
    const albumBPath = `${groupingPath}/Album B`;
    const albumSubdirs = [
      { name: "Album A", path: albumAPath, isDirectory: true },
      { name: "Album B", path: albumBPath, isDirectory: true },
    ];
    const root = directory(rootPath, [{ name: "keep", path: groupingPath, isDirectory: true }]);
    const grouping = directory(groupingPath, albumSubdirs);
    const albumA = directory(albumAPath, [], [makeTrack(`${albumAPath}/01.mp3`, "First")]);
    const albumB = directory(albumBPath, [], [makeTrack(`${albumBPath}/01.mp3`, "Second")]);
    const readDirectory = vi.fn(async (path: string) => {
      if (path === rootPath) return root;
      if (path === groupingPath) return grouping;
      if (path === albumAPath) return albumA;
      if (path === albumBPath) return albumB;
      throw new Error(`Unexpected directory: ${path}`);
    });
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory,
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
    } as unknown as Window["api"];

    render(
      <WorkspaceView
        api={api}
        loadReleases={() => Promise.resolve({ releases: [] })}
      />,
    );

    await waitFor(() => expect(screen.getAllByTestId("workspace-row")).toHaveLength(2));
    expect(screen.getByText("First")).toBeTruthy();
    expect(screen.getByText("Second")).toBeTruthy();
    expect(readDirectory).toHaveBeenCalledWith(groupingPath);
    expect(readDirectory).toHaveBeenCalledWith(albumAPath);
    expect(readDirectory).toHaveBeenCalledWith(albumBPath);
  });
});

describe("WorkspaceView editor, row menu and More tags", () => {
  const rootPath = "/music/Artist";
  const withDisc = (path: string, title: string, disc: number | null, extra: Partial<TrackData> = {}) => ({
    ...makeTrack(path, title),
    discNumber: disc,
    discTotal: disc === null ? null : 2,
    ...extra,
  });

  function setup(tracks: TrackData[], overrides: Record<string, unknown> = {}) {
    const api = {
      listLibraryRoots: vi.fn().mockResolvedValue([{ id: "artist", name: "Artist", path: rootPath }]),
      readDirectory: vi.fn().mockResolvedValue(directory(rootPath, [], tracks)),
      listDirectory: vi.fn().mockResolvedValue([]),
      getCoverDataUrl: vi.fn().mockResolvedValue(null),
      writeTracks: vi.fn(async (updates: Array<{ path: string }>) => ({
        tracks: updates.map((update) => tracks.find((track) => track.path === update.path)!),
        failures: [],
      })),
      readExtraTags: vi.fn().mockResolvedValue([]),
      writeExtraTagsBatch: vi.fn().mockResolvedValue([]),
      ...overrides,
    };
    render(<WorkspaceView api={api as unknown as Window["api"]} loadReleases={() => Promise.resolve({ releases: [] })} />);
    return api;
  }

  const rowOf = (name: string) => screen.getByRole("button", { name }).closest("tr") as HTMLElement;

  it("opens the row menu from the keyboard with focus on its first item, and Escape returns to the row", async () => {
    setup([makeTrack(`${rootPath}/01.mp3`, "One"), makeTrack(`${rootPath}/02.mp3`, "Two")]);
    const name = await screen.findByRole("button", { name: "02.mp3" });
    fireEvent.keyDown(name, { key: "F10", shiftKey: true });

    const menu = await screen.findByRole("menu");
    expect(document.activeElement).toBe(within(menu).getAllByRole("menuitem")[0]);
    // A press on a row outside the selection acts on that row.
    expect(rowOf("02.mp3").getAttribute("aria-selected")).toBe("true");

    fireEvent.keyDown(menu, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(rowOf("02.mp3")));
  });

  it("selects the whole disc a track is on, and every track on a one-disc album", async () => {
    setup([
      withDisc(`${rootPath}/101.mp3`, "D1 T1", 1),
      withDisc(`${rootPath}/102.mp3`, "D1 T2", 1),
      withDisc(`${rootPath}/201.mp3`, "D2 T1", 2),
      withDisc(`${rootPath}/202.mp3`, "D2 T2", 2),
    ]);
    fireEvent.contextMenu(await screen.findByRole("button", { name: "201.mp3" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Select all of disc 2/ }));

    const selected = screen.getAllByTestId("workspace-row").map((row) => row.getAttribute("aria-selected"));
    expect(selected).toEqual(["false", "false", "true", "true"]);
    expect(screen.getByText("2 tracks selected")).toBeTruthy();
  });

  it("names the disc from the album's rows, not the disc total, which files often leave blank", async () => {
    // "Select all tracks" here would select only one disc of a two-disc album.
    setup([
      withDisc(`${rootPath}/101.mp3`, "D1 T1", 1, { discTotal: null }),
      withDisc(`${rootPath}/201.mp3`, "D2 T1", 2, { discTotal: null }),
    ]);
    fireEvent.contextMenu(await screen.findByRole("button", { name: "201.mp3" }));
    expect(await screen.findByRole("menuitem", { name: /Select all of disc 2/ })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: /Select all tracks/ })).toBeNull();
  });

  it("labels the same action Select all tracks when the album has one disc", async () => {
    setup([makeTrack(`${rootPath}/01.mp3`, "One"), makeTrack(`${rootPath}/02.mp3`, "Two")]);
    fireEvent.contextMenu(await screen.findByRole("button", { name: "01.mp3" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Select all tracks/ }));
    expect(screen.getAllByTestId("workspace-row").every((row) => row.getAttribute("aria-selected") === "true")).toBe(true);
  });

  it("keeps a multi-selection when the context click lands inside it", async () => {
    setup([makeTrack(`${rootPath}/01.mp3`, "One"), makeTrack(`${rootPath}/02.mp3`, "Two"), makeTrack(`${rootPath}/03.mp3`, "Three")]);
    fireEvent.click(await screen.findByRole("button", { name: "01.mp3" }));
    fireEvent.click(screen.getByRole("button", { name: "02.mp3" }), { shiftKey: true });
    fireEvent.contextMenu(screen.getByRole("button", { name: "02.mp3" }));
    const menu = await screen.findByRole("menu", { name: "Actions for 2 tracks" });
    expect(within(menu).getByRole("menuitem", { name: /More tags/ }).textContent).toContain("2 tracks");
    expect(rowOf("01.mp3").getAttribute("aria-selected")).toBe("true");
  });

  it("offers Find album metadata only inside an album folder", async () => {
    setup([makeTrack(`${rootPath}/01.mp3`, "One")]);
    fireEvent.contextMenu(await screen.findByRole("button", { name: "01.mp3" }));
    const menu = await screen.findByRole("menu");
    expect(within(menu).queryByRole("menuitem", { name: /Find album metadata/ })).toBeNull();
  });

  it("edits several tracks at once and writes them in one call", async () => {
    const tracks = [makeTrack(`${rootPath}/01.mp3`, "One"), makeTrack(`${rootPath}/02.mp3`, "Two")];
    tracks[1].genre = "Pop";
    const api = setup(tracks);
    fireEvent.click(await screen.findByRole("button", { name: "01.mp3" }));
    fireEvent.click(screen.getByRole("button", { name: "02.mp3" }), { shiftKey: true });

    const genre = screen.getByLabelText("Genre") as HTMLInputElement;
    expect(genre.placeholder).toBe("Mixed values");
    fireEvent.change(screen.getByLabelText("Year"), { target: { value: "1999" } });
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    await screen.findByText("Tags saved to 2 files");
    expect(api.writeTracks).toHaveBeenCalledTimes(1);
    expect(api.writeTracks).toHaveBeenCalledWith([
      { path: tracks[0].path, fields: { year: "1999" } },
      { path: tracks[1].path, fields: { year: "1999" } },
    ]);
  });

  it("renames a guest artist from More tags on the files that carry it and marks them saved", async () => {
    const tracks = [
      { ...makeTrack(`${rootPath}/01.mp3`, "One"), artists: ["Artist", "Guest"] },
      makeTrack(`${rootPath}/02.mp3`, "Two"),
    ];
    const api = setup(tracks);
    fireEvent.click(await screen.findByRole("button", { name: "01.mp3" }));
    fireEvent.click(screen.getByRole("button", { name: "02.mp3" }), { shiftKey: true });
    fireEvent.contextMenu(screen.getByRole("button", { name: "02.mp3" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /More tags/ }));

    fireEvent.change(await screen.findByLabelText("Artists: Guest"), { target: { value: "Visitor" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply to 1 file" }));

    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledTimes(1));
    expect(api.writeTracks).toHaveBeenCalledWith([{ path: tracks[0].path, fields: { artists: ["Artist", "Visitor"] } }]);
    await waitFor(() => expect(rowOf("01.mp3").textContent).toContain("Saved"));
    expect(rowOf("02.mp3").textContent).not.toContain("Saved");
  });

  it("opens More tags on Artists from the editor's guest-credit chip", async () => {
    const guest = { ...makeTrack(`${rootPath}/01.mp3`, "One"), artists: ["Artist", "Guest"] };
    setup([guest]);
    fireEvent.click(await screen.findByRole("button", { name: "01.mp3" }));
    fireEvent.click(screen.getByRole("button", { name: /1 more artist/ }));
    expect(await screen.findByLabelText("Artists: Guest")).toBeTruthy();
  });

  it("puts the editor beside the table in a wide pane and under it in a narrow one", async () => {
    const original = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
    try {
      for (const [width, side] of [[1200, true], [800, false]] as const) {
        cleanup();
        Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => width });
        setup([makeTrack(`${rootPath}/01.mp3`, "One")]);
        await screen.findByTestId("workspace-table");
        expect(document.querySelector(".sr-work")!.classList.contains("sr-work--side")).toBe(side);
      }
    } finally {
      if (original) Object.defineProperty(HTMLElement.prototype, "clientWidth", original);
      else Reflect.deleteProperty(HTMLElement.prototype, "clientWidth");
    }
  });

  it("Enter on a row moves focus into the editor's Title field", async () => {
    setup([makeTrack(`${rootPath}/01.mp3`, "One")]);
    fireEvent.keyDown(await screen.findByRole("button", { name: "01.mp3" }), { key: "Enter" });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByLabelText("Title")));
  });

  it("steps to the next track from the editor and keeps the draft of the one it left", async () => {
    const tracks = [makeTrack(`${rootPath}/01.mp3`, "One"), makeTrack(`${rootPath}/02.mp3`, "Two")];
    const api = setup(tracks);
    fireEvent.click(await screen.findByRole("button", { name: "01.mp3" }));
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));

    expect((screen.getByLabelText("Title") as HTMLInputElement).value).toBe("Two");
    expect(screen.getByText(/Unsaved changes in 1 other file/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledWith([{ path: tracks[0].path, fields: { genre: "Jazz" } }]));
  });
});
