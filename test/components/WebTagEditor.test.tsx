// @vitest-environment jsdom
/**
 * The tag editor is where a person changes files, so these tests pin what keeps
 * those changes safe: nothing is written until Save, Cancel and Escape undo
 * rather than write, several tracks edit only what they share, and a failure is
 * said where Save was pressed with the work still there. Artists and genres are
 * lists edited value by value in the panel, with the More tags rule for several
 * tracks: a new value goes to all, a removed or renamed one only where it was.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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
  open,
  checkFileExists = async () => true,
  ...props
}: {
  selection: TrackData[];
  writeTracks: Window["api"]["writeTracks"];
  /** The open folder's files, when the test moves to another folder. */
  open?: TrackData[];
  checkFileExists?: Window["api"]["checkFileExists"];
} & Partial<TagEditorProps>) {
  const all = open ?? [A, B, ...selection.filter((item) => item.path !== A.path && item.path !== B.path)];
  const drafts = useTagDrafts({
    api: { writeTracks, checkFileExists },
    tracks: all,
    viewKey: selection.map((item) => item.path).join("\n"),
    onWritten: () => undefined,
  });
  return <TagEditor tracks={selection} suggestionTracks={all} drafts={drafts} onMoreTags={vi.fn()} {...props} />;
}

const okWrite = () =>
  vi.fn(async (updates: Array<{ path: string; fields: Record<string, unknown> }>) => ({
    tracks: updates.map((update) => track(update.path)),
    failures: [],
  }));

const button = (name: string | RegExp) => screen.getByRole("button", { name }) as HTMLButtonElement;
const input = (label: string | RegExp) => screen.getByLabelText(label) as HTMLInputElement;

type ListLabel = "Artist" | "Album artist" | "Genre";

/** The values a list field shows, one entry each. */
const valuesOf = (label: ListLabel) =>
  screen.queryAllByLabelText(new RegExp(`^${label}: `)).map((element) => (element as HTMLInputElement).value);

/** Types into a list field's add box and presses Enter. */
function add(label: ListLabel, text: string) {
  fireEvent.change(input(label), { target: { value: text } });
  fireEvent.keyDown(input(label), { key: "Enter" });
}

/** Retypes one value in place and presses Enter. */
function rename(label: ListLabel, from: string, to: string) {
  const chip = input(new RegExp(`^${label}: ${from}`));
  fireEvent.change(chip, { target: { value: to } });
  fireEvent.keyDown(chip, { key: "Enter" });
}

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

  it("adds a genre as its own value and saves the genres joined for the writer", async () => {
    const writeTracks = okWrite();
    render(<Harness selection={[A]} writeTracks={writeTracks} />);
    add("Genre", "Jazz");
    expect(valuesOf("Genre")).toEqual(["Ambient", "Jazz"]);
    expect(input("Genre").value).toBe("");
    fireEvent.click(button("Save"));

    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([{ path: A.path, fields: { genre: "Ambient; Jazz" } }]);
  });

  it("keeps a Discogs genre with a comma or slash as one value", async () => {
    const writeTracks = okWrite();
    const folk = track("/m/f.flac", { genre: "Folk, World, & Country" });
    render(<Harness selection={[folk]} writeTracks={writeTracks} />);
    expect(valuesOf("Genre")).toEqual(["Folk, World, & Country"]);
    add("Genre", "Funk / Soul");
    expect(valuesOf("Genre")).toEqual(["Folk, World, & Country", "Funk / Soul"]);
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([
      { path: folk.path, fields: { genre: "Folk, World, & Country; Funk / Soul" } },
    ]);
  });

  it("writes only the fields that changed, never an untouched artist or genre list", async () => {
    const writeTracks = okWrite();
    const guest = track("/m/g.flac", { artists: ["Lead", "Guest"], genre: "Ambient; Drone" });
    render(<Harness selection={[guest]} writeTracks={writeTracks} />);
    fireEvent.change(input("Year"), { target: { value: "2020" } });
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([{ path: guest.path, fields: { year: "2020" } }]);
  });

  it("refuses a blank or repeated value instead of storing it", () => {
    render(<Harness selection={[A]} writeTracks={okWrite()} />);
    add("Genre", "   ");
    add("Genre", "Ambient");
    expect(valuesOf("Genre")).toEqual(["Ambient"]);
    expect(screen.getByText(/“Ambient” is already listed/)).toBeTruthy();
    expect(button("Save").disabled).toBe(true);
  });

  it("shows every credited artist in the panel and edits guests there, with no trip to More tags", async () => {
    const onMoreTags = vi.fn();
    const writeTracks = okWrite();
    const guest = track("/m/g.flac", { artists: ["Lead", "Guest", "Other"] });
    render(<Harness selection={[guest]} writeTracks={writeTracks} onMoreTags={onMoreTags} />);
    expect(valuesOf("Artist")).toEqual(["Lead", "Guest", "Other"]);
    expect(screen.queryByRole("button", { name: /more artist|artist credit/i })).toBeNull();

    rename("Artist", "Lead", "New Lead");
    fireEvent.click(button("Remove Guest"));
    // A comma belongs to the name; it never splits one credit into several.
    add("Artist", "Earth, Wind & Fire");
    expect(valuesOf("Artist")).toEqual(["New Lead", "Other", "Earth, Wind & Fire"]);
    fireEvent.click(button("Save"));

    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([
      { path: guest.path, fields: { artists: ["New Lead", "Other", "Earth, Wind & Fire"], artist: "New Lead & Other & Earth, Wind & Fire" } },
    ]);
    expect(onMoreTags).not.toHaveBeenCalled();
  });

  it("saves with the keyboard shortcut, including a value still being typed", async () => {
    const writeTracks = okWrite();
    render(<Harness selection={[A]} writeTracks={writeTracks} />);
    fireEvent.change(input("Genre"), { target: { value: "Jazz" } });
    fireEvent.keyDown(input("Genre"), { key: "s", ctrlKey: true });
    await waitFor(() => expect(writeTracks).toHaveBeenCalledTimes(1));
    expect(writeTracks).toHaveBeenCalledWith([{ path: A.path, fields: { genre: "Ambient; Jazz" } }]);
  });

  it("ignores the save shortcut while its view is hidden behind another page", async () => {
    // The workspace stays mounted (hidden, inert) under Monitoring and Settings;
    // Ctrl+S there must not write workspace drafts the user cannot see.
    const writeTracks = okWrite();
    const { rerender } = render(<div hidden><Harness selection={[A]} writeTracks={writeTracks} /></div>);
    fireEvent.change(input("Title"), { target: { value: "Changed" } });
    fireEvent.keyDown(document.body, { key: "s", ctrlKey: true });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(writeTracks).not.toHaveBeenCalled();

    rerender(<div><Harness selection={[A]} writeTracks={writeTracks} /></div>);
    fireEvent.keyDown(document.body, { key: "s", ctrlKey: true });
    await waitFor(() => expect(writeTracks).toHaveBeenCalledTimes(1));
  });

  it("Escape clears typing first, then undoes the field's draft, then returns to the table", () => {
    const onReturnToTable = vi.fn();
    render(<Harness selection={[A]} writeTracks={okWrite()} onReturnToTable={onReturnToTable} />);
    add("Genre", "Jazz");
    fireEvent.change(input("Genre"), { target: { value: "Dro" } });

    fireEvent.keyDown(input("Genre"), { key: "Escape" });
    expect(input("Genre").value).toBe("");
    expect(valuesOf("Genre")).toEqual(["Ambient", "Jazz"]);

    fireEvent.keyDown(input("Genre"), { key: "Escape" });
    expect(valuesOf("Genre")).toEqual(["Ambient"]);
    expect(onReturnToTable).not.toHaveBeenCalled();

    fireEvent.keyDown(input("Genre"), { key: "Escape" });
    expect(onReturnToTable).toHaveBeenCalledTimes(1);
  });

  it("Escape in a value being retyped puts its name back without touching the file", () => {
    render(<Harness selection={[A]} writeTracks={okWrite()} />);
    const chip = input(/^Genre: Ambient/);
    fireEvent.change(chip, { target: { value: "Ambi" } });
    fireEvent.keyDown(chip, { key: "Escape" });
    expect(valuesOf("Genre")).toEqual(["Ambient"]);
    expect(button("Save").disabled).toBe(true);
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

  it("flags a missing required tag before the file is touched", () => {
    render(<Harness selection={[track("/m/x.flac", { genre: null })]} writeTracks={okWrite()} />);
    expect(screen.getByText("Missing genre")).toBeTruthy();
    expect(input("Genre").placeholder).toBe("Missing");
  });

  it("counts removing the last artist as missing, since a file needs one", () => {
    render(<Harness selection={[A]} writeTracks={okWrite()} />);
    fireEvent.click(button("Remove Lead"));
    expect(valuesOf("Artist")).toEqual([]);
    expect(input("Artist").placeholder).toBe("Missing");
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
    add("Genre", "Jazz");
    fireEvent.click(button("Save"));

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("disk is read-only");
    expect(valuesOf("Genre")).toEqual(["Ambient", "Jazz"]);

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

  it("adds a genre to every selected track in one call, keeping each track's own genres", async () => {
    const writeTracks = okWrite();
    const C = track("/m/c.flac", { title: "C", genre: "Ambient; Drone" });
    render(<Harness selection={[A, B, C]} writeTracks={writeTracks} />);
    add("Genre", "Jazz");
    fireEvent.click(button("Save 3 files"));

    await screen.findByText("Tags saved to 3 files");
    expect(writeTracks).toHaveBeenCalledTimes(1);
    expect(writeTracks).toHaveBeenCalledWith([
      { path: A.path, fields: { genre: "Ambient; Jazz" } },
      { path: B.path, fields: { genre: "Ambient; Jazz" } },
      { path: C.path, fields: { genre: "Ambient; Drone; Jazz" } },
    ]);
  });

  it("shows a value only some tracks carry with how many, and removing it writes only those files", async () => {
    const writeTracks = okWrite();
    const G = track("/m/g.flac", { title: "G", artists: ["Lead", "Guest"] });
    render(<Harness selection={[A, B, G]} writeTracks={writeTracks} />);
    expect(valuesOf("Artist")).toEqual(["Lead", "Guest"]);
    expect(input(/^Artist: Guest, on 1 of 3 tracks$/)).toBeTruthy();
    expect(screen.getByText("1/3")).toBeTruthy();

    fireEvent.click(button("Remove Guest from 1 track"));
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([{ path: G.path, fields: { artists: ["Lead"], artist: "Lead" } }]);
  });

  it("renames a value only on the tracks that carry it, in its place", async () => {
    const writeTracks = okWrite();
    const G = track("/m/g.flac", { title: "G", artists: ["Lead", "Guest", "Other"] });
    render(<Harness selection={[A, G]} writeTracks={writeTracks} />);
    rename("Artist", "Guest", "Guest Star");
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([
      { path: G.path, fields: { artists: ["Lead", "Guest Star", "Other"], artist: "Lead & Guest Star & Other" } },
    ]);
  });

  it("adding a value some tracks already carry gives it to the rest", async () => {
    const writeTracks = okWrite();
    const G = track("/m/g.flac", { title: "G", artists: ["Lead", "Guest"] });
    render(<Harness selection={[A, G]} writeTracks={writeTracks} />);
    add("Artist", "Guest");
    expect(screen.queryByText("1/2")).toBeNull();
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([{ path: A.path, fields: { artists: ["Lead", "Guest"], artist: "Lead & Guest" } }]);
  });

  it("makes the partial count a button that gives the value to the tracks lacking it", async () => {
    const writeTracks = okWrite();
    const G = track("/m/g.flac", { title: "G", artists: ["Lead", "Guest"] });
    render(<Harness selection={[A, B, G]} writeTracks={writeTracks} />);
    fireEvent.click(button("Give Guest to the other 2 tracks"));
    expect(screen.queryByText("1/3")).toBeNull();
    expect(screen.queryByRole("button", { name: /^Give Guest/ })).toBeNull();
    fireEvent.click(button("Save 2 files"));
    await screen.findByText("Tags saved to 2 files");
    expect(writeTracks).toHaveBeenCalledWith([
      { path: A.path, fields: { artists: ["Lead", "Guest"], artist: "Lead & Guest" } },
      { path: B.path, fields: { artists: ["Lead", "Guest"], artist: "Lead & Guest" } },
    ]);
  });

  it("names the one other track in singular", () => {
    const G = track("/m/g.flac", { title: "G", artists: ["Lead", "Guest"] });
    render(<Harness selection={[A, G]} writeTracks={okWrite()} />);
    expect(button("Give Guest to the other 1 track").disabled).toBe(false);
  });
});

describe("TagEditor album artists", () => {
  const ORCHESTRA = track("/m/k.flac", {
    albumArtist: "Carlos Kleiber & Wiener Philharmoniker",
    albumArtists: ["Carlos Kleiber", "Wiener Philharmoniker"],
  });

  it("shows each album artist on its own, and renaming the second writes the first and the new second", async () => {
    const writeTracks = okWrite();
    render(<Harness selection={[ORCHESTRA]} writeTracks={writeTracks} />);
    expect(valuesOf("Album artist")).toEqual(["Carlos Kleiber", "Wiener Philharmoniker"]);
    // "lead" is a track credit; an album credit has none.
    expect(input("Album artist: Carlos Kleiber")).toBeTruthy();

    rename("Album artist", "Wiener", "Vienna Philharmonic");
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([{
      path: ORCHESTRA.path,
      fields: {
        albumArtists: ["Carlos Kleiber", "Vienna Philharmonic"],
        albumArtist: "Carlos Kleiber & Vienna Philharmonic",
      },
    }]);
  });

  it("says which tag a chip button edits when one name is both artist and album artist", () => {
    // Most albums credit the same name twice; two buttons called "Remove Lead"
    // cannot be told apart by someone who only hears them.
    const G = track("/m/g.flac", { artists: ["Lead", "Guest"], albumArtist: "Guest", albumArtists: ["Guest"] });
    render(<Harness selection={[A, G]} writeTracks={okWrite()} />);
    expect(button("Give Guest to the other 1 track")).toBeTruthy();
    expect(button("Give album artist Guest to the other 1 track")).toBeTruthy();
    fireEvent.click(button("Remove album artist Lead from 1 track"));
    expect(valuesOf("Album artist")).toEqual(["Guest"]);
    expect(valuesOf("Artist")).toEqual(["Lead", "Guest"]);
  });

  it("removes and adds album artists one at a time, with the keys Artist has", async () => {
    const writeTracks = okWrite();
    render(<Harness selection={[ORCHESTRA]} writeTracks={writeTracks} />);
    fireEvent.click(button("Remove album artist Wiener Philharmoniker"));
    add("Album artist", "Earth, Wind & Fire");
    expect(valuesOf("Album artist")).toEqual(["Carlos Kleiber", "Earth, Wind & Fire"]);
    fireEvent.change(input("Album artist"), { target: { value: "Zedd & Kesha" } });
    fireEvent.keyDown(input("Album artist"), { key: "s", ctrlKey: true });

    await waitFor(() => expect(writeTracks).toHaveBeenCalledTimes(1));
    expect(writeTracks).toHaveBeenCalledWith([{
      path: ORCHESTRA.path,
      fields: {
        albumArtists: ["Carlos Kleiber", "Earth, Wind & Fire", "Zedd & Kesha"],
        albumArtist: "Carlos Kleiber & Earth, Wind & Fire & Zedd & Kesha",
      },
    }]);
  });

  it("asks for the first album artist, then for another", () => {
    render(<Harness selection={[track("/m/n.flac", { albumArtist: null, albumArtists: [] })]} writeTracks={okWrite()} />);
    expect(input("Album artist").placeholder).toBe("Add album artist");
    add("Album artist", "Band");
    expect(input("Album artist").placeholder).toBe("Add another album artist");
  });

  it("shows how many tracks carry an album artist and writes only the ones that change", async () => {
    const writeTracks = okWrite();
    render(<Harness selection={[A, ORCHESTRA]} writeTracks={writeTracks} />);
    expect(input("Album artist: Wiener Philharmoniker, on 1 of 2 tracks")).toBeTruthy();
    expect(input("Album artist: Lead, on 1 of 2 tracks")).toBeTruthy();

    rename("Album artist", "Wiener", "Vienna Philharmonic");
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([{
      path: ORCHESTRA.path,
      fields: {
        albumArtists: ["Carlos Kleiber", "Vienna Philharmonic"],
        albumArtist: "Carlos Kleiber & Vienna Philharmonic",
      },
    }]);
  });
});

describe("TagEditor lead artist", () => {
  it("marks the first of several artists as the lead, visibly and to screen readers", () => {
    const G = track("/m/g.flac", { artists: ["Lead", "Guest"] });
    render(<Harness selection={[G]} writeTracks={okWrite()} />);
    expect(screen.getByText("lead")).toBeTruthy();
    expect(input("Artist: Lead, lead artist")).toBeTruthy();
    expect(input("Artist: Guest")).toBeTruthy();
  });

  it("shows no lead marker for a single artist", () => {
    render(<Harness selection={[A]} writeTracks={okWrite()} />);
    expect(screen.queryByText("lead")).toBeNull();
  });
});

describe("TagEditor renaming then removing a chip", () => {
  it("lets the x click land on the chip that blur just renamed", async () => {
    const writeTracks = okWrite();
    const G = track("/m/g.flac", { artists: ["Lead", "Guest"] });
    render(<Harness selection={[G]} writeTracks={writeTracks} />);
    const remove = button("Remove Guest");
    const chip = input(/^Artist: Guest/);
    chip.focus();
    fireEvent.change(chip, { target: { value: "Guest Star" } });
    // Mouse-down on the x blurs the chip, which commits the rename, before the click arrives.
    fireEvent.blur(chip);
    fireEvent.click(remove);
    expect(valuesOf("Artist")).toEqual(["Lead"]);
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    expect(writeTracks).toHaveBeenCalledWith([{ path: G.path, fields: { artists: ["Lead"], artist: "Lead" } }]);
  });
});

describe("TagEditor footer: what is unsaved, and what was saved", () => {
  const C = track("/m/c.flac", { title: "C" });
  const message = () => screen.getByTestId("editor-message");
  const others = () => screen.queryByTestId("editor-other-drafts");
  const type = (label: "Title" | "Year", value: string) => fireEvent.change(input(label), { target: { value } });

  /** Renders the editor and lets a test move the selection, keeping the drafts. */
  function editor(writeTracks: Window["api"]["writeTracks"] = okWrite(), props: Partial<React.ComponentProps<typeof Harness>> = {}) {
    const view = render(<Harness selection={[A]} writeTracks={writeTracks} {...props} />);
    const select = (selection: TrackData[], next: Partial<React.ComponentProps<typeof Harness>> = {}) =>
      view.rerender(<Harness selection={selection} writeTracks={writeTracks} {...props} {...next} />);
    return { writeTracks, select };
  }

  it("counts the unsaved files outside the selection on their own line, and each count selects them", () => {
    const onShowDrafts = vi.fn();
    const { select } = editor(okWrite(), { onShowDrafts });
    type("Title", "Typed");
    expect(message().textContent).toBe("Unsaved: Title. Ctrl+S saves.");
    expect(others()).toBeNull();

    select([B]);
    expect(message().textContent).toBe("No changes to this track");
    expect(others()!.textContent).toBe("Unsaved: 1 other file in this folder. Discard all unsaved (1)…");
    const count = button("1 other file in this folder");
    expect(count.title).toBe("Select these files");
    fireEvent.click(count);
    expect(onShowDrafts).toHaveBeenCalledWith([A.path], null);

    type("Year", "2001");
    expect(others()!.textContent).toBe("Also unsaved: 1 other file in this folder. Discard all unsaved (2)…");
    expect(button("Save 2 files")).toBeTruthy();

    select([]);
    // "No changes" would be false with two files waiting, so the line says nothing.
    expect(message().textContent).toBe("");
    expect(others()!.textContent).toBe("Unsaved: 2 files in this folder. Discard all unsaved (2)…");
  });

  it("cancels only the selected files, and not at all when only unselected files have drafts", () => {
    const { select } = editor();
    type("Title", "Typed A");
    select([B]);
    type("Title", "Typed B");
    select([C]);
    expect(button("Cancel").disabled).toBe(true);
    type("Title", "Typed C");
    expect(button("Cancel").title).toBe("Discard the unsaved changes to this file");

    select([A, B]);
    expect(button("Cancel").title).toBe("Discard the unsaved changes to 2 selected files");
    select([B]);
    fireEvent.click(button("Cancel"));
    expect(input("Title").value).toBe("B");
    select([A]);
    expect(input("Title").value).toBe("Typed A");
    select([C]);
    expect(input("Title").value).toBe("Typed C");
  });

  it("discards everything only through its own control, after saying how many files that is", () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const { select } = editor();
    type("Title", "Typed A");
    select([B]);
    type("Title", "Typed B");

    fireEvent.click(button("Discard all unsaved (2)…"));
    expect(confirm).toHaveBeenCalledWith(
      "Discard unsaved changes to 2 files?\n\nThis includes files that are not selected. The files themselves are not changed.",
    );
    expect(input("Title").value).toBe("Typed B");

    confirm.mockReturnValue(true);
    fireEvent.click(button("Discard all unsaved (2)…"));
    expect(input("Title").value).toBe("B");
    expect(others()).toBeNull();
    expect(button("Save").disabled).toBe(true);
    confirm.mockRestore();
  });

  it("keeps a confirmation while the same selection stays, and drops it when the selection changes", async () => {
    const { select } = editor();
    type("Title", "Typed");
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to file");
    select([A]);
    expect(message().textContent).toBe("Tags saved to file");
    select([B]);
    expect(message().textContent).toBe("No changes");
  });

  it("names the file, or says how many, when what was saved is not selected", async () => {
    const { select } = editor();
    type("Title", "Typed");
    select([B]);
    fireEvent.click(button("Save"));
    await screen.findByText("Tags saved to a.flac, which is not selected");

    select([A]);
    type("Title", "Again");
    select([B]);
    type("Title", "Also");
    select([C]);
    fireEvent.click(button("Save 2 files"));
    await screen.findByText("Tags saved to 2 files that are not selected");

    select([A]);
    type("Title", "Third");
    select([B]);
    type("Title", "Fourth");
    fireEvent.click(button("Save 2 files"));
    await screen.findByText("Tags saved to 2 files, 1 of them not selected");
  });

  it("keeps a failure with its file: said when selected, counted and retryable when not", async () => {
    // "Your changes are kept" used to follow the reader to albums that had none.
    const writeTracks = vi.fn()
      .mockRejectedValueOnce(new Error("disk is read-only"))
      .mockImplementation(okWrite());
    const { select } = editor(writeTracks);
    type("Title", "Typed");
    fireEvent.click(button("Save"));
    await screen.findByText("Not saved. disk is read-only. Your changes are kept.");
    expect(screen.getByRole("alert")).toBe(message());

    select([B]);
    expect(message().textContent).toBe("No changes to this track");
    expect(others()!.textContent)
      .toBe("Unsaved: 1 other file in this folder, which failed to save. Discard all unsaved (1)…");
    expect(screen.getByRole("alert")).toBe(others());

    select([A]);
    expect(message().textContent).toBe("Not saved. disk is read-only. Your changes are kept.");
    select([B]);
    fireEvent.click(button("Retry save"));
    await screen.findByText("Tags saved to a.flac, which is not selected");
  });

  it("stops reporting a failure once its edits are discarded", async () => {
    editor(vi.fn().mockRejectedValue(new Error("disk is read-only")));
    type("Title", "Typed");
    fireEvent.click(button("Save"));
    await screen.findByRole("alert");
    fireEvent.click(button("Cancel"));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(message().textContent).toBe("No changes");
  });

  it("says how many of the selected files failed, naming one only when the reasons differ", async () => {
    const writeTracks = vi.fn()
      .mockResolvedValueOnce({ tracks: [track(A.path)], failures: [{ path: B.path, error: "locked" }] })
      .mockResolvedValueOnce({
        tracks: [],
        failures: [{ path: A.path, error: "permission denied" }, { path: B.path, error: "locked" }],
      });
    const { select } = editor(writeTracks);
    select([A, B]);
    add("Genre", "Jazz");
    fireEvent.click(button("Save 2 files"));
    await screen.findByText("1 of 2 selected files was not saved. locked. Your changes are kept.");

    add("Genre", "Blues");
    fireEvent.click(button("Retry save"));
    await screen.findByText("2 of 2 selected files were not saved. a.flac: permission denied. Your changes are kept.");

    select([C]);
    expect(others()!.textContent)
      .toBe("Unsaved: 2 other files in this folder, 2 of them failed to save. Discard all unsaved (2)…");
  });

  it("puts a bad track number on that file, in the same words", async () => {
    const writeTracks = okWrite();
    editor(writeTracks);
    fireEvent.change(input("Track"), { target: { value: "3b" } });
    fireEvent.click(button("Save"));
    await screen.findByText("Not saved. Track must be a whole number. Your changes are kept.");
    expect(writeTracks).not.toHaveBeenCalled();
  });

  const IN_RAINBOWS = "/music/Radiohead/In Rainbows (2007)";
  const NUDE = track(`${IN_RAINBOWS}/03 Nude.flac`, { title: "Nude" });
  const RECKONER = track(`${IN_RAINBOWS}/07 Reckoner.flac`, { title: "Reckoner" });
  const OTHER = track("/music/Radiohead/OK Computer/01 Airbag.flac", { title: "Airbag" });
  const library = { roots: [{ id: "m", name: "Music", path: "/music" }], openRoot: "/music" };

  it("names each other album, and opens it through its count", () => {
    const onShowDrafts = vi.fn();
    const { select } = editor(okWrite(), { open: [NUDE, RECKONER], library, onShowDrafts });
    select([NUDE, RECKONER]);
    add("Genre", "Jazz");
    select([OTHER], { open: [OTHER] });
    expect(others()!.textContent).toBe("Unsaved: 2 files in In Rainbows (2007). Discard all unsaved (2)…");
    const count = button("2 files in In Rainbows (2007)");
    expect(count.title).toBe("Open In Rainbows (2007) and select these files");
    fireEvent.click(count);
    expect(onShowDrafts).toHaveBeenCalledWith([NUDE.path, RECKONER.path], IN_RAINBOWS);
  });

  it("reports a file that left the disk, saves the rest, and lets its draft be discarded", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    const writeTracks = okWrite();
    const { select } = editor(writeTracks, {
      open: [NUDE, RECKONER], library, checkFileExists: async (path) => path !== NUDE.path,
    });
    select([NUDE, RECKONER]);
    add("Genre", "Jazz");
    select([OTHER], { open: [OTHER] });
    fireEvent.click(button("Save 2 files"));
    await screen.findByText("Tags saved to 07 Reckoner.flac, which is not selected");
    expect(writeTracks).toHaveBeenCalledWith([{ path: RECKONER.path, fields: { genre: "Ambient; Jazz" } }]);
    expect(others()!.textContent).toBe(
      "Unsaved: 1 file in In Rainbows (2007) is no longer there Discard its changes… Discard all unsaved (1)…",
    );
    // Nothing is left that a save could write.
    expect(button("Save").disabled).toBe(true);

    fireEvent.click(button("Discard its changes…"));
    expect(confirm).toHaveBeenCalledWith("Discard unsaved changes to 03 Nude.flac?");
    expect(others()).not.toBeNull();
    confirm.mockReturnValue(true);
    fireEvent.click(button("Discard its changes…"));
    expect(others()).toBeNull();
    confirm.mockRestore();
  });

  it("leaves files that are gone out of the Save count", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    const { select } = editor(okWrite(), {
      open: [NUDE, RECKONER], library, checkFileExists: async () => false,
    });
    select([NUDE, RECKONER]);
    add("Genre", "Jazz");
    select([OTHER], { open: [OTHER] });
    fireEvent.click(button("Save 2 files"));
    await screen.findByText(/are no longer there/);
    type("Title", "Typed");
    expect(button("Save").disabled).toBe(false);
    expect(others()!.textContent).toContain("2 files in In Rainbows (2007) are no longer there Discard their changes…");

    fireEvent.click(button("Discard their changes…"));
    expect(confirm).toHaveBeenCalledWith("Discard unsaved changes to 2 files?");
    expect(others()).toBeNull();
    confirm.mockRestore();
  });
});

describe("TagEditor required tags that several tracks lack", () => {
  const six = [1, 2, 3, 4, 5, 6].map((number) => track(`/m/${number}.flac`, {
    title: number === 4 ? null : `T${number}`,
    year: number <= 2 ? null : "1997",
    genre: null,
  }));
  const render6 = () => render(<Harness selection={six} open={six} writeTracks={okWrite()} />);
  const fieldOf = (label: string) => input(label).closest(".sr-tags__field") as HTMLElement;
  const isMarked = (label: "Year" | "Genre" | "Album") =>
    (label === "Genre" ? input(label).closest(".sr-values")! : input(label)).classList.contains("is-missing");

  it("keeps the missing treatment and says on how many, until the field is filled", () => {
    render6();
    expect(isMarked("Year")).toBe(true);
    expect(fieldOf("Year").textContent).toContain("Missing on 2 of 6");
    expect(input("Year").placeholder).toBe("Mixed values");
    expect(isMarked("Genre")).toBe(true);
    expect(fieldOf("Genre").textContent).toContain("Missing on all 6");
    expect(input("Genre").placeholder).toBe("Missing");
    expect(isMarked("Album")).toBe(false);
    expect(fieldOf("Album").textContent).not.toContain("Missing");

    fireEvent.change(input("Year"), { target: { value: "2001" } });
    expect(isMarked("Year")).toBe(false);
    expect(fieldOf("Year").textContent).not.toContain("Missing");
    add("Genre", "Jazz");
    expect(isMarked("Genre")).toBe(false);
    expect(fieldOf("Genre").textContent).not.toContain("Missing");
    expect(input("Genre").placeholder).toBe("Add another genre");
  });

  it("names the missing tags in the footer, including the title, which has no shared field", () => {
    render6();
    expect(screen.getByTestId("editor-message").textContent)
      .toBe("Missing title on 1 track, year on 2 and genre on 6");
  });

  it("says nothing is missing in words only when something is", () => {
    render(<Harness selection={[A, B]} writeTracks={okWrite()} />);
    expect(screen.getByTestId("editor-message").textContent).toBe("No changes");
  });
});

// An emptied field is a change that deletes a tag from files, so it is said at the field.
describe("TagEditor when a field is cleared", () => {
  const six = Array.from({ length: 6 }, (_, index) =>
    track(`/m/${index + 1}.flac`, { title: `T${index + 1}`, trackNumber: index + 1 }));
  const fieldOf = (label: string) => input(label).closest(".sr-tags__field") as HTMLElement;
  const type = (label: string, value: string) => fireEvent.change(input(label), { target: { value } });

  it("says how many files will lose the tag, before Save is pressed", () => {
    const writeTracks = okWrite();
    render(<Harness selection={six} open={six} writeTracks={writeTracks} />);
    type("Album", "");
    expect(within(fieldOf("Album")).getByRole("status").textContent).toBe("Save will remove Album from 6 files.");
    expect(writeTracks).not.toHaveBeenCalled();

    type("Album", "Album");
    expect(fieldOf("Album").textContent).not.toContain("Save will remove");
  });

  it("restores each file's own value when a mixed field is cleared, so there is nothing to warn about", () => {
    render(<Harness selection={[A, B]} writeTracks={okWrite()} />);
    type("Album", "One name");
    type("Album", "");
    expect(fieldOf("Album").textContent).not.toContain("Save will remove");
    expect(button("Save to 2").disabled).toBe(true);
  });

  it("counts the files left with no value at all, beside those that never had one", () => {
    const files = [
      track("/m/1.flac", { genre: "Rock" }),
      track("/m/2.flac", { genre: "Rock; Pop" }),
      track("/m/3.flac", { genre: null }),
    ];
    render(<Harness selection={files} open={files} writeTracks={okWrite()} />);
    fireEvent.click(button("Remove Rock from 2 tracks"));
    expect(fieldOf("Genre").textContent).toContain("Save will remove Genre from 1 file. Already missing on 1.");
    expect(fieldOf("Genre").textContent).not.toContain("Missing on");
  });

  it("speaks of the one file when one track is edited, track number included", () => {
    render(<Harness selection={[A]} writeTracks={okWrite()} />);
    type("Year", "");
    type("Track", "");
    expect(fieldOf("Year").textContent).toContain("Save will remove Year from this file.");
    expect(fieldOf("Track").textContent).toContain("Save will remove Track from this file.");
  });
});

// Edits and Delete reach the whole selection, including rows a filter has taken off screen.
describe("TagEditor when a filter hides selected tracks", () => {
  const files = (count: number) => Array.from({ length: count }, (_, index) => track(`/m/${index + 1}.flac`));

  it.each([
    [3, 2, "2 of them are hidden by the filters.", "Deselect the 2 hidden tracks"],
    [3, 1, "1 of them is hidden by the filters.", "Deselect the hidden track"],
    [3, 3, "All 3 are hidden by the filters.", "Clear selection"],
    [1, 1, "This track is hidden by the filters.", "Clear selection"],
  ])("with %i selected and %i hidden, says so and offers one action", (count, hidden, words, action) => {
    const onDeselectHidden = vi.fn();
    render(
      <Harness selection={files(count)} writeTracks={okWrite()} hiddenCount={hidden} onDeselectHidden={onDeselectHidden} />,
    );
    expect(screen.getByText(words)).toBeTruthy();
    fireEvent.click(button(action));
    expect(onDeselectHidden).toHaveBeenCalledTimes(1);
  });

  it("says only what is written, and nothing about filters while every track is on screen", () => {
    render(<Harness selection={[A, B]} writeTracks={okWrite()} hiddenCount={0} />);
    expect(screen.getByText("Only the fields you change are written.")).toBeTruthy();
    expect(screen.queryByText("Blank fields stay as they are")).toBeNull();
    expect(screen.queryByText(/hidden by the filters/)).toBeNull();
  });
});
