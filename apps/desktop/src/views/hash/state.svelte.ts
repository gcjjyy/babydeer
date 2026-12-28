/** Checksums of files or entries: calculated, compared with a pasted one, or checked. */
import type { Algorithm, Checksum, JobRequest, JobResult, Problem } from "$lib/api/types";
import type { App } from "$lib/app.svelte";
import { parseChecksum, writeChecksums, type Pasted } from "$lib/checksums";
import { t } from "$lib/i18n/index.svelte";
import { JobRunner } from "$lib/jobs/runner.svelte";
import { ListModel } from "$lib/list/model.svelte";
import { fileName } from "$lib/paths";
import { preferences } from "$lib/preferences.svelte";
import type { ArchiveState } from "../archive/state.svelte";

/** Files on the disk, or entries of an open archive; null stands for all of them. */
export type HashSource = { files: string[] } | { archive: ArchiveState; entries: string[] | null };

export interface HashRow {
  path: string;
  name: string;
  values: Partial<Record<Algorithm, string | null>>;
  /** Only if a list of checksums is being checked. */
  verdict: "unchanged" | "different" | "missing" | "unreadable" | null;
}

export class HashState {
  readonly list = new ListModel<HashRow>();
  readonly runner: JobRunner;
  /** Lists of checksums are being checked instead of calculating new ones. */
  verifying = $state(false);
  algorithms: readonly Algorithm[] = $state.raw(preferences.algorithms);
  /** What was pasted for comparing. */
  query = $state("");

  #source: HashSource = $state.raw({ files: [] });
  #lists: string[] = [];
  /** Calculated already for the current source. */
  #known = new Set<Algorithm>();

  constructor(readonly app: App) {
    this.runner = new JobRunner(app.backend);
  }

  get title(): string {
    const source = this.#source;
    if ("files" in source) return t("hash.title");
    return t("hash.titleOf", { name: source.archive.name });
  }

  get empty(): boolean {
    return "files" in this.#source && this.#source.files.length === 0;
  }

  async show(source: HashSource): Promise<void> {
    if (this.runner.running) return;
    this.#source = source;
    this.#known.clear();
    this.list.show([]);
    this.#lists = [];
    if ("files" in source && source.files.length > 0) {
      const infos = await this.app.backend.inspect(source.files);
      this.#lists = infos.filter((info) => info.checksums).map((info) => info.path);
    }
    this.verifying = this.#lists.length > 0;
    await (this.verifying ? this.#verify() : this.#calculate());
  }

  async #verify(): Promise<void> {
    const [first = ""] = this.#lists;
    const result = await this.#run({ kind: "verify", lists: this.#lists }, fileName(first));
    if (!result) return;
    const rows = result.hashes.map((hash) => ({
      ...rowOf(hash.path),
      values: { [hash.algorithm]: hash.value },
      verdict: verdictOn(hash, result.problems),
    }));
    // Whatever is wrong comes first.
    const right = (row: HashRow) => Number(row.verdict === "unchanged");
    this.list.show(rows.sort((a, b) => right(a) - right(b)));
  }

  /** Calculates what is wanted but not known yet, until nothing is missing. */
  async #calculate(): Promise<void> {
    for (;;) {
      const missing = this.algorithms.filter((algorithm) => !this.#known.has(algorithm));
      if (missing.length === 0 || this.empty) return;
      const source = this.#source;
      const name = "files" in source ? fileName(source.files[0]!) : source.archive.name;
      const result = await this.#run(
        "files" in source
          ? { kind: "hash", files: source.files, algorithms: missing }
          : {
              kind: "hash-entries",
              archive: source.archive.archive!.id,
              entries: source.entries,
              algorithms: missing,
            },
        name,
      );
      if (!result || !["done", "incomplete"].includes(result.outcome)) return;
      for (const algorithm of missing) this.#known.add(algorithm);
      this.#merge(result.hashes);
      this.compare(this.query);
    }
  }

  #merge(hashes: readonly Checksum[]): void {
    const rows = new Map(this.list.items.map((row) => [row.path, { ...row }]));
    for (const { path, algorithm, value } of hashes) {
      const row = rows.get(path) ?? rowOf(path);
      row.values = { ...row.values, [algorithm]: value };
      rows.set(path, row);
    }
    this.list.show([...rows.values()], undefined, { stay: true });
  }

  #run(request: JobRequest, name: string): Promise<JobResult | null> {
    return this.runner.run(request, name);
  }

  toggle(algorithm: Algorithm): void {
    const on = this.algorithms.includes(algorithm);
    // Without any there would be nothing to see.
    if (on && this.algorithms.length === 1) return;
    this.#want(
      on ? this.algorithms.filter((a) => a !== algorithm) : [...this.algorithms, algorithm],
    );
    preferences.algorithms = this.algorithms;
  }

  #want(algorithms: readonly Algorithm[]): void {
    this.algorithms = algorithms;
    if (!this.runner.running && !this.verifying) void this.#calculate();
  }

  // Comparing

  readonly pasted: Pasted | null = $derived(parseChecksum(this.query));

  /** Looks for what was pasted, also among kinds of checksums that are not shown yet. */
  compare(query: string): void {
    this.query = query;
    const { pasted } = this;
    if (!pasted || this.match) return;
    const [usual] = pasted.algorithms;
    const missing = pasted.algorithms.filter((a) => !this.algorithms.includes(a));
    // The rare ones with the same length are only worth trying if the usual one does not fit.
    const next = missing.filter((algorithm) => algorithm === usual);
    if (missing.length > 0) {
      this.#want([...this.algorithms, ...(next.length > 0 ? next : missing)]);
    }
  }

  matches(row: HashRow): boolean {
    const { pasted } = this;
    return (
      pasted !== null &&
      pasted.algorithms.some((algorithm) => row.values[algorithm]?.toLowerCase() === pasted.value)
    );
  }

  /** The first file with the pasted checksum. */
  readonly match: HashRow | null = $derived.by(
    () => (this.pasted && this.list.items.find((row) => this.matches(row))) ?? null,
  );

  // Copying

  async copy(row: HashRow, algorithm: Algorithm): Promise<void> {
    const value = row.values[algorithm];
    if (value) await this.app.backend.copyText(value);
  }

  async copyAll(): Promise<void> {
    await this.app.backend.copyText(writeChecksums(this.list.items, this.algorithms));
  }
}

function rowOf(path: string): HashRow {
  return { path, name: fileName(path), values: {}, verdict: null };
}

function verdictOn(
  { path, value, expected }: Checksum,
  problems: readonly Problem[],
): HashRow["verdict"] {
  if (value !== null) return value === expected ? "unchanged" : "different";
  const missing = problems.some((p) => p.path === path && p.code === "not_found");
  return missing ? "missing" : "unreadable";
}
