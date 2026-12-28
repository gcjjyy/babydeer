/** Which rows of a long list have to exist for the part that is visible. */

/** Rows kept above and below the visible part, so that scrolling shows no gaps. */
const RESERVE = 6;

export interface Rows {
  /** Position of the first row to render. */
  first: number;
  /** Number of rows to render; does not depend on the scroll position. */
  count: number;
}

export function visibleRows(
  scrollTop: number,
  height: number,
  rowHeight: number,
  length: number,
): Rows {
  const partlyVisible = 1;
  const count = Math.min(length, Math.ceil(height / rowHeight) + partlyVisible + 2 * RESERVE);
  const first = Math.min(Math.floor(scrollTop / rowHeight) - RESERVE, length - count);
  return { first: Math.max(0, first), count };
}

/** The smallest scroll movement that makes a row completely visible. */
export function scrollToRow(
  position: number,
  scrollTop: number,
  height: number,
  rowHeight: number,
): number {
  const top = position * rowHeight;
  if (top < scrollTop) return top;
  return Math.max(scrollTop, top + rowHeight - height);
}

/**
 * The position a key leads to in lines of `across` items, or null if it is not a key
 * for moving around. `lines` are visible at once.
 */
export function stepTo(
  key: string,
  position: number,
  view: { length: number; across: number; lines: number; rtl: boolean },
): number | null {
  const { length, across, lines, rtl } = view;
  const last = length - 1;
  if (key === "Home") return 0;
  if (key === "End") return last;
  const page = across * Math.max(1, lines - 1);
  const forward = rtl ? -1 : 1;
  const steps: Record<string, number> = {
    ArrowDown: across,
    ArrowUp: -across,
    PageDown: page,
    PageUp: -page,
    ...(across > 1 && { ArrowRight: forward, ArrowLeft: -forward }),
  };
  const step = steps[key];
  if (step === undefined) return null;
  if (position < 0) return 0;

  const target = position + step;
  if (target < 0) return key === "PageUp" ? 0 : position;
  if (target <= last) return target;
  // The last line may be shorter than the one before.
  const inLastLine = Math.floor(position / across) === Math.floor(last / across);
  return key === "PageDown" || !inLastLine ? last : position;
}
