/** Folders and totals of a made-up archive, like the engine reports them. */
import { KINDS, type KindShare, type Row } from "../types";
import { kindOf } from "../../kinds";
import { Slices } from "../../list/slices";
import { parentFolder } from "../../paths";
import { hash, type Entry } from "./entries";

interface Options {
  /** False if everything is compressed as one stream: then files have no packed size. */
  packedSizes: boolean;
  method: string;
  encrypted: boolean;
  /** Turns the stored name into the one to show. */
  decode: (name: string) => string;
}

export class Tree {
  readonly kinds: KindShare[] = KINDS.map((kind) => ({ kind, files: 0, size: 0 }));
  /** All files, with their full paths. */
  readonly files: Row[] = [];
  size = 0;
  packedSize = 0;
  readonly #options: Options;
  readonly #content = new Map<string, Row[]>([["", []]]);
  readonly #folders = new Map<string, Row>();

  /** Takes breaks, so that 200 000 files do not disturb measurements. */
  static async build(entries: readonly Entry[], folders: Iterable<string>, options: Options) {
    const tree = new Tree(options);
    const slices = new Slices();
    for (const folder of folders) tree.#folder(folder);
    for (const entry of entries) {
      tree.#file(entry);
      if (slices.over) await slices.rest();
    }
    return tree;
  }

  private constructor(options: Options) {
    this.#options = options;
  }

  get folderCount(): number {
    return this.#folders.size;
  }

  /** Files and folders directly in a folder. */
  list(folder: string): Row[] | undefined {
    return this.#content.get(folder);
  }

  /** The first folder that has more than a single folder in it. */
  get start(): string {
    let folder = "";
    for (;;) {
      const rows = this.#content.get(folder)!;
      if (rows.length !== 1 || !rows[0]!.folder) return folder;
      folder = rows[0]!.path;
    }
  }

  #file(entry: Entry): void {
    const { packedSizes, method, encrypted, decode } = this.#options;
    const path = decode(entry.path);
    const packedSize = Math.round(entry.size * entry.ratio);
    const row = this.#row(path, {
      kind: kindOf(path),
      size: entry.size,
      packedSize: packedSizes ? packedSize : null,
      modified: new Date(entry.modified).toISOString(),
      method: packedSizes && entry.ratio > 0.99 ? "Store" : method,
      checksum: hash(entry.path).toString(16).padStart(8, "0"),
      encrypted,
      linkTarget: entry.link ?? null,
    });
    this.files.push(row);

    this.size += entry.size;
    this.packedSize += packedSize;
    const share = this.kinds[KINDS.indexOf(row.kind)]!;
    share.files += 1;
    share.size += entry.size;
    for (let above = parentFolder(path); above; above = parentFolder(above)) {
      const folder = this.#folders.get(above)!;
      folder.files! += 1;
      folder.size! += entry.size;
      if (folder.packedSize !== null) folder.packedSize += packedSize;
      if (!folder.modified || row.modified! > folder.modified) folder.modified = row.modified;
    }
  }

  #folder(path: string): void {
    if (this.#content.has(path)) return;
    this.#content.set(path, []);
    const packedSize = this.#options.packedSizes ? 0 : null;
    this.#folders.set(path, this.#row(path, { folder: true, size: 0, packedSize, files: 0 }));
  }

  #row(path: string, more: Partial<Row>): Row {
    const parent = parentFolder(path);
    this.#folder(parent);
    const row: Row = {
      path,
      name: parent ? path.slice(parent.length + 1) : path,
      folder: false,
      kind: "other",
      size: null,
      packedSize: null,
      files: null,
      modified: null,
      method: null,
      checksum: null,
      encrypted: false,
      linkTarget: null,
      comment: null,
      ...more,
    };
    this.#content.get(parent)!.push(row);
    return row;
  }
}
