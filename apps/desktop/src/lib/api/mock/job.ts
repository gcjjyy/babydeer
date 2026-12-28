/** A job that does nothing but behaves like one: it takes time, asks and fails. */
import type { Answer, Job, JobEvent, JobResult, Problem, Question } from "../types";

export type ConflictAction = Extract<Answer, { kind: "conflict" }>["action"];

export interface Step {
  /** Entry or file, as reported in the progress. */
  path: string;
  size: number;
  /** Name of the archive it is read from or written to. */
  archive: string;
  /** Ends with this error code instead of success. */
  problem?: string;
  /** What to ask before this file, and what the answer leads to. */
  conflict?: {
    question: Question & { kind: "conflict" };
    decide?: (action: ConflictAction) => void;
  };
}

export interface Lock {
  expected: string;
  given: string | null;
}

export interface Plan {
  steps: Step[];
  /** The nested archive fixture includes a disguised invoice. */
  review?: { flags: Set<Step>; restrict: boolean };
  /** The progress names the archive, because there are several. */
  several?: boolean;
  /** Archives that need a password, by their names. */
  locks?: Map<string, Lock>;
  /** The whole job fails with this problem at this part of the way. */
  failure?: { at: number; problem: Problem } | undefined;
  /** Puts the changes into effect and says what was created. */
  finish: (done: Step[]) => Partial<JobResult>;
}

export interface Pace {
  /** How much faster than real everything runs. */
  speed: number;
  /** Part of the way at which the job stands still, for screenshots. */
  standstill: number | null;
}

/** Milliseconds between two progress reports. */
const TICK = 80;
const BYTES_PER_SECOND = 310 * 1024 ** 2;

const MESSAGES: Record<string, string> = {
  checksum_mismatch: "CRC-32 is 5b1f09c2, expected e6d3a814",
  truncated_archive: "unexpected end of data after 88080384 of 222298112 bytes",
  permission_denied: "permission denied (os error 13)",
  password_required: "the entries are encrypted and no password was given",
  not_found: "no such file or directory (os error 2)",
};

class Cancelled extends Error {}

let count = 0;

export class MockJob implements Job {
  readonly id = ++count;
  readonly finished: Promise<JobResult>;
  readonly #total: number;
  readonly #speed: number;
  #doneBytes = 0;
  #doneFiles = 0;
  /** Bytes that may still be processed before time has to pass. */
  #budget = 0;
  #reported = 0;
  #paused = false;
  #cancelled = false;
  #questions = 0;
  #reply: ((answer: Answer) => void) | null = null;

  constructor(
    readonly plan: Plan,
    readonly pace: Pace,
    readonly emit: (event: JobEvent) => void,
  ) {
    this.#total = plan.steps.reduce((sum, step) => sum + step.size, 0);
    // No job is over in the blink of an eye, and none is boring.
    this.#speed = Math.max(this.#total / 9, Math.min(this.#total / 0.4, BYTES_PER_SECOND));
    this.finished = this.#run().then((result) => {
      this.emit({ event: "finished", result });
      return result;
    });
  }

  async answer(_question: number, answer: Answer): Promise<void> {
    this.#reply?.(answer);
  }

  async pause(): Promise<void> {
    this.#paused = true;
  }

  async resume(): Promise<void> {
    this.#paused = false;
  }

  async cancel(): Promise<void> {
    this.#cancelled = true;
    this.#reply?.({ kind: "cancel" });
  }

  async #run(): Promise<JobResult> {
    const done: Step[] = [];
    const problems: Problem[] = [];
    const fail = (code: string, path: string) =>
      problems.push({ code, message: MESSAGES[code] ?? "", path });
    const result = (more: Partial<JobResult>): JobResult => ({
      outcome: problems.length > 0 ? "incomplete" : "done",
      error: null,
      problems,
      files: done.length,
      bytes: done.reduce((sum, step) => sum + step.size, 0),
      destination: null,
      outputs: [],
      written: [],
      fullyExtracted: false,
      outputSize: null,
      seconds: this.#doneBytes / this.#speed,
      hashes: [],
      ...more,
    });

    // The job object has to reach its owner before the first question does.
    await sleep(20);
    try {
      let forAll: Answer | null = null;
      const leftOut = new Set<string>();
      const { review } = this.plan;
      let omitted: Set<Step> | undefined;
      if (review) {
        const disguised = (step: Step) => Number(/\.pdf\.exe$/i.test(step.path));
        const flagged = [...review.flags].sort((a, b) => disguised(b) - disguised(a));
        const response = await this.#ask({
          kind: "review",
          archive: flagged[0]!.archive,
          count: flagged.length,
          entries: flagged.slice(0, 3).map((step) => step.path),
          other: flagged.length < this.plan.steps.length,
          restrict: review.restrict,
        });
        if (response.kind !== "review") throw new Cancelled();
        if (response.action === "omit") omitted = review.flags;
      }
      for (const step of this.plan.steps) {
        if (omitted?.has(step)) continue;
        if (leftOut.has(step.archive)) continue;
        if (!(await this.#unlock(step.archive))) {
          leftOut.add(step.archive);
          fail("password_required", step.archive);
          continue;
        }
        const { failure } = this.plan;
        if (failure && this.#doneBytes >= failure.at * this.#total) {
          return result({ outcome: "failed", error: failure.problem });
        }
        if (step.conflict) {
          const answer: Answer = forAll ?? (await this.#ask(step.conflict.question));
          if (answer.kind !== "conflict") throw new Cancelled();
          if (answer.all) forAll = answer;
          step.conflict.decide?.(answer.action);
          if (answer.action === "skip") {
            // An archive that is not made does not need its files either.
            if (step.conflict.decide) leftOut.add(step.archive);
            continue;
          }
        }
        await this.#work(step);
        if (step.problem) fail(step.problem, step.path);
        else done.push(step);
      }
      return result(this.plan.finish(done));
    } catch (error) {
      if (error instanceof Cancelled) return result({ outcome: "cancelled" });
      throw error;
    }
  }

  /** False if this archive is to be left out. */
  async #unlock(archive: string): Promise<boolean> {
    const lock = this.plan.locks?.get(archive);
    while (lock && lock.given !== lock.expected) {
      const answer = await this.#ask({
        kind: "password",
        archive,
        entry: null,
        retry: lock.given !== null,
      });
      if (answer.kind === "skip") return false;
      if (answer.kind !== "password") throw new Cancelled();
      await sleep(120);
      lock.given = answer.password;
    }
    return true;
  }

  #ask(question: Question): Promise<Answer> {
    this.#questions += 1;
    this.emit({ event: "question", id: this.#questions, question });
    return new Promise((resolve) => (this.#reply = resolve));
  }

  /** Lets as much time pass as the work on this file would take. */
  async #work(step: Step): Promise<void> {
    for (let left = step.size; left > 0;) {
      if (this.#budget <= 0) await this.#pass(step);
      const part = Math.min(left, this.#budget);
      left -= part;
      this.#budget -= part;
      this.#doneBytes += part;
      if (this.#doneBytes - this.#reported > this.#total / 300) this.#report(step);
    }
    this.#doneFiles += 1;
  }

  async #pass(step: Step): Promise<void> {
    const { speed, standstill } = this.pace;
    const goal = (standstill ?? 1) * this.#total;
    do {
      this.#report(step);
      await sleep(TICK);
      if (this.#cancelled) throw new Cancelled();
    } while (this.#paused || this.#doneBytes >= goal);
    this.#budget = Math.min((this.#speed * speed * TICK) / 1000, goal - this.#doneBytes);
  }

  #report(step: Step): void {
    this.#reported = this.#doneBytes;
    this.emit({
      event: "progress",
      doneBytes: this.#doneBytes,
      totalBytes: this.#total,
      doneFiles: this.#doneFiles,
      totalFiles: this.plan.steps.length,
      current: step.path,
      archive: this.plan.several ? step.archive : null,
      speed: this.#speed,
      remaining: (this.#total - this.#doneBytes) / this.#speed,
    });
  }
}

export function sleep(milliseconds: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}
