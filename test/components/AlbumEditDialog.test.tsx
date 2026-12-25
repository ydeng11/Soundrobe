// @vitest-environment jsdom
/**
 * The album edit dialog is how an operator fixes a whole release without
 * leaving Monitoring, so these tests pin the promises that matter: every track
 * starts selected so album-level fields edit at once, a save is one batch
 * write, a failed write is shown rather than swallowed, and the More tags dialog
 * reaches the tags the editor has no field for.
 */

import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { AlbumEditDialog, type AlbumEditDialogProps } from "../../src/web/AlbumEditDialog";
import type { ExtraTag, TrackData } from "../../src/shared/desktop-api";
import { installDialogPolyfill } from "../helpers/dialog";
import { installMemoryStorage } from "../helpers/storage";

beforeAll(installDialogPolyfill);
afterEach(() => cleanup());

const ALBUM = "/library/Artist/Album";

function track(path: string, overrides: Partial<TrackData> = {}): TrackData {
  return {
    path,
    title: path.endsWith("a.flac") ? "Alpha" : "Beta",
    artist: "Artist",
    artists: ["Artist"],
    album: "Album",
    albumArtist: "Artist",
    albumArtists: ["Artist"],
    remixers: [],
    trackNumber: path.endsWith("a.flac") ? 1 : 2,
    trackTotal: 2,
    discNumber: 1,
    discTotal: 1,
    year: "2019",
    genre: "Ambient",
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
    sizeBytes: 1000,
    bitrate: 900000,
    sampleRate: 44100,
    codec: "flac",
    duration: 60,
    ...overrides,
  };
}

const A = `${ALBUM}/a.flac`;
const B = `${ALBUM}/b.flac`;

function makeApi(overrides: Partial<AlbumEditDialogProps["api"]> = {}): AlbumEditDialogProps["api"] {
  return {
    readDirectory: vi.fn(async () => ({
      path: ALBUM,
      name: "Album",
      subdirs: [],
      tracks: [track(A), track(B)],
      audioCount: 2,
    })),
    listDirectory: vi.fn(async () => []),
    getCoverDataUrl: vi.fn(async () => null),
    writeTracks: vi.fn(async (updates) => ({
      tracks: updates.map((update) => track(update.path, update.fields as Partial<TrackData>)),
      failures: [],
    })),
    readExtraTags: vi.fn(async (path: string): Promise<ExtraTag[]> =>
      path === A ? [{ key: "MOOD", value: "calm", source: "vorbis" }] : [{ key: "MOOD", value: "tense", source: "vorbis" }],
    ),
    writeExtraTagsBatch: vi.fn(async (updates) => updates.map((update) => track(update.path))),
    checkFileExists: vi.fn(async () => true),
    ...overrides,
  };
}

async function openDialog(api = makeApi(), onClose = vi.fn()) {
  render(<AlbumEditDialog albumPath={ALBUM} api={api} onClose={onClose} />);
  await screen.findByRole("heading", { name: "2 tracks selected" });
  return { api, onClose };
}

/** Genre is a list: type one genre in its add box and press Enter. */
function addGenre(genre: string) {
  fireEvent.change(screen.getByLabelText("Genre"), { target: { value: genre } });
  fireEvent.keyDown(screen.getByLabelText("Genre"), { key: "Enter" });
}

describe("AlbumEditDialog", () => {
  it("names the album and starts with every track selected", async () => {
    await openDialog();
    expect(screen.getByRole("dialog", { name: /Album/ })).toBeTruthy();
    expect(screen.getAllByTestId("workspace-row")).toHaveLength(2);
    expect(screen.getByRole("heading", { name: "2 tracks selected" })).toBeTruthy();
  });

  it("saves a Genre edit to every selected track in one write", async () => {
    const { api } = await openDialog();
    addGenre("Jazz");
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledTimes(1));
    expect(api.writeTracks).toHaveBeenCalledWith([
      { path: A, fields: { genre: "Ambient; Jazz" } },
      { path: B, fields: { genre: "Ambient; Jazz" } },
    ]);
    // The read-back replaces the rows, so the editor reflects what is on disk.
    expect(await screen.findByText("Tags saved to 2 files")).toBeTruthy();
  });

  it("shows a typed value in its row, as the workspace does", async () => {
    await openDialog();
    const rows = () => screen.getAllByTestId("workspace-row");
    fireEvent.click(within(rows()[0]).getByRole("button"));
    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Typed" } });

    expect(rows()[0].querySelector(".sr-pending")!.textContent).toBe("Typed");
    expect(within(rows()[0]).getByText("Unsaved")).toBeTruthy();
    expect(within(rows()[1]).queryByText("Unsaved")).toBeNull();
  });

  it("asks before Escape throws away unsaved edits, and closes freely when there are none", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const { onClose } = await openDialog();
    addGenre("Jazz");
    fireEvent.keyDown(screen.getByRole("heading", { name: "2 tracks selected" }), { key: "Escape" });
    expect(confirm).toHaveBeenCalledTimes(1);
    // Closing loses these, so the question says how many files that is.
    expect(confirm).toHaveBeenCalledWith("Discard unsaved changes to 2 files?");
    expect(onClose).not.toHaveBeenCalled();

    confirm.mockReturnValue(true);
    fireEvent.keyDown(screen.getByRole("heading", { name: "2 tracks selected" }), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    confirm.mockRestore();
  });

  it("closes without asking when nothing was edited", async () => {
    const confirm = vi.spyOn(window, "confirm");
    const { onClose } = await openDialog();
    fireEvent.keyDown(screen.getByRole("heading", { name: "2 tracks selected" }), { key: "Escape" });
    expect(confirm).not.toHaveBeenCalled();
    expect(onClose).toHaveBeenCalledTimes(1);
    confirm.mockRestore();
  });

  it("edits one track when a single row is selected", async () => {
    await openDialog();
    fireEvent.click(within(screen.getAllByTestId("workspace-row")[1]).getByRole("button"));

    const title = screen.getByLabelText("Title") as HTMLInputElement;
    await waitFor(() => expect(title.disabled).toBe(false));
    expect(title.value).toBe("Beta");
  });

  it("shows a failed write as a save error instead of swallowing it", async () => {
    const api = makeApi({
      writeTracks: vi.fn(async () => {
        throw new Error("disk is read-only");
      }),
    });
    await openDialog(api);
    addGenre("Jazz");
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("disk is read-only");
    // The edit is still there to retry.
    expect(screen.getByLabelText("Genre: Jazz")).toBeTruthy();
  });

  it("reports per-file failures from a batch write as a failed save", async () => {
    const api = makeApi({
      writeTracks: vi.fn(async () => ({
        tracks: [track(A, { genre: "Jazz" })],
        failures: [{ path: B, error: "locked" }],
      })),
    });
    await openDialog(api);
    addGenre("Jazz");
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toBe("1 of 2 selected files was not saved. locked. Your changes are kept.");
  });

  it("reaches tags the editor has no field for through More tags, read only once opened", async () => {
    const { api } = await openDialog();
    expect(api.readExtraTags).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "More tags…" }));

    const dialog = await screen.findByRole("dialog", { name: "More tags" });
    expect(await within(dialog).findByLabelText("MOOD: calm")).toBeTruthy();
    expect(within(dialog).getByLabelText("MOOD: tense")).toBeTruthy();
    expect(api.readExtraTags).toHaveBeenCalledTimes(2);
  });

  it("applies a More tags edit to the tracks that carry it and keeps the album open", async () => {
    const { api, onClose } = await openDialog();
    fireEvent.click(screen.getByRole("button", { name: "More tags…" }));
    const dialog = await screen.findByRole("dialog", { name: "More tags" });
    fireEvent.change(await within(dialog).findByLabelText("MOOD: calm"), { target: { value: "serene" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Apply to 1 file" }));

    await waitFor(() => expect(api.writeExtraTagsBatch).toHaveBeenCalledTimes(1));
    expect(api.writeExtraTagsBatch).toHaveBeenCalledWith([{ path: A, tags: [{ key: "MOOD", value: "serene" }] }]);
    expect(await screen.findByText("Tags saved to file")).toBeTruthy();
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByTestId("album-edit-dialog")).toBeTruthy();
  });

  it("closing More tags with Escape leaves the album dialog open", async () => {
    const { onClose } = await openDialog();
    fireEvent.click(screen.getByRole("button", { name: "More tags…" }));
    const dialog = await screen.findByRole("dialog", { name: "More tags" });
    fireEvent.keyDown(await within(dialog).findByLabelText("MOOD: calm"), { key: "Escape" });
    expect(onClose).not.toHaveBeenCalled();
  });

  it("undoes a field edit on Escape instead of closing the dialog", async () => {
    const { onClose } = await openDialog();
    addGenre("Jazz");
    fireEvent.keyDown(screen.getByLabelText("Genre"), { key: "Escape" });
    expect(screen.queryByLabelText("Genre: Jazz")).toBeNull();
    expect(screen.getByLabelText("Genre: Ambient")).toBeTruthy();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("says so when the album cannot be read", async () => {
    const api = makeApi({
      readDirectory: vi.fn(async () => {
        throw new Error("no such folder");
      }),
    });
    render(<AlbumEditDialog albumPath={ALBUM} api={api} onClose={vi.fn()} />);
    expect((await screen.findByRole("alert")).textContent).toContain("no such folder");
  });

  it("has no Select all or Select none buttons, because a click and the row menu do that work", async () => {
    await openDialog();
    expect(screen.queryByRole("button", { name: "Select all" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Select none" })).toBeNull();
  });

  it("selects just one track when any cell of its row is clicked", async () => {
    await openDialog();
    const rows = screen.getAllByTestId("workspace-row");
    fireEvent.click(rows[1].querySelector('td[data-column="genres"]')!);
    expect(rows[1].getAttribute("aria-selected")).toBe("true");
    expect(rows[0].getAttribute("aria-selected")).toBe("false");
    expect((screen.getByLabelText("Title") as HTMLInputElement).value).toBe("Beta");
  });

  it("adds a track to the selection on Cmd-click and keeps both on a double-click", async () => {
    await openDialog();
    const rows = screen.getAllByTestId("workspace-row");
    fireEvent.click(rows[0].querySelector('td[data-column="genres"]')!);
    fireEvent.click(rows[1].querySelector('td[data-column="genres"]')!, { metaKey: true });
    expect(await screen.findByRole("heading", { name: "2 tracks selected" })).toBeTruthy();
    fireEvent.doubleClick(rows[1].querySelector('td[data-column="genres"]')!);
    expect(screen.getByRole("heading", { name: "2 tracks selected" })).toBeTruthy();
  });

  it("opens More tags for just the clicked track from the row's right-click menu", async () => {
    const { api } = await openDialog();
    const rows = screen.getAllByTestId("workspace-row");
    fireEvent.click(rows[1].querySelector('td[data-column="genres"]')!);
    fireEvent.contextMenu(rows[1], { clientX: 20, clientY: 20 });

    const menu = await screen.findByRole("menu", { name: "Actions for 1 track" });
    fireEvent.click(within(menu).getByRole("menuitem", { name: /More tags/ }));
    const dialog = await screen.findByRole("dialog", { name: "More tags" });
    expect(await within(dialog).findByLabelText("MOOD: tense")).toBeTruthy();
    expect(within(dialog).queryByLabelText("MOOD: calm")).toBeNull();
    expect(api.readExtraTags).toHaveBeenCalledTimes(1);
  });

  it("selects every track again from the row menu", async () => {
    await openDialog();
    const rows = screen.getAllByTestId("workspace-row");
    fireEvent.click(rows[0].querySelector('td[data-column="genres"]')!);
    fireEvent.contextMenu(rows[0]);
    fireEvent.click(await screen.findByRole("menuitem", { name: /Select all tracks/ }));
    expect(await screen.findByRole("heading", { name: "2 tracks selected" })).toBeTruthy();
  });

  it("closes the row menu on Escape without closing the album dialog", async () => {
    const { onClose } = await openDialog();
    fireEvent.contextMenu(screen.getAllByTestId("workspace-row")[0]);
    fireEvent.keyDown(await screen.findByRole("menu"), { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("shows the columns the workspace is set to show, with the # and Time columns", async () => {
    const restore = installMemoryStorage({ "soundrobe.web.workspace.columns.v2": JSON.stringify(["fileName", "genres"]) });
    try {
      await openDialog();
      const headers = screen.getAllByRole("columnheader").map((header) => header.textContent?.replace(/\s+/g, " ").trim());
      expect(headers[0]).toContain("#");
      expect(headers.some((text) => text?.startsWith("Genres"))).toBe(true);
      expect(headers.some((text) => text?.startsWith("Year"))).toBe(false);
      expect(headers[headers.length - 1]).toContain("Time");
    } finally {
      restore();
    }
  });

  it("filters the album's rows from the header", async () => {
    await openDialog();
    fireEvent.click(screen.getByRole("button", { name: "Filter Track" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Filter Track" }), { target: { value: "beta" } });
    expect(screen.getAllByTestId("workspace-row")).toHaveLength(1);
  });
});
