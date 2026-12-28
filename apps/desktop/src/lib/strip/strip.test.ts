import { describe, expect, test } from "vitest";
import { KINDS, type KindShare } from "$lib/api/types";
import { layOut, NARROWEST, neverMoreThanAll, SEAM, type Patch } from "./strip";

const share = (kind: KindShare["kind"], size: number, files = 1): KindShare => ({
  kind,
  files,
  size,
});

function fullWidth(patches: Patch[]): number {
  return patches.reduce((sum, p) => sum + p.width, 0) + SEAM * (patches.length - 1);
}

describe("layOut", () => {
  test("one kind fills the strip", () => {
    expect(layOut([share("image", 500)], 928)).toEqual([{ kind: "image", share: 1, width: 928 }]);
  });

  test("widths follow the sizes, in the order of the strip", () => {
    const patches = layOut([share("video", 300), share("document", 100)], 403);
    expect(patches).toEqual([
      { kind: "document", share: 0.25, width: 100 },
      { kind: "video", share: 0.75, width: 300 },
    ]);
  });

  test("a tiny share stays visible", () => {
    const patches = layOut([share("image", 10_000_000), share("code", 1)], 640);
    expect(patches.map((p) => p.width)).toEqual([640 - SEAM - NARROWEST, NARROWEST]);
  });

  test("patches and seams fill any width exactly", () => {
    const shares = KINDS.map((kind, i) => share(kind, [997, 3, 61, 0, 12_345, 1, 777, 50][i]!));
    for (let width = 100; width <= 1400; width += 7) {
      const patches = layOut(shares, width);
      expect(fullWidth(patches)).toBe(width);
      expect(patches).toHaveLength(8);
      expect(Math.min(...patches.map((p) => p.width))).toBeGreaterThanOrEqual(NARROWEST);
    }
  });

  test("empty files count by their number", () => {
    const patches = layOut([share("code", 0, 3), share("other", 0, 1)], 403);
    expect(patches.map((p) => p.width)).toEqual([300, 100]);
  });

  test("nothing in it, nothing to show", () => {
    expect(layOut([], 928)).toEqual([]);
    expect(layOut([share("code", 0, 0)], 928)).toEqual([]);
  });
});

describe("neverMoreThanAll", () => {
  const percent = (parts: number[]) => neverMoreThanAll(parts).map((p) => Math.round(p * 100));

  test("two halves are not both rounded up", () => {
    expect(percent([31 / 40, 9 / 40])).toEqual([77, 23]);
  });

  test("as few as possible are changed", () => {
    expect(percent([0.255, 0.255, 0.49])).toEqual([25, 26, 49]);
    expect(percent([0.7, 0.3])).toEqual([70, 30]);
    expect(percent([1 / 3, 1 / 3, 1 / 3])).toEqual([33, 33, 33]);
    expect(percent([])).toEqual([]);
  });

  test("never above 100, whatever the parts are", () => {
    for (let a = 1; a < 200; a += 1) {
      const rest = 200 - a;
      const parts = [a / 200, (rest * 0.35) / 200, (rest * 0.65) / 200];
      const sum = percent(parts).reduce((x, y) => x + y, 0);
      expect(sum).toBeLessThanOrEqual(100);
      expect(sum).toBeGreaterThanOrEqual(98);
    }
  });
});
