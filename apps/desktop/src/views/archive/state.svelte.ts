/** An open archive: where the user is in it, what is selected and what is going on. */
import type {
  Archive,
  ArchiveChange,
  FolderMode,
  JobRequest,
  JobResult,
  Kind,
  Problem,
  Row,
} from "$lib/api/types";
import { asProblem } from "$lib/api/problem";
import type { App } from "$lib/app.svelte";
import { language, t } from "$lib/i18n/index.svelte";
import { JobState } from "$lib/jobs/job.svelte";
import { ListModel } from "$lib/list/model.svelte";
import { fileName, folderOnDisk, parentFolder, stem } from "$lib/paths";
import type { Destination } from "$lib/places";
import { RowOrder, type Column, type Sort } from "./order";
import { isPicture, mostlyPictures } from "./pictures";
import { active, bounds, emptyFilters, type Filters } from "./filters";

/** What rises from the doorstep. Questions of a running job have priority. */
export type Panel =
  /** For the names of the files, or for their content. */
  | { kind: "password" }
  | { kind: "encoding" }
  | { kind: "information" }
  | { kind: "comment" }
  /** A password for the archive, another one, or none any more. */
  | { kind: "change-password" }
  /** `files` counts those inside of folders as well. */
  | { kind: "delete"; rows: Row[]; files: number }
  | { kind: "trash" }
  /** A program was to be opened; `type` is what the system calls it. */
  | { kind: "program"; row: Row; type: string | null }
  /** Archives were dropped on this one: open them, or add them to it? */
  | { kind: "dropped"; paths: string[]; folder: string }
  /** What went wrong in the last job. */
  | { kind: "result"; job: JobState }
  /** Anything else that failed. Without an open archive, it could not be opened. */
  | { kind: "problem"; problem: Problem };

/** Problems that a password solves. */
const LOCKED = ["password_required", "wrong_password"];
/** Milliseconds without a key press before a search begins. */
const TYPING_PAUSE = 120;
/** Milliseconds "Deleted 3 files" stays on the doorstep. */
const CONFIRMATION = 4000;

export class ArchiveState {
  /** "locked" means that not even the names can be read without the password. */
  status: "opening" | "locked" | "failed" | "open" = $state("opening");
  archive: Archive | null = $state.raw(null);

  folder = $state("");
  /** Shows all files of this kind instead of a folder. */
  kind: Kind | null = $state(null);
  /** Shows all files with this in their name instead of a folder. */
  query = $state("");
  /** Search only below the current folder. */
  onlyHere = $state(false);

  readonly list = new ListModel<Row>();
  sort: Sort = $state.raw({ column: "name", descending: false });
  /** There are more results than those in the list. */
  next = $state<number | null>(null);
  skipped = $state(0);
  showFilters = $state(false);
  filters = $state.raw(emptyFilters());
  readonly filtered = $derived(active(this.filters));
  loading = $state(false);
  /** Files are shown as thumbnails wherever there are pictures among them. */
  asPictures = $state(false);
  #viewFolder: string | null = null;
  readonly hasPictures = $derived.by(() => {
    const { platform } = this.app.startup;
    return this.list.items.some((row) => isPicture(row, platform));
  });

  panel: Panel | null = $state.raw(null);
  /** The row whose name is being edited. */
  renaming: Row | null = $state.raw(null);
  /** The running job, or the last one until something else is done. */
  job: JobState | null = $state.raw(null);
  /** Something small that was done or could not be done, for a moment. */
  remark: string | null = $state(null);
  /** Entries that were edited in another program and can be saved back. */
  changedEntries: string[] = $state.raw([]);
  /** The user is content with the encoding that was guessed. */
  encodingAccepted = $state(false);
  warningSeen = $state(false);
  /** Wrong passwords so far. */
  refusals = $state(0);
  /** Files from outside over the window, and the folder they would land in. */
  drag: { paths: string[]; folder: string } | null = $state.raw(null);

  destination: Destination;
  newFolder: FolderMode;

  #order = new RowOrder([]);
  #password: string | null = $state(null);
  /** What needs the password and is done as soon as it is known. */
  #postponed: (() => Promise<void>) | null = null;
  #encoding: string | null = null;
  /** All ids this archive has had; every change makes it a new one. */
  #ids = new Set<number>();
  #loads = new AbortController();
  /** Belongs to the content that is being loaded, if there is any. */
  #arriving: AbortSignal | null = null;
  #typing: ReturnType<typeof setTimeout> | undefined;
  #reading: ReturnType<typeof setTimeout> | undefined;
  #closed = false;

  constructor(
    readonly app: App,
    readonly path: string,
  ) {
    const { destination, folder } = app.settings.extract;
    this.destination = $state.raw(destination);
    this.newFolder = $state(folder);
  }

  get name(): string {
    return this.archive?.name ?? fileName(this.path);
  }

  // Opening

  async open(): Promise<void> {
    this.status = "opening";
    try {
      await this.#reopen();
      this.folder = this.archive!.startFolder;
      await this.#load();
      this.status = "open";
    } catch (error) {
      this.#couldNotOpen(asProblem(error));
    }
  }

  #couldNotOpen(problem: Problem): void {
    const locked = LOCKED.includes(problem.code);
    this.status = locked ? "locked" : "failed";
    this.panel = locked ? { kind: "password" } : { kind: "problem", problem };
  }

  /** Reads the archive as it is now. The place in it stays the same. */
  async #reopen(): Promise<void> {
    const previous = this.archive;
    const archive = await this.app.backend.open({
      path: this.path,
      password: this.#password,
      encoding: this.#encoding ?? this.app.settings.extract.encoding,
    });
    if (previous || this.#closed) {
      void this.app.backend.close(this.#closed ? archive.id : previous!.id);
    }
    this.archive = archive;
    this.#ids.add(archive.id);
  }

  /** Tries a password, then goes on with what needed it. */
  async unlock(password: string, remember: boolean): Promise<void> {
    this.#password = password;
    try {
      await this.#reopen();
    } catch (error) {
      this.#password = null;
      const problem = asProblem(error);
      if (problem.code === "wrong_password") this.refusals += 1;
      else if (this.status === "locked") this.#couldNotOpen(problem);
      else this.panel = { kind: "problem", problem };
      return;
    }
    if (this.status === "locked") {
      this.folder = this.archive!.startFolder;
      await this.#load();
      this.status = "open";
    }
    this.refusals = 0;
    if (this.panel?.kind === "password") this.panel = null;
    if (remember) void this.app.backend.addPassword(this.name, password);
    const postponed = this.#postponed;
    this.#postponed = null;
    await postponed?.();
  }

  /** Whether files can be read without asking for a password. */
  get unlocked(): boolean {
    return !this.archive?.encrypted || this.#password !== null;
  }

  askPassword(then: (() => Promise<void>) | null = null): void {
    this.#postponed = then;
    this.panel = { kind: "password" };
  }

  async useEncoding(encoding: string): Promise<void> {
    this.#encoding = encoding;
    this.encodingAccepted = true;
    this.panel = null;
    await this.#attempt(async () => {
      await this.#reopen();
      this.folder = this.archive!.startFolder;
      this.#resetSearch();
      await this.#load();
    });
  }

  close(): void {
    this.#closed = true;
    this.#loads.abort();
    clearTimeout(this.#typing);
    clearTimeout(this.#reading);
    if (this.job?.running) void this.job.cancel();
    if (this.archive) void this.app.backend.close(this.archive.id);
  }

  // Moving around

  /** Whether the list shows results from many folders instead of one folder. */
  get searching(): boolean {
    return this.kind !== null || this.query.trim() !== "" || this.filtered;
  }

  async enter(folder: string, select?: string): Promise<void> {
    this.settle();
    this.folder = folder;
    this.#resetSearch();
    await this.#load((list) => {
      if (select !== undefined) list.selectWhere((row) => row.path === select);
    });
  }

  /** What Escape means here: leave the search, or select nothing. */
  escape(): void {
    if (this.status !== "open") this.app.home();
    else if (this.panel) this.panel = null;
    else if (this.searching) void this.leave();
    else if (this.showFilters) this.showFilters = false;
    else this.list.clear();
  }

  async showInItsFolder(row: Row): Promise<void> {
    await this.enter(parentFolder(row.path), row.path);
  }

  /** Leaves the search or the folder. The folder left is selected afterwards. */
  async leave(): Promise<void> {
    if (this.searching) return this.enter(this.folder);
    if (this.folder) return this.enter(parentFolder(this.folder), this.folder);
  }

  #resetSearch(): void {
    this.kind = null;
    this.query = "";
    this.onlyHere = false;
    this.showFilters = false;
    this.filters = emptyFilters();
  }

  async applyFilters(filters: Filters): Promise<void> {
    if (filters.content && !this.unlocked) {
      this.askPassword(() => this.applyFilters(filters));
      return;
    }
    this.settle();
    this.filters = filters;
    await this.#load();
  }

  async moreResults(): Promise<void> {
    if (this.next === null || this.loading) return;
    await this.#load(undefined, true, this.next);
  }

  async filter(kind: Kind | null): Promise<void> {
    this.settle();
    this.kind = kind;
    await this.#load();
  }

  /** Searches as soon as no more is typed. */
  search(query: string): void {
    this.settle();
    this.query = query;
    this.next = null;
    this.#loads.abort();
    this.loading = true;
    clearTimeout(this.#typing);
    this.#typing = setTimeout(() => void this.#load(), query === "" ? 0 : TYPING_PAUSE);
  }

  async searchOnlyHere(onlyHere: boolean): Promise<void> {
    this.onlyHere = onlyHere;
    await this.#load();
  }

  async sortBy(column: Column): Promise<void> {
    const same = this.sort.column === column;
    // Whoever sorts by size or date looks for the largest or the latest.
    const descending = ["size", "packedSize", "modified"].includes(column);
    this.sort = { column, descending: same ? !this.sort.descending : descending };
    // What is being loaded will arrive in this order.
    if (this.#arriving) return;
    const signal = this.#startLoading();
    await this.#attempt(async () => {
      const order = await this.#order.by(this.sort, language(), signal);
      signal.throwIfAborted();
      this.list.reorder(order);
      this.loading = false;
    }, signal);
  }

  #startLoading(): AbortSignal {
    this.#loads.abort();
    this.#loads = new AbortController();
    this.loading = true;
    return this.#loads.signal;
  }

  /** With `stay`, only a few files have changed since the last time. */
  async #load(select?: (list: ListModel<Row>) => void, stay = false, offset = 0): Promise<void> {
    clearTimeout(this.#typing);
    const { id } = this.archive!;
    const signal = this.#startLoading();
    this.#arriving = signal;
    await this.#attempt(async () => {
      const more = offset > 0;
      let rows: Row[] = more ? [...this.list.items] : [];
      const first = rows.length;
      let next: number | null = null;
      let skipped = more ? this.skipped : 0;
      if (this.searching) {
        const request = {
          text: this.query.trim(),
          kind: this.kind,
          folder: this.onlyHere ? this.folder : "",
          ...bounds(this.filters),
          offset,
        };
        // A content scan can stop at its byte budget before it has found a full page.
        do {
          const result = await this.app.backend.search(id, request);
          signal.throwIfAborted();
          rows.push(...result.rows);
          skipped += result.skipped;
          next = result.next;
          if (next === null || next <= request.offset) break;
          request.offset = next;
        } while (request.content && rows.length - first < 10_000);
      } else {
        rows = await this.app.backend.list(id, this.folder);
        signal.throwIfAborted();
      }
      const order = new RowOrder(rows);
      let sort: Sort;
      let positions: Uint32Array;
      do {
        sort = this.sort;
        positions = await order.by(sort, language(), signal);
        signal.throwIfAborted();
      } while (sort !== this.sort);
      this.#order = order;
      this.renaming = null;
      this.next = next;
      this.skipped = skipped;
      const selected = more ? new Set(this.list.selection) : null;
      // A manual view change survives edits, sorting and searches in this folder.
      if (
        this.app.settings.autoPictures &&
        !stay &&
        !this.searching &&
        this.#viewFolder !== this.folder
      ) {
        this.asPictures = mostlyPictures(rows, this.app.startup.platform);
        this.#viewFolder = this.folder;
      }
      this.list.show(rows, positions, { stay });
      if (selected?.size) this.list.selectWhere((row) => selected.has(row));
      select?.(this.list);
      this.loading = false;
    }, signal);
    if (this.#arriving === signal) this.#arriving = null;
  }

  /** Shows what went wrong, unless `signal` says that nobody needs the work any more. */
  async #attempt(work: () => Promise<void>, signal?: AbortSignal): Promise<void> {
    try {
      await work();
    } catch (error) {
      if (signal?.aborted) return;
      if (signal) this.loading = false;
      this.panel = { kind: "problem", problem: asProblem(error) };
    }
  }

  // Extracting

  /** What is selected; folders count with everything in them. */
  readonly selected = $derived.by(() => {
    const rows = this.list.selection;
    let files = 0;
    let size: number | null = 0;
    for (const row of rows) {
      files += row.folder ? (row.files ?? 0) : 1;
      const known: number | null = row.linkTarget === null ? row.size : (row.size ?? 0);
      size = size === null || known === null ? null : size + known;
    }
    return { rows, files, size };
  });

  /** The folder the archive is in, or the outermost one if it is inside of another. */
  get beside(): string {
    return folderOnDisk(this.path, this.archive?.inside);
  }

  /** It is not a file on the disk, but one in another archive. */
  get isInside(): boolean {
    return (this.archive?.inside.length ?? 0) > 0;
  }

  extractTo(destination: Destination): void {
    this.settle();
    this.destination = destination;
  }

  /** False if the user did not choose anything. */
  async chooseDestination(): Promise<boolean> {
    const start = this.destination.kind === "folder" ? this.destination.path : this.beside;
    const path = await this.app.chooseFolder(t("archive.chooseDestination"), start);
    if (path) this.extractTo({ kind: "folder", path });
    return path !== null;
  }

  /**
   * Name of the folder that will be created for the files, or null. The engine
   * decides in the end; it also creates one if a lone file is already there.
   */
  get folderToCreate(): string | null {
    const { archive, newFolder } = this;
    if (!archive || newFolder === "never") return null;
    const { wanted } = this;
    const several = wanted ? wanted.rows.length > 1 : this.#hasSeveralRoots(archive);
    return newFolder === "always" || several ? stem(this.name) : null;
  }

  #hasSeveralRoots(archive: Archive): boolean {
    return archive.startFolder === "" && archive.files + archive.folders > 1;
  }

  /**
   * What the main button extracts: the selection; without one, the results of
   * the search; null for the whole archive.
   */
  readonly wanted = $derived.by((): { rows: readonly Row[]; files: number } | null => {
    if (this.selected.rows.length > 0) return this.selected;
    if (this.searching) return { rows: this.list.items, files: this.list.length };
    return null;
  });

  /** "Extract all", "Extract 3 files", or folders if there are no files in them. */
  get extractLabel(): string {
    const { wanted } = this;
    if (!wanted) return t("archive.extractAll");
    const { rows, files } = wanted;
    if (files === 0 && rows.length > 0) return t("archive.extractFolders", { count: rows.length });
    return t("archive.extractFiles", { count: files });
  }

  get canExtract(): boolean {
    return (
      this.status === "open" &&
      !this.loading &&
      !this.job?.running &&
      this.wanted?.rows.length !== 0
    );
  }

  async extract(isolate = false): Promise<void> {
    if (!this.canExtract) return;
    const rows = this.wanted?.rows ?? [];
    const { openFolder, trashArchive, conflicts } = this.app.settings.extract;
    const view = this.app.view;
    const result = await this.#run({
      kind: "extract",
      archives: [this.path],
      entries: rows.length > 0 ? rows.map((row) => row.path) : null,
      base: rows.length > 0 && !this.searching ? this.folder : null,
      destination: this.destination.kind === "beside" ? null : this.destination.path,
      folder: isolate ? "always" : this.newFolder,
      conflicts: isolate ? "rename" : conflicts,
      password: this.#password,
      encoding: this.#encoding,
      openFolder: !isolate && openFolder,
      trashArchive: !isolate && trashArchive && rows.length === 0 && !this.isInside,
    });
    if (
      !this.#closed &&
      !this.panel &&
      !this.renaming &&
      !this.job?.stopping &&
      this.job?.result === result
    ) {
      this.app.afterExtraction(view, result);
    }
  }

  /** Whatever is selected, all files of the archive. */
  async extractEverything(): Promise<void> {
    this.panel = null;
    if (this.searching) await this.enter(this.folder);
    this.list.clear();
    await this.extract();
  }

  /** Lets the user choose another folder and tries again. */
  async extractElsewhere(): Promise<void> {
    if (await this.chooseDestination()) await this.extract();
  }

  async dragOut(): Promise<void> {
    const entries = this.selected.rows.map((row) => row.path);
    if (entries.length === 0) return;
    // With the password, the files have to be picked up again.
    if (!this.unlocked) return this.askPassword();
    await this.#attempt(() => this.app.backend.dragOut(this.archive!.id, entries));
  }

  // The clipboard

  /** Puts the selected files on the clipboard, for the file manager. */
  async copy(): Promise<void> {
    const entries = this.selected.rows.map((row) => row.path);
    if (entries.length === 0 || this.job?.running) return;
    await this.#run({ kind: "copy", archive: this.archive!.id, entries });
  }

  /** Adds files that were copied in the file manager. */
  async paste(): Promise<void> {
    if (this.status !== "open" || this.job?.running) return;
    if (!this.canEdit) return this.#say(this.whyNotEdit);
    const files = await this.app.backend.copiedFiles();
    if (files.length > 0) await this.add(files, this.folder);
    else this.#say(t("archive.nothingToPaste"));
  }

  async copyNames(): Promise<void> {
    const paths = this.selected.rows.map((row) => row.path);
    await this.app.backend.copyText(paths.join("\n"));
    this.#say(t("archive.namesCopied", { count: paths.length }));
  }

  #say(remark: string): void {
    this.settle();
    this.remark = remark;
    this.#reading = setTimeout(() => (this.remark = null), CONFIRMATION);
  }

  // Changing the archive

  get canEdit(): boolean {
    return this.status === "open" && this.archive!.canEdit && !this.job?.running;
  }

  /** Why nothing in the archive can be changed. Only for archives that are like that. */
  get whyNotEdit(): string {
    return t(this.isInside ? "archive.cannotEditInside" : "archive.cannotEdit");
  }

  async addFiles(): Promise<void> {
    if (!this.canEdit) return;
    const title = t("archive.addFiles");
    const files = await this.app.backend.chooseFiles({ title, multiple: true, archives: false });
    await this.add(files, this.folder);
  }

  async addFolder(): Promise<void> {
    if (!this.canEdit) return;
    const folder = await this.app.backend.chooseFolder({
      title: t("archive.addFolder"),
      start: null,
    });
    if (folder) await this.add([folder], this.folder);
  }

  async add(files: string[], folder: string): Promise<void> {
    if (files.length === 0) return;
    const options = { ...this.app.settings.create, format: this.archive!.format };
    if (this.searching) await this.enter(folder);
    const paths = new Set(files.map((file) => (folder ? `${folder}/` : "") + fileName(file)));
    await this.#change({ kind: "add", files, folder, options }, (list) => {
      // The files may also have been dropped on a folder of the list.
      list.selectWhere((row) => paths.has(row.path) || row.path === folder);
    });
  }

  /** Files or archives from outside were dropped on a folder of this one. */
  async drop(paths: string[], folder: string): Promise<void> {
    if (paths.every((path) => this.app.isArchive(path))) {
      if (this.canEdit) this.panel = { kind: "dropped", paths, folder };
      else this.app.openArchives(paths);
    } else if (this.canEdit) {
      await this.add(paths, folder);
    }
  }

  /** Creates an empty folder and lets the user name it. */
  async createFolder(): Promise<void> {
    if (!this.canEdit) return;
    if (this.searching) await this.enter(this.folder);
    const taken = new Set(this.list.items.map((row) => row.name));
    let name = t("archive.newFolderName");
    for (let n = 2; taken.has(name); n++) name = `${t("archive.newFolderName")} ${n}`;
    const path = this.folder ? `${this.folder}/${name}` : name;
    await this.#change({ kind: "create-folder", path }, selectPath(path));
    this.rename();
  }

  /** Lets the user edit the name of the row the keyboard is at. */
  rename(): void {
    const row = this.list.at(this.list.active);
    if (this.canEdit && row) this.renaming = row;
  }

  /** What is wrong with a new name, or null. */
  whyNotName(name: string): "empty" | "slash" | "reserved" | "taken" | null {
    if (name.trim() === "") return "empty";
    if (/[\\/]/.test(name)) return "slash";
    if (/^\.\.?$/.test(name.trim())) return "reserved";
    const taken = this.list.items.some((row) => row.name === name && row !== this.renaming);
    return taken && !this.searching ? "taken" : null;
  }

  async finishRename(name: string): Promise<void> {
    const row = this.renaming;
    this.renaming = null;
    if (!row || name === row.name || this.whyNotName(name)) return;
    const path = row.path.slice(0, row.path.length - row.name.length) + name;
    await this.#change({ kind: "rename", entry: row.path, name }, selectPath(path));
  }

  askDelete(): void {
    const { rows, files } = this.selected;
    if (this.canEdit && rows.length > 0) this.panel = { kind: "delete", rows, files };
  }

  async delete(rows: Row[]): Promise<void> {
    const position = this.list.active;
    await this.#change({ kind: "delete", entries: rows.map((row) => row.path) }, (list) => {
      list.goTo(Math.min(position, list.length - 1));
    });
  }

  async saveComment(text: string): Promise<void> {
    await this.#change({ kind: "comment", text: text.trim() === "" ? null : text });
  }

  /** What Baby Deer can do in the format of this archive, or undefined if it only reads it. */
  get writing() {
    return this.app.format(this.archive!.format)?.write ?? undefined;
  }

  get canChangePassword(): boolean {
    return this.canEdit && (this.writing?.ciphers.length ?? 0) > 0;
  }

  /** Whoever changes the password has to know the present one. */
  askNewPassword(): void {
    const ask = async () => void (this.panel = { kind: "change-password" });
    if (this.unlocked) void ask();
    else this.askPassword(ask);
  }

  /** Encrypts everything again, or nothing any more if the password is null. */
  async changePassword(password: string | null, encryptNames: boolean): Promise<void> {
    await this.#change({ kind: "password", password, cipher: null, encryptNames });
  }

  /** Another program has saved a file that was opened from an archive. */
  noteChange(archive: number, entry: string): void {
    if (this.#ids.has(archive) && !this.changedEntries.includes(entry)) {
      this.changedEntries = [...this.changedEntries, entry];
    }
  }

  async saveChangedEntries(): Promise<void> {
    const entries = this.changedEntries;
    // From here on, a file can change once more.
    this.changedEntries = [];
    const saved = await this.#change({ kind: "update", entries }, (list) => {
      list.selectWhere((row) => entries.includes(row.path));
    });
    if (!saved) this.changedEntries = [...new Set([...entries, ...this.changedEntries])];
  }

  /**
   * Changes the archive, shows the new content and selects what is new in it.
   * False if the archive is still what it was.
   */
  async #change(change: ArchiveChange, select?: (list: ListModel<Row>) => void): Promise<boolean> {
    if (!this.canEdit) return false;
    let changed = false;
    await this.#run({ kind: "edit", archive: this.archive!.id, change }, async () => {
      changed = true;
      if (this.#closed) return;
      if (change.kind === "password") this.#password = change.password;
      await this.#attempt(async () => {
        await this.#reopen();
        await this.#load(select, true);
      });
    });
    return changed;
  }

  // Other jobs

  async test(): Promise<void> {
    await this.#run({ kind: "test", archives: [this.path], password: this.#password });
  }

  async repair(): Promise<void> {
    await this.#run({ kind: "repair", archive: this.path });
  }

  convert(): void {
    this.app.show({ name: "convert", archives: [this.path] });
  }

  /** Of the selected files, or of all. */
  showChecksums(): void {
    const paths = this.selected.rows.map((row) => row.path);
    const entries = paths.length > 0 ? paths : null;
    this.app.show({ name: "hash", source: { archive: this, entries } });
  }

  async trash(): Promise<void> {
    await this.#attempt(async () => {
      await this.app.backend.trash([this.path]);
      this.app.home();
    });
  }

  /** Opens a folder here, or a file with its default program. */
  async openRow(row: Row): Promise<void> {
    if (row.folder) return this.enter(row.path);
    if (this.unlocked) await this.openEntry(row);
    else this.askPassword(() => this.openEntry(row));
  }

  /** Programs are only started if they are `confirmed`. */
  async openEntry(row: Row, confirmed = false): Promise<void> {
    await this.#attempt(async () => {
      const opened = await this.app.backend.openEntry(this.archive!.id, row.path, confirmed);
      if (opened.kind === "program") this.panel = { kind: "program", row, type: opened.type };
      else if (this.panel?.kind === "program") this.panel = null;
    });
  }

  async #run(request: JobRequest, show?: () => Promise<void>): Promise<JobResult | null> {
    if (this.job?.running || this.status !== "open") return null;
    this.settle();
    this.panel = null;
    const job = new JobState(request, this.name);
    this.job = job;
    const result = await job.run(this.app.backend, show);
    if (job.password !== null && !this.unlocked) await this.#keepPassword(job.password);
    if (result.outcome === "failed" || result.outcome === "incomplete") {
      this.#explain(job);
    } else if (request.kind === "edit" || request.kind === "copy") {
      // It is visible in the list, or in the file manager soon; the words need not stay.
      setTimeout(() => this.job === job && this.settle(), CONFIRMATION);
    }
    return result;
  }

  /** Shows what did not work, unless the archive cannot even be read again: that is worse. */
  #explain(job: JobState): void {
    if (this.panel?.kind !== "problem") this.panel = { kind: "result", job };
  }

  /** Whoever gave the password to a job is not asked again, e.g. for a preview. */
  async #keepPassword(password: string): Promise<void> {
    this.#password = password;
    // The archive may be in the trash by now; then there is nothing to read.
    await this.#reopen().catch(() => {});
  }

  /** Whatever the user does next, the result of the last job has been seen. */
  settle(): void {
    this.remark = null;
    clearTimeout(this.#reading);
    if (this.job && !this.job.running) {
      this.job = null;
      if (this.panel?.kind === "result") this.panel = null;
    }
  }
}

function selectPath(path: string): (list: ListModel<Row>) => void {
  return (list) => list.selectWhere((row) => row.path === path);
}
