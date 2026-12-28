/** Placing menus and tooltips next to what they belong to. */

export interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface Size {
  width: number;
  height: number;
}

interface Options {
  prefer: "below" | "above";
  /** Which edges are flush: the left ones, the right ones, or the centres. */
  align: "left" | "right" | "center";
  /** Distance to the anchor. */
  gap: number;
}

/** Popups never touch the edge of the window. */
const MARGIN = 8;

/** Where a popup goes so that it is close to its anchor and completely visible. */
export function place(anchor: Box, popup: Size, view: Size, options: Options) {
  const { prefer, align, gap } = options;
  const x =
    align === "left"
      ? anchor.x
      : align === "right"
        ? anchor.x + anchor.width - popup.width
        : anchor.x + (anchor.width - popup.width) / 2;

  const above = anchor.y - gap - popup.height;
  const below = anchor.y + anchor.height + gap;
  const fitsAbove = above >= MARGIN;
  const fitsBelow = below + popup.height <= view.height - MARGIN;
  const y =
    prefer === "above"
      ? fitsAbove || !fitsBelow
        ? above
        : below
      : fitsBelow || !fitsAbove
        ? below
        : above;

  return {
    x: clamp(x, MARGIN, view.width - popup.width - MARGIN),
    y: clamp(y, MARGIN, view.height - popup.height - MARGIN),
  };
}

function clamp(value: number, min: number, max: number): number {
  return Math.round(Math.max(min, Math.min(value, max)));
}
