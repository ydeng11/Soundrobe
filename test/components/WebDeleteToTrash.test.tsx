// @vitest-environment jsdom
/**
 * Delete-to-trash from the browser workspace and Monitoring.
 *
 * Deleting is the one action here that removes media from where the library
 * serves it, so the tests pin the two things that protect the user: nothing is
 * sent until they confirm, and what is sent is exactly what they pointed at
 * (the whole selection, never just the row under the pointer).
 */

import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { WorkspaceView } from "../../src/web/WorkspaceView";
import { MonitoringView } from "../../src/web/MonitoringView";
import { SettingsView } from "../../src/web/SettingsView";
import { deleteToTrash } from "../../src/shared/web-adapter";
import type { DirectoryData, TrackData } from "../../src/shared/desktop-api";
import type { MonitoredRelease, MonitoringStatus } from "../../src/shared/web-adapter";
import { installDialogPolyfill } from "../helpers/dialog";
import { installMemoryStorage } from "../helpers/storage";
import { rowNamed } from "../helpers/rows";

beforeAll(installDialogPolyfill);
beforeEach(() => installMemoryStorage());
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const LIBRARY = { id: "library", name: "Library", path: "/music/Library" };
const ARTIST = `${LIBRARY.path}/Artist`;
const ALBUM = `${ARTIST}/2024 Album`;
const OTHER_ALBUM = `${ARTIST}/2020 Other`;

function makeTrack(path: string, title: string): TrackData {
  return {
    path, title, artist: "Artist", artists: ["Artist"], album: "Album",
    albumArtist: "Artist", albumArtists: ["Artist"], trackNumber: 1, trackTotal: 1,
    discNumber: null, discTotal: null, year: "2024", genre: "Rock", composer: null,
    comment: null, description: null, lyrics: null, compilation: null,
    musicbrainzTrackId: null, musicbrainzAlbumId: null, musicbrainzArtistId: null,
    discogsArtistId: null, discogsReleaseId: null, hasCover: false, sizeBytes: 1,
    bitrate: 128000, sampleRate: 44100, codec: "mp3", duration: 180,
  };
}

const asApi = (api: unknown) => api as Window["api"];
const noReleases = () => Promise.resolve({ releases: [] });
const treeOf = () => screen.getByTestId("directory-tree");
const inTree = (name: string) => within(treeOf()).getByRole("button", { name, exact: true });

/** A library whose folders and files can be removed, so a refresh shows the result. */
function liveLibrary() {
  const folders: Record<string, string[]> = {
    [LIBRARY.path]: ["Artist"],
    [ARTIST]: ["2024 Album", "2020 Other"],
  };
  const files: Record<string, TrackData[]> = {
    [ALBUM]: [makeTrack(`${ALBUM}/01.mp3`, "One"), makeTrack(`${ALBUM}/02.mp3`, "Two"), makeTrack(`${ALBUM}/03.mp3`, "Three")],
    [OTHER_ALBUM]: [makeTrack(`${OTHER_ALBUM}/01.mp3`, "Other one")],
  };
  const entries = (path: string) =>
    (folders[path] ?? []).map((name) => ({ name, path: `${path}/${name}`, isDirectory: true }));
  const directory = (path: string): DirectoryData => ({
    path,
    name: path.split("/").pop() ?? "",
    subdirs: entries(path),
    tracks: files[path] ?? [],
    audioCount: (files[path] ?? []).length,
  });
  const api = {
    listLibraryRoots: vi.fn().mockResolvedValue([LIBRARY]),
    listDirectory: vi.fn(async (path: string) => entries(path)),
    readDirectory: vi.fn(async (path: string) => directory(path)),
    getCoverDataUrl: vi.fn().mockResolvedValue(null),
  };
  /** What the server does: the folder or file is gone from every later read. */
  const remove = (path: string) => {
    for (const [parent, names] of Object.entries(folders)) {
      folders[parent] = names.filter((name) => `${parent}/${name}` !== path);
    }
    for (const [folder, tracks] of Object.entries(files)) {
      files[folder] = tracks.filter((track) => track.path !== path);
    }
  };
  return { api, remove };
}

function mountWorkspace(deletePaths: (paths: string[]) => Promise<unknown>) {
  const library = liveLibrary();
  render(<WorkspaceView api={asApi(library.api)} loadReleases={noReleases} deletePaths={deletePaths} />);
  return library;
}

describe("deleting from the artist tree", () => {
  it.each([
    ["right-click", (node: HTMLElement) => fireEvent.contextMenu(node)],
    ["Shift+F10", (node: HTMLElement) => fireEvent.keyDown(node, { key: "F10", shiftKey: true })],
    ["the ContextMenu key", (node: HTMLElement) => fireEvent.keyDown(node, { key: "ContextMenu" })],
  ])("opens a menu with Delete artist… on an artist row by %s", async (_name, open) => {
    mountWorkspace(vi.fn());
    await screen.findByTestId("directory-tree");
    open(inTree("Artist"));
    const menu = await screen.findByRole("menu", { name: "Actions for Artist" });
    expect(within(menu).getAllByRole("menuitem").map((item) => item.textContent)).toEqual(["Delete artist…"]);
  });

  it("asks first, naming the artist and the retention period, and sends nothing when cancelled", async () => {
    const deletePaths = vi.fn().mockResolvedValue({ trashed: [] });
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    mountWorkspace(deletePaths);
    await screen.findByTestId("directory-tree");

    fireEvent.contextMenu(inTree("Artist"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete artist…" }));

    expect(confirm).toHaveBeenCalledTimes(1);
    const prompt = String(confirm.mock.calls[0][0]);
    expect(prompt).toContain("“Artist”");
    expect(prompt).toContain("trash");
    expect(prompt).toContain("Keep deleted items for");
    // A cancelled prompt must never reach the server: deleting is the user's call alone.
    expect(deletePaths).not.toHaveBeenCalled();
    expect(screen.queryByTestId("workspace-notice")).toBeNull();
  });

  it("deletes the artist folder once confirmed, and the tree no longer lists it", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const library = liveLibrary();
    const deletePaths = vi.fn(async (paths: string[]) => {
      paths.forEach(library.remove);
      return { trashed: [] };
    });
    render(<WorkspaceView api={asApi(library.api)} loadReleases={noReleases} deletePaths={deletePaths} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByText("One");

    fireEvent.contextMenu(inTree("Artist"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete artist…" }));

    await waitFor(() => expect(deletePaths).toHaveBeenCalledWith([ARTIST]));
    expect((await screen.findByTestId("workspace-notice")).textContent).toContain("Artist");
    await waitFor(() => expect(within(treeOf()).queryByRole("button", { name: "Artist", exact: true })).toBeNull());
    // The open folder was the deleted artist, so the track list must not keep showing its files.
    expect(screen.queryByText("One")).toBeNull();
    expect(screen.getByRole("heading", { name: "This library has no artist folders" })).toBeTruthy();
  });

  it("deletes an album from its tree row and keeps an unrelated open album open", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const library = liveLibrary();
    const deletePaths = vi.fn(async (paths: string[]) => {
      paths.forEach(library.remove);
      return { trashed: [] };
    });
    render(<WorkspaceView api={asApi(library.api)} loadReleases={noReleases} deletePaths={deletePaths} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByText("One");
    fireEvent.click(inTree("2020 Other"));
    await screen.findByText("Other one");

    fireEvent.keyDown(inTree("2024 Album"), { key: "F10", shiftKey: true });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete album…" }));

    await waitFor(() => expect(deletePaths).toHaveBeenCalledWith([ALBUM]));
    await waitFor(() => expect(within(treeOf()).queryByRole("button", { name: "2024 Album", exact: true })).toBeNull());
    // Deleting one album must not close the album the user is working in.
    expect(screen.getByText("Other one")).toBeTruthy();
    expect(inTree("2020 Other")).toBeTruthy();
  });

  it("keeps unsaved edits in the open album when an unrelated album is deleted", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const library = liveLibrary();
    const deletePaths = vi.fn(async (paths: string[]) => {
      paths.forEach(library.remove);
      return { trashed: [] };
    });
    render(<WorkspaceView api={asApi(library.api)} loadReleases={noReleases} deletePaths={deletePaths} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    await screen.findByText("One");
    fireEvent.click(inTree("2020 Other"));
    fireEvent.click(await screen.findByText("Other one"));
    fireEvent.change(await screen.findByLabelText("Title"), { target: { value: "Edited" } });
    expect(screen.getByText(/Unsaved: Title/)).toBeTruthy();

    fireEvent.keyDown(inTree("2024 Album"), { key: "F10", shiftKey: true });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete album…" }));
    await waitFor(() => expect(within(treeOf()).queryByRole("button", { name: "2024 Album", exact: true })).toBeNull());

    // The tree reload must not cost the user the edit they have not saved yet.
    await waitFor(() => expect(screen.getByText(/Unsaved: Title/)).toBeTruthy());
    expect((screen.getByLabelText("Title") as HTMLInputElement).value).toBe("Edited");
  });

  it("shows the server's refusal and leaves the tree as it was", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const deletePaths = vi.fn().mockRejectedValue(new Error("library is not nominated for writes"));
    mountWorkspace(deletePaths);
    await screen.findByTestId("directory-tree");

    fireEvent.contextMenu(inTree("Artist"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete artist…" }));

    expect((await screen.findByRole("alert")).textContent).toContain("library is not nominated for writes");
    expect(screen.queryByTestId("workspace-notice")).toBeNull();
    expect(inTree("Artist")).toBeTruthy();
  });
});

describe("deleting tracks from the track table", () => {
  async function openAlbum(deletePaths: (paths: string[]) => Promise<unknown>) {
    const library = mountWorkspace(deletePaths);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    fireEvent.click(await within(treeOf()).findByRole("button", { name: "2024 Album", exact: true }));
    await screen.findByText("One");
    return library;
  }

  it("deletes every selected track, not just the row that was right-clicked", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const deletePaths = vi.fn().mockResolvedValue({ trashed: [] });
    await openAlbum(deletePaths);
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.click(screen.getByRole("button", { name: rowNamed("02.mp3") }), { shiftKey: true });

    fireEvent.contextMenu(screen.getByRole("button", { name: rowNamed("02.mp3") }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete 2 tracks…" }));

    await waitFor(() => expect(deletePaths).toHaveBeenCalledTimes(1));
    expect(deletePaths).toHaveBeenCalledWith([`${ALBUM}/01.mp3`, `${ALBUM}/02.mp3`]);
  });

  it("opens from the keyboard, names a single track, and acts on the row alone", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    const deletePaths = vi.fn().mockResolvedValue({ trashed: [] });
    await openAlbum(deletePaths);

    fireEvent.keyDown(await screen.findByRole("button", { name: rowNamed("03.mp3") }), { key: "F10", shiftKey: true });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete 1 track…" }));

    expect(String(confirm.mock.calls[0][0])).toContain("“03.mp3”");
    await waitFor(() => expect(deletePaths).toHaveBeenCalledWith([`${ALBUM}/03.mp3`]));
  });

  it("states the count in the prompt and sends nothing when cancelled", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const deletePaths = vi.fn();
    await openAlbum(deletePaths);
    fireEvent.click(await screen.findByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.click(screen.getByRole("button", { name: rowNamed("03.mp3") }), { shiftKey: true });

    fireEvent.contextMenu(screen.getByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete 3 tracks…" }));

    expect(String(confirm.mock.calls[0][0])).toContain("3 tracks");
    expect(deletePaths).not.toHaveBeenCalled();
    expect(screen.getByText("One")).toBeTruthy();
  });

  it("re-reads the folder after deleting so the removed tracks leave the list", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const library = liveLibrary();
    const deletePaths = vi.fn(async (paths: string[]) => {
      paths.forEach(library.remove);
      return { trashed: [] };
    });
    render(<WorkspaceView api={asApi(library.api)} loadReleases={noReleases} deletePaths={deletePaths} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    fireEvent.click(await within(treeOf()).findByRole("button", { name: "2024 Album", exact: true }));
    await screen.findByText("Two");

    fireEvent.contextMenu(screen.getByRole("button", { name: rowNamed("02.mp3") }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete 1 track…" }));

    await waitFor(() => expect(screen.queryByText("Two")).toBeNull());
    expect(screen.getByText("One")).toBeTruthy();
    expect(screen.getByText("Three")).toBeTruthy();
    // The deleted track must not stay selected for a later save.
    expect(screen.getAllByTestId("workspace-row").every((row) => row.getAttribute("aria-selected") === "false")).toBe(true);
  });
});

describe("deleting a release in Monitoring", () => {
  const release: MonitoredRelease = { path: "/library/Bootlegs/Live", status: "healthy" } as MonitoredRelease;
  const status = (): MonitoringStatus => ({
    enabled: true, schedule: "0 0 * * *", directories: [], watchEnabled: false, skipUnchanged: true,
    nextRunAt: "2026-09-19 0:00:00.0", effectiveDirectories: ["/library"], running: [], recentRuns: [],
  }) as MonitoringStatus;

  async function openReleases(releases: MonitoredRelease[], deleteRelease: (path: string) => Promise<unknown>) {
    const loadReleases = vi.fn(async () => ({ releases }));
    render(
      <MonitoringView
        refreshMs={0}
        loadStatus={async () => status()}
        loadReleases={loadReleases}
        readLog={async () => ({ path: "/data/soundrobe.log", totalLines: 0, lines: [] })}
        deleteRelease={deleteRelease}
      />,
    );
    fireEvent.click(await screen.findByTestId("monitoring-tab-releases"));
    await screen.findAllByTestId("release-row");
    return loadReleases;
  }

  it.each([
    ["right-click", (row: HTMLElement) => fireEvent.contextMenu(row)],
    ["Shift+F10", (row: HTMLElement) => fireEvent.keyDown(row, { key: "F10", shiftKey: true })],
  ])("opens Delete album… on a release row by %s", async (_name, open) => {
    await openReleases([release], vi.fn());
    open(screen.getByTestId("release-row"));
    const menu = await screen.findByRole("menu", { name: "Actions for Live" });
    expect(within(menu).getByRole("menuitem", { name: "Delete album…" })).toBeTruthy();
  });

  it("sends nothing when the prompt is cancelled", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const deleteRelease = vi.fn();
    await openReleases([release], deleteRelease);
    fireEvent.contextMenu(screen.getByTestId("release-row"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete album…" }));

    expect(String(confirm.mock.calls[0][0])).toContain("“Live”");
    expect(deleteRelease).not.toHaveBeenCalled();
  });

  it("deletes the release folder, says so, and re-reads the release list", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const deleteRelease = vi.fn().mockResolvedValue({ trashed: [] });
    const loadReleases = await openReleases([release], deleteRelease);
    const loadsBefore = loadReleases.mock.calls.length;

    fireEvent.contextMenu(screen.getByTestId("release-row"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete album…" }));

    await waitFor(() => expect(deleteRelease).toHaveBeenCalledWith(release.path));
    expect((await screen.findByTestId("monitoring-notice")).textContent).toContain("Live");
    await waitFor(() => expect(loadReleases.mock.calls.length).toBeGreaterThan(loadsBefore));
  });

  it("reports a refusal as an error and does not claim success", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const deleteRelease = vi.fn().mockRejectedValue(new Error("path is outside every library"));
    await openReleases([release], deleteRelease);
    fireEvent.contextMenu(screen.getByTestId("release-row"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete album…" }));

    const notice = await screen.findByTestId("monitoring-notice");
    expect(notice.textContent).toContain("path is outside every library");
    expect(notice.getAttribute("role")).toBe("alert");
  });
});

describe("Keep deleted items for (days) in Settings", () => {
  const noop = {
    loadBackground: async () => ({ enabled: false, schedule: "0 0 * * *", directories: [] }) as never,
    loadAppInfo: async () => ({}) as never,
    loadRoots: async () => [],
  };

  async function openSystem(config: Record<string, unknown>, saveConfig = vi.fn(async () => undefined)) {
    render(
      <SettingsView
        {...noop}
        loadConfig={async () => config}
        saveConfig={saveConfig}
        initialGroup="system"
        api={asApi({ getConfig: async () => config })}
      />,
    );
    const field = (await screen.findByLabelText("Keep deleted items for (days)")) as HTMLInputElement;
    return { field, saveConfig };
  }

  it("shows the stored number of days and saves a change under trashRetentionDays", async () => {
    const { field, saveConfig } = await openSystem({ trashRetentionDays: 14 });
    expect(field.value).toBe("14");

    fireEvent.change(field, { target: { value: "45" } });
    fireEvent.click(screen.getByRole("button", { name: "Save", hidden: false }));

    await waitFor(() => expect(saveConfig).toHaveBeenCalledWith("trashRetentionDays", 45));
    expect((await screen.findByTestId("settings-saved-trashRetentionDays")).textContent).toContain("saved");
  });

  it("shows the default of 30 when nothing is stored", async () => {
    const { field } = await openSystem({});
    expect(field.value).toBe("30");
  });

  it.each(["0", "3651", "2.5", ""])("refuses %j without calling the service", async (value) => {
    const { field, saveConfig } = await openSystem({ trashRetentionDays: 30 });
    fireEvent.change(field, { target: { value } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));

    expect((await screen.findByTestId("settings-error-trashRetentionDays")).textContent).toContain("1 to 3650");
    expect(saveConfig).not.toHaveBeenCalled();
  });
});

describe("deleteToTrash adapter", () => {
  it("posts the paths to library:delete", async () => {
    const fetchMock = vi.fn().mockResolvedValue(
      new Response(JSON.stringify({ trashed: [{ from: "/a", to: "/t/a" }] }), { status: 200 }),
    );
    await expect(
      deleteToTrash(["/a", "/b"], { fetch: fetchMock, baseUrl: "https://soundrobe.test" }),
    ).resolves.toEqual({ trashed: [{ from: "/a", to: "/t/a" }] });
    expect(fetchMock).toHaveBeenCalledWith(
      "https://soundrobe.test/api/v1/commands/library%3Adelete",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ paths: ["/a", "/b"] }) }),
    );
  });
});

describe("deleting files that have unsaved changes", () => {
  /** A reload or closed tab, and whether the page asked the browser to warn first. */
  const leaveWarned = () => !window.dispatchEvent(new Event("beforeunload", { cancelable: true }));

  async function draftInAlbum(answer: boolean) {
    const library = liveLibrary();
    const deletePaths = vi.fn(async (paths: string[]) => {
      paths.forEach(library.remove);
      return { trashed: [] };
    });
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(answer);
    render(<WorkspaceView api={asApi(library.api)} loadReleases={noReleases} deletePaths={deletePaths} />);
    await screen.findByTestId("directory-tree");
    fireEvent.click(inTree("Artist"));
    fireEvent.click(await within(treeOf()).findByRole("button", { name: "2024 Album", exact: true }));
    await screen.findByText("Two");
    fireEvent.click(screen.getByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Edited" } });
    return { confirm, deletePaths };
  }

  const deleteAlbum = async () => {
    fireEvent.keyDown(inTree("2024 Album"), { key: "F10", shiftKey: true });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete album…" }));
  };

  it("says how many edited files a deleted album holds, and keeps the edits when refused", async () => {
    const { confirm, deletePaths } = await draftInAlbum(false);
    fireEvent.click(inTree("2020 Other"));
    await screen.findByText("Other one");
    await deleteAlbum();

    expect(String(confirm.mock.calls[0][0])).toContain("1 of these files has unsaved changes, which will be discarded.");
    expect(deletePaths).not.toHaveBeenCalled();
    expect(leaveWarned()).toBe(true);
  });

  it("discards the edits of a deleted album, so Save has nothing left for them", async () => {
    await draftInAlbum(true);
    await deleteAlbum();
    await waitFor(() => expect(screen.getByTestId("workspace-notice").textContent).toContain("2024 Album"));
    await waitFor(() => expect(leaveWarned()).toBe(false));
    expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("says so for a single edited track, and discards its edit", async () => {
    const { confirm } = await draftInAlbum(true);
    fireEvent.contextMenu(screen.getByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete 1 track…" }));

    expect(String(confirm.mock.calls[0][0])).toContain("This file has unsaved changes, which will be discarded.");
    await waitFor(() => expect(leaveWarned()).toBe(false));
  });

  it("does not mention unsaved changes for files that have none", async () => {
    const { confirm } = await draftInAlbum(false);
    fireEvent.contextMenu(screen.getByRole("button", { name: rowNamed("02.mp3") }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Delete 1 track…" }));
    expect(String(confirm.mock.calls[0][0])).not.toContain("unsaved");
  });
});
