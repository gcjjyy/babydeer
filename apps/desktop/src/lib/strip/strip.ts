/** Geometry and numbers of the strip that shows what an archive consists of. */
import { KINDS, type Kind, type KindShare } from "$lib/api/types";

/** Width of the seam between two patches in pixels. */
export const SEAM = 2;
/** Anything that is there stays visible and can be clicked. */
export const NARROWEST = 4;

export interface Patch {
  kind: Kind;
  /** Part of the whole, 0 to 1. */
  share: number;
  /** Whole pixels. */
  width: number;
}

/**
 * Divides `width` pixels among the kinds in proportion to their size. Patches
 * and seams together fill the width exactly.
 */
export function layOut(shares: readonly KindShare[], width: number): Patch[] {
  const present = KINDS.flatMap((kind) => shares.filter((s) => s.kind === kind && s.files > 0));
  if (present.length === 0) return [];
  const parts = partsOf(present);
  const widths = divide(parts, width - SEAM * (present.length - 1));
  return present.map((s, i) => ({ kind: s.kind, share: parts[i]!, width: widths[i]! }));
}

/** Which part of the whole each one is, 0 to 1. By number of files if no size is known. */
export function partsOf(shares: readonly KindShare[]): number[] {
  // An archive of empty files still consists of something.
  const bySize = shares.some((s) => s.size > 0);
  const weights = shares.map((s) => (bySize ? s.size : s.files));
  const total = sum(weights);
  return weights.map((weight) => (total === 0 ? 0 : weight / total));
}

/**
 * The same parts for writing them as whole percentages. Two halves that are both rounded up
 * would make 101 %, so the one that gains most by it is rounded down.
 */
export function neverMoreThanAll(parts: readonly number[]): number[] {
  const result = [...parts];
  const gain = (part: number) => Math.round(part * 100) - part * 100;
  for (;;) {
    const together = sum(result.map((part) => Math.round(part * 100)));
    if (together <= 100) return result;
    const most = result.reduce((best, part, i) => (gain(part) > gain(result[best]!) ? i : best), 0);
    result[most] = Math.floor(result[most]! * 100) / 100;
  }
}

function divide(weights: number[], available: number): number[] {
  // Widening a narrow patch takes space from the others, which can make another
  // one too narrow, hence the loop.
  const narrow = weights.map(() => false);
  let exact: number[];
  for (;;) {
    const rest = available - NARROWEST * narrow.filter(Boolean).length;
    const weight = sum(weights.filter((_, i) => !narrow[i]));
    exact = weights.map((w, i) => (narrow[i] || weight === 0 ? NARROWEST : (w / weight) * rest));
    const found = exact.findIndex((w, i) => !narrow[i] && w < NARROWEST);
    if (found < 0) break;
    narrow[found] = true;
  }
  // Rounding the edges instead of the widths keeps the sum exact.
  let edge = 0;
  return exact.map((w) => {
    const start = Math.round(edge);
    edge += w;
    return Math.round(edge) - start;
  });
}

function sum(numbers: number[]): number {
  return numbers.reduce((a, b) => a + b, 0);
}
