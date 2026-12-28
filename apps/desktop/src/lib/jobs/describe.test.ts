import { beforeEach, describe, expect, test } from "vitest";
import type { JobRequest, JobResult, Problem } from "$lib/api/types";
import { setLanguage } from "$lib/i18n/index.svelte";
import { setPlaces } from "$lib/places";
import { describeResult } from "./describe";

beforeEach(() => setLanguage("en"));

const extract: JobRequest = {
  kind: "extract",
  archives: ["/home/mina/photos.zip"],
  entries: null,
  base: null,
  destination: null,
  folder: "smart",
  conflicts: "ask",
  password: null,
  encoding: null,
  openFolder: false,
  trashArchive: false,
};
const test_: JobRequest = { kind: "test", archives: ["/home/mina/photos.zip"], password: null };
const repair: JobRequest = { kind: "repair", archive: "/home/mina/photos.zip" };

const result = (more: Partial<JobResult>): JobResult => ({
  outcome: "done",
  error: null,
  problems: [],
  files: 24,
  bytes: 5 * 1024 ** 2,
  destination: "/home/mina/Downloads",
  outputs: [],
  written: [],
  fullyExtracted: false,
  outputSize: null,
  seconds: 2,
  hashes: [],
  ...more,
});

const problem = (code: string): Problem => ({ code, message: "", path: "a.jpg" });

describe("a job that went well", () => {
  test("says how much and where", () => {
    expect(describeResult(extract, result({}))).toEqual({
      title: "Extracted 24 files to Downloads",
      detail: "5 MB in 2 seconds",
    });
  });

  test("calls folders of the system what the system calls them", async () => {
    setPlaces({ downloads: "/home/mina/Downloads", documents: null, desktop: null });
    await setLanguage("ko");
    expect(describeResult(extract, result({})).title).toContain("‘다운로드’");
  });

  test("says how much smaller an archive is, if it is", () => {
    const create = { kind: "create" } as JobRequest;
    const mb = 1024 ** 2;
    expect(describeResult(create, result({ bytes: 8 * mb, outputSize: 2 * mb })).detail).toBe(
      "2 MB, 75% smaller",
    );
    expect(describeResult(create, result({ bytes: 8 * mb, outputSize: 8 * mb })).detail).toBe(
      "8 MB",
    );
  });
});

describe("a job that went wrong in part", () => {
  const incomplete = (more: Partial<JobResult>) => result({ outcome: "incomplete", ...more });

  test("tells damage from everything else", () => {
    const damaged = [problem("checksum_mismatch"), problem("truncated_archive")];
    expect(describeResult(extract, incomplete({ files: 21, problems: damaged })).title).toBe(
      "21 files extracted, 2 are damaged",
    );
    const mixed = [problem("checksum_mismatch"), problem("permission_denied")];
    expect(describeResult(extract, incomplete({ files: 1, problems: mixed })).title).toBe(
      "1 file extracted, 2 failed",
    );
  });

  test("does not boast with nothing", () => {
    const problems = [problem("corrupt_archive")];
    expect(describeResult(extract, incomplete({ files: 0, problems })).title).toBe(
      "No file could be extracted",
    );
  });

  test("says where the rescued files are", () => {
    const problems = [problem("checksum_mismatch")];
    const outputs = ["/home/mina/photos.repair.zip"];
    expect(describeResult(repair, incomplete({ files: 23, problems, outputs }))).toEqual({
      title: "23 files rescued, 1 is lost",
      detail: "Saved as photos.repair.zip",
    });
    expect(describeResult(test_, incomplete({ problems })).title).toBe("1 file is damaged");
  });
});

test("a job that failed says why and what to do", () => {
  const error = problem("disk_full");
  const { title, detail } = describeResult(extract, result({ outcome: "failed", error }));
  expect(title).toBe("The disk is full");
  expect(detail).toMatch(/^Free some space/);
});

test("a cancelled job mentions what it leaves behind", () => {
  expect(describeResult(extract, result({ outcome: "cancelled", files: 3 }))).toEqual({
    title: "Cancelled",
    detail: "3 files had been extracted before and are still there.",
  });
  expect(describeResult(extract, result({ outcome: "cancelled", files: 0 })).detail).toBeNull();
});
