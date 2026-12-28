/** Folders as a tree. What is in a folder is read when it is unfolded. */
import type { FolderNode } from "$lib/api/types";
import { parentFolder } from "$lib/paths";

export interface TreeRow extends FolderNode {
  /** 1 for the root. */
  level: number;
  unfolded: boolean;
  /** Its place among the folders next to it, counted from 1. */
  place: number;
  siblings: number;
}

type Read = (folder: string) => Promise<readonly FolderNode[]>;

export class FolderTree {
  /** The folders that are not folded away, from top to bottom. */
  rows: readonly TreeRow[] = $state.raw([]);

  #root: FolderNode;
  #read: Read = async () => [];
  #inside = new Map<string, readonly FolderNode[]>();
  #unfolded = new Set([""]);

  /** `name` is that of the root, whose path is empty. */
  constructor(name: string) {
    this.#root = { path: "", name, more: true };
    this.#arrange();
  }

  /** Reads everything that is unfolded, e.g. after a change of the archive. */
  async show(read: Read): Promise<void> {
    this.#read = read;
    this.#inside = new Map();
    await Promise.all([...this.#unfolded].map((path) => this.#load(path)));
    if (this.#read === read) this.#arrange();
  }

  async unfold(path: string): Promise<void> {
    this.#unfolded.add(path);
    await this.#load(path);
    this.#arrange();
  }

  fold(path: string): void {
    this.#unfolded.delete(path);
    this.#arrange();
  }

  /** Unfolds everything a folder is in, so that it has a row. */
  async reveal(path: string): Promise<void> {
    const around: string[] = [];
    for (let folder = path; folder;) around.push((folder = parentFolder(folder)));
    for (const folder of around) this.#unfolded.add(folder);
    await Promise.all(around.map((folder) => this.#load(folder)));
    this.#arrange();
  }

  async #load(path: string): Promise<void> {
    const read = this.#read;
    if (this.#inside.has(path)) return;
    const folders = await read(path);
    // If the archive has changed since, `show` reads this folder as well.
    if (this.#read === read) this.#inside.set(path, folders);
  }

  #arrange(): void {
    const rows: TreeRow[] = [];
    const add = (folders: readonly FolderNode[], level: number) => {
      folders.forEach((folder, i) => {
        const inside = this.#unfolded.has(folder.path) ? this.#inside.get(folder.path) : undefined;
        const place = { level, place: i + 1, siblings: folders.length };
        rows.push({ ...folder, ...place, unfolded: inside !== undefined });
        if (inside) add(inside, level + 1);
      });
    };
    add([this.#root], 1);
    this.rows = rows;
  }
}
