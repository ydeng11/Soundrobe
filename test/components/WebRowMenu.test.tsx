// @vitest-environment jsdom
/**
 * The row menu is the only route to More tags for someone who does not use a
 * mouse or has no right button, so these tests pin the three ways in (context
 * click, keyboard, long press) and the keyboard behaviour that keeps it usable.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { TrackData } from "../../src/shared/desktop-api";
import { RowMenu } from "../../src/web/RowMenu";
import { TrackTable } from "../../src/web/TrackTable";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function track(path: string, overrides: Partial<TrackData> = {}): TrackData {
  return {
    path, title: path, artist: "Lead", artists: ["Lead"], album: "Album",
    albumArtist: "Lead", albumArtists: ["Lead"], trackNumber: 1, trackTotal: 2,
    discNumber: 1, discTotal: 1, year: "2019", genre: "Ambient", composer: null,
    comment: null, description: null, lyrics: null, compilation: null,
    musicbrainzTrackId: null, musicbrainzAlbumId: null, musicbrainzArtistId: null,
    discogsArtistId: null, discogsReleaseId: null, hasCover: false, sizeBytes: 1,
    bitrate: null, sampleRate: null, codec: "flac", duration: 1, ...overrides,
  };
}

describe("RowMenu", () => {
  const items = () => [
    { label: "More tags…", hint: "2 tracks", onSelect: vi.fn() },
    { label: "Select all tracks", onSelect: vi.fn() },
    { label: "Third", onSelect: vi.fn() },
  ];

  it("focuses its first item and walks the items with the arrow keys", () => {
    render(<RowMenu x={10} y={10} label="Actions" items={items()} onClose={vi.fn()} />);
    const menu = screen.getByRole("menu", { name: "Actions" });
    const [first, second, third] = within(menu).getAllByRole("menuitem");
    expect(document.activeElement).toBe(first);

    fireEvent.keyDown(menu, { key: "ArrowDown" });
    expect(document.activeElement).toBe(second);
    fireEvent.keyDown(menu, { key: "End" });
    expect(document.activeElement).toBe(third);
    fireEvent.keyDown(menu, { key: "ArrowDown" });
    expect(document.activeElement).toBe(first);
    fireEvent.keyDown(menu, { key: "ArrowUp" });
    expect(document.activeElement).toBe(third);
    fireEvent.keyDown(menu, { key: "Home" });
    expect(document.activeElement).toBe(first);
  });

  it.each(["Escape", "Tab"])("closes on %s and asks for focus to go back to the row", (key) => {
    const onClose = vi.fn();
    render(<RowMenu x={10} y={10} label="Actions" items={items()} onClose={onClose} />);
    fireEvent.keyDown(screen.getByRole("menu"), { key });
    expect(onClose).toHaveBeenCalledWith(true);
  });

  it("closes without stealing focus when the pointer goes elsewhere", () => {
    const onClose = vi.fn();
    render(<RowMenu x={10} y={10} label="Actions" items={items()} onClose={onClose} />);
    fireEvent.pointerDown(document.body);
    expect(onClose).toHaveBeenCalledWith(false);
  });

  it("stays on screen when opened near the corner", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 400 });
    Object.defineProperty(window, "innerHeight", { configurable: true, value: 300 });
    render(<RowMenu x={395} y={295} label="Actions" items={items()} onClose={vi.fn()} />);
    const style = screen.getByRole("menu").style;
    expect(parseInt(style.left, 10)).toBeLessThanOrEqual(400 - 240);
    expect(parseInt(style.top, 10)).toBeLessThan(295);
  });

  it("runs the chosen item", () => {
    const list = items();
    render(<RowMenu x={10} y={10} label="Actions" items={list} onClose={vi.fn()} />);
    fireEvent.click(screen.getByRole("menuitem", { name: /Select all tracks/ }));
    expect(list[1].onSelect).toHaveBeenCalledTimes(1);
  });
});

describe("TrackTable row actions", () => {
  const tracks = [track("/m/a.flac"), track("/m/b.flac")];
  const setup = (extra: Partial<React.ComponentProps<typeof TrackTable>> = {}) => {
    const props = {
      tracks,
      selectedPaths: ["/m/a.flac"],
      onSelectTrack: vi.fn(),
      onSelectionChange: vi.fn(),
      onOpenMenu: vi.fn(),
      onEdit: vi.fn(),
      visibleColumns: ["fileName", "title", "artists", "genres"] as const,
      ...extra,
    };
    render(<TrackTable {...props} />);
    return { props, rows: screen.getAllByTestId("workspace-row") };
  };

  it("opens the menu on a context click at the pointer", () => {
    const { props, rows } = setup();
    fireEvent.contextMenu(rows[1], { clientX: 40, clientY: 55 });
    expect(props.onOpenMenu).toHaveBeenCalledWith("/m/b.flac", 40, 55);
  });

  it.each([
    ["Shift+F10", { key: "F10", shiftKey: true }],
    ["the ContextMenu key", { key: "ContextMenu" }],
  ])("opens the menu from %s on a focused row", (_name, init) => {
    const { props, rows } = setup();
    fireEvent.keyDown(within(rows[1]).getByRole("button"), init);
    expect(props.onOpenMenu).toHaveBeenCalledTimes(1);
    expect(props.onOpenMenu.mock.calls[0][0]).toBe("/m/b.flac");
  });

  it("opens the menu after a 500ms touch press, and the click that ends it keeps the selection", () => {
    vi.useFakeTimers();
    const { props, rows } = setup();
    const name = within(rows[1]).getByRole("button");
    fireEvent.pointerDown(rows[1], { pointerType: "touch", clientX: 10, clientY: 10 });
    act(() => void vi.advanceTimersByTime(499));
    expect(props.onOpenMenu).not.toHaveBeenCalled();
    act(() => void vi.advanceTimersByTime(1));
    expect(props.onOpenMenu).toHaveBeenCalledWith("/m/b.flac", 10, 10);

    fireEvent.pointerUp(rows[1], { pointerType: "touch" });
    fireEvent.click(name);
    expect(props.onSelectTrack).not.toHaveBeenCalled();
    // The next ordinary tap selects again.
    fireEvent.click(name);
    expect(props.onSelectTrack).toHaveBeenCalledWith("/m/b.flac");
  });

  it("does not open the menu when the finger drifts, because that is a scroll", () => {
    vi.useFakeTimers();
    const { props, rows } = setup();
    fireEvent.pointerDown(rows[1], { pointerType: "touch", clientX: 10, clientY: 10 });
    fireEvent.pointerMove(rows[1], { pointerType: "touch", clientX: 10, clientY: 25 });
    act(() => void vi.advanceTimersByTime(600));
    expect(props.onOpenMenu).not.toHaveBeenCalled();
  });

  it("ignores a mouse press for the long-press gesture", () => {
    vi.useFakeTimers();
    const { props, rows } = setup();
    fireEvent.pointerDown(rows[1], { pointerType: "mouse", clientX: 10, clientY: 10 });
    act(() => void vi.advanceTimersByTime(600));
    expect(props.onOpenMenu).not.toHaveBeenCalled();
  });

  it("Enter or F2 on a row selects it and asks to edit", () => {
    const { props, rows } = setup();
    fireEvent.keyDown(within(rows[1]).getByRole("button"), { key: "Enter" });
    expect(props.onSelectTrack).toHaveBeenCalledWith("/m/b.flac");
    expect(props.onEdit).toHaveBeenCalledWith();
    fireEvent.keyDown(rows[1], { key: "F2" });
    expect(props.onEdit).toHaveBeenCalledTimes(2);
  });

  it("keeps a multi-selection when Enter is pressed on one of its rows", () => {
    const { props, rows } = setup({ selectedPaths: ["/m/a.flac", "/m/b.flac"] });
    fireEvent.keyDown(rows[1], { key: "Enter" });
    expect(props.onSelectTrack).not.toHaveBeenCalled();
    expect(props.onEdit).toHaveBeenCalledTimes(1);
  });

  it("double-clicking a cell edits that cell's tag", () => {
    const { props, rows } = setup();
    fireEvent.doubleClick(within(rows[1]).getAllByRole("cell")[3]);
    expect(props.onSelectTrack).toHaveBeenCalledWith("/m/b.flac");
    expect(props.onEdit).toHaveBeenCalledWith("genre");
  });

  it("counts extra credits next to the lead artist once the cell is too narrow for them", () => {
    // jsdom has no layout: report the full text wider than the cell.
    vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.classList.contains("sr-fit__probe") ? 300 : 0;
    });
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.classList.contains("sr-fit") ? 100 : 0;
    });
    setup({ tracks: [track("/m/a.flac", { artists: ["Lead", "Guest", "Other"] })] });
    expect(screen.getByText("+2").getAttribute("aria-label")).toBe("2 more: Guest, Other");
    vi.restoreAllMocks();
  });
});
