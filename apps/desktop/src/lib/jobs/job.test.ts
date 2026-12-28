import { expect, test } from "vitest";
import type { Answer, Backend, Job, JobEvent, JobResult } from "$lib/api/types";
import { currentJob, JobState } from "./job.svelte";

/** A job whose events the test sends. */
function begin(show?: () => Promise<void>) {
  let send!: (event: JobEvent) => void;
  let finish!: (result: JobResult) => void;
  const answers: [number, Answer][] = [];
  const job = {
    id: 1,
    finished: new Promise<JobResult>((resolve) => (finish = resolve)),
    answer: async (question: number, answer: Answer) => void answers.push([question, answer]),
  } as Partial<Job>;
  const backend = {
    start: async (_request: unknown, onEvent: typeof send) => {
      send = onEvent;
      return job;
    },
  } as unknown as Backend;
  const state = new JobState({ kind: "test", archives: ["/a.zip"], password: null }, "a.zip");
  const ended = state.run(backend, show);
  return { state, send, finish, ended, answers };
}

const progress: JobEvent = {
  event: "progress",
  doneBytes: 1,
  totalBytes: 2,
  doneFiles: 0,
  totalFiles: 1,
  current: "big.bin",
  archive: null,
  speed: 0,
  remaining: null,
};

test("a question stays while other threads go on", async () => {
  const { state, send, answers } = begin();
  await Promise.resolve();
  const file = { path: "a.txt", size: 1, modified: null };
  send({
    event: "question",
    id: 7,
    question: { kind: "conflict", existing: file, incoming: file },
  });
  send(progress);
  expect(state.question?.kind).toBe("conflict");
  expect(state.done).toBe(0.5);
  await state.answer({ kind: "conflict", action: "skip", all: false });
  expect(answers.map(([id]) => id)).toEqual([7]);
  expect(state.question).toBeNull();
});

test("a password is known to be right when the work goes on", async () => {
  const { state, send } = begin();
  await Promise.resolve();
  const ask = (id: number, retry: boolean) =>
    send({
      event: "question",
      id,
      question: { kind: "password", archive: "a", entry: null, retry },
    });
  ask(1, false);
  await state.answer({ kind: "password", password: "wrong", save: false });
  expect(state.question).not.toBeNull();
  ask(2, true);
  send(progress);
  expect([state.question?.kind, state.refusals, state.password]).toEqual(["password", 1, null]);
  await state.answer({ kind: "password", password: "right", save: false });
  send(progress);
  expect([state.question, state.password]).toEqual([null, "right"]);
});

test("a small job is complete although it never reported anything", async () => {
  const { state, finish, ended } = begin();
  expect(state.done).toBe(0);
  finish({ outcome: "done" } as JobResult);
  await ended;
  expect(state.done).toBe(1);
});

test("a job is over when the window shows what it has done", async () => {
  const seen: unknown[] = [];
  const { state, finish, ended } = begin(async () => {
    await Promise.resolve();
    // Closing the window would do no harm any more.
    seen.push(state.running, currentJob() === state);
  });
  await Promise.resolve();
  finish({ outcome: "done" } as JobResult);
  await ended;
  expect(seen).toEqual([true, false]);
  expect(state.running).toBe(false);
});

test("a job that failed has nothing new to show", async () => {
  let shown = false;
  const { state, finish, ended } = begin(async () => void (shown = true));
  await Promise.resolve();
  finish({ outcome: "failed" } as JobResult);
  await ended;
  expect([shown, state.result?.outcome]).toEqual([false, "failed"]);
});

test("a revised estimate never moves the bar backwards", async () => {
  const { state, send, finish, ended } = begin();
  send(progress);
  send({ ...progress, totalBytes: 3 });
  expect(state.done).toBe(0.5);
  send({ ...progress, doneBytes: 2 });
  expect(state.done).toBeLessThan(1);
  finish({ outcome: "done" } as JobResult);
  await ended;
  expect(state.done).toBe(1);
});

test("progress without totals stays indeterminate until success", async () => {
  const { state, send, finish, ended } = begin();
  send({ ...progress, totalBytes: null, totalFiles: null });
  expect(state.done).toBeNull();
  finish({ outcome: "done" } as JobResult);
  await ended;
  expect(state.done).toBe(1);
});

test("an incomplete job refreshes the view without claiming all files", async () => {
  let shown = false;
  const { state, send, finish, ended } = begin(async () => void (shown = true));
  send({ ...progress, totalBytes: null, doneFiles: 2, totalFiles: 5 });
  finish({ outcome: "incomplete" } as JobResult);
  await ended;
  expect(shown).toBe(true);
  expect(state.done).toBe(0.4);
  expect(state.progress?.doneFiles).toBe(2);
});

test("a question can be answered before the native start call returns its id", async () => {
  const { state, send, answers, finish, ended } = begin();
  send({
    event: "question",
    id: 31,
    question: { kind: "password", archive: "a", entry: null, retry: false },
  });
  const answer = { kind: "password", password: "correct", save: false } as const;
  await state.answer(answer);
  finish({ outcome: "done" } as JobResult);
  await ended;
  expect(answers).toEqual([[31, answer]]);
});
