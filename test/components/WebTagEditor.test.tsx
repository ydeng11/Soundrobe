// @vitest-environment jsdom
/**
 * The tag editor is where a person changes files, so these tests pin what keeps
 * those changes safe: nothing is written until Save, Cancel and Escape undo
 * rather than write, several tracks edit only what they share, and a failure is
 * said where Save was pressed with the work still there.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { TrackData } from "../../src/shared/desktop-api";
import { TagEditor, type TagEditorProps } from "../../src/web/TagEditor";
import { useTagDrafts } from "../../src/web/useTagDrafts";

afterEach(cleanup);

function track(path: string, overrides: Partial<TrackData> = {}): TrackData {
  return {
    path, title: "Opening Track", artist: "Lead", artists: ["Lead"], album: "Album",
    albumArtist: "Lead", albumArtists: ["Lead"], trackNumber: 1, trackTotal: 9,
    discNumber: 1, discTotal: 2, year: "2019", genre: "Ambient", composer: null,
    comment: null, description: null, lyrics: null, compilation: null,
    musicbrainzTrackId: null, musicbrainzAlbumId: null, musicbrainzArtistId: null,
    discogsArtistId: null, discogsReleaseId: null, hasCover: false, sizeBytes: 1,
    bitrate: null, sampleRate: null, codec: "flac", duration: 1, ...overrides,
  };
}

const A = track("/m/a.flac", { title: "A", album: "First Album" });
const B = track("/m/b.flac", { title: "B", album: "Second Album" });

function Harness({
  selection,
  writeTracks,
  ...props
}: { selection: TrackData[]; writeTracks: Window["api"]["writeTracks"] } & Partial<TagEditorProps>) {
  const all = [A, B, ...selection.filter((item) => item.path !== A.path && item.path !== B.path)];
  const drafts = useTagDrafts({ api: { writeTracks }, tracks: all, onWritten: () => undefined });
  return <TagEditor tracks={selection} suggestionTracks={all} drafts={drafts} onMoreTags={vi.fn()} {...props} />;
}

const okWrite = () =>
  vi.fn(async (updates: Array<{ path: string; fields: Record<string, unknown> }>) => ({
    tracks: updates.map((update) => track(update.path)),
    failures: [],
  }));

const button = (name: string | RegExp) => screen.getByRole("button", { name }) as HTMLButtonElement;

describe("TagEditor with one track", () => {
  it("offers the key tags and leaves the rest to More tags", () => {
    render(<Harness selection={[A]} writeTracks={okWrite()} />);
    for (const label of ["Title", "Artist", "Album artist", "Album", "Genre", "Year", "Track", "Disc"]) {
      expect(screen.getByLabelText(label)).toBeTruthy();
    }
    expect(screen.queryByLabelText("Composer")).toBeNull();
    // The file name is not a tag, and the table already shows it.
    expect(screen.queryByLabelText("File Name")).toBeNull();
    expect(screen.getByText("of 9")).toBeTruthy();
    expect(screen.getByText("of 2")).toBeTruthy();
  });

  it("keeps Save disabled until a field changes, so Cancel can never write", () => {
    const writeTracks = okWrite();
    render(<Harness selection={[A]} writeTracks={writeTracks} />);
    expect(button("Save").disabled).toBe(true);

    fireEvent.change(screen.getByLabelText("Title"), { target: { value: "Changed" } });
    expect(button("Save").disabled).toBe(false);
    expect(screen.getByText(/Unsaved: Title/)).toBeTruthy();

    fireEvent.click(button("Cancel"));
    expect(button("Save").disabled).toBe(true);
    expect((screen.getByLabelText("Title") as HTMLInputElement).value).toBe("A");
    expect(writeTracks).not.toHaveBeenCalled();
  });

  it("saves the staged patch through writeTracks and confirms it", async () => {
    const writeTracks = okWrite();
    render(<Harness selection={[A]} writeTracks={writeTracks} />);
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.click(button("Save"));

    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([{ path: A.path, fields: { genre: "Jazz" } }]);
  });

  it("saves with the keyboard shortcut", async () => {
    const writeTracks = okWrite();
    render(<Harness selection={[A]} writeTracks={writeTracks} />);
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.keyDown(screen.getByLabelText("Genre"), { key: "s", ctrlKey: true });
    await waitFor(() => expect(writeTracks).toHaveBeenCalledTimes(1));
  });

  it("Escape undoes the field's draft, and a second Escape returns to the table", () => {
    const onReturnToTable = vi.fn();
    render(<Harness selection={[A]} writeTracks={okWrite()} onReturnToTable={onReturnToTable} />);
    const genre = screen.getByLabelText("Genre") as HTMLInputElement;
    fireEvent.change(genre, { target: { value: "Jazz" } });

    fireEvent.keyDown(genre, { key: "Escape" });
    expect(genre.value).toBe("Ambient");
    expect(onReturnToTable).not.toHaveBeenCalled();

    fireEvent.keyDown(genre, { key: "Escape" });
    expect(onReturnToTable).toHaveBeenCalledTimes(1);
  });

  it("steps to the neighbouring track with Alt+Arrow and offers Prev and Next", () => {
    const onStep = vi.fn();
    render(<Harness selection={[A]} writeTracks={okWrite()} onStep={onStep} canStep={{ prev: false, next: true }} />);
    fireEvent.keyDown(screen.getByLabelText("Genre"), { key: "ArrowDown", altKey: true });
    expect(onStep).toHaveBeenCalledWith(1);
    expect(button("Prev").disabled).toBe(true);
    fireEvent.click(button("Next"));
    expect(onStep).toHaveBeenCalledTimes(2);
  });

  it("points at guest credits instead of flattening them into one text field", () => {
    const onMoreTags = vi.fn();
    const guest = track("/m/g.flac", { artists: ["Lead", "Guest", "Other"] });
    render(<Harness selection={[guest]} writeTracks={okWrite()} onMoreTags={onMoreTags} />);
    expect((screen.getByLabelText("Artist") as HTMLInputElement).value).toBe("Lead");
    fireEvent.click(button(/2 more artists/));
    expect(onMoreTags).toHaveBeenCalledWith("artists");
  });

  it("flags a missing required tag before the file is touched", () => {
    render(<Harness selection={[track("/m/x.flac", { genre: null })]} writeTracks={okWrite()} />);
    expect(screen.getByText("Missing genre")).toBeTruthy();
    expect((screen.getByLabelText("Genre") as HTMLInputElement).placeholder).toBe("Missing");
  });

  it("reports whether a lyrics sidecar sits beside the file", () => {
    const { rerender } = render(<Harness selection={[A]} writeTracks={okWrite()} hasLrc />);
    expect(screen.getByTestId("editor-lrc-status").textContent).toBe("Present");
    rerender(<Harness selection={[A]} writeTracks={okWrite()} hasLrc={false} />);
    expect(screen.getByTestId("editor-lrc-status").textContent).toBe("None");
  });

  it("asks for a selection instead of rendering empty fields", () => {
    render(<Harness selection={[]} writeTracks={okWrite()} />);
    expect(screen.getByTestId("editor-empty")).toBeTruthy();
    expect(screen.queryByLabelText("Title")).toBeNull();
  });

  it("says why a save failed where Save was pressed, keeps the edit, and retries", async () => {
    const writeTracks = vi.fn()
      .mockRejectedValueOnce(new Error("disk is read-only"))
      .mockImplementation(okWrite());
    render(<Harness selection={[A]} writeTracks={writeTracks} />);
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    fireEvent.click(button("Save"));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("disk is read-only");
    expect((screen.getByLabelText("Genre") as HTMLInputElement).value).toBe("Jazz");

    fireEvent.click(button("Retry save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledTimes(2);
  });
});

describe("TagEditor with several tracks", () => {
  it("shows only what the tracks share, and Mixed values where they disagree", () => {
    render(<Harness selection={[A, B]} writeTracks={okWrite()} />);
    expect(screen.queryByLabelText("Title")).toBeNull();
    expect(screen.queryByLabelText("Track")).toBeNull();
    expect(screen.getByText(/Title and track number stay per track/)).toBeTruthy();
    const album = screen.getByLabelText("Album") as HTMLInputElement;
    expect(album.value).toBe("");
    expect(album.placeholder).toBe("Mixed values");
    expect((screen.getByLabelText("Year") as HTMLInputElement).value).toBe("2019");
  });

  it("writes a shared Genre to every selected file in one call and never an untouched mixed field", async () => {
    const writeTracks = okWrite();
    render(<Harness selection={[A, B]} writeTracks={writeTracks} />);
    fireEvent.change(screen.getByLabelText("Genre"), { target: { value: "Jazz" } });
    expect(button("Save 2 files").disabled).toBe(false);
    fireEvent.click(button("Save 2 files"));

    await screen.findByText("Tags saved to 2 files");
    expect(writeTracks).toHaveBeenCalledTimes(1);
    expect(writeTracks).toHaveBeenCalledWith([
      { path: A.path, fields: { genre: "Jazz" } },
      { path: B.path, fields: { genre: "Jazz" } },
    ]);
  });

  it("offers every artist credit through an All names chip", () => {
    const onMoreTags = vi.fn();
    const guest = track("/m/g.flac", { artists: ["Lead", "Guest"] });
    render(<Harness selection={[A, guest]} writeTracks={okWrite()} onMoreTags={onMoreTags} />);
    fireEvent.click(button(/Edit every artist credit/));
    expect(onMoreTags).toHaveBeenCalledWith("artists");
  });
});
