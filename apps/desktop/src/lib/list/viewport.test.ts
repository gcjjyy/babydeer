import { describe, expect, test } from "vitest";
import { scrollToRow, stepTo, visibleRows } from "./viewport";

describe("visibleRows", () => {
  test("a short list is rendered completely", () => {
    expect(visibleRows(0, 400, 32, 5)).toEqual({ first: 0, count: 5 });
  });

  test("of a long list only the visible part with a reserve", () => {
    const { first, count } = visibleRows(3_200_000, 400, 32, 200_000);
    expect(first).toBeLessThan(100_000);
    expect(first + count).toBeGreaterThan(100_013);
    expect(count).toBeLessThan(40);
  });

  test("as many at any scroll position, so that rows can be used again", () => {
    const counts = [0, 10, 31, 32, 3_200_001, 6_399_600].map(
      (scrollTop) => visibleRows(scrollTop, 400, 32, 200_000).count,
    );
    expect(new Set(counts).size).toBe(1);
    const { first, count } = visibleRows(6_399_600, 400, 32, 200_000);
    expect(first + count).toBe(200_000);
  });

  test("an empty list, and one that became shorter than the scroll position", () => {
    expect(visibleRows(0, 400, 32, 0).count).toBe(0);
    const { first, count } = visibleRows(32_000, 400, 32, 10);
    expect(first + count).toBe(10);
  });
});

test("scrolling moves only as far as needed", () => {
  expect(scrollToRow(5, 0, 320, 32)).toBe(0);
  expect(scrollToRow(10, 0, 320, 32)).toBe(32);
  expect(scrollToRow(2, 320, 320, 32)).toBe(64);
});

describe("stepTo", () => {
  const list = { length: 10, across: 1, lines: 4, rtl: false };
  const grid = { length: 10, across: 4, lines: 2, rtl: false };

  test("in a list, one item or one page at a time", () => {
    expect(stepTo("ArrowDown", 3, list)).toBe(4);
    expect(stepTo("ArrowUp", 0, list)).toBe(0);
    expect(stepTo("ArrowDown", 9, list)).toBe(9);
    expect(stepTo("PageDown", 3, list)).toBe(6);
    expect(stepTo("PageDown", 8, list)).toBe(9);
    expect(stepTo("PageUp", 2, list)).toBe(0);
    expect(stepTo("ArrowRight", 3, list)).toBeNull();
    expect(stepTo("Tab", 3, list)).toBeNull();
  });

  test("begins with the first item if there is no current one", () => {
    expect(stepTo("ArrowDown", -1, list)).toBe(0);
    expect(stepTo("ArrowUp", -1, grid)).toBe(0);
    expect(stepTo("End", -1, grid)).toBe(9);
  });

  test("in lines of tiles, up and down stay in the same column", () => {
    expect(stepTo("ArrowDown", 1, grid)).toBe(5);
    expect(stepTo("ArrowUp", 1, grid)).toBe(1);
    expect(stepTo("ArrowRight", 3, grid)).toBe(4);
    expect(stepTo("ArrowLeft", 0, grid)).toBe(0);
  });

  test("reaches the last line even if there is nothing below", () => {
    expect(stepTo("ArrowDown", 7, grid)).toBe(9);
    expect(stepTo("ArrowDown", 8, grid)).toBe(8);
    expect(stepTo("ArrowRight", 9, grid)).toBe(9);
  });

  test("the arrows are swapped where people write from right to left", () => {
    expect(stepTo("ArrowLeft", 3, { ...grid, rtl: true })).toBe(4);
  });
});
