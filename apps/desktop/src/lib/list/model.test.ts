import { beforeEach, describe, expect, test } from "vitest";
import { ListModel } from "./model.svelte";

const list = new ListModel<string>();
beforeEach(() => list.show(["a", "b", "c", "d", "e"]));

describe("selecting with the mouse", () => {
  test("a click selects one item", () => {
    list.select(1);
    list.select(3);
    expect(list.selection).toEqual(["d"]);
    expect(list.active).toBe(3);
  });

  test("Ctrl click adds and removes", () => {
    list.select(1);
    list.toggle(3);
    expect(list.selection).toEqual(["b", "d"]);
    list.toggle(1);
    expect(list.selection).toEqual(["d"]);
    expect(list.count).toBe(1);
  });

  test("Shift click selects from the last click, in both directions", () => {
    list.select(2);
    list.extend(4);
    expect(list.selection).toEqual(["c", "d", "e"]);
    list.extend(0);
    expect(list.selection).toEqual(["a", "b", "c"]);
  });

  test("Ctrl+Shift click keeps what was selected before", () => {
    list.select(0);
    list.toggle(3);
    list.extend(4, true);
    expect(list.selection).toEqual(["a", "d", "e"]);
  });
});

describe("the order of the list", () => {
  test("changes positions, not the selection", () => {
    list.select(0);
    list.toggle(1);
    list.reorder(Uint32Array.of(4, 3, 2, 1, 0));
    expect(list.at(0)).toBe("e");
    expect(list.selection).toEqual(["b", "a"]);
    expect(list.active).toBe(3);
  });

  test("a range after sorting begins at the same item", () => {
    list.select(0);
    list.reorder(Uint32Array.of(4, 3, 2, 1, 0));
    list.extend(3);
    expect(list.selection).toEqual(["b", "a"]);
  });
});

test("everything, nothing, and by a condition", () => {
  list.selectAll();
  expect(list.count).toBe(5);
  expect(list.active).toBe(0);
  list.clear();
  expect(list.selection).toEqual([]);
  list.selectWhere((item) => item > "c");
  expect(list.selection).toEqual(["d", "e"]);
  expect(list.active).toBe(3);
});

test("finds the next match after a position, then starts over", () => {
  expect(list.find((item) => item === "b", 3)).toBe(1);
  expect(list.find((item) => item === "z")).toBe(-1);
});

test("new content starts without a selection", () => {
  list.selectAll();
  list.show(["x"]);
  expect(list.count).toBe(0);
  expect(list.active).toBe(-1);
  expect(list.at(0)).toBe("x");
  expect(list.at(1)).toBeUndefined();
});

test("an empty list takes any request", () => {
  list.show([]);
  list.selectAll();
  list.select(0);
  list.extend(2);
  expect(list.selection).toEqual([]);
  expect(list.active).toBe(-1);
});
