// @vitest-environment jsdom
/**
 * Two promises the table makes to someone working through an album: a click
 * anywhere on a row selects it (so a Cmd-click or Shift-click for several
 * tracks never has to find the file name), and the header carries the tools
 * for finding a track in a long list: sort, a per-column filter and a column
 * width the person sets.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { TrackData } from "../../src/shared/desktop-api";
import { TrackTable } from "../../src/web/TrackTable";

afterEach(cleanup);

function track(path: string, overrides: Partial<TrackData> = {}): TrackData {
  return {
    path, title: path, artist: "Lead", artists: ["Lead"], album: "Album",
    albumArtist: "Lead", albumArtists: ["Lead"], remixers: [], trackNumber: 1, trackTotal: 2,
    discNumber: 1, discTotal: 1, year: "2019", genre: "Ambient", composer: null,
    comment: null, description: null, lyrics: null, compilation: null,
    musicbrainzTrackId: null, musicbrainzAlbumId: null, musicbrainzArtistId: null,
    discogsArtistId: null, discogsReleaseId: null, hasCover: false, sizeBytes: 1,
    bitrate: null, sampleRate: null, codec: "flac", duration: 1, ...overrides,
  };
}

const tracks = [track("/m/a.flac"), track("/m/b.flac"), track("/m/c.flac")];
const COLUMNS = ["fileName", "title", "artists", "genres"] as const;

function setup(extra: Partial<React.ComponentProps<typeof TrackTable>> = {}) {
  const props = {
    tracks,
    selectedPaths: [] as string[],
    onSelectTrack: vi.fn(),
    onSelectionChange: vi.fn(),
    onEdit: vi.fn(),
    visibleColumns: COLUMNS,
    ...extra,
  };
  const view = render(<TrackTable {...props} />);
  return { props, view, rows: screen.getAllByTestId("workspace-row") };
}

const cell = (row: HTMLElement, column: string) => row.querySelector<HTMLElement>(`td[data-column="${column}"]`)!;

describe("selecting by clicking any cell of a row", () => {
  it("selects the row when a cell other than the file name is clicked", () => {
    const { props, rows } = setup();
    fireEvent.click(cell(rows[1], "genres"));
    expect(props.onSelectTrack).toHaveBeenCalledWith("/m/b.flac");
  });

  it("adds a row on Cmd-click or Ctrl-click of any cell", () => {
    const { props, rows } = setup({ selectedPaths: ["/m/a.flac"] });
    fireEvent.click(cell(rows[2], "title"), { metaKey: true });
    expect(props.onSelectionChange).toHaveBeenLastCalledWith(["/m/a.flac", "/m/c.flac"]);
    fireEvent.click(cell(rows[0], "artists"), { ctrlKey: true });
    expect(props.onSelectionChange).toHaveBeenLastCalledWith([]);
  });

  it("selects a range on Shift-click of any cell, from the last row clicked", () => {
    const { props, rows } = setup();
    fireEvent.click(cell(rows[0], "title"));
    fireEvent.click(cell(rows[2], "genres"), { shiftKey: true });
    expect(props.onSelectionChange).toHaveBeenLastCalledWith(["/m/a.flac", "/m/b.flac", "/m/c.flac"]);
  });

  it("does not let a Shift-press start a browser text selection", () => {
    const { rows } = setup();
    const notPrevented = fireEvent.mouseDown(cell(rows[1], "title"), { shiftKey: true });
    expect(notPrevented).toBe(false);
    expect(fireEvent.mouseDown(cell(rows[1], "title"))).toBe(true);
  });
});

describe("double-clicking a cell to edit it", () => {
  it("keeps a multi-selection that includes the row and focuses the cell's field", () => {
    const { props, rows } = setup({ selectedPaths: ["/m/a.flac", "/m/b.flac"] });
    fireEvent.doubleClick(cell(rows[1], "genres"));
    expect(props.onSelectTrack).not.toHaveBeenCalled();
    expect(props.onSelectionChange).not.toHaveBeenCalled();
    expect(props.onEdit).toHaveBeenCalledWith("genre");
  });

  it("restores the selection the browser's first click of the double-click collapsed", () => {
    // A real double-click is click, click, dblclick, and the first click on a
    // row selects just that row. The double-click must give back what it replaced.
    const { props, rows } = setup({ selectedPaths: ["/m/a.flac", "/m/b.flac"] });
    const target = cell(rows[1], "genres");
    fireEvent.click(target, { detail: 1 });
    expect(props.onSelectTrack).toHaveBeenLastCalledWith("/m/b.flac");
    fireEvent.click(target, { detail: 2 });
    fireEvent.doubleClick(target);
    expect(props.onSelectionChange).toHaveBeenLastCalledWith(["/m/a.flac", "/m/b.flac"]);
    expect(props.onEdit).toHaveBeenCalledWith("genre");
  });

  it("does not restore an old selection on a later double-click of a lone row", () => {
    const { props, rows } = setup({ selectedPaths: ["/m/a.flac", "/m/b.flac"] });
    const target = cell(rows[1], "genres");
    fireEvent.click(target, { detail: 1 });
    // The selection is now one row; double-clicking it must not bring the pair back.
    props.onSelectionChange.mockClear();
    fireEvent.click(cell(rows[2], "genres"), { detail: 1 });
    fireEvent.doubleClick(cell(rows[2], "genres"));
    expect(props.onSelectionChange).not.toHaveBeenCalled();
  });

  it("selects the row first when it is not part of the selection", () => {
    const { props, rows } = setup({ selectedPaths: ["/m/a.flac"] });
    fireEvent.doubleClick(cell(rows[2], "title"));
    expect(props.onSelectTrack).toHaveBeenCalledWith("/m/c.flac");
    expect(props.onEdit).toHaveBeenCalledWith("title");
  });
});

describe("column filters in the header", () => {
  const filterProps = () => ({ filters: {}, onFiltersChange: vi.fn() });

  it("has a filter button per filterable column and none on Cover", () => {
    setup({ ...filterProps(), visibleColumns: ["cover", "fileName", "title"] });
    expect(screen.getByRole("button", { name: "Filter Title" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Filter File Name" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Filter Cover" })).toBeNull();
  });

  it("offers no filter buttons when the table is not given a filter handler", () => {
    setup();
    expect(screen.queryByRole("button", { name: /^Filter / })).toBeNull();
  });

  it("opens a text box that reports what is typed for that column", () => {
    const props = filterProps();
    setup(props);
    const funnel = screen.getByRole("button", { name: "Filter Title" });
    expect(funnel.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(funnel);
    expect(funnel.getAttribute("aria-expanded")).toBe("true");

    const box = screen.getByRole("textbox", { name: "Filter Title" });
    expect(document.activeElement).toBe(box);
    fireEvent.change(box, { target: { value: "alp" } });
    expect(props.onFiltersChange).toHaveBeenCalledWith({ title: "alp" });
  });

  it("closes on Escape and returns focus to the filter button without bubbling to a dialog", () => {
    const outer = vi.fn();
    render(
      <div onKeyDown={outer}>
        <TrackTable tracks={tracks} selectedPaths={[]} onSelectTrack={vi.fn()} visibleColumns={COLUMNS} filters={{}} onFiltersChange={vi.fn()} />
      </div>,
    );
    const funnel = screen.getByRole("button", { name: "Filter Title" });
    fireEvent.click(funnel);
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Filter Title" }), { key: "Escape" });
    expect(screen.queryByRole("textbox", { name: "Filter Title" })).toBeNull();
    expect(document.activeElement).toBe(funnel);
    expect(outer).not.toHaveBeenCalled();
  });

  it("closes on Enter and keeps the filter", () => {
    const props = filterProps();
    setup({ ...props, filters: { title: "alp" } });
    fireEvent.click(screen.getByRole("button", { name: "Filter Title" }));
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Filter Title" }), { key: "Enter" });
    expect(screen.queryByRole("textbox", { name: "Filter Title" })).toBeNull();
    expect(props.onFiltersChange).not.toHaveBeenCalled();
  });

  it("marks a filtered column and clears just that filter from its box", () => {
    const props = filterProps();
    setup({ ...props, filters: { title: "alp", genres: "jazz" } });
    const funnel = screen.getByRole("button", { name: "Filter Title" });
    expect(funnel.getAttribute("data-active")).toBe("true");
    expect(screen.getByRole("button", { name: "Filter Artists" }).getAttribute("data-active")).toBeNull();

    fireEvent.click(funnel);
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(props.onFiltersChange).toHaveBeenCalledWith({ genres: "jazz" });
  });
});

describe("the filter box while the page scrolls", () => {
  // Filtering shortens the list, which scrolls things by itself. Closing on that lost the rest of the word.
  const at = (left: number, top: number, width: number, height: number) =>
    ({ left, top, right: left + width, bottom: top + height, width, height }) as DOMRect;

  /** Opens the Title filter over a 800x400 table at (100, 100); `moveFunnel` is where the next event finds the funnel. */
  function openFilter() {
    const { view } = setup({ filters: { title: "nu" }, onFiltersChange: vi.fn() });
    let funnelAt = at(300, 110, 22, 22);
    const funnel = screen.getByRole("button", { name: "Filter Title" });
    funnel.getBoundingClientRect = () => funnelAt;
    const wrap = view.container.querySelector<HTMLElement>(".sr-table-wrap")!;
    wrap.getBoundingClientRect = () => at(100, 100, 800, 400);
    fireEvent.click(funnel);
    // The tag editor, the table's sibling, which on a phone sticks over the bottom of the screen.
    view.container.classList.add("sr-work");
    const editor = view.container.appendChild(document.createElement("aside"));
    editor.className = "sr-inspector";
    return {
      funnel,
      wrap,
      placeEditor: (left: number, top: number) => {
        editor.getBoundingClientRect = () => at(left, top, 800, 400);
      },
      box: () => screen.queryByRole("textbox", { name: "Filter Title" }) as HTMLInputElement | null,
      place: () => {
        const { top, left } = screen.getByRole("group", { name: "Title filter" }).style;
        return { top, left };
      },
      moveFunnel: (left: number, top: number) => {
        funnelAt = at(left, top, 22, 22);
      },
    };
  }

  it("stays open beside its funnel, with its text and focus", () => {
    const { wrap, box, place, moveFunnel } = openFilter();
    const input = box()!;
    expect(place()).toEqual({ top: "136px", left: "300px" });
    moveFunnel(240, 160);
    fireEvent.scroll(wrap);
    expect(box()).toBe(input);
    expect(input.value).toBe("nu");
    expect(document.activeElement).toBe(input);
    expect(place()).toEqual({ top: "186px", left: "240px" });
  });

  it("leaves focus on Clear when the table scrolls under it", () => {
    const { wrap, moveFunnel } = openFilter();
    const clear = screen.getByRole("button", { name: "Clear" });
    clear.focus();
    moveFunnel(300, 130);
    fireEvent.scroll(wrap);
    expect(document.activeElement).toBe(clear);
  });

  it("follows its funnel when the window is resized, inside the window's edges", () => {
    const { place, moveFunnel } = openFilter();
    moveFunnel(880, 110);
    fireEvent(window, new Event("resize"));
    // jsdom's window is 1024px wide and the box 220px, so it stops 4px short of the edge.
    expect(place()).toEqual({ top: "136px", left: "800px" });
  });

  it.each([
    ["sideways out of the table", 40, 110],
    ["above the table", 300, 40],
    ["below the window", 300, 900],
  ])("closes without moving focus back once the funnel is scrolled %s", (_where, left, top) => {
    const { funnel, wrap, box, moveFunnel } = openFilter();
    moveFunnel(left, top);
    fireEvent.scroll(wrap);
    expect(box()).toBeNull();
    // Focusing the funnel would scroll the table back to it, against the person's own scroll.
    expect(document.activeElement).not.toBe(funnel);
    expect(funnel.getAttribute("aria-expanded")).toBe("false");
  });

  // Its header cell is raised over its neighbours, so left open it is painted across the editor.
  it("closes once a scroll takes the funnel behind the editor under the table", () => {
    const { wrap, box, moveFunnel, placeEditor } = openFilter();
    placeEditor(100, 300);
    moveFunnel(300, 270);
    fireEvent.scroll(wrap);
    expect(box()).not.toBeNull();
    moveFunnel(300, 290);
    fireEvent.scroll(wrap);
    expect(box()).toBeNull();
  });

  it("stays open beside an editor that takes none of the table's width", () => {
    const { wrap, box, moveFunnel, placeEditor } = openFilter();
    placeEditor(900, 100);
    moveFunnel(890, 110);
    fireEvent.scroll(wrap);
    expect(box()).not.toBeNull();
  });

  // A phone's keyboard shrinks the window and lifts the editor. Closing then would stop the typing.
  it("stays open when a resize lifts the editor over the funnel, and through scrolls after that", () => {
    const { wrap, box, placeEditor } = openFilter();
    placeEditor(100, 100);
    fireEvent(window, new Event("resize"));
    fireEvent.scroll(wrap);
    expect(box()).not.toBeNull();
  });

  it("closes on a press outside the box and its funnel", () => {
    const { box } = openFilter();
    fireEvent.pointerDown(box()!);
    expect(box()).not.toBeNull();
    fireEvent.pointerDown(document.body);
    expect(box()).toBeNull();
  });
});

describe("sorting from the header", () => {
  it("toggles a column between ascending and descending and marks the active one", () => {
    const onSortChange = vi.fn();
    const { view } = setup({ sort: { key: "title", ascending: true }, onSortChange });
    const header = screen.getByRole("columnheader", { name: /Title/ });
    expect(header.getAttribute("aria-sort")).toBe("ascending");

    fireEvent.click(within(header).getByRole("button", { name: /^Title/ }));
    expect(onSortChange).toHaveBeenLastCalledWith({ key: "title", ascending: false });
    fireEvent.click(screen.getByRole("button", { name: /^Genres/ }));
    expect(onSortChange).toHaveBeenLastCalledWith({ key: "genres", ascending: true });
    view.unmount();
  });
});

describe("column widths", () => {
  const widthProps = (widths = {}) => ({ widths, onWidthsChange: vi.fn() });
  const colOf = (key: string) => screen.getByTestId(`workspace-col-${key}`) as HTMLTableColElement;

  it("renders an overridden column at its width and the rest in pixels that fill the measured pane", () => {
    // A browser ignores calc(% - px) on a column of a fixed table and gives every column the same width.
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.classList.contains("sr-table-wrap") ? 888 : 0;
    });
    setup({ ...widthProps({ title: 200 }) });
    expect(colOf("title").style.width).toBe("200px");
    // 688px are left for fileName 174, artists 92 and genres 78, twice their reference widths.
    expect(["fileName", "artists", "genres"].map((key) => colOf(key).style.width)).toEqual(["348px", "184px", "156px"]);
    vi.restoreAllMocks();
  });

  it("grows the table's minimum width by the override", () => {
    setup({ ...widthProps({ title: 200 }) });
    const table = screen.getByTestId("workspace-table");
    // fileName 174 + artists 92 + genres 78 at the reference, plus the 200px title.
    expect(table.style.minWidth).toBe(`${174 + 92 + 78 + 200}px`);
  });

  it("gives every resizable header a vertical separator", () => {
    setup({ ...widthProps() });
    const handle = screen.getByRole("separator", { name: "Resize Title column" });
    expect(handle.getAttribute("aria-orientation")).toBe("vertical");
  });

  it("widens and narrows a column with the arrow keys", () => {
    const props = widthProps({ title: 200 });
    setup(props);
    const handle = screen.getByRole("separator", { name: "Resize Title column" });
    fireEvent.keyDown(handle, { key: "ArrowRight" });
    expect(props.onWidthsChange).toHaveBeenLastCalledWith({ title: 210 });
    fireEvent.keyDown(handle, { key: "ArrowLeft", shiftKey: true });
    expect(props.onWidthsChange).toHaveBeenLastCalledWith({ title: 150 });
  });

  it("starts from the width the column has now when it has no override", () => {
    const props = widthProps();
    setup(props);
    const header = screen.getByRole("columnheader", { name: /Title/ });
    header.getBoundingClientRect = () => ({ width: 120 }) as DOMRect;
    fireEvent.keyDown(screen.getByRole("separator", { name: "Resize Title column" }), { key: "ArrowRight" });
    expect(props.onWidthsChange).toHaveBeenLastCalledWith({ title: 130 });
  });

  it("resizes by dragging the handle", () => {
    const props = widthProps({ title: 200 });
    setup(props);
    const handle = screen.getByRole("separator", { name: "Resize Title column" });
    handle.setPointerCapture = vi.fn();
    fireEvent.pointerDown(handle, { clientX: 500, pointerId: 1, button: 0 });
    fireEvent.pointerMove(handle, { clientX: 540, pointerId: 1 });
    expect(props.onWidthsChange).toHaveBeenLastCalledWith({ title: 240 });
    fireEvent.pointerUp(handle, { clientX: 540, pointerId: 1 });
    fireEvent.pointerMove(handle, { clientX: 600, pointerId: 1 });
    expect(props.onWidthsChange).toHaveBeenCalledTimes(1);
  });

  it("does not sort when the handle is clicked", () => {
    const onSortChange = vi.fn();
    setup({ ...widthProps(), sort: { key: "fileName", ascending: true }, onSortChange });
    fireEvent.click(screen.getByRole("separator", { name: "Resize Title column" }));
    expect(onSortChange).not.toHaveBeenCalled();
  });

  it("returns a column to its reference share on double-click", () => {
    const props = widthProps({ title: 200, genres: 90 });
    setup(props);
    fireEvent.doubleClick(screen.getByRole("separator", { name: "Resize Title column" }));
    expect(props.onWidthsChange).toHaveBeenLastCalledWith({ genres: 90 });
  });

  it("sizes the workspace's # and Time columns too", () => {
    setup({ ...widthProps({ trackNumber: 70 }), workspace: true });
    expect(screen.getByRole("separator", { name: "Resize # column" })).toBeTruthy();
    expect(screen.getByRole("separator", { name: "Resize Time column" })).toBeTruthy();
    const cols = screen.getByTestId("workspace-table").querySelectorAll("col");
    expect((cols[0] as HTMLTableColElement).style.width).toBe("70px");
  });
});
