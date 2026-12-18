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
    ...overrides,
  };
}

async function openDialog(api = makeApi(), onClose = vi.fn()) {
  render(<AlbumEditDialog albumPath={ALBUM} api={api} onClose={onClose} />);
  await screen.findByText("2 of 2 selected");
  return { api, onClose };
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
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    await waitFor(() => expect(api.writeTracks).toHaveBeenCalledTimes(1));
    expect(api.writeTracks).toHaveBeenCalledWith([
      { path: A, fields: { genre: "Jazz" } },
      { path: B, fields: { genre: "Jazz" } },
    ]);
    // The read-back replaces the rows, so the editor reflects what is on disk.
    expect(await screen.findByText("Tags saved to 2 files")).toBeTruthy();
  });

  it("edits one track when a single row is selected", async () => {
    await openDialog();
    fireEvent.click(within(screen.getAllByTestId("workspace-row")[1]).getByRole("button"));

    expect(await screen.findByText("1 of 2 selected")).toBeTruthy();
    const title = screen.getByLabelText("Title") as HTMLInputElement;
    expect(title.disabled).toBe(false);
    expect(title.value).toBe("Beta");
  });

  it("shows a failed write as a save error instead of swallowing it", async () => {
    const api = makeApi({
      writeTracks: vi.fn(async () => {
        throw new Error("disk is read-only");
      }),
    });
    await openDialog(api);
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("disk is read-only");
    // The edit is still there to retry.
    expect((screen.getByLabelText("Genre") as HTMLInputElement).value).toBe("Jazz");
  });

  it("reports per-file failures from a batch write as a failed save", async () => {
    const api = makeApi({
      writeTracks: vi.fn(async () => ({
        tracks: [track(A, { genre: "Jazz" })],
        failures: [{ path: B, error: "locked" }],
      })),
    });
    await openDialog(api);
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.click(screen.getByRole("button", { name: "Save 2 files" }));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("b.flac");
    expect(alert.textContent).toContain("locked");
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
    const genre = screen.getByLabelText("Genre") as HTMLInputElement;
    fireEvent.change(genre, { target: { value: "Jazz" } });
    fireEvent.keyDown(genre, { key: "Escape" });
    expect(genre.value).toBe("Ambient");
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

  it("selects all and none from the toolbar", async () => {
    await openDialog();
    fireEvent.click(screen.getByRole("button", { name: "Select none" }));
    expect(await screen.findByText("0 of 2 selected")).toBeTruthy();
    expect(screen.getByTestId("editor-empty")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Select all" }));
    expect(await screen.findByText("2 of 2 selected")).toBeTruthy();
  });
});
