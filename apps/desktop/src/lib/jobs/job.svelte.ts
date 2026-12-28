/** A running job as the interface sees it. */
import type {
  Answer,
  Backend,
  Job,
  JobEvent,
  JobRequest,
  JobResult,
  Kind,
  Question,
} from "$lib/api/types";
import { asProblem } from "$lib/api/problem";
import { kindOf } from "$lib/kinds";

export type Progress = Extract<JobEvent, { event: "progress" }>;

/** Those that run in this window; there is hardly ever more than one. */
let running: readonly JobState[] = $state.raw([]);

/** One observer per window, including jobs started outside its queue. */
const observers = new WeakMap<Backend, (job: JobState, result: JobResult) => void>();

export function onJobFinished(
  backend: Backend,
  observe: (job: JobState, result: JobResult) => void,
) {
  observers.set(backend, observe);
}

/** The job running in this window, which nobody wants to stop by accident. */
export function currentJob(): JobState | null {
  return running.at(-1) ?? null;
}

export function isBusy(): boolean {
  return running.length > 0;
}

export class JobState {
  progress: Progress | null = $state.raw(null);
  /** What the job wants to know before it goes on. */
  question: Question | null = $state.raw(null);
  /** Wrong passwords so far. */
  refusals = $state(0);
  /** The password the job was given and could go on with. */
  password: string | null = null;
  result: JobResult | null = $state.raw(null);
  paused = $state(false);
  #fraction = $state<number | null>(0);

  #job: Job | null = null;
  #starting: Promise<Job> | null = null;
  #ended: Promise<unknown> = Promise.resolve();
  #questionId = 0;
  #cancelled = false;
  /** The last password, which may be wrong. */
  #given: string | null = null;
  /** Until then, reports are about files that other threads are working on. */
  #answered = false;

  /** The name of the archive, or whatever the job is about. */
  constructor(
    readonly request: JobRequest,
    readonly name: string,
  ) {}

  get running(): boolean {
    return this.result === null;
  }

  /** A late cancellation can arrive after the last write. Do not start another job. */
  get stopping(): boolean {
    return this.#cancelled;
  }

  /** Part that is done, 0 to 1, or null if nobody knows how much there is to do. */
  get done(): number | null {
    return this.#fraction;
  }

  /** Kind of the file being processed. */
  get kind(): Kind {
    return kindOf(this.progress?.current ?? "");
  }

  /**
   * If anything was done, the job is only over after `show`, which brings the
   * window up to date: nobody shall go on with what is not there any more.
   */
  run(backend: Backend, show?: () => Promise<void>): Promise<JobResult> {
    const ended = this.#run(backend, show);
    this.#ended = ended;
    return ended;
  }

  async #run(backend: Backend, show?: () => Promise<void>): Promise<JobResult> {
    let result: JobResult;
    running = [...running, this];
    try {
      this.#starting = backend.start(this.request, (event) => this.#on(event));
      this.#job = await this.#starting;
      // A control message can race the start or end. Even if it is rejected,
      // wait for completion before letting another job write to the same place.
      if (this.#cancelled) await this.#job.cancel().catch(() => {});
      else if (this.paused) await this.#job.pause().catch(() => (this.paused = false));
      result = await this.#job.finished;
    } catch (error) {
      result = { ...NOTHING, outcome: "failed", error: asProblem(error) };
    }
    running = running.filter((job) => job !== this);
    this.question = null;
    if (result.outcome === "done" || result.outcome === "incomplete") {
      if (result.outcome === "done") this.#complete();
      await show?.();
    }
    this.result = result;
    observers.get(backend)?.(this, result);
    return result;
  }

  /** The last report may have come before the last file. */
  #complete(): void {
    const { progress } = this;
    if (progress) {
      const { totalBytes, totalFiles, doneBytes, doneFiles } = progress;
      this.progress = {
        ...progress,
        doneBytes: totalBytes ?? doneBytes,
        doneFiles: totalFiles ?? doneFiles,
      };
    }
    this.#fraction = 1;
  }

  #on(event: JobEvent): void {
    if (event.event === "progress") {
      this.progress = event;
      if (this.#answered) {
        this.question = null;
        this.password = this.#given;
      }
      const { doneBytes, totalBytes, doneFiles, totalFiles } = event;
      const fraction = totalBytes
        ? doneBytes / totalBytes
        : totalFiles
          ? doneFiles / totalFiles
          : null;
      // Totals can be estimates. Keep 100% for a successful result, after the last write.
      this.#fraction =
        fraction === null ? null : Math.max(this.#fraction ?? 0, Math.min(0.999, fraction));
    } else if (event.event === "question") {
      this.question = event.question;
      this.#questionId = event.id;
      this.#answered = false;
      if (event.question.kind === "password" && event.question.retry) this.refusals += 1;
    }
  }

  async answer(answer: Answer): Promise<void> {
    // The event channel can deliver a question before the start reply arrives.
    const id = this.#questionId;
    const job = this.#job ?? (await this.#starting?.catch(() => null));
    if (!job || !this.running || this.#cancelled || id !== this.#questionId) return;
    if (answer.kind === "cancel") this.#cancelled = true;
    // The password stays visible until it is known to be right.
    if (answer.kind === "password") this.#given = answer.password;
    else this.question = null;
    this.#answered = true;
    await job.answer(id, answer);
  }

  async togglePause(): Promise<void> {
    this.paused = !this.paused;
    await (this.paused ? this.#job?.pause() : this.#job?.resume());
  }

  async cancel(): Promise<void> {
    this.#cancelled = true;
    // A finished worker can already be gone. stop() still waits for its result.
    await this.#job?.cancel().catch(() => {});
  }

  /** Cancels the job and waits until nothing of it is going on any more. */
  async stop(): Promise<void> {
    await this.cancel();
    await this.#ended;
  }
}

const NOTHING: JobResult = {
  outcome: "done",
  error: null,
  problems: [],
  files: 0,
  bytes: 0,
  destination: null,
  outputs: [],
  written: [],
  fullyExtracted: false,
  outputSize: null,
  seconds: 0,
  hashes: [],
};
