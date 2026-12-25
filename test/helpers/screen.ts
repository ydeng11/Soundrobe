import { vi } from "vitest";

/** Answers `matchMedia` as a window of this size would, for the width and height queries the layout asks. */
export function stubWindowSize(width: number, height: number): void {
  vi.stubGlobal("matchMedia", (query: string) => ({
    media: query,
    matches: [...query.matchAll(/\((min|max)-(width|height):\s*(\d+)px\)/g)].every(([, bound, side, limit]) => {
      const size = side === "width" ? width : height;
      return bound === "min" ? size >= Number(limit) : size <= Number(limit);
    }),
    addEventListener: () => {},
    removeEventListener: () => {},
  }));
}

const box = (top: number, height: number) =>
  ({ top, bottom: top + height, height, left: 0, right: 400, width: 400, x: 0, y: top, toJSON: () => ({}) }) as DOMRect;

/**
 * jsdom lays nothing out, so this gives the elements `revealRow` reads a place: a table of
 * 53px rows under a 33px header, `tableHeight` high and `tableTop` down a `pageHeight` page,
 * and the editor from `editorTop` down, or beside the table when that is null.
 */
export function stubRowGeometry({
  tableTop = 0, tableHeight = 139, pageHeight = 600, editorTop = null as number | null,
} = {}): void {
  const scrolled = (element: Element, selector: string) => element.closest(selector)?.scrollTop ?? 0;
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    const pageTop = tableTop - scrolled(this, "[data-page]");
    if (this.matches("[data-page]")) return box(0, pageHeight);
    if (this.matches(".sr-table-wrap")) return box(pageTop, tableHeight);
    if (this.tagName === "THEAD") return box(pageTop, 33);
    if (this.matches("tr[data-row-path]")) {
      const index = [...this.parentElement!.children].indexOf(this);
      return box(pageTop + 33 + index * 53 - scrolled(this, ".sr-table-wrap"), 53);
    }
    if (this.matches(".sr-inspector") && !this.hidden && editorTop !== null) return box(editorTop, pageHeight - editorTop);
    return box(0, 0);
  });
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
    if (this.matches("[data-page]")) return pageHeight;
    return this.matches(".sr-table-wrap") ? tableHeight : 0;
  });
}
