// @vitest-environment jsdom
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { WorkspaceView } from "../../src/web/WorkspaceView";
import { COLUMNS_KEY } from "../../src/web/workspacePrefs";
import type { DirectoryData, TrackData } from "../../src/shared/desktop-api";
import { installDialogPolyfill } from "../helpers/dialog";
import { installMemoryStorage } from "../helpers/storage";
import { rowNamed } from "../helpers/rows";
import { stubRowGeometry, stubWindowSize } from "../helpers/screen";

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

const LIBRARY = { id: "library", name: "Library", path: "/music/Library" };
const ARTIST = `${LIBRARY.path}/Artist`;
const ALBUM = `${ARTIST}/2024 Album`;

/** `tree` maps a folder path to its child folder names; `tracks` maps a folder to the files it holds. */
function folderApi(
  tree: Record<string, string[]>,
  tracks: Record<string, TrackData[]> = {},
  overrides: Record<string, unknown> = {},
) {
  const entries = (path: string) =>
    (tree[path] ?? []).map((name) => ({ name, path: `${path}/${name}`, isDirectory: true }));
  return {
    listLibraryRoots: vi.fn().mockResolvedValue([LIBRARY]),
    listDirectory: vi.fn(async (path: string) => entries(path)),
    readDirectory: vi.fn(async (path: string) => directory(path, entries(path), tracks[path] ?? [])),
    getCoverDataUrl: vi.fn().mockResolvedValue(null),
    checkFileExists: vi.fn().mockResolvedValue(true),
    ...overrides,
  };
}

const asApi = (api: unknown) => api as Window["api"];
const noReleases = () => Promise.resolve({ releases: [] });
const treeOf = () => screen.getByTestId("directory-tree");
const inTree = (name: string) => within(treeOf()).getByRole("button", { name, exact: true });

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
  it("titles the tree Artists and lists artists without a library row or non-album folders", async () => {
    const api = folderApi({
      [LIBRARY.path]: ["Artist", "Other Artist"],
      [ARTIST]: ["2024 Album"],
      [ALBUM]: ["Covers"],
    });
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);

    await screen.findByTestId("directory-tree");
    expect(within(treeOf()).getByRole("heading", { name: "Artists" })).toBeTruthy();
    expect(within(treeOf()).queryByRole("button", { name: /Library/ })).toBeNull();
    expect([...treeOf().querySelectorAll(".sr-tree__label")].map((label) => label.textContent))
      .toEqual(["Artist", "Other Artist"]);

    fireEvent.click(inTree("Artist"));
    await screen.findByTestId("workspace-identity");
    expect(inTree("2024 Album")).toBeTruthy();
    // The album's own Covers folder is not an album, even once the album is open.
    fireEvent.click(inTree("2024 Album"));
    await waitFor(() => expect(screen.getByTestId("workspace-identity").getAttribute("data-kind")).toBe("album"));
    expect(within(treeOf()).queryByRole("button", { name: /Covers/ })).toBeNull();
  });

  it("reads no tags at startup and still finds an album of an artist that was never opened", async () => {
    const api = folderApi({
      [LIBRARY.path]: ["Artist", "Other Artist"],
      [ARTIST]: ["2024 Album"],
      [`${LIBRARY.path}/Other Artist`]: ["1999 Hidden Gem"],
    });
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");

    expect(api.readDirectory).not.toHaveBeenCalled();
    expect(screen.getByRole("heading", { name: "Choose an artist" })).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Find artist or album"), { target: { value: "hidden" } });
    expect(inTree("Other Artist")).toBeTruthy();
    expect(inTree("1999 Hidden Gem")).toBeTruthy();
    expect(within(treeOf()).queryByRole("button", { name: "Artist", exact: true })).toBeNull();

    fireEvent.change(screen.getByLabelText("Find artist or album"), { target: { value: "zzz" } });
    expect(screen.getByText("No matching artists or albums")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Clear filter" }));
    expect(inTree("Artist")).toBeTruthy();
  });

  it("says so when the library has no artist folders", async () => {
    render(<WorkspaceView api={asApi(folderApi({}))} loadReleases={noReleases} />);
    expect(await screen.findByRole("heading", { name: "This library has no artist folders" })).toBeTruthy();
  });

  it("has no breadcrumb because the tree already shows where the reader is", async () => {
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] }, {
      [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "One")],
    });
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByText("One");
    expect(screen.queryByRole("navigation", { name: "Current folder" })).toBeNull();
  });

  it("lists every track of an artist, album by album then by track number, including disc folders", async () => {
    const first = `${ARTIST}/2001 First`;
    const second = `${ARTIST}/2005 Second`;
    const at = (dir: string, file: string, title: string, trackNumber: number, album: string) => ({
      ...makeTrack(`${dir}/${file}`, title), trackNumber, album,
    });
    const api = folderApi(
      {
        [LIBRARY.path]: ["Artist"],
        [ARTIST]: ["2005 Second", "2001 First"],
        [second]: ["CD2", "CD1"],
        [first]: ["Covers"],
      },
      {
        [first]: [at(first, "b.mp3", "First 2", 2, "First"), at(first, "a.mp3", "First 1", 1, "First")],
        [`${second}/CD2`]: [at(`${second}/CD2`, "a.mp3", "Second CD2-1", 1, "Second")],
        [`${second}/CD1`]: [
          at(`${second}/CD1`, "b.mp3", "Second CD1-2", 2, "Second"),
          at(`${second}/CD1`, "a.mp3", "Second CD1-1", 1, "Second"),
        ],
      },
    );
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));

    await waitFor(() => expect(screen.getAllByTestId("workspace-row")).toHaveLength(5));
    expect(screen.getAllByTestId("workspace-row").map((row) => row.querySelector("strong")?.textContent)).toEqual([
      "First 1", "First 2", "Second CD1-1", "Second CD1-2", "Second CD2-1",
    ]);
    const identity = screen.getByTestId("workspace-identity");
    expect(identity.getAttribute("data-kind")).toBe("artist");
    expect(identity.textContent).toContain("5 tracks");
    expect((screen.getByTestId("tools-search") as HTMLButtonElement).disabled).toBe(true);
  });

  it("identifies an album that has an artwork subfolder as an album and keeps its tools on", async () => {
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"], [ALBUM]: ["Covers"] },
      { [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "Track")] },
    );
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByText("Track");
    fireEvent.click(inTree("2024 Album"));

    await waitFor(() => expect(screen.getByTestId("workspace-identity").getAttribute("data-kind")).toBe("album"));
    expect((screen.getByTestId("tools-search") as HTMLButtonElement).disabled).toBe(false);
    expect((screen.getByTestId("tools-number") as HTMLButtonElement).disabled).toBe(false);
    expect((screen.getByTestId("tools-convert") as HTMLButtonElement).disabled).toBe(false);
  });

  it("shows the key tag columns and no tag status column", async () => {
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] }, {
      [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "One")],
    });
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByText("One");

    const headers = within(screen.getByTestId("workspace-table")).getAllByRole("columnheader")
      .map((header) => header.textContent?.replace(/[▲▼]/g, "").trim());
    expect(headers).toEqual(["#", "Track", "Artists", "Albums", "Album Artist", "Year", "Genres", "Time"]);
    expect(screen.queryByText("Tag status")).toBeNull();
  });

  it("falls back to the key columns when the saved column choice predates them", async () => {
    const storage = new Map<string, string>([["soundrobe.web.workspace.columns", JSON.stringify(["fileName"])]]);
    const localStorage = {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
      removeItem: (key: string) => storage.delete(key),
    };
    const descriptor = Object.getOwnPropertyDescriptor(window, "localStorage");
    Object.defineProperty(window, "localStorage", { configurable: true, value: localStorage });
    try {
      const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] }, {
        [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "One")],
      });
      render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
      await screen.findByTestId("directory-tree");
      fireEvent.click(inTree("Artist"));
      await screen.findByText("One");
      expect(screen.getByRole("columnheader", { name: /Year/ })).toBeTruthy();
    } finally {
      if (descriptor) Object.defineProperty(window, "localStorage", descriptor);
      else Reflect.deleteProperty(window, "localStorage");
    }
  });

  it("keeps the tree populated and opens the album when Monitoring arrives during startup", async () => {
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] }, {
      [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "Requested track")],
    });
    render(<WorkspaceView api={asApi(api)} openAlbumPath={ALBUM} loadReleases={noReleases} />);

    await screen.findByText("Requested track");
    expect(screen.getByRole("heading", { name: "2024 Album", exact: true })).toBeTruthy();
    expect(inTree("Artist")).toBeTruthy();
    expect(inTree("2024 Album")).toBeTruthy();
  });

  it("loads the chosen library's artists when the library selector changes", async () => {
    const second = { id: "second", name: "Second", path: "/music/Second" };
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [second.path]: ["Second Artist"] }, {}, {
      listLibraryRoots: vi.fn().mockResolvedValue([LIBRARY, second]),
    });
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    fireEvent.change(await screen.findByLabelText("Library"), { target: { value: "1" } });

    expect(await within(treeOf()).findByRole("button", { name: "Second Artist" })).toBeTruthy();
    expect(within(treeOf()).queryByRole("button", { name: "Artist", exact: true })).toBeNull();
  });

  it("returns the retained library selector to the first library on Monitoring drill-in", async () => {
    const second = { id: "second", name: "Second", path: "/music/Second" };
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"], [second.path]: ["Second Artist"] },
      { [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "Requested track")] },
      { listLibraryRoots: vi.fn().mockResolvedValue([LIBRARY, second]) },
    );
    const props = { api: asApi(api), loadReleases: noReleases };
    const view = render(<WorkspaceView {...props} />);
    const picker = await screen.findByLabelText("Library");
    fireEvent.change(picker, { target: { value: "1" } });
    await within(treeOf()).findByRole("button", { name: "Second Artist" });

    view.rerender(<WorkspaceView {...props} openAlbumPath={ALBUM} />);

    await screen.findByText("Requested track");
    expect(picker).toHaveProperty("value", "0");
    expect(inTree("Artist")).toBeTruthy();
    expect(within(treeOf()).queryByRole("button", { name: "Second Artist" })).toBeNull();
  });

  it.each(["success", "failure"] as const)("ignores a stale directory %s after a newer Monitoring request", async (outcome) => {
    const oldPath = `${ARTIST}/2020 Old Album`;
    const newPath = `${ARTIST}/2024 Requested Album`;
    let resolveOld!: (value: DirectoryData) => void;
    let rejectOld!: (reason: Error) => void;
    const oldRead = new Promise<DirectoryData>((resolve, reject) => {
      resolveOld = resolve;
      rejectOld = reject;
    });
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["2020 Old Album", "2024 Requested Album"] },
      { [newPath]: [makeTrack(`${newPath}/01.mp3`, "Requested track")] },
    );
    const baseRead = api.readDirectory;
    api.readDirectory = vi.fn(async (path: string) => (path === oldPath ? oldRead : baseRead(path)));
    const props = { api: asApi(api), loadReleases: noReleases };
    const view = render(<WorkspaceView {...props} />);
    await screen.findByTestId("directory-tree");
    view.rerender(<WorkspaceView {...props} openAlbumPath={oldPath} />);
    await waitFor(() => expect(api.readDirectory).toHaveBeenCalledWith(oldPath));
    view.rerender(<WorkspaceView {...props} openAlbumPath={newPath} />);
    await screen.findByText("Requested track");

    await act(async () => {
      if (outcome === "success") resolveOld(directory(oldPath, [], [makeTrack(`${oldPath}/01.mp3`, "Old track")]));
      else rejectOld(new Error("Stale read failed"));
    });

    expect(screen.getByRole("heading", { name: "2024 Requested Album", exact: true })).toBeTruthy();
    expect(screen.getByText("Requested track")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("reopens an album when Monitoring requests it again after another folder", async () => {
    const otherPath = `${ARTIST}/2020 Other Album`;
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album", "2020 Other Album"] },
      {
        [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "Track")],
        [otherPath]: [makeTrack(`${otherPath}/01.mp3`, "Track")],
      },
    );
    const props = { api: asApi(api), loadReleases: noReleases };
    const reads = (path: string) => api.readDirectory.mock.calls.filter(([read]) => read === path).length;
    const view = render(<WorkspaceView {...props} openAlbumPath={ALBUM} />);

    await waitFor(() => expect(reads(ALBUM)).toBe(1));
    view.rerender(<WorkspaceView {...props} openAlbumPath={null} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("2020 Other Album"));
    await waitFor(() => expect(reads(otherPath)).toBe(1));

    view.rerender(<WorkspaceView {...props} openAlbumPath={ALBUM} />);

    await waitFor(() => expect(reads(ALBUM)).toBe(2));
  });

  it("collapses the folder browser when the viewport becomes mobile", async () => {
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

    try {
      render(<WorkspaceView api={asApi(folderApi({ [LIBRARY.path]: ["Artist"] }))} loadReleases={noReleases} />);
      const disclosure = await screen.findByTestId("folder-disclosure") as HTMLDetailsElement;
      expect(disclosure.open).toBe(true);
      expect(within(disclosure).getByText("Artists", { selector: "summary span" })).toBeTruthy();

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
    const albumPath = `${ARTIST}/4 (Deluxe Edition)`;
    const albumTrack = makeTrack(`${albumPath}/01.mp3`, "Track title");
    albumTrack.album = "4";
    albumTrack.year = "2024";
    albumTrack.trackNumber = 17;
    const coverDataUrl = "data:image/png;base64,loaded-cover";
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["4 (Deluxe Edition)"] },
      { [albumPath]: [albumTrack] },
      { getCoverDataUrl: vi.fn().mockResolvedValue(coverDataUrl) },
    );

    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);

    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    fireEvent.click(await within(treeOf()).findByRole("button", { name: "4 (Deluxe Edition)" }));
    await waitFor(() => expect(screen.getByTestId("workspace-identity").getAttribute("data-kind")).toBe("album"));
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));

    const identity = await screen.findByTestId("workspace-identity");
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
    expect(within(screen.getByTestId("workspace-row")).getByRole("button", { name: rowNamed("01.mp3") }).textContent).toContain("Track title");
    // The row leads with the album's own track number.
    expect(within(screen.getByTestId("workspace-row")).getByText("17", { selector: "td" })).toBeTruthy();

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
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] }, {
      [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "First track"), makeTrack(`${ALBUM}/02.mp3`, "Second track")],
    });

    try {
      render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
      await screen.findByTestId("directory-tree");
      fireEvent.click(inTree("Artist"));
      fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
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
    const first = { ...makeTrack(`${ALBUM}/01.mp3`, "First track"), genre: "Rock", year: "2024" };
    const second = { ...makeTrack(`${ALBUM}/02.mp3`, "Second track"), genre: null, year: "2024" };
    const writeTracks = vi.fn()
      .mockRejectedValueOnce(new Error("File is busy"))
      .mockResolvedValueOnce({ tracks: [{ ...first, genre: "Jazz" }], failures: [] });
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] },
      { [ALBUM]: [first, second] },
      { writeTracks },
    );

    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    const readsBeforeSave = api.readDirectory.mock.calls.length;
    fireEvent.change(screen.getByLabelText("Genre: Rock"), { target: { value: "Jazz" } });
    fireEvent.keyDown(screen.getByLabelText("Genre: Rock"), { key: "Enter" });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    const inspector = screen.getByRole("complementary", { name: "Track editor" });
    expect((await within(inspector).findByRole("alert")).textContent).toContain("File is busy");
    expect(screen.getAllByTestId("workspace-row")[0].getAttribute("aria-selected")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: rowNamed("02.mp3") }));
    fireEvent.click(screen.getByRole("button", { name: rowNamed("01.mp3") }));
    expect(screen.getByLabelText("Genre: Jazz")).toBeTruthy();
    // The file that failed waits on a person beside the one that lacks a genre.
    expect(screen.getByRole("button", { name: "Needs attention (2)" })).toBeTruthy();
    fireEvent.click(within(inspector).getByRole("button", { name: "Retry save" }));

    expect(await within(inspector).findByText("Tags saved to file")).toBeTruthy();
    expect(writeTracks.mock.calls).toEqual([
      [[{ path: first.path, fields: { genre: "Jazz" } }]],
      [[{ path: first.path, fields: { genre: "Jazz" } }]],
    ]);
    expect(api.readDirectory).toHaveBeenCalledTimes(readsBeforeSave);
    expect(screen.getByLabelText("Genre: Jazz")).toBeTruthy();
    // Row status no longer lives in the table; the filter still counts the file that lacks a genre.
    fireEvent.click(screen.getByRole("button", { name: "Needs attention (1)" }));
    expect(screen.getAllByTestId("workspace-row")).toHaveLength(1);
  });

  it("keeps the artist prompt visible while sixty review albums stay in a closed queue", async () => {
    const names = Array.from({ length: 60 }, (_, index) => `Album ${String(index + 1).padStart(2, "0")}`);
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: names });
    const releases = names.map((name) => ({ path: `${ARTIST}/${name}`, status: "needs_review" as const }));

    render(<WorkspaceView api={asApi(api)} loadReleases={() => Promise.resolve({ releases })} />);

    const queue = await screen.findByTestId("review-queue");
    expect((queue as HTMLDetailsElement).open).toBe(false);
    expect(screen.getByRole("heading", { name: "Choose an artist" })).toBeTruthy();
    expect(screen.getByTestId("review-queue-summary").textContent).toContain("60 albums need review");
    expect(queue.querySelectorAll('[data-testid^="review-acknowledge-"]')).toHaveLength(60);
  });

  it("retries the selected library when its initial load fails", async () => {
    const api = folderApi({ [LIBRARY.path]: ["Artist"] });
    const listDirectory = vi
      .fn()
      .mockRejectedValueOnce(new Error("temporary read failure"))
      .mockImplementation(async (path: string) =>
        path === LIBRARY.path ? [{ name: "Artist", path: ARTIST, isDirectory: true }] : []);
    api.listDirectory = listDirectory;

    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);

    expect((await screen.findByRole("alert")).textContent).toContain("temporary read failure");
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));

    expect(await within(treeOf()).findByRole("button", { name: "Artist" })).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("WorkspaceView editor, row menu and More tags", () => {
  const withDisc = (path: string, title: string, disc: number | null, extra: Partial<TrackData> = {}) => ({
    ...makeTrack(path, title),
    discNumber: disc,
    discTotal: disc === null ? null : 2,
    ...extra,
  });

  /** Mounts the library and opens the artist, so the album's tracks are listed. */
  async function setup(tracks: TrackData[], overrides: Record<string, unknown> = {}) {
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] }, { [ALBUM]: tracks }, {
      writeTracks: vi.fn(async (updates: Array<{ path: string }>) => ({
        tracks: updates.map((update) => tracks.find((track) => track.path === update.path)!),
        failures: [],
      })),
      readExtraTags: vi.fn().mockResolvedValue([]),
      writeExtraTagsBatch: vi.fn().mockResolvedValue([]),
      ...overrides,
    });
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByTestId("workspace-table");
    await waitFor(() => expect(screen.getAllByTestId("workspace-row").length).toBe(tracks.length));
    return api;
  }

  const rowOf = (name: string) => screen.getByRole("button", { name: rowNamed(name) }).closest("tr") as HTMLElement;

  it("opens the row menu from the keyboard with focus on its first item, and Escape returns to the row", async () => {
    await setup([makeTrack(`${ALBUM}/01.mp3`, "One"), makeTrack(`${ALBUM}/02.mp3`, "Two")]);
    const name = await screen.findByRole("button", { name: rowNamed("02.mp3") });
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
    await setup([
      withDisc(`${ALBUM}/101.mp3`, "D1 T1", 1),
      withDisc(`${ALBUM}/102.mp3`, "D1 T2", 1),
      withDisc(`${ALBUM}/201.mp3`, "D2 T1", 2),
      withDisc(`${ALBUM}/202.mp3`, "D2 T2", 2),
    ]);
    fireEvent.contextMenu(await screen.findByRole("button", { name: rowNamed("201.mp3") }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Select all of disc 2/ }));

    const selected = screen.getAllByTestId("workspace-row").map((row) => row.getAttribute("aria-selected"));
    expect(selected).toEqual(["false", "false", "true", "true"]);
    expect(screen.getByText("2 tracks selected")).toBeTruthy();
  });

  it("names the disc from the album's rows, not the disc total, which files often leave blank", async () => {
    // "Select all tracks" here would select only one disc of a two-disc album.
    await setup([
      withDisc(`${ALBUM}/101.mp3`, "D1 T1", 1, { discTotal: null }),
      withDisc(`${ALBUM}/201.mp3`, "D2 T1", 2, { discTotal: null }),
    ]);
    fireEvent.contextMenu(await screen.findByRole("button", { name: rowNamed("201.mp3") }));
    expect(await screen.findByRole("menuitem", { name: /Select all of disc 2/ })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: /Select all tracks/ })).toBeNull();
  });

  it("labels the same action Select all tracks when the album has one disc", async () => {
    await setup([makeTrack(`${ALBUM}/01.mp3`, "One"), makeTrack(`${ALBUM}/02.mp3`, "Two")]);
    fireEvent.contextMenu(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /Select all tracks/ }));
    expect(screen.getAllByTestId("workspace-row").every((row) => row.getAttribute("aria-selected") === "true")).toBe(true);
  });

  it("keeps a multi-selection when the context click lands inside it", async () => {
    await setup([makeTrack(`${ALBUM}/01.mp3`, "One"), makeTrack(`${ALBUM}/02.mp3`, "Two"), makeTrack(`${ALBUM}/03.mp3`, "Three")]);
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.click(screen.getByRole("button", { name: rowNamed("02.mp3") }), { shiftKey: true });
    fireEvent.contextMenu(screen.getByRole("button", { name: rowNamed("02.mp3") }));
    const menu = await screen.findByRole("menu", { name: "Actions for 2 tracks" });
    expect(within(menu).getByRole("menuitem", { name: /More tags/ }).textContent).toContain("2 tracks");
    expect(rowOf("01.mp3").getAttribute("aria-selected")).toBe("true");
  });

  it("offers Find album metadata only inside an album folder", async () => {
    await setup([makeTrack(`${ALBUM}/01.mp3`, "One")]);
    fireEvent.contextMenu(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    const artistMenu = await screen.findByRole("menu");
    expect(within(artistMenu).queryByRole("menuitem", { name: /Find album metadata/ })).toBeNull();
    fireEvent.keyDown(artistMenu, { key: "Escape" });

    fireEvent.click(inTree("2024 Album"));
    await waitFor(() => expect(screen.getByTestId("workspace-identity").getAttribute("data-kind")).toBe("album"));
    fireEvent.contextMenu(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    expect(await screen.findByRole("menuitem", { name: /Find album metadata/ })).toBeTruthy();
  });

  it("edits several tracks at once and writes them in one call", async () => {
    const tracks = [makeTrack(`${ALBUM}/01.mp3`, "One"), makeTrack(`${ALBUM}/02.mp3`, "Two")];
    tracks[1].genre = "Pop";
    const api = await setup(tracks);
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.click(screen.getByRole("button", { name: rowNamed("02.mp3") }), { shiftKey: true });

    // Each genre shows on its own, counted, since neither is on both tracks.
    expect(screen.getByLabelText("Genre: Rock, on 1 of 2 tracks")).toBeTruthy();
    expect(screen.getByLabelText("Genre: Pop, on 1 of 2 tracks")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Year"), { target: { value: "1999" } });
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    await screen.findByText("Tags saved to 2 files");
    expect(api.writeTracks).toHaveBeenCalledTimes(1);
    expect(api.writeTracks).toHaveBeenCalledWith([
      { path: tracks[0].path, fields: { year: "1999" } },
      { path: tracks[1].path, fields: { year: "1999" } },
    ]);
  });

  it("renames a guest artist from More tags on the files that carry it", async () => {
    const tracks = [
      { ...makeTrack(`${ALBUM}/01.mp3`, "One"), artists: ["Artist", "Guest"] },
      makeTrack(`${ALBUM}/02.mp3`, "Two"),
    ];
    const api = await setup(tracks);
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.click(screen.getByRole("button", { name: rowNamed("02.mp3") }), { shiftKey: true });
    fireEvent.contextMenu(screen.getByRole("button", { name: rowNamed("02.mp3") }));
    fireEvent.click(await screen.findByRole("menuitem", { name: /More tags/ }));

    fireEvent.change(await screen.findByLabelText("Artists: Guest"), { target: { value: "Visitor" } });
    fireEvent.click(screen.getByRole("button", { name: "Apply to 1 file" }));

    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledTimes(1));
    expect(api.writeTracks).toHaveBeenCalledWith([{ path: tracks[0].path, fields: { artists: ["Artist", "Visitor"], artist: "Artist & Visitor" } }]);
    await waitFor(() => expect(screen.queryByLabelText("Artists: Guest")).toBeNull());
  });

  it("shows and removes a guest credit in the editor without opening More tags", async () => {
    const guest = { ...makeTrack(`${ALBUM}/01.mp3`, "One"), artists: ["Artist", "Guest"] };
    const api = await setup([guest]);
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    expect(screen.getByLabelText("Artist: Guest")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Remove Guest" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledWith([{ path: guest.path, fields: { artists: ["Artist"], artist: "Artist" } }]));
    expect(screen.queryByRole("dialog", { name: "More tags" })).toBeNull();
  });

  it("puts the editor beside the table in a wide pane and under it in a narrow one", async () => {
    const original = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
    try {
      for (const [width, side] of [[1200, true], [800, false]] as const) {
        cleanup();
        Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => width });
        await setup([makeTrack(`${ALBUM}/01.mp3`, "One")]);
        expect(document.querySelector(".sr-work")!.classList.contains("sr-work--side")).toBe(side);
      }
    } finally {
      if (original) Object.defineProperty(HTMLElement.prototype, "clientWidth", original);
      else Reflect.deleteProperty(HTMLElement.prototype, "clientWidth");
    }
  });

  it("Enter on a row moves focus into the editor's Title field", async () => {
    await setup([makeTrack(`${ALBUM}/01.mp3`, "One")]);
    fireEvent.keyDown(await screen.findByRole("button", { name: rowNamed("01.mp3") }), { key: "Enter" });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByLabelText("Title")));
  });

  it("steps to the next track from the editor and keeps the draft of the one it left", async () => {
    const tracks = [makeTrack(`${ALBUM}/01.mp3`, "One"), makeTrack(`${ALBUM}/02.mp3`, "Two")];
    const api = await setup(tracks);
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.keyDown(screen.getByLabelText("Genre"), { key: "Enter" });
    fireEvent.click(screen.getByRole("button", { name: "Next" }));

    expect((screen.getByLabelText("Title") as HTMLInputElement).value).toBe("Two");
    expect(screen.getByTestId("editor-other-drafts").textContent).toMatch(/^Unsaved: 1 other file in this folder\./);
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledWith([{ path: tracks[0].path, fields: { genre: "Rock; Jazz" } }]));
  });

  describe("missing tags", () => {
    const rowAt = (file: string) =>
      document.querySelector<HTMLElement>(`tr[data-row-path="${ALBUM}/${file}"]`)!;
    const cellOf = (file: string, column: string) => rowAt(file).querySelector<HTMLElement>(`td[data-column="${column}"]`)!;
    const reasons = () => screen.queryByTestId("attention-reasons");
    /** Six tracks as an untidy rip leaves them: no genre anywhere, two without a year, one without a title. */
    const untidy = () => [1, 2, 3, 4, 5, 6].map((number) => ({
      ...makeTrack(`${ALBUM}/0${number}.mp3`, `Song ${number}`),
      trackNumber: number,
      genre: null,
      year: number <= 2 ? null : "1997",
      ...(number === 4 ? { title: null } : {}),
    }));

    it("says Missing in the cell of every blank required tag, and leaves an optional blank empty", async () => {
      await setup([{ ...makeTrack(`${ALBUM}/01.mp3`, "One"), artists: [], artist: null, album: null, year: null, genre: null, albumArtist: null, albumArtists: [] }]);

      for (const column of ["artists", "albums", "year", "genres"]) {
        expect(cellOf("01.mp3", column).textContent).toBe("Missing");
        expect(cellOf("01.mp3", column).querySelector(".sr-mark-missing")).toBeTruthy();
      }
      expect(cellOf("01.mp3", "albumArtist").textContent).toBe("");
    });

    it("marks a missing title where the title goes, so the file name cannot pass for one", async () => {
      await setup([{ ...makeTrack(`${ALBUM}/04.mp3`, "x"), title: null }]);

      const cell = cellOf("04.mp3", "fileName");
      expect(cell.querySelector("strong")!.textContent).toBe("Missing title");
      expect(cell.querySelector("small")!.textContent).toBe("04.mp3");
    });

    it("puts the title's mark in the Title column when that column is shown", async () => {
      const restore = installMemoryStorage();
      try {
        window.localStorage.setItem(COLUMNS_KEY, JSON.stringify(["fileName", "title", "artists", "albums", "year", "genres"]));
        await setup([{ ...makeTrack(`${ALBUM}/04.mp3`, "x"), title: null }]);
        expect(cellOf("04.mp3", "title").textContent).toBe("Missing");
        expect(cellOf("04.mp3", "fileName").textContent).toBe("04.mp3");
      } finally {
        restore();
      }
    });

    it("names why files need attention, most common first", async () => {
      await setup(untidy());
      expect(reasons()).toBeNull();

      fireEvent.click(screen.getByRole("button", { name: "Needs attention (6)" }));
      expect(reasons()!.textContent).toBe("6 missing genre, 2 missing year, 1 missing title.");
      expect(reasons()!.getAttribute("role")).toBe("status");

      // The reasons count the folder, not the rows a filter leaves.
      fireEvent.change(screen.getByLabelText("Filter tracks"), { target: { value: "Song 5" } });
      expect(reasons()!.textContent).toBe("6 missing genre, 2 missing year, 1 missing title.");

      // Until Save, the counts are still what the files hold.
      fireEvent.click(within(rowAt("05.mp3")).getByRole("button"));
      fireEvent.change(screen.getByLabelText("Year"), { target: { value: "2001" } });
      expect(reasons()!.textContent)
        .toBe("6 missing genre, 2 missing year, 1 missing title. Unsaved changes are not counted.");
    });

    it("counts a failed save among the reasons", async () => {
      await setup([makeTrack(`${ALBUM}/01.mp3`, "One")], {
        writeTracks: vi.fn().mockRejectedValue(new Error("File is busy")),
      });
      fireEvent.click(within(rowAt("01.mp3")).getByRole("button"));
      fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Changed" } });
      fireEvent.click(screen.getByRole("button", { name: "Save" }));

      fireEvent.click(await screen.findByRole("button", { name: "Needs attention (1)" }));
      await waitFor(() => expect(reasons()?.textContent).toBe("1 failed to save. Unsaved changes are not counted."));
    });

    it("filters a marked cell as the empty cell it is", async () => {
      await setup(untidy());
      fireEvent.click(screen.getByRole("button", { name: "Filter Genres" }));
      fireEvent.change(screen.getByRole("textbox", { name: "Filter Genres" }), { target: { value: "missing" } });
      expect(screen.queryByTestId("workspace-row")).toBeNull();
    });
  });

  describe("selected tracks that a filter hides", () => {
    const three = () => [
      { ...makeTrack(`${ALBUM}/01.mp3`, "Airbag"), genre: null },
      makeTrack(`${ALBUM}/02.mp3`, "Paranoid Android"),
      makeTrack(`${ALBUM}/03.mp3`, "Let Down"),
    ];
    const filters: Array<[string, () => void]> = [
      ["the folder filter", () => fireEvent.change(screen.getByPlaceholderText("Filter tracks in this folder"), {
        target: { value: "airbag" },
      })],
      ["a column filter", () => {
        fireEvent.click(screen.getByRole("button", { name: "Filter Track" }));
        fireEvent.change(screen.getByRole("textbox", { name: "Filter Track" }), { target: { value: "airbag" } });
      }],
      ["Needs attention", () => fireEvent.click(screen.getByRole("button", { name: "Needs attention (1)" }))],
    ];
    const selectAllThen = async (hide: () => void, overrides: Record<string, unknown> = {}) => {
      await setup(three(), overrides);
      fireEvent.click(within(rowOf("01.mp3")).getByRole("button"));
      fireEvent.click(within(rowOf("03.mp3")).getByRole("button"), { shiftKey: true });
      hide();
      expect(screen.getAllByTestId("workspace-row")).toHaveLength(1);
    };
    const openMenu = async () => {
      fireEvent.contextMenu(within(rowOf("01.mp3")).getByRole("button"));
      return screen.findByRole("menu");
    };
    const editor = () => within(screen.getByTestId("track-editor"));

    it.each(filters)("counts them in the editor and the row menu under %s", async (_name, hide) => {
      await selectAllThen(hide);
      expect(editor().getByText("2 of them are hidden by the filters.")).toBeTruthy();

      const menu = await openMenu();
      expect(within(menu).getByRole("menuitem", { name: /More tags/ }).textContent).toBe("More tags…3 tracks, 2 hidden");
      expect(within(menu).getByRole("menuitem", { name: "Delete 3 tracks, 2 hidden…" })).toBeTruthy();
      fireEvent.click(within(menu).getByRole("menuitem", { name: /More tags/ }));
      expect((await screen.findByRole("dialog", { name: "More tags" })).textContent)
        .toContain("3 files selected, 2 hidden by a filter");
    });

    it("drops them from the selection in one action and moves focus to the row that stays", async () => {
      await selectAllThen(filters[1][1]);
      fireEvent.click(editor().getByRole("button", { name: "Deselect the 2 hidden tracks" }));

      expect(editor().getByRole("heading", { name: "Airbag" })).toBeTruthy();
      expect(editor().queryByText(/hidden by the filters/)).toBeNull();
      expect(document.activeElement).toBe(rowOf("01.mp3"));
      const menu = await openMenu();
      expect(within(menu).getByRole("menuitem", { name: "Delete 1 track…" })).toBeTruthy();
    });

    it("says before deleting that some of the files are out of sight", async () => {
      const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
      await selectAllThen(filters[0][1]);
      fireEvent.click(within(await openMenu()).getByRole("menuitem", { name: /^Delete/ }));
      expect(confirm.mock.calls[0][0]).toContain("2 of them are hidden by a filter.");
      confirm.mockRestore();
    });
  });

  describe("unsaved values in the table", () => {
    const rowAt = (file: string) =>
      document.querySelector<HTMLElement>(`tr[data-row-path="${ALBUM}/${file}"]`)!;
    const cellOf = (file: string, column: string) => rowAt(file).querySelector<HTMLElement>(`td[data-column="${column}"]`)!;
    const nameOf = (file: string) => cellOf(file, "fileName").querySelector('[role="button"]')!.getAttribute("aria-label");
    const pendingIn = (element: HTMLElement) => element.querySelector(".sr-pending")?.textContent;
    const select = (file: string) => fireEvent.click(within(rowAt(file)).getByRole("button"));
    const type = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
    // The artist page's own artwork is labelled "Artist" too, so look in the editor.
    const addValue = (label: "Artist" | "Album artist" | "Genre", value: string) => {
      const box = within(screen.getByTestId("track-editor")).getByLabelText(label);
      fireEvent.change(box, { target: { value } });
      fireEvent.keyDown(box, { key: "Enter" });
    };
    const order = () => screen.getAllByTestId("workspace-row").map((row) => row.dataset.rowPath!.split("/").pop());
    const numbered = (count: number, extra: (number: number) => Partial<TrackData> = () => ({})) =>
      Array.from({ length: count }, (_, index) => ({
        ...makeTrack(`${ALBUM}/0${index + 1}.mp3`, `Track 0${index + 1}`),
        trackNumber: index + 1,
        ...extra(index + 1),
      }));

    it("shows each title typed with Alt+Down in its own row, marked as unsaved", async () => {
      await setup(numbered(4));
      select("01.mp3");
      const titles = ["Airbag", "Paranoid Android", "Subterranean Homesick Alien", "Exit Music"];
      for (const title of titles) {
        type("Title", title);
        fireEvent.keyDown(screen.getByLabelText("Title"), { key: "ArrowDown", altKey: true });
      }

      titles.forEach((title, index) => {
        const file = `0${index + 1}.mp3`;
        const cell = cellOf(file, "fileName");
        expect(pendingIn(cell)).toBe(title);
        expect(cell.querySelector("strong")!.textContent).toBe(`Unsaved ${title}`);
        expect(cell.querySelector("small")!.textContent).toBe(file);
        expect(nameOf(file)).toBe(`${title}, ${file}, unsaved changes`);
        expect(cell.title).toBe(`${title}\n${file}\nUnsaved. The file has “Track 0${index + 1}”.`);
      });
    });

    it("keeps every row where the files put it while values that sort and filter them are typed", async () => {
      await setup(numbered(3, (number) => ({ year: `200${number}`, ...(number === 2 ? { genre: null } : {}) })));
      fireEvent.click(screen.getByRole("button", { name: /^Year/ }));
      fireEvent.click(screen.getByRole("button", { name: "Filter Track" }));
      fireEvent.change(screen.getByRole("textbox", { name: "Filter Track" }), { target: { value: "track" } });
      expect(order()).toEqual(["01.mp3", "02.mp3", "03.mp3"]);

      select("03.mp3");
      type("Year", "1999");
      type("Title", "Zebra");
      expect(order()).toEqual(["01.mp3", "02.mp3", "03.mp3"]);

      // Needs attention reads the file too, so filling the gap keeps the row until it is saved.
      fireEvent.click(screen.getByRole("button", { name: "Needs attention (1)" }));
      select("02.mp3");
      addValue("Genre", "Jazz");
      expect(order()).toEqual(["02.mp3"]);
      expect(screen.getByTestId("attention-reasons").textContent)
        .toBe("1 missing genre. Unsaved changes are not counted.");
    });

    it("keeps the mark through a failed save, shows the values read back after a good one, and drops it on Cancel", async () => {
      const [file] = numbered(1);
      const writeTracks = vi.fn()
        .mockRejectedValueOnce(new Error("File is busy"))
        .mockResolvedValueOnce({ tracks: [{ ...file, title: "Read back" }], failures: [] });
      await setup([file], { writeTracks });
      select("01.mp3");
      type("Title", "Typed");
      fireEvent.click(screen.getByRole("button", { name: "Save" }));

      await screen.findByRole("button", { name: "Retry save" });
      expect(pendingIn(cellOf("01.mp3", "fileName"))).toBe("Typed");
      expect(within(rowAt("01.mp3")).getByText("Unsaved").title).toBe("Not saved: File is busy");

      fireEvent.click(screen.getByRole("button", { name: "Retry save" }));
      await screen.findByText("Tags saved to file");
      expect(rowAt("01.mp3").querySelector(".sr-pending")).toBeNull();
      expect(within(rowAt("01.mp3")).queryByText("Unsaved")).toBeNull();
      expect(nameOf("01.mp3")).toBe("Read back, 01.mp3");

      type("Title", "Second thoughts");
      expect(pendingIn(cellOf("01.mp3", "fileName"))).toBe("Second thoughts");
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(rowAt("01.mp3").querySelector(".sr-pending")).toBeNull();
      expect(nameOf("01.mp3")).toBe("Read back, 01.mp3");
    });

    it("shows each typed value in its own cell, written as Save will write it", async () => {
      await setup(numbered(1, () => ({ genre: null })));
      select("01.mp3");
      addValue("Artist", "Guest");
      addValue("Album artist", "Orchestra");
      addValue("Genre", "Jazz");
      addValue("Genre", "Funk");
      type("Track", "7");

      expect(pendingIn(cellOf("01.mp3", "artists"))).toBe("Artist, Guest");
      expect(pendingIn(cellOf("01.mp3", "albumArtist"))).toBe("Artist & Orchestra");
      expect(pendingIn(cellOf("01.mp3", "genres"))).toBe("Jazz; Funk");
      expect(pendingIn(rowAt("01.mp3").querySelector<HTMLElement>(".sr-track-number")!)).toBe("7");
      expect(cellOf("01.mp3", "artists").title).toBe("Unsaved. The file has “Artist”.");
      expect(cellOf("01.mp3", "genres").title).toBe("Unsaved. The file has no genre.");
      // A filled gap is typing now, not a gap.
      expect(cellOf("01.mp3", "genres").querySelector(".sr-mark-missing")).toBeNull();
      expect(cellOf("01.mp3", "albums").querySelector(".sr-pending")).toBeNull();
    });

    it("strikes through a value that Save would remove, and says so in words", async () => {
      await setup(numbered(1));
      select("01.mp3");
      type("Year", "");

      const cell = cellOf("01.mp3", "year");
      expect(cell.querySelector("del.sr-pending")!.textContent).toBe("2024");
      expect(cell.querySelector(".sr-sr-only")!.textContent).toBe("Year 2024 will be removed");
      expect(cell.title).toBe("Unsaved. The file has “2024”.");
    });

    it("says a row is unsaved when the changed tag has no column", async () => {
      await setup(numbered(1));
      select("01.mp3");
      type("Disc", "2");

      const word = within(rowAt("01.mp3")).getByText("Unsaved");
      expect(word.title).toBe("Unsaved: Disc");
      type("Title", "Typed");
      expect(within(rowAt("01.mp3")).getByText("Unsaved", { selector: ".sr-unsaved" }).title).toBe("Unsaved: Disc and Title");
    });

    it("names each row by its title, and never lets the file name stand in for one", async () => {
      await setup([
        makeTrack(`${ALBUM}/01.mp3`, "Airbag"),
        { ...makeTrack(`${ALBUM}/04.mp3`, "x"), title: null, trackNumber: 4 },
      ]);
      expect(nameOf("01.mp3")).toBe("Airbag, 01.mp3");
      expect(cellOf("01.mp3", "fileName").title).toBe("Airbag\n01.mp3");
      expect(nameOf("04.mp3")).toBe("Missing title, 04.mp3");
      expect(cellOf("04.mp3", "fileName").title).toBe("Missing title\n04.mp3");

      const editor = () => within(screen.getByTestId("track-editor"));
      select("04.mp3");
      const heading = editor().getByRole("heading", { name: "Missing title" });
      expect(heading.querySelector(".sr-mark-missing")).toBeTruthy();
      expect(heading.nextElementSibling!.textContent).toContain("04.mp3");
      select("01.mp3");
      expect(editor().getByRole("heading", { name: "Airbag" }).title).toBe("Airbag");
    });

    // Movements differ at the end of their titles, which one line cuts off just when they need checking.
    it("keeps a title's two lines while its row is unsaved, with the word Unsaved leading it", async () => {
      await setup(numbered(2));
      const name = (file: string) => cellOf(file, "fileName").querySelector('[role="button"]')!;
      select("01.mp3");
      type("Title", "Typed");
      expect(name("01.mp3").classList.contains("sr-name--wrap")).toBe(true);
      // Sharing the title's lines, the word cannot be the line that gives way to a long title.
      expect(name("01.mp3").querySelector("strong .sr-unsaved")).toBeTruthy();
      expect(name("02.mp3").querySelector(".sr-unsaved")).toBeNull();
    });

    it("keeps the Unsaved word when the Title column is shown", async () => {
      const restore = installMemoryStorage();
      try {
        window.localStorage.setItem(COLUMNS_KEY, JSON.stringify(["fileName", "title", "artists", "albums", "year", "genres"]));
        await setup(numbered(1));
        select("01.mp3");
        type("Title", "Typed");
        expect(cellOf("01.mp3", "fileName").textContent).toBe("Unsaved 01.mp3");
        expect(pendingIn(cellOf("01.mp3", "title"))).toBe("Typed");
      } finally {
        restore();
      }
    });
  });

  describe("selecting from any cell and the table header", () => {
    const three = () => [
      { ...makeTrack(`${ALBUM}/01.mp3`, "One"), genre: "Rock" },
      { ...makeTrack(`${ALBUM}/02.mp3`, "Two"), genre: "Jazz", trackNumber: 2 },
      { ...makeTrack(`${ALBUM}/03.mp3`, "Three"), genre: "Pop", trackNumber: 3 },
    ];
    const genreCell = (name: string) => rowOf(name).querySelector<HTMLElement>('td[data-column="genres"]')!;
    const order = () => screen.getAllByTestId("workspace-row").map((row) => row.dataset.rowPath!.split("/").pop());

    it("selects several tracks by Cmd-clicking cells other than the file name, and a double-click keeps them", async () => {
      await setup(three());
      fireEvent.click(genreCell("01.mp3"));
      fireEvent.click(genreCell("03.mp3"), { metaKey: true });
      expect(await screen.findByRole("heading", { name: "2 tracks selected" })).toBeTruthy();

      fireEvent.doubleClick(genreCell("03.mp3"));
      expect(screen.getByRole("heading", { name: "2 tracks selected" })).toBeTruthy();
      expect(rowOf("01.mp3").getAttribute("aria-selected")).toBe("true");
      await waitFor(() => expect(document.activeElement).toBe(screen.getByLabelText("Genre")));
    });

    it("narrows the rows to a column filter and offers to clear it when nothing matches", async () => {
      await setup(three());
      fireEvent.click(screen.getByRole("button", { name: "Filter Genres" }));
      fireEvent.change(screen.getByRole("textbox", { name: "Filter Genres" }), { target: { value: "jaz" } });
      expect(order()).toEqual(["02.mp3"]);

      fireEvent.change(screen.getByRole("textbox", { name: "Filter Genres" }), { target: { value: "zzz" } });
      expect(await screen.findByRole("heading", { name: "No tracks match the column filters" })).toBeTruthy();
      // The box that set the filter is still there to change it.
      expect(screen.getByRole("textbox", { name: "Filter Genres" })).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
      expect(order()).toEqual(["01.mp3", "02.mp3", "03.mp3"]);
    });

    it("finds a track by its title in the Track filter, since the Track cell shows it", async () => {
      await setup(three());
      fireEvent.click(screen.getByRole("button", { name: "Filter Track" }));
      fireEvent.change(screen.getByRole("textbox", { name: "Filter Track" }), { target: { value: "three" } });
      expect(order()).toEqual(["03.mp3"]);
    });

    it("sorts by a column and reverses on a second click", async () => {
      await setup(three());
      fireEvent.click(screen.getByRole("button", { name: /^Genres/ }));
      expect(order()).toEqual(["02.mp3", "03.mp3", "01.mp3"]);
      fireEvent.click(screen.getByRole("button", { name: /^Genres/ }));
      expect(order()).toEqual(["01.mp3", "03.mp3", "02.mp3"]);
    });

    it("keeps a width set with the keyboard for the next time the table opens", async () => {
      const restore = installMemoryStorage();
      try {
        await setup(three());
        const header = screen.getByRole("columnheader", { name: /Genres/ });
        header.getBoundingClientRect = () => ({ width: 100 }) as DOMRect;
        fireEvent.keyDown(screen.getByRole("separator", { name: "Resize Genres column" }), { key: "ArrowRight", shiftKey: true });
        expect((screen.getByTestId("workspace-col-genres") as HTMLTableColElement).style.width).toBe("150px");

        cleanup();
        await setup(three());
        expect((screen.getByTestId("workspace-col-genres") as HTMLTableColElement).style.width).toBe("150px");
      } finally {
        restore();
      }
    });
  });
});

describe("WorkspaceView review reasons", () => {
  const reviewed = (reason: string) => () =>
    Promise.resolve({ releases: [{ path: ALBUM, status: "needs_review" as const, reason }] });

  async function openAlbum(loadReleases: () => Promise<{ releases: { path: string; status: "needs_review"; reason: string }[] }>, extra: Record<string, unknown> = {}) {
    const tracks = [makeTrack(`${ALBUM}/01.flac`, "One"), makeTrack(`${ALBUM}/02.flac`, "Two")];
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] }, { [ALBUM]: tracks });
    render(<WorkspaceView api={asApi(api)} loadReleases={loadReleases} reviewRefreshMs={0} {...extra} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    fireEvent.click(await within(treeOf()).findByRole("button", { name: /^2024 Album/ }));
    await waitFor(() => expect(screen.getByTestId("workspace-identity").getAttribute("data-kind")).toBe("album"));
    return api;
  }

  it("says why the open album waits for review and which tags to check", async () => {
    await openAlbum(reviewed("ai_fallback"));

    const reasons = await screen.findByTestId("album-review");
    // The group in plain words, the tagger's own reason, and the tags it concerns.
    expect(reasons.textContent).toContain("AI guessed the tags. Check them");
    expect(reasons.textContent).toContain("AI-suggested values need review");
    expect(reasons.textContent).toContain("Check Title, Artist, Album artist, Album and Genre");
  });

  it("counts every track of an album under review as needing attention, even with no blank tag", async () => {
    // Both tracks carry every required tag, so only the review puts them in the filter.
    await openAlbum(reviewed("provider_retry_exhausted"));

    fireEvent.click(await screen.findByRole("button", { name: "Needs attention (2)" }));
    expect(screen.getAllByTestId("workspace-row")).toHaveLength(2);
    expect(screen.getByTestId("attention-reasons").textContent).toBe("2 in an album under review.");
  });

  it("leaves the review highlight off a cell that shows what was typed", async () => {
    await openAlbum(reviewed("ai_genre_fill"));
    await screen.findByTestId("album-review");
    const [row] = screen.getAllByTestId("workspace-row");
    fireEvent.click(within(row).getByRole("button"));
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.keyDown(screen.getByLabelText("Genre"), { key: "Enter" });

    const genre = row.querySelector<HTMLElement>('td[data-column="genres"]')!;
    expect(genre.classList.contains("sr-cell--review")).toBe(false);
    expect(genre.title).toBe("Unsaved. The file has “Rock”.");
  });

  it("highlights only the tags the reason concerns, with the reasoning on hover and focus", async () => {
    await openAlbum(reviewed("ai_genre_fill"));

    await screen.findByTestId("album-review");
    const [row] = screen.getAllByTestId("workspace-row");
    const genre = row.querySelector<HTMLElement>('td[data-column="genres"]')!;
    expect(genre.classList.contains("sr-cell--review")).toBe(true);
    expect(genre.title).toContain("The AI filled in a missing genre");
    expect(row.querySelector<HTMLElement>('td[data-column="fileName"]')!.title).toBe("One\n01.flac");
    // The title shows in the file-name cell while the Title column is hidden; a genre fill leaves it alone.
    expect(row.querySelector('td[data-column="fileName"]')?.classList.contains("sr-cell--review")).toBe(false);

    fireEvent.click(within(row).getByRole("button", { name: rowNamed("01.flac") }));
    // Genre's box of values carries the highlight.
    expect(screen.getByLabelText("Genre").closest(".sr-values")?.classList.contains("is-review")).toBe(true);
    expect(screen.getByLabelText("Title").classList.contains("is-review")).toBe(false);
    const why = screen.getByRole("button", { name: "Why? Genre needs review" });
    fireEvent.focus(why);
    const tip = await screen.findByRole("tooltip");
    expect(tip.textContent).toContain("The AI filled in a missing genre");
    expect(tip.textContent).toContain("Accept them if they are right");
  });

  it("counts only the album under review when an artist lists several", async () => {
    const other = `${ARTIST}/2025 Other`;
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album", "2025 Other"] },
      { [ALBUM]: [makeTrack(`${ALBUM}/01.flac`, "One")], [other]: [makeTrack(`${other}/01.flac`, "Other")] },
    );
    render(<WorkspaceView api={asApi(api)} loadReleases={reviewed("ai_fallback")} reviewRefreshMs={0} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));

    expect(await screen.findByRole("button", { name: "Needs attention (1)" })).toBeTruthy();
  });

  it("closes the review from the album and takes its tracks out of Needs attention", async () => {
    const markReviewed = vi.fn().mockResolvedValue({});
    await openAlbum(reviewed("ai_fallback"), { markReviewed });

    const reasons = await screen.findByTestId("album-review");
    fireEvent.click(within(reasons).getByRole("button", { name: "Mark done" }));

    await waitFor(() => expect(screen.queryByTestId("album-review")).toBeNull());
    expect(markReviewed).toHaveBeenCalledWith(ALBUM);
    expect(screen.getByRole("button", { name: "Needs attention (0)" })).toBeTruthy();
  });
});

describe("WorkspaceView unsaved edits outlive the folder they were typed in", () => {
  const NEW = `${ARTIST}/New Folder`;
  const OK = `${ARTIST}/1997 OK Computer`;
  const ARCHIVE = { id: "archive", name: "Archive", path: "/music/Archive" };

  /** Two titles typed in New Folder, the job that used to vanish on leaving it. */
  async function draftTwoTitles() {
    const tracks = [makeTrack(`${NEW}/n1.mp3`, "One"), makeTrack(`${NEW}/n2.mp3`, "Two")];
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["New Folder", "1997 OK Computer"], [ARCHIVE.path]: ["Old Artist"] },
      { [NEW]: tracks, [OK]: [makeTrack(`${OK}/a1.mp3`, "Airbag")] },
      {
        listLibraryRoots: vi.fn().mockResolvedValue([LIBRARY, ARCHIVE]),
        writeTracks: vi.fn(async (updates: Array<{ path: string }>) => ({
          tracks: updates.map((update) => tracks.find((item) => item.path === update.path)!),
          failures: [],
        })),
      },
    );
    const props = { api: asApi(api), loadReleases: noReleases };
    const view = render(<WorkspaceView {...props} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByRole("button", { name: rowNamed("n1.mp3") });
    await open("New Folder", "n1.mp3");
    typeTitle("n1.mp3", "First typed");
    typeTitle("n2.mp3", "Second typed");
    return { api, view, props, tracks };
  }

  async function open(album: string, file: string) {
    fireEvent.click(inTree(album));
    await waitFor(() => expect(screen.getByRole("heading", { name: album, level: 1 })).toBeTruthy());
    await screen.findByRole("button", { name: rowNamed(file) });
  }
  const typeTitle = (file: string, title: string) => {
    fireEvent.click(screen.getByRole("button", { name: rowNamed(file) }));
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: title } });
  };
  const titleOf = (file: string) => {
    fireEvent.click(screen.getByRole("button", { name: rowNamed(file) }));
    return (screen.getByLabelText("Title") as HTMLInputElement).value;
  };
  const bothTyped = () => {
    expect(titleOf("n1.mp3")).toBe("First typed");
    expect(titleOf("n2.mp3")).toBe("Second typed");
  };

  it("has both titles on return from another album, and after a Refresh", async () => {
    const { api } = await draftTwoTitles();
    await open("1997 OK Computer", "a1.mp3");
    await open("New Folder", "n1.mp3");
    bothTyped();

    const reads = api.readDirectory.mock.calls.length;
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(api.readDirectory.mock.calls.length).toBeGreaterThan(reads));
    await waitFor(() => expect(screen.queryByText(/Opening New Folder/)).toBeNull());
    bothTyped();
  });

  it("has both titles after a library change and after Monitoring opens another album", async () => {
    const { view, props } = await draftTwoTitles();
    fireEvent.change(screen.getByLabelText("Library"), { target: { value: "1" } });
    await within(treeOf()).findByRole("button", { name: "Old Artist" });
    fireEvent.change(screen.getByLabelText("Library"), { target: { value: "0" } });
    fireEvent.click(await within(treeOf()).findByRole("button", { name: "Artist", exact: true }));
    await screen.findByRole("button", { name: rowNamed("n1.mp3") });
    await open("New Folder", "n1.mp3");
    bothTyped();

    view.rerender(<WorkspaceView {...props} openAlbumPath={OK} />);
    await screen.findByRole("button", { name: rowNamed("a1.mp3") });
    view.rerender(<WorkspaceView {...props} openAlbumPath={NEW} />);
    await screen.findByRole("button", { name: rowNamed("n1.mp3") });
    bothTyped();
  });

  it("saves them from another album, after checking the files are still there", async () => {
    const { api, tracks } = await draftTwoTitles();
    await open("1997 OK Computer", "a1.mp3");
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledWith([
      { path: tracks[0].path, fields: { title: "First typed" } },
      { path: tracks[1].path, fields: { title: "Second typed" } },
    ]));
    expect(api.checkFileExists.mock.calls).toEqual([[tracks[0].path], [tracks[1].path]]);
  });

  const otherDrafts = () => screen.getByTestId("editor-other-drafts");
  const selectedRows = () => screen.getAllByTestId("workspace-row")
    .filter((row) => row.getAttribute("aria-selected") === "true")
    .map((row) => row.dataset.rowPath!.split("/").pop());

  it("names the album before Save can write it, and its count opens the album with the files selected", async () => {
    await draftTwoTitles();
    await open("1997 OK Computer", "a1.mp3");
    expect(otherDrafts().textContent).toMatch(/^Unsaved: 2 files in New Folder\./);

    fireEvent.click(screen.getByRole("button", { name: "2 files in New Folder" }));
    await screen.findByRole("heading", { name: "2 tracks selected" });
    expect(selectedRows()).toEqual(["n1.mp3", "n2.mp3"]);
  });

  it("opens the other library to reach the files, naming that library", async () => {
    await draftTwoTitles();
    fireEvent.change(screen.getByLabelText("Library"), { target: { value: "1" } });
    await within(treeOf()).findByRole("button", { name: "Old Artist" });
    fireEvent.click(await screen.findByRole("button", { name: "2 files in New Folder (Library)" }));

    await screen.findByRole("heading", { name: "2 tracks selected" });
    expect((screen.getByLabelText("Library") as HTMLSelectElement).value).toBe("0");
    expect(selectedRows()).toEqual(["n1.mp3", "n2.mp3"]);
  });

  it("selects the other unsaved files of this folder from their count, and keeps the keyboard there", async () => {
    await draftTwoTitles();
    fireEvent.click(screen.getByRole("button", { name: rowNamed("n1.mp3") }));
    fireEvent.click(screen.getByRole("button", { name: "1 other file in this folder" }));
    expect(selectedRows()).toEqual(["n2.mp3"]);
    await waitFor(() => expect((document.activeElement as HTMLElement).dataset.rowPath).toBe(`${NEW}/n2.mp3`));
  });

  it("keeps the drafts and shows the load error when the album cannot be read", async () => {
    const { api } = await draftTwoTitles();
    await open("1997 OK Computer", "a1.mp3");
    api.readDirectory.mockRejectedValueOnce(new Error("folder is unreadable"));
    fireEvent.click(screen.getByRole("button", { name: "2 files in New Folder" }));

    expect((await screen.findByRole("alert")).textContent).toContain("folder is unreadable");
    expect(otherDrafts().textContent).toMatch(/^Unsaved: 2 files in New Folder\./);
  });

  it("drops the confirmation on another album, but not when Needs attention hides the saved rows", async () => {
    await draftTwoTitles();
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));
    await screen.findByText("Tags saved to 2 files, 1 of them not selected");
    fireEvent.click(screen.getByRole("button", { name: /^Needs attention/ }));
    expect(screen.queryByTestId("workspace-row")).toBeNull();
    expect(screen.getByTestId("editor-message").textContent).toBe("Tags saved to 2 files, 1 of them not selected");

    await open("1997 OK Computer", "a1.mp3");
    expect(screen.queryByText(/Tags saved/)).toBeNull();
  });

  it("says a drafted file is gone when a reload no longer lists it and Save cannot find it", async () => {
    const { api, tracks } = await draftTwoTitles();
    const read = api.readDirectory.getMockImplementation()!;
    api.readDirectory.mockImplementation(async (path: string) => {
      const data = await read(path);
      return { ...data, tracks: data.tracks.filter((item: TrackData) => item.path !== tracks[0].path) };
    });
    api.checkFileExists.mockImplementation(async (path: string) => path !== tracks[0].path);
    const reads = api.readDirectory.mock.calls.length;
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(api.readDirectory.mock.calls.length).toBeGreaterThan(reads));
    await waitFor(() => expect(screen.queryByRole("button", { name: rowNamed("n1.mp3") })).toBeNull());

    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));
    await screen.findByRole("button", { name: "Discard its changes…" });
    expect(otherDrafts().textContent).toContain("1 file in New Folder is no longer there");
    expect(api.writeTracks).toHaveBeenCalledWith([{ path: tracks[1].path, fields: { title: "Second typed" } }]);
  });

  it("still saves a draft whose disc folder could not be read on reload", async () => {
    // A folder that fails to list is not a file that was deleted.
    const disc = `${ALBUM}/CD1`;
    const file = makeTrack(`${disc}/d1.mp3`, "Disc one");
    const api = folderApi(
      { [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"], [ALBUM]: ["CD1"] },
      { [disc]: [file] },
      { writeTracks: vi.fn(async () => ({ tracks: [file], failures: [] })) },
    );
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByRole("button", { name: rowNamed("d1.mp3") });
    typeTitle("d1.mp3", "Typed");

    const read = api.readDirectory.getMockImplementation()!;
    api.readDirectory.mockImplementation(async (path: string) => {
      if (path === disc) throw new Error("folder is unreadable");
      return read(path);
    });
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await screen.findByRole("button", { name: "1 file in 2024 Album" });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledWith([{ path: file.path, fields: { title: "Typed" } }]));
    expect(screen.queryByText(/no longer there/)).toBeNull();
  });
});

describe("WorkspaceView Refresh re-reads the artist and album folders", () => {
  const OTHER = `${LIBRARY.path}/Other`;
  const MOVED = `${OTHER}/2024 Album`;
  const GONE = "\u201c2024 Album\u201d has been moved or removed.";

  const labels = () => [...treeOf().querySelectorAll(".sr-tree__label")].map((label) => label.textContent);
  const refresh = () => fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
  const heading = () => screen.queryByRole("heading", { level: 1 })?.textContent ?? null;
  const notice = () => screen.queryByTestId("workspace-notice")?.textContent ?? null;
  const row = () => screen.getByRole("button", { name: rowNamed("01.mp3") });

  /** Opens Artist and then its album; `tree` and `tracks` stay live so a test can change the disk. */
  async function openAlbum() {
    const tree: Record<string, string[]> = {
      [LIBRARY.path]: ["Artist", "Other"],
      [ARTIST]: ["2024 Album", "2001 Old"],
      [OTHER]: ["1999 Gem"],
    };
    const tracks: Record<string, TrackData[]> = { [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "One")] };
    const api = folderApi(tree, tracks);
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByRole("button", { name: rowNamed("01.mp3") });
    fireEvent.click(inTree("2024 Album"));
    await waitFor(() => expect(heading()).toBe("2024 Album"));
    await screen.findByRole("button", { name: rowNamed("01.mp3") });
    return { api, tree, tracks };
  }

  /** Fails one folder's listing from now on. */
  function breakListing(api: ReturnType<typeof folderApi>, broken: string) {
    const list = api.listDirectory.getMockImplementation()!;
    api.listDirectory.mockImplementation(async (path: string) => {
      if (path === broken) throw new Error("folder is unreadable");
      return list(path);
    });
  }

  it("shows moved and new folders and keeps the open album, its selection and expanded artists", async () => {
    const { tree } = await openAlbum();
    fireEvent.click(inTree("Other"));
    await waitFor(() => expect(heading()).toBe("Other"));
    fireEvent.click(inTree("2024 Album"));
    await waitFor(() => expect(heading()).toBe("2024 Album"));
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));

    tree[LIBRARY.path] = ["Artist", "New Artist", "Other"];
    tree[ARTIST] = ["2024 Album"];
    tree[OTHER] = ["1999 Gem", "2001 Old"];
    tree[`${LIBRARY.path}/New Artist`] = ["2030 New"];
    refresh();

    await waitFor(() => expect(labels()).toEqual([
      "Artist", "2024 Album", "New Artist", "Other", "1999 Gem", "2001 Old",
    ]));
    expect(heading()).toBe("2024 Album");
    await waitFor(() => expect(row().closest('[data-testid="workspace-row"]')!.getAttribute("aria-selected")).toBe("true"));
    expect(notice()).toBeNull();
  });

  it("closes an album that moved, says so, and still reports its unsaved edit", async () => {
    const { tree, tracks } = await openAlbum();
    fireEvent.click(row());
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Typed" } });

    tree[ARTIST] = ["2001 Old"];
    tree[OTHER] = ["1999 Gem", "2024 Album"];
    tracks[MOVED] = [makeTrack(`${MOVED}/01.mp3`, "One")];
    delete tracks[ALBUM];
    refresh();

    await waitFor(() => expect(notice()).toBe(GONE));
    expect(heading()).toBeNull();
    expect(screen.queryByText("This folder has no music")).toBeNull();
    expect(screen.getByTestId("editor-other-drafts").textContent).toMatch(/^Unsaved: 1 file in 2024 Album\./);

    fireEvent.click(inTree("Other"));
    await waitFor(() => expect(heading()).toBe("Other"));
    expect(labels()).toEqual(["Artist", "2001 Old", "Other", "1999 Gem", "2024 Album"]);
    fireEvent.click(inTree("2024 Album"));
    await waitFor(() => expect(heading()).toBe("2024 Album"));
    expect(notice()).toBeNull();
  });

  it("closes the open album when its whole artist is gone", async () => {
    const { tree } = await openAlbum();
    tree[LIBRARY.path] = ["Other"];
    refresh();

    await waitFor(() => expect(notice()).toBe(GONE));
    expect(heading()).toBeNull();
    expect(labels()).toEqual(["Other"]);
  });

  it("keeps the album open when its artist cannot be listed", async () => {
    const { api } = await openAlbum();
    breakListing(api, ARTIST);
    const reads = api.readDirectory.mock.calls.length;
    refresh();

    await waitFor(() => expect(api.readDirectory.mock.calls.length).toBeGreaterThan(reads));
    await screen.findByRole("button", { name: rowNamed("01.mp3") });
    expect(heading()).toBe("2024 Album");
    expect(notice()).toBeNull();
  });

  it("shows the error and keeps the album and tree when the library cannot be listed", async () => {
    const { api } = await openAlbum();
    breakListing(api, LIBRARY.path);
    refresh();

    expect((await screen.findByRole("alert")).textContent).toContain("folder is unreadable");
    expect(heading()).toBe("2024 Album");
    expect(row()).toBeTruthy();
    expect(labels()).toEqual(["Artist", "2024 Album", "2001 Old", "Other"]);
  });
});

describe("WorkspaceView keeps the row being edited in view", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  const tracks = [1, 2, 3, 4, 5].map((n) => makeTrack(`${ALBUM}/0${n}.mp3`, `Track ${n}`));
  const row = (n: number) => screen.getByRole("button", { name: rowNamed(`0${n}.mp3`) });
  const wrap = () => document.querySelector(".sr-table-wrap")!;

  async function openArtist() {
    const api = folderApi({ [LIBRARY.path]: ["Artist"], [ARTIST]: ["2024 Album"] }, { [ALBUM]: tracks });
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await waitFor(() => expect(screen.getAllByTestId("workspace-row")).toHaveLength(tracks.length));
    return api;
  }

  // Under the table, a 768px-high window left one row of the album or none.
  it("puts the editor beside the table from a 940px pane when the window is at most 820px high", async () => {
    for (const [pane, height, side, compact] of [
      [980, 720, true, true],
      [980, 820, true, true],
      [980, 1000, false, false],
      [930, 720, false, false],
      [1200, 720, true, false],
    ] as const) {
      cleanup();
      stubWindowSize(pane + 300, height);
      vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(pane);
      await openArtist();
      const work = document.querySelector(".sr-work")!;
      expect([pane, height, work.classList.contains("sr-work--side"), work.classList.contains("sr-work--compact")])
        .toEqual([pane, height, side, compact]);
    }
  });

  it("scrolls the table to the track that Next, Alt+Down and Prev move to", async () => {
    stubWindowSize(1280, 720);
    // Two rows fit under the header.
    stubRowGeometry({ tableHeight: 139 });
    await openArtist();
    fireEvent.click(row(2));
    fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(wrap().scrollTop).toBe(53);
    fireEvent.keyDown(screen.getByLabelText("Title"), { key: "ArrowDown", altKey: true });
    expect(wrap().scrollTop).toBe(106);
    fireEvent.click(screen.getByRole("button", { name: "Prev" }));
    fireEvent.click(screen.getByRole("button", { name: "Prev" }));
    expect(wrap().scrollTop).toBe(53);
  });

  // The second click of a double-click has to land on the row the first one hit.
  it("does not scroll on a click above 900px", async () => {
    stubWindowSize(1280, 720);
    stubRowGeometry({ tableHeight: 139 });
    await openArtist();
    fireEvent.click(row(4));
    expect(wrap().scrollTop).toBe(0);
  });

  it("scrolls a tapped row into view on a phone", async () => {
    stubWindowSize(390, 844);
    stubRowGeometry({ tableHeight: 139 });
    await openArtist();
    fireEvent.click(row(4));
    expect(wrap().scrollTop).toBe(106);
  });

  // The footer grows with what it has to say, past any fixed allowance for it.
  it("scrolls the editor until the field a key left focused is above the footer", async () => {
    stubWindowSize(1280, 720);
    await openArtist();
    fireEvent.click(row(1));
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const top = this.matches(".sr-tags__foot") ? 200 : this.matches('[data-field="year"]') ? 204 : 100;
      return { top, bottom: top + 26, height: 26, left: 0, right: 100, width: 100, x: 0, y: top, toJSON: () => ({}) } as DOMRect;
    });
    const inspector = screen.getByRole("complementary", { name: "Track editor" });

    fireEvent.keyUp(screen.getByLabelText("Title"), { key: "Tab" });
    expect(inspector.scrollTop).toBe(0);
    fireEvent.keyUp(screen.getByLabelText("Year"), { key: "Tab" });
    expect(inspector.scrollTop).toBe(30);
    // The footer's own buttons are in it, not under it.
    fireEvent.keyUp(screen.getByRole("button", { name: "More tags…" }), { key: "Tab" });
    expect(inspector.scrollTop).toBe(30);
  });

  // The field has the focus and takes the typing, so it must not be under the footer or past the fold.
  it("brings the field a double-click opens into view, above the footer", async () => {
    stubWindowSize(1280, 720);
    await openArtist();
    // As in a browser: focus() scrolls to an element that did not have the focus,
    // and select() gives an input the focus without scrolling.
    const nativeFocus = HTMLElement.prototype.focus;
    const scrolledTo: Element[] = [];
    vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
      if (document.activeElement !== this) scrolledTo.push(this);
      nativeFocus.call(this);
    });
    vi.spyOn(HTMLInputElement.prototype, "select").mockImplementation(function (this: HTMLInputElement) {
      nativeFocus.call(this);
    });
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      const top = this.matches(".sr-tags__foot") ? 200 : this.matches('[data-field="year"]') ? 204 : 100;
      return { top, bottom: top + 26, height: 26, left: 0, right: 100, width: 100, x: 0, y: top, toJSON: () => ({}) } as DOMRect;
    });

    fireEvent.doubleClick(screen.getAllByTestId("workspace-row")[1].querySelector('td[data-column="year"]')!);

    const year = screen.getByLabelText("Year");
    expect(document.activeElement).toBe(year);
    expect(scrolledTo).toContain(year);
    expect(screen.getByRole("complementary", { name: "Track editor" }).scrollTop).toBe(30);
  });

  it("scrolls to a row that stayed when the hidden ones are deselected", async () => {
    stubWindowSize(1280, 720);
    stubRowGeometry({ tableHeight: 139 });
    await openArtist();
    fireEvent.click(row(1));
    fireEvent.click(row(5), { shiftKey: true });
    fireEvent.change(screen.getByLabelText("Filter tracks"), { target: { value: "Track 5" } });
    wrap().scrollTop = 40;
    fireEvent.click(screen.getByRole("button", { name: "Deselect the 4 hidden tracks" }));
    expect(wrap().scrollTop).toBe(0);
  });
});

describe("WorkspaceView on a phone", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  const FIRST = `${ARTIST}/2001 First`;
  const SECOND = `${ARTIST}/2005 Second`;
  const SOLO = `${LIBRARY.path}/Solo`;
  const list = () => screen.getByTestId("folder-disclosure") as HTMLDetailsElement;
  const editor = () => document.querySelector<HTMLElement>(".sr-inspector")!;
  const summary = () => list().querySelector("summary");

  function openList() {
    list().open = true;
    fireEvent(list(), new Event("toggle"));
  }

  /** A 390px phone, inside a page that scrolls, with the artist list opened. */
  async function onPhone() {
    stubWindowSize(390, 844);
    const tracks = {
      [FIRST]: [makeTrack(`${FIRST}/01.mp3`, "One"), makeTrack(`${FIRST}/02.mp3`, "Two")],
      [SECOND]: [makeTrack(`${SECOND}/01.mp3`, "Three")],
      [SOLO]: [makeTrack(`${SOLO}/01.mp3`, "Alone")],
    };
    const api = folderApi(
      { [LIBRARY.path]: ["Artist", "Solo"], [ARTIST]: ["2001 First", "2005 Second"] },
      tracks,
      {
        writeTracks: vi.fn(async (updates: Array<{ path: string }>) => ({
          tracks: updates.map((update) => Object.values(tracks).flat().find((track) => track.path === update.path)!),
          failures: [],
        })),
      },
    );
    const page = document.body.appendChild(document.createElement("div"));
    page.dataset.page = "";
    page.style.overflowY = "auto";
    render(<WorkspaceView api={asApi(api)} loadReleases={noReleases} />, { container: page });
    await screen.findByTestId("directory-tree");
    openList();
    return { api, page };
  }

  async function choose(folder: string, rows: number) {
    fireEvent.click(inTree(folder));
    await waitFor(() => expect(screen.queryAllByTestId("workspace-row")).toHaveLength(rows));
  }

  // The open list filled the screen, so the chosen album's tracks were never seen.
  it("closes the artist list once an album is chosen, but not for an artist with albums", async () => {
    await onPhone();
    await choose("Artist", 3);
    expect(list().open).toBe(true);
    await choose("2001 First", 2);
    expect(list().open).toBe(false);
    expect(document.activeElement).toBe(summary());

    openList();
    await choose("Solo", 1);
    expect(list().open).toBe(false);
  });

  it("brings the chosen album's first track onto the screen", async () => {
    stubRowGeometry({ tableTop: 860, pageHeight: 844 });
    const { page } = await onPhone();
    await choose("Artist", 3);
    expect(page.scrollTop).toBe(0);
    await choose("2001 First", 2);
    // The first row ends 946px down an 844px screen.
    await waitFor(() => expect(page.scrollTop).toBe(102));
  });

  // An empty editor covered the third row to say "select a track".
  it("shows no editor with nothing selected, and only its footer when edits wait", async () => {
    await onPhone();
    await choose("Artist", 3);
    expect(editor().hidden).toBe(true);

    fireEvent.click(screen.getByText("One"));
    expect(editor().hidden).toBe(false);
    expect(editor().classList.contains("is-idle")).toBe(false);
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Uno" } });

    openList();
    await choose("2005 Second", 1);
    expect(editor().hidden).toBe(false);
    expect(editor().classList.contains("is-idle")).toBe(true);
    expect(within(editor()).getByRole("button", { name: "1 file in 2001 First" })).toBeTruthy();

    // The confirmation of that Save is the footer's too, so the footer stays to give it.
    fireEvent.click(within(editor()).getByRole("button", { name: "Save" }));
    expect(await within(editor()).findByText("Tags saved to 01.mp3, which is not selected")).toBeTruthy();
    expect(editor().hidden).toBe(false);
  });

  it("brings the row of an unsaved file above the editor when its footer count is pressed", async () => {
    stubRowGeometry({ tableTop: 300, pageHeight: 844, editorTop: 350 });
    const { page } = await onPhone();
    await choose("Artist", 3);
    await choose("2001 First", 2);
    fireEvent.click(screen.getByText("One"));
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Uno" } });
    openList();
    await choose("2005 Second", 1);

    page.scrollTop = 0;
    fireEvent.click(within(editor()).getByRole("button", { name: "1 file in 2001 First" }));
    // Its row ends 386px down, 36px behind an editor that starts at 350.
    await waitFor(() => expect(page.scrollTop).toBe(36));
  });

  // A phone has no Shift key and no ⌘S, so those sentences are marked to be left out there.
  it("sets the keyboard hints apart so that touch and narrow screens can drop them", async () => {
    await onPhone();
    await choose("Artist", 3);
    const hints = () => [...editor().querySelectorAll(".sr-keys")].map((hint) => hint.textContent?.trim());
    expect(hints()).toEqual([expect.stringMatching(/^Shift-click or .+-click to edit several at once\.$/)]);

    fireEvent.click(screen.getByText("One"));
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Uno" } });
    expect(hints()).toEqual([expect.stringMatching(/^(⌘S|Ctrl\+S) saves\.$/)]);
  });
});
