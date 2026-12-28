import { beforeEach, describe, expect, test } from "vitest";
import type { FolderNode } from "$lib/api/types";
import { FolderTree } from "./tree.svelte";

const FOLDERS: Record<string, string[]> = {
  "": ["day 1", "day 2"],
  "day 1": ["day 1/beach", "day 1/city"],
  "day 1/beach": ["day 1/beach/raw"],
};

const reading =
  (folders: Record<string, string[]>, log: string[] = []) =>
  async (folder: string): Promise<FolderNode[]> => {
    log.push(folder);
    return (folders[folder] ?? []).map((path) => {
      return { path, name: path.split("/").at(-1)!, more: path in folders };
    });
  };

const names = (tree: FolderTree) =>
  tree.rows.map(({ name, level }) => `${"-".repeat(level - 1)}${name}`);

describe("FolderTree", () => {
  let tree: FolderTree;
  beforeEach(async () => {
    tree = new FolderTree("trip.zip");
    await tree.show(reading(FOLDERS));
  });

  test("shows the archive with the folders in it", () => {
    expect(names(tree)).toEqual(["trip.zip", "-day 1", "-day 2"]);
    expect(tree.rows[2]).toMatchObject({ place: 2, siblings: 2, more: false, unfolded: false });
  });

  test("unfolds and folds; what was unfolded inside comes back", async () => {
    await tree.unfold("day 1");
    await tree.unfold("day 1/beach");
    expect(names(tree)).toEqual(["trip.zip", "-day 1", "--beach", "---raw", "--city", "-day 2"]);
    tree.fold("day 1");
    expect(names(tree)).toEqual(["trip.zip", "-day 1", "-day 2"]);
    await tree.unfold("day 1");
    expect(names(tree)).toContain("---raw");
  });

  test("makes room for a folder that is deep inside", async () => {
    await tree.reveal("day 1/beach/raw");
    expect(names(tree)).toContain("---raw");
  });

  test("reads each folder once", async () => {
    const log: string[] = [];
    await tree.show(reading(FOLDERS, log));
    await tree.reveal("day 1/beach");
    await tree.reveal("day 1/city");
    expect(log).toEqual(["", "day 1"]);
  });

  test("keeps its shape when the archive has changed", async () => {
    await tree.reveal("day 1/beach/raw");
    await tree.show(reading({ ...FOLDERS, "": ["day 1"], "day 1/beach": [] }));
    expect(names(tree)).toEqual(["trip.zip", "-day 1", "--beach", "--city"]);
  });

  test("does not mix up two states of the archive", async () => {
    let answer = (_: FolderNode[]) => {};
    const slow = tree.show(() => new Promise((resolve) => (answer = resolve)));
    await tree.show(reading({ "": ["new"] }));
    answer([{ path: "old", name: "old", more: false }]);
    await slow;
    expect(names(tree)).toEqual(["trip.zip", "-new"]);
  });
});
