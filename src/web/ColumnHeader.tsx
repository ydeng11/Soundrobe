/**
 * One header cell of the track table: the sort button, a per-column filter
 * and the handle that sets the column's width.
 *
 * The filter box is `position: fixed` and placed from the funnel, so the
 * table wrap's scrolling does not clip it. The width is reported in pixels, or
 * `null` to go back to the column's share of the reference widths.
 */

import React from "react";
import { MIN_COLUMN_WIDTH } from "./trackTableView";

export interface ColumnHeaderCellProps {
  /** The header text, which also names the filter and the resize handle. */
  label: string;
  /** Replaces the sort button's name when the label alone is unclear, such as "#". */
  sortName?: string;
  sort?: { active: boolean; ascending: boolean; onToggle: () => void };
  filter?: { value: string; onChange: (value: string) => void };
  /** Omitted when the table does not let the column be resized. */
  onResize?: (width: number | null) => void;
  /** The width an override gives the column; absent means the column is measured. */
  width?: number;
}

const KEY_STEP = 10;
const KEY_STEP_LARGE = 50;
const POPOVER_WIDTH = 220;
const POPOVER_GAP = 4;

type DragState = { startX: number; startWidth: number; pointerId: number };

export function ColumnHeaderCell({ label, sortName, sort, filter, onResize, width }: ColumnHeaderCellProps) {
  const cellRef = React.useRef<HTMLTableCellElement>(null);
  const funnelRef = React.useRef<HTMLButtonElement>(null);
  const popoverRef = React.useRef<HTMLDivElement>(null);
  const inputRef = React.useRef<HTMLInputElement>(null);
  const drag = React.useRef<DragState | null>(null);
  const [popover, setPopover] = React.useState<{ top: number; left: number } | null>(null);

  const closePopover = React.useCallback((returnFocus: boolean) => {
    setPopover(null);
    if (returnFocus) funnelRef.current?.focus();
  }, []);

  React.useEffect(() => {
    if (!popover) return undefined;
    inputRef.current?.focus({ preventScroll: true });
    const onDown = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!popoverRef.current?.contains(target) && !funnelRef.current?.contains(target)) closePopover(false);
    };
    // A fixed box would be left behind by a scrolled table, so scrolling closes it.
    const onScroll = () => closePopover(false);
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("scroll", onScroll, true);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("scroll", onScroll, true);
    };
  }, [popover, closePopover]);

  const openPopover = () => {
    if (popover) return closePopover(false);
    const box = funnelRef.current?.getBoundingClientRect();
    if (!box) return undefined;
    setPopover({
      top: box.bottom + POPOVER_GAP,
      left: Math.max(POPOVER_GAP, Math.min(box.left, window.innerWidth - POPOVER_WIDTH - POPOVER_GAP)),
    });
    return undefined;
  };

  const currentWidth = () => width ?? cellRef.current?.getBoundingClientRect().width ?? MIN_COLUMN_WIDTH;
  const resizeTo = (next: number) => onResize?.(Math.max(MIN_COLUMN_WIDTH, Math.round(next)));

  const filtered = Boolean(filter?.value.trim());
  const sortDirection = sort?.active ? (sort.ascending ? "ascending" : "descending") : undefined;

  return (
    <th scope="col" ref={cellRef} aria-sort={sortDirection} className={popover ? "is-filtering" : undefined}>
      <div className="sr-th">
        {sort ? (
          <button
            type="button"
            className="sr-th__sort"
            aria-label={sortName}
            title={`Sort by ${sortName ?? label}`}
            onClick={sort.onToggle}
          >
            {label}
            {sort.active ? (sort.ascending ? " ▲" : " ▼") : ""}
          </button>
        ) : (
          <span className="sr-th__label">{label}</span>
        )}
        {filter && (
          <button
            ref={funnelRef}
            type="button"
            className="sr-th__filter"
            aria-label={`Filter ${label}`}
            aria-expanded={popover !== null}
            aria-haspopup="true"
            data-active={filtered ? "true" : undefined}
            onClick={openPopover}
          >
            <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true" focusable="false">
              <path d="M2 3h12l-4.5 5.5V13l-3 1.5V8.5z" fill="currentColor" />
            </svg>
          </button>
        )}
      </div>
      {filter && popover && (
        <div
          ref={popoverRef}
          className="sr-colfilter"
          role="group"
          aria-label={`${label} filter`}
          style={{ top: popover.top, left: popover.left, width: POPOVER_WIDTH }}
          onKeyDown={(event) => {
            if (event.key !== "Escape" && event.key !== "Enter") return;
            // The tool dialogs close on Escape, which here only means "done filtering".
            event.preventDefault();
            event.stopPropagation();
            closePopover(true);
          }}
        >
          <input
            ref={inputRef}
            type="text"
            className="sr-input"
            aria-label={`Filter ${label}`}
            placeholder="Contains…"
            value={filter.value}
            onChange={(event) => filter.onChange(event.target.value)}
          />
          <button
            type="button"
            className="sr-btn"
            disabled={filter.value.length === 0}
            onClick={() => {
              filter.onChange("");
              inputRef.current?.focus({ preventScroll: true });
            }}
          >
            Clear
          </button>
        </div>
      )}
      {onResize && (
        <div
          className="sr-colresize"
          role="separator"
          aria-orientation="vertical"
          aria-label={`Resize ${label} column`}
          aria-valuenow={width}
          aria-valuemin={MIN_COLUMN_WIDTH}
          tabIndex={0}
          onClick={(event) => event.stopPropagation()}
          onDoubleClick={() => onResize(null)}
          onKeyDown={(event) => {
            if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
            event.preventDefault();
            const step = event.shiftKey ? KEY_STEP_LARGE : KEY_STEP;
            resizeTo(currentWidth() + (event.key === "ArrowRight" ? step : -step));
          }}
          onPointerDown={(event) => {
            if (event.button !== 0) return;
            event.preventDefault();
            drag.current = { startX: event.clientX, startWidth: currentWidth(), pointerId: event.pointerId };
            event.currentTarget.setPointerCapture?.(event.pointerId);
          }}
          onPointerMove={(event) => {
            const state = drag.current;
            if (state && state.pointerId === event.pointerId) resizeTo(state.startWidth + event.clientX - state.startX);
          }}
          onPointerUp={() => {
            drag.current = null;
          }}
          onPointerCancel={() => {
            drag.current = null;
          }}
        />
      )}
    </th>
  );
}
