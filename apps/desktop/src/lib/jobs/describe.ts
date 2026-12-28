/** What a job is doing and what came out of it, in words. */
import type { JobRequest, JobResult, Problem } from "$lib/api/types";
import { advise, headline } from "$lib/api/problem";
import { formatDuration, formatPercent, formatSize } from "$lib/i18n/format";
import { t, type Key } from "$lib/i18n/index.svelte";
import { fileName } from "$lib/paths";
import { placeName } from "$lib/places";

/** For example "Extracting". */
export function describeJob(request: JobRequest): string {
  if (request.kind !== "edit") return t(`jobs.${request.kind}`);
  const { kind } = request.change;
  return t(kind === "add" ? "jobs.add" : kind === "delete" ? "jobs.delete" : "jobs.save");
}

export const actions = {
  extract: "start.extractAll",
  test: "archive.test",
  create: "create.compress",
  convert: "create.convert",
} as const;

/** Waiting jobs and history use action titles, never a running status. */
export function jobLabel(request: JobRequest): Key {
  switch (request.kind) {
    case "edit":
      return (
        {
          add: "archive.add",
          delete: "archive.delete",
          rename: "archive.rename",
          "create-folder": "archive.newFolder",
          comment: "archive.comment",
          password: "archive.changePassword",
          update: "archive.saveEntry",
        } as const
      )[request.change.kind];
    case "hash":
    case "hash-entries":
    case "verify":
      return "hash.title";
    case "copy":
      return "archive.copy";
    case "repair":
      return "archive.repair";
    case "extract":
      return request.entries ? "archive.extractFiles" : actions.extract;
    default:
      return actions[request.kind];
  }
}

export function entryCount(request: JobRequest): number {
  return request.kind === "extract" ? (request.entries?.length ?? 0) : 0;
}

export interface Description {
  /** One line, e.g. "Extracted 24 files to Downloads". */
  title: string;
  /** What else is worth knowing, e.g. how long it took. */
  detail: string | null;
}

export function describeResult(request: JobRequest, result: JobResult): Description {
  if (result.outcome === "cancelled") {
    const some = request.kind === "extract" && result.files > 0;
    const detail = some ? t("jobs.extractedBefore", { count: result.files }) : null;
    return { title: t("jobs.cancelled"), detail };
  }
  if (result.outcome === "incomplete") return describeIncomplete(request, result);
  if (result.error) return { title: headline(result.error), detail: advise(result.error) };
  return { title: titleOf(request, result), detail: detailOf(request, result) };
}

function titleOf(request: JobRequest, result: JobResult): string {
  const { files, destination, outputs, hashes } = result;
  switch (request.kind) {
    case "extract":
      return destination === null
        ? t("jobs.extractedFrom", { count: files, archives: request.archives.length })
        : t("jobs.extracted", { count: files, folder: placeName(destination) });
    case "create":
      return request.each
        ? t("jobs.createdEach", { count: outputs.length })
        : t("jobs.created", { count: files });
    case "test":
      return t("jobs.tested", { count: files });
    case "convert":
      return t("jobs.converted", { count: request.archives.length });
    case "repair":
      return t("jobs.repaired", { count: files });
    case "hash":
    case "hash-entries":
      return t("jobs.hashed", { count: files });
    case "verify":
      return t("jobs.verified", { count: hashes.length });
    case "copy":
      return t("jobs.copied", { count: files });
    case "edit":
      return titleOfEdit(request.change, files);
  }
}

function titleOfEdit(change: (JobRequest & { kind: "edit" })["change"], files: number): string {
  switch (change.kind) {
    case "add":
      return t("jobs.added", { count: files });
    case "delete":
      return t("jobs.deleted", { count: files });
    case "rename":
      return t("jobs.renamed", { name: change.name });
    case "create-folder":
      return t("jobs.folderCreated", { name: fileName(change.path) });
    case "comment":
      return t("jobs.commentSaved");
    case "password":
      return t(change.password === null ? "jobs.passwordRemoved" : "jobs.passwordSaved");
    case "update":
      return change.entries.length === 1
        ? t("jobs.updated", { name: fileName(change.entries[0]!) })
        : t("jobs.updatedMany", { count: change.entries.length });
  }
}

function detailOf(request: JobRequest, result: JobResult): string | null {
  const { bytes, outputs, outputSize, seconds } = result;
  switch (request.kind) {
    case "extract":
    case "test":
      return t("jobs.sizeAndTime", { size: formatSize(bytes), time: formatDuration(seconds) });
    case "create": {
      if (outputSize === null) return null;
      const size = formatSize(outputSize);
      const saved = bytes ? 1 - outputSize / bytes : 0;
      return saved < 0.01 ? size : t("jobs.smaller", { size, percent: formatPercent(saved) });
    }
    case "convert":
    case "repair":
      return outputs.length > 1 ? null : savedAs(outputs);
    case "copy":
      return t("jobs.copiedHint");
    default:
      return null;
  }
}

function savedAs([output]: string[]): string | null {
  return output === undefined ? null : t("jobs.savedAs", { name: fileName(output) });
}

const DAMAGE = ["checksum_mismatch", "corrupt_archive", "truncated_archive"];

export function isDamage(problem: Problem): boolean {
  return DAMAGE.includes(problem.code);
}

function describeIncomplete(request: JobRequest, result: JobResult): Description {
  const { files, problems, outputs } = result;
  const damaged = problems.every(isDamage);
  const count = problems.length;
  /** Such as "21 files extracted, 3 are damaged". */
  const parts = (done: Key, failed: Key) =>
    t("jobs.parts", { done: t(done, { count: files }), failed: t(failed, { count }) });

  switch (request.kind) {
    case "extract": {
      if (files === 0) return { title: t("jobs.noneExtracted"), detail: null };
      const failed = damaged ? "jobs.partDamaged" : "jobs.partFailed";
      return { title: parts("jobs.partExtracted", failed), detail: null };
    }
    case "create":
      return { title: parts("jobs.partCompressed", "jobs.partUnread"), detail: null };
    case "repair":
      return { title: parts("jobs.partRescued", "jobs.partLost"), detail: savedAs(outputs) };
    case "test":
      return {
        title: t(damaged ? "jobs.testDamaged" : "jobs.testFailed", { count }),
        detail: null,
      };
    case "verify":
      return { title: t("jobs.verifyFailed", { count }), detail: null };
    case "convert": {
      const done = t("jobs.partConverted", { count: outputs.length });
      const failed = t("jobs.partUndone", { count });
      return { title: t("jobs.parts", { done, failed }), detail: null };
    }
    case "hash":
    case "hash-entries":
      return { title: parts("jobs.partHashed", "jobs.partUnread"), detail: null };
    case "copy":
      return { title: parts("jobs.partCopied", "jobs.partUndone"), detail: null };
    default:
      return {
        title: headline({ code: "partial_failure", message: "", path: null }),
        detail: null,
      };
  }
}
