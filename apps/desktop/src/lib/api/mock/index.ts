/**
 * A computer that does not exist: archives, jobs that take time, questions and
 * failures, all in memory. It lets the interface run in a normal browser.
 *
 * What is shown is chosen in the address, for example
 * `?archive=photos&state=conflict&lang=ko&theme=dark`; README.md lists the
 * possibilities.
 */
import { version } from "../../../../package.json";
import { previewName } from "../../../views/create/nameTemplate";
import { bestLanguage } from "../../i18n/language";
import { languages } from "../../i18n/messages";
import { Slices } from "../../list/slices";
import { fileName, parentFolder, stem } from "../../paths";
import type {
  Archive,
  Backend,
  DropEvent,
  FolderNode,
  Intent,
  Job,
  JobEvent,
  JobRequest,
  Opened,
  OpenRequest,
  PathInfo,
  Platform,
  Preview,
  Recent,
  Row,
  SearchRequest,
  SearchResults,
  Settings,
  Startup,
  UpdateMode,
  SystemChange,
  SystemState,
} from "../types";
import type { MockArchive } from "./archives";
import { CLIP } from "./clip";
import { Computer, type Stored } from "./computer";
import { CANDIDATES, misread } from "./encodings";
import { MB } from "./entries";
import { MockJob, sleep, type Pace } from "./job";
import { picture, sample, sound } from "./pictures";
import { plan, problem, type Failures } from "./plans";
import {
  applyChange,
  ENCODINGS,
  FORMATS,
  LICENCES,
  SETTINGS,
  systemState,
  withPrograms,
} from "./system";
import { Tree } from "./tree";

interface OpenArchive {
  stored: Stored;
  tree: Tree;
  /** The content can be read. */
  unlocked: boolean;
}

const MOST_RESULTS = 10_000;

/** What the system calls files that do something when they are opened. */
const PROGRAMS: Record<string, string> = {
  exe: "Application",
  msi: "Windows Installer Package",
  bat: "Windows Batch File",
  sh: "Shell Script",
};

export { play } from "./play";

export class MockBackend implements Backend {
  /** Every job that has been started, for tests. */
  readonly requests: JobRequest[] = [];
  readonly pace: Pace;
  readonly computer: Computer;
  readonly #parameters: URLSearchParams;
  readonly #platform: Platform;
  readonly #language: string;
  /** What is to go wrong; README.md has the names. */
  readonly #fail: Failures;
  readonly #opened = new Map<number, OpenArchive>();
  readonly #drops = new Set<(event: DropEvent) => void>();
  readonly #closes = new Set<() => boolean>();
  readonly #intents = new Set<(intent: Intent) => void>();
  readonly #changes = new Set<(event: { archive: number; entry: string }) => void>();
  #settings: Settings;
  #system: SystemState;
  #recent: Recent[];
  #passwords = [
    { id: "1", name: "Contracts.zip", password: "moon" },
    { id: "2", name: "Home office", password: "sun" },
  ];
  /** Files copied in the file manager. */
  #copied: string[];
  #ids = 0;

  constructor(parameters: URLSearchParams) {
    this.#parameters = parameters;
    this.#platform = (parameters.get("platform") as Platform | null) ?? "linux";
    this.#language = bestLanguage([this.#locale], languages);
    const failures = parameters.get("fail")?.split(",") ?? [];
    this.#fail = new Set(parameters.get("state") === "failed" ? ["job", ...failures] : failures);
    const theme = (parameters.get("theme") as Settings["theme"] | null) ?? "system";
    this.#settings = { ...SETTINGS, theme, setupDone: parameters.get("view") !== "setup" };
    const fail = this.#fail;
    this.#system = systemState(this.#platform, fail.has("system"), fail.has("menu"));
    this.pace = { speed: Number(parameters.get("speed") ?? 1), standstill: null };

    this.computer = new Computer(this.#platform, this.#language);
    const { definitions } = this.computer;
    this.#recent = ["photos", "source", "contracts", "korean"].map((id, i) =>
      this.#remember(definitions[id]!, this.pathOf(id), i * 1.4),
    );
    const lost = { ...definitions.empty!, name: "old-website.tar.gz", format: "tar.gz" };
    const path = this.computer.join(this.computer.places.desktop, lost.name);
    this.#recent.push({ ...this.#remember(lost, path, 9), exists: false });
    this.#copied = this.samples().slice(1, 3);
  }

  get #locale(): string {
    return this.#parameters.get("lang") ?? navigator.language;
  }

  pathOf(id: string): string {
    return this.computer.pathOf(id);
  }

  /** Files a user could have chosen. */
  samples(): string[] {
    return this.computer.samples();
  }

  #remember({ name, format }: MockArchive, path: string, daysAgo: number): Recent {
    const openedAt = new Date(Date.now() - daysAgo * 86_400_000).toISOString();
    return { path, name, format, openedAt, exists: true };
  }

  // Start and settings

  async startup(): Promise<Startup> {
    return {
      version,
      platform: this.#platform,
      locales: [this.#locale],
      settings: this.#settings,
      defaults: SETTINGS,
      formats: this.#parameters.has("sfx") ? withPrograms(FORMATS) : FORMATS,
      encodings: ENCODINGS,
      places: this.computer.places,
      intent: this.#intent(),
    };
  }

  #intent(): Intent {
    const id = this.#parameters.get("archive");
    const view = this.#parameters.get("view") ?? (id ? "archive" : "start");
    const path = this.pathOf(id ?? "photos");
    const several = id ? [path] : ["photos", "korean", "contracts"].map((id) => this.pathOf(id));
    switch (view) {
      case "archive":
        return { kind: "open", path };
      case "archives":
        return { kind: "archives", paths: several };
      case "create":
        return { kind: "create", inputs: this.samples() };
      case "convert":
        return { kind: "convert", archives: several };
      case "hash": {
        const list = this.#parameters.get("state") === "list";
        const files = [...this.samples().slice(1), this.pathOf("source")];
        return { kind: "hash", files: list ? [this.computer.checksumList] : files };
      }
      case "settings":
        return { kind: "settings", page: this.#parameters.get("page") };
      case "setup":
        return { kind: "setup" };
      case "task":
        return { kind: "task", request: this.#task(id ? [path] : several.slice(0, 2)) };
      default:
        return { kind: "home" };
    }
  }

  #task(archives: string[]): JobRequest {
    const { create } = this.#settings;
    switch (this.#parameters.get("task")) {
      case "test":
        return { kind: "test", archives, password: null };
      case "create":
        return {
          kind: "create",
          inputs: this.samples(),
          output: this.computer.join(
            this.computer.places.documents,
            this.#language === "ko" ? "문서.zip" : "Documents.zip",
          ),
          each: false,
          options: create,
          password: null,
          savedPassword: null,
          comment: null,
          exclude: create.exclude,
          selfExtracting: null,
          conflicts: "rename",
        };
      default:
        return {
          kind: "extract",
          archives,
          entries: null,
          base: null,
          destination: null,
          folder: this.#parameters.get("state") === "conflict" ? "never" : "smart",
          conflicts: "ask",
          password: null,
          encoding: null,
          openFolder: false,
          trashArchive: false,
        };
    }
  }

  async saveSettings(settings: Settings): Promise<void> {
    this.#settings = settings;
  }

  async systemState(): Promise<SystemState> {
    await sleep(60 / this.pace.speed);
    return this.#system;
  }

  async changeSystem(change: SystemChange): Promise<SystemState> {
    await sleep(700 / this.pace.speed);
    this.#system = applyChange(this.#system, change);
    return this.#system;
  }

  async openSystemSettings(): Promise<void> {
    note("open the settings of the system");
  }

  /** The user has chosen Baby Deer in the settings of the system and comes back. */
  confirmInSystem(): void {
    const associations = this.#system.associations.map((type) => ({ ...type, ours: true }));
    this.#system = { ...this.#system, associations };
    window.dispatchEvent(new Event("focus"));
  }

  async power(action: "sleep" | "shutdown"): Promise<void> {
    note(`power ${action}`);
  }

  async checkUpdate(_mode: UpdateMode): Promise<string | null> {
    return null;
  }

  async inspectArchive(_archive: number, _action: "scan" | "mount"): Promise<void> {
    return;
  }

  async exportSettings(path: string): Promise<void> {
    if (this.#fail.has("settings")) {
      throw problem("permission_denied", "permission denied (os error 13)", path);
    }
    note(`write the settings to ${path}`);
  }

  async importSettings(path: string): Promise<Settings> {
    note(`read the settings from ${path}`);
    await sleep(80);
    if (this.#fail.has("settings")) {
      throw problem("invalid_argument", "expected `=` at line 3 column 9", path);
    }
    this.#settings = {
      ...SETTINGS,
      extractPresets: this.#settings.extractPresets,
      setupDone: true,
      theme: "dark",
    };
    return this.#settings;
  }

  async licences(): Promise<string> {
    return LICENCES;
  }

  async recent(): Promise<Recent[]> {
    return this.#parameters.get("state") === "empty" ? [] : this.#recent;
  }

  async clearRecent(): Promise<void> {
    this.#recent = [];
  }

  // Archives

  async open(request: OpenRequest): Promise<Archive> {
    const stored = this.computer.disk.get(request.path);
    if (!stored) throw problem("not_found", "no such file or directory (os error 2)", request.path);
    const { definition } = stored;
    if (this.#parameters.get("state") === "loading") await new Promise(() => {});
    await sleep(40);
    if (definition.broken) throw { ...definition.broken, path: request.path };
    const encrypted = stored.password !== undefined;
    const unlocked = !encrypted || request.password === stored.password;
    if (request.password !== null && !unlocked) {
      await sleep(240);
      throw problem("wrong_password", "the archive could not be decrypted", request.path);
    }
    if (stored.hidesNames && !unlocked) {
      throw problem("password_required", "the archive header is encrypted", request.path);
    }
    const { encoding, format } = definition;
    const tree = await Tree.build(stored.entries, stored.folders, {
      packedSizes: !format.startsWith("tar"),
      method: definition.methods[0]!,
      encrypted,
      decode: (name) => (encoding && request.encoding ? misread(name, request.encoding) : name),
    });
    this.#ids += 1;
    this.#opened.set(this.#ids, { stored, tree, unlocked });
    const canEdit = !definition.readOnly && !definition.broken;
    return {
      id: this.#ids,
      path: request.path,
      name: definition.name,
      format,
      formatName: definition.formatName,
      methods: definition.methods,
      encrypted,
      namesEncrypted: stored.hidesNames,
      solid: definition.solid ?? false,
      volumes: [request.path],
      comment: stored.comment,
      encoding: encoding ? (request.encoding ?? encoding) : null,
      files: tree.files.length,
      folders: tree.folderCount,
      size: tree.size,
      packedSize: tree.packedSize,
      kinds: tree.kinds.filter((share) => share.files > 0),
      canMount: false,
      canEdit,
      canComment: canEdit && FORMATS.some((f) => f.id === format && f.write?.comment),
      startFolder: tree.start,
      inside: (definition.inside ?? []).filter((name) => this.computer.isArchive(name)),
      warnings: definition.warnings ?? [],
    };
  }

  async close(archive: number): Promise<void> {
    this.#opened.delete(archive);
  }

  #get(archive: number): OpenArchive {
    const opened = this.#opened.get(archive);
    if (!opened) throw problem("invalid_argument", `archive ${archive} is not open`);
    return opened;
  }

  async list(archive: number, folder: string): Promise<Row[]> {
    const rows = this.#get(archive).tree.list(folder);
    if (!rows) throw problem("not_found", "no such folder in the archive", folder);
    return rows;
  }

  async folders(archive: number, folder: string): Promise<FolderNode[]> {
    const { tree } = this.#get(archive);
    await sleep(10);
    return (tree.list(folder) ?? [])
      .filter((row) => row.folder)
      .map(({ path, name }) => ({
        path,
        name,
        more: tree.list(path)!.some((row) => row.folder),
      }));
  }

  async search(archive: number, request: SearchRequest): Promise<SearchResults> {
    const { text, kind, folder, minSize, maxSize, modifiedFrom, modifiedUntil, content, offset } =
      request;
    const { files } = this.#get(archive).tree;
    const matches = pattern(text);
    const slices = new Slices();
    const rows: Row[] = [];
    let skipped = 0;
    for (let i = offset; i < files.length; ++i) {
      if (slices.over) await slices.rest();
      const row = files[i]!;
      if (kind && row.kind !== kind) continue;
      if (folder && !row.path.startsWith(`${folder}/`)) continue;
      if (!matches(row.name)) continue;
      if (minSize !== null && (row.size === null || row.size < minSize)) continue;
      if (maxSize !== null && (row.size === null || row.size > maxSize)) continue;
      if (modifiedFrom !== null && (!row.modified || Date.parse(row.modified) < modifiedFrom))
        continue;
      if (modifiedUntil !== null && (!row.modified || Date.parse(row.modified) >= modifiedUntil))
        continue;
      if (content) {
        const value = this.#text(row.name);
        if (value === null || (row.size ?? 0) > 16 * MB) {
          skipped++;
          continue;
        }
        if (!value.toLowerCase().includes(content.toLowerCase())) continue;
      }
      if (rows.length === MOST_RESULTS) return { rows, truncated: true, next: i, skipped };
      rows.push(row);
    }
    return { rows, truncated: false, next: null, skipped };
  }

  #text(name: string): string | null {
    if (/\.(pdf|docx|pptx|xlsx|odt|ods|odp|hwpx)$/i.test(name)) return name;
    return /\.(rs|toml|json|csv|txt|md|py|sh|srt|gpx)$/i.test(name)
      ? sample(name, this.#language)
      : null;
  }

  async preview(archive: number, entry: string): Promise<Preview> {
    const { tree, unlocked } = this.#get(archive);
    const row = tree.list(parentFolder(entry))?.find((r) => r.path === entry);
    await sleep(30);
    if (!row || row.folder) return { kind: "none", reason: "folder" };
    if (!unlocked) return { kind: "none", reason: "encrypted" };
    if (row.size! > 1024 * MB) return { kind: "none", reason: "too-big" };
    if (row.kind === "image") return { kind: "image", url: picture(row.name) };
    if (row.kind === "audio") return { kind: "audio", url: sound(row.name) };
    if (row.kind === "video") return { kind: "video", url: CLIP };
    const text = this.#text(row.name);
    if (text !== null) {
      return { kind: "text", text, truncated: row.size! > 512 * 1024 };
    }
    return { kind: "none", reason: "unknown-type" };
  }

  thumbnail(archive: number, entry: string): string {
    this.#get(archive);
    return picture(fileName(entry));
  }

  async openEntry(archive: number, entry: string, confirmed: boolean): Promise<Opened> {
    const { stored, tree, unlocked } = this.#get(archive);
    if (!unlocked) throw problem("password_required", "the entry is encrypted", entry);
    const row = tree.list(parentFolder(entry))!.find(({ path }) => path === entry)!;
    if (row.kind === "archive") {
      await this.newWindow({ kind: "open", path: `${stored.path}/${entry}` });
      return { kind: "opened" };
    }
    const type = PROGRAMS[/\.(\w+)$/.exec(entry)?.[1]?.toLowerCase() ?? ""];
    if (type && !confirmed) return { kind: "program", name: row.name, type };
    note(`open ${entry} with its program`);
    return { kind: "opened" };
  }

  async previewEncodings(path: string): Promise<{ encoding: string; names: string[] }[]> {
    const { entries } = this.computer.disk.get(path)!;
    const names = entries.map((entry) => fileName(entry.path));
    return CANDIDATES.map((encoding) => ({
      encoding,
      names: names.slice(0, 4).map((name) => misread(name, encoding)),
    }));
  }

  async dragOut(archive: number, entries: string[]): Promise<void> {
    this.#get(archive);
    note(`drag ${entries.length} entries out of the window`);
  }

  // Files on disk

  async inspect(paths: string[]): Promise<PathInfo[]> {
    const described = paths.map((path) => this.computer.describe(path));
    // Folders have to be counted first.
    await sleep(described.some(({ folder }) => folder) ? 300 : 20);
    return described;
  }

  async suggestOutput(inputs: string[], format: string): Promise<string> {
    const { computer } = this;
    const first = inputs[0] ?? computer.join(computer.places.documents, "archive");
    const { destination } = this.#settings.create;
    const folder = destination.kind === "folder" ? destination.path : parentFolder(first);
    const name = inputs.length === 1 ? stem(fileName(first)) : fileName(parentFolder(first));
    const extension = FORMATS.find((f) => f.id === format)?.extensions[0] ?? format;
    const { dateSuffix, nameTemplate } = this.#settings.create;
    const pattern = {
      none: "{name}",
      date: "{name}_%Y-%m-%d",
      datetime: "{name}_%Y-%m-%d_%H-%M-%S",
      custom: nameTemplate,
    }[dateSuffix];
    return computer.freeFile(computer.join(folder, `${previewName(pattern, name)}.${extension}`));
  }

  async suggestDestination(archive: string): Promise<string> {
    const { destination } = this.#settings.extract;
    return destination.kind === "folder" ? destination.path : parentFolder(archive);
  }

  // Jobs

  async start(request: JobRequest, onEvent: (event: JobEvent) => void): Promise<Job> {
    this.requests.push(request);
    const saved = (id: string) => {
      const found = this.#passwords.find((item) => item.id === id);
      if (!found?.password) throw problem("password_required", "missing saved password");
      return found.password;
    };
    if (request.kind === "create" && request.savedPassword) {
      request = { ...request, password: saved(request.savedPassword) };
    } else if (request.kind === "convert" && request.newPassword.kind === "saved") {
      request = {
        ...request,
        newPassword: { kind: "set", password: saved(request.newPassword.id) },
      };
    }
    const opened = (id: number) => this.#get(id).stored;
    const job = new MockJob(plan(this.computer, opened, request, this.#fail), this.pace, onEvent);
    if (request.kind === "copy") {
      void job.finished.then(({ outcome }) => {
        if (outcome === "done") this.#copied = request.entries;
        note(`put ${request.entries.length} entries on the clipboard`);
      });
    }
    return job;
  }

  // Dialogs of the system

  async chooseFiles(options: { multiple: boolean; archives: boolean }): Promise<string[]> {
    await sleep(80);
    if (options.archives) {
      return [this.pathOf("photos")];
    }
    return this.samples().slice(1, options.multiple ? 4 : 2);
  }

  async chooseFolder(): Promise<string | null> {
    await sleep(80);
    const { documents } = this.computer.places;
    return this.computer.join(documents, this.#language === "ko" ? "여행" : "Travel");
  }

  async chooseSave(options: { suggested: string }): Promise<string | null> {
    await sleep(80);
    return options.suggested;
  }

  async composeMail(): Promise<void> {
    note("open a mail composer");
  }

  async reveal(path: string): Promise<void> {
    note(`show ${path} in the file manager`);
  }

  async trash(paths: string[]): Promise<void> {
    await sleep(60);
    for (const path of paths) this.computer.disk.delete(path);
    this.#recent = this.#recent.map((r) => (paths.includes(r.path) ? { ...r, exists: false } : r));
  }

  async openUrl(url: string): Promise<void> {
    note(`open ${url} in the browser`);
  }

  async copyText(text: string): Promise<void> {
    note(`copy ${JSON.stringify(text)}`);
    await navigator.clipboard?.writeText(text).catch(() => {});
  }

  async copiedFiles(): Promise<string[]> {
    return this.#copied;
  }

  async passwords(): Promise<{ id: string; name: string }[]> {
    return this.#passwords.map(({ id, name }) => ({ id, name }));
  }

  async addPassword(name: string, password: string): Promise<void> {
    this.#passwords = [...this.#passwords, { id: String(Date.now()), name, password }];
  }

  async renamePassword(id: string, name: string): Promise<void> {
    this.#passwords = this.#passwords.map((entry) =>
      entry.id === id ? { ...entry, name } : entry,
    );
  }

  async removePassword(id: string): Promise<void> {
    this.#passwords = this.#passwords.filter((password) => password.id !== id);
  }

  // The window

  async setTitle(title: string): Promise<void> {
    document.title = title;
  }

  async setHeight(height: number): Promise<void> {
    // The page behaves as if it were the window.
    document.body.style.height = `${height}px`;
  }

  async newWindow(intent: Intent): Promise<void> {
    note(`open a new window for ${JSON.stringify(intent)}`);
  }

  async closeWindow(): Promise<void> {
    note("close the window");
  }

  onDrop(handler: (event: DropEvent) => void): () => void {
    this.#drops.add(handler);
    return () => this.#drops.delete(handler);
  }

  onClose(handler: () => boolean): () => void {
    this.#closes.add(handler);
    return () => this.#closes.delete(handler);
  }

  onIntent(handler: (intent: Intent) => void): () => void {
    this.#intents.add(handler);
    return () => this.#intents.delete(handler);
  }

  onEntryChanged(handler: (event: { archive: number; entry: string }) => void): () => void {
    this.#changes.add(handler);
    return () => this.#changes.delete(handler);
  }

  // What happens outside, for tests and screenshots

  drag(phase: DropEvent["phase"], paths: string[], x = 0, y = 0): void {
    for (const handler of this.#drops) handler({ phase, paths, x, y });
  }

  /** Files are copied in the file manager, or something else is. */
  copy(paths: string[]): void {
    this.#copied = paths;
  }

  /** The user presses the button that closes the window. */
  async pressClose(): Promise<void> {
    if ([...this.#closes].every((handler) => handler())) await this.closeWindow();
  }

  sendIntent(intent: Intent): void {
    for (const handler of this.#intents) handler(intent);
  }

  changeEntry(archive: number, entry: string): void {
    for (const handler of this.#changes) handler({ archive, entry });
  }
}

/** `*` and `?` as in a file manager; without them the text may be anywhere. */
function pattern(text: string): (name: string) => boolean {
  const wanted = text.toLowerCase();
  if (!/[*?]/.test(wanted)) return (name) => name.toLowerCase().includes(wanted);
  const escaped = wanted.replace(/[.+^${}()|[\]\\]/g, "\\$&");
  const regex = new RegExp(`^${escaped.replaceAll("*", ".*").replaceAll("?", ".")}$`, "u");
  return (name) => regex.test(name.toLowerCase());
}

/** Things that happen outside of the window only leave a trace in the console. */
function note(text: string): void {
  console.info(`[mock] ${text}`);
}
