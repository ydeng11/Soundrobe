// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { revealRow } from "../../src/web/layout";

afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = "";
});

const box = (top: number, height: number, left = 0) =>
  ({ top, bottom: top + height, height, left, right: left + 400, width: 400, x: left, y: top, toJSON: () => ({}) }) as DOMRect;

/**
 * A 600px scrolling page holding a 265px table that starts 200px down, five 53px rows under
 * its 33px header, and the editor wherever `editor` says it is for the page's scroll offset.
 */
function screen(editor: (pageScroll: number) => DOMRect) {
  document.body.innerHTML = `
    <div id="page" style="overflow-y: auto">
      <div class="sr-table-wrap"><table><thead></thead><tbody>${"<tr></tr>".repeat(10)}</tbody></table></div>
      <aside></aside>
    </div>`;
  const page = document.getElementById("page")!;
  const wrap = document.querySelector<HTMLElement>(".sr-table-wrap")!;
  const aside = document.querySelector("aside")!;
  const rows = [...document.querySelectorAll("tr")];
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    const wrapTop = 200 - page.scrollTop;
    if (this === page) return box(0, 600);
    if (this === wrap) return box(wrapTop, 265);
    if (this === aside) return editor(page.scrollTop);
    if (this.tagName === "THEAD") return box(wrapTop, 33);
    return box(wrapTop + 33 + rows.indexOf(this as HTMLTableRowElement) * 53 - wrap.scrollTop, 53);
  });
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
    return this === page ? 600 : 265;
  });
  return { page, wrap, aside, rows };
}

describe("revealRow", () => {
  // Typing into a row nobody can see is how the wrong track gets the title.
  it("scrolls a row out from behind the editor under the table by exactly the overlap", () => {
    const { page, wrap, aside, rows } = screen(() => box(300, 300));
    // Row 2 spans 286 to 339, so 39px of it is behind an editor starting at 300.
    revealRow(rows[1], aside);
    expect(page.scrollTop).toBe(39);
    expect(wrap.scrollTop).toBe(0);
  });

  it("brings a row below the table's last line, and one above its header, into the table first", () => {
    const { page, wrap, aside, rows } = screen(() => box(0, 0));
    revealRow(rows[6], aside);
    // Row 7 ends 404px down a table 265px high.
    expect(wrap.scrollTop).toBe(139);
    revealRow(rows[0], aside);
    expect(wrap.scrollTop).toBe(0);
    expect(page.scrollTop).toBe(0);
  });

  it("leaves the page alone when the editor is beside the table", () => {
    const { page, aside, rows } = screen(() => box(200, 300, 400));
    revealRow(rows[3], aside);
    expect(page.scrollTop).toBe(0);
  });

  it("aims above where an editor stuck to the screen will come to rest, not where it starts", () => {
    // Just shown, the editor starts far down and rises with every scroll until it sticks at 300.
    const { page, aside, rows } = screen((scroll) => box(Math.max(300, 700 - scroll), 300));
    aside.style.position = "sticky";
    revealRow(rows[2], aside);
    // Row 3 spans 339 to 392 and has to end at 300.
    expect(page.scrollTop).toBe(92);
  });
});
