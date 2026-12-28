import { expect, test } from "vitest";
import type { Backend, JobEvent, JobRequest, JobResult } from "$lib/api/types";
import { SETTINGS } from "$lib/api/mock/system";
import { JobState } from "./job.svelte";
import { JobQueue } from "./queue.svelte";

const result = (outcome: JobResult["outcome"]): JobResult => ({
  outcome,
  error: null,
  problems: [],
  files: 3,
  bytes: 600,
  destination: null,
  outputs: [],
  written: [],
  fullyExtracted: false,
  outputSize: null,
  seconds: 10,
  hashes: [],
});

function windowJobs(cancel?: () => Promise<void>) {
  let remember = true;
  const runs: {
    request: JobRequest;
    notify: (event: JobEvent) => void;
    end: (result: JobResult) => void;
  }[] = [];
  const backend = {
    start: async (request: JobRequest, notify: (event: JobEvent) => void) => {
      const { promise, resolve } = Promise.withResolvers<JobResult>();
      runs.push({ request, notify, end: resolve });
      return { finished: promise, cancel: cancel ?? (async () => resolve(result("cancelled"))) };
    },
  } as unknown as Backend;
  const queue = new JobQueue(backend, () => remember);
  return {
    queue,
    backend,
    runs,
    forget: () => {
      remember = false;
      queue.clearHistory();
    },
  };
}

test("runs in order, moves waiting jobs and estimates the time for the entire queue", async () => {
  const { queue, runs } = windowJobs();
  queue.add("extract", ["/a.zip", "/b.zip", "/c.zip", "/d.zip"], SETTINGS, {
    kind: "folder",
    path: "/out",
  });
  queue.remove(3);
  const finished = queue.run();
  queue.move(1, -1);
  expect(runs).toHaveLength(1);
  expect(runs[0]?.request).toMatchObject({ archives: ["/a.zip"], destination: "/out" });
  runs[0]!.notify({
    event: "progress",
    doneBytes: 300,
    totalBytes: 600,
    doneFiles: 1,
    totalFiles: 3,
    current: null,
    archive: null,
    speed: 60,
    remaining: 5,
  });
  expect(queue.fraction).toBeCloseTo(1 / 6);
  expect(queue.remaining).toBe(25);
  runs[0]!.end(result("done"));
  await expect.poll(() => runs.length).toBe(2);
  expect(runs[1]?.request).toMatchObject({ archives: ["/c.zip"] });
  runs[1]!.end(result("done"));
  await expect.poll(() => runs.length).toBe(3);
  runs[2]!.end(result("done"));
  expect(await finished).toBe(true);
  expect(queue.fraction).toBe(1);
  expect(queue.stats).toMatchObject({ files: 9, bytes: 1800, seconds: 30, done: 3 });
});

test("continues past a failure but never signals success, and retries only failed jobs", async () => {
  const { queue, runs } = windowJobs();
  queue.add("test", ["/a.zip", "/b.zip"], SETTINGS);
  const finished = queue.run();
  runs[0]!.end(result("failed"));
  await expect.poll(() => runs.length).toBe(2);
  runs[1]!.end(result("done"));
  expect(await finished).toBe(false);
  expect(queue.fraction).toBeLessThan(1);
  expect(queue.stats.failed).toBe(1);
  queue.retry();
  queue.retry();
  expect(queue.waiting.map((item) => item.path)).toEqual(["/a.zip"]);
  const retry = queue.run();
  runs[2]!.end(result("done"));
  expect(await retry).toBe(true);
});

test("cancelling the active job leaves the rest stopped", async () => {
  const { queue, runs } = windowJobs();
  queue.add("test", ["/a.zip", "/b.zip"], SETTINGS);
  const finished = queue.run();
  await queue.active!.stop();
  expect(await finished).toBe(false);
  expect(queue.waiting).toHaveLength(1);
  expect(runs).toHaveLength(1);
});

test("records jobs from other views without retaining a password or a raw request", async () => {
  const { queue, backend, runs, forget } = windowJobs();
  const run = async () => {
    const job = new JobState(
      { kind: "test", archives: ["/private/a.zip"], password: "secret phrase" },
      "a.zip",
    );
    const finished = job.run(backend);
    runs.at(-1)!.end(result("failed"));
    await finished;
  };
  await run();
  expect(queue.history[0]?.name).toBe("a.zip");
  expect(JSON.stringify(queue.history)).not.toMatch(/secret phrase|private/);
  forget();
  await run();
  expect(queue.history).toEqual([]);
});

test("never queues deletion or blind overwrite even when they are defaults elsewhere", () => {
  const { queue } = windowJobs();
  const settings = {
    ...SETTINGS,
    extract: { ...SETTINGS.extract, trashArchive: true, conflicts: "overwrite" as const },
    create: { ...SETTINGS.create, trashSource: true },
  };
  queue.add("extract", ["/a.zip"], settings);
  queue.add("create", ["/a"], settings, settings.create.destination, settings.create);
  expect(queue.waiting[0]?.request).toMatchObject({ trashArchive: false, conflicts: "ask" });
  expect(queue.waiting[1]?.request).toMatchObject({
    options: { trashSource: false },
    conflicts: "ask",
  });
});

test("retries incomplete extractions in the original output folder, only for identified entries", async () => {
  const { queue, runs } = windowJobs();
  queue.add("extract", ["/a.zip", "/b.zip"], SETTINGS);
  const finished = queue.run();
  const incomplete = (path: string) => ({
    ...result("incomplete"),
    destination: "/out/a",
    problems: [{ code: "checksum_mismatch", path, message: "technical" }],
  });
  runs[0]!.end(incomplete("books/b.txt"));
  await expect.poll(() => runs.length).toBe(2);
  runs[1]!.end(incomplete("/b.zip"));
  expect(await finished).toBe(false);
  queue.retry();
  expect(queue.waiting[0]?.request).toMatchObject({
    entries: ["books/b.txt"],
    destination: "/out/a",
    folder: "never",
    conflicts: "ask",
  });
  expect(queue.waiting[1]?.request).toMatchObject({ entries: null });
});

test("a late cancellation stops the batch even when the current job has finished writing", async () => {
  const { queue, runs } = windowJobs(async () => {
    throw new Error("already ended");
  });
  queue.add("extract", ["/a.zip", "/b.zip"], SETTINGS);
  const finished = queue.run();
  await Promise.resolve();
  const stopped = queue.active!.stop();
  runs[0]!.end(result("done"));
  await stopped;
  expect(await finished).toBe(false);
  expect(queue.waiting.map((item) => item.path)).toEqual(["/b.zip"]);
  expect(queue.history.map((item) => item.outcome)).toEqual(["done"]);
  expect(queue.retryCount).toBe(0);
});

test("a rejected start is recorded once and a successful retry clears that request", async () => {
  const { queue, runs, backend } = windowJobs();
  const start = backend.start.bind(backend);
  backend.start = async () => {
    throw { code: "permission_denied", message: "private", path: "/a.zip" };
  };
  queue.add("test", ["/a.zip"], SETTINGS);
  expect(await queue.run()).toBe(false);
  expect(queue.history[0]?.problem).toBe("permission_denied");
  expect(JSON.stringify(queue.history)).not.toContain("private");
  backend.start = start;
  queue.retry();
  const finished = queue.run();
  runs[0]!.end(result("done"));
  expect(await finished).toBe(true);
  expect(queue.retryCount).toBe(0);
  expect(queue.stats).toMatchObject({ done: 1, failed: 1 });
});

test("searches committed files across jobs without keeping request paths or secrets", async () => {
  const { queue, runs, forget } = windowJobs();
  queue.add("extract", ["/private/a.zip", "/private/b.zip"], SETTINGS);
  const finished = queue.run();
  runs[0]!.end({ ...result("done"), files: 1, written: ["/out/Photos/IMG (2).jpg"] });
  await expect.poll(() => runs.length).toBe(2);
  runs[1]!.end({ ...result("incomplete"), files: 1, written: ["/out/보고서.txt"] });
  await finished;
  expect(queue.matching(" imG ").map((item) => item.paths)).toEqual([["/out/Photos/IMG (2).jpg"]]);
  expect(queue.matching("보고서".normalize("NFD"))[0]?.entry.name).toBe("b.zip");
  expect(queue.matching("a.zip")[0]?.entry.name).toBe("a.zip");
  expect(queue.matching("private")).toEqual([]);
  forget();
  expect(queue.matching("img")).toEqual([]);
});

test("keeps a bounded list of recent file names and marks incomplete history", async () => {
  const { queue, runs } = windowJobs();
  queue.add("extract", ["/a.zip"], SETTINGS);
  const finished = queue.run();
  const written = Array.from({ length: 20000 }, (_, i) => `/out/${i}.txt`);
  runs[0]!.end({ ...result("done"), files: written.length, written });
  await finished;
  const paths = queue.matching(".txt").at(0)?.paths;
  expect(paths?.length).toBeGreaterThan(0);
  expect(paths?.length).toBeLessThan(written.length);
  expect(queue.truncated).toBe(true);
  queue.clearHistory();
  expect(queue.truncated).toBe(false);
});
