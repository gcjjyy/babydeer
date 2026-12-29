/** What a job of the made-up computer does, asks and leaves behind. */
import { fileName, parentFolder, stem, visiblePath } from "../../paths";
import type { Checksum, JobRequest, JobResult, Problem } from "../types";
import type { MockArchive } from "./archives";
import { checksum, type Computer, type Stored } from "./computer";
import { KB, MB, ratioOf, type Entry } from "./entries";
import type { ConflictAction, Lock, Plan, Step } from "./job";
import { FORMATS } from "./system";

/** Which failures were asked for in the address, e.g. `fail=read`. */
export type Failures = ReadonlySet<string>;

type Request<K extends JobRequest["kind"]> = Extract<JobRequest, { kind: K }>;

/** `opened` finds the archive with an id. */
export function plan(
  computer: Computer,
  opened: (id: number) => Stored,
  request: JobRequest,
  fail: Failures,
): Plan {
  const planned = planFor(computer, opened, request, fail);
  const target = "destination" in request ? request.destination : null;
  const error = { code: "disk_full", message: "no space left on device", path: target };
  return fail.has("job") ? { ...planned, failure: { at: 0.6, problem: error } } : planned;
}

function planFor(
  computer: Computer,
  opened: (id: number) => Stored,
  request: JobRequest,
  fail: Failures,
): Plan {
  switch (request.kind) {
    case "extract":
      return planExtraction(computer, request);
    case "create":
      return planCreation(computer, request, fail);
    case "edit":
      return planEdit(computer, opened(request.archive), request.change);
    case "test":
      return { ...reading(computer, request.archives, request.password), finish: () => ({}) };
    case "convert":
      return planConversion(computer, request);
    case "repair": {
      const plan = reading(computer, [request.archive], null);
      const name = `${stem(fileName(request.archive))}.repair.zip`;
      const output = computer.join(parentFolder(request.archive), name);
      return { ...plan, finish: () => ({ outputs: [output] }) };
    }
    case "hash":
      return planHashes(
        request.files.flatMap((path) => computer.contents(path, "")),
        request.algorithms,
        fail,
      );
    case "hash-entries": {
      const stored = opened(request.archive);
      return planHashes(steps(stored, request.entries), request.algorithms, fail);
    }
    case "verify":
      return planVerification(request.lists, fail);
    case "copy":
      return { steps: steps(opened(request.archive), request.entries), finish: () => ({}) };
  }
}

const within = (path: string, parent: string) => path === parent || path.startsWith(`${parent}/`);

function steps(stored: Stored, entries: string[] | null = null): Step[] {
  return stored.entries
    .filter(({ path }) => !entries || entries.some((entry) => within(path, entry)))
    .map(({ path, size, damaged }) => ({
      path,
      size,
      archive: stored.name,
      ...(damaged && { problem: damaged }),
    }));
}

function reading(computer: Computer, paths: string[], given: string | null) {
  const stored = paths.map((path) => computer.disk.get(path)!);
  const locks = new Map<string, Lock>();
  for (const { name, password } of stored) {
    if (password !== undefined) locks.set(name, { expected: password, given });
  }
  return { steps: stored.flatMap((archive) => steps(archive)), several: paths.length > 1, locks };
}

function planExtraction(computer: Computer, request: Request<"extract">): Plan {
  const base = request.base ? `${request.base}/` : "";
  const relative = ({ path }: Step) => (path.startsWith(base) ? path.slice(base.length) : path);

  const parts = request.archives.map((path) => {
    const stored = computer.disk.get(path)!;
    const files = steps(stored, request.entries);
    const roots = new Set(files.map((step) => relative(step).split("/")[0]!));
    const outside = path.slice(
      0,
      path.length - [...insideOf(stored), stored.name].join("/").length,
    );
    const around = request.destination ?? outside.slice(0, -1);
    const wrap = request.folder === "always" || (request.folder === "smart" && roots.size > 1);
    const target = wrap ? computer.freeFolder(computer.join(around, stem(fileName(path)))) : around;

    for (const step of files) {
      const existing = computer.files.get(computer.join(target, relative(step)));
      if (!existing || request.conflicts !== "ask") continue;
      const { modified } = stored.entries.find((entry) => entry.path === step.path)!;
      step.conflict = {
        question: {
          kind: "conflict",
          existing: { path: computer.join(target, relative(step)), ...existing },
          incoming: {
            path: step.path,
            size: step.size,
            modified: new Date(modified).toISOString(),
          },
        },
      };
    }
    return { files, target, wrap, roots, name: stored.name, around };
  });

  // Exercise the review panel in the nested archive with the disguised invoice.
  const stepsToRead = parts.flatMap(({ files }) => files);
  const flags = new Set(
    stepsToRead.filter(({ path }) => /\.pdf\.exe$/i.test(path) || visiblePath(path) !== path),
  );
  const review = parts.length === 1 && flags.size > 0;
  return {
    ...reading(computer, request.archives, request.password),
    steps: stepsToRead,
    ...(review && { review: { flags, restrict: computer.platform === "windows" } }),
    finish: (done) => {
      const names = new Set(done.map((step) => step.archive));
      const written = parts.filter(({ name }) => names.has(name));
      const paths: string[] = [];
      for (const { target, wrap, name } of written) {
        if (wrap) computer.files.set(target, { size: null, modified: null });
        for (const step of done.filter((step) => step.archive === name).slice(0, 1000)) {
          const file = { size: step.size, modified: new Date().toISOString() };
          const path = computer.join(target, relative(step));
          computer.files.set(path, file);
          paths.push(path);
        }
      }
      const places = new Set(written.map(({ target, around }) => (parts[1] ? around : target)));
      return {
        destination: places.size === 1 ? [...places][0]! : null,
        written: paths,
        fullyExtracted: done.length > 0 && done.length === stepsToRead.length,
        outputs: written.flatMap(({ target, wrap, roots }) =>
          wrap ? [target] : [...roots].map((root) => computer.join(target, root)),
        ),
      };
    },
  };
}

function insideOf({ definition }: Stored): string[] {
  return definition.inside ?? [];
}

/** Asks what to do if the archive to be made exists already. */
function askBefore(computer: Computer, files: Step[], output: Output, asks: boolean): void {
  const [first] = files;
  if (!first || !asks || !computer.exists(output.path)) return;
  const size = computer.disk.has(output.path) ? computer.describe(output.path).size : null;
  first.conflict = {
    question: {
      kind: "conflict",
      existing: { path: output.path, size, modified: "2026-07-14T18:20:00Z" },
      incoming: { path: output.path, size: null, modified: null },
    },
    decide: (action: ConflictAction) => {
      if (action === "rename") output.path = computer.freeFile(output.path);
    },
  };
}

interface Output {
  path: string;
}

function planCreation(computer: Computer, request: Request<"create">, fail: Failures): Plan {
  const { options, each, inputs } = request;
  const extension = request.selfExtracting ? "exe" : extensionOf(options.format);
  const groups = each ? inputs.map((input) => [input]) : [inputs];
  const parts = groups.map((group) => {
    const [first = ""] = group;
    const folder = each && request.output ? request.output : parentFolder(first);
    const name = each ? `${stem(fileName(first))}.${extension}` : fileName(folder);
    const whole = !each && request.output;
    const output: Output = { path: whole || computer.join(folder, name) };
    const files = group.flatMap((input) => computer.contents(input, fileName(output.path)));
    askBefore(computer, files, output, request.conflicts === "ask");
    return { files, output };
  });
  const all = parts.flatMap(({ files }) => files);
  if (fail.has("read") && all[1]) all[1].problem = "permission_denied";

  return {
    steps: all,
    several: each,
    finish: (done) => {
      let outputSize = 0;
      const written = parts.filter(({ files }) => files.some((step) => done.includes(step)));
      for (const { files, output } of written) {
        const entries = files
          .filter((step) => done.includes(step))
          .map((step) => made(fileName(step.path), step.size));
        const stored = store(computer, output.path, options.format, entries);
        stored.password = request.password ?? undefined;
        stored.hidesNames = !!stored.password && options.encryptNames;
        stored.comment = request.comment;
        outputSize += entries.reduce((sum, entry) => sum + entry.size * entry.ratio, 0);
      }
      const outputs = written.map(({ output }) => output.path);
      return { outputs, outputSize: Math.round(outputSize) };
    },
  };
}

function planConversion(computer: Computer, request: Request<"convert">): Plan {
  const { options, destination, archives } = request;
  const parts = archives.map((path) => {
    const name = `${stem(fileName(path))}.${extensionOf(options.format)}`;
    const output = { path: computer.join(destination ?? parentFolder(path), name) };
    const files = steps(computer.disk.get(path)!);
    askBefore(computer, files, output, request.conflicts === "ask");
    return { path, files, output };
  });
  return {
    ...reading(computer, archives, request.password),
    steps: parts.flatMap(({ files }) => files),
    finish: (done) => {
      let outputSize = 0;
      const written = parts.filter(({ files }) => files.some((step) => done.includes(step)));
      for (const { path, output } of written) {
        const { entries, password } = computer.disk.get(path)!;
        const stored = store(computer, output.path, options.format, entries);
        const { newPassword } = request;
        if (newPassword.kind === "keep") stored.password = password;
        if (newPassword.kind === "set") stored.password = newPassword.password;
        stored.hidesNames = !!stored.password && options.encryptNames;
        outputSize += entries.reduce((sum, entry) => sum + entry.size * entry.ratio, 0);
      }
      const outputs = written.map(({ output }) => output.path);
      return { outputs, outputSize: Math.round(outputSize) };
    },
  };
}

function extensionOf(format: string): string {
  return FORMATS.find(({ id }) => id === format)?.extensions[0] ?? format;
}

function store(computer: Computer, path: string, format: string, entries: Entry[]): Stored {
  const { name: formatName = "", write } = FORMATS.find(({ id }) => id === format)!;
  const definition: MockArchive = {
    name: fileName(path),
    folder: "documents",
    format,
    formatName,
    methods: [write?.methods[0]?.name ?? "Deflate"],
    entries: () => entries,
  };
  return computer.add(path, definition);
}

function made(path: string, size: number): Entry {
  return { path, size, modified: Date.now(), ratio: ratioOf(path) };
}

function planEdit(computer: Computer, stored: Stored, change: Request<"edit">["change"]): Plan {
  const added = change.kind === "add" ? change.files : [];
  return {
    steps: added.length
      ? added.flatMap((path) => computer.contents(path, stored.name))
      : steps(stored).slice(0, change.kind === "password" ? undefined : 200),
    finish: () => {
      switch (change.kind) {
        case "add": {
          const prefix = change.folder ? `${change.folder}/` : "";
          const files = change.files.map((path) => made(prefix + fileName(path), 9 * MB));
          const names = new Set(files.map((entry) => entry.path));
          stored.entries = [...stored.entries.filter((e) => !names.has(e.path)), ...files];
          return { files: files.length };
        }
        case "delete": {
          const gone = (path: string) => change.entries.some((entry) => within(path, entry));
          const before = stored.entries.length;
          stored.entries = stored.entries.filter((entry) => !gone(entry.path));
          stored.folders = new Set([...stored.folders].filter((folder) => !gone(folder)));
          return { files: before - stored.entries.length };
        }
        case "rename": {
          const parent = parentFolder(change.entry);
          const name = parent ? `${parent}/${change.name}` : change.name;
          const rename = (path: string) =>
            within(path, change.entry) ? name + path.slice(change.entry.length) : path;
          stored.entries = stored.entries.map((e) => ({ ...e, path: rename(e.path) }));
          stored.folders = new Set([...stored.folders].map(rename));
          return { files: 1 };
        }
        case "create-folder":
          stored.folders.add(change.path);
          return { files: 0 };
        case "comment":
          stored.comment = change.text;
          return { files: 0 };
        case "password":
          stored.password = change.password ?? undefined;
          stored.hidesNames = change.password !== null && change.encryptNames;
          return { files: stored.entries.length };
        case "update":
          return { files: change.entries.length };
      }
    },
  };
}

function planHashes(steps: Step[], algorithms: Request<"hash">["algorithms"], fail: Failures) {
  if (fail.has("read") && steps[1]) steps[1].problem = "permission_denied";
  return {
    steps,
    finish: (done: Step[]): Partial<JobResult> => ({
      hashes: steps.flatMap((step) =>
        algorithms.map((algorithm) => ({
          path: step.path,
          algorithm,
          value: done.includes(step) ? checksum(step.path, algorithm) : null,
          expected: null,
        })),
      ),
    }),
  };
}

/** Checksums of a release, all of them right unless `fail=verify`. */
function planVerification(lists: string[], fail: Failures): Plan {
  const folder = parentFolder(lists[0] ?? "");
  const separator = folder.includes("\\") ? "\\" : "/";
  const names = [
    ["paperboat-3.8.1.tar.gz", 21 * MB],
    ["paperboat-3.8.1-linux-x64.tar.xz", 34 * MB],
    ["paperboat-3.8.1-macos.dmg", 41 * MB],
    ["paperboat-3.8.1-setup.exe", 38 * MB],
    ["paperboat-3.8.1-manual.pdf", 6 * MB],
    ["CHANGELOG.md", 94 * KB],
  ] as const;
  const problems: Record<number, string> = fail.has("verify")
    ? { 2: "checksum_mismatch", 4: "not_found" }
    : {};
  const steps = names.map(([name, size], i): Step => {
    const problem = problems[i];
    return { path: folder + separator + name, size, archive: "", ...(problem && { problem }) };
  });
  return {
    steps,
    finish: () => ({
      hashes: steps.map(({ path, problem }): Checksum => {
        const value = checksum(path, "sha256");
        const wrong = problem === "checksum_mismatch";
        return {
          path,
          algorithm: "sha256",
          value: problem === "not_found" ? null : value,
          expected: wrong ? checksum(`${path}?`, "sha256") : value,
        };
      }),
    }),
  };
}

export function problem(code: string, message: string, path: string | null = null): Problem {
  return { code, message, path };
}
