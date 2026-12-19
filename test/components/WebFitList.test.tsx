// @vitest-environment jsdom
/**
 * Multi-value cells must not hide information the cell has room for. Every name
 * shows while the text fits; only a cell that would cut the text collapses to
 * the lead plus a "+N" whose accessible name still lists who is hidden.
 * jsdom has no layout, so widths are stubbed per element.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import React from "react";
import { cleanup, render, screen } from "@testing-library/react";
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
    expect(pill.getAttribute("title")).toBe("Guest, Third");
  });

  it("reveals every name when hovering anywhere on a collapsed cell, not only the small pill", () => {
    stubWidths(300, 200);
    const { container } = render(<FitList values={["Lead", "Guest", "Third"]} separator=", " />);
    expect(container.querySelector(".sr-fit")?.getAttribute("title")).toBe("Lead, Guest, Third");
  });

  it("adds no tooltip to a cell that already shows every name", () => {
    stubWidths(120, 200);
    const { container } = render(<FitList values={["Lead", "Guest"]} separator=", " />);
    expect(container.querySelector(".sr-fit")?.hasAttribute("title")).toBe(false);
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
