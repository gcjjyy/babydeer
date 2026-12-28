import { expect, test } from "vitest";
import type { Row } from "$lib/api/types";
import { RowOrder, type Column } from "./order";

const row = (path: string, more: Partial<Row> = {}): Row => ({
  path,
  name: path.slice(path.lastIndexOf("/") + 1),
  folder: false,
  kind: "other",
  size: 0,
  packedSize: null,
  files: null,
  modified: null,
  method: null,
  checksum: null,
  encrypted: false,
  linkTarget: null,
  comment: null,
  ...more,
});

const rows = [
  row("b.txt", { kind: "document", size: 20, modified: "2026-01-02T00:00:00Z" }),
  row("z", { folder: true, size: 5 }),
  row("a10.jpg", { kind: "image", size: 7, modified: "2026-01-01T23:00:00-05:00" }),
  row("a", { folder: true, size: 900 }),
  row("a9.jpg", { kind: "image", size: 7 }),
];

async function sorted(column: Column, descending = false, list = rows): Promise<string[]> {
  const order = await new RowOrder(list).by({ column, descending }, "en");
  return [...order].map((index) => list[index]!.path);
}

test("folders are on top in both directions", async () => {
  expect(await sorted("name")).toEqual(["a", "z", "a9.jpg", "a10.jpg", "b.txt"]);
  expect(await sorted("name", true)).toEqual(["z", "a", "b.txt", "a10.jpg", "a9.jpg"]);
});

test("equal values stay in the order of the names", async () => {
  expect(await sorted("size", true)).toEqual(["a", "z", "b.txt", "a9.jpg", "a10.jpg"]);
  expect(await sorted("kind")).toEqual(["a", "z", "b.txt", "a9.jpg", "a10.jpg"]);
});

test("times are compared as times, not as texts", async () => {
  expect(await sorted("modified")).toEqual(["a", "z", "a9.jpg", "b.txt", "a10.jpg"]);
});

test("results of a search can be sorted by the folder they are in", async () => {
  const found = ["b/2.txt", "a/9.txt", "b/1.txt", "10.txt"].map((path) => row(path));
  expect(await sorted("folder", false, found)).toEqual(["10.txt", "a/9.txt", "b/1.txt", "b/2.txt"]);
});
