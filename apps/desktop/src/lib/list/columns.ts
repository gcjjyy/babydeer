/** Which columns of a list have room. */

export interface Measured {
  /** Pixels. The first column needs at least this much and takes what is left. */
  width: number;
  /** Lower numbers stay longer when the list becomes narrow. */
  priority: number;
}

/** Space between two columns: right-aligned numbers stand next to dates. */
export const GAP = 24;

/** The columns that fit into `width`, in their original order. */
export function fitColumns<C extends Measured>(columns: readonly C[], width: number): C[] {
  const byPriority = [...columns].sort((a, b) => a.priority - b.priority);
  const fitting = new Set<C>();
  let left = width + GAP;
  for (const column of byPriority) {
    left -= column.width + GAP;
    // The most important column is there even in the narrowest window. A less
    // important one must not take the place of one that did not fit.
    if (left < 0 && fitting.size > 0) break;
    fitting.add(column);
  }
  return columns.filter((column) => fitting.has(column));
}
