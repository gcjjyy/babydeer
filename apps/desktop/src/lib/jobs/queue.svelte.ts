/** A window's ordered jobs. Only an explicit Start can begin work. */
import type { Backend, CreateOptions, JobRequest, JobResult, Settings } from "$lib/api/types";
import type { Key } from "$lib/i18n/index.svelte";
import { fileName } from "$lib/paths";
import type { Destination } from "$lib/places";
import { optionsOf } from "../../views/create/options";
import { actions, entryCount, jobLabel } from "./describe";
import { isBusy, JobState, onJobFinished } from "./job.svelte";
import { extractAll } from "./requests";

export type Operation = keyof typeof actions;

interface Waiting {
  path: string;
  request: Extract<JobRequest, { kind: Operation }>;
}

/** In memory only. Never keep job handles, passwords, requests or raw errors. */
interface History {
  name: string;
  action: Key;
  count: number;
  ended: string;
  outcome: JobResult["outcome"];
  problem: string | null;
  output: string | null;
  /** Paths actually written by an extraction, including renamed files. */
  written: readonly string[];
  truncated: boolean;
  files: number;
  bytes: number;
  seconds: number;
}

const HISTORY_LIMIT = 100;
const PATH_LIMIT = 10_000;
const TEXT_LIMIT = 1024 * 1024;

/** Recent paths take precedence. Keep the job summaries even after their lists expire. */
function bounded(items: readonly History[]): History[] {
  let room = PATH_LIMIT;
  let characters = TEXT_LIMIT;
  return items.slice(0, HISTORY_LIMIT).map((item) => {
    let kept = 0;
    for (const path of item.written) {
      if (!room || characters < path.length) break;
      room--;
      characters -= path.length;
      kept++;
    }
    if (kept === item.written.length) return item;
    return { ...item, written: item.written.slice(0, kept), truncated: true };
  });
}

function normalized(text: string) {
  return text.normalize("NFC").toLowerCase().replaceAll("\\", "/");
}

/** One item per source so a retry never repeats successful jobs. The queue
 * keeps originals, asks before replacing a file and asks for passwords at run time. */
function prepare(
  kind: Operation,
  path: string,
  settings: Settings,
  target: Destination,
  options: CreateOptions,
): Waiting["request"] {
  const destination = target.kind === "folder" ? target.path : null;
  switch (kind) {
    case "test":
      return { kind, archives: [path], password: null };
    case "extract":
      return { ...extractAll(settings, [path], target), conflicts: "ask", trashArchive: false };
    case "create":
      return {
        kind,
        inputs: [path],
        output: destination,
        each: true,
        options,
        password: null,
        savedPassword: null,
        comment: null,
        exclude: settings.create.exclude,
        selfExtracting: null,
        conflicts: "ask",
      };
    case "convert":
      return {
        kind,
        archives: [path],
        destination,
        options,
        password: null,
        newPassword: { kind: "keep" },
        conflicts: "ask",
      };
  }
}

/** Single-archive extractions report entry names. Stay in the same output
 * folder on retry. Whole-archive failures can name a disk path instead. */
function forRetry(item: Waiting, result: JobResult): Waiting {
  const { request } = item;
  if (
    request.kind !== "extract" ||
    result.outcome !== "incomplete" ||
    !result.destination ||
    result.problems.length === 0 ||
    result.files === 0
  )
    return item;

  const entries: string[] = [];
  for (const { path } of result.problems) {
    if (
      !path ||
      path === item.path ||
      /^[a-z]:/i.test(path) ||
      path.includes("\\") ||
      path.split("/").some((part) => part === "" || part === "." || part === "..")
    )
      return item;
    entries.push(path);
  }
  return {
    path: item.path,
    request: { ...request, entries, folder: "never", destination: result.destination },
  };
}

export class JobQueue {
  active: JobState | null = $state.raw(null);
  waiting: readonly Waiting[] = $state.raw([]);
  history: readonly History[] = $state.raw([]);
  #failed: readonly Waiting[] = $state.raw([]);
  #finished = $state(0);
  #success = $state(0);
  #seconds = $state(0);
  cancelled = $state(false);

  constructor(
    readonly backend: Backend,
    readonly remember: () => boolean,
  ) {
    onJobFinished(backend, (job, result) => {
      if (!this.remember()) return;
      const { outcome, files, bytes, seconds } = result;
      const written = job.request.kind === "extract" ? result.written : [];
      const entry: History = {
        name: job.name,
        action: jobLabel(job.request),
        count: entryCount(job.request),
        ended: new Date().toISOString(),
        outcome,
        files,
        bytes,
        seconds,
        problem: result.problems[0]?.code ?? result.error?.code ?? null,
        output: result.outputs[0] ?? null,
        written,
        truncated: written.length > 0 && written.length < files,
      };
      this.history = bounded([entry, ...this.history]);
    });
  }

  readonly truncated = $derived(this.history.some((entry) => entry.truncated));

  matching(query: string) {
    const text = normalized(query.trim());
    return this.history.flatMap((entry) => {
      if (!text) return [{ entry, paths: entry.written }];
      const paths = entry.written.filter((path) => normalized(path).includes(text));
      if (paths.length) return [{ entry, paths }];
      if (normalized(entry.name).includes(text)) return [{ entry, paths: entry.written }];
      return [];
    });
  }

  readonly stats = $derived.by(() => {
    const totals = { done: 0, failed: 0, files: 0, bytes: 0, seconds: 0 };
    for (const item of this.history) {
      if (item.outcome === "done") totals.done++;
      else if (item.outcome !== "cancelled") totals.failed++;
      totals.files += item.files;
      totals.bytes += item.bytes;
      totals.seconds += item.seconds;
    }
    return totals;
  });

  get retryCount() {
    return this.#failed.length;
  }
  get finished() {
    return this.#finished;
  }
  get total() {
    return this.#finished + (this.active ? 1 : 0) + this.waiting.length;
  }
  get failed() {
    return this.#finished - this.#success - Number(this.cancelled);
  }
  get stopped() {
    return this.#success < this.#finished;
  }

  /** By job, because input sizes say little about the work of unpacking them. */
  get fraction(): number {
    return this.total ? (this.#success + (this.active?.done ?? 0)) / this.total : 0;
  }

  /** Estimate later jobs from the average duration of completed ones. Before
   * the first result use the backend's estimate and fraction of the current job. */
  get remaining(): number | null {
    const job = this.active;
    if (!job || job.paused || job.question) return null;
    const left = job.progress?.remaining;
    const mean = this.#success ? this.#seconds / this.#success : null;
    if (left == null)
      return mean === null ? null : mean * (this.waiting.length + 1 - (job.done ?? 0));
    if (!this.waiting.length) return left;
    const typical = mean ?? (job.done && job.done < 1 && left ? left / (1 - job.done) : null);
    return typical === null ? null : left + this.waiting.length * typical;
  }

  add(
    kind: Operation,
    paths: string[],
    settings: Settings,
    target = settings.extract.destination,
    options = optionsOf(settings.create),
  ) {
    if (!paths.length) return;
    const safe = { ...options, trashSource: false };
    const items = paths.map((path) => ({
      path,
      request: prepare(kind, path, settings, target, safe),
    }));
    this.#append(items);
  }

  #append(items: readonly Waiting[]) {
    if (!this.active) this.#reset();
    this.waiting = [...this.waiting, ...items];
  }

  move(index: number, step: -1 | 1) {
    const to = index + step;
    const item = this.waiting[index];
    if (!item || !this.waiting[to]) return;
    const next = [...this.waiting];
    next.splice(index, 1);
    next.splice(to, 0, item);
    this.waiting = next;
  }

  remove(index: number) {
    this.waiting = this.waiting.filter((_, i) => index !== i);
  }

  retry() {
    if (!this.#failed.length) return;
    this.#append(this.#failed);
    this.#failed = [];
  }

  clearHistory() {
    this.history = [];
    this.#failed = [];
    if (!this.active) this.#reset();
  }

  #reset() {
    this.cancelled = false;
    this.#success = 0;
    this.#finished = 0;
    this.#seconds = 0;
  }

  /** True only after the entire batch succeeded, including items added on the way. */
  async run(): Promise<boolean> {
    if (this.active || isBusy() || !this.waiting.length) return false;
    this.#reset();
    while (this.waiting.length) {
      const [next, ...rest] = this.waiting;
      if (!next) break;
      this.waiting = rest;
      const job = new JobState(next.request, fileName(next.path));
      this.active = job;
      const result = await job.run(this.backend);
      this.active = null;
      this.#finished++;
      if (result.outcome === "done") {
        this.#success++;
        this.#seconds += result.seconds;
      } else if (result.outcome !== "cancelled") {
        this.#failed = [...this.#failed, forRetry(next, result)];
      }
      if (job.stopping || result.outcome === "cancelled") {
        this.cancelled = result.outcome === "cancelled";
        return false;
      }
    }
    return !this.stopped;
  }
}
