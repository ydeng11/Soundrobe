// @vitest-environment jsdom
/**
 * Multi-value cells must not hide information the cell has room for. Every name
 * shows while the text fits; only a cell that would cut the text collapses to
 * the lead plus a "+N" whose accessible name still lists who is hidden.
 * jsdom has no layout, so widths are stubbed per element.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { FitList, genreValues } from "../../src/web/FitList";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function stubWidths(textWidth: number, cellWidth: number) {
  vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockImplementation(function (this: HTMLElement) {
    return this.classList.contains("sr-fit__probe") ? textWidth : 0;
  });
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function (this: HTMLElement) {
    return this.classList.contains("sr-fit") ? cellWidth : 0;
  });
}

describe("FitList", () => {
  it("shows every name and no pill when the text fits", () => {
    stubWidths(120, 200);
    const { container } = render(<FitList values={["Lead", "Guest", "Third"]} separator=", " />);
    expect(container.querySelector(".sr-fit__text")?.textContent).toBe("Lead, Guest, Third");
    expect(container.querySelector(".sr-credit-count")).toBeNull();
  });

  it("collapses to the lead and a +N naming the hidden names when the text would be cut", () => {
    stubWidths(300, 200);
    const { container } = render(<FitList values={["Lead", "Guest", "Third"]} separator=", " />);
    expect(container.querySelector(".sr-fit__text")?.textContent).toBe("Lead");
    const pill = screen.getByLabelText("2 more: Guest, Third");
    expect(pill.textContent).toBe("+2");
  });

  // The browser's own title popup ignores the workspace tokens, so the names
  // open in the app's styled tooltip instead, one name per line.
  it("reveals every name in the styled tooltip when hovering anywhere on a collapsed cell", () => {
    stubWidths(300, 200);
    const { container } = render(<FitList values={["Lead", "Guest", "Third"]} separator=", " />);
    const cell = container.querySelector(".sr-fit")!;
    expect(screen.queryByRole("tooltip")).toBeNull();
    fireEvent.mouseEnter(cell);
    const tip = screen.getByRole("tooltip");
    expect(tip.classList.contains("sr-fit__tip")).toBe(true);
    expect(Array.from(tip.children, (line) => line.textContent)).toEqual(["Lead", "Guest", "Third"]);
    fireEvent.mouseLeave(cell);
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it("never falls back to the browser's unstyled title popup", () => {
    stubWidths(300, 200);
    const { container } = render(<FitList values={["Lead", "Guest", "Third"]} separator=", " />);
    fireEvent.mouseEnter(container.querySelector(".sr-fit")!);
    expect(container.querySelector("[title]")).toBeNull();
  });

  it("opens no tooltip on a cell that already shows every name", () => {
    stubWidths(120, 200);
    const { container } = render(<FitList values={["Lead", "Guest"]} separator=", " />);
    fireEvent.mouseEnter(container.querySelector(".sr-fit")!);
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it("joins genres with a semicolon while they fit", () => {
    stubWidths(100, 200);
    const { container } = render(<FitList values={genreValues("Rock; Pop")} separator="; " />);
    expect(container.querySelector(".sr-fit__text")?.textContent).toBe("Rock; Pop");
  });

  it("renders a single value plainly, with no pill", () => {
    stubWidths(999, 10);
    const { container } = render(<FitList values={["Solo"]} separator=", " />);
    expect(container.textContent).toBe("Solo");
    expect(container.querySelector(".sr-credit-count")).toBeNull();
  });
});

describe("genreValues", () => {
  it("splits on semicolons only, so a genre's own comma or slash stays whole", () => {
    expect(genreValues("Rock/Pop; Hip-Hop, Rap ;; Jazz")).toEqual(["Rock/Pop", "Hip-Hop, Rap", "Jazz"]);
    expect(genreValues(null)).toEqual([]);
  });
});
