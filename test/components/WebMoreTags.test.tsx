// @vitest-environment jsdom
/**
 * More tags holds every tag the editor does not show, for one or several
 * files. The promise that matters is scope: a value that exists changes only on
 * the files that carry it, so a rename never spreads a guest artist onto a
 * track that never had one, and a failed write leaves the edits to retry.
 */

import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ExtraTag, TrackData } from "../../src/shared/desktop-api";
import { MoreTagsDialog, type MoreTagsDialogProps } from "../../src/web/MoreTagsDialog";
import { installDialogPolyfill } from "../helpers/dialog";

beforeAll(installDialogPolyfill);
afterEach(cleanup);

function track(path: string, overrides: Partial<TrackData> = {}): TrackData {
  return {
    path, title: path, artist: "Lead", artists: ["Lead"], album: "Album",
    albumArtist: "Lead", albumArtists: ["Lead"], trackNumber: 1, trackTotal: 2,
    discNumber: 1, discTotal: 1, year: "2019", genre: "Ambient", composer: null, remixers: [],
    comment: null, description: null, lyrics: null, compilation: null,
    musicbrainzTrackId: null, musicbrainzAlbumId: null, musicbrainzArtistId: null,
    discogsArtistId: null, discogsReleaseId: null, hasCover: false, sizeBytes: 1,
    bitrate: null, sampleRate: null, codec: "flac", duration: 1, ...overrides,
  };
}

const A = track("/m/a.flac", { artists: ["Lead", "Guest"] });
const B = track("/m/b.flac", { artists: ["Lead"] });

function makeApi(overrides: Partial<MoreTagsDialogProps["api"]> = {}): MoreTagsDialogProps["api"] {
  return {
    readExtraTags: vi.fn(async (path: string): Promise<ExtraTag[]> =>
      path === A.path ? [{ key: "MOOD", value: "calm", source: "vorbis" }] : []),
    writeTracks: vi.fn(async (updates) => ({ tracks: updates.map((u) => track(u.path)), failures: [] })),
    writeExtraTagsBatch: vi.fn(async (updates) => updates.map((u) => track(u.path))),
    ...overrides,
  };
}

async function open(tracks: TrackData[], api = makeApi(), extra: Partial<MoreTagsDialogProps> = {}) {
  const props = { onClose: vi.fn(), onApplied: vi.fn(), ...extra };
  render(<MoreTagsDialog api={api} tracks={tracks} {...props} />);
  await screen.findByRole("button", { name: "Add tag" });
  return { api, ...props };
}

const apply = (name: string | RegExp) => screen.getByRole("button", { name }) as HTMLButtonElement;

describe("MoreTagsDialog", () => {
  it("shows how many selected files carry each value", async () => {
    await open([A, B]);
    const rowOf = (label: string) => screen.getByLabelText(label).closest(".sr-more__kv")!.textContent;
    expect(rowOf("Artists: Lead")).toContain("2/2");
    expect(rowOf("Artists: Guest")).toContain("1/2");
  });

  it("writes other tags before standard fields, so a standard edit is the one left on disk", async () => {
    // The extra-tag writer rewrites COMMENT and ARTISTS from its list; written second,
    // it would put the old comment back over the one just saved.
    const order: string[] = [];
    const api = makeApi({
      readExtraTags: vi.fn(async () => [
        { key: "COMMENT", value: "old", source: "vorbis" },
        { key: "MOOD", value: "calm", source: "vorbis" },
      ]),
      writeTracks: vi.fn(async (updates) => { order.push("tracks"); return { tracks: updates.map((u) => track(u.path)), failures: [] }; }),
      writeExtraTagsBatch: vi.fn(async (updates) => { order.push("extras"); return updates.map((u) => track(u.path)); }),
    });
    const { onApplied } = await open([track("/m/c.flac", { comment: "old" })], api);
    fireEvent.change(screen.getByLabelText("Comment: old"), { target: { value: "new" } });
    fireEvent.change(screen.getByLabelText("MOOD: calm"), { target: { value: "tense" } });
    fireEvent.click(apply(/^Apply/));

    await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
    expect(order).toEqual(["extras", "tracks"]);
    expect(api.writeTracks).toHaveBeenCalledWith([{ path: "/m/c.flac", fields: { comment: "new" } }]);
  });

  it("renaming a guest artist writes only the file that carries it", async () => {
    const { api, onApplied } = await open([A, B]);
    fireEvent.change(screen.getByLabelText("Artists: Guest"), { target: { value: "Visitor" } });
    expect(apply("Apply to 1 file").disabled).toBe(false);
    fireEvent.click(apply("Apply to 1 file"));

    await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
    expect(api.writeTracks).toHaveBeenCalledTimes(1);
    expect(api.writeTracks).toHaveBeenCalledWith([{ path: A.path, fields: { artists: ["Lead", "Visitor"] } }]);
    expect(api.writeExtraTagsBatch).not.toHaveBeenCalled();
  });

  it("writes other tags through the extra-tag batch with each file's whole list", async () => {
    const { api } = await open([A, B]);
    fireEvent.click(screen.getByRole("button", { name: "Add tag" }));
    fireEvent.change(screen.getByPlaceholderText("e.g. MOOD"), { target: { value: "label" } });
    fireEvent.keyDown(screen.getByPlaceholderText("e.g. MOOD"), { key: "Enter" });
    fireEvent.change(screen.getByLabelText("New label value"), { target: { value: "ECM" } });
    fireEvent.click(apply("Apply to 2 files"));

    await waitFor(() => expect(api.writeExtraTagsBatch).toHaveBeenCalledTimes(1));
    expect(api.writeExtraTagsBatch).toHaveBeenCalledWith([
      { path: A.path, tags: [{ key: "MOOD", value: "calm" }, { key: "LABEL", value: "ECM" }] },
      { path: B.path, tags: [{ key: "LABEL", value: "ECM" }] },
    ]);
  });

  it("stays open with the error and the edits when a write fails, then applies on retry", async () => {
    const writeTracks = vi.fn()
      .mockResolvedValueOnce({ tracks: [], failures: [{ path: A.path, error: "locked" }] })
      .mockImplementation(async (updates: Array<{ path: string }>) => ({ tracks: updates.map((u) => track(u.path)), failures: [] }));
    const { onApplied, onClose } = await open([A, B], makeApi({ writeTracks }));
    fireEvent.change(screen.getByLabelText("Artists: Guest"), { target: { value: "Visitor" } });
    fireEvent.click(apply("Apply to 1 file"));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("locked");
    expect(onApplied).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect((screen.getByLabelText("Artists: Guest") as HTMLInputElement).value).toBe("Visitor");

    fireEvent.click(apply("Apply to 1 file"));
    await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
  });

  it("tells the caller about files that were written before another failed", async () => {
    const writeTracks = vi.fn(async () => ({ tracks: [track(A.path)], failures: [{ path: B.path, error: "locked" }] }));
    const onWritten = vi.fn();
    await open([A, B], makeApi({ writeTracks }), { onWritten });
    fireEvent.change(screen.getByLabelText("Artists: Lead"), { target: { value: "Band" } });
    fireEvent.click(apply("Apply to 2 files"));
    await screen.findByRole("alert");
    expect(onWritten).toHaveBeenCalledWith([expect.objectContaining({ path: A.path })]);
  });

  it("names the failure when other tags cannot be read, instead of hiding them silently", async () => {
    const api = makeApi({ readExtraTags: vi.fn(async () => { throw new Error("unreadable"); }) });
    await open([A], api);
    expect(screen.getByText(/could not be read, so they are hidden. unreadable/)).toBeTruthy();
  });

  it("shows every tag the files carry and no empty rows for tags they lack", async () => {
    const api = makeApi({
      readExtraTags: vi.fn(async () => [
        { key: "ENCODER", value: "EAC", source: "vorbis" },
        { key: "REPLAYGAIN_TRACK_GAIN", value: "-6.1 dB", source: "vorbis" },
      ]),
    });
    await open([A, B], api);
    expect(screen.getByLabelText("ENCODER: EAC")).toBeTruthy();
    expect(screen.getByLabelText("REPLAYGAIN_TRACK_GAIN: -6.1 dB")).toBeTruthy();
    expect(screen.queryAllByLabelText(/^New /)).toEqual([]);
    expect(screen.queryByRole("region", { name: "Notes" })).toBeNull();
  });

  it("says so when the files carry no other tags, rather than showing an empty body", async () => {
    await open([track("/m/bare.flac", { artists: [], artist: null, albumArtists: [], albumArtist: null })]);
    expect(screen.getByText(/no other tags/i)).toBeTruthy();
  });

  it("offers lyrics for one file only", async () => {
    const offered = () => {
      fireEvent.click(screen.getByRole("button", { name: "Add tag" }));
      return [...screen.getByRole("combobox").querySelectorAll("option")].map((option) => option.textContent);
    };
    await open([A]);
    expect(offered()).toContain("Lyrics");
    cleanup();
    await open([A, B]);
    expect(offered()).not.toContain("Lyrics");
  });

  it("keeps Escape to itself so an enclosing drawer is not closed with it", async () => {
    const outer = vi.fn();
    render(
      <div onKeyDown={outer}>
        <MoreTagsDialog api={makeApi()} tracks={[A]} onClose={vi.fn()} onApplied={vi.fn()} />
      </div>,
    );
    await screen.findByRole("button", { name: "Add tag" });
    fireEvent.keyDown(screen.getByLabelText("Artists: Lead"), { key: "Escape" });
    expect(outer).not.toHaveBeenCalled();
  });

  it("asks before discarding edits on Cancel", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const { onClose } = await open([A]);
    fireEvent.change(screen.getByLabelText("Artists: Guest"), { target: { value: "Visitor" } });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(confirm).toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    confirm.mockReturnValue(true);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    confirm.mockRestore();
  });
});
