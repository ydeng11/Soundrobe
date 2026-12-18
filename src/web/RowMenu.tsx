/**
 * A small action menu anchored at a point, opened from a table row by
 * right-click, Shift+F10, the ContextMenu key, or a long press.
 *
 * Focus moves to the first item on open. Escape and Tab close it and ask the
 * caller to return focus to the row; a pointer press outside closes it without.
 */

import React from "react";

export interface RowMenuItem {
  label: string;
  /** Secondary text at the end of the item, such as a count. */
  hint?: string;
  onSelect: () => void;
}

export interface RowMenuProps {
  x: number;
  y: number;
  label: string;
  items: readonly RowMenuItem[];
  onClose: (returnFocus: boolean) => void;
}

/** Room reserved so the menu stays fully on screen; items are 32px (44px on touch). */
const MENU_WIDTH = 248;
const ITEM_HEIGHT = 44;
const MARGIN = 8;

export function RowMenu({ x, y, label, items, onClose }: RowMenuProps) {
  const ref = React.useRef<HTMLDivElement>(null);

  React.useEffect(() => {
    ref.current?.querySelector<HTMLElement>("[role=menuitem]")?.focus();
    const onDown = (event: PointerEvent) => {
      if (!ref.current?.contains(event.target as Node)) onClose(false);
    };
    document.addEventListener("pointerdown", onDown);
    return () => document.removeEventListener("pointerdown", onDown);
    // The menu is mounted fresh for each opening, so this runs once per menu.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const buttons = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("[role=menuitem]")];
    const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === "ArrowDown" ? buttons[(index + 1) % buttons.length]
      : event.key === "ArrowUp" ? buttons[(index - 1 + buttons.length) % buttons.length]
      : event.key === "Home" ? buttons[0]
      : event.key === "End" ? buttons[buttons.length - 1]
      : undefined;
    if (next) {
      event.preventDefault();
      next.focus();
    } else if (event.key === "Escape" || event.key === "Tab") {
      event.preventDefault();
      // A dialog around the menu closes on Escape; this Escape only closes the menu.
      event.stopPropagation();
      onClose(true);
    }
  };

  const left = Math.max(MARGIN, Math.min(x, window.innerWidth - MENU_WIDTH));
  const top = Math.max(MARGIN, Math.min(y, window.innerHeight - items.length * ITEM_HEIGHT - 2 * MARGIN));

  return (
    <div className="sr-rowmenu" role="menu" aria-label={label} ref={ref} style={{ left, top }} onKeyDown={onKeyDown}>
      {items.map((item) => (
        <button key={item.label} type="button" role="menuitem" tabIndex={-1} onClick={item.onSelect}>
          {item.label}
          {item.hint !== undefined && <span className="sr-rowmenu__hint">{item.hint}</span>}
        </button>
      ))}
    </div>
  );
}
