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
