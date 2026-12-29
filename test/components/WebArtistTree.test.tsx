// @vitest-environment jsdom
/**
 * Editing the artist tree: adding an artist folder and dragging an album onto
 * another artist. Both change the library on disk, so the tests pin exactly
 * what is sent, and that nothing the reader has open or unsaved is lost.
 */

import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, createEvent, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { WorkspaceView } from "../../src/web/WorkspaceView";
import { createArtistFolder, moveAlbumToArtist } from "../../src/shared/web-adapter";
import type { DirectoryData, TrackData } from "../../src/shared/desktop-api";
import { installDialogPolyfill } from "../helpers/dialog";
import { installMemoryStorage } from "../helpers/storage";
import { rowNamed } from "../helpers/rows";

beforeAll(installDialogPolyfill);
beforeEach(() => installMemoryStorage());
afterEach(cleanup);

const LIBRARY = { id: "library", name: "Library", path: "/music/Library" };
const at = (relative: string) => `${LIBRARY.path}/${relative}`;

function makeTrack(path: string, title: string): TrackData {
  return {
    path, title, artist: "Moby", artists: ["Moby"], album: "Play",
    albumArtist: "Moby", albumArtists: ["Moby"], trackNumber: 1, trackTotal: 1,
    discNumber: null, discTotal: null, year: "1999", genre: "Rock", composer: null,
    comment: null, description: null, lyrics: null, compilation: null,
    musicbrainzTrackId: null, musicbrainzAlbumId: null, musicbrainzArtistId: null,
    discogsArtistId: null, discogsReleaseId: null, hasCover: false, sizeBytes: 1,
    bitrate: 128000, sampleRate: 44100, codec: "mp3", duration: 180,
  };
}

/** A library held in memory; `add` and `move` change it as the server would. */
function liveLibrary(artists: Record<string, Record<string, string[]>>) {
  const library = new Map(Object.entries(artists).map(([name, albums]) =>
    [name, new Map(Object.entries(albums))] as const));
  const entry = (path: string) => ({ name: path.split("/").pop()!, path, isDirectory: true });
  const parts = (path: string) => path === LIBRARY.path ? [] : path.slice(LIBRARY.path.length + 1).split("/");
  const subdirs = (path: string) => {
    const [artist, album] = parts(path);
    if (album) return [];
    const names = artist ? [...(library.get(artist)?.keys() ?? [])] : [...library.keys()].sort();
    return names.map((name) => entry(`${path}/${name}`));
  };
  const tracks = (path: string) => {
    const [artist, album] = parts(path);
    return (library.get(artist)?.get(album) ?? []).map((title, index) =>
      makeTrack(`${path}/0${index + 1}.mp3`, title));
  };
  const api = {
    listLibraryRoots: vi.fn().mockResolvedValue([LIBRARY]),
    listDirectory: vi.fn(async (path: string) => subdirs(path)),
    readDirectory: vi.fn(async (path: string): Promise<DirectoryData> => ({
      path, name: entry(path).name, subdirs: subdirs(path), tracks: tracks(path), audioCount: tracks(path).length,
    })),
    getCoverDataUrl: vi.fn().mockResolvedValue(null),
    writeTracks: vi.fn(),
    checkFileExists: vi.fn().mockResolvedValue(true),
  };
  const createArtist = vi.fn(async (libraryPath: string, name: string) => {
    const folder = name.trim().replace("/", "_");
    library.set(folder, new Map());
    return { path: `${libraryPath}/${folder}` };
  });
  const moveAlbum = vi.fn(async (albumPath: string, artistPath: string) => {
    const [from, album] = parts(albumPath);
    const [to] = parts(artistPath);
    library.get(to)!.set(album, library.get(from)!.get(album)!);
    library.get(from)!.delete(album);
    return { path: `${artistPath}/${album}` };
  });
  return { api, createArtist, moveAlbum };
}

const stocked = () => liveLibrary({
  Blur: { Parklife: ["Girls"] },
  Moby: { Play: ["Honey", "Porcelain"], "18": ["We Are"] },
});

async function mount(library = stocked()) {
  render(
    <WorkspaceView
      api={library.api as unknown as Window["api"]}
      loadReleases={() => Promise.resolve({ releases: [] })}
      createArtist={library.createArtist}
      moveAlbum={library.moveAlbum}
    />,
  );
  await screen.findByTestId("directory-tree");
  return library;
}

const tree = () => screen.getByTestId("directory-tree");
const inTree = (name: string) => within(tree()).getByRole("button", { name, exact: true });
const notice = () => screen.queryByTestId("workspace-notice")?.textContent;
const heading = () => screen.getByRole("heading", { level: 1 }).textContent;

/** Opens an artist, which lists its albums, then optionally one album. */
async function open(artist: string, album?: string) {
  fireEvent.click(inTree(artist));
  await waitFor(() => expect(heading()).toBe(artist));
  if (!album) return;
  fireEvent.click(inTree(album));
  await waitFor(() => expect(heading()).toBe(album));
}

const openAddArtist = () => {
  fireEvent.click(inTree("Add artist"));
  return screen.getByRole("textbox", { name: "Artist name" }) as HTMLInputElement;
};
const submit = (field: HTMLInputElement) => fireEvent.submit(field.closest("form")!);

describe("adding an artist", () => {
  it("creates the folder, shows and focuses its row, and names the folder that was made", async () => {
    const library = await mount();
    await open("Moby", "Play");
    fireEvent.change(screen.getByRole("searchbox", { name: "Find artist or album" }), { target: { value: "moby" } });

    const field = openAddArtist();
    expect(document.activeElement).toBe(field);
    fireEvent.change(field, { target: { value: "AC/DC" } });
    submit(field);

    await waitFor(() => expect(notice()).toBe("Added the artist “AC_DC”."));
    expect(library.createArtist.mock.calls).toEqual([[LIBRARY.path, "AC/DC"]]);
    // The filter would have hidden the new row.
    expect((screen.getByRole("searchbox", { name: "Find artist or album" }) as HTMLInputElement).value).toBe("");
    await waitFor(() => expect(document.activeElement).toBe(inTree("AC_DC")));
    expect(screen.queryByRole("textbox", { name: "Artist name" })).toBeNull();
    // The album being worked on stays open.
    expect(heading()).toBe("Play");
    expect(screen.getByText("Honey")).toBeTruthy();
  });

  it("keeps the name and says why when the server refuses it", async () => {
    const library = await mount();
    library.createArtist.mockRejectedValue(new Error("“Blur” already exists"));
    const field = openAddArtist();
    fireEvent.change(field, { target: { value: "Blur" } });
    submit(field);

    expect((await screen.findByRole("alert")).textContent).toBe("“Blur” already exists");
    expect(field.value).toBe("Blur");
    expect(document.activeElement).toBe(field);
    expect(notice()).toBeUndefined();
  });

  it("sends one request however often it is submitted while waiting", async () => {
    const library = await mount();
    library.createArtist.mockReturnValue(new Promise(() => undefined));
    const field = openAddArtist();
    fireEvent.change(field, { target: { value: "Elbow" } });
    submit(field);
    submit(field);
    expect(library.createArtist).toHaveBeenCalledTimes(1);
    expect((screen.getByRole("button", { name: "Add" }) as HTMLButtonElement).disabled).toBe(true);
  });

  it("cannot submit a blank name", async () => {
    const library = await mount();
    const field = openAddArtist();
    fireEvent.change(field, { target: { value: "   " } });
    expect((screen.getByRole("button", { name: "Add" }) as HTMLButtonElement).disabled).toBe(true);
    submit(field);
    expect(library.createArtist).not.toHaveBeenCalled();
  });

  it.each([
    ["Escape", (field: HTMLElement) => fireEvent.keyDown(field, { key: "Escape" })],
    ["Cancel", (field: HTMLElement) =>
      fireEvent.click(within(field.closest("form")!).getByRole("button", { name: "Cancel" }))],
  ])("closes on %s and returns to the button", async (_name, leave) => {
    const library = await mount();
    const field = openAddArtist();
    fireEvent.change(field, { target: { value: "Elbow" } });
    leave(field);
    expect(screen.queryByRole("textbox", { name: "Artist name" })).toBeNull();
    expect(document.activeElement).toBe(inTree("Add artist"));
    expect(library.createArtist).not.toHaveBeenCalled();
    expect(openAddArtist().value).toBe("");
  });

  it("works in a library with no artists, which says how to add one", async () => {
    await mount(liveLibrary({}));
    expect(screen.getByText(/Select Add artist/)).toBeTruthy();
    const field = openAddArtist();
    fireEvent.change(field, { target: { value: "Elbow" } });
    submit(field);
    await waitFor(() => expect(inTree("Elbow")).toBeTruthy());
  });

  it("is still offered when the folder filter matches nothing", async () => {
    await mount();
    fireEvent.change(screen.getByRole("searchbox", { name: "Find artist or album" }), { target: { value: "zzz" } });
    expect(screen.getByText("No matching artists or albums")).toBeTruthy();
    expect(openAddArtist()).toBeTruthy();
  });
});

/** The parts of the browser's drag payload the tree uses; jsdom has none. */
function payload(type?: string) {
  const types: string[] = type ? [type] : [];
  return { types, effectAllowed: "", dropEffect: "", setData: (kind: string) => types.push(kind) };
}

const startDrag = (name: string) => {
  const dataTransfer = payload();
  fireEvent.dragStart(inTree(name), { dataTransfer });
  return dataTransfer;
};
/** Hover, then release if the row accepts it, as a browser would. */
const dropOn = (name: string, dataTransfer: ReturnType<typeof payload>) => {
  const accepted = !fireEvent.dragOver(inTree(name), { dataTransfer });
  if (accepted) fireEvent.drop(inTree(name), { dataTransfer });
  return accepted;
};
const highlighted = () => tree().querySelectorAll(".is-drop-target").length;

describe("dragging an album to another artist", () => {
  it("sends the album and the artist, and shows the album under its new artist", async () => {
    const library = await mount();
    await open("Moby");
    const data = startDrag("Play");
    expect(data.types).toHaveLength(1);
    expect(data.effectAllowed).toBe("move");
    expect(dropOn("Blur", data)).toBe(true);

    await waitFor(() => expect(notice()).toBe("Moved “Play” to “Blur”."));
    expect(library.moveAlbum.mock.calls).toEqual([[at("Moby/Play"), at("Blur")]]);
    // Blur was collapsed; it opens to show where the album went.
    await waitFor(() => expect(inTree("Blur").getAttribute("aria-expanded")).toBe("true"));
    expect(within(tree()).getAllByRole("button", { name: "Play", exact: true })).toHaveLength(1);
    // The open artist lost the album, so its tracks are read again.
    await waitFor(() => expect(screen.queryByText("Honey")).toBeNull());
    expect(heading()).toBe("Moby");
    expect(highlighted()).toBe(0);
  });

  it("accepts a drop on one of the other artist's albums, and marks the whole artist", async () => {
    const library = await mount();
    await open("Blur");
    await open("Moby");
    const data = startDrag("Play");
    fireEvent.dragOver(inTree("Parklife"), { dataTransfer: data });
    const group = tree().querySelector(".is-drop-target")!;
    expect(group.textContent).toContain("Blur");
    expect(group.textContent).toContain("Parklife");

    // Crossing from one child to another is not leaving the artist.
    const leave = createEvent.dragLeave(inTree("Parklife"), { dataTransfer: data });
    Object.defineProperty(leave, "relatedTarget", { value: inTree("Blur") });
    fireEvent(inTree("Parklife"), leave);
    expect(highlighted()).toBe(1);
    fireEvent.dragLeave(inTree("Parklife"), { dataTransfer: data });
    expect(highlighted()).toBe(0);

    fireEvent.dragOver(inTree("Parklife"), { dataTransfer: data });
    fireEvent.drop(inTree("Parklife"), { dataTransfer: data });
    await waitFor(() => expect(library.moveAlbum.mock.calls).toEqual([[at("Moby/Play"), at("Blur")]]));
  });

  // Entering an element resets the browser's answer to "no drop" until it is
  // accepted, so an album let go of just then would stay where it was.
  it("accepts the album as soon as it enters, not only once it hovers", async () => {
    await mount();
    await open("Moby");
    const data = startDrag("Play");
    expect(fireEvent.dragEnter(inTree("Blur"), { dataTransfer: data })).toBe(false);
    expect(highlighted()).toBe(1);
    expect(fireEvent.dragEnter(inTree("Moby"), { dataTransfer: data })).toBe(true);
  });

  it("offers nothing on the album's own artist, to foreign drags, or for an artist row", async () => {
    const library = await mount();
    await open("Moby");
    const data = startDrag("Play");
    expect(dropOn("Moby", data)).toBe(false);
    expect(dropOn("18", data)).toBe(false);
    expect(highlighted()).toBe(0);
    fireEvent.dragEnd(inTree("Play"), { dataTransfer: data });

    expect(dropOn("Blur", payload("Files"))).toBe(false);
    expect(dropOn("Blur", payload("text/plain"))).toBe(false);
    expect(inTree("Blur").closest('[draggable="true"]')).toBeNull();
    expect(inTree("Play").closest('[draggable="true"]')).not.toBeNull();
    expect(dropOn("Blur", startDrag("Moby"))).toBe(false);
    expect(library.moveAlbum).not.toHaveBeenCalled();
  });

  it("clears the mark when the drag ends without a drop", async () => {
    await mount();
    await open("Moby");
    const data = startDrag("Play");
    fireEvent.dragOver(inTree("Blur"), { dataTransfer: data });
    expect(highlighted()).toBe(1);
    fireEvent.dragEnd(inTree("Play"), { dataTransfer: data });
    expect(highlighted()).toBe(0);
  });

  it("follows the open album to its new place, keeping the selection and the unsaved edit", async () => {
    const library = await mount();
    await open("Moby", "Play");
    fireEvent.click(screen.getByRole("button", { name: rowNamed("02.mp3") }));
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Edited" } });

    dropOn("Blur", startDrag("Play"));

    await waitFor(() => expect(library.api.readDirectory).toHaveBeenCalledWith(at("Blur/Play")));
    await waitFor(() => expect(screen.queryByText(/Opening/)).toBeNull());
    expect(heading()).toBe("Play");
    expect(inTree("Play").getAttribute("aria-current")).toBe("true");
    expect((screen.getByLabelText("Title") as HTMLInputElement).value).toBe("Edited");
    expect(screen.getByText(/Unsaved: Title/)).toBeTruthy();

    library.api.writeTracks.mockResolvedValue({ tracks: [], failures: [] });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(library.api.writeTracks).toHaveBeenCalledWith(
      [{ path: at("Blur/Play/02.mp3"), fields: expect.objectContaining({ title: "Edited" }) }]));
  });

  it("leaves an unrelated open album open", async () => {
    await mount();
    await open("Moby");
    await open("Blur", "Parklife");
    const field = openAddArtist();
    fireEvent.change(field, { target: { value: "Elbow" } });
    submit(field);
    await waitFor(() => expect(inTree("Elbow")).toBeTruthy());

    dropOn("Elbow", startDrag("Play"));
    await waitFor(() => expect(notice()).toBe("Moved “Play” to “Elbow”."));
    await waitFor(() => expect(screen.queryByText(/Loading artists/)).toBeNull());
    expect(heading()).toBe("Parklife");
    expect(screen.getByText("Girls")).toBeTruthy();
  });

  it("does not pull the reader back to a folder they left while the move waited", async () => {
    const library = await mount();
    const done = library.moveAlbum.getMockImplementation()!;
    let release = () => {};
    library.moveAlbum.mockImplementation(async (album, artist) => {
      await new Promise<void>((resolve) => { release = resolve; });
      return done(album, artist);
    });
    await open("Moby", "Play");
    dropOn("Blur", startDrag("Play"));
    // Another move cannot start while one is running.
    expect(inTree("18").closest('[draggable="true"]')).toBeNull();
    fireEvent.click(inTree("18"));
    await waitFor(() => expect(heading()).toBe("18"));
    release();
    await waitFor(() => expect(notice()).toBe("Moved “Play” to “Blur”."));
    await waitFor(() => expect(screen.queryByText(/Loading artists/)).toBeNull());
    expect(heading()).toBe("18");
  });

  it("shows why a move failed and changes nothing", async () => {
    const library = await mount();
    library.moveAlbum.mockRejectedValue(new Error("Blur/Play already exists; nothing can be moved"));
    await open("Moby", "Play");
    const reads = library.api.listDirectory.mock.calls.length;
    dropOn("Blur", startDrag("Play"));

    expect((await screen.findByRole("alert")).textContent).toBe("Blur/Play already exists; nothing can be moved");
    expect(library.api.listDirectory.mock.calls.length).toBe(reads);
    expect(heading()).toBe("Play");
    expect(screen.getByText("Honey")).toBeTruthy();
    expect(notice()).toBeUndefined();
  });

  it("cannot start while unsaved edits are being saved", async () => {
    const library = await mount();
    library.api.writeTracks.mockReturnValue(new Promise(() => undefined));
    await open("Moby", "Play");
    fireEvent.click(screen.getByRole("button", { name: rowNamed("01.mp3") }));
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Edited" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(inTree("Play").closest('[draggable="true"]')).toBeNull());
  });
});

describe("artist tree adapter", () => {
  it.each([
    ["library%3Acreate-artist", { libraryPath: "/lib", name: "AC/DC" },
      (options: Parameters<typeof createArtistFolder>[2]) => createArtistFolder("/lib", "AC/DC", options)],
    ["library%3Amove-album", { albumPath: "/lib/A/B", artistPath: "/lib/C" },
      (options: Parameters<typeof moveAlbumToArtist>[2]) => moveAlbumToArtist("/lib/A/B", "/lib/C", options)],
  ])("posts to %s", async (command, body, call) => {
    const fetchMock = vi.fn().mockResolvedValue(new Response(JSON.stringify({ path: "/lib/x" }), { status: 200 }));
    await expect(call({ fetch: fetchMock, baseUrl: "https://soundrobe.test" })).resolves.toEqual({ path: "/lib/x" });
    expect(fetchMock).toHaveBeenCalledWith(
      `https://soundrobe.test/api/v1/commands/${command}`,
      expect.objectContaining({ method: "POST", body: JSON.stringify(body) }),
    );
  });
});
