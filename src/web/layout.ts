/**
 * What the browser workspace measures to lay itself out, where CSS alone
 * cannot say it.
 */

import React from "react";

/** Width of an element attached through the returned callback ref. */
export function useWidth(): [number, (element: HTMLElement | null) => void] {
  const [element, setElement] = React.useState<HTMLElement | null>(null);
  const [width, setWidth] = React.useState(0);
  React.useLayoutEffect(() => {
    if (!element) return undefined;
    setWidth(element.clientWidth);
    if (typeof ResizeObserver === "undefined") return undefined;
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    observer.observe(element);
    return () => observer.disconnect();
  }, [element]);
  return [width, setElement];
}

/** Whether a media query matches, following it as the window changes. */
export function useMediaQuery(query: string): boolean {
  const subscribe = React.useCallback((onChange: () => void) => {
    const media = window.matchMedia?.(query);
    media?.addEventListener("change", onChange);
    return () => media?.removeEventListener("change", onChange);
  }, [query]);
  return React.useSyncExternalStore(subscribe, () => window.matchMedia?.(query).matches ?? false);
}

/**
 * Scrolls the editor until a focused field is above its sticky footer. The footer grows with
 * what it has to say, past what `scroll-padding` can allow for in advance.
 */
export function clearFooter(field: Element, footer: Element): void {
  const scroller = footer.closest(".sr-inspector");
  if (!scroller || footer.contains(field)) return;
  const hidden = field.getBoundingClientRect().bottom - footer.getBoundingClientRect().top;
  if (hidden > 0) scroller.scrollTop += hidden;
}

/** Scrolls just enough to bring the row between `top` and `bottom`; a row too tall for that keeps its top. */
function scrollBetween(scroller: Element, row: Element, top: number, bottom: number): void {
  const box = row.getBoundingClientRect();
  const above = box.top - top;
  if (above < 0) scroller.scrollTop += above;
  else if (box.bottom > bottom) scroller.scrollTop += Math.min(box.bottom - bottom, above);
}

/**
 * Scrolls, without animation, until a track row can be seen: inside its table under the
 * sticky header, then inside every scrolling box around the table, above an editor that
 * sits under the table.
 */
export function revealRow(row: HTMLElement, editor: HTMLElement | null): void {
  const wrap = row.closest<HTMLElement>(".sr-table-wrap");
  if (!wrap) return;
  const head = wrap.querySelector("thead")?.getBoundingClientRect().height ?? 0;
  const table = wrap.getBoundingClientRect().top;
  scrollBetween(wrap, row, table + head, table + wrap.clientHeight);
  for (let scroller = wrap.parentElement; scroller; scroller = scroller.parentElement) {
    const style = getComputedStyle(scroller);
    if (!/auto|scroll/.test(style.overflowY)) continue;
    const outer = scroller.getBoundingClientRect();
    const end = outer.top + scroller.clientHeight;
    let limit = end;
    // A hidden editor has no height, and one beside the table takes none from it.
    const cover = editor?.getBoundingClientRect();
    if (editor && cover && cover.height > 0 && cover.left < wrap.getBoundingClientRect().right) {
      // An editor stuck to the screen may only just have appeared below its place: it rises
      // as the page scrolls, so aim above where it will come to rest.
      limit = getComputedStyle(editor).position === "sticky"
        ? Math.min(cover.top, end - (parseFloat(style.paddingBottom) || 0) - cover.height)
        : cover.top;
    }
    scrollBetween(scroller, row, outer.top + head, limit);
  }
}
