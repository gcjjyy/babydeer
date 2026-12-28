/** Sorting the file list by any of its columns. */
import { KINDS, type Row } from "$lib/api/types";
import { rankNames, sortIndices } from "$lib/list/sort";
import { parentFolder } from "$lib/paths";

export type Column =
  "name" | "folder" | "size" | "packedSize" | "modified" | "kind" | "method" | "checksum";

export interface Sort {
  column: Column;
  descending: boolean;
}

/** The possible orders of the same rows. */
export class RowOrder {
  #names: Uint32Array | null = null;

  constructor(readonly rows: readonly Row[]) {}

  /**
   * Indices of the rows in the wanted order. Folders are always on top, and
   * rows with equal values are sorted by name.
   */
  async by({ column, descending }: Sort, language: string, signal?: AbortSignal) {
    const { rows } = this;
    this.#names ??= await rankNames(
      rows.map((row) => row.name),
      language,
      signal,
    );
    const names = this.#names;
    const values = column === "name" ? names : await sortValues(rows, column, language, signal);
    const direction = descending ? -1 : 1;
    return sortIndices(
      rows.length,
      (a, b) =>
        Number(rows[b]!.folder) - Number(rows[a]!.folder) ||
        (values[a]! - values[b]!) * direction ||
        names[a]! - names[b]!,
      signal,
    );
  }
}

/** A number for each row that sorts like the column. Unknown values come first. */
function sortValues(
  rows: readonly Row[],
  column: Exclude<Column, "name">,
  language: string,
  signal?: AbortSignal,
): ArrayLike<number> | Promise<ArrayLike<number>> {
  switch (column) {
    case "size":
    case "packedSize":
      return Float64Array.from(rows, (row) => row[column] ?? -1);
    case "modified":
      return Float64Array.from(rows, (row) =>
        row.modified ? Date.parse(row.modified) : -Infinity,
      );
    case "kind":
      return Float64Array.from(rows, (row) => KINDS.indexOf(row.kind));
    case "folder":
      return rankEqual(
        rows.map((row) => parentFolder(row.path)),
        language,
        signal,
      );
    case "method":
    case "checksum":
      return rankEqual(
        rows.map((row) => row[column] ?? ""),
        language,
        signal,
      );
  }
}

/** Like `rankNames`, but equal texts get the same rank. */
async function rankEqual(texts: string[], language: string, signal?: AbortSignal) {
  const distinct = [...new Set(texts)];
  const ranks = await rankNames(distinct, language, signal);
  const rankOf = new Map(distinct.map((text, i) => [text, ranks[i]!]));
  return Float64Array.from(texts, (text) => rankOf.get(text)!);
}
