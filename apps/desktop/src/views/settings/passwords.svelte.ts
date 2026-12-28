/** The saved passwords. Only their names are known here. */
import type { Backend } from "$lib/api/types";

export interface SavedPassword {
  id: string;
  name: string;
}

export type Asking =
  | { kind: "add" }
  | { kind: "rename"; entry: SavedPassword }
  | { kind: "remove"; entry: SavedPassword };

export class Passwords {
  list: SavedPassword[] = $state.raw([]);
  /** What a panel is asking about. */
  asking: Asking | null = $state.raw(null);

  constructor(readonly backend: Backend) {
    void this.#read();
  }

  async #read(): Promise<void> {
    this.list = await this.backend.passwords();
  }

  async add(name: string, password: string): Promise<void> {
    await this.backend.addPassword(name, password);
    await this.#read();
  }

  async rename({ id }: SavedPassword, name: string): Promise<void> {
    await this.backend.renamePassword(id, name);
    await this.#read();
  }

  async remove({ id }: SavedPassword): Promise<void> {
    await this.backend.removePassword(id);
    await this.#read();
  }
}
