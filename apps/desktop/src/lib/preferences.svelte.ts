/**
 * Small things all windows remember between sessions, such as whether the
 * preview is open. Real settings are in `Settings` and shared with the command
 * line; losing these here would hardly be noticed.
 */
import type { Algorithm } from "./api/types";

const STORE = "babydeer";
const RECENT_FOLDERS = 4;

interface Stored {
  preview: boolean;
  /** Optional columns of the file list that are shown. */
  columns: string[];
  /** Folders extracted to lately, newest first. */
  folders: string[];
  /** The tree of folders at the left of the file list. */
  tree: boolean;
  /** Width of the pictures in the grid, in pixels. */
  pictures: number;
  /** Kinds of checksums that are calculated. */
  algorithms: readonly Algorithm[];
}

function read(): Stored {
  const standard: Stored = {
    preview: true,
    columns: [],
    folders: [],
    tree: false,
    pictures: 144,
    algorithms: ["sha256"],
  };
  try {
    return { ...standard, ...JSON.parse(localStorage.getItem(STORE) ?? "{}") };
  } catch {
    return standard;
  }
}

class Preferences {
  #stored: Stored = $state.raw(read());

  get preview(): boolean {
    return this.#stored.preview;
  }

  set preview(preview: boolean) {
    this.#save({ preview });
  }

  get columns(): readonly string[] {
    return this.#stored.columns;
  }

  toggleColumn(column: string): void {
    const { columns } = this.#stored;
    this.#save({
      columns: columns.includes(column)
        ? columns.filter((c) => c !== column)
        : [...columns, column],
    });
  }

  get tree(): boolean {
    return this.#stored.tree;
  }

  set tree(tree: boolean) {
    this.#save({ tree });
  }

  get pictures(): number {
    return this.#stored.pictures;
  }

  set pictures(pictures: number) {
    this.#save({ pictures });
  }

  get algorithms(): readonly Algorithm[] {
    return this.#stored.algorithms;
  }

  set algorithms(algorithms: readonly Algorithm[]) {
    this.#save({ algorithms });
  }

  get folders(): readonly string[] {
    return this.#stored.folders;
  }

  rememberFolder(folder: string): void {
    const others = this.#stored.folders.filter((f) => f !== folder);
    this.#save({ folders: [folder, ...others].slice(0, RECENT_FOLDERS) });
  }

  forgetFolders(): void {
    this.#save({ folders: [] });
  }

  #save(change: Partial<Stored>): void {
    this.#stored = { ...this.#stored, ...change };
    try {
      localStorage.setItem(STORE, JSON.stringify(this.#stored));
    } catch {
      // Without storage the choice is still good for this window.
    }
  }
}

export const preferences = new Preferences();
