import { expect, test } from "vitest";
import { fitColumns } from "./columns";

const columns = [
  { id: "name", width: 240, priority: 0 },
  { id: "size", width: 72, priority: 1 },
  { id: "packed", width: 80, priority: 3 },
  { id: "modified", width: 150, priority: 2 },
];
const ids = (width: number) => fitColumns(columns, width).map((column) => column.id);

test("the least important columns disappear first", () => {
  expect(ids(620)).toEqual(["name", "size", "packed", "modified"]);
  expect(ids(600)).toEqual(["name", "size", "modified"]);
  expect(ids(400)).toEqual(["name", "size"]);
});

test("the name is always there", () => {
  expect(ids(80)).toEqual(["name"]);
});

test("a narrow unimportant column does not take the place of a wide one", () => {
  // 104 pixels are left next to name and size: enough for "packed" only.
  expect(ids(240 + 72 + 24 + 104)).toEqual(["name", "size"]);
});
