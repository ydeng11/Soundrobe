/**
 * A cell of several values (artists, genres) that shows every value while they
 * fit and falls back to "lead +N" only when the text would be truncated.
 * One invisible copy of the full text (drawn from `data-text`, so it adds no text content) is measured against the cell, so the
 * check survives the collapsed state and re-runs when the cell is resized.
 */

import React from "react";
import { placeTooltip, type TooltipPlace } from "./ReleaseReview";

/** 15rem: room for a long credit on one line without covering the row's other columns. */
const TIP_WIDTH = 240;

type Listener = () => void;

const listeners = new WeakMap<Element, Listener>();
let observer: ResizeObserver | null = null;

/** One observer serves every cell: a few hundred rows stay one callback per resize. */
function watch(element: Element, listener: Listener): () => void {
  if (typeof ResizeObserver === "undefined") return () => undefined;
  observer ??= new ResizeObserver((entries) => {
    for (const entry of entries) listeners.get(entry.target)?.();
  });
  listeners.set(element, listener);
  observer.observe(element);
  return () => {
    observer?.unobserve(element);
    listeners.delete(element);
  };
}

export interface FitListProps {
  values: readonly string[];
  /** Shown between values while they fit. */
  separator: string;
}

export function FitList({ values, separator }: FitListProps) {
  const box = React.useRef<HTMLSpanElement>(null);
  const full = React.useRef<HTMLSpanElement>(null);
  const [truncated, setTruncated] = React.useState(false);
  const [place, setPlace] = React.useState<TooltipPlace | null>(null);
  const text = values.join(separator);

  const measure = React.useCallback(() => {
    if (!box.current || !full.current) return;
    setTruncated(full.current.scrollWidth > box.current.clientWidth);
  }, []);

  React.useLayoutEffect(() => {
    measure();
    return box.current ? watch(box.current, measure) : undefined;
  }, [measure, text]);

  // The tooltip is pinned to the window, so it closes rather than drift away
  // from its cell when the table scrolls.
  React.useEffect(() => {
    if (!place) return;
    const close = () => setPlace(null);
    window.addEventListener("scroll", close, true);
    window.addEventListener("resize", close);
    return () => {
      window.removeEventListener("scroll", close, true);
      window.removeEventListener("resize", close);
    };
  }, [place]);

  const show = () => {
    const rect = box.current?.getBoundingClientRect();
    if (!truncated || !rect) return;
    setPlace(placeTooltip(rect, { width: window.innerWidth, height: window.innerHeight }, TIP_WIDTH));
  };

  if (values.length === 0) return null;
  if (values.length === 1) return <>{values[0]}</>;

  const others = values.slice(1);
  const hidden = others.join(", ");
  return (
    <span ref={box} className="sr-fit" onMouseEnter={show} onMouseLeave={() => setPlace(null)}>
      <span ref={full} className="sr-fit__probe" aria-hidden="true" data-text={text} />
      {truncated ? (
        <>
          <span className="sr-fit__text">{values[0]}</span>
          <span className="sr-credit-count" aria-label={`${others.length} more: ${hidden}`}>
            +{others.length}
          </span>
        </>
      ) : (
        <span className="sr-fit__text">{text}</span>
      )}
      {truncated && place && (
        <span
          role="tooltip"
          className="sr-release-tip__body sr-fit__tip"
          style={{ top: place.top, bottom: place.bottom, left: place.left, maxWidth: place.width, maxHeight: place.maxHeight }}
        >
          {values.map((value, index) => (
            <span key={index}>{value}</span>
          ))}
        </span>
      )}
    </span>
  );
}

/** Genres are one "; "-joined value list; "," and "/" belong to a single genre's name. */
export function genreValues(genre: string | null | undefined): string[] {
  return (genre ?? "").split(";").map((value) => value.trim()).filter(Boolean);
}
